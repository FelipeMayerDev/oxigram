use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{ColorImage, Context, TextureHandle};
use image::{AnimationDecoder, ImageDecoder};

use crate::{color_image, upload, video};

pub enum Clip {
    Gif(Vec<(ColorImage, Duration)>),
    Video(PathBuf),
}

pub fn prepare(path: PathBuf) -> Result<Clip, String> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("gif"))
    {
        return Ok(Clip::Video(path));
    }
    let file = std::fs::File::open(&path).map_err(|error| error.to_string())?;
    let mut decoder = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file))
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder
        .set_limits(limits)
        .map_err(|error| error.to_string())?;
    let mut frames = Vec::new();
    let mut bytes = 0;
    for frame in decoder.into_frames().take(240) {
        let frame = frame.map_err(|error| error.to_string())?;
        let elapsed = Duration::from(frame.delay()).max(Duration::from_millis(20));
        let image = image::DynamicImage::ImageRgba8(frame.into_buffer())
            .thumbnail(480, 350)
            .into_rgba8();
        bytes += image.as_raw().len();
        if bytes > 24 * 1024 * 1024 {
            break;
        }
        frames.push((color_image(image), elapsed));
    }
    if frames.is_empty() {
        return Err("GIF sem quadros utilizáveis".into());
    }
    Ok(Clip::Gif(frames))
}

pub struct Playback {
    pub texture: Option<TextureHandle>,
    source: Source,
    rate: f64,
    /// GIF animation switch; video and audio track their own player.
    gif_paused: bool,
    muted: bool,
    volume: f32,
    _source_file: Option<tempfile::NamedTempFile>,
}

/// tdesktop voice-message speeds, separate from video.
pub const VOICE_SPEEDS: [f64; 5] = [1.0, 1.5, 2.0, 2.5, 3.0];

enum Source {
    Gif {
        frames: Vec<(ColorImage, Duration)>,
        next: Instant,
        index: usize,
    },
    Video(Box<dyn video::Player>),
    Audio(Box<dyn video::Player>),
}

impl Playback {
    pub fn open(clip: Clip, muted: bool) -> Result<Self, String> {
        let source = match clip {
            Clip::Gif(frames) => Source::Gif {
                frames,
                next: Instant::now(),
                index: 0,
            },
            Clip::Video(path) => Source::Video(video::open(
                Path::new(&path),
                video::Options {
                    autoplay: true,
                    looped: false,
                    muted,
                    max_width: 480,
                    max_height: 350,
                },
            )?),
        };
        Ok(Self {
            source,
            texture: None,
            rate: 1.0,
            gif_paused: false,
            muted,
            volume: 1.0,
            _source_file: None,
        })
    }

    /// Opens a local audio file through the same GStreamer playbin backend
    /// used for video. Audio stays audible and has no video frame surface.
    pub fn open_audio(path: PathBuf, start: f64) -> Result<Self, String> {
        let mut cached = std::fs::File::open(&path).map_err(|error| error.to_string())?;
        let mut marker = [0; 4];
        let sealed = cached.read_exact(&mut marker).is_ok() && &marker == b"OXM1";
        let source_file = if sealed {
            let bytes = oxigram_core::vault::read_media(Path::new(&path))
                .map_err(|error| error.to_string())?;
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("wav");
            let mut temp = tempfile::Builder::new()
                .suffix(&format!(".{extension}"))
                .tempfile()
                .map_err(|error| error.to_string())?;
            temp.write_all(&bytes).map_err(|error| error.to_string())?;
            Some(temp)
        } else {
            None
        };
        let playback_path = source_file
            .as_ref()
            .map_or(path.as_path(), tempfile::NamedTempFile::path);
        let mut player = video::open(
            playback_path,
            video::Options {
                autoplay: true,
                looped: false,
                muted: false,
                max_width: 1,
                max_height: 1,
            },
        )?;
        if start > 0.0 {
            player.seek(start);
        }
        Ok(Self {
            source: Source::Audio(player),
            texture: None,
            rate: 1.0,
            gif_paused: false,
            muted: false,
            volume: 1.0,
            _source_file: source_file,
        })
    }

    pub fn is_paused(&self) -> bool {
        match &self.source {
            Source::Gif { .. } => self.gif_paused,
            Source::Video(player) | Source::Audio(player) => player.is_paused(),
        }
    }

    pub fn toggle(&mut self) {
        match &mut self.source {
            Source::Gif { next, .. } => {
                self.gif_paused = !self.gif_paused;
                *next = Instant::now();
            }
            Source::Video(player) | Source::Audio(player) => {
                if player.is_paused() {
                    player.play();
                } else {
                    player.pause();
                }
            }
        }
    }

    pub fn position(&self) -> f64 {
        match &self.source {
            Source::Gif { .. } => 0.0,
            Source::Video(player) | Source::Audio(player) => player.position(),
        }
    }

    pub fn duration(&self) -> f64 {
        match &self.source {
            Source::Gif { .. } => 0.0,
            Source::Video(player) | Source::Audio(player) => player.duration(),
        }
    }

    pub fn seek(&mut self, seconds: f64) {
        if let Source::Video(player) | Source::Audio(player) = &mut self.source {
            player.seek(seconds);
        }
    }

    pub fn set_rate(&mut self, rate: f64) {
        // GStreamer playbin takes up to 4×; tdesktop's voice list tops at 3×.
        let rate = rate.clamp(0.5, 4.0);
        self.rate = rate;
        if let Source::Video(player) | Source::Audio(player) = &mut self.source {
            player.set_rate(rate);
        }
    }

    /// Muting silences the player without losing the level.
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.set_volume(self.volume);
    }

    /// 0.0..=1.0.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Source::Video(player) | Source::Audio(player) = &mut self.source {
            player.set_muted(self.muted);
            player.set_volume(self.volume);
        }
    }

    pub fn ended(&self) -> bool {
        match &self.source {
            Source::Video(player) | Source::Audio(player) => player.ended(),
            Source::Gif { .. } => false,
        }
    }

    pub fn tick(&mut self, ctx: &Context) -> Result<(), String> {
        let image = match &mut self.source {
            Source::Gif {
                frames,
                next,
                index,
            } => {
                if self.gif_paused {
                    return Ok(());
                }
                let now = Instant::now();
                if now < *next {
                    ctx.request_repaint_after(*next - now);
                    return Ok(());
                }
                let (image, delay) = &frames[*index];
                *next = now + *delay;
                *index = (*index + 1) % frames.len();
                ctx.request_repaint_after(*delay);
                Some(image.clone())
            }
            Source::Video(player) => {
                let frame = player.frame();
                if let Some(error) = player.error() {
                    return Err(error);
                }
                ctx.request_repaint_after(Duration::from_millis(33));
                frame.map(|frame| {
                    ColorImage::from_rgba_unmultiplied(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgba,
                    )
                })
            }
            Source::Audio(player) => {
                if let Some(error) = player.error() {
                    return Err(error);
                }
                if !player.is_paused() && !player.ended() {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                None
            }
        };
        if let Some(image) = image {
            upload(ctx, &mut self.texture, "mídia da conversa", image);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_real_gif_frames_for_muted_playback() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("motion.gif");
        std::fs::write(&path, crate::GIF).unwrap();
        let Clip::Gif(frames) = prepare(path).unwrap() else {
            panic!("expected decoded GIF frames");
        };
        assert!(frames.len() > 1);
        assert!(frames.iter().all(|(image, delay)| {
            image.size[0] <= 480 && image.size[1] <= 350 && *delay >= Duration::from_millis(20)
        }));
    }

    #[test]
    fn toggles_gif_pause_and_keeps_voice_speeds_above_two() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("motion.gif");
        std::fs::write(&path, crate::GIF).unwrap();
        let mut playback = Playback::open(prepare(path).unwrap(), true).unwrap();
        playback.toggle();
        assert!(playback.is_paused());
        playback.toggle();
        assert!(!playback.is_paused());
        playback.set_rate(VOICE_SPEEDS[4]);
        assert_eq!(playback.rate, 3.0);
        playback.set_volume(2.0);
        assert_eq!(playback.volume, 1.0);
        playback.set_muted(true);
        assert!(playback.muted);
    }
}
