use std::collections::HashMap;

use eframe::egui::{
    self, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Ui, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    // Navigation / Shell
    Menu,
    Search,
    Close,
    Back,
    InfoSidebar,
    More,
    // Chat / Dialog status & types
    Group,
    Channel,
    Bot,
    Pin,
    Unpin,
    Mute,
    Unmute,
    Archive,
    Unarchive,
    Read,
    Unread,
    // Composer
    Attach,
    BotCommands,
    Emoji,
    Mic,
    Send,
    Schedule,
    SaveCheck,
    // Message actions / Menus
    Reply,
    Edit,
    Forward,
    Copy,
    Save,
    Link,
    Report,
    Select,
    Delete,
    Clear,
    Leave,
    // Floating / Folder / Info / Drawer
    DownArrow,
    MentionAt,
    AllChats,
    Folder,
    Contacts,
    Saved,
    Settings,
    Animations,
    Lock,
    LogOut,
    Photo,
    Video,
    File,
    Location,
    Dice,
    Audio,
    Voice,
    Gif,
    Sticker,
    Poll,
    Contact,
    Refresh,
    Wallpaper,
}

#[derive(Clone, Default)]
struct SvgTextureCache(HashMap<(Icon, u16), TextureHandle>);

macro_rules! svg {
    ($path:literal) => {
        include_str!(concat!(
            "../assets/telegram-desktop-icons/Telegram/Resources/icons/",
            $path
        ))
    };
}

/// Telegram Desktop SVG for `icon`, if upstream ships one. The remaining glyphs
/// exist upstream only as PNG and keep the drawings in [`draw`].
fn svg_source(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Menu => svg!("wallet/menu_bars.svg"),
        Icon::Close => svg!("menu/rich/cancel.svg"),
        Icon::InfoSidebar => svg!("chat/menu_sidebar1.svg"),
        Icon::Mute => svg!("profile/mute.svg"),
        Icon::Unmute => svg!("profile/unmute.svg"),
        Icon::Attach => svg!("menu/rich/media_add.svg"),
        Icon::Emoji => svg!("menu/rich/emoji.svg"),
        Icon::Send => svg!("menu/rich/send.svg"),
        Icon::SaveCheck => svg!("menu/rich/save.svg"),
        Icon::Edit => svg!("profile/edit_info.svg"),
        Icon::Link => svg!("menu/rich/link.svg"),
        Icon::Report => svg!("profile/report.svg"),
        Icon::Leave => svg!("profile/leave.svg"),
        Icon::MentionAt => svg!("dialogs/dialogs_chatlist_mention.svg"),
        Icon::AllChats => svg!("folders/svg/folders_all.svg"),
        Icon::Folder => svg!("folders/svg/folders_custom.svg"),
        Icon::Lock => svg!("folders/svg/folders_private.svg"),
        Icon::Settings => svg!("folders/svg/section_settings.svg"),
        Icon::Photo => svg!("local_storage/photos.svg"),
        Icon::Video => svg!("local_storage/videos.svg"),
        Icon::File => svg!("local_storage/documents.svg"),
        Icon::Location => svg!("menu/rich/location.svg"),
        Icon::Dice => svg!("chat/mini_roll.svg"),
        Icon::Audio => svg!("menu/rich/audio.svg"),
        Icon::Sticker => svg!("local_storage/stickers.svg"),
        Icon::Poll => svg!("poll/general/outline_poll_add.svg"),
        Icon::Contact => svg!("chat/large_user_tag.svg"),
        Icon::Refresh => svg!("chat/refresh.svg"),
        _ => return None,
    })
}

fn svg_texture(p: &Painter, icon: Icon, svg: &str, size: f32) -> Option<TextureHandle> {
    let pixels = (size * p.pixels_per_point()).round().clamp(1.0, 512.0) as u16;
    let key = (icon, pixels);
    let cache_id = egui::Id::unique("oxigram.telegram-desktop-svg-icons");
    if let Some(texture) = p.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<SvgTextureCache>(cache_id)
            .0
            .get(&key)
            .cloned()
    }) {
        return Some(texture);
    }

    let image = rasterize_svg(svg, pixels)?;
    let texture = p.ctx().load_texture(
        format!("telegram-desktop-{icon:?}-{pixels}"),
        image,
        TextureOptions::LINEAR,
    );
    p.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<SvgTextureCache>(cache_id)
            .0
            .insert(key, texture.clone());
    });
    Some(texture)
}

/// Rasterizes `svg` into a `size` px square, scaled uniformly and centered so
/// non-square glyphs keep their aspect, as white with the SVG's alpha.
fn rasterize_svg(svg: &str, size: u16) -> Option<egui::ColorImage> {
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &resvg::usvg::Options::default())
        .ok()?;
    let size_px = u32::from(size);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size_px, size_px)?;
    let svg_size = tree.size();
    let scale = size_px as f32 / svg_size.width().max(svg_size.height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
            (size_px as f32 - svg_size.width() * scale) / 2.0,
            (size_px as f32 - svg_size.height() * scale) / 2.0,
        ),
        &mut pixmap.as_mut(),
    );

    let mut rgba = pixmap.data().to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[..3].fill(255);
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [usize::from(size), usize::from(size)],
        &rgba,
    ))
}

pub fn draw(p: &Painter, center: Pos2, icon: Icon, size: f32, color: Color32) {
    if let Some(svg) = svg_source(icon)
        && let Some(texture) = svg_texture(p, icon, svg, size)
    {
        p.image(
            texture.id(),
            Rect::from_center_size(center, vec2(size, size)),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            color,
        );
        return;
    }

    let s = size / 20.0;
    let stroke = Stroke::new((1.65 * s).max(1.2), color);
    let thin = Stroke::new((1.35 * s).max(1.0), color);
    let pt = |x: f32, y: f32| center + vec2(x * s, y * s);
    let poly = |pts: &[(f32, f32)], st: Stroke| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| pt(x, y)).collect(),
            st,
        ));
    };
    let closed = |pts: &[(f32, f32)], st: Stroke| {
        p.add(Shape::closed_line(
            pts.iter().map(|&(x, y)| pt(x, y)).collect(),
            st,
        ));
    };
    let rect_s = |cx: f32, cy: f32, w: f32, h: f32, r: f32, st: Stroke| {
        p.rect_stroke(
            Rect::from_center_size(pt(cx, cy), vec2(w * s, h * s)),
            r * s,
            st,
            StrokeKind::Middle,
        );
    };

    match icon {
        Icon::Search => {
            p.circle_stroke(pt(-1.5, -1.5), 5.6 * s, stroke);
            poly(&[(2.7, 2.7), (7.2, 7.2)], stroke);
        }
        Icon::Back => {
            poly(&[(-7.0, 0.0), (7.0, 0.0)], stroke);
            poly(&[(-1.0, -6.0), (-7.0, 0.0), (-1.0, 6.0)], stroke);
        }
        Icon::More => {
            for y in [-5.2, 0.0, 5.2] {
                p.circle_filled(pt(0.0, y), 1.45 * s, color);
            }
        }
        Icon::Group => {
            p.circle_filled(pt(-2.8, -3.2), 2.8 * s, color);
            p.add(Shape::convex_polygon(
                vec![
                    pt(-8.0, 5.5),
                    pt(-7.0, 1.5),
                    pt(-2.8, 0.5),
                    pt(1.4, 1.5),
                    pt(2.4, 5.5),
                ],
                color,
                Stroke::NONE,
            ));
            p.circle_filled(pt(3.8, -2.5), 2.2 * s, color);
            p.add(Shape::convex_polygon(
                vec![pt(2.0, 1.0), pt(6.4, 1.6), pt(7.8, 5.5), pt(3.2, 5.5)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Channel => {
            p.add(Shape::convex_polygon(
                vec![
                    pt(-7.0, -2.2),
                    pt(-2.5, -2.2),
                    pt(4.8, -6.4),
                    pt(4.8, 5.6),
                    pt(-2.5, 1.6),
                    pt(-7.0, 1.6),
                ],
                color,
                Stroke::NONE,
            ));
            poly(&[(-4.6, 1.8), (-3.2, 6.2)], Stroke::new(2.0 * s, color));
            poly(&[(6.8, -2.2), (8.2, -0.4), (6.8, 1.4)], thin);
        }
        Icon::Bot => {
            rect_s(0.0, 1.0, 14.0, 10.5, 3.0, stroke);
            poly(&[(0.0, -4.3), (0.0, -7.2)], stroke);
            p.circle_filled(pt(0.0, -7.5), 1.2 * s, color);
            p.circle_filled(pt(-3.0, 1.0), 1.3 * s, color);
            p.circle_filled(pt(3.0, 1.0), 1.3 * s, color);
        }
        Icon::Pin => {
            closed(
                &[
                    (-3.5, -6.8),
                    (3.5, -6.8),
                    (2.5, -0.8),
                    (5.5, 2.2),
                    (-5.5, 2.2),
                    (-2.5, -0.8),
                ],
                thin,
            );
            poly(&[(0.0, 2.2), (0.0, 7.6)], stroke);
        }
        Icon::Unpin => {
            draw(p, center, Icon::Pin, size, color);
            poly(&[(-7.0, -7.0), (7.0, 7.0)], stroke);
        }
        Icon::Archive => {
            rect_s(0.0, -4.5, 15.0, 3.8, 1.2, thin);
            rect_s(0.0, 2.2, 13.0, 9.6, 1.4, thin);
            poly(&[(-2.5, 1.0), (2.5, 1.0)], stroke);
        }
        Icon::Unarchive => {
            rect_s(0.0, -4.5, 15.0, 3.8, 1.2, thin);
            rect_s(0.0, 2.2, 13.0, 9.6, 1.4, thin);
            poly(&[(0.0, 5.0), (0.0, -0.5)], thin);
            poly(&[(-2.5, 1.8), (0.0, -0.8), (2.5, 1.8)], thin);
        }
        Icon::Read => {
            poly(&[(-8.0, 0.5), (-4.5, 4.2), (1.8, -3.8)], stroke);
            poly(&[(-1.0, 2.5), (1.0, 4.2), (7.5, -3.8)], stroke);
        }
        Icon::Unread => {
            p.circle_filled(center, 4.8 * s, color);
        }
        Icon::BotCommands => {
            rect_s(0.0, 0.0, 15.0, 15.0, 3.5, stroke);
            poly(&[(-2.2, 4.2), (2.2, -4.2)], stroke);
        }
        Icon::Mic => {
            rect_s(0.0, -2.6, 5.8, 9.2, 2.9, stroke);
            poly(
                &[
                    (-5.8, -1.5),
                    (-5.4, 2.0),
                    (-3.0, 4.2),
                    (0.0, 4.8),
                    (3.0, 4.2),
                    (5.4, 2.0),
                    (5.8, -1.5),
                ],
                thin,
            );
            poly(&[(0.0, 4.8), (0.0, 8.0)], stroke);
            poly(&[(-3.2, 8.0), (3.2, 8.0)], stroke);
        }
        Icon::Voice => draw(p, center, Icon::Mic, size, color),
        Icon::Schedule => {
            rect_s(0.0, 1.0, 15.0, 14.0, 2.0, thin);
            poly(&[(-7.0, -3.0), (7.0, -3.0)], thin);
            poly(&[(-3.8, -7.0), (-3.8, -4.0)], stroke);
            poly(&[(3.8, -7.0), (3.8, -4.0)], stroke);
            p.circle_stroke(pt(0.0, 2.0), 3.2 * s, thin);
            poly(&[(0.0, 2.0), (0.0, 0.0), (1.8, -0.8)], thin);
        }
        Icon::Reply | Icon::Forward => {
            let dir = if matches!(icon, Icon::Reply) { -1.0 } else { 1.0 };
            poly(
                &[
                    (-6.8 * dir, 5.0),
                    (-6.8 * dir, 0.8),
                    (-3.0 * dir, -2.0),
                    (6.8 * dir, -2.0),
                ],
                stroke,
            );
            poly(
                &[(2.0 * dir, -6.5), (6.8 * dir, -2.0), (2.0 * dir, 2.5)],
                stroke,
            );
        }
        Icon::Copy => {
            poly(&[(-6.0, 3.8), (-6.0, -6.8), (2.8, -6.8)], thin);
            rect_s(2.4, 1.8, 9.0, 10.8, 1.8, thin);
        }
        Icon::Save => {
            poly(&[(-6.8, 2.0), (-6.8, 6.8), (6.8, 6.8), (6.8, 2.0)], stroke);
            poly(&[(0.0, -6.8), (0.0, 3.0)], stroke);
            poly(&[(-3.8, -0.8), (0.0, 3.0), (3.8, -0.8)], stroke);
        }
        Icon::Select => {
            p.circle_stroke(center, 7.2 * s, stroke);
            poly(&[(-3.8, 0.0), (-1.0, 2.8), (4.0, -2.4)], stroke);
        }
        Icon::Delete | Icon::Clear => {
            poly(&[(-7.2, -4.0), (7.2, -4.0)], stroke);
            poly(&[(-5.6, -4.0), (-4.8, 6.8), (4.8, 6.8), (5.6, -4.0)], thin);
            poly(&[(-2.8, -4.0), (-2.8, -6.8), (2.8, -6.8), (2.8, -4.0)], thin);
            if matches!(icon, Icon::Clear) {
                poly(&[(-1.8, -1.0), (-1.4, 4.2)], thin);
                poly(&[(1.8, -1.0), (1.4, 4.2)], thin);
            }
        }
        Icon::DownArrow => {
            poly(&[(-5.2, -1.8), (0.0, 3.6), (5.2, -1.8)], Stroke::new(1.9 * s, color));
        }
        Icon::Saved => {
            closed(
                &[(-5.5, -7.0), (5.5, -7.0), (5.5, 7.0), (0.0, 3.4), (-5.5, 7.0)],
                stroke,
            );
        }
        Icon::Animations => {
            p.circle_stroke(center, 6.4 * s, thin);
            p.circle_filled(pt(0.0, -6.4), 1.5 * s, color);
            p.circle_filled(pt(5.5, 3.2), 1.5 * s, color);
            p.circle_filled(pt(-5.5, 3.2), 1.5 * s, color);
            poly(&[(-2.4, -1.8), (0.0, 0.8), (2.7, -2.2)], thin);
        }
        Icon::LogOut => {
            rect_s(-3.6, 0.0, 8.0, 15.0, 1.0, thin);
            poly(&[(0.0, 0.0), (8.0, 0.0)], stroke);
            poly(&[(4.8, -3.2), (8.0, 0.0), (4.8, 3.2)], stroke);
        }
        Icon::Contacts => {
            p.circle_stroke(pt(0.0, -3.5), 3.4 * s, stroke);
            poly(
                &[(-6.8, 6.5), (-5.5, 2.5), (-2.0, 1.2), (2.0, 1.2), (5.5, 2.5), (6.8, 6.5)],
                stroke,
            );
        }
        Icon::Gif => {
            rect_s(0.0, 0.0, 16.0, 11.5, 2.5, thin);
            p.text(
                center,
                egui::Align2::CENTER_CENTER,
                "GIF",
                egui::FontId::proportional(7.5 * s),
                color,
            );
        }
        Icon::Wallpaper => {
            rect_s(0.0, 0.0, 14.5, 14.5, 2.5, thin);
            poly(&[(-4.0, -4.0), (4.0, 4.0)], thin);
            poly(&[(4.0, -4.0), (-4.0, 4.0)], thin);
        }
        // Rendered from SVG above; unreachable.
        Icon::Menu
        | Icon::Close
        | Icon::InfoSidebar
        | Icon::Mute
        | Icon::Unmute
        | Icon::Attach
        | Icon::Emoji
        | Icon::Send
        | Icon::SaveCheck
        | Icon::Edit
        | Icon::Link
        | Icon::Report
        | Icon::Leave
        | Icon::MentionAt
        | Icon::AllChats
        | Icon::Folder
        | Icon::Lock
        | Icon::Settings
        | Icon::Photo
        | Icon::Video
        | Icon::File
        | Icon::Location
        | Icon::Dice
        | Icon::Audio
        | Icon::Sticker
        | Icon::Poll
        | Icon::Contact
        | Icon::Refresh => {}
    }
}

pub fn button(
    ui: &mut Ui,
    rect: Rect,
    id: &'static str,
    icon: Icon,
    color: Color32,
    hover_color: Color32,
    hover_bg: Color32,
    active_bg: Option<Color32>,
    enabled: bool,
) -> Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let hovered = enabled && response.hovered();
    if let Some(bg) = active_bg {
        ui.painter().circle_filled(rect.center(), rect.height().min(rect.width()) * 0.48, bg);
    } else if hovered {
        ui.painter().circle_filled(rect.center(), rect.height().min(rect.width()) * 0.48, hover_bg);
    }
    let glyph_color = if !enabled {
        color.gamma_multiply(0.45)
    } else if hovered {
        hover_color
    } else {
        color
    };
    draw(ui.painter(), rect.center(), icon, 19.0, glyph_color);
    response
}
