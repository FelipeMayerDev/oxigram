//! System tray for the connected egui client.
//!
//! Fixtures and cache-only runs never construct a `Controller`, so they cannot
//! create an OS tray icon or invoke one of its actions.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::{Align2, Color32, FontId, Stroke, pos2, vec2};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON: &[u8] = include_bytes!("../../../native/icons/32x32.png");
const SYNC_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Open,
    ToggleNotifications,
    Lock,
    Quit,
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
                    preview_row(ui, "▣", "Lock", accent);
                    ui.add_space(4.0);
                    ui.separator();
                    preview_row(ui, "×", "Quit", accent);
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

struct SystemTray {
    _icon: TrayIcon,
    mute: MenuItem,
    muted: bool,
}

impl SystemTray {
    fn new() -> Option<Self> {
        let image = image::load_from_memory(ICON).ok()?.into_rgba8();
        let (width, height) = image.dimensions();
        let icon = Icon::from_rgba(image.into_raw(), width, height).ok()?;
        let muted = crate::notifications::mute_all();
        let open = MenuItem::with_id("open", "Open Oxigram", true, None);
        let mute = MenuItem::with_id("mute", mute_label(muted), true, None);
        let lock = MenuItem::with_id("lock", "Lock", true, None);
        let quit = MenuItem::with_id("quit", "Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &mute, &lock, &PredefinedMenuItem::separator(), &quit])
            .ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Oxigram")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .ok()?;
        Some(Self {
            _icon: icon,
            mute,
            muted,
        })
    }

    fn sync(&mut self) {
        let muted = crate::notifications::mute_all();
        if muted != self.muted {
            self.muted = muted;
            self.mute.set_text(mute_label(muted));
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
