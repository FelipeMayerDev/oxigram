//! Records microphone input on demand and encodes it as a Telegram voice note.

use std::cell::RefCell;
use std::time::Duration;

use rustgram_core::{actions, tr};

use crate::{
    AppWindow, format, menus, messages::Compose, run, tg, ui, voice_recording,
    voice_recording::Capture, with_app,
};

#[cfg(test)]
use crate::voice_recording::{encode, FRAME, RATE};

struct Recording {
    capture: Capture,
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

    let capture = match Capture::start() {
        Ok(capture) => capture,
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
            capture,
            peer,
            generation,
            reply,
            _timer: timer,
        });
    });
}

fn update() {
    let current = RECORDING.with(|state| {
        state.borrow().as_ref().map(|recording| {
            (
                recording.capture.elapsed().as_secs(),
                recording.capture.failed(),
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
        let seconds = seconds.min(u64::from(voice_recording::MAX_SECONDS)) as i32;
        window.set_voice_time(crate::pictures::duration(seconds).into());
        if seconds == voice_recording::MAX_SECONDS as i32 {
            RECORDING.with(|state| {
                if let Some(recording) = state.borrow().as_ref() {
                    recording.capture.pause();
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
        capture,
        peer,
        generation,
        reply,
        ..
    } = recording;
    let (samples, rate) = capture.stop();
    if samples.len() < rate as usize / 4 {
        menus::toast(tr!("Recording is too short"));
        return;
    }
    window.set_voice_sending(true);
    run(
        async move {
            let voice = tokio::task::spawn_blocking(move || voice_recording::encode(samples, rate))
                .await
                .map_err(|err| err.to_string())??;
            actions::send_voice_as(
                tg(),
                peer,
                reply,
                voice.bytes,
                voice.duration,
                voice.waveform,
                None,
                false,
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
