//! (a) ffmpeg-sidecar crate: same idea as the hand-rolled pipe backend, but
//! through the crate's builder/iterator API. RGBA output so checksums match
//! the other backends (the crate's `rawvideo()` convenience emits rgb24).

use super::{bench, finish, frame_pass, Run};
use ffmpeg_sidecar::command::FfmpegCommand;
use std::path::Path;

pub fn run(file: &Path, passes: u32, dump: Option<usize>) -> Result<bench::Bench, String> {
    // Probe dimensions with plain std (2.7.1 has no ffprobe-metadata helper;
    // metadata lives in the iterator's collect_metadata).
    let probe = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output()
        .map_err(|e| format!("ffprobe spawn: {e}"))?;
    let dims = String::from_utf8_lossy(&probe.stdout).trim().to_string();
    let (w, h) = dims.split_once(',').ok_or("ffprobe printed no dims")?;
    let (w, h): (u32, u32) = (
        w.trim().parse().map_err(|_| "bad w")?,
        h.trim().parse().map_err(|_| "bad h")?,
    );

    let mut run = Run {
        per_frame_ms: Vec::new(),
        startup_ms: 0.0,
        frames_per_pass: 0,
        checksum: 0,
    };
    let child_peak = 0u64;
    let mut scratch = vec![0u8; w as usize * h as usize * 4];
    let mut dumper = bench::FrameDumper::new(dump, "sidecar");

    for pass in 0..=passes {
        let mut cmd = FfmpegCommand::new();
        cmd.hide_banner().input(file).args([
            "-map", "0:v:0", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1",
        ]);
        let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
        // FfmpegChild hides the inner pid, so child RSS isn't sampled here;
        // it is the same ffmpeg process profile the pipe backend measured.
        let mut frames = child.iter().map_err(|e| e.to_string())?.filter_frames();
        let mut pass_frames = 0usize;
        loop {
            // The iterator's next() (pipe read + event parse + copy) is the
            // app-facing per-frame cost; time all of it.
            let mut pull = |b: &mut [u8]| match frames.next() {
                Some(frame) => {
                    b.copy_from_slice(&frame.data);
                    true
                }
                None => false,
            };
            if !frame_pass(
                &mut pull,
                &mut scratch[..],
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
        child.wait().map_err(|e| e.to_string())?;
        run.frames_per_pass = pass_frames;
    }
    Ok(finish(run, child_peak))
}
