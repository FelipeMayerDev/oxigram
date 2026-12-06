use eframe::egui::{self, Align2, Frame, Response, Sense, Stroke, Ui, pos2, vec2};

use crate::appearance;
use crate::theme::{self, PhotoMenuStyle};
use crate::icons::{self, Icon};

pub enum Action {
    Reply,
    Edit,
    Pin,
    Save,
    CopyImage,
    CopyLink,
    OpenUrl,
    Forward,
    Report,
    Select,
    CopyText,
    Delete,
    React(String),
}

pub struct Options<'a> {
    pub reply: bool,
    pub edit: bool,
    pub pin: bool,
    pub export: bool,
    pub copy_image: bool,
    pub link: bool,
    pub open_url: bool,
    pub forward: bool,
    pub report: bool,
    pub select: bool,
    pub copy_text: bool,
    pub copy_label: &'a str,
    pub delete: bool,
    pub reactions: &'a [String],
    pub mine: &'a [oxigram_core::store::chats::Reaction],
}

pub fn popup_frame(ctx: &egui::Context) -> Frame {
    let style = theme::current(ctx).photo_menu;
    Frame::popup(&ctx.global_style())
        .fill(style.background)
        .inner_margin(egui::Margin::same(style.padding))
        .corner_radius(style.corner_radius)
        .stroke(Stroke::new(1.0, style.border))
}

pub fn show(response: &Response, options: Options<'_>, force_open: bool) -> Option<Action> {
    let theme = theme::current(&response.ctx);
    let style = theme.photo_menu;
    let expanded_id = response.id.with("expanded_reactions");
    if response.secondary_clicked() {
        response
            .ctx
            .data_mut(|data| data.remove::<bool>(expanded_id));
    }
    let popup = egui::Popup::context_menu(response);
    let popup = if force_open {
        popup.open(true).anchor(response)
    } else {
        popup
    };
    popup
        .width(style.width)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(popup_frame(&response.ctx))
        .show(|ui| {
            ui.set_min_width(style.width - 2.0 * f32::from(style.padding));
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            if let Some(reaction) =
                reactions(ui, expanded_id, options.reactions, options.mine, style)
            {
                return Some(Action::React(reaction));
            }
            for (available, action, label, icon, danger) in [
                (options.reply, Action::Reply, "Responder", Icon::Reply, false),
                (options.edit, Action::Edit, "Editar", Icon::Edit, false),
                (options.pin, Action::Pin, "Fixar", Icon::Pin, false),
                (options.export, Action::Save, "Salvar como…", Icon::Save, false),
                (
                    options.copy_image,
                    Action::CopyImage,
                    "Copiar imagem",
                    Icon::Copy,
                    false,
                ),
                (
                    options.copy_text,
                    Action::CopyText,
                    options.copy_label,
                    Icon::Copy,
                    false,
                ),
                (
                    options.open_url,
                    Action::OpenUrl,
                    "Abrir link",
                    Icon::Link,
                    false,
                ),
                (
                    options.link,
                    Action::CopyLink,
                    "Copiar link da mensagem",
                    Icon::Link,
                    false,
                ),
                (
                    options.forward,
                    Action::Forward,
                    "Encaminhar…",
                    Icon::Forward,
                    false,
                ),
                (
                    options.select,
                    Action::Select,
                    "Selecionar",
                    Icon::Select,
                    false,
                ),
                (
                    options.report,
                    Action::Report,
                    "Denunciar…",
                    Icon::Report,
                    false,
                ),
                (options.delete, Action::Delete, "Excluir…", Icon::Delete, true),
            ] {
                if available && item(ui, label, icon, danger, style) {
                    return Some(action);
                }
            }
            None
        })
        .and_then(|popup| popup.inner)
}

fn reactions(
    ui: &mut Ui,
    expanded_id: egui::Id,
    allowed: &[String],
    mine: &[oxigram_core::store::chats::Reaction],
    style: PhotoMenuStyle,
) -> Option<String> {
    if allowed.is_empty() {
        return None;
    }
    let mut reaction = None;
    let mut expanded = ui
        .data(|data| data.get_temp::<bool>(expanded_id))
        .unwrap_or(false);
    let columns = ((ui.available_width() - 8.0) / style.reaction_size).floor() as usize;
    let columns = columns.clamp(2, 8);
    let has_more = allowed.len() > columns;
    let visible = if has_more { columns - 1 } else { allowed.len() };
    Frame::new()
        .fill(style.reactions_fill)
        .corner_radius(style.row_radius)
        .inner_margin(4)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for emoji in &allowed[..visible] {
                    if let Some(picked) = reaction_button(ui, emoji, mine, style.reaction_size) {
                        reaction = Some(picked);
                    }
                }
                if has_more
                    && appearance::on_hover_text(
                        ui.add_sized(
                            [style.reaction_size; 2],
                            egui::Button::new(if expanded { "⌃" } else { "⌄" }),
                        ),
                        if expanded {
                            "Menos reações"
                        } else {
                            "Mais reações"
                        },
                    )
                        .clicked()
                {
                    expanded = !expanded;
                    ui.data_mut(|data| data.insert_temp(expanded_id, expanded));
                }
            });
            if expanded && has_more {
                egui::ScrollArea::vertical()
                    .max_height(144.0)
                    .show(ui, |ui| {
                        for row in allowed[visible..].chunks(columns) {
                            ui.horizontal(|ui| {
                                for emoji in row {
                                    if let Some(picked) =
                                        reaction_button(ui, emoji, mine, style.reaction_size)
                                    {
                                        reaction = Some(picked);
                                    }
                                }
                            });
                        }
                    });
            }
        });
    if reaction.is_some() {
        ui.close();
    }
    ui.add_space(4.0);
    reaction
}

fn reaction_button(
    ui: &mut Ui,
    emoji: &str,
    mine: &[oxigram_core::store::chats::Reaction],
    size: f32,
) -> Option<String> {
    let selected = mine.iter().any(|entry| entry.mine && entry.emoji == emoji);
    let label = if emoji == "❤" { "❤️" } else { emoji };
    let button = egui::Button::new(egui::RichText::new(label).size(size * 0.64))
        .selected(selected)
        .frame_when_inactive(selected)
        .corner_radius(8);
    ui.add_sized([size; 2], button).clicked().then(|| {
        if selected {
            String::new()
        } else {
            emoji.to_owned()
        }
    })
}

fn item(
    ui: &mut Ui,
    label: &str,
    icon: Icon,
    danger: bool,
    style: PhotoMenuStyle,
) -> bool {
    let (row, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), style.row_height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let active = response.hovered() || response.has_focus();
    let color = if danger { style.danger } else { style.text };
    let icon_color = if danger {
        style.danger
    } else if active {
        style.accent
    } else {
        style.muted
    };
    let painter = ui.painter();
    if active {
        painter.rect_filled(row, style.row_radius, style.hover);
    }
    icons::draw(
        painter,
        pos2(row.left() + 18.0, row.center().y),
        icon,
        16.5,
        icon_color,
    );
    painter.text(
        pos2(row.left() + 38.0, row.center().y),
        Align2::LEFT_CENTER,
        label,
        appearance::themed_font(ui.ctx(), appearance::STYLE_MENU),
        color,
    );
    if response.clicked() {
        ui.close();
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Pos2;
    use eframe::egui::Rect;

    fn find_label(shape: &egui::Shape, label: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_label(shape, label)),
            _ => None,
        }
    }

    #[test]
    fn right_click_opens_the_photo_menu_and_selects_a_message() {
        let ctx = egui::Context::default();
        let photo = Rect::from_min_size(pos2(80.0, 60.0), vec2(200.0, 120.0));
        let mut selected = false;
        let mut frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_rect(photo, Sense::click());
                    selected |= matches!(
                        show(
                            &response,
                            Options {
                                reply: true,
                                edit: false,
                                pin: true,
                                export: true,
                                copy_image: true,
                                link: true,
                                open_url: false,
                                forward: true,
                                report: false,
                                select: true,
                                copy_text: false,
                                copy_label: "Copiar legenda",
                                delete: false,
                                reactions: &[],
                                mine: &[],
                            },
                            false,
                        ),
                        Some(Action::Select),
                    );
                },
            );
            out.textures_delta.clear();
            out
        };
        let click = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let cursor = photo.center();
        frame(vec![]);
        frame(vec![
            egui::Event::PointerMoved(cursor),
            click(cursor, egui::PointerButton::Secondary, true),
        ]);
        frame(vec![click(cursor, egui::PointerButton::Secondary, false)]);
        let popup = frame(vec![]);
        let label = |name| {
            popup
                .shapes
                .iter()
                .find_map(|shape| find_label(&shape.shape, name))
        };
        assert!(label("Copiar imagem").is_some());
        assert!(label("Denunciar…").is_none());
        let target = label("Selecionar").expect("selection action is visible");
        frame(vec![
            egui::Event::PointerMoved(target),
            click(target, egui::PointerButton::Primary, true),
        ]);
        frame(vec![click(target, egui::PointerButton::Primary, false)]);
        assert!(selected);
    }
}
