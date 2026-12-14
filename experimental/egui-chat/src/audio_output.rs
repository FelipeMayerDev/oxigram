//! Cross-platform streamed PCM output for Telegram voice notes and audio.
//! Ported from the existing V1 `native/src/audio.rs` engine for egui's WASAPI
//! build; Linux keeps its GStreamer player.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;

// ---- Sample conversion ------------------------------------------------------

/// Re-maps interleaved frames from `from` channels to `to` channels.
fn remap_channels(input: &[f32], from: usize, to: usize, out: &mut Vec<f32>) {
    if from == 0 || to == 0 {
        return;
    }
    if from == to {
        out.extend_from_slice(input);
        return;
    }
    for frame in input.chunks_exact(from) {
        match (from, to) {
            (1, _) => (0..to).for_each(|_| out.push(frame[0])),
            (_, 1) => out.push(frame.iter().sum::<f32>() / from as f32),
            _ => {
                for c in 0..to {
                    out.push(frame.get(c).copied().unwrap_or(0.0));
                }
            }
        }
    }
}

/// Streaming linear resampler for interleaved frames.
pub(crate) struct Resampler {
    /// Source frames per output frame.
    step: f64,
    channels: usize,
    /// Position of the next output frame inside `buf`, in source frames.
    pos: f64,
    buf: Vec<f32>,
}

impl Resampler {
    pub(crate) fn new(from: u32, to: u32, channels: usize) -> Self {
        Self { step: f64::from(from) / f64::from(to.max(1)), channels, pos: 0.0, buf: Vec::new() }
    }

    fn reset(&mut self) {
        self.pos = 0.0;
        self.buf.clear();
    }

    pub(crate) fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        let ch = self.channels;
        self.buf.extend_from_slice(input);
        let frames = self.buf.len() / ch;
        loop {
            let i = self.pos as usize;
            if i + 1 >= frames {
                break;
            }
            let f = (self.pos - i as f64) as f32;
            for c in 0..ch {
                let (a, b) = (self.buf[i * ch + c], self.buf[(i + 1) * ch + c]);
                out.push(a + (b - a) * f);
            }
            self.pos += self.step;
        }
        let drop = (self.pos as usize).min(frames);
        self.buf.drain(..drop * ch);
        self.pos -= drop as f64;
    }
}

// ---- Decoding ---------------------------------------------------------------

enum Dec {
    Symphonia(Box<dyn AudioDecoder>),
    Opus(opus::Decoder),
}

struct Source {
    format: Box<dyn FormatReader>,
    dec: Dec,
    track_id: u32,
    rate: u32,
    channels: usize,
    scratch: Vec<f32>,
    path: PathBuf,
    duration: f64,
    /// The reader hit the end; some containers cannot seek after that.
    ended: bool,
}

/// An Opus frame is at most 120 ms: 5760 samples a channel at 48 kHz.
const OPUS_MAX_FRAME: usize = 5760;

impl Source {
    fn open(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| e.to_string())?;
        let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
        let track_id = track.id;
        let duration = track
            .duration
            .and_then(|duration| track.time_base.and_then(|base| base.calc_duration(duration)))
            .map_or(0.0, |time| time.as_secs_f64());
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("no audio parameters")?
            .clone();
        let channels = params.channels.as_ref().map_or(2, |c| c.count());
        let rate = params.sample_rate.unwrap_or(48_000);
        let dec = if params.codec == CODEC_ID_OPUS {
            if channels > 2 {
                return Err("multichannel Opus".into());
            }
            let opus_channels = match channels {
                1 => opus::Channels::Mono,
                2 => opus::Channels::Stereo,
                _ => return Err("multichannel Opus".into()),
            };
            Dec::Opus(opus::Decoder::new(48_000, opus_channels).map_err(|e| e.to_string())?)
        } else {
            Dec::Symphonia(
                symphonia::default::get_codecs()
                    .make_audio_decoder(&params, &AudioDecoderOptions::default())
                    .map_err(|e| e.to_string())?,
            )
        };
        Ok(Self { format, dec, track_id, rate, channels, scratch: Vec::new(), path: path.to_owned(), duration, ended: false })
    }

    fn seek(&mut self, seconds: f64) {
        if self.ended {
            if let Ok(fresh) = Source::open(&self.path) {
                *self = fresh;
            }
        }
        let time = Time::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Time::ZERO);
        let _ = self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track_id) });
        match &mut self.dec {
            Dec::Symphonia(d) => d.reset(),
            Dec::Opus(d) => { let _ = d.reset_state(); },
        }
    }

    /// Appends the next decoded packet (interleaved, `self.channels` wide at
    /// `self.rate`) to `out`. `Ok(false)` is the end of the file.
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(SymError::ResetRequired) => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    self.ended = true;
                    return Ok(false);
                }
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match &mut self.dec {
                Dec::Symphonia(d) => match d.decode(&packet) {
                    Ok(buf) => {
                        self.rate = buf.spec().rate();
                        self.channels = buf.spec().channels().count();
                        self.scratch.clear();
                        buf.copy_to_vec_interleaved(&mut self.scratch);
                        out.extend_from_slice(&self.scratch);
                        return Ok(true);
                    }
                    Err(SymError::DecodeError(_) | SymError::IoError(_)) => continue,
                    Err(e) => return Err(e.to_string()),
                },
                Dec::Opus(d) => {
                    self.scratch.resize(OPUS_MAX_FRAME * self.channels, 0.0);
                    match d.decode_float(&packet.data, &mut self.scratch, false) {
                        Ok(frames) => {
                            let ch = self.channels;
                            let skip = (packet.trim_start.get() as usize).min(frames);
                            let end = frames.saturating_sub(packet.trim_end.get() as usize).max(skip);
                            self.rate = 48_000;
                            out.extend_from_slice(&self.scratch[skip * ch..end * ch]);
                            return Ok(true);
                        }
                        // A damaged packet is a short gap, not the end.
                        Err(_) => continue,
                    }
                }
            }
        }
    }
}

// ---- Output -------------------------------------------------------------------

/// What the decoder thread and the audio callback share.
struct Shared {
    buf: Mutex<Buf>,
    paused: AtomicBool,
    stop: AtomicBool,
    finished: AtomicBool,
    failed: AtomicBool,
    /// Bumped by a seek so that a chunk decoded before it is dropped.
    epoch: AtomicU64,
    rate: AtomicU64,
    duration: AtomicU64,
    volume: AtomicU64,
    seek: Mutex<Option<f64>>,
}

struct Buf {
    queue: VecDeque<f32>,
    /// Frames the device has taken since `base`.
    played: u64,
    /// Position in the file (seconds) of frame 0 of `played`.
    base: f64,
    rate: u32,
    playback_rate: f64,
    eof: bool,
    /// The device waits until enough is queued, so it never starts on a stutter.
    primed: bool,
}

pub struct Engine {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// About half a second of audio waits in the queue.
const QUEUE_SECONDS: f64 = 0.5;
const PRIME_SECONDS: f64 = 0.15;

impl Engine {
    pub fn start(path: PathBuf, start: f64, paused: bool) -> Engine {
        let shared = Arc::new(Shared {
            buf: Mutex::new(Buf { queue: VecDeque::new(), played: 0, base: start, rate: 48_000, playback_rate: 1.0, eof: false, primed: false }),
            paused: AtomicBool::new(paused),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            rate: AtomicU64::new(1.0f64.to_bits()),
            duration: AtomicU64::new(0.0f64.to_bits()),
            volume: AtomicU64::new(1.0f64.to_bits()),
            seek: Mutex::new(if start > 0.0 { Some(start) } else { None }),
        });
        let worker = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("audio".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                if worker_main(&path, &worker).is_err() {
                    worker.failed.store(true, Ordering::Release);
                }
            });
        let worker = match spawned {
            Ok(worker) => Some(worker),
            Err(_) => {
                shared.failed.store(true, Ordering::Release);
                None
            }
        };
        Engine { shared, worker }
    }

    /// Seconds from the start of the file.
    pub fn position(&self) -> f64 {
        let b = self.shared.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.base + b.played as f64 / f64::from(b.rate.max(1)) * b.playback_rate
    }

    pub fn duration(&self) -> f64 {
        f64::from_bits(self.shared.duration.load(Ordering::Acquire))
    }

    pub fn set_rate(&self, rate: f64) {
        let rate = rate.clamp(0.5, 4.0);
        self.shared.rate.store(rate.to_bits(), Ordering::Release);
        self.shared.buf.lock().unwrap_or_else(|e| e.into_inner()).playback_rate = rate;
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(f64::from(volume.clamp(0.0, 1.0)).to_bits(), Ordering::Release);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    pub fn seek(&self, seconds: f64) {
        {
            let mut b = self.shared.buf.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.epoch.fetch_add(1, Ordering::AcqRel);
            b.queue.clear();
            b.played = 0;
            b.base = seconds;
            b.eof = false;
            b.primed = false;
        }
        self.shared.finished.store(false, Ordering::Release);
        *self.shared.seek.lock().unwrap_or_else(|e| e.into_inner()) = Some(seconds);
    }

    pub fn finished(&self) -> bool {
        self.shared.finished.load(Ordering::Acquire)
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // `Playback` may own an OXM1 plaintext tempfile. Join before that
        // field is dropped so Windows cannot race the decoder opening or
        // reading a file that the tempfile destructor is trying to remove.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn worker_main(path: &Path, shared: &Arc<Shared>) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let mut source = Source::open(path)?;
    shared.duration.store(source.duration.to_bits(), Ordering::Release);
    let device = cpal::default_host().default_output_device().ok_or("no output device")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let out_rate = config.sample_rate().0;
    let out_channels = usize::from(config.channels());
    shared.buf.lock().unwrap_or_else(|e| e.into_inner()).rate = out_rate;

    let stream_config: cpal::StreamConfig = config.clone().into();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, &stream_config, shared, out_channels),
        cpal::SampleFormat::I16 => build::<i16>(&device, &stream_config, shared, out_channels),
        cpal::SampleFormat::U16 => build::<u16>(&device, &stream_config, shared, out_channels),
        cpal::SampleFormat::I32 => build::<i32>(&device, &stream_config, shared, out_channels),
        other => Err(format!("sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    let mut stream_paused = false;

    let mut chunk: Vec<f32> = Vec::new();
    let mut mapped: Vec<f32> = Vec::new();
    let mut resampled: Vec<f32> = Vec::new();
    let mut playback_rate = f64::from_bits(shared.rate.load(Ordering::Acquire));
    let mut resampler = Resampler::new(source.rate, (f64::from(out_rate) / playback_rate) as u32, out_channels);
    let mut last_format = (source.rate, source.channels);
    let queue_cap = (f64::from(out_rate) * QUEUE_SECONDS) as usize * out_channels;
    let prime = (f64::from(out_rate) * PRIME_SECONDS) as usize * out_channels;
    let mut at_eof = false;

    loop {
        if shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let paused = shared.paused.load(Ordering::Acquire);
        if paused != stream_paused {
            // Not every backend can pause; the callback outputs silence then.
            if paused {
                let _ = stream.pause();
            } else {
                let _ = stream.play();
            }
            stream_paused = paused;
        }
        let requested = shared.seek.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(seconds) = requested {
            source.seek(seconds);
            resampler = Resampler::new(source.rate, (f64::from(out_rate) / playback_rate) as u32, out_channels);
            at_eof = false;
        }
        let epoch = shared.epoch.load(Ordering::Acquire);
        let queued = {
            let mut b = shared.buf.lock().unwrap_or_else(|e| e.into_inner());
            if at_eof && !b.eof && b.epoch_matches(&shared.epoch, epoch) {
                b.eof = true;
                b.primed = true;
            }
            if b.eof && b.queue.is_empty() && !shared.finished.load(Ordering::Acquire) && at_eof {
                shared.finished.store(true, Ordering::Release);
            }
            b.queue.len()
        };
        if at_eof {
            if shared.finished.load(Ordering::Acquire) {
                // Let the device play out its last buffer, then idle until a
                // seek restarts decoding or the track is dropped.
                std::thread::sleep(Duration::from_millis(60));
            } else {
                std::thread::sleep(Duration::from_millis(20));
            }
            continue;
        }
        if queued >= queue_cap || (paused && queued >= prime) {
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }

        chunk.clear();
        match source.read(&mut chunk) {
            Ok(true) => {}
            Ok(false) => {
                at_eof = true;
                continue;
            }
            Err(e) => return Err(e),
        }
        let current_rate = f64::from_bits(shared.rate.load(Ordering::Acquire));
        if (source.rate, source.channels) != last_format || (current_rate - playback_rate).abs() > f64::EPSILON {
            last_format = (source.rate, source.channels);
            playback_rate = current_rate;
            resampler = Resampler::new(source.rate, (f64::from(out_rate) / playback_rate) as u32, out_channels);
            shared.buf.lock().unwrap_or_else(|e| e.into_inner()).playback_rate = playback_rate;
        }
        mapped.clear();
        remap_channels(&chunk, source.channels, out_channels, &mut mapped);
        resampled.clear();
        resampler.process(&mapped, &mut resampled);

        let mut b = shared.buf.lock().unwrap_or_else(|e| e.into_inner());
        if shared.epoch.load(Ordering::Acquire) == epoch {
            b.queue.extend(resampled.iter().copied());
            if b.queue.len() >= prime {
                b.primed = true;
            }
        }
    }
}

impl Buf {
    fn epoch_matches(&self, epoch: &AtomicU64, seen: u64) -> bool {
        epoch.load(Ordering::Acquire) == seen
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: &Arc<Shared>,
    channels: usize,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let shared = shared.clone();
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _| {
                let silence = T::from_sample(0.0f32);
                let Ok(mut b) = shared.buf.try_lock() else {
                    out.fill(silence);
                    return;
                };
                if shared.paused.load(Ordering::Relaxed) || !b.primed {
                    out.fill(silence);
                    return;
                }
                let mut taken = 0usize;
                let volume = f64::from_bits(shared.volume.load(Ordering::Relaxed)) as f32;
                for slot in out.iter_mut() {
                    match b.queue.pop_front() {
                        Some(v) => {
                            *slot = T::from_sample((v * volume).clamp(-1.0, 1.0));
                            taken += 1;
                        }
                        None => *slot = silence,
                    }
                }
                b.played += (taken / channels.max(1)) as u64;
            },
            |_| {},
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::Source;
    use std::path::Path;

    #[test]
    fn decodes_ogg_opus_and_seeks_without_an_audio_device() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/voice-short.ogg");
        let mut source = Source::open(&path).unwrap();
        assert!(source.duration > 0.8 && source.duration < 1.3);

        let mut samples = Vec::new();
        while source.read(&mut samples).unwrap() {}
        assert!(!samples.is_empty());
        assert!(samples.iter().any(|sample| sample.abs() > 0.01));
        let frames = samples.len() / source.channels;
        let decoded_seconds = frames as f64 / f64::from(source.rate);
        assert!(decoded_seconds > 0.8 && decoded_seconds < 1.3);

        source.seek(0.5);
        let mut tail = Vec::new();
        while source.read(&mut tail).unwrap() {}
        let tail_seconds = tail.len() as f64 / source.channels as f64 / f64::from(source.rate);
        assert!(tail_seconds > 0.3 && tail_seconds < 0.8);
    }
}

