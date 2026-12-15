//! Microphone capture and Ogg Opus encoding shared by the native and egui clients.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use rustgram_core::tr;

pub const RATE: u32 = 48_000;
pub const MAX_SECONDS: u32 = 300;
pub const FRAME: usize = 960;

pub struct Capture {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    failed: Arc<AtomicBool>,
    rate: u32,
    started: Instant,
}

impl Capture {
    pub fn start() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or_else(|| tr!("No microphone found"))?;
        let supported = device
            .default_input_config()
            .map_err(|err| err.to_string())?;
        let config: cpal::StreamConfig = supported.clone().into();
        let samples = Arc::new(Mutex::new(Vec::new()));
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => capture::<f32>(&device, &config, &samples, &failed),
            cpal::SampleFormat::I16 => capture::<i16>(&device, &config, &samples, &failed),
            cpal::SampleFormat::U16 => capture::<u16>(&device, &config, &samples, &failed),
            cpal::SampleFormat::I32 => capture::<i32>(&device, &config, &samples, &failed),
            _ => return Err(tr!("Unsupported microphone format")),
        }
        .map_err(|err| err.to_string())?;
        stream.play().map_err(|err| err.to_string())?;
        Ok(Self {
            stream,
            samples,
            failed,
            rate: config.sample_rate.0,
            started: Instant::now(),
        })
    }

    pub fn elapsed(&self) -> Duration {
        self.started
            .elapsed()
            .min(Duration::from_secs(u64::from(MAX_SECONDS)))
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn pause(&self) {
        let _ = self.stream.pause();
    }

    pub fn stop(self) -> (Vec<f32>, u32) {
        drop(self.stream);
        let samples = self
            .samples
            .lock()
            .map(|mut buffer| std::mem::take(&mut *buffer))
            .unwrap_or_default();
        (samples, self.rate)
    }
}

fn capture<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: &Arc<Mutex<Vec<f32>>>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    use cpal::Sample;
    let samples = samples.clone();
    let failed = failed.clone();
    let channels = usize::from(config.channels);
    let limit = (config.sample_rate.0 * MAX_SECONDS) as usize;
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if let Ok(mut buffer) = samples.lock() {
                let free = limit.saturating_sub(buffer.len());
                buffer.extend(data.chunks_exact(channels).take(free).map(|frame| {
                    frame
                        .iter()
                        .map(|sample| f32::from_sample(*sample))
                        .sum::<f32>()
                        / channels as f32
                }));
            }
        },
        move |_| failed.store(true, Ordering::Relaxed),
        None,
    )
}

#[derive(Clone)]
pub struct Encoded {
    pub bytes: Vec<u8>,
    pub duration: Duration,
    pub waveform: Vec<u8>,
}

pub fn encode(input: Vec<f32>, sample_rate: u32) -> Result<Encoded, String> {
    let to_error = |err: opus::Error| err.to_string();
    let mut encoder = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)
        .map_err(to_error)?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(24_000))
        .map_err(to_error)?;
    let pre_skip = encoder.get_lookahead().map_err(to_error)? as u16;
    let mut pcm = if sample_rate == RATE {
        input
    } else {
        resample_mono(&input, sample_rate, RATE)
    };
    let duration = Duration::from_secs_f64(pcm.len() as f64 / f64::from(RATE));
    let waveform = waveform(&pcm);
    let audible_end = pcm.len() + usize::from(pre_skip);
    pcm.resize(audible_end.div_ceil(FRAME) * FRAME, 0.0);

    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&7u32.to_le_bytes());
    tags.extend_from_slice(b"Rustgram");
    tags.extend_from_slice(&0u32.to_le_bytes());
    let mut ogg = PacketWriter::new(Vec::new());
    let io_error = |err: std::io::Error| err.to_string();
    ogg.write_packet(head, 1, PacketWriteEndInfo::EndPage, 0)
        .map_err(io_error)?;
    ogg.write_packet(tags, 1, PacketWriteEndInfo::EndPage, 0)
        .map_err(io_error)?;
    let mut packet = [0; 4_000];
    for (index, frame) in pcm.chunks_exact(FRAME).enumerate() {
        let written = encoder.encode_float(frame, &mut packet).map_err(to_error)?;
        let end = (index + 1) * FRAME;
        let flag = if end == pcm.len() {
            PacketWriteEndInfo::EndStream
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        ogg.write_packet(
            packet[..written].to_vec(),
            1,
            flag,
            end.min(audible_end) as u64,
        )
        .map_err(io_error)?;
    }
    Ok(Encoded {
        bytes: ogg.into_inner(),
        duration,
        waveform,
    })
}

fn resample_mono(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    let step = f64::from(from) / f64::from(to.max(1));
    let mut output = Vec::with_capacity(
        (input.len() as f64 * f64::from(to) / f64::from(from.max(1))).ceil() as usize,
    );
    let mut position = 0.0;
    loop {
        let index = position as usize;
        if index + 1 >= input.len() {
            break;
        }
        let fraction = (position - index as f64) as f32;
        output.push(input[index] + (input[index + 1] - input[index]) * fraction);
        position += step;
    }
    output
}

fn waveform(samples: &[f32]) -> Vec<u8> {
    const BARS: usize = 100;
    let mut packed = vec![0; (BARS * 5).div_ceil(8)];
    for bar in 0..BARS {
        let range = bar * samples.len() / BARS..(bar + 1) * samples.len() / BARS;
        let peak = samples[range]
            .iter()
            .map(|value| value.abs())
            .fold(0.0, f32::max);
        let value = (peak.min(1.0) * 31.0).round() as u8;
        let bit = bar * 5;
        packed[bit / 8] |= value << (bit % 8);
        if bit % 8 > 3 {
            packed[bit / 8 + 1] |= value >> (8 - bit % 8);
        }
    }
    packed
}

/// Unpacks Telegram's 5-bit waveform values and scales them for display.
#[allow(dead_code)]
pub fn waveform_bars(data: &[u8], count: usize) -> Vec<f32> {
    let values: Vec<u8> = (0..data.len() * 8 / 5)
        .map(|i| {
            let bit = i * 5;
            let lo = u16::from(data[bit / 8]);
            let hi = u16::from(data.get(bit / 8 + 1).copied().unwrap_or(0));
            (((hi << 8 | lo) >> (bit % 8)) & 31) as u8
        })
        .collect();
    if values.is_empty() || count == 0 {
        return Vec::new();
    }
    (0..count)
        .map(|i| {
            let lo = i * values.len() / count;
            let hi = ((i + 1) * values.len() / count)
                .max(lo + 1)
                .min(values.len());
            let average = values[lo..hi]
                .iter()
                .map(|value| f32::from(*value))
                .sum::<f32>()
                / (hi - lo) as f32;
            (average / 31.0).clamp(0.0, 1.0)
        })
        .collect()
}
