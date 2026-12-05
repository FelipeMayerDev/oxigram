use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{Color32, Context, Id};
use serde::{Deserialize, Deserializer, de};

pub const INTERFACE_SCALES: [u32; 12] = [75, 85, 93, 100, 112, 125, 150, 175, 200, 225, 250, 300];

fn user_interface_scale_id() -> Id {
    Id::unique("oxigram-user-interface-scale")
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub colors: Palette,
    pub metrics: Metrics,
    pub typography: Typography,
    pub tooltip: TooltipStyle,
    pub photo_menu: PhotoMenuStyle,
    pub sidebar_icons: SidebarIconsStyle,
}

impl Default for Theme {
    fn default() -> Self {
        DEFAULT_THEME
    }
}

/// Canonical Telegram Desktop 7.3.2 Night theme (`night.tdesktop-theme`).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Palette {
    #[serde(deserialize_with = "color")]
    pub window_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub history_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub history_scrollbar_handle: Color32,
    #[serde(deserialize_with = "color")]
    pub history_scrollbar_track: Color32,
    #[serde(deserialize_with = "color")]
    pub input_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub hover_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub active_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub border: Color32,
    #[serde(deserialize_with = "color")]
    pub divider: Color32,
    #[serde(deserialize_with = "color")]
    pub text: Color32,
    #[serde(deserialize_with = "color")]
    pub text_out: Color32,
    #[serde(deserialize_with = "color")]
    pub muted: Color32,
    #[serde(deserialize_with = "color")]
    pub date_list: Color32,
    #[serde(deserialize_with = "color")]
    pub date_in: Color32,
    #[serde(deserialize_with = "color")]
    pub date_out: Color32,
    #[serde(deserialize_with = "color")]
    pub accent: Color32,
    #[serde(deserialize_with = "color")]
    pub window_active: Color32,
    #[serde(deserialize_with = "color")]
    pub active_button: Color32,
    #[serde(deserialize_with = "color")]
    pub danger: Color32,
    #[serde(deserialize_with = "color")]
    pub draft: Color32,
    #[serde(deserialize_with = "color")]
    pub bubble_in: Color32,
    #[serde(deserialize_with = "color")]
    pub bubble_out: Color32,
    #[serde(deserialize_with = "color")]
    pub bubble_selected: Color32,
    #[serde(deserialize_with = "color")]
    pub reply_in_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub reply_out_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub reply_in_bar: Color32,
    #[serde(deserialize_with = "color")]
    pub reply_out_bar: Color32,
    #[serde(deserialize_with = "color")]
    pub link_in: Color32,
    #[serde(deserialize_with = "color")]
    pub link_out: Color32,
    #[serde(deserialize_with = "color")]
    pub mono_in: Color32,
    #[serde(deserialize_with = "color")]
    pub mono_out: Color32,
    #[serde(deserialize_with = "color")]
    pub code_in_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub code_out_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub spoiler_in_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub spoiler_out_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub service_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub badge: Color32,
    #[serde(deserialize_with = "color")]
    pub badge_muted: Color32,
    #[serde(deserialize_with = "color")]
    pub fab_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub fab_hover: Color32,
    #[serde(deserialize_with = "color")]
    pub fab_fg: Color32,
    #[serde(deserialize_with = "color")]
    pub rail_bg: Color32,
    #[serde(deserialize_with = "color")]
    pub rail_active: Color32,
    #[serde(deserialize_with = "color")]
    pub rail_fg: Color32,
    #[serde(deserialize_with = "color")]
    pub menu_icon: Color32,
    #[serde(deserialize_with = "color")]
    pub menu_icon_hover: Color32,
    #[serde(deserialize_with = "color")]
    pub sent_tick: Color32,
    #[serde(deserialize_with = "color")]
    pub list_sender: Color32,
}

impl Default for Palette {
    fn default() -> Self {
        DEFAULT_THEME.colors
    }
}

/// Canonical Telegram Desktop 7.3.2 layout metrics (100% base units).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metrics {
    pub top_bar_height: f32,
    pub composer_height: f32,
    pub dialog_row_height: f32,
    pub dialog_avatar: f32,
    pub dialog_avatar_left: f32,
    pub dialog_avatar_top: f32,
    pub dialog_name_left: f32,
    pub dialog_name_top: f32,
    pub dialog_preview_top: f32,
    pub dialog_date_top: f32,
    pub dialog_right_padding: f32,
    pub dialog_badge_top: f32,
    pub search_height: f32,
    pub search_radius: f32,
    pub bubble_max_width: f32,
    pub bubble_radius_large: f32,
    pub bubble_radius_small: f32,
    pub bubble_pad_x: f32,
    pub bubble_pad_y: f32,
    pub bubble_gap_grouped: f32,
    pub bubble_gap: f32,
    pub chat_avatar: f32,
    pub sidebar_default_width: f32,
    pub info_panel_width: f32,
    /// Maps Telegram Desktop style pixels to the reference logical point size.
    pub style_scale: f32,
    /// User-facing Telegram Desktop scale percentage.
    pub interface_scale: u32,
    /// Full history scrollbar width when hovered, in logical points.
    pub history_scrollbar_width: f32,
    /// Narrow overlay width while the history is hovered, in logical points.
    pub history_scrollbar_idle_width: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        DEFAULT_THEME.metrics
    }
}

/// Open Sans sizes from Telegram Desktop's shared and dialog style sheets.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Typography {
    pub small: f32,
    pub body: f32,
    pub button: f32,
    pub menu: f32,
    pub heading: f32,
    pub title: f32,
    pub dialog_name: f32,
    pub dialog_preview: f32,
    pub dialog_date: f32,
    pub message: f32,
    pub sender_name: f32,
    pub reply: f32,
    pub caption: f32,
    pub metadata: f32,
    pub badge: f32,
    pub tiny: f32,
    pub monospace: f32,
}

impl Default for Typography {
    fn default() -> Self {
        DEFAULT_THEME.typography
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TooltipStyle {
    #[serde(deserialize_with = "color")]
    pub background: Color32,
    #[serde(deserialize_with = "color")]
    pub border: Color32,
    pub corner_radius: u8,
    pub delay_ms: u32,
}

impl Default for TooltipStyle {
    fn default() -> Self {
        DEFAULT_THEME.tooltip
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PhotoMenuStyle {
    #[serde(deserialize_with = "color")]
    pub background: Color32,
    #[serde(deserialize_with = "color")]
    pub border: Color32,
    #[serde(deserialize_with = "color")]
    pub hover: Color32,
    #[serde(deserialize_with = "color")]
    pub text: Color32,
    #[serde(deserialize_with = "color")]
    pub muted: Color32,
    #[serde(deserialize_with = "color")]
    pub accent: Color32,
    #[serde(deserialize_with = "color")]
    pub danger: Color32,
    #[serde(deserialize_with = "color")]
    pub reactions_fill: Color32,
    pub width: f32,
    pub row_height: f32,
    pub reaction_size: f32,
    pub corner_radius: u8,
    pub row_radius: u8,
    pub padding: i8,
}

impl Default for PhotoMenuStyle {
    fn default() -> Self {
        DEFAULT_THEME.photo_menu
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidebarIconsStyle {
    #[serde(deserialize_with = "color")]
    pub archive_avatar: Color32,
    #[serde(deserialize_with = "color")]
    pub saved_avatar_top: Color32,
    #[serde(deserialize_with = "color")]
    pub saved_avatar_bottom: Color32,
    #[serde(deserialize_with = "color")]
    pub glyph: Color32,
    pub special_avatar_radius: f32,
}

impl Default for SidebarIconsStyle {
    fn default() -> Self {
        DEFAULT_THEME.sidebar_icons
    }
}

pub const DEFAULT_THEME: Theme = Theme {
    colors: Palette {
        window_bg: Color32::from_rgb(0x17, 0x21, 0x2B),
        history_bg: Color32::from_rgb(0x0E, 0x16, 0x21),
        history_scrollbar_handle: Color32::from_rgb(0x2E, 0x34, 0x3C),
        history_scrollbar_track: Color32::from_rgb(0x0E, 0x16, 0x21),
        input_bg: Color32::from_rgb(0x24, 0x2F, 0x3D),
        hover_bg: Color32::from_rgb(0x20, 0x2B, 0x36),
        active_bg: Color32::from_rgb(0x2B, 0x52, 0x78),
        border: Color32::from_rgb(0x0A, 0x12, 0x1B),
        divider: Color32::from_rgb(0x11, 0x1A, 0x24),
        text: Color32::from_rgb(0xF5, 0xF5, 0xF5),
        text_out: Color32::from_rgb(0xE4, 0xEC, 0xF2),
        muted: Color32::from_rgb(0x7F, 0x91, 0xA4),
        date_list: Color32::from_rgb(0x86, 0x96, 0xA8),
        date_in: Color32::from_rgb(0x6D, 0x7F, 0x8F),
        date_out: Color32::from_rgb(0x7D, 0xA8, 0xD3),
        accent: Color32::from_rgb(0x6A, 0xB3, 0xF3),
        window_active: Color32::from_rgb(0x52, 0x88, 0xC1),
        active_button: Color32::from_rgb(0x2F, 0x6E, 0xA5),
        danger: Color32::from_rgb(0xEC, 0x39, 0x42),
        draft: Color32::from_rgb(0xFF, 0x52, 0x5D),
        bubble_in: Color32::from_rgb(0x18, 0x25, 0x33),
        bubble_out: Color32::from_rgb(0x2B, 0x52, 0x78),
        bubble_selected: Color32::from_rgb(0x2E, 0x70, 0xA5),
        reply_in_bg: Color32::from_rgb(0x21, 0x32, 0x45),
        reply_out_bg: Color32::from_rgb(0x32, 0x5E, 0x87),
        reply_in_bar: Color32::from_rgb(0x42, 0x9B, 0xDB),
        reply_out_bar: Color32::from_rgb(0x65, 0xB9, 0xF4),
        link_in: Color32::from_rgb(0x70, 0xBA, 0xF5),
        link_out: Color32::from_rgb(0x83, 0xCA, 0xFF),
        mono_in: Color32::from_rgb(0x5A, 0x8C, 0xB7),
        mono_out: Color32::from_rgb(0xAE, 0xD1, 0xF3),
        code_in_bg: Color32::from_rgba_unmultiplied_const(0x0E, 0x16, 0x21, 0x90),
        code_out_bg: Color32::from_rgba_unmultiplied_const(0x14, 0x2B, 0x42, 0x90),
        spoiler_in_bg: Color32::from_rgb(0x36, 0x4B, 0x61),
        spoiler_out_bg: Color32::from_rgb(0x49, 0x76, 0xA2),
        service_bg: Color32::from_rgba_premultiplied(0x1B, 0x28, 0x36, 0xD5),
        badge: Color32::from_rgb(0x40, 0x82, 0xBC),
        badge_muted: Color32::from_rgb(0x3E, 0x54, 0x6A),
        fab_bg: Color32::from_rgb(0x1D, 0x2B, 0x3A),
        fab_hover: Color32::from_rgb(0x24, 0x34, 0x46),
        fab_fg: Color32::from_rgb(0xAD, 0xB4, 0xBA),
        rail_bg: Color32::from_rgb(0x0E, 0x16, 0x21),
        rail_active: Color32::from_rgb(0x25, 0x30, 0x3E),
        rail_fg: Color32::from_rgb(0x76, 0x8C, 0x9E),
        menu_icon: Color32::from_rgb(0x6C, 0x78, 0x83),
        menu_icon_hover: Color32::from_rgb(0xDC, 0xDC, 0xDC),
        sent_tick: Color32::from_rgb(0x6B, 0xBF, 0xFF),
        list_sender: Color32::from_rgb(0x73, 0xB9, 0xF5),
    },
    metrics: Metrics {
        top_bar_height: 54.0,
        composer_height: 46.0,
        dialog_row_height: 62.0,
        dialog_avatar: 46.0,
        dialog_avatar_left: 10.0,
        dialog_avatar_top: 8.0,
        dialog_name_left: 68.0,
        dialog_name_top: 10.0,
        dialog_preview_top: 34.0,
        dialog_date_top: 12.0,
        dialog_right_padding: 10.0,
        dialog_badge_top: 42.0,
        search_height: 35.0,
        search_radius: 18.0,
        bubble_max_width: 430.0,
        bubble_radius_large: 16.0,
        bubble_radius_small: 6.0,
        bubble_pad_x: 11.0,
        bubble_pad_y: 8.0,
        bubble_gap_grouped: 2.5,
        bubble_gap: 8.0,
        chat_avatar: 33.0,
        sidebar_default_width: 473.0,
        info_panel_width: 322.0,
        style_scale: 0.74,
        interface_scale: 150,
        history_scrollbar_width: 10.0,
        history_scrollbar_idle_width: 3.0,
    },
    typography: Typography {
        small: 12.0,
        body: 13.0,
        button: 13.0,
        menu: 13.0,
        heading: 15.0,
        title: 14.0,
        dialog_name: 13.0,
        dialog_preview: 13.0,
        dialog_date: 12.0,
        message: 13.0,
        sender_name: 13.0,
        reply: 12.0,
        caption: 12.5,
        metadata: 11.5,
        badge: 11.0,
        tiny: 10.0,
        monospace: 12.5,
    },
    tooltip: TooltipStyle {
        background: Color32::from_rgb(0x17, 0x21, 0x2B),
        border: Color32::from_rgb(0x11, 0x1A, 0x24),
        corner_radius: 4,
        delay_ms: 600,
    },
    photo_menu: PhotoMenuStyle {
        background: Color32::from_rgb(0x17, 0x21, 0x2B),
        border: Color32::from_rgb(0x0F, 0x19, 0x23),
        hover: Color32::from_rgb(0x20, 0x2B, 0x36),
        text: Color32::from_rgb(0xF5, 0xF5, 0xF5),
        muted: Color32::from_rgb(0x6C, 0x78, 0x83),
        accent: Color32::from_rgb(0x6A, 0xB3, 0xF3),
        danger: Color32::from_rgb(0xEC, 0x39, 0x42),
        reactions_fill: Color32::from_rgb(0x24, 0x2F, 0x3D),
        width: 248.0,
        row_height: 34.0,
        reaction_size: 29.0,
        corner_radius: 10,
        row_radius: 6,
        padding: 5,
    },
    sidebar_icons: SidebarIconsStyle {
        archive_avatar: Color32::from_rgb(0x3E, 0x54, 0x6A),
        saved_avatar_top: Color32::from_rgb(0x6A, 0xB3, 0xF3),
        saved_avatar_bottom: Color32::from_rgb(0x40, 0x82, 0xBC),
        glyph: Color32::WHITE,
        special_avatar_radius: 23.0,
    },
};

fn color<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color32, D::Error> {
    let value = String::deserialize(deserializer)?;
    Color32::from_hex(&value)
        .map_err(|_| de::Error::custom(format!("cor hexadecimal inválida: {value}")))
}

pub fn current(ctx: &Context) -> Theme {
    ctx.data(|data| data.get_temp(Id::NULL))
        .unwrap_or(DEFAULT_THEME)
}

pub fn update(ctx: &Context, f: impl FnOnce(&mut Theme)) {
    let mut theme = current(ctx);
    f(&mut theme);
    ctx.data_mut(|data| {
        data.insert_temp(Id::NULL, theme);
    });
}

pub fn set_user_interface_scale(ctx: &Context, scale: u32) {
    if !INTERFACE_SCALES.contains(&scale) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(user_interface_scale_id(), scale));
    let mut theme = current(ctx);
    theme.metrics.interface_scale = scale;
    ctx.data_mut(|data| {
        data.insert_temp(Id::NULL, theme);
    });
    crate::appearance::apply_theme(ctx, theme);
}

const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub struct Watcher {
    path: PathBuf,
    next_check: Instant,
    observed: Option<Result<String, io::ErrorKind>>,
}

impl Watcher {
    pub fn new() -> Self {
        Self {
            path: std::env::var_os("OXIGRAM_EGUI_THEME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("theme.json")),
            next_check: Instant::now(),
            observed: None,
        }
    }

    pub fn poll(&mut self, ctx: &Context) {
        let now = Instant::now();
        if now < self.next_check {
            ctx.request_repaint_after(self.next_check - now);
            return;
        }
        self.next_check = now + POLL_INTERVAL;
        ctx.request_repaint_after(POLL_INTERVAL);

        let observed = std::fs::read_to_string(&self.path).map_err(|error| error.kind());
        if self.observed.as_ref() == Some(&observed) {
            return;
        }
        let theme = match &observed {
            Ok(contents) => serde_json::from_str::<Theme>(contents)
                .map_err(|error| error.to_string())
                .and_then(Theme::validate),
            Err(error) => Err(io::Error::from(*error).to_string()),
        };
        self.observed = Some(observed);
        match theme {
            Ok(mut theme) => {
                if let Some(scale) =
                    ctx.data(|data| data.get_temp::<u32>(user_interface_scale_id()))
                {
                    theme.metrics.interface_scale = scale;
                }
                ctx.data_mut(|data| {
                    data.insert_temp(Id::NULL, theme);
                });
                crate::appearance::apply_theme(ctx, theme);
            }
            Err(error) => eprintln!(
                "Tema do Oxigram ({}) ignorado. {error}",
                self.path.display()
            ),
        }
    }
}

impl Theme {
    fn validate(self) -> Result<Self, String> {
        let photo_menu = self.photo_menu;
        let metrics = self.metrics;
        for (name, value) in [
            ("photo_menu.width", photo_menu.width),
            ("photo_menu.row_height", photo_menu.row_height),
            ("photo_menu.reaction_size", photo_menu.reaction_size),
            (
                "sidebar_icons.special_avatar_radius",
                self.sidebar_icons.special_avatar_radius,
            ),
            ("metrics.top_bar_height", metrics.top_bar_height),
            ("metrics.composer_height", metrics.composer_height),
            ("metrics.dialog_row_height", metrics.dialog_row_height),
            ("metrics.dialog_avatar", metrics.dialog_avatar),
            ("metrics.dialog_avatar_left", metrics.dialog_avatar_left),
            ("metrics.dialog_avatar_top", metrics.dialog_avatar_top),
            ("metrics.dialog_name_left", metrics.dialog_name_left),
            ("metrics.dialog_name_top", metrics.dialog_name_top),
            ("metrics.dialog_preview_top", metrics.dialog_preview_top),
            ("metrics.dialog_date_top", metrics.dialog_date_top),
            ("metrics.dialog_right_padding", metrics.dialog_right_padding),
            ("metrics.dialog_badge_top", metrics.dialog_badge_top),
            ("metrics.bubble_max_width", metrics.bubble_max_width),
            ("metrics.chat_avatar", metrics.chat_avatar),
            ("metrics.style_scale", metrics.style_scale),
            ("typography.small", self.typography.small),
            ("typography.body", self.typography.body),
            ("typography.button", self.typography.button),
            ("typography.menu", self.typography.menu),
            ("typography.heading", self.typography.heading),
            ("typography.title", self.typography.title),
            ("typography.dialog_name", self.typography.dialog_name),
            ("typography.dialog_preview", self.typography.dialog_preview),
            ("typography.dialog_date", self.typography.dialog_date),
            ("typography.message", self.typography.message),
            ("typography.sender_name", self.typography.sender_name),
            ("typography.reply", self.typography.reply),
            ("typography.caption", self.typography.caption),
            ("typography.metadata", self.typography.metadata),
            ("typography.badge", self.typography.badge),
            ("typography.tiny", self.typography.tiny),
            ("typography.monospace", self.typography.monospace),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(format!("{name} deve ser um número positivo."));
            }
        }
        if !INTERFACE_SCALES.contains(&metrics.interface_scale) {
            return Err("metrics.interface_scale deve usar uma escala suportada entre 75 e 300%.".into());
        }
        if photo_menu.padding < 0 || photo_menu.width <= f32::from(photo_menu.padding) * 2.0 {
            return Err("photo_menu.padding deve caber na largura do menu.".into());
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_reloads_and_keeps_the_previous_theme_during_invalid_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme.json");
        let ctx = Context::default();
        assert_eq!(current(&ctx).photo_menu.row_height, 34.0);

        let mut theme = serde_json::json!({
            "photo_menu": {
                "background": "#17212b", "border": "#0f1923", "hover": "#202b36",
                "text": "#f5f5f5", "muted": "#7f91a4", "accent": "#6ab3f3",
                "danger": "#f59397", "reactions_fill": "#242f3d", "width": 258.0,
                "row_height": 46.0, "reaction_size": 29.0, "corner_radius": 12,
                "row_radius": 7, "padding": 5
            },
            "sidebar_icons": {
                "archive_avatar": "#3e546a", "saved_avatar_top": "#6ab3f3",
                "saved_avatar_bottom": "#4082bc", "glyph": "#ffffff",
                "special_avatar_radius": 23.0
            }
        });
        std::fs::write(&path, theme.to_string()).unwrap();
        let mut watcher = Watcher {
            path: path.clone(),
            next_check: Instant::now(),
            observed: None,
        };
        watcher.poll(&ctx);
        assert_eq!(current(&ctx).photo_menu.row_height, 46.0);

        std::fs::write(&path, "{").unwrap();
        watcher.next_check = Instant::now();
        watcher.poll(&ctx);
        assert_eq!(current(&ctx).photo_menu.row_height, 46.0);

        theme["photo_menu"]["row_height"] = 39.0.into();
        let replacement = dir.path().join("replacement.json");
        std::fs::write(&replacement, theme.to_string()).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        watcher.next_check = Instant::now();
        watcher.poll(&ctx);
        assert_eq!(current(&ctx).photo_menu.row_height, 39.0);
    }

    #[test]
    fn partial_theme_json_fills_tdesktop_defaults() {
        let parsed: Theme = serde_json::from_str(r#"{"metrics":{"interface_scale":75}}"#).unwrap();
        assert_eq!(parsed.metrics.interface_scale, 75);
        assert_eq!(parsed.metrics.top_bar_height, 54.0);
        assert_eq!(parsed.colors.window_bg, Color32::from_rgb(0x17, 0x21, 0x2B));
    }
}
