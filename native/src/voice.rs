//! Records microphone input on demand and encodes it as a Telegram voice note.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use oxigram_core::{actions, tr};

use crate::{AppWindow, audio::Resampler, format, menus, messages::Compose, run, tg, ui, with_app};

const RATE: u32 = 48_000;
const FRAME: usize = 960;
const MAX_SECONDS: u32 = 300;

struct Recording {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    failed: Arc<AtomicBool>,
    rate: u32,
    started: Instant,
    peer: i64,
    generation: u64,
    reply: Option<i32>,
    _timer: slint::Timer,
}

thread_local! {
    static RECORDING: RefCell<Option<Recording>> = const { RefCell::new(None) };
}

pub fn wire(window: &AppWindow) {
    window.on_voice_start(start);
    window.on_voice_cancel(cancel);
    window.on_voice_send(send);
}

fn start() {
    let Some(Some((peer, generation, reply))) = with_app(|app| {
        let window = app.ui.upgrade()?;
        if !window.get_chat_can_post()
            || window.get_voice_recording()
            || window.get_voice_sending()
            || matches!(app.compose, Compose::Edit(_))
        {
            return None;
        }
        let reply = match app.compose {
            Compose::Reply(id) => Some(id),
            _ => None,
        };
        Some((app.chat?, app.generation, reply))
    }) else {
        return;
    };

    let (stream, samples, failed, rate) = match microphone() {
        Ok(input) => input,
        Err(err) => {
            menus::toast(tr!("Could not open microphone: {}", err));
            return;
        }
    };
    let Some(window) = ui() else { return };
    window.set_voice_time("0:00".into());
    window.set_voice_recording(true);
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(200),
        update,
    );
    RECORDING.with(|state| {
        *state.borrow_mut() = Some(Recording {
            stream,
            samples,
            failed,
            rate,
            started: Instant::now(),
            peer,
            generation,
            reply,
            _timer: timer,
        });
    });
}

type Capture = (cpal::Stream, Arc<Mutex<Vec<f32>>>, Arc<AtomicBool>, u32);

fn microphone() -> Result<Capture, String> {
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
    Ok((stream, samples, failed, config.sample_rate.0))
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

fn update() {
    let current = RECORDING.with(|state| {
        state.borrow().as_ref().map(|recording| {
            (
                recording.started.elapsed().as_secs(),
                recording.failed.load(Ordering::Relaxed),
            )
        })
    });
    let Some((seconds, failed)) = current else {
        return;
    };
    if failed {
        cancel();
        menus::toast(tr!("Microphone disconnected"));
    } else if let Some(window) = ui() {
        let seconds = seconds.min(u64::from(MAX_SECONDS)) as i32;
        window.set_voice_time(crate::pictures::duration(seconds).into());
        if seconds == MAX_SECONDS as i32 {
            RECORDING.with(|state| {
                if let Some(recording) = state.borrow().as_ref() {
                    let _ = recording.stream.pause();
                    recording._timer.stop();
                }
            });
        }
    }
}

pub fn cancel() {
    RECORDING.with(|state| {
        state.borrow_mut().take();
    });
    if let Some(window) = ui() {
        window.set_voice_recording(false);
    }
}

fn send() {
    let recording = RECORDING.with(|state| state.borrow_mut().take());
    let Some(recording) = recording else { return };
    let Some(window) = ui() else { return };
    window.set_voice_recording(false);
    let Recording {
        stream,
        samples,
        rate,
        peer,
        generation,
        reply,
        ..
    } = recording;
    drop(stream);
    let samples = samples
        .lock()
        .map(|mut buffer| std::mem::take(&mut *buffer))
        .unwrap_or_default();
    if samples.len() < rate as usize / 4 {
        menus::toast(tr!("Recording is too short"));
        return;
    }
    window.set_voice_sending(true);
    run(
        async move {
            let voice = tokio::task::spawn_blocking(move || encode(samples, rate))
                .await
                .map_err(|err| err.to_string())??;
            actions::send_voice(
                tg(),
                peer,
                reply,
                voice.bytes,
                voice.duration,
                voice.waveform,
            )
            .await
            .map_err(|err| format::error(&err))
        },
        move |result| {
            if let Some(window) = ui() {
                window.set_voice_sending(false);
            }
            match result {
                Ok(row) => with_app(|app| {
                    if app.generation == generation && app.chat == Some(peer) {
                        app.add_message(row);
                        if reply.is_some_and(
                            |id| matches!(app.compose, Compose::Reply(current) if current == id),
                        ) {
                            app.compose = Compose::None;
                            if let Some(window) = app.ui.upgrade() {
                                window.set_bar_mode(Default::default());
                            }
                        }
                    }
                })
                .unwrap_or_default(),
                Err(err) => menus::toast(err),
            }
        },
    );
}

struct Encoded {
    bytes: Vec<u8>,
    duration: Duration,
    waveform: Vec<u8>,
}

fn encode(input: Vec<f32>, sample_rate: u32) -> Result<Encoded, String> {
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
        let mut resampled = Vec::new();
        Resampler::new(sample_rate, RATE, 1).process(&input, &mut resampled);
        resampled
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
    tags.extend_from_slice(b"Oxigram");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_complete_ogg_opus_stream() {
        let samples = (0..4_800).map(|i| (i as f32 * 0.06).sin() * 0.4).collect();
        let result = encode(samples, RATE).unwrap();
        assert_eq!(result.duration, Duration::from_millis(100));
        let mut packets = ogg::PacketReader::new(std::io::Cursor::new(result.bytes));
        let head = packets.read_packet_expected().unwrap();
        assert!(head.data.starts_with(b"OpusHead"));
        let pre_skip = u16::from_le_bytes(head.data[10..12].try_into().unwrap());
        assert!(
            packets
                .read_packet_expected()
                .unwrap()
                .data
                .starts_with(b"OpusTags")
        );
        let mut decoder = opus::Decoder::new(RATE, opus::Channels::Mono).unwrap();
        let mut output = [0.0; FRAME];
        loop {
            let packet = packets.read_packet_expected().unwrap();
            assert_eq!(
                decoder
                    .decode_float(&packet.data, &mut output, false)
                    .unwrap(),
                FRAME
            );
            if packet.last_in_stream() {
                assert_eq!(packet.absgp_page(), 4_800 + u64::from(pre_skip));
                break;
            }
        }
        assert_eq!(crate::audio::unpack_waveform(&result.waveform)[0], 12);
    }
}
