//! (d) GStreamer: the decoder egui-chat already links on Linux (feature
//! `gstreamer`, used by chat_playback). decodebin autoplugs VP8/VP9/AV1/H.264
//! so this mirrors what the app would actually run; appsink pulls RGBA.
//! sync=false gives free-running throughput rather than realtime pacing.

use super::{bench, finish, frame_pass, Run};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::AppSink;
use gstreamer_video::VideoInfo;
use std::path::Path;

pub fn run(file: &Path, passes: u32, dump: Option<usize>) -> Result<bench::Bench, String> {
    gst::init().map_err(|e| e.to_string())?;

    let pipeline = gst::parse::launch_full(
        &format!(
            "filesrc location=\"{}\" ! decodebin ! videoconvert ! video/x-raw,format=RGBA ! appsink name=sink sync=false max-buffers=4",
            file.display()
        ),
        None,
        gst::ParseFlags::empty(),
    )
    .map_err(|e| e.to_string())?;
    let pipeline = pipeline
        .dynamic_cast::<gst::Pipeline>()
        .map_err(|_| "not a pipeline")?;
    let appsink = pipeline
        .by_name("sink")
        .unwrap()
        .dynamic_cast::<AppSink>()
        .map_err(|_| "not an appsink")?;

    pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| format!("set_state Playing: {e}"))?;
    let bus = pipeline.bus().unwrap();
    // Preroll/negotiation: wait for AsyncDone, then the sink caps are set.
    if let Some(msg) = bus.timed_pop_filtered(
        gst::ClockTime::from_seconds(10),
        &[gst::MessageType::AsyncDone, gst::MessageType::Error],
    ) {
        if let gst::MessageView::Error(err) = msg.view() {
            return Err(format!(
                "gst startup error: {} ({})",
                err.error(),
                err.debug().unwrap_or_default()
            ));
        }
    }
    let pad = appsink
        .static_pad("sink")
        .ok_or("appsink has no sink pad")?;
    let caps = pad
        .current_caps()
        .ok_or("appsink caps not negotiated after preroll")?;
    let info = VideoInfo::from_caps(&caps).map_err(|e| e.to_string())?;
    let (w, h) = (info.width(), info.height());
    let mut buf = vec![0u8; info.size()];
    let mut dumper = bench::FrameDumper::new(dump, "gst");

    let mut run = Run {
        per_frame_ms: Vec::new(),
        startup_ms: 0.0,
        frames_per_pass: 0,
        checksum: 0,
    };
    let child_peak = 0u64;

    for pass in 0..=passes {
        if pass >= 1 {
            // Flushing seek back to 0 resets the stream between passes.
            pipeline
                .seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                    gst::ClockTime::from_seconds(0),
                )
                .map_err(|e| e.to_string())?;
        }
        let mut pass_frames = 0usize;

        // pull_sample blocks until the next frame; Err on EOS (or after a
        // flush). Draining until Err keeps tail frames that sit in the queue.
        loop {
            let mut pull = |b: &mut [u8]| -> bool {
                let Ok(sample) = appsink.pull_sample() else {
                    return false;
                };
                let Some(buffer) = sample.buffer() else {
                    return false;
                };
                let Ok(mapped) = buffer.map_readable() else {
                    return false;
                };
                let data = mapped.as_slice();
                if data.len() != b.len() {
                    return false;
                }
                b.copy_from_slice(data);
                true
            };
            if !frame_pass(
                &mut pull,
                &mut buf[..],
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
        if let Some(msg) = bus.timed_pop_filtered(gst::ClockTime::ZERO, &[gst::MessageType::Error])
        {
            if let gst::MessageView::Error(err) = msg.view() {
                return Err(format!(
                    "gst error: {} ({})",
                    err.error(),
                    err.debug().unwrap_or_default()
                ));
            }
        }
        run.frames_per_pass = pass_frames;
    }

    pipeline
        .set_state(gst::State::Null)
        .map_err(|e| e.to_string())?;
    Ok(finish(run, child_peak))
}
