//! THROWAWAY spike binary for the webm/VP9 decode decision (rustgram issue #7).
//!
//! Usage: webm-spike <backend> <file> [passes]
//!   pipe      hand-rolled ffmpeg child -> rawvideo RGBA over a pipe (zero deps)
//!   sidecar   ffmpeg-sidecar crate (feature `sidecar`)
//!   libav     ffmpeg-sys-next bindings (feature `libav`)
//!   gst       GStreamer appsink (feature `gst`)
//!   pure      symphonia-format-mkv + rusty_vp9, no C at runtime (feature `pure`)

mod bench;

#[cfg(feature = "gst")]
mod gst;
#[cfg(feature = "libav")]
mod libav;
#[cfg(feature = "pure")]
mod pure;
#[cfg(feature = "sidecar")]
mod sidecar;

fn main() {
    let mut args = std::env::args().skip(1);
    let backend = args.next().unwrap_or_else(|| usage());
    let file = std::path::PathBuf::from(args.next().unwrap_or_else(|| usage()));
    let passes: u32 = args.next().and_then(|p| p.parse().ok()).unwrap_or(3);
    // SPIKE_DUMP=<frame index>: write that frame as PPM for cross-backend diff.
    let dump = std::env::var_os("SPIKE_DUMP")
        .map(|s| s.to_string_lossy().into_owned())
        .and_then(|s| s.parse().ok());

    let bench = match backend.as_str() {
        "pipe" => pipe::run(&file, passes, dump),
        #[cfg(feature = "sidecar")]
        "sidecar" => sidecar::run(&file, passes, dump),
        #[cfg(feature = "libav")]
        "libav" => libav::run(&file, passes, dump),
        #[cfg(feature = "gst")]
        "gst" => gst::run(&file, passes, dump),
        #[cfg(feature = "pure")]
        "pure" => pure::run(&file, passes, dump),
        other => {
            eprintln!("backend {other:?} not compiled (see Cargo features)");
            std::process::exit(2);
        }
    };
    let bench = bench.unwrap_or_else(|error| {
        eprintln!("{backend}: {error}");
        std::process::exit(1);
    });
    bench.report(&backend, &file);
}

fn usage() -> ! {
    eprintln!("usage: webm-spike <pipe|sidecar|libav|gst|pure> <file.webm> [passes]");
    std::process::exit(2);
}

/// Per-pass state every backend threads through its decode loop.
pub struct Run {
    pub per_frame_ms: Vec<f64>,
    pub startup_ms: f64,
    pub frames_per_pass: usize,
    pub checksum: u64,
}

/// Times one frame pull; the closure must fill `buf` or return false for EOF.
/// `frame_idx` is 0-based within the pass; frame 0 measures startup.
pub fn frame_pass(
    mut pull: impl FnMut(&mut [u8]) -> bool,
    buf: &mut [u8],
    pass: u32,
    frame_idx: usize,
    run: &mut Run,
    dumper: &mut bench::FrameDumper,
    w: u32,
    h: u32,
) -> bool {
    let started = std::time::Instant::now();
    if !pull(buf) {
        return false;
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    if frame_idx == 0 {
        // Cold first frame of the first pass: the sticker-open latency.
        if pass == 0 {
            run.startup_ms = ms;
        }
    } else if pass >= 1 {
        run.per_frame_ms.push(ms);
    }
    bench::mix_checksum(&mut run.checksum, buf);
    if pass >= 1 {
        dumper.offer(w, h, buf);
    }
    true
}

pub fn finish(run: Run, child_peak_kb: u64) -> bench::Bench {
    let startup = run.startup_ms;
    let wall = startup + run.per_frame_ms.iter().sum::<f64>();
    bench::Bench {
        frames_per_pass: run.frames_per_pass,
        per_frame_ms: run.per_frame_ms,
        startup_ms: startup,
        pass_wall_ms: wall,
        checksum: run.checksum,
        self_hwm_kb: bench::read_self_hwm_kb(),
        child_peak_kb,
    }
}

/// (a-variant, zero dependencies) Spawn the system ffmpeg and read
/// `-f rawvideo -pix_fmt rgba` frames off stdout. This is what
/// ffmpeg-sidecar does under the hood minus the crate conveniences
/// (version probing, automatic download on Windows, log parsing).
pub mod pipe {
    use super::{bench, finish, frame_pass, Run};
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub fn run(file: &Path, passes: u32, dump: Option<usize>) -> Result<bench::Bench, String> {
        // Learn dimensions once from ffprobe (an app would stash them with
        // the media entry, not probe per play).
        let probe = Command::new("ffprobe")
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
        let (w, h): (usize, usize) = (
            w.trim().parse().map_err(|_| "bad w")?,
            h.trim().parse().map_err(|_| "bad h")?,
        );
        let mut buf = vec![0u8; w * h * 4];
        let (w, h) = (w as u32, h as u32);

        let mut run = Run {
            per_frame_ms: Vec::new(),
            startup_ms: 0.0,
            frames_per_pass: 0,
            checksum: 0,
        };
        let mut dumper = bench::FrameDumper::new(dump, "pipe");
        let mut child_peak = 0u64;

        for pass in 0..=passes {
            // -nostdin so a piped run can't steal terminal input; raw RGBA
            // straight off stdout; backpressure from read_exact paces decode.
            let mut child = Command::new("ffmpeg")
                .args(["-nostdin", "-v", "error", "-i"])
                .arg(file)
                .args([
                    "-map", "0:v:0", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("ffmpeg spawn: {e}"))?;
            let mut mem = bench::ChildMem::new(child.id());
            let mut out = child.stdout.take().unwrap();
            let mut pass_frames = 0usize;
            loop {
                let mut read = |b: &mut [u8]| out.read_exact(b).is_ok();
                if !frame_pass(
                    &mut read,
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
                mem.tick();
                pass_frames += 1;
            }
            child_peak = child_peak.max(mem.peak());
            let status = child.wait().map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("ffmpeg exited {status}"));
            }
            run.frames_per_pass = pass_frames;
        }
        Ok(finish(run, child_peak))
    }
}
