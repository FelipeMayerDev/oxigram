//! Desktop notification adapter for the core incoming-message stream.

use oxigram_core::updates::{NotificationPreferences, Notifier, UiSink};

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

    fn show(&self, title: String, body: String, _avatar: Option<(i64, String)>) {
        // D-Bus and the native notification APIs may block while showing a
        // toast, so keep the update-stream task free to receive new messages.
        std::thread::spawn(move || {
            let _ = notify_rust::Notification::new()
                .appname("Oxigram")
                .summary(&title)
                .body(&body)
                .show();
        });
    }
}
