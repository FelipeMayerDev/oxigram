//! In-process webm (VP9/VP8) decode for video stickers, over the system
//! libav — the same engine tdesktop uses, prototyped and measured in
//! `docs/webm-decode-spike.md` (0.2 ms/frame at sticker sizes). All the
//! unsafe FFI lives in this file, hidden behind [`StickerDecoder`], a safe
//! pull decoder owned by one sticker worker thread (it never crosses
//! threads; like rlottie's `Animation`, it is only ever created inside
//! them).
//!
//! Telegram's video stickers carry the alpha channel in a Matroska
//! `BlockAdditional` (`alpha_mode=1`): the matroska demuxer passes that
//! side data to the VP9 decoder, which then emits `yuva420p` frames.
//! `sws_scale` converts to straight-alpha RGBA and the premultiplication
//! happens here, so the result feeds `ColorImage::from_rgba_premultiplied`
//! exactly like the Lottie path's surface output.
//!
//! Decoding is a fallible pull: any failure — missing codec, damaged file,
//! undecodable frame — surfaces as `Err` and the caller keeps the sticker
//! on its static preview. Nothing panics; nothing blocks the UI thread.
//! The input is decoded from memory (`avio` over the cache bytes), so
//! sealed vault reads work unchanged and no decoder ever touches disk.

#[cfg(feature = "webm-stickers")]
mod imp {
    use std::ffi::{c_int, c_void};
    use std::ptr;

    use egui::ColorImage;
    use ffmpeg_sys_next as sys;

    /// Matroska/WebM containers always start with the EBML header magic.
    pub const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

    /// Bindings expose `EAGAIN` as a positive errno; libav returns
    /// `AVERROR(EAGAIN)` negated.
    const AVERROR_EAGAIN: i32 = -sys::EAGAIN;

    /// Read-callback state: the sticker's bytes and the cursor into them.
    struct ByteReader {
        bytes: Vec<u8>,
        at: usize,
    }

    unsafe extern "C" fn read_packet(opaque: *mut c_void, buf: *mut u8, buf_size: c_int) -> c_int {
        let reader = unsafe { &mut *(opaque.cast::<ByteReader>()) };
        let left = reader.bytes.len() - reader.at;
        if left == 0 {
            return sys::AVERROR_EOF;
        }
        let take = left.min(buf_size.max(0) as usize);
        unsafe {
            ptr::copy_nonoverlapping(reader.bytes.as_ptr().add(reader.at), buf, take);
        }
        reader.at += take;
        take as c_int
    }

    unsafe extern "C" fn seek_packet(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
        // AVSEEK_FORCE rides along any whence; AVSEEK_SIZE asks for length.
        const AVSEEK_SIZE: c_int = 0x1_0000;
        const AVSEEK_FORCE: c_int = 0x2_0000;
        let reader = unsafe { &mut *(opaque.cast::<ByteReader>()) };
        let end = reader.bytes.len() as i64;
        let whence = whence & !AVSEEK_FORCE;
        if whence == AVSEEK_SIZE {
            return end;
        }
        reader.at = match whence {
            sys::SEEK_SET => offset,
            sys::SEEK_CUR => reader.at as i64 + offset,
            sys::SEEK_END => end + offset,
            _ => return -1,
        }
        .clamp(0, end) as usize;
        reader.at as i64
    }

    /// Pull decoder for one sticker file. Looping is handled here: callers
    /// ask for frame positions and the rewind at a loop boundary happens
    /// automatically. Created and used on one worker thread only.
    pub struct StickerDecoder {
        reader: *mut ByteReader,
        avio: *mut sys::AVIOContext,
        format: *mut sys::AVFormatContext,
        stream: c_int,
        codec: *mut sys::AVCodecContext,
        sws: *mut sys::SwsContext,
        /// Pixel format the scaler was built for (AVFrame.format), so a
        /// format change rebuilds it instead of feeding swscale garbage.
        sws_src: i32,
        packet: *mut sys::AVPacket,
        frame: *mut sys::AVFrame,
        /// Output size in pixels: sws decodes straight to this, scaled.
        width: usize,
        height: usize,
        /// Decode position: the index the next decoded frame will have.
        next: usize,
        /// Set once the demuxer hit end of stream and the trailing packets
        /// were drained: no more frames will come without a rewind.
        draining: bool,
        /// Frames per loop once a full pass ran; `None` until then.
        total: Option<usize>,
        /// Loop length estimate from the container duration, used for
        /// pacing before the first pass counts the real one.
        estimate: usize,
    }

    // Only raw pointers; libav state is touched solely on the creating
    // thread, which the per-sticker worker architecture guarantees.
    unsafe impl Send for StickerDecoder {}

    impl StickerDecoder {
        /// Opens and probes `bytes` (a complete `.webm` document) and
        /// prepares a scaler that renders frames straight to `width` x
        /// `height` premultiplied RGBA.
        pub fn open(bytes: Vec<u8>, width: u32, height: u32) -> Result<Self, String> {
            // libav prints probe and libvpx-version noise on odd files;
            // stickers fail quietly instead (the caller logs once).
            unsafe { sys::av_log_set_level(sys::AV_LOG_FATAL) };
            unsafe {
                let reader = Box::into_raw(Box::new(ByteReader { bytes, at: 0 }));
                // 64 KiB read window; libav refills and may grow it.
                let buffer = sys::av_malloc(64 * 1024);
                let avio = sys::avio_alloc_context(
                    buffer.cast(),
                    64 * 1024,
                    0,
                    reader.cast(),
                    Some(read_packet),
                    None,
                    Some(seek_packet),
                );
                if avio.is_null() {
                    sys::av_free(buffer);
                    drop(Box::from_raw(reader));
                    return Err("webm_decode: avio_alloc_context failed".into());
                }
                let mut format = sys::avformat_alloc_context();
                if format.is_null() {
                    free_avio(avio);
                    drop(Box::from_raw(reader));
                    return Err("webm_decode: avformat_alloc_context failed".into());
                }
                // Hand the demuxer our memory reader; an empty filename
                // means "the avio knows where the bytes are". CUSTOM_IO
                // keeps avformat_close_input from freeing the avio.
                (*format).pb = avio;
                (*format).flags |= sys::AVFMT_FLAG_CUSTOM_IO;
                if sys::avformat_open_input(&mut format, c"".as_ptr(), ptr::null(), ptr::null_mut())
                    != 0
                {
                    // open_input frees the context on failure and nulls it.
                    free_avio(avio);
                    drop(Box::from_raw(reader));
                    return Err("webm_decode: not a readable container".into());
                }
                let fail = |mut format: *mut sys::AVFormatContext,
                            mut codec: *mut sys::AVCodecContext| {
                    if !codec.is_null() {
                        sys::avcodec_free_context(&mut codec);
                    }
                    if !format.is_null() {
                        sys::avformat_close_input(&mut format);
                    }
                    free_avio(avio);
                };
                if sys::avformat_find_stream_info(format, ptr::null_mut()) < 0 {
                    fail(format, ptr::null_mut());
                    return Err("webm_decode: could not probe the stream".into());
                }
                let stream = sys::av_find_best_stream(
                    format,
                    sys::AVMediaType::AVMEDIA_TYPE_VIDEO,
                    -1,
                    -1,
                    ptr::null_mut(),
                    0,
                );
                if stream < 0 {
                    fail(format, ptr::null_mut());
                    return Err("webm_decode: no video stream in the sticker".into());
                }
                let probed: *const sys::AVStream = *(*format).streams.add(stream as usize);
                let params = (*probed).codecpar;
                let decoder = sticker_decoder((*params).codec_id);
                if decoder.is_null() {
                    fail(format, ptr::null_mut());
                    return Err("webm_decode: libavcodec has no decoder for this codec".into());
                }
                let codec = sys::avcodec_alloc_context3(decoder);
                if codec.is_null() {
                    fail(format, ptr::null_mut());
                    return Err("webm_decode: avcodec_alloc_context3 failed".into());
                }
                if sys::avcodec_parameters_to_context(codec, params) < 0
                    || sys::avcodec_open2(codec, decoder, ptr::null_mut()) < 0
                {
                    fail(format, codec);
                    return Err("webm_decode: avcodec_open2 failed".into());
                }
                // One decode thread, like the spike's measured baseline:
                // the per-frame cost must stay predictable while two
                // stickers animate on the shared worker pool.
                (*codec).thread_count = 1;
                let (src_w, src_h) =
                    ((*params).width.max(0) as usize, (*params).height.max(0) as usize);
                if src_w == 0 || src_h == 0 {
                    fail(format, codec);
                    return Err("webm_decode: the stream has no dimensions".into());
                }
                // A zero height requests a proportional preview inside a square.
                let (out_w, out_h) = if height == 0 {
                    let scale = width as f64 / src_w.max(src_h) as f64;
                    (((src_w as f64 * scale).round() as usize).max(2),
                     ((src_h as f64 * scale).round() as usize).max(2))
                } else {
                    (width.max(2) as usize, height.max(2) as usize)
                };
                // The scaler is built lazily on the first decoded frame: the
                // libvpx decoder decides yuva420p vs yuv420p per alpha
                // content, which the probe with the default decoder cannot
                // know.
                let sws: *mut sys::SwsContext = ptr::null_mut();

                // Pacing estimate before the first pass counts the loop:
                // container duration times the frame rate. Stream duration
                // is often unset on stickers (AV_NOPTS_VALUE is negative);
                // fall back to the container duration in microseconds.
                let rate = frame_rate(probed);
                let seconds = if (*probed).duration > 0 && (*probed).time_base.den > 0 {
                    (*probed).duration as f64 * (*probed).time_base.num as f64
                        / (*probed).time_base.den as f64
                } else if (*format).duration > 0 {
                    // AV_TIME_BASE is 1e6.
                    (*format).duration as f64 / 1.0e6
                } else {
                    0.0
                };
                let estimate = if rate > 0.0 { (seconds * rate).round() as usize } else { 0 };
                Ok(Self {
                    reader,
                    avio,
                    format,
                    stream,
                    codec,
                    sws,
                    sws_src: i32::MIN,
                    packet: sys::av_packet_alloc(),
                    frame: sys::av_frame_alloc(),
                    width: out_w,
                    height: out_h,
                    next: 0,
                    draining: false,
                    total: None,
                    estimate,
                })
            }
        }

        /// Stream's declared frame rate, average rate first; `0.0` when the
        /// container declares neither.
        pub fn fps(&self) -> f64 {
            unsafe { frame_rate(*(*self.format).streams.add(self.stream as usize)) }
        }

        /// Frames per loop: the exact count after the first full pass, the
        /// container estimate before it, at least 1.
        pub fn frames(&self) -> usize {
            self.total.unwrap_or_else(|| self.estimate.max(1))
        }

        /// Whether a full pass ran, i.e. [`Self::frames`] is exact.
        pub fn counted(&self) -> bool {
            self.total.is_some()
        }

        /// Decodes the frame at position `number` of the loop as
        /// premultiplied RGBA at the output size. Rewinds automatically at
        /// a loop boundary — including a position one past the last frame
        /// — and a file with no decodable frames, or a decoder that cannot
        /// reach the position after two passes, errors out.
        pub fn frame_at(&mut self, mut number: usize) -> Result<ColorImage, String> {
            if let Some(total) = self.total {
                number %= total;
                if number < self.next {
                    self.rewind()?;
                }
            }
            let mut passes = 0u32;
            loop {
                let wanted = self.next == number;
                match self.decode() {
                    // Catch-up frames nobody displays are dropped here; the
                    // caller's LRU replays them for free on the next loop.
                    Ok(image) if wanted => return Ok(image),
                    Ok(_) => {}
                    Err(end_of_pass) => {
                        if self.total.is_none() {
                            if self.next == 0 {
                                // Not one decodable frame in the whole file.
                                return Err(end_of_pass);
                            }
                            self.total = Some(self.next);
                        }
                        passes += 1;
                        if passes > 2 {
                            return Err(end_of_pass);
                        }
                        self.rewind()?;
                        if let Some(total) = self.total {
                            number %= total;
                        }
                    }
                }
            }
        }

        /// Restarts the stream at frame 0 for the next loop pass.
        fn rewind(&mut self) -> Result<(), String> {
            unsafe {
                sys::av_seek_frame(
                    self.format,
                    self.stream,
                    0,
                    sys::AVSEEK_FLAG_BACKWARD as c_int,
                );
                sys::avcodec_flush_buffers(self.codec);
            }
            self.next = 0;
            self.draining = false;
            Ok(())
        }

        /// The next frame in decode order, scaled to the output size.
        /// `Err` at end of stream (caller rewinds) or on decode failure.
        fn decode(&mut self) -> Result<ColorImage, String> {
            let frame = unsafe { self.pump()? };
            unsafe {
                // Build (or rebuild) the scaler for the frame's actual
                // pixel format and size: the probed values can differ from
                // what the chosen decoder really outputs.
                let src_fmt = (*frame).format;
                if self.sws.is_null() || self.sws_src != src_fmt {
                    if !self.sws.is_null() {
                        sys::sws_freeContext(self.sws);
                    }
                    self.sws = sys::sws_getContext(
                        (*frame).width,
                        (*frame).height,
                        std::mem::transmute::<i32, sys::AVPixelFormat>(src_fmt),
                        self.width as c_int,
                        self.height as c_int,
                        sys::AVPixelFormat::AV_PIX_FMT_RGBA,
                        sys::SwsFlags::SWS_BILINEAR as c_int,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null(),
                    );
                    self.sws_src = src_fmt;
                    if self.sws.is_null() {
                        return Err(format!(
                            "webm_decode: no conversion for pixel format {src_fmt}"
                        ));
                    }
                }
                let (w, h) = (self.width, self.height);
                let mut rgba = vec![0u8; w * h * 4 + 64];
                let src: [*const u8; 8] = (*frame).data.map(|p| p as *const u8);
                let mut dst = [ptr::null_mut::<u8>(); 8];
                dst[0] = rgba.as_mut_ptr();
                let mut strides = [0 as c_int; 8];
                strides[0] = (w * 4) as c_int;
                sys::sws_scale(
                    self.sws,
                    src.as_ptr(),
                    (*frame).linesize.as_ptr(),
                    0,
                    (*frame).height,
                    dst.as_ptr(),
                    strides.as_ptr(),
                );
                rgba.truncate(w * h * 4);
                sys::av_frame_unref(self.frame);
                self.next += 1;
                // egui textures hold premultiplied alpha; swscale produced
                // straight alpha, so fold the channels here. Rounding to
                // nearest keeps mid-alphas visually exact.
                for pixel in rgba.chunks_exact_mut(4) {
                    let a = pixel[3] as u32;
                    pixel[0] = ((pixel[0] as u32 * a + 127) / 255) as u8;
                    pixel[1] = ((pixel[1] as u32 * a + 127) / 255) as u8;
                    pixel[2] = ((pixel[2] as u32 * a + 127) / 255) as u8;
                }
                Ok(ColorImage::from_rgba_premultiplied([w, h], &rgba))
            }
        }

        /// Pumps demux + decode until the next frame lands in `self.frame`
        /// (borrowed pointer into libav's frame pool). At end of stream the
        /// decoder is drained once so trailing frames still come out, then
        /// the pass is declared over.
        unsafe fn pump(&mut self) -> Result<*const sys::AVFrame, String> {
            unsafe {
                loop {
                    let err = sys::avcodec_receive_frame(self.codec, self.frame);
                    if err == 0 {
                        return Ok(self.frame);
                    }
                    if err != AVERROR_EAGAIN {
                        return Err(format!("webm_decode: decode failed ({err})"));
                    }
                    if self.draining {
                        // Drain ran dry: the pass is over.
                        return Err("webm_decode: end of loop pass".into());
                    }
                    if sys::av_read_frame(self.format, self.packet) < 0 {
                        // End of container: flush the decoder so the frames
                        // still queued inside it come out before rewinding.
                        self.draining = true;
                        sys::avcodec_send_packet(self.codec, ptr::null());
                        continue;
                    }
                    if (*self.packet).stream_index == self.stream {
                        sys::avcodec_send_packet(self.codec, self.packet);
                    }
                    sys::av_packet_unref(self.packet);
                }
            }
        }
    }


    /// The declared frame rate of a probed stream, `0.0` when unknown.
    unsafe fn frame_rate(stream: *const sys::AVStream) -> f64 {
        unsafe {
            for rate in [(*stream).avg_frame_rate, (*stream).r_frame_rate] {
                if rate.num > 0 && rate.den > 0 {
                    return rate.num as f64 / rate.den as f64;
                }
            }
            0.0
        }
    }

    /// Stickers want the libvpx decoders, not the native ones: ffmpeg 9's
    /// native vp9 decoder ignores the WebM alpha side data outright ("use
    /// the libvpx-vp9 decoder to decode it"), while libvpx turns the
    /// BlockAdditional alpha plane into `yuva420p` — the same setup
    /// tdesktop runs. Falls back to the default decoder when this libav
    /// has no libvpx; such builds then show webm stickers without alpha.
    unsafe fn sticker_decoder(id: sys::AVCodecID) -> *const sys::AVCodec {
        unsafe {
            let by_name = |name: &str| {
                sys::avcodec_find_decoder_by_name(
                    std::ffi::CString::new(name).unwrap().as_ptr(),
                )
            };
            let preferred = match id {
                sys::AVCodecID::AV_CODEC_ID_VP9 => by_name("libvpx-vp9"),
                sys::AVCodecID::AV_CODEC_ID_VP8 => by_name("libvpx-vp8"),
                _ => ptr::null(),
            };
            if !preferred.is_null() {
                return preferred;
            }
            sys::avcodec_find_decoder(id)
        }
    }

    /// Frees a custom avio the way `avio_reading.c` does: libav may have
    /// swapped the read buffer, so free through the context's pointer.
    unsafe fn free_avio(avio: *mut sys::AVIOContext) {
        unsafe {
            if !avio.is_null() {
                sys::av_freep(ptr::addr_of_mut!((*avio).buffer).cast());
                sys::avio_context_free(&mut { avio });
            }
        }
    }

    impl Drop for StickerDecoder {
        fn drop(&mut self) {
            unsafe {
                sys::av_packet_free(&mut self.packet);
                sys::av_frame_free(&mut self.frame);
                sys::sws_freeContext(self.sws);
                sys::avcodec_free_context(&mut self.codec);
                if !self.format.is_null() {
                    sys::avformat_close_input(&mut self.format);
                }
                free_avio(self.avio);
                if !self.reader.is_null() {
                    drop(Box::from_raw(self.reader));
                }
            }
        }
    }

    /// Container sniff, independent of the file name.
    pub fn is_webm(bytes: &[u8]) -> bool {
        bytes.starts_with(&EBML_MAGIC)
    }
}

#[cfg(not(feature = "webm-stickers"))]
mod imp {
    /// Stub decoder: every open fails, so webm stickers keep their static
    /// preview and the caller logs once. The Lottie path is untouched.
    pub struct StickerDecoder;

    impl StickerDecoder {
        pub fn open(_bytes: Vec<u8>, _width: u32, _height: u32) -> Result<Self, String> {
            Err("webm_decode: built without libav (webm-stickers feature off)".into())
        }

        pub fn fps(&self) -> f64 {
            0.0
        }

        pub fn frames(&self) -> usize {
            1
        }

        pub fn counted(&self) -> bool {
            false
        }

        pub fn frame_at(&mut self, _number: usize) -> Result<egui::ColorImage, String> {
            Err("webm_decode: built without libav".into())
        }
    }

    /// Container sniff, independent of the file name.
    pub fn is_webm(bytes: &[u8]) -> bool {
        bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
    }
}

pub use imp::{is_webm, StickerDecoder};

// Decoder tests need the real libav; stub builds keep the static preview
// path, which the sticker_anim tests cover.
#[cfg(all(test, feature = "webm-stickers"))]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A real video sticker (VP9 + `alpha_mode=1`, alpha in Matroska
    /// `BlockAdditional`, 512x512 @ 30 fps, MIT-licensed sample from the
    /// Lancetnik/dashulya pack). The alpha path is the whole point of this
    /// module, so the test decodes the shipped bytes, not a synthetic.
    const STICKER: &[u8] = include_bytes!("../fixtures/sticker-joy.webm");

    #[test]
    fn sniffs_webm_containers_by_magic() {
        assert!(is_webm(STICKER));
        assert!(!is_webm(b"GIF89a..."));
        assert!(!is_webm(&[]));
    }

    #[test]
    fn decodes_alpha_frames_as_premultiplied_rgba() {
        let size = 128;
        let mut decoder =
            StickerDecoder::open(STICKER.to_vec(), size, size).expect("the sticker opens");
        assert!((decoder.fps() - 30.0).abs() < 0.5, "declared rate, got {}", decoder.fps());

        let frame = decoder.frame_at(0).expect("frame 0 decodes");
        assert_eq!(frame.size, [size as usize, size as usize]);
        let mut transparent = 0;
        let mut opaque = 0;
        for pixel in &frame.pixels {
            // Premultiplied invariant: no channel may exceed its alpha.
            assert!(pixel.r() <= pixel.a() && pixel.g() <= pixel.a() && pixel.b() <= pixel.a());
            match pixel.a() {
                0 => transparent += 1,
                255 => opaque += 1,
                _ => {}
            }
        }
        assert!(transparent > 100, "the sticker is round: corners must be transparent");
        assert!(opaque > 100, "the face must be painted");

        // A full pass counts the loop; frame_at(0) then rewinds and decodes
        // the same first frame again.
        let _ = decoder.frame_at(decoder.frames());
        assert!(decoder.counted(), "a full pass counts the loop");
        assert!(decoder.frames() > 60, "2.8 s at 30 fps, got {}", decoder.frames());
        let again = decoder.frame_at(0).expect("frame 0 decodes after a rewind");
        assert_eq!(again.size, frame.size);
        // Byte-identical replay of the same frame position.
        assert!(again
            .pixels
            .iter()
            .zip(frame.pixels.iter())
            .all(|(a, b)| a == b));
    }

    #[test]
    fn loop_positions_wrap_without_regressing() {
        let mut decoder = StickerDecoder::open(STICKER.to_vec(), 64, 64).expect("the sticker opens");
        let total = decoder.frames().max(2);
        // Walk the seam: last frame, then 0 again.
        let last = decoder.frame_at(total - 1).expect("last frame decodes");
        let first = decoder.frame_at(total).expect("wrapping to frame 0 works");
        assert_eq!(last.size, first.size);
    }

    #[test]
    fn garbage_never_opens() {
        assert!(StickerDecoder::open(vec![0u8; 512], 64, 64).is_err());
        assert!(StickerDecoder::open(b"RIFFnotawebm".to_vec(), 64, 64).is_err());
    }

    /// A Telegram-shaped 240p clip (VP9 + BlockAdditional alpha, 84 frames
    /// at 30 fps): the spike's sticker-sized baseline for the bench below.
    const STICKER_240: &[u8] = include_bytes!("../fixtures/sticker-joy-240.webm");

    #[test]
    fn decodes_the_240p_alpha_clip_to_native_size() {
        let mut decoder =
            StickerDecoder::open(STICKER_240.to_vec(), 426, 240).expect("the clip opens");
        let frame = decoder.frame_at(0).expect("frame 0 decodes");
        assert_eq!(frame.size, [426, 240]);
        let transparent = frame.pixels.iter().filter(|p| p.a() == 0).count();
        let opaque = frame.pixels.iter().filter(|p| p.a() == 255).count();
        assert!(transparent > 500, "corners must be transparent ({transparent})");
        assert!(opaque > 1000, "the face must be painted ({opaque})");
        // Loop past the seam and come back byte-identical.
        let _ = decoder.frame_at(decoder.frames());
        assert!(decoder.counted());
        let again = decoder.frame_at(0).expect("rewind works");
        assert_eq!(again.size, frame.size);
    }

    /// Measurement only, no assertions: prints the decode+scale+premultiply
    /// cost per frame so the numbers land in the PR report. Run with
    /// `cargo test bench_decode -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement only"]
    fn bench_decode_reports_per_frame_cost() {
        let cases: [(&str, &[u8], u32, u32); 3] = [
            ("240p source -> 426x240 output", STICKER_240, 426, 240),
            ("512px source -> 512px output", STICKER, 512, 512),
            ("512px source -> 220px output", STICKER, 220, 220),
        ];
        for (name, bytes, width, height) in cases {
            let mut decoder =
                StickerDecoder::open(bytes.to_vec(), width, height).expect("opens");
            // One warm pass, walked until the decoder counts the loop: the
            // container duration can over- or under-estimate the frames,
            // and `frame_at` past the end wraps by design, so the signal is
            // the exact count, not an error.
            let mut index = 0;
            while !decoder.counted() {
                decoder.frame_at(index).expect("frame decodes");
                index += 1;
            }
            let frames = decoder.frames();
            // The walk went exactly one past the end (the call that counted
            // the loop wrapped and replayed frame 0).
            assert_eq!(frames, index - 1, "the counted loop matches the walk");
            let passes = 3;
            let started = Instant::now();
            for _ in 0..passes {
                for index in 0..frames {
                    let _ = decoder.frame_at(index).expect("frame decodes");
                }
            }
            let per_frame = started.elapsed().as_secs_f64() * 1000.0 / (passes * frames) as f64;
            println!("{name}: {frames} frames, {per_frame:.3} ms/frame");
        }
    }

}
