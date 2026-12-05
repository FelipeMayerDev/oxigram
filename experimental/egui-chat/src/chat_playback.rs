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
}

enum Source {
    Gif {
        frames: Vec<(ColorImage, Duration)>,
        next: Instant,
        index: usize,
    },
    Video(Box<dyn video::Player>),
}

impl Playback {
    pub fn open(clip: Clip) -> Result<Self, String> {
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
                    muted: true,
                    max_width: 480,
                    max_height: 350,
                },
            )?),
        };
        Ok(Self {
            source,
            texture: None,
            rate: 1.0,
        })
    }

    pub fn is_paused(&self) -> bool {
        match &self.source {
            Source::Gif { .. } => false,
            Source::Video(player) => player.is_paused(),
        }
    }

    pub fn toggle(&mut self) {
        if let Source::Video(player) = &mut self.source {
            if player.is_paused() {
                player.play();
            } else {
                player.pause();
            }
        }
    }

    pub fn position(&self) -> f64 {
        match &self.source {
            Source::Gif { .. } => 0.0,
            Source::Video(player) => player.position(),
        }
    }

    pub fn duration(&self) -> f64 {
        match &self.source {
            Source::Gif { .. } => 0.0,
            Source::Video(player) => player.duration(),
        }
    }

    pub fn seek(&mut self, seconds: f64) {
        if let Source::Video(player) = &mut self.source {
            player.seek(seconds);
        }
    }

    pub fn set_rate(&mut self, rate: f64) {
        let rate = rate.clamp(0.5, 2.0);
        self.rate = rate;
        if let Source::Video(player) = &mut self.source {
            player.set_rate(rate);
        }
    }

    pub fn tick(&mut self, ctx: &Context) -> Result<(), String> {
        let image = match &mut self.source {
            Source::Gif {
                frames,
                next,
                index,
            } => {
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
}
