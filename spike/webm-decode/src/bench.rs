//! Shared measurement harness: per-frame wall time, peak RSS, frame dump.
//!
//! Every backend decodes the whole file `1 + passes` times (warmup + measured
//! passes), pulling RGBA frames, and reports ms/frame stats plus peak memory.
//! Frame 0 of each pass is reported separately as "startup" (probe + first
//! frame) and excluded from the steady-state mean.

use std::path::Path;

pub struct Bench {
    pub frames_per_pass: usize,
    /// Wall ms per frame, measured passes only, excluding each pass's frame 0
    /// (decode + demux + convert: everything the app would pay per frame).
    pub per_frame_ms: Vec<f64>,
    /// Frame 0 of the first measured pass: startup (spawn/probe/init/decode).
    pub startup_ms: f64,
    /// End-to-end active decode time of a measured pass = startup +
    /// every timed frame segment (all backends pace work inside their
    /// frame pull, so the sum is the honest wall time).
    pub pass_wall_ms: f64,
    /// FNV-1a over every decoded frame (layout fingerprint).
    pub checksum: u64,
    pub self_hwm_kb: u64,
    pub child_peak_kb: u64,
}

impl Bench {
    pub fn report(&self, name: &str, file: &Path) {
        let mut sorted = self.per_frame_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let n = self.per_frame_ms.len() as f64;
        let mean = self.per_frame_ms.iter().sum::<f64>() / n.max(1.0);
        if sorted.is_empty() {
            sorted.push(mean);
        }
        let p50 = sorted[sorted.len() / 2];
        let p95 = sorted[((sorted.len() as f64) * 0.95) as usize % sorted.len()];
        let fps = 1000.0 / mean;
        println!(
            "{name:<8} {:<28} frames/pass={:<3} steady mean={mean:6.2}ms p50={p50:6.2}ms \
             p95={p95:6.2}ms -> {fps:6.1} fps/core | pass wall={wall:7.1}ms ({wall_fps:6.1} fps end-to-end) \
             | startup={startup_ms:6.1}ms | \
             peak RSS self={self_kb}KB{child} | checksum={checksum:#018x}",
            file.display(),
            self.frames_per_pass,
            wall = self.pass_wall_ms,
            wall_fps = self.frames_per_pass as f64 * 1000.0 / self.pass_wall_ms.max(0.001),
            startup_ms = self.startup_ms,
            self_kb = self.self_hwm_kb,
            child = if self.child_peak_kb > 0 {
                format!(" child={}KB", self.child_peak_kb)
            } else {
                String::new()
            },
            checksum = self.checksum,
        );
    }
}

pub fn read_self_hwm_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.trim().trim_end_matches(" kB").parse().unwrap_or(0);
        }
    }
    0
}

pub fn read_pid_rss_kb(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.trim().trim_end_matches(" kB").parse().unwrap_or(0);
        }
    }
    0
}

/// Samples a spawned child's RSS every few frames, tracking the max.
pub struct ChildMem {
    pid: u32,
    peak: u64,
    count: usize,
}

impl ChildMem {
    pub fn new(pid: u32) -> Self {
        Self {
            pid,
            peak: 0,
            count: 0,
        }
    }
    pub fn tick(&mut self) {
        self.count += 1;
        if self.count % 8 == 0 {
            self.peak = self.peak.max(read_pid_rss_kb(self.pid));
        }
    }
    pub fn peak(&self) -> u64 {
        self.peak
    }
}

/// FNV-1a over every 32nd byte: a cheap layout fingerprint to cross-check
/// backends produce equivalent pixels (RGBA byte order everywhere). Stride
/// keeps the check out of the measured path even at 720p (3.7 MB/frame).
pub fn checksum(buf: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in buf.iter().step_by(32) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn mix_checksum(acc: &mut u64, frame: &[u8]) {
    *acc = acc.wrapping_add(checksum(frame));
}

/// Dumps frame `want` as a binary PPM (RGB) for cross-backend PSNR checks.
pub struct FrameDumper {
    want: Option<usize>,
    seen: usize,
    path: String,
}

impl FrameDumper {
    pub fn new(want: Option<usize>, tag: &str) -> Self {
        Self {
            want,
            seen: 0,
            path: format!("../media/frame0-{tag}.ppm"),
        }
    }
    pub fn offer(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if self.want != Some(self.seen) {
            self.seen += 1;
            return;
        }
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in rgba.chunks_exact(4) {
            ppm.extend_from_slice(&px[..3]);
        }
        let _ = std::fs::write(&self.path, ppm);
        self.seen += 1;
    }
}
