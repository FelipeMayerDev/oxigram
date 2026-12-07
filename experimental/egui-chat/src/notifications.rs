//! Desktop notification adapter for the core incoming-message stream.

use std::sync::atomic::{AtomicBool, Ordering};

use oxigram_core::updates::{NotificationPreferences, Notifier, UiSink};

static MUTE_ALL: AtomicBool = AtomicBool::new(false);

pub fn mute_all() -> bool {
    MUTE_ALL.load(Ordering::Relaxed)
}

pub fn set_mute_all(on: bool) {
    MUTE_ALL.store(on, Ordering::Relaxed);
}

/// egui's window focus is checked by the core before notifying the open chat.
pub struct DesktopNotifier {
    context: egui::Context,
}

impl DesktopNotifier {
    pub fn install(context: egui::Context, ui: &UiSink, preferences: NotificationPreferences) {
        ui.set_notification_preferences(preferences);
        ui.set_notifier(Box::new(Self { context }));
    }
}

impl Notifier for DesktopNotifier {
    fn looking(&self) -> bool {
        self.context.input(|input| input.focused)
    }

    fn show(&self, title: String, body: String, _avatar: Option<(i64, String)>, sound: bool) {
        if mute_all() {
            return;
        }
        // D-Bus and the native notification APIs may block while showing a
        // toast, so keep the update-stream task free to receive new messages.
        std::thread::spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.appname("Oxigram").summary(&title).body(&body);
            // The freedesktop new-message sound; daemons without it fall
            // back to their own default when the hint names a missing file.
            if sound {
                notification.sound_name("message-new-instant");
            }
            let _ = notification.show();
        });
    }
}
