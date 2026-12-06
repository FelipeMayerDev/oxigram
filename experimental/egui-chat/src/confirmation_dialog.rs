use eframe::egui::{self, Color32, Context, Id, RichText, Stroke};

pub struct ConfirmationDialog<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub warning: Option<&'a str>,
    pub note: Option<&'a str>,
    pub checkbox: Option<(&'a str, &'a mut bool)>,
    pub cancel_label: &'a str,
    pub confirm_label: &'a str,
    pub confirm_enabled: bool,
    pub destructive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Open,
    Confirmed,
    Cancelled,
    Dismissed,
}

pub fn show(ctx: &Context, id: &'static str, mut dialog: ConfirmationDialog<'_>) -> Response {
    let theme = crate::theme::current(ctx);
    let frame = egui::Frame::popup(&ctx.global_style())
        .fill(theme.colors.window_bg)
        .inner_margin(egui::Margin::same(20))
        .corner_radius(8)
        .stroke(Stroke::new(1.0, theme.colors.border));
    let mut response = Response::Open;
    let modal = egui::Modal::new(Id::unique(id))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(160))
        .show(ctx, |ui| {
            ui.set_width(370.0);
            ui.vertical_centered(|ui| {
                ui.heading(dialog.title);
                ui.add_space(8.0);
                ui.label(dialog.description);
                if let Some(warning) = dialog.warning {
                    ui.add_space(6.0);
                    ui.label(RichText::new(warning).color(theme.colors.attention_button_fg));
                }
                if let Some((label, checked)) = dialog.checkbox.as_mut() {
                    ui.add_space(10.0);
                    ui.checkbox(*checked, *label);
                }
                if let Some(note) = dialog.note {
                    ui.add_space(10.0);
                    ui.weak(note);
                }
            });
            ui.add_space(18.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (confirm_text, confirm_fill) = if dialog.destructive {
                    (theme.colors.window_fg, theme.colors.attention_button_fg)
                } else {
                    (Color32::WHITE, theme.colors.active_button_bg)
                };
                let confirm =
                    egui::Button::new(RichText::new(dialog.confirm_label).color(confirm_text))
                        .fill(confirm_fill)
                        .corner_radius(16);
                if ui.add_enabled(dialog.confirm_enabled, confirm).clicked() {
                    response = Response::Confirmed;
                }
                let cancel = egui::Button::new(
                    RichText::new(dialog.cancel_label).color(theme.colors.window_active_text_fg),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE);
                if ui.add(cancel).clicked() {
                    response = Response::Cancelled;
                }
            });
        });
    if modal.should_close() && response == Response::Open {
        Response::Dismissed
    } else {
        response
    }
}
