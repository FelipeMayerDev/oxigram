//! Muted playback for videos and animations visible in the history.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use image::{AnimationDecoder, ImageDecoder};
use rustgram_core::{chats, store::chats::MessageRow};
use slint::{ComponentHandle, Image, Model, VecModel};

use crate::video::{self, Player};
use crate::{App, AppWindow, MediaCell, run, tg, with_app};

const MAX_PLAYING: usize = 2;
const MAX_AUTOPLAY_BYTES: i64 = 20 * 1024 * 1024;

#[derive(Default)]
pub struct Gifs {
    visible: BTreeMap<i32, Instant>,
    playing: Vec<InlinePlayer>,
    pending: HashSet<i32>,
    failed: HashSet<i32>,
    timer: Option<slint::Timer>,
}

struct InlinePlayer {
    id: i32,
    source: Source,
    has_frame: bool,
}

enum Source {
    Video(Box<dyn Player>),
    Gif {
        frames: Receiver<(video::Frame, Duration)>,
        next: Instant,
    },
}

pub fn autoplay(message: &MessageRow) -> bool {
    message.playable
        && message.file_size <= MAX_AUTOPLAY_BYTES
        && matches!(message.kind.as_str(), "gif" | "video")
}

pub fn has_frame(app: &App, id: i32) -> bool {
    app.gifs
        .playing
        .iter()
        .any(|player| player.id == id && player.has_frame)
}

pub fn wire(window: &AppWindow) {
    let weak = window.as_weak();
    window.on_gif_shown(move |id| {
        if let Some(window) = weak.upgrade() {
            visibility(id, true, window.get_history_generation());
        }
    });
    let weak = window.as_weak();
    window.on_gif_hidden(move |id| {
        if let Some(window) = weak.upgrade() {
            visibility(id, false, window.get_history_generation());
        }
    });
}

fn visibility(id: i32, shown: bool, generation: i32) {
    // Repeater callbacks can run while Rust is updating the history model.
    slint::Timer::single_shot(Duration::ZERO, move || {
        with_app(|app| {
            if app.generation as i32 != generation {
                return;
            }
            if shown {
                app.gifs.visible.insert(id, Instant::now());
                if app.gifs.timer.is_none() {
                    let timer = slint::Timer::default();
                    timer.start(slint::TimerMode::Repeated, Duration::from_millis(33), tick);
                    app.gifs.timer = Some(timer);
                }
            } else {
                app.gifs.visible.remove(&id);
            }
        });
    });
}

fn start(id: i32, peer: i64, generation: u64, options: video::Options) {
    run(
        async move {
            let path = PathBuf::from(chats::message_file(tg(), peer, id, |_| {}).await?);
            let gif = (path.extension().and_then(|ext| ext.to_str()) == Some("gif"))
                .then(|| gif_frames(path.clone(), (options.max_width, options.max_height)));
            Ok::<_, rustgram_core::error::UiError>((path, gif, options))
        },
        move |result| {
            with_app(|app| {
                if app.generation != generation {
                    return;
                }
                app.gifs.pending.remove(&id);
                if !app.gifs.visible.contains_key(&id) || !app.settings.autoload_images {
                    return;
                }
                let source = result.ok().and_then(|(path, gif, options)| match gif {
                    Some(frames) => Some(Source::Gif {
                        frames,
                        next: Instant::now(),
                    }),
                    None => video::open(&path, options).ok().map(Source::Video),
                });
                match source {
                    Some(source) => app.gifs.playing.push(InlinePlayer {
                        id,
                        source,
                        has_frame: false,
                    }),
                    None => {
                        app.gifs.failed.insert(id);
                    }
                }
            });
        },
    );
}

fn gif_frames(path: PathBuf, size: (u32, u32)) -> Receiver<(video::Frame, Duration)> {
    let (send, receive) = sync_channel(1);
    tokio::task::spawn_blocking(move || {
        let Ok(bytes) = rustgram_core::vault::read_media(&path) else {
            return;
        };
        while let Some(()) = decode_gif(&bytes, size, &send) {}
    });
    receive
}

fn decode_gif(
    bytes: &[u8],
    (width, height): (u32, u32),
    send: &std::sync::mpsc::SyncSender<(video::Frame, Duration)>,
) -> Option<()> {
    let mut decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder.set_limits(limits).ok()?;
    let mut saw_frame = false;
    for frame in decoder.into_frames() {
        let frame = frame.ok()?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay = Duration::from_secs_f64(
            (f64::from(numerator) / f64::from(denominator) / 1000.0).max(0.02),
        );
        let pixels = image::DynamicImage::ImageRgba8(frame.into_buffer())
            .resize(width, height, image::imageops::FilterType::Triangle)
            .into_rgba8();
        let frame = video::Frame {
            width: pixels.width(),
            height: pixels.height(),
            rgba: pixels.into_raw(),
        };
        send.send((frame, delay)).ok()?;
        saw_frame = true;
    }
    saw_frame.then_some(())
}

fn tick() {
    let jobs = with_app(|app| {
        let now = Instant::now();
        app.gifs
            .visible
            .retain(|_, last| now.duration_since(*last) < Duration::from_millis(450));
        let visible = &app.gifs.visible;
        app.gifs.failed.retain(|id| visible.contains_key(id));
        let mut stopped = Vec::new();
        app.gifs.playing.retain_mut(|player| {
            let id = player.id;
            if !visible.contains_key(&id) || !app.settings.autoload_images {
                stopped.push(id);
                return false;
            }
            let (frame, failed) = match &mut player.source {
                Source::Video(video) => (video.frame(), video.error().is_some()),
                Source::Gif { frames, next } if now >= *next => match frames.try_recv() {
                    Ok((frame, delay)) => {
                        *next = now + delay;
                        (Some(frame), false)
                    }
                    Err(error) => (None, error == TryRecvError::Disconnected),
                },
                Source::Gif { .. } => (None, false),
            };
            if failed {
                app.gifs.failed.insert(id);
                stopped.push(id);
            }
            if let Some(frame) = frame {
                player.has_frame = true;
                if let Some(model) = cells_for(&app.messages, &app.message_model, id)
                    && let Some(cells) = model.as_any().downcast_ref::<VecModel<MediaCell>>()
                    && let Some(at) = cells.iter().position(|cell| cell.id == id)
                    && let Some(mut cell) = cells.row_data(at)
                {
                    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                        &frame.rgba,
                        frame.width,
                        frame.height,
                    );
                    cell.image = Image::from_rgba8(buffer);
                    cell.play = false;
                    cell.state = crate::pictures::READY;
                    cells.set_row_data(at, cell);
                }
            }
            !failed
        });
        for id in stopped {
            app.refresh_picture(id);
        }

        let mut jobs = Vec::new();
        if app.gifs.visible.is_empty() {
            app.gifs.timer = None;
        } else if app.settings.autoload_images
            && let Some(peer) = app.chat
        {
            let scale = app
                .ui
                .upgrade()
                .map_or(1.0, |ui| ui.window().scale_factor());
            let free = MAX_PLAYING.saturating_sub(app.gifs.playing.len() + app.gifs.pending.len());
            for id in app
                .gifs
                .visible
                .keys()
                .copied()
                .filter(|id| {
                    !app.gifs.failed.contains(id)
                        && !app.gifs.pending.contains(id)
                        && !app.gifs.playing.iter().any(|player| player.id == *id)
                })
                .take(free)
            {
                let Some(cell) = cells_for(&app.messages, &app.message_model, id)
                    .and_then(|cells| cells.iter().find(|cell| cell.id == id))
                else {
                    continue;
                };
                let options = video::Options {
                    autoplay: true,
                    looped: true,
                    muted: true,
                    max_width: (cell.w * scale).ceil().clamp(1.0, 640.0) as u32,
                    max_height: (cell.h * scale).ceil().clamp(1.0, 640.0) as u32,
                    audio_only: false,
                };
                jobs.push((id, peer, app.generation, options));
            }
            app.gifs.pending.extend(jobs.iter().map(|job| job.0));
        }
        jobs
    })
    .unwrap_or_default();
    for (id, peer, generation, options) in jobs {
        start(id, peer, generation, options);
    }
}

fn cells_for(
    messages: &[MessageRow],
    model: &VecModel<crate::MessageItem>,
    id: i32,
) -> Option<slint::ModelRc<MediaCell>> {
    let mut index = messages.iter().position(|message| message.id == id)?;
    if let Some(group) = &messages[index].grouped_id {
        while index > 0 && messages[index - 1].grouped_id.as_ref() == Some(group) {
            index -= 1;
        }
    }
    Some(model.row_data(index)?.cells)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animated_gif_preserves_frame_order_and_delays() {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for (color, delay) in [([255, 0, 0, 255], 60), ([0, 0, 255, 255], 140)] {
            encoder
                .encode_frame(image::Frame::from_parts(
                    image::RgbaImage::from_pixel(2, 2, image::Rgba(color)),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(delay, 1),
                ))
                .unwrap();
        }
        drop(encoder);
        let (send, receive) = sync_channel(2);
        assert_eq!(decode_gif(&bytes, (1, 1), &send), Some(()));
        let (first, first_delay) = receive.recv().unwrap();
        let (last, last_delay) = receive.recv().unwrap();
        assert_eq!((first.width, first.height), (1, 1));
        assert_eq!(first.rgba, [255, 0, 0, 255]);
        assert_eq!(last.rgba, [0, 0, 255, 255]);
        assert_eq!(first_delay, Duration::from_millis(60));
        assert_eq!(last_delay, Duration::from_millis(140));
    }
}
