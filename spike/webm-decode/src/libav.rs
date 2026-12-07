//! (c) libav bindings via ffmpeg-sys-next: raw FFI over the system
//! libavformat/libavcodec/libswscale (dynamic link, LGPL libs stay external).
//! This is the integration shape a real app would use, minus error sugar.

use super::{bench, finish, frame_pass, Run};
use std::ffi::CString;
use std::path::Path;
use std::ptr;

use ffmpeg_sys_next as sys;

// Bindings expose EAGAIN as +11; avcodec_receive_frame returns AVERROR(EAGAIN).
const AVERROR_EAGAIN: i32 = -sys::EAGAIN;

pub fn run(file: &Path, passes: u32, dump: Option<usize>) -> Result<bench::Bench, String> {
    unsafe { decode_all(file, passes, dump) }
}

unsafe fn decode_all(
    file: &Path,
    passes: u32,
    dump: Option<usize>,
) -> Result<bench::Bench, String> {
    let path = CString::new(file.to_str().unwrap_or_default()).map_err(|_| "bad path")?;

    let mut fmt_ctx: *mut sys::AVFormatContext = ptr::null_mut();
    if sys::avformat_open_input(&mut fmt_ctx, path.as_ptr(), ptr::null(), ptr::null_mut()) != 0 {
        return Err("avformat_open_input failed".into());
    }
    if sys::avformat_find_stream_info(fmt_ctx, ptr::null_mut()) < 0 {
        sys::avformat_close_input(&mut fmt_ctx);
        return Err("avformat_find_stream_info failed".into());
    }
    let stream_index = sys::av_find_best_stream(
        fmt_ctx,
        sys::AVMediaType::AVMEDIA_TYPE_VIDEO,
        -1,
        -1,
        ptr::null_mut(),
        0,
    );
    if stream_index < 0 {
        sys::avformat_close_input(&mut fmt_ctx);
        return Err("no video stream".into());
    }
    let stream = *(*fmt_ctx).streams.add(stream_index as usize);
    let codec_params: *const sys::AVCodecParameters = (*stream).codecpar;
    let decoder = sys::avcodec_find_decoder((*codec_params).codec_id);
    if decoder.is_null() {
        sys::avformat_close_input(&mut fmt_ctx);
        return Err("no decoder in libavcodec for this codec".into());
    }

    let mut codec_ctx = sys::avcodec_alloc_context3(decoder);
    if codec_ctx.is_null() {
        sys::avformat_close_input(&mut fmt_ctx);
        return Err("avcodec_alloc_context3 failed".into());
    }
    if sys::avcodec_parameters_to_context(codec_ctx, codec_params) < 0 {
        return Err("avcodec_parameters_to_context failed".into());
    }
    // Single-threaded so ms/frame is one-core cost; the app plays ~2
    // stickers at once on the existing worker threads.
    (*codec_ctx).thread_count = 1;
    if sys::avcodec_open2(codec_ctx, decoder, ptr::null_mut()) < 0 {
        return Err("avcodec_open2 failed".into());
    }

    let (w, h) = (
        (*codec_params).width as usize,
        (*codec_params).height as usize,
    );
    let src_fmt = (*codec_ctx).pix_fmt;
    let sws = sys::sws_getContext(
        w as i32,
        h as i32,
        src_fmt,
        w as i32,
        h as i32,
        sys::AVPixelFormat::AV_PIX_FMT_RGBA,
        sys::SwsFlags::SWS_BILINEAR as i32,
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null(),
    );
    if sws.is_null() {
        return Err("sws_getContext failed".into());
    }

    let mut packet = sys::av_packet_alloc();
    let mut frame = sys::av_frame_alloc();
    let mut buf = vec![0u8; w * h * 4];
    let mut dumper = bench::FrameDumper::new(dump, "libav");
    let strides: [i32; 8] = [(w * 4) as i32, 0, 0, 0, 0, 0, 0, 0];

    sys::av_log_set_level(sys::AV_LOG_FATAL);

    let mut run = Run {
        per_frame_ms: Vec::new(),
        startup_ms: 0.0,
        frames_per_pass: 0,
        checksum: 0,
    };
    let child_peak = 0u64;

    for pass in 0..=passes {
        if pass >= 1 {
            // Rewind: cheap AVSEEK on the matroska container.
            sys::av_seek_frame(fmt_ctx, stream_index, 0, sys::AVSEEK_FLAG_BACKWARD as i32);
            sys::avcodec_flush_buffers(codec_ctx);
        }
        let mut pass_frames = 0usize;
        let mut eof = false;
        // Each timed step pumps the decoder until the next frame lands:
        // receive -> (read packet -> send) -> receive -> convert. That is
        // the full app-side cost per frame (VP9 mostly decodes inside
        // send_packet, so wrapping only receive_frame would undercount).
        let mut pump = |b: &mut [u8]| -> bool {
            loop {
                let err = sys::avcodec_receive_frame(codec_ctx, frame);
                if err == 0 {
                    let src: [*const u8; 8] = (*frame).data.map(|p| p as *const u8);
                    let dst: [*mut u8; 8] = [
                        b.as_mut_ptr(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                    ];
                    sys::sws_scale(
                        sws,
                        src.as_ptr(),
                        (*frame).linesize.as_ptr(),
                        0,
                        h as i32,
                        dst.as_ptr(),
                        strides.as_ptr(),
                    );
                    return true;
                }
                if err != AVERROR_EAGAIN {
                    return false; // flush EOF or decode error
                }
                if eof {
                    return false;
                }
                if sys::av_read_frame(fmt_ctx, packet) < 0 {
                    eof = true;
                    sys::avcodec_send_packet(codec_ctx, ptr::null()); // drain
                    continue;
                }
                if (*packet).stream_index == stream_index {
                    sys::avcodec_send_packet(codec_ctx, packet);
                }
                sys::av_packet_unref(packet);
            }
        };
        loop {
            if !frame_pass(
                &mut pump,
                &mut buf[..],
                pass,
                pass_frames,
                &mut run,
                &mut dumper,
                w as u32,
                h as u32,
            ) {
                break;
            }
            pass_frames += 1;
        }
        run.frames_per_pass = pass_frames;
    }

    sys::av_frame_free(&mut frame);
    sys::av_packet_free(&mut packet);
    sys::sws_freeContext(sws);
    sys::avcodec_free_context(&mut codec_ctx);
    sys::avformat_close_input(&mut fmt_ctx);
    Ok(finish(run, child_peak))
}
