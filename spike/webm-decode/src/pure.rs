//! (b) pure-Rust stack: symphonia-format-mkv (demux) + rusty_vp9 (decode) +
//! hand-rolled limited-range BT.601 YUV->RGBA. No C anywhere, no child
//! process. VP9 only — rusty_vp9 does not speak VP8.

use super::{bench, finish, frame_pass, Run};
use rusty_vp9::{Error as Vp9Error, Vp9Decoder};
use std::fs::File;
use std::path::Path;
use symphonia_core::codecs::video::well_known::CODEC_ID_VP9;
use symphonia_core::codecs::CodecParameters;
use symphonia_core::formats::{FormatOptions, FormatReader};
use symphonia_core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia_format_mkv::MkvReader;

pub fn run(file: &Path, passes: u32, dump: Option<usize>) -> Result<bench::Bench, String> {
    // Open once to learn track + dimensions from the container.
    let probe = open_demuxer(file)?;
    let (_, (vp9_track, (w, h))) = probe;
    let mut dumper = bench::FrameDumper::new(dump, "pure");

    let mut run = Run {
        per_frame_ms: Vec::new(),
        startup_ms: 0.0,
        frames_per_pass: 0,
        checksum: 0,
    };
    let child_peak = 0u64;
    let mut buf = vec![0u8; (w * h * 4) as usize];

    for pass in 0..=passes {
        // Reopen per pass: cheap on sticker-sized files, sidesteps the
        // demuxer's seek API.
        let (mut demuxer, _) = open_demuxer(file)?;
        let mut decoder = Vp9Decoder::new();
        let mut pass_frames = 0usize;
        let mut eof = false;
        // Each timed step: decode whatever is queued, then feed packets from
        // the container until the next frame lands (demux+decode+convert).
        let mut pull = |b: &mut [u8]| -> bool {
            loop {
                match decoder.next_frame() {
                    Ok(frame) => {
                        if b.len() != (frame.width * frame.height * 4) as usize {
                            return false; // size drift; shouldn't happen
                        }
                        yuv_to_rgba(&frame, b);
                        return true;
                    }
                    Err(Vp9Error::Eof) => return false,
                    Err(Vp9Error::Again) => {}
                    Err(e) => {
                        eprintln!("pure: vp9 decode error: {e}");
                        return false;
                    }
                }
                if eof {
                    return false;
                }
                match demuxer.next_packet() {
                    Ok(Some(packet)) if packet.track_id == vp9_track => {
                        if let Err(e) = decoder.push(&packet.data, None) {
                            if !matches!(e, Vp9Error::Again) {
                                eprintln!("pure: vp9 push error: {e}");
                                return false;
                            }
                        }
                    }
                    Ok(Some(_)) => {} // other tracks: skip
                    Ok(None) => {
                        eof = true;
                        decoder.flush();
                    }
                    Err(e) => {
                        eprintln!("pure: demux error: {e}");
                        return false;
                    }
                }
            }
        };
        loop {
            if !frame_pass(
                &mut pull,
                &mut buf,
                pass,
                pass_frames,
                &mut run,
                &mut dumper,
                w,
                h,
            ) {
                break;
            }
            pass_frames += 1;
        }
        run.frames_per_pass = pass_frames;
    }
    Ok(finish(run, child_peak))
}

/// Opens the webm and locates the VP9 track; returns (demuxer, (track, dims)).
fn open_demuxer(file: &Path) -> Result<(MkvReader<'static>, (u32, (u32, u32))), String> {
    let file = File::open(file).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let demuxer =
        MkvReader::try_new(mss, FormatOptions::default()).map_err(|e| format!("mkv open: {e}"))?;
    let mut found: Option<(u32, (u32, u32))> = None;
    for track in demuxer.tracks() {
        if let Some(CodecParameters::Video(video)) = &track.codec_params {
            if video.codec == CODEC_ID_VP9 {
                if let (Some(w), Some(h)) = (video.width, video.height) {
                    found = Some((track.id, (w as u32, h as u32)));
                }
            }
        }
    }
    match found {
        Some(found) => Ok((demuxer, found)),
        None => Err("no VP9 track in container".into()),
    }
}

/// Limited-range BT.601 YCbCr -> RGBA, matching ffmpeg's default for
/// unmarked webm. Good enough for visual + PSNR sanity; an app would pick
/// the matrix from the container's colour info.
fn yuv_to_rgba(frame: &rusty_vp9::DecodedFrame, out: &mut [u8]) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (ss_x, ss_y) = (frame.subsampling_x as usize, frame.subsampling_y as usize);
    let cw = (w + ss_x) >> ss_x;
    let y = &frame.planes[0];
    let u = &frame.planes[1];
    let v = &frame.planes[2];
    let (y_stride, u_stride, v_stride) = (frame.strides[0], frame.strides[1], frame.strides[2]);
    for row in 0..h {
        let y_row = &y[row * y_stride..row * y_stride + w];
        let u_row = &u[(row >> ss_y) * u_stride..(row >> ss_y) * u_stride + cw];
        let v_row = &v[(row >> ss_y) * v_stride..(row >> ss_y) * v_stride + cw];
        let out_row = &mut out[row * w * 4..(row + 1) * w * 4];
        for col in 0..w {
            let (uu, vv) = (u_row[col >> ss_x] as i32, v_row[col >> ss_x] as i32);
            let yy = y_row[col] as i32;
            // Limited-range BT.601, fixed point <<10 (matches swscale within
            // a rounding step): R+=1.596*Cr, G-=0.391*Cb-0.813*Cr, B+=2.017*Cb.
            let y_adj = (yy - 16) * 1192;
            let r = (y_adj + (vv - 128) * 1634) >> 10;
            let g = (y_adj - (uu - 128) * 400 - (vv - 128) * 833) >> 10;
            let bl = (y_adj + (uu - 128) * 2065) >> 10;
            let px = col * 4;
            out_row[px] = r.clamp(0, 255) as u8;
            out_row[px + 1] = g.clamp(0, 255) as u8;
            out_row[px + 2] = bl.clamp(0, 255) as u8;
            out_row[px + 3] = 255;
        }
    }
}
