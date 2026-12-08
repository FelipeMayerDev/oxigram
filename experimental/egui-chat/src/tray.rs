//! System tray for the connected egui client.
//!
//! Fixtures and cache-only runs never construct a `Controller`, so they cannot
//! create an OS tray icon or invoke one of its actions.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::{Align2, Color32, FontId, Stroke, pos2, vec2};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON: &[u8] = include_bytes!("../../../native/icons/32x32.png");
const SYNC_INTERVAL: Duration = Duration::from_millis(200);
/// The unread total the chat list shows; the tray thread reads it.
static UNREAD: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Open,
    ToggleNotifications,
    MarkAllRead,
    Lock,
    Quit,
}

/// Feeds the tray the same unread total the chat list and title use.
pub fn set_unread(count: u64) {
    UNREAD.store(count, Ordering::Relaxed);
}

fn unread() -> u32 {
    UNREAD.load(Ordering::Relaxed).min(u32::MAX as u64) as u32
}

/// The tray tooltip; the AppIndicator backend on Linux ignores tooltips, so
/// the count also goes on the icon badge and its label.
fn tooltip_text(unread: u32) -> String {
    match unread {
        0 => "Oxigram".to_owned(),
        1 => "Oxigram — 1 não lida".to_owned(),
        n => format!("Oxigram — {n} não lidas"),
    }
}

/// The text drawn on the icon badge; appindicator labels carry it too.
fn badge_text(unread: u32) -> String {
    match unread {
        0 => String::new(),
        n if n > 99 => "99+".to_owned(),
        n => n.to_string(),
    }
}

/// The decoded tray icon, once; badge variants are painted over copies.
fn base_icon() -> Option<&'static image::RgbaImage> {
    static BASE: OnceLock<Option<image::RgbaImage>> = OnceLock::new();
    BASE.get_or_init(|| {
        image::load_from_memory(ICON)
            .ok()
            .map(|image| image.into_rgba8())
    })
    .as_ref()
}

fn tray_icon(image: image::RgbaImage) -> Option<Icon> {
    let (width, height) = image.dimensions();
    Icon::from_rgba(image.into_raw(), width, height).ok()
}

/// The icon with an unread badge: a red disc in the corner with the count,
/// as tdesktop paints its tray badge on backends without text labels.
fn badge_icon(unread: u32) -> Option<Icon> {
    let base = base_icon()?;
    let mut image = image::imageops::resize(base, 64, 64, image::imageops::FilterType::Nearest);
    paint_badge(&mut image, unread);
    tray_icon(image)
}

/// 3x5 pixel glyphs (one byte per row), so no font is needed for digits.
fn glyph(char: u8) -> &'static [u8; 5] {
    match char {
        b'0' => &[0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => &[0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => &[0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => &[0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => &[0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => &[0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => &[0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => &[0b111, 0b001, 0b010, 0b010, 0b010],
        b'8' => &[0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => &[0b111, 0b101, 0b111, 0b001, 0b111],
        b'+' => &[0b000, 0b010, 0b111, 0b010, 0b000],
        _ => &[0; 5],
    }
}

fn paint_badge(image: &mut image::RgbaImage, unread: u32) {
    const RED: image::Rgba<u8> = image::Rgba([225, 70, 70, 255]);
    const WHITE: image::Rgba<u8> = image::Rgba([255, 255, 255, 255]);
    let text = badge_text(unread);
    if text.is_empty() {
        return;
    }
    let center: u32 = 45;
    let radius: u32 = 17;
    for dy in -(radius as i32)..=(radius as i32) {
        for dx in -(radius as i32)..=(radius as i32) {
            if dx * dx + dy * dy <= (radius as i32) * (radius as i32) {
                image.put_pixel(
                    (center as i32 + dx) as u32,
                    (center as i32 + dy) as u32,
                    RED,
                );
            }
        }
    }
    // Glyphs are 2x2 blocks of the 3x5 patterns, two pixels apart.
    const SCALE: u32 = 2;
    const SPACING: u32 = 2;
    let width = text.len() as u32 * (3 * SCALE + SPACING) - SPACING;
    let height = 5 * SCALE;
    let mut left = center.saturating_sub(width / 2);
    let top = center.saturating_sub(height / 2);
    for char in text.bytes() {
        for (row, bits) in glyph(char).iter().enumerate() {
            for column in 0..3 {
                if bits & (1 << (2 - column)) != 0 {
                    for y in (top + row as u32 * SCALE)..(top + (row as u32 + 1) * SCALE) {
                        for x in
                            (left + column as u32 * SCALE)..(left + (column as u32 + 1) * SCALE)
                        {
                            if x < image.width() && y < image.height() {
                                image.put_pixel(x, y, WHITE);
                            }
                        }
                    }
                }
            }
        }
        left += 3 * SCALE + SPACING;
    }
}

fn mute_label(muted: bool) -> &'static str {
    if muted {
        "Turn On All Notifications"
    } else {
        "Turn Off All Notifications"
    }
}

/// Draw an inert, synthetic representation of the tray menu for screenshots.
pub fn preview(ui: &mut egui::Ui) {
    let background = Color32::from_rgb(15, 25, 36);
    let accent = Color32::from_rgb(103, 193, 245);
    let bounds = ui.max_rect();
    {
        let painter = ui.painter();
        painter.rect_filled(bounds, 0.0, background);
        painter.circle_filled(
            pos2(bounds.left() + 116.0, bounds.top() + 112.0),
            182.0,
            Color32::from_rgb(20, 39, 54),
        );
        painter.circle_stroke(
            pos2(bounds.left() + 116.0, bounds.top() + 112.0),
            182.0,
            Stroke::new(1.0, Color32::from_rgb(32, 58, 76)),
        );
        painter.text(
            pos2(bounds.left() + 72.0, bounds.top() + 72.0),
            Align2::LEFT_CENTER,
            "OXIGRAM",
            FontId::proportional(13.0),
            accent,
        );
        painter.text(
            pos2(bounds.left() + 72.0, bounds.top() + 132.0),
            Align2::LEFT_CENTER,
            "System tray",
            FontId::proportional(32.0),
            Color32::from_rgb(236, 242, 247),
        );
        painter.text(
            pos2(bounds.left() + 72.0, bounds.top() + 174.0),
            Align2::LEFT_CENTER,
            "Keep Oxigram available while the window is hidden.",
            FontId::proportional(15.0),
            Color32::from_rgb(151, 171, 188),
        );
        painter.line_segment(
            [
                pos2(bounds.left() + 72.0, bounds.bottom() - 70.0),
                pos2(bounds.left() + 240.0, bounds.bottom() - 70.0),
            ],
            Stroke::new(1.0, Color32::from_rgb(42, 59, 73)),
        );
        painter.text(
            pos2(bounds.left() + 72.0, bounds.bottom() - 44.0),
            Align2::LEFT_CENTER,
            "CONNECTED MODE  ·  MENU PREVIEW",
            FontId::proportional(11.0),
            Color32::from_rgb(132, 153, 170),
        );
    }

    let ctx = ui.ctx().clone();
    egui::Area::new(egui::Id::unique("tray-menu-preview"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-44.0, -38.0))
        .interactable(false)
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgb(29, 40, 52))
                .stroke(Stroke::new(1.0, Color32::from_rgb(59, 76, 91)))
                .corner_radius(12.0)
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.set_min_width(304.0);
                    ui.horizontal(|ui| {
                        egui::Frame::new()
                            .fill(Color32::from_rgb(38, 110, 149))
                            .corner_radius(7.0)
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new("O").strong().color(Color32::WHITE));
                            });
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("Oxigram")
                                    .strong()
                                    .color(Color32::from_rgb(232, 239, 245)),
                            );
                            ui.label(
                                egui::RichText::new("SYSTEM TRAY")
                                    .small()
                                    .color(Color32::from_rgb(132, 153, 170)),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new("PREVIEW").small().color(accent));
                        });
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    preview_row(ui, "↗", "Open Oxigram", accent);
                    preview_row(
                        ui,
                        "◖",
                        mute_label(crate::notifications::mute_all()),
                        accent,
                    );
                    preview_row(ui, "✓", "Mark All Read", accent);
                    preview_row(ui, "▣", "Lock", accent);
                    ui.add_space(4.0);
                    ui.separator();
                    preview_row(ui, "×", "Quit", accent);
                    ui.add_space(5.0);
                    ui.separator();
                    badge_preview_row(ui, 3);
                    ui.add_space(5.0);
                    ui.label(
                        egui::RichText::new("Preview only · actions are disabled")
                            .small()
                            .color(Color32::from_rgb(132, 153, 170)),
                    );
                });
        });
}

fn preview_row(ui: &mut egui::Ui, icon: &str, label: &str, accent: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, Color32::from_rgb(34, 47, 60));
    painter.text(
        pos2(rect.left() + 21.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(16.0),
        accent,
    );
    painter.text(
        pos2(rect.left() + 43.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        Color32::from_rgb(224, 232, 239),
    );
}

/// What the icon looks like with unread chats: the badge and its tooltip.
fn badge_preview_row(ui: &mut egui::Ui, unread: u32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), egui::Sense::hover());
    let painter = ui.painter();
    let center = pos2(rect.left() + 21.0, rect.center().y);
    painter.circle_filled(center, 13.0, Color32::from_rgb(225, 70, 70));
    painter.text(
        center,
        Align2::CENTER_CENTER,
        badge_text(unread),
        FontId::proportional(12.0),
        Color32::WHITE,
    );
    painter.text(
        pos2(rect.left() + 43.0, rect.center().y),
        Align2::LEFT_CENTER,
        format!("{} não lidas · tooltip: {}", unread, tooltip_text(unread)),
        FontId::proportional(12.0),
        Color32::from_rgb(224, 232, 239),
    );
}

struct SystemTray {
    icon: TrayIcon,
    mute: MenuItem,
    muted: bool,
    /// The plain icon, restored when the unread count drops to zero.
    base: Option<image::RgbaImage>,
    shown: u32,
}

impl SystemTray {
    fn new() -> Option<Self> {
        let base = base_icon().cloned();
        let plain = base.clone().and_then(tray_icon)?;
        let muted = crate::notifications::mute_all();
        let open = MenuItem::with_id("open", "Open Oxigram", true, None);
        let mute = MenuItem::with_id("mute", mute_label(muted), true, None);
        let mark_all_read = MenuItem::with_id("markall", "Mark All Read", true, None);
        let lock = MenuItem::with_id("lock", "Lock", true, None);
        let quit = MenuItem::with_id("quit", "Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &open,
            &mute,
            &mark_all_read,
            &lock,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(plain)
            .with_tooltip(tooltip_text(unread()))
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .ok()?;
        Some(Self {
            icon,
            mute,
            muted,
            base,
            shown: 0,
        })
    }

    fn sync(&mut self) {
        let muted = crate::notifications::mute_all();
        if muted != self.muted {
            self.muted = muted;
            self.mute.set_text(mute_label(muted));
        }
        let unread = unread();
        if unread != self.shown {
            self.shown = unread;
            let _ = self.icon.set_tooltip(Some(tooltip_text(unread)));
            // The label shows the count on panels that render one; Linux
            // AppIndicator ignores tooltips entirely.
            self.icon
                .set_title((unread > 0).then(|| unread.to_string()));
            let icon = if unread == 0 {
                self.base.clone().and_then(tray_icon)
            } else {
                badge_icon(unread)
            };
            if let Some(icon) = icon {
                let _ = self.icon.set_icon(Some(icon));
            }
        }
    }
}

pub struct Controller {
    available: bool,
    actions: Receiver<Action>,
    #[cfg(not(target_os = "linux"))]
    tray: Option<SystemTray>,
}

impl Controller {
    /// Create the tray after eframe's native event loop has started.
    pub fn new(ctx: &egui::Context) -> Self {
        let (sender, actions) = mpsc::channel();

        #[cfg(target_os = "linux")]
        let available = {
            let (ready_tx, ready_rx) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("egui-tray".into())
                .stack_size(512 * 1024)
                .spawn(move || {
                    if gtk::init().is_err() {
                        let _ = ready_tx.send(false);
                        return;
                    }
                    let Some(mut tray) = SystemTray::new() else {
                        let _ = ready_tx.send(false);
                        return;
                    };
                    let _ = ready_tx.send(true);
                    gtk::glib::timeout_add_local(SYNC_INTERVAL, move || {
                        tray.sync();
                        gtk::glib::ControlFlow::Continue
                    });
                    gtk::main();
                });
            spawned.is_ok()
                && ready_rx
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap_or(false)
        };

        #[cfg(not(target_os = "linux"))]
        let tray = SystemTray::new();
        #[cfg(not(target_os = "linux"))]
        let available = tray.is_some();

        if available {
            install_event_handlers(ctx.clone(), sender);
        }

        Self {
            available,
            actions,
            #[cfg(not(target_os = "linux"))]
            tray,
        }
    }

    pub fn available(&self) -> bool {
        self.available
    }

    /// Drain actions delivered by tray-icon's event handlers and keep the
    /// current notification label visible in the menu.
    pub fn drain(&mut self) -> Vec<Action> {
        #[cfg(not(target_os = "linux"))]
        if let Some(tray) = &mut self.tray {
            tray.sync();
        }
        self.actions.try_iter().collect()
    }
}

fn install_event_handlers(ctx: egui::Context, sender: Sender<Action>) {
    let menu_sender = sender.clone();
    let menu_ctx = ctx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let action = match event.id.as_ref() {
            "open" => Some(Action::Open),
            "mute" => Some(Action::ToggleNotifications),
            "markall" => Some(Action::MarkAllRead),
            "lock" => Some(Action::Lock),
            "quit" => Some(Action::Quit),
            _ => None,
        };
        if let Some(action) = action {
            let _ = menu_sender.send(action);
            menu_ctx.request_repaint();
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = sender.send(Action::Open);
            ctx.request_repaint();
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_follows_unread() {
        assert_eq!(tooltip_text(0), "Oxigram");
        assert_eq!(tooltip_text(1), "Oxigram — 1 não lida");
        assert_eq!(tooltip_text(3), "Oxigram — 3 não lidas");
        assert_eq!(tooltip_text(120), "Oxigram — 120 não lidas");
    }

    #[test]
    fn badge_text_caps_at_two_digits() {
        assert_eq!(badge_text(0), "");
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(42), "42");
        assert_eq!(badge_text(1000), "99+");
    }

    #[test]
    fn unread_round_trips_to_the_tray_thread() {
        set_unread(12);
        assert_eq!(unread(), 12);
        set_unread(u64::MAX);
        assert_eq!(unread(), u32::MAX);
        set_unread(0);
        assert_eq!(unread(), 0);
    }

    #[test]
    fn badge_paints_the_count_over_the_icon() {
        let Some(base) = base_icon() else {
            return;
        };
        let mut image = image::imageops::resize(base, 64, 64, image::imageops::FilterType::Nearest);
        paint_badge(&mut image, 9);
        // The disc is red outside the glyph, which sits at its center.
        assert_eq!(image.get_pixel(34, 45).0, [225, 70, 70, 255]);
        // A white glyph pixel: the "9" is drawn.
        assert!(image.pixels().any(|p| p.0 == [255, 255, 255, 255]));
        assert!(badge_icon(42).is_some() || base_icon().is_none());
    }
}
