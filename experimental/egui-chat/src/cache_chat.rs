use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone, Timelike};
use eframe::egui::{
    self, Align2, Color32, ColorImage, FontId, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2,
    vec2,
};
use image::AnimationDecoder;
use oxigram_core::chats::Folder;
use oxigram_core::store::chats::{self, DialogRow, MessageRow};
use oxigram_core::{
    actions, chats as online,
    privacy,
    proxy::ProxyConfig,
    tg::{Telegram, UiState},
    updates::{EventSink, NotificationPreferences, UiEvent},
};
use rusqlite::{Connection, OpenFlags};
use zeroize::Zeroize;

use crate::appearance::{self, FolderAvatar, Icon, icon_button};
use crate::bubble::{Bubble, SearchHighlight, search_match_ranges};
use crate::color_image;
use crate::composer_format::{Draft as ComposerDraft, Format as ComposerFormat};
use crate::photo_menu;

mod proxy_settings_ui;

const PAGE_SIZE: usize = 80;
const THUMB_LIMIT: usize = 48;
const THUMB_IN_FLIGHT: usize = 12;
const TOAST_FOR: Duration = Duration::from_millis(2_500);
const REPLY_JUMP_HIGHLIGHT_FOR: Duration = Duration::from_millis(1_500);
const GLOBAL_SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const DIALOG_TYPING_TTL: Duration = Duration::from_secs(6);
const PINNED_LIMIT: usize = 50;

/// eframe storage key for the global search's recent queries, separate from
/// [`crate::layout::PREFERENCES_KEY`] (Preferences stays in layout.rs).
const SEARCH_RECENTS_KEY: &str = "cache-chat-global-search-recents";
const COMPOSER_CHARACTER_LIMIT: usize = 255;
const COMPOSER_COUNTER_VISIBLE_AT: usize = 240;
const MAX_ATTACHMENT_FILES: usize = 10;
const MAX_POLL_QUESTION_LEN: usize = 255;
const MAX_POLL_ANSWER_LEN: usize = 100;
const MAX_POLL_ANSWERS: usize = 12;
const APP_ID: &str = "app.oxigram.desktop";
const DEMO_CACHE_SIZE: u64 = 428_000_000;
const DOCUMENT_FIXTURE: &[u8] = include_bytes!("../fixtures/document-demo.txt");
const PICKER_STICKER: &[u8] = include_bytes!("../fixtures/sticker-sun.png");
const PICKER_STICKER_PEACH: &[u8] = include_bytes!("../fixtures/sticker-peach.png");
const PICKER_STICKER_SKY: &[u8] = include_bytes!("../fixtures/sticker-sky.png");
const PICKER_GIF: &[u8] = include_bytes!("../fixtures/motion.gif");
const AUDIO_SAMPLE: &[u8] = include_bytes!("../fixtures/history-audio.wav");

fn format_cache_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn attachment_is_photo(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp"
            )
        })
}

/// Per-chat choices of the attachment box. Both start on and are clamped to
/// what the queue still allows.
#[derive(Clone, Copy, Default)]
struct AttachmentOptions {
    group_as_album: bool,
    compress_photos: bool,
}

fn clamp_attachment_options(options: &mut AttachmentOptions, paths: &[PathBuf]) {
    options.group_as_album &= paths.len() > 1;
    options.compress_photos &= paths.iter().all(|path| attachment_is_photo(path));
}

fn attachment_thumbnail(
    ui: &Ui,
    cache: &mut HashMap<PathBuf, Option<TextureHandle>>,
    path: &Path,
) -> Option<TextureHandle> {
    if let Some(texture) = cache.get(path) {
        return texture.clone();
    }
    let image = attachment_is_photo(path)
        .then(|| std::fs::read(path).ok())
        .flatten()
        .and_then(|bytes| image::load_from_memory(&bytes).ok())
        .map(|image| crate::color_image(image.thumbnail(192, 128).to_rgba8()));
    let texture = image.map(|image| {
        ui.ctx().load_texture(
            path.to_string_lossy().into_owned(),
            image,
            TextureOptions::LINEAR,
        )
    });
    cache.insert(path.to_owned(), texture.clone());
    texture
}

/// Keeps the per-file caption list parallel to the file queue.
fn sync_attachment_captions(captions: &mut Vec<String>, queue: &[PathBuf]) {
    captions.resize(queue.len(), String::new());
}

/// tdesktop's file-type glyph for a queued attachment.
fn attachment_kind_icon(path: &Path) -> Icon {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    if attachment_is_photo(path) {
        Icon::Photo
    } else if matches!(
        extension.as_str(),
        "mp4" | "mov" | "avi" | "mkv" | "webm" | "3gp"
    ) {
        Icon::Video
    } else if matches!(extension.as_str(), "mp3" | "wav" | "ogg" | "m4a" | "flac" | "opus") {
        Icon::Audio
    } else {
        Icon::File
    }
}

/// Composer formatting glyphs with no upstream asset in the bundled icon
/// set, drawn in `icons::draw` metrics: tdesktop's spoiler eye and the
/// pre-block braces.
fn draw_composer_glyph(ui: &Ui, center: Pos2, format: ComposerFormat, size: f32, color: Color32) {
    let painter = ui.painter();
    let s = size / 20.0;
    let stroke = egui::Stroke::new((1.35 * s).max(1.0), color);
    match format {
        ComposerFormat::Spoiler => {
            // The eye: an elliptical outline around a filled pupil.
            let points: Vec<Pos2> = (0..=24)
                .map(|step| {
                    let angle = step as f32 / 24.0 * std::f32::consts::TAU;
                    pos2(
                        center.x + 8.2 * s * angle.cos(),
                        center.y + 4.8 * s * angle.sin(),
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, stroke));
            painter.circle_filled(center, 2.6 * s, color);
        }
        ComposerFormat::Pre => {
            // The block: curly braces around the text it will wrap.
            let brace = |mirror: f32| {
                let pts = [
                    (2.6 * mirror, -6.4),
                    (0.6 * mirror, -6.4),
                    (0.6 * mirror, -1.8),
                    (-1.2 * mirror, 0.0),
                    (0.6 * mirror, 1.8),
                    (0.6 * mirror, 6.4),
                    (2.6 * mirror, 6.4),
                ];
                pts.iter()
                    .map(|&(x, y)| pos2(center.x + x * s, center.y + y * s))
                    .collect::<Vec<Pos2>>()
            };
            painter.add(egui::Shape::line(brace(-1.0), stroke));
            painter.add(egui::Shape::line(brace(1.0), stroke));
            painter.add(egui::Shape::line(
                vec![
                    pos2(center.x - 0.4 * s, center.y),
                    pos2(center.x + 0.4 * s, center.y),
                ],
                stroke,
            ));
        }
        _ => {}
    }
}

/// Removes one queued file of a chat and drops the queue once it is empty.
fn drop_attachment(
    attachments: &mut HashMap<i64, Vec<PathBuf>>,
    captions: &mut HashMap<i64, Vec<String>>,
    options: &mut HashMap<i64, AttachmentOptions>,
    thumbnails: &mut HashMap<PathBuf, Option<TextureHandle>>,
    peer: i64,
    index: usize,
) {
    if let Some(queue) = attachments.get_mut(&peer)
        && index < queue.len()
    {
        queue.remove(index);
    }
    if let Some(entry) = captions.get_mut(&peer) {
        if index < entry.len() {
            entry.remove(index);
        }
    }
    match attachments.get(&peer).filter(|queue| !queue.is_empty()) {
        Some(queue) => {
            sync_attachment_captions(captions.entry(peer).or_default(), queue);
            clamp_attachment_options(options.entry(peer).or_default(), queue)
        }
        None => {
            attachments.remove(&peer);
            captions.remove(&peer);
            options.remove(&peer);
            thumbnails.clear();
        }
    }
}

#[allow(deprecated)]
fn meaningful_user_input(event: &egui::Event) -> bool {
    match event {
        egui::Event::Copy | egui::Event::Cut | egui::Event::PasteImage(_) => true,
        egui::Event::Paste(text) | egui::Event::Text(text) => !text.is_empty(),
        egui::Event::MiddleClickPaste { text, .. } => !text.is_empty(),
        egui::Event::Key { pressed, .. } => *pressed,
        egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_) => true,
        egui::Event::PointerButton { pressed, .. } => *pressed,
        egui::Event::Zoom(scale) => (*scale - 1.0).abs() > f32::EPSILON,
        egui::Event::Rotate(radians) => radians.abs() > f32::EPSILON,
        egui::Event::Touch { phase, .. } => {
            matches!(phase, egui::TouchPhase::Start | egui::TouchPhase::Move)
        }
        egui::Event::MouseWheel { delta, .. } => *delta != egui::Vec2::ZERO,
        egui::Event::Ime(egui::ImeEvent::Commit(text))
        | egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => !text.is_empty(),
        egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
            before_chars,
            after_chars,
        }) => *before_chars > 0 || *after_chars > 0,
        egui::Event::AccessKitActionRequest(_) => true,
        egui::Event::ModifiersChanged(_)
        | egui::Event::PointerGone
        | egui::Event::Ime(egui::ImeEvent::Enabled | egui::ImeEvent::Disabled)
        | egui::Event::WindowFocused(_) => false,
    }
}

fn notification_option(
    ui: &mut Ui,
    enabled: &mut bool,
    title: &str,
    description: &str,
    muted: Color32,
) -> bool {
    let mut changed = false;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.label(egui::RichText::new(description).color(muted));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = ui.checkbox(enabled, "").changed()
        });
    });
    ui.add_space(8.0);
    changed
}

fn synthetic_blocked_users() -> Vec<online::BlockedUser> {
    [
        (810_001, "Avery Stone", Some("avery_preview")),
        (810_002, "Jordan Vale", Some("jordan_sample")),
        (810_003, "Morgan Reed", None),
    ]
    .into_iter()
    .map(|(id, title, username)| online::BlockedUser {
        id,
        title: title.to_owned(),
        username: username.map(str::to_owned),
    })
    .collect()
}

/// Privacy rules for the synthetic Privacy & Security preview, one per
/// edited key, with exception-list counts on two of them.
fn synthetic_privacy_settings() -> HashMap<privacy::PrivacyKey, privacy::PrivacySetting> {
    use privacy::{PrivacyKey as K, Visibility as V};
    [
        (
            K::LastSeen,
            privacy::PrivacySetting {
                visibility: V::Contacts,
                always_allow: Vec::new(),
                never_allow: vec![810_001, 810_002],
            },
        ),
        (
            K::ProfilePhoto,
            privacy::PrivacySetting {
                visibility: V::Everybody,
                always_allow: Vec::new(),
                never_allow: Vec::new(),
            },
        ),
        (
            K::Calls,
            privacy::PrivacySetting {
                visibility: V::Nobody,
                always_allow: vec![810_003],
                never_allow: Vec::new(),
            },
        ),
        (
            K::Forwards,
            privacy::PrivacySetting {
                visibility: V::Everybody,
                always_allow: Vec::new(),
                never_allow: Vec::new(),
            },
        ),
    ]
    .into_iter()
    .collect()
}

/// Signed-in devices for the synthetic Sessions preview.
fn synthetic_sessions() -> Vec<privacy::SessionRow> {
    let now = 1_800_000_000_i32;
    [
        (
            "Oxigram Desktop",
            "Linux",
            "omarchy 7.2",
            "Oxigram",
            "0.3.3",
            "192.168.7.42",
            "Porto Alegre",
            "BR",
            now - 86_400 * 120,
            now - 300,
            true,
        ),
        (
            "Telegram Desktop",
            "Windows",
            "11",
            "Telegram Desktop",
            "5.6.3",
            "200.180.30.12",
            "São Paulo",
            "BR",
            now - 86_400 * 40,
            now - 86_400 * 2,
            false,
        ),
        (
            "Telegram Android",
            "Android",
            "15",
            "Telegram",
            "12.0.1",
            "181.40.66.9",
            "Rio de Janeiro",
            "BR",
            now - 86_400 * 9,
            now - 86_400 * 5,
            false,
        ),
    ]
    .into_iter()
    .map(
        |(device, platform, system, app, version, ip, country, region, created, active, current)| {
            privacy::SessionRow {
                hash: 1_700_000_000_000 + created as i64,
                device_model: device.to_owned(),
                platform: platform.to_owned(),
                system_version: system.to_owned(),
                app_name: app.to_owned(),
                app_version: version.to_owned(),
                ip: ip.to_owned(),
                country: country.to_owned(),
                region: region.to_owned(),
                date_created: created,
                date_active: active,
                current,
            }
        },
    )
    .collect()
}

fn fixture_voice_bars() -> Vec<f32> {
    [
        0.18, 0.32, 0.54, 0.39, 0.72, 0.48, 0.28, 0.62, 0.86, 0.45, 0.31, 0.68, 0.52, 0.91,
        0.57, 0.34, 0.76, 0.43, 0.63, 0.29, 0.82, 0.49, 0.36, 0.71, 0.55, 0.93, 0.44, 0.26,
        0.65, 0.51, 0.78, 0.38, 0.59, 0.31, 0.73, 0.47, 0.88, 0.56, 0.33, 0.69, 0.42, 0.81,
    ]
    .to_vec()
}

fn format_voice_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn paint_voice_waveform(ui: &mut Ui, bars: &[f32], width: f32) {
    let theme = crate::theme::current(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), egui::Sense::hover());
    let Some((first, rest)) = bars.split_first() else {
        return;
    };
    let count = rest.len() + 1;
    let gap = 2.0;
    let bar_width = ((rect.width() - gap * (count - 1) as f32) / count as f32).max(1.0);
    for (index, value) in std::iter::once(first).chain(rest).enumerate() {
        let height = 4.0 + value.clamp(0.0, 1.0) * 22.0;
        let x = rect.left() + index as f32 * (bar_width + gap) + bar_width / 2.0;
        ui.painter().line_segment(
            [
                pos2(x, rect.center().y - height / 2.0),
                pos2(x, rect.center().y + height / 2.0),
            ],
            egui::Stroke::new(bar_width.min(2.6), theme.colors.window_active_text_fg),
        );
    }
}

const EMOJI_CATEGORIES: &[(&str, &str, &[(&str, &str)])] = &[
    (
        "Recentes",
        "🕘",
        &[
            ("😀", "sorriso feliz"),
            ("❤️", "coração amor"),
            ("👍", "curtir"),
            ("🎉", "festa parabéns"),
        ],
    ),
    (
        "Smileys",
        "🙂",
        &[
            ("😀", "sorriso feliz"),
            ("😃", "sorriso"),
            ("😂", "risada choro"),
            ("😊", "feliz"),
            ("😍", "amor olhos"),
            ("🥰", "amor carinho"),
            ("😎", "óculos legal"),
            ("🤔", "pensando"),
            ("😢", "triste choro"),
            ("😭", "chorando"),
            ("😡", "raiva"),
            ("😴", "sono"),
            ("🤗", "abraço"),
            ("🙃", "invertido"),
            ("😉", "piscando"),
            ("😅", "suor alívio"),
        ],
    ),
    (
        "Pessoas",
        "👋",
        &[
            ("👋", "oi aceno"),
            ("🙌", "comemorar"),
            ("👏", "aplauso"),
            ("🙏", "obrigado por favor"),
            ("🤝", "aperto mãos"),
            ("💪", "força"),
            ("🧑‍🚀", "astronauta"),
            ("🧑‍🎨", "artista"),
            ("👨‍👩‍👧", "família"),
            ("🫶", "mãos coração"),
        ],
    ),
    (
        "Natureza",
        "🐈",
        &[
            ("🐈", "gato"),
            ("🐕", "cachorro"),
            ("🐈‍⬛", "gato preto"),
            ("🐶", "cachorro"),
            ("🦊", "raposa"),
            ("🐻", "urso"),
            ("🦋", "borboleta"),
            ("🌈", "arco íris"),
            ("🌙", "lua noite"),
            ("🌻", "girassol"),
            ("🌿", "folha planta"),
            ("☀️", "sol"),
        ],
    ),
    (
        "Comida",
        "🍎",
        &[
            ("🍎", "maçã fruta"),
            ("🍕", "pizza"),
            ("🍔", "hambúrguer"),
            ("🍓", "morango"),
            ("🍰", "bolo"),
            ("☕", "café"),
            ("🍩", "rosquinha"),
            ("🥑", "abacate"),
            ("🍉", "melancia"),
            ("🧋", "chá bebida"),
        ],
    ),
    (
        "Atividade",
        "⚽",
        &[
            ("⚽", "futebol bola"),
            ("🏀", "basquete"),
            ("🎮", "jogo videogame"),
            ("🎸", "guitarra música"),
            ("🎨", "arte pintura"),
            ("🎉", "festa"),
            ("🏆", "troféu prêmio"),
            ("🚴", "bicicleta"),
            ("🏄", "surfe"),
            ("🎵", "música nota"),
        ],
    ),
    (
        "Viagem",
        "🚗",
        &[
            ("🚗", "carro"),
            ("🚀", "foguete espaço"),
            ("✈️", "avião viagem"),
            ("🚲", "bicicleta"),
            ("🚂", "trem"),
            ("🏖️", "praia férias"),
            ("🏕️", "acampamento"),
            ("🌋", "vulcão"),
            ("🌆", "cidade"),
            ("🗺️", "mapa"),
        ],
    ),
    (
        "Objetos",
        "💡",
        &[
            ("💡", "lâmpada ideia"),
            ("📱", "telefone"),
            ("💻", "computador"),
            ("📷", "câmera foto"),
            ("🎁", "presente"),
            ("🔑", "chave"),
            ("📚", "livros"),
            ("🕰️", "relógio"),
            ("🔔", "sino"),
            ("💎", "diamante"),
        ],
    ),
    (
        "Símbolos",
        "💯",
        &[
            ("❤️", "coração amor"),
            ("🔥", "fogo"),
            ("✅", "certo feito"),
            ("❌", "não errado"),
            ("💯", "cem perfeito"),
            ("⭐", "estrela"),
            ("✨", "brilho"),
            ("⚠️", "atenção alerta"),
            ("♻️", "reciclar"),
            ("💬", "mensagem"),
        ],
    ),
    (
        "Bandeiras",
        "🏳️",
        &[
            ("🏳️", "bandeira branca"),
            ("🏴", "bandeira preta"),
            ("🏁", "chegada corrida"),
            ("🏳️‍🌈", "orgulho arco íris"),
            ("🇧🇷", "brasil"),
            ("🇺🇸", "estados unidos"),
            ("🇬🇧", "reino unido"),
            ("🇯🇵", "japão"),
            ("🇵🇹", "portugal"),
            ("🇫🇷", "frança"),
        ],
    ),
];
/// `st::emojiPanWidth` (tdesktop 7.3.2, chat_helpers.style).
const PICKER_WIDTH: f32 = 345.0;
/// Panel height ceiling; `st::emojiPanMaxHeight` is 640.
const PICKER_MAX_HEIGHT: f32 = 384.0;
/// Scroll height for picker content; `st::emojiSetMaxHeight` is 197.
const PICKER_GRID_MAX_HEIGHT: f32 = 260.0;
/// `st::stickersSize` (64×64) tile edge.
const PICKER_TILE_SIZE: f32 = 64.0;
/// tdesktop keeps the recent-emoji list at roughly 18 entries.
const EMOJI_RECENTS_CAP: usize = 18;
/// Unicode skin-tone modifiers, levels 1-5.
const SKIN_TONES: [char; 5] = [
    '\u{1F3FB}',
    '\u{1F3FC}',
    '\u{1F3FD}',
    '\u{1F3FE}',
    '\u{1F3FF}',
];
/// First code point of the panel's emoji that accept a skin-tone modifier.
const SKIN_TONE_BASES: [char; 9] = ['👋', '🙌', '👏', '🙏', '🤝', '💪', '🧑', '🚴', '🏄'];

/// Applies the selected skin tone to emoji that support one.
fn tone_applied(emoji: &str, tone: u8) -> String {
    if tone == 0 || tone as usize > SKIN_TONES.len() {
        return emoji.to_owned();
    }
    let mut chars = emoji.chars();
    let Some(base) = chars.next() else {
        return emoji.to_owned();
    };
    if !SKIN_TONE_BASES.contains(&base) || emoji.chars().any(|c| SKIN_TONES.contains(&c)) {
        return emoji.to_owned();
    }
    let mut toned = String::with_capacity(emoji.len() + 4);
    toned.push(base);
    toned.push(SKIN_TONES[tone as usize - 1]);
    toned.extend(chars);
    toned
}
const ONLINE_GREEN: Color32 = Color32::from_rgb(0x46, 0xba, 0x43);
const DRAWER_WIDTH: f32 = 250.0;
type MediaKey = (i64, i32);

/// Small vector glyphs for lightbox menu actions without upstream icon
/// assets (icons.rs is outside the viewer region), drawn in the same grid as
/// `icons::draw`.
#[derive(Clone, Copy)]
enum MenuGlyph {
    Rotate,
    Flip,
}

fn draw_menu_glyph(painter: &egui::Painter, center: Pos2, glyph: MenuGlyph, color: Color32) {
    let stroke = egui::Stroke::new(1.6, color);
    match glyph {
        MenuGlyph::Rotate => {
            // A circle with an arrowhead on top, sweeping clockwise.
            painter.circle_stroke(center, 6.0, stroke);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(center.x - 3.5, center.y - 9.0),
                    pos2(center.x + 3.5, center.y - 6.0),
                    pos2(center.x - 3.5, center.y - 3.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        MenuGlyph::Flip => {
            // Two triangles mirrored on the vertical axis.
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(center.x - 7.0, center.y - 4.0),
                    pos2(center.x - 1.0, center.y - 7.0),
                    pos2(center.x - 1.0, center.y + 7.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(center.x + 7.0, center.y + 4.0),
                    pos2(center.x + 1.0, center.y + 7.0),
                    pos2(center.x + 1.0, center.y - 7.0),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum GlobalSearchTab {
    #[default]
    Chats,
    Messages,
    Files,
    Links,
    Music,
    Voice,
}

impl GlobalSearchTab {
    fn label(self) -> &'static str {
        match self {
            GlobalSearchTab::Chats => "Chats",
            GlobalSearchTab::Messages => "Messages",
            GlobalSearchTab::Files => "Files",
            GlobalSearchTab::Links => "Links",
            GlobalSearchTab::Music => "Music",
            GlobalSearchTab::Voice => "Voice",
        }
    }

    /// The core shared-media kind behind the tab; `None` for the two
    /// text-driven tabs.
    fn kind(self) -> Option<&'static str> {
        match self {
            GlobalSearchTab::Chats | GlobalSearchTab::Messages => None,
            GlobalSearchTab::Files => Some("file"),
            GlobalSearchTab::Links => Some("link"),
            GlobalSearchTab::Music => Some("audio"),
            GlobalSearchTab::Voice => Some("voice"),
        }
    }

    fn empty_result(self) -> &'static str {
        match self {
            GlobalSearchTab::Chats => "No chats found.",
            GlobalSearchTab::Messages => "No messages found.",
            GlobalSearchTab::Files => "No files found.",
            GlobalSearchTab::Links => "No links found.",
            GlobalSearchTab::Music => "No music found.",
            GlobalSearchTab::Voice => "No voice messages found.",
        }
    }
}

struct GlobalChatResult {
    id: i64,
    kind: String,
    title: String,
    photo_id: Option<String>,
    username: Option<String>,
    members: Option<i32>,
    preview: Option<String>,
}

struct GlobalMessageResult {
    message: MessageRow,
    chat_title: String,
    chat_kind: String,
    photo_id: Option<String>,
}

enum GlobalSearchResults {
    Chats(Vec<GlobalChatResult>),
    Messages(Vec<GlobalMessageResult>, usize),
}

fn global_chat_result(chat: actions::FoundChat) -> GlobalChatResult {
    GlobalChatResult {
        id: chat.id,
        kind: chat.kind,
        title: chat.title,
        photo_id: chat.photo_id,
        username: chat.username,
        members: chat.members,
        preview: None,
    }
}

fn global_search_fixture_data() -> (Vec<GlobalChatResult>, Vec<GlobalMessageResult>) {
    let chats = vec![
        GlobalChatResult {
            id: -8_101,
            kind: "group".into(),
            title: "Projeto Aurora".into(),
            photo_id: None,
            username: Some("projetoaurora".into()),
            members: Some(8),
            preview: Some("Reunião de produto · pauta e horários atualizados".into()),
        },
        GlobalChatResult {
            id: 8_102,
            kind: "user".into(),
            title: "Marina Costa".into(),
            photo_id: None,
            username: Some("marinacosta".into()),
            members: None,
            preview: Some("Reunião confirmada · documento de pesquisa".into()),
        },
        GlobalChatResult {
            id: -8_103,
            kind: "group".into(),
            title: "Design de Produto".into(),
            photo_id: None,
            username: Some("designproduto".into()),
            members: Some(12),
            preview: Some("Reunião de design · amanhã às 10h".into()),
        },
    ];
    let samples = [
        (
            -8_101,
            "Projeto Aurora",
            "Marina Alves",
            314,
            "A reunião de produto começa às 15h; deixei a pauta no canal.",
        ),
        (
            8_102,
            "Marina Costa",
            "Rafael Lima",
            220,
            "Confirmei a reunião e atualizei o documento de pesquisa.",
        ),
        (
            -8_103,
            "Design de Produto",
            "Joana Martins",
            122,
            "A reunião de design ficou para amanhã às 10h.",
        ),
    ];
    let messages = samples
        .into_iter()
        .enumerate()
        .map(|(day, (peer, chat_title, sender, id, text))| {
            // One result per day, so the date headers show.
            let mut message = fixture_message(
                peer,
                id,
                text,
                1_765_000_000 - day as i64 * 86_400 - i64::from(id),
            );
            message.sender_id = Some(i64::from(id) + 10_000);
            message.sender_name = sender.into();
            message.outgoing = false;
            GlobalMessageResult {
                message,
                chat_title: chat_title.into(),
                chat_kind: if peer < 0 { "group" } else { "user" }.into(),
                photo_id: None,
            }
        })
        .collect();
    (chats, messages)
}

fn fixture_texture(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(ctx.load_texture(name, crate::color_image(image), TextureOptions::LINEAR))
}

fn fixture_gif_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(PICKER_GIF)).ok()?;
    let mut frames = decoder.into_frames();
    let image = frames.next()?.ok()?.into_buffer();
    Some(ctx.load_texture(
        "GIF de demonstração",
        crate::color_image(image),
        TextureOptions::LINEAR,
    ))
}

fn picker_tile(
    ui: &mut Ui,
    texture: Option<&TextureHandle>,
    placeholder: &str,
    enabled: bool,
    size: f32,
    caption: Option<&str>,
) -> egui::Response {
    let theme = crate::theme::current(ui.ctx());
    ui.vertical_centered(|ui| {
        let (rect, response) = ui.allocate_exact_size(
            vec2(size, size),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        ui.painter().rect_filled(
            rect,
            8.0,
            if response.hovered() {
                theme.colors.dialogs_bg_over
            } else {
                theme.colors.filter_input_inactive_bg
            },
        );
        if let Some(texture) = texture {
            ui.painter().image(
                texture.id(),
                rect.shrink(3.0),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                placeholder,
                FontId::proportional(29.0),
                theme.colors.window_fg,
            );
        }
        if let Some(caption) = caption {
            ui.add_sized(
                [72.0, 17.0],
                egui::Label::new(
                    egui::RichText::new(caption).small().color(theme.colors.dialogs_text_fg),
                )
                .truncate(),
            );
        }
        response
    })
    .inner
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum PickerTab {
    #[default]
    Emoji,
    Stickers,
    Gifs,
}

impl PickerTab {
    fn label(self) -> &'static str {
        match self {
            Self::Emoji => "Emoji",
            Self::Stickers => "Stickers",
            Self::Gifs => "GIFs",
        }
    }

    fn is_remote(self) -> bool {
        self != Self::Emoji
    }
}

fn channel_peer(peer: i64) -> bool {
    peer < -1_000_000_000_000
}

fn image_message(row: &MessageRow) -> bool {
    row.kind == "photo"
        || (row.kind == "document"
            && Path::new(&row.file_name)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "jpg" | "jpeg" | "png" | "webp"
                    )
                }))
}

fn viewable_media(row: &MessageRow) -> bool {
    image_message(row) || matches!(row.kind.as_str(), "gif" | "sticker")
}

/// Own single media whose caption the composer can edit through
/// `Request::Edit`. Albums are left out: editing one caption would not
/// represent the album.
fn editable_caption(row: &MessageRow) -> bool {
    matches!(
        row.kind.as_str(),
        "photo" | "video" | "gif" | "document"
    ) && row.grouped_id.is_none()
}

/// Whether the entities carry a kind the composer's typing shortcuts
/// (`markup::parse`) write back, so a formatting-aware copy can be rebuilt.
fn round_trips_markdown(row: &MessageRow) -> bool {
    row.entities.iter().any(|entity| {
        matches!(
            entity.kind.as_str(),
            "bold" | "italic" | "strike" | "spoiler" | "code" | "pre"
        )
    })
}

/// Rebuilds the typing-shortcut markers from the entities that round-trip
/// (`**bold**`, `__italic__`, `~~strike~~`, `||spoiler||`, `` `code` `` and
/// ```` ```pre``` ````), mirroring how the composer stores formatting. Other
/// entities (links, mentions) keep their visible text.
fn message_with_formatting(row: &MessageRow) -> String {
    const MARKERS: [(&str, &str); 6] = [
        ("pre", "```"),
        ("bold", "**"),
        ("italic", "__"),
        ("strike", "~~"),
        ("spoiler", "||"),
        ("code", "`"),
    ];
    let text = row.text.as_str();
    // (byte offset, open?, marker); markers wrap spans like a stack, so at the
    // same offset closings come first.
    let mut events: Vec<(usize, bool, &'static str)> = Vec::new();
    for entity in &row.entities {
        let Some((_, marker)) = MARKERS.iter().find(|(kind, _)| *kind == entity.kind) else {
            continue;
        };
        let Some((start, end)) = chats::entity_byte_range(text, entity.offset, entity.length)
        else {
            continue;
        };
        events.push((start, true, marker));
        events.push((end, false, marker));
    }
    events.sort_by(|(start, open, _), (other_start, other_open, _)| {
        start.cmp(other_start).then(open.cmp(other_open))
    });
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (offset, _, marker) in events {
        let offset = offset.min(text.len());
        out.push_str(&text[at..offset]);
        out.push_str(marker);
        at = offset;
    }
    out.push_str(&text[at..]);
    out
}

fn album_end(rows: &[MessageRow], start: usize) -> usize {
    let Some(row) = rows.get(start) else {
        return start;
    };
    let is_media = |row: &MessageRow| matches!(row.kind.as_str(), "photo" | "video");
    let Some(grouped_id) = row
        .grouped_id
        .as_deref()
        .filter(|grouped_id| !grouped_id.is_empty())
        .filter(|_| is_media(row))
    else {
        return start + 1;
    };
    let same_group = |candidate: &MessageRow| {
        candidate.peer_id == row.peer_id
            && is_media(candidate)
            && candidate.grouped_id.as_deref() == Some(grouped_id)
    };
    if start > 0 && same_group(&rows[start - 1]) {
        return start + 1;
    }
    let mut end = start + 1;
    while end < rows.len() && same_group(&rows[end]) {
        end += 1;
    }
    if (2..=10).contains(&(end - start)) {
        end
    } else {
        start + 1
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ChatListFilter {
    #[default]
    All,
    People,
    Groups,
    Channels,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum SharedMediaTab {
    #[default]
    Photos,
    Files,
    Links,
    Music,
    Voice,
    Gifs,
    Pinned,
}

impl SharedMediaTab {
    const ALL: [Self; 7] = [
        Self::Photos,
        Self::Files,
        Self::Links,
        Self::Music,
        Self::Voice,
        Self::Gifs,
        Self::Pinned,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Photos => "Fotos",
            Self::Files => "Arquivos",
            Self::Links => "Links",
            Self::Music => "Música",
            Self::Voice => "Voz",
            Self::Gifs => "GIFs",
            Self::Pinned => "Fixadas",
        }
    }

    fn api_kind(self) -> &'static str {
        match self {
            Self::Photos => "photo",
            Self::Files => "file",
            Self::Links => "link",
            Self::Music => "audio",
            Self::Voice => "voice",
            Self::Gifs => "gif",
            Self::Pinned => "pinned",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Photos => Icon::Photo,
            Self::Files => Icon::File,
            Self::Links => Icon::Link,
            Self::Music => Icon::Audio,
            Self::Voice => Icon::Voice,
            Self::Gifs => Icon::Gif,
            Self::Pinned => Icon::Pin,
        }
    }

    fn includes(self, row: &MessageRow) -> bool {
        match self {
            Self::Photos => image_message(row) && row.kind != "gif",
            // History rows carry no pinned flag, so the pinned tab has no
            // cached fallback; it only shows the remote listing.
            Self::Pinned => false,
            Self::Files => row.kind == "document" && !image_message(row),
            Self::Links => {
                row.web.is_some()
                    || row
                        .entities
                        .iter()
                        .any(|entity| matches!(entity.kind.as_str(), "url" | "textUrl"))
            }
            Self::Music => row.kind == "audio",
            Self::Voice => row.kind == "voice",
            Self::Gifs => row.kind == "gif",
        }
    }
}

impl ChatListFilter {
    const OPTIONS: [Self; 4] = [Self::All, Self::People, Self::Groups, Self::Channels];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Todos",
            Self::People => "Pessoas",
            Self::Groups => "Grupos",
            Self::Channels => "Canais",
        }
    }

    fn includes(self, row: &DialogRow) -> bool {
        match self {
            Self::All => true,
            Self::People => row.kind == "user",
            Self::Groups => matches!(row.kind.as_str(), "group" | "supergroup"),
            Self::Channels => row.kind == "channel",
        }
    }
}

struct Profile {
    config: PathBuf,
    data: PathBuf,
    media: PathBuf,
}

impl Profile {
    fn locate() -> Result<Self, String> {
        let portable = std::env::var_os("OXIGRAM_HOME").map(PathBuf::from);
        let directory = |standard: fn() -> Option<PathBuf>| {
            portable
                .clone()
                .or_else(standard)
                .map(|dir| dir.join(APP_ID))
                .ok_or_else(|| "Pasta do perfil do Oxigram indisponível.".to_owned())
        };
        Ok(Self {
            config: directory(dirs::config_dir)?,
            data: directory(dirs::data_dir)?,
            media: directory(dirs::cache_dir)?.join("media"),
        })
    }

    fn protected(&self) -> bool {
        self.config.join(oxigram_core::vault::FILE_NAME).exists()
            || self.data.join("oxigram.db.enc").exists()
    }

    fn open(&self) -> Result<Connection, String> {
        if self.protected() {
            return Err("Este perfil está protegido. Abra-o no cliente Oxigram.".into());
        }
        let conn = Connection::open_with_flags(
            self.data.join("oxigram.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|_| "Não foi possível abrir o histórico local do Oxigram.".to_owned())?;
        oxigram_core::store::crypt::use_key(&conn, None).map_err(|err| err.to_string())?;
        conn.busy_timeout(std::time::Duration::from_millis(500))
            .map_err(|err| err.to_string())?;
        Ok(conn)
    }
}

enum Request {
    Lock,
    Unlock(PasscodeSecret),
    ManagePasscode(PasscodeOperation),
    SetProxy(ProxyConfig),
    NotificationPreferences(NotificationPreferences),
    ActiveChat(Option<i64>),
    RequestCode(String),
    QrLogin,
    SubmitLoginCode(String),
    SubmitLoginPassword(String),
    BackToPhone(PhoneLoginStage),
    Dialogs,
    CacheSize,
    ClearCache,
    Contacts,
    BlockedUsers,
    UnblockUser(i64),
    PrivacySetting(privacy::PrivacyKey),
    SavePrivacy {
        key: privacy::PrivacyKey,
        visibility: privacy::Visibility,
        always_allow: Vec<i64>,
        never_allow: Vec<i64>,
    },
    Sessions,
    CloudPassword,
    SaveFolder(Folder),
    Avatar {
        peer: i64,
        photo: i64,
    },
    PickAttachment {
        peer: i64,
        media_only: bool,
    },
    PickerMedia(PickerTab),
    PickerStickerSets,
    PickerThumbnail(Arc<actions::ComposerMedia>),
    SendPickerMedia {
        peer: i64,
        reply: Option<i32>,
        media: Arc<actions::ComposerMedia>,
        send_as_id: Option<i64>,
    },
    SendAs(i64),
    Send {
        peer: i64,
        text: String,
        reply: Option<i32>,
        schedule_date: Option<i32>,
        send_as_id: Option<i64>,
    },
    SendPoll {
        peer: i64,
        question: String,
        answers: Vec<String>,
        anonymous: bool,
        multiple_choice: bool,
        reply: Option<i32>,
        send_as_id: Option<i64>,
    },
    PrepareVoice {
        peer: i64,
        sequence: u64,
        samples: Vec<f32>,
        sample_rate: u32,
    },
    SendVoice {
        peer: i64,
        sequence: u64,
        reply: Option<i32>,
        voice: crate::voice_recording::Encoded,
        send_as_id: Option<i64>,
    },
    Edit {
        peer: i64,
        id: i32,
        text: String,
    },
    Read(i64),
    Unread(i64),
    Search {
        peer: i64,
        query: String,
        sequence: u64,
    },
    GlobalSearch {
        query: String,
        sequence: u64,
        tab: GlobalSearchTab,
    },
    Pinned(i64),
    ScheduledMessages(i64),
    DeleteScheduled {
        peer: i64,
        ids: Vec<i32>,
    },
    SharedMedia {
        peer: i64,
        tab: SharedMediaTab,
        sequence: u64,
    },
    Attach {
        peer: i64,
        paths: Vec<PathBuf>,
        caption: String,
        /// Per-file captions from the SendFilesBox, parallel to `paths`;
        /// an empty entry falls back to `caption` for that file.
        captions: Vec<String>,
        reply: Option<i32>,
        send_as_id: Option<i64>,
        group_as_album: bool,
        compress_photos: bool,
    },
    Delete {
        peer: i64,
        ids: Vec<i32>,
    },
    /// The same deletion with `revoke`, so the message disappears for every
    /// participant (own messages outside channels).
    DeleteEveryone {
        peer: i64,
        ids: Vec<i32>,
    },
    Forward {
        source: i64,
        ids: Vec<i32>,
        target: i64,
        drop_author: bool,
    },
    React {
        peer: i64,
        id: i32,
        emoji: String,
    },
    PinMessage {
        peer: i64,
        id: i32,
        pinned: bool,
    },
    PressButton {
        peer: i64,
        id: i32,
        data: String,
    },
    PhotoReactions(i64),
    ExportPhoto(MediaKey, PhotoOutput),
    MessageLink(MediaKey),
    Report {
        key: MediaKey,
        flow: u64,
        option: Vec<u8>,
        comment: String,
    },
    #[cfg(target_os = "linux")]
    Clip(MediaKey),
    /// `Ok(Some(path))` saved, `Ok(None)` cancelled, `Err` failed.
    DownloadDocument(MediaKey, DocumentCancel),
    Archive {
        peer: i64,
        archived: bool,
    },
    PinDialog {
        peer: i64,
        pinned: bool,
    },
    ClearHistory(i64),
    DeleteChat(i64),
    Mute {
        peer: i64,
        mute_until: i32,
    },
    PeerInfo(i64),
    MyAccount,
    GroupMembers(i64),
    BotCommands(i64),
    SignOut,
    Page {
        peer: i64,
        before: Option<i32>,
        revision: u64,
    },
    Image {
        key: MediaKey,
        original: bool,
    },
    /// Resolves the discussion group of a channel post via
    /// `chats::discussion`: (discussion chat, thread-root message).
    Discussion {
        peer: i64,
        id: i32,
    },
    /// Fetches one message by (peer, id) through `chats::messages_by_id`:
    /// the channel post pinned at the top of its discussion group.
    DiscussionRoot {
        peer: i64,
        id: i32,
    },
    /// Casts or re-casts a poll vote (`chats::poll_vote`); the positions
    /// index `PollData::options`, an empty list retracts the vote.
    PollVote {
        peer: i64,
        id: i32,
        options: Vec<usize>,
    },
}

struct PollComposer {
    question: String,
    answers: Vec<String>,
    anonymous: bool,
    multiple_choice: bool,
    error: Option<String>,
    waiting: bool,
}

impl PollComposer {
    fn new() -> Self {
        Self {
            question: String::new(),
            answers: vec![String::new(), String::new()],
            anonymous: true,
            multiple_choice: false,
            error: None,
            waiting: false,
        }
    }

    fn fixture() -> Self {
        Self {
            question: "Qual horário funciona melhor?".into(),
            answers: vec!["Hoje às 15:00".into(), "Amanhã às 10:00".into()],
            anonymous: true,
            multiple_choice: false,
            error: None,
            waiting: false,
        }
    }

    fn validation_error(&self) -> Option<&'static str> {
        let question = self.question.trim();
        if question.is_empty() {
            return Some("Escreva uma pergunta.");
        }
        if question.chars().count() > MAX_POLL_QUESTION_LEN {
            return Some("A pergunta pode ter até 255 caracteres.");
        }
        if !(2..=MAX_POLL_ANSWERS).contains(&self.answers.len()) {
            return Some("Adicione de 2 a 12 opções.");
        }
        if self.answers.iter().any(|answer| answer.trim().is_empty()) {
            return Some("Preencha ou remova as opções vazias.");
        }
        if self
            .answers
            .iter()
            .any(|answer| answer.trim().chars().count() > MAX_POLL_ANSWER_LEN)
        {
            return Some("Cada opção pode ter até 100 caracteres.");
        }
        let mut unique = HashSet::new();
        if self
            .answers
            .iter()
            .any(|answer| !unique.insert(answer.trim()))
        {
            return Some("As opções precisam ser diferentes.");
        }
        None
    }
}

struct ScheduleDialog {
    peer: i64,
    text: String,
    reply: Option<i32>,
    send_as_id: Option<i64>,
    /// The day picked in the calendar grid.
    day: NaiveDate,
    hour: u32,
    minute: u32,
    /// The month the calendar grid shows, independent of `day` so the user
    /// can navigate away and come back.
    view_month: (i32, u32),
    error: Option<String>,
}

impl ScheduleDialog {
    fn new(peer: i64, text: String, reply: Option<i32>, send_as_id: Option<i64>) -> Self {
        let suggested = Local::now() + chrono::Duration::hours(1);
        let day = suggested.date_naive();
        Self {
            peer,
            text,
            reply,
            send_as_id,
            day,
            hour: suggested.hour(),
            minute: suggested.minute(),
            view_month: (day.year(), day.month()),
            error: None,
        }
    }

    /// tdesktop's quick slots: the next full hour today and tomorrow at the
    /// same time. `None` when the slot already lies in the past.
    fn quick_slots() -> Vec<(&'static str, NaiveDate, u32, u32)> {
        let now = Local::now();
        let next_hour = now + chrono::Duration::hours(1);
        let mut slots = Vec::with_capacity(3);
        let today = now.date_naive();
        if next_hour.date_naive() == today {
            slots.push(("Hoje", today, next_hour.hour(), 0));
        }
        slots.push(("Amanhã", (now + chrono::Duration::days(1)).date_naive(), now.hour(), now.minute()));
        if let Some(next_week) = now.date_naive().checked_add_days(chrono::Days::new(7)) {
            slots.push(("Próxima semana", next_week, now.hour(), now.minute()));
        }
        slots
    }

    fn timestamp(&self) -> Result<i32, String> {
        let time = NaiveTime::from_hms_opt(self.hour, self.minute, 0)
            .ok_or_else(|| "Horário inválido.".to_owned())?;
        let local_time = match Local.from_local_datetime(&self.day.and_time(time)) {
            chrono::LocalResult::Single(value) => value,
            chrono::LocalResult::Ambiguous(_, _) => {
                return Err("Esse horário ocorre duas vezes no fuso local.".into());
            }
            chrono::LocalResult::None => {
                return Err("Esse horário não existe no fuso local.".into());
            }
        };
        let timestamp = local_time.timestamp();
        if timestamp <= Local::now().timestamp() {
            return Err("Escolha um horário futuro.".into());
        }
        i32::try_from(timestamp)
            .map_err(|_| "A data está fora do intervalo aceito pelo Telegram.".into())
    }
}

/// tdesktop's schedule calendar: a month grid with a navigation header and
/// the weekday row (Monday first), one button per day. Clicking a day picks
/// it; days of the neighbor months render dimmed and still select.
fn schedule_calendar(ui: &mut Ui, schedule: &mut ScheduleDialog, theme: &crate::theme::Theme) {
    const WEEKDAYS: [&str; 7] = ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"];
    const MONTHS: [&str; 12] = [
        "janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto",
        "setembro", "outubro", "novembro", "dezembro",
    ];
    let (year, month) = schedule.view_month;
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return;
    };
    let grid_start = first
        .checked_sub_days(chrono::Days::new(u64::from(
            first.weekday().num_days_from_monday(),
        )))
        .unwrap_or(first);
    egui::Frame::new()
        .fill(theme.colors.filter_input_inactive_bg)
        .corner_radius(8)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("◀").clicked()
                    && let Some(previous) = first.pred_opt().map(|previous_month| {
                        (previous_month.year(), previous_month.month())
                    })
                {
                    schedule.view_month = previous;
                }
                ui.label(
                    egui::RichText::new(format!(
                        "{} {year}",
                        MONTHS[(month as usize - 1).min(11)]
                    ))
                    .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("▶").clicked()
                        && let Some(next) = first.checked_add_months(chrono::Months::new(1)).map(
                            |next_month| (next_month.year(), next_month.month()),
                        )
                    {
                        schedule.view_month = next;
                    }
                });
            });

            egui::Grid::new(("schedule-calendar", year, month))
                .min_col_width(0.0)
                .spacing([2.0, 2.0])
                .show(ui, |ui| {
                    for day in WEEKDAYS {
                        ui.add_sized(
                            [40.0, 18.0],
                            egui::Label::new(
                                egui::RichText::new(day)
                                    .size(theme.typography.small)
                                    .color(theme.colors.dialogs_date_fg),
                            )
                            .selectable(false),
                        );
                    }
                    ui.end_row();
                    for week in 0..6usize {
                        for day_offset in 0..7usize {
                            let Some(date) = grid_start
                                .checked_add_days(chrono::Days::new(
                                    (week * 7 + day_offset) as u64,
                                ))
                            else {
                                ui.label("");
                                continue;
                            };
                            let same_month = date.month() == month && date.year() == year;
                            let selected = date == schedule.day;
                            let label = egui::RichText::new(date.day().to_string())
                                .size(theme.typography.small)
                                .color(if selected || same_month {
                                    theme.colors.window_fg
                                } else {
                                    theme.colors.dialogs_date_fg
                                });
                            let button = egui::Button::new(label)
                                .fill(if selected {
                                    theme.colors.dialogs_bg_active
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(6.0);
                            if ui.add_sized([40.0, 26.0], button).clicked() {
                                schedule.day = date;
                                schedule.view_month = (date.year(), date.month());
                                schedule.error = None;
                            }
                        }
                        ui.end_row();
                    }
                });
        });
}

#[derive(Clone, Copy)]
enum ChatListAction {
    ClearHistory,
    DeleteChat,
}

/// What a refused send was trying to deliver, so the "!" click can retry it
/// through the same request the composer uses.
struct FailedSend {
    text: String,
    reply: Option<i32>,
}

#[derive(Clone)]
struct ChatActionConfirmation {
    peer: i64,
    title: String,
    kind: String,
    action: ChatListAction,
}

/// Which Privacy & Security sub-window is open, in tdesktop's row order.
/// Data Settings has no backend yet, so it has no pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrivacyPane {
    LastSeen,
    ProfilePhoto,
    Calls,
    Forwards,
    Sessions,
    CloudPassword,
}

impl PrivacyPane {
    /// The privacy rule this pane edits, for the four rule panes.
    fn key(self) -> Option<privacy::PrivacyKey> {
        match self {
            Self::LastSeen => Some(privacy::PrivacyKey::LastSeen),
            Self::ProfilePhoto => Some(privacy::PrivacyKey::ProfilePhoto),
            Self::Calls => Some(privacy::PrivacyKey::Calls),
            Self::Forwards => Some(privacy::PrivacyKey::Forwards),
            Self::Sessions | Self::CloudPassword => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::LastSeen => "Last Seen & Online",
            Self::ProfilePhoto => "Profile Photo",
            Self::Calls => "Calls",
            Self::Forwards => "Forwarded Messages",
            Self::Sessions => "Sessions",
            Self::CloudPassword => "Cloud Password",
        }
    }

    /// The "Who can …" question shown under the pane title.
    fn question(self) -> &'static str {
        match self {
            Self::LastSeen => "Who can see my last seen and online status?",
            Self::ProfilePhoto => "Who can see my profile photo?",
            Self::Calls => "Who can call me?",
            Self::Forwards => "Who can forward my messages?",
            Self::Sessions => "Signed-in devices for this account.",
            Self::CloudPassword => "The 2FA password for this account.",
        }
    }
}

enum Update {
    PasscodeAvailable(bool),
    PasscodeManaged(Result<bool, String>),
    PhoneRequired,
    LoginNeedsKeys,
    CodeSent {
        phone: String,
        via: String,
        length: Option<usize>,
    },
    QrReady {
        path: String,
        size: i32,
        expires: i64,
    },
    QrLoginError(String),
    LoginNeedsPassword(Option<String>),
    LoginAuthenticated,
    LoginError {
        message: String,
        stage: PhoneLoginStage,
    },
    Unlock(Result<(), String>),
    ProxyUpdated(Result<(), String>),
    LockFailed(String),
    LockUnavailable(String),
    Dialogs(Result<Vec<DialogRow>, String>),
    CacheSize(u64),
    CacheCleared(u64),
    Contacts(Result<Vec<actions::Contact>, String>),
    BlockedUsers(Result<Vec<online::BlockedUser>, String>),
    UnblockedUser(i64, Result<(), String>),
    PrivacySetting(
        privacy::PrivacyKey,
        Result<privacy::PrivacySetting, String>,
    ),
    PrivacySaved(
        privacy::PrivacyKey,
        Result<privacy::PrivacySetting, String>,
    ),
    Sessions(Result<Vec<privacy::SessionRow>, String>),
    CloudPassword(Result<privacy::CloudPasswordStatus, String>),
    Folders(Result<Vec<Folder>, String>),
    FolderSaved(Result<Vec<Folder>, String>),
    PeerInfo(i64, Result<online::PeerInfo, String>),
    MyAccount(Result<AccountProfile, String>),
    GroupMembers(i64, Result<Vec<online::GroupMember>, String>),
    SendAsPeers(i64, Result<Vec<online::SendAsIdentity>, String>),
    BotCommands(i64, Result<Vec<(String, String)>, String>),
    Page {
        revision: u64,
        before: Option<i32>,
        rows: Result<Vec<MessageRow>, String>,
    },
    Image(MediaKey, Option<ColorImage>),
    Avatar((i64, i64), Option<ColorImage>),
    PickedAttachment {
        peer: i64,
        paths: Vec<PathBuf>,
    },
    PickerMedia(PickerTab, Result<Vec<Arc<actions::ComposerMedia>>, String>),
    PickerStickerSets(Result<Vec<PickerStickerSet>, String>),
    PickerThumbnail(i64, Option<ColorImage>),
    CachedDialogs(Vec<DialogRow>),
    Connected(Result<(), String>),
    Search {
        sequence: u64,
        rows: Result<Vec<MessageRow>, String>,
    },
    GlobalSearch {
        sequence: u64,
        results: Result<GlobalSearchResults, String>,
    },
    Pinned(i64, Result<Vec<MessageRow>, String>),
    ScheduledMessages(i64, Result<Vec<MessageRow>, String>),
    SharedMedia {
        peer: i64,
        tab: SharedMediaTab,
        sequence: u64,
        rows: Result<Vec<MessageRow>, String>,
    },
    PhotoReactions(i64, Result<Vec<String>, String>),
    PhotoExport(MediaKey, Result<PhotoExport, String>),
    MessageLink(Result<String, String>),
    ButtonAnswer(Result<actions::ButtonAnswer, String>),
    Report(u64, Result<actions::ReportStep, String>),
    #[cfg(target_os = "linux")]
    Clip(MediaKey, Result<crate::chat_playback::Clip, String>),
    DownloadProgress(MediaKey, Option<u64>),
    DocumentSaved(MediaKey, Result<Option<PathBuf>, String>),
    Event(Vec<UiEvent>),
    Sent {
        peer: i64,
        result: Result<Option<MessageRow>, String>,
    },
    PollSent {
        peer: i64,
        result: Result<MessageRow, String>,
    },
    SentAttachments {
        peer: i64,
        result: Result<Vec<MessageRow>, String>,
    },
    VoicePrepared {
        peer: i64,
        sequence: u64,
        result: Result<crate::voice_recording::Encoded, String>,
    },
    VoiceSent {
        peer: i64,
        sequence: u64,
        result: Result<MessageRow, String>,
    },
    Action(Result<(), String>),
    SignedOut(Result<(), String>),
    Locked,
    Discussion {
        peer: i64,
        result: Result<(i64, i32), String>,
    },
    DiscussionRoot {
        peer: i64,
        id: i32,
        result: Result<MessageRow, String>,
    },
    /// The voted poll message with the results as Telegram reports them now.
    PollResults(Result<MessageRow, String>),
}

#[derive(Clone)]
struct FolderEditor {
    folder: Folder,
    query: String,
    error: Option<String>,
}

impl FolderEditor {
    fn new(folder: Option<&Folder>) -> Self {
        Self {
            folder: folder.cloned().unwrap_or(Folder {
                id: 0,
                title: String::new(),
                editable: true,
                emoticon: None,
                contacts: true,
                non_contacts: false,
                groups: true,
                channels: true,
                bots: false,
                exclude_muted: false,
                exclude_read: false,
                exclude_archived: true,
                include: Vec::new(),
                exclude: Vec::new(),
            }),
            query: String::new(),
            error: None,
        }
    }
}

/// A passcode is held only until the core unlock attempt finishes. It is never
/// formatted, cloned, or included in an update sent back to the UI.
struct PasscodeSecret(String);

impl PasscodeSecret {
    fn expose(&self) -> &str {
        &self.0
    }
}

impl Default for PasscodeSecret {
    fn default() -> Self {
        Self(String::new())
    }
}

struct VoiceDraft {
    peer: i64,
    sequence: u64,
    reply: Option<i32>,
    state: VoiceState,
}

enum VoiceState {
    Recording(crate::voice_recording::Capture),
    Preparing { duration: Duration },
    Preview(VoicePreview),
    Sending(VoicePreview),
    Fixture(VoicePreview),
}

struct VoicePreview {
    encoded: Option<crate::voice_recording::Encoded>,
    duration: Duration,
    bars: Vec<f32>,
}

impl Drop for PasscodeSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

enum PasscodeOperation {
    Enable { new: PasscodeSecret },
    Change {
        current: PasscodeSecret,
        new: PasscodeSecret,
    },
    Disable { current: PasscodeSecret },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasscodeForm {
    Enable,
    Change,
    Disable,
}

enum PhotoOutput {
    Clipboard,
    File(String),
}

/// Cooperative cancel for a running [`Request::DownloadDocument`].
type DocumentCancel = Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

fn cancel_document(cancel: &DocumentCancel) {
    *cancel.0.lock().unwrap() = true;
    cancel.1.notify_all();
}

async fn wait_cancel(cancel: DocumentCancel) -> bool {
    tokio::task::spawn_blocking(move || {
        let (lock, signal) = &*cancel;
        let cancelled = lock.lock().unwrap();
        signal.wait_while(cancelled, |cancelled| !*cancelled).is_ok()
    })
    .await
    .unwrap_or(false)
}

enum PhotoExport {
    Copied(ColorImage),
    Saved,
    Cancelled,
}

#[derive(Clone)]
struct AccountProfile {
    id: i64,
    name: String,
    username: Option<String>,
    phone: Option<String>,
    bio: Option<String>,
    photo_id: Option<String>,
}

impl AccountProfile {
    fn synthetic() -> Self {
        Self {
            id: -8_008,
            name: "Alex Sample".into(),
            username: Some("alex_sample_demo".into()),
            phone: Some("+1 202-555-0147".into()),
            bio: Some("Synthetic profile for the Oxigram interface preview.".into()),
            photo_id: None,
        }
    }
}

fn account_detail_row(
    ui: &mut Ui,
    label: &str,
    value: Option<&str>,
    muted: Color32,
) -> Option<String> {
    let mut copied = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(label).small().color(muted));
            ui.add_space(2.0);
            ui.label(value.unwrap_or("Not provided"));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(value) = value
                && ui.button("Copy").clicked()
            {
                copied = Some(value.to_owned());
            }
        });
    });
    copied
}

struct Report {
    key: MediaKey,
    flow: u64,
    waiting: bool,
    step: Option<actions::ReportStep>,
    choice: Option<usize>,
    comment: String,
    error: Option<String>,
}

#[derive(Default)]
struct Pinned {
    /// Pinned rows in the shared-media API's newest-first order.
    rows: Vec<(i32, String)>,
    index: usize,
}

/// The channel post a chat opened as a discussion belongs to: the header
/// pinned at the top of its history, with the fetched post for the card.
#[derive(Clone)]
struct DiscussionHeader {
    /// The channel the post lives in.
    peer: i64,
    /// The post's id in that channel.
    id: i32,
    /// The discussion chat the header pins over, once resolved (`None`
    /// while the replies-chip flow is still waiting for the answer).
    chat: Option<i64>,
    /// The post itself, when `messages_by_id` has answered.
    post: Option<MessageRow>,
}

/// The messages awaiting the delete confirmation, and whether they are
/// deleted for everyone or only for this account.
#[derive(Clone)]
struct ConfirmDelete {
    peer: i64,
    ids: Vec<i32>,
    revoke: bool,
}

struct DialogTyping {
    user_id: i64,
    action: &'static str,
    last_id: i32,
    updated_at: Instant,
}

impl Pinned {
    fn from_rows(rows: Vec<MessageRow>) -> Self {
        Self {
            rows: rows
                .into_iter()
                .map(|row| (row.id, pinned_preview(&row)))
                .collect(),
            index: 0,
        }
    }
}

fn pinned_preview(row: &MessageRow) -> String {
    let preview = if row.text.trim().is_empty() {
        crate::bubble::attachment_label(row).unwrap_or_else(|| "Mensagem".to_owned())
    } else {
        chats::mask_spoilers(&row.text, &row.entities).into_owned()
    };
    preview.lines().next().unwrap_or_default().to_owned()
}

fn compact_preview(value: &str, limit: usize) -> String {
    let value = value
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = value.chars();
    let excerpt = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{excerpt}…")
    } else {
        excerpt
    }
}

fn message_excerpt(row: &MessageRow, limit: usize) -> Option<String> {
    let text = chats::mask_spoilers(&row.text, &row.entities);
    let excerpt = compact_preview(&text, limit);
    (!excerpt.is_empty()).then_some(excerpt)
}

fn composer_preview_text(row: &MessageRow) -> String {
    let excerpt = message_excerpt(row, 56);
    if row.kind == "text" || row.kind.is_empty() {
        return excerpt.unwrap_or_else(|| "Mensagem sem texto".into());
    }

    let media = match row.kind.as_str() {
        "photo" => "Foto".to_owned(),
        "video" => "Vídeo".to_owned(),
        "gif" => "GIF".to_owned(),
        "voice" => "Mensagem de voz".to_owned(),
        "audio" => "Áudio".to_owned(),
        "sticker" => "Figurinha".to_owned(),
        "document" => {
            let name = Path::new(&row.file_name)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            name.filter(|name| !name.is_empty())
                .map(|name| format!("Arquivo · {}", compact_preview(&name, 32)))
                .unwrap_or_else(|| "Arquivo".into())
        }
        "poll" => "Enquete".to_owned(),
        "location" => "Localização".to_owned(),
        "contact" => "Contato".to_owned(),
        "dice" => "Dado".to_owned(),
        _ => "Mídia".to_owned(),
    };
    excerpt.map_or(media.clone(), |caption| format!("{media} · {caption}"))
}

fn composer_preview(
    ui: &mut Ui,
    id: i32,
    editing: bool,
    row: Option<&MessageRow>,
    thumbnail: Option<&TextureHandle>,
) -> bool {
    let theme = crate::theme::current(ui.ctx());
    let missing = "Mensagem indisponível no histórico carregado.";
    let mut close = false;
    egui::Frame::new()
        .fill(theme.colors.filter_input_inactive_bg)
        .stroke(egui::Stroke::new(1.0, theme.colors.border))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            let width = ui.available_width();
            let (rect, _) =
                ui.allocate_exact_size(vec2(width, 48.0), egui::Sense::hover());
            let text_x = if let Some(texture) = thumbnail {
                let thumb = Rect::from_min_size(rect.left_top(), vec2(48.0, 48.0));
                ui.painter().image(
                    texture.id(),
                    thumb,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                rect.left() + 56.0
            } else {
                rect.left() + 4.0
            };
            let title = if editing {
                "Editando mensagem".to_owned()
            } else if let Some(row) = row {
                if row.sender_name.trim().is_empty() {
                    "Remetente indisponível".to_owned()
                } else {
                    compact_preview(&row.sender_name, 48)
                }
            } else {
                "Respondendo".to_owned()
            };
            let summary = row.map(composer_preview_text).unwrap_or_else(|| missing.into());
            let close_rect = Rect::from_min_size(
                pos2(rect.right() - 28.0, rect.top() + 9.0),
                vec2(24.0, 30.0),
            );
            let close_response = ui.interact(
                close_rect,
                ui.make_persistent_id(("composer-preview-close", id, editing)),
                egui::Sense::click(),
            );
            if close_response.hovered() {
                ui.painter()
                    .rect_filled(close_rect, 5.0, theme.colors.dialogs_bg_over);
            }
            ui.painter().text(
                close_rect.center(),
                Align2::CENTER_CENTER,
                "×",
                FontId::proportional(18.0),
                theme.colors.dialogs_text_fg,
            );
            let text_width = (close_rect.left() - text_x - 8.0).max(0.0);
            list_line(
                ui,
                pos2(text_x, rect.top() + 7.0),
                text_width,
                &title,
                FontId::proportional(theme.typography.body),
                theme.colors.window_active_text_fg,
            );
            list_line(
                ui,
                pos2(text_x, rect.top() + 26.0),
                text_width,
                &summary,
                FontId::proportional(theme.typography.small),
                theme.colors.window_fg,
            );
            close = close_response
                .on_hover_text("Fechar e manter o rascunho")
                .clicked();
        });
    close
}

fn pinned_fixture_data() -> (DialogRow, Vec<MessageRow>, Pinned) {
    let peer = -71;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let messages = [
        (1, "Bom dia! Reuni as referências para a tela."),
        (2, "Vou revisar a navegação depois do almoço."),
        (3, "A janela ficou mais simples de usar."),
        (4, "Também atualizei os ícones do histórico."),
        (5, "Vamos manter a tela principal compacta."),
        (6, "Esse fluxo está bom no notebook."),
        (7, "Enviei as capturas para a equipe."),
        (8, "O alinhamento do cabeçalho já está certo."),
        (9, "Pode deixar as mensagens de exemplo."),
        (10, "Vou conferir o contraste do tema."),
        (11, "Incluí as referências da paleta noturna."),
        (12, "O histórico está mostrando as mensagens novas."),
        (13, "A barra de composição está pronta."),
        (14, "A resposta deve abrir a mensagem original."),
        (15, "A navegação pelo chat ficou natural."),
        (16, "Só falta conferir a barra de fixadas."),
        (17, "A equipe pode revisar esta versão."),
        (18, "A revisão final está pronta para vocês."),
    ]
    .into_iter()
    .map(|(id, text)| fixture_message(peer, id, text, now - i64::from(18 - id) * 300))
    .collect::<Vec<_>>();
    let pinned = Pinned {
        rows: vec![
            (18, "A revisão final está pronta para vocês.".into()),
            (11, "Incluí as referências da paleta noturna.".into()),
            (5, "Vamos manter a tela principal compacta.".into()),
        ],
        index: 0,
    };
    let dialog = DialogRow {
        id: peer,
        kind: "group".into(),
        title: "Projeto Aurora".into(),
        last_text: "A revisão final está pronta para vocês.".into(),
        last_date: now,
        last_outgoing: false,
        last_id: 18,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 18,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, messages, pinned)
}

fn default_send_as_id(identities: &[online::SendAsIdentity], peer: i64) -> Option<i64> {
    identities
        .iter()
        .find(|identity| identity.is_self)
        .or_else(|| identities.iter().find(|identity| identity.id == peer))
        .or_else(|| identities.first())
        .map(|identity| identity.id)
}

fn send_as_fixture_data() -> (DialogRow, Vec<MessageRow>, Vec<online::SendAsIdentity>) {
    const PEER: i64 = -87;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    let mut history = vec![
        fixture_message(
            PEER,
            1,
            "Este histórico usa conteúdo sintético para a prévia.",
            FIXTURE_NOW - 600,
        ),
        fixture_message(
            PEER,
            2,
            "A equipe revisa o novo calendário amanhã.",
            FIXTURE_NOW - 300,
        ),
        fixture_message(
            PEER,
            3,
            "As opções de remetente vêm da lista permitida da conversa.",
            FIXTURE_NOW,
        ),
    ];
    history[0].sender_name = "Canal Aurora".into();
    history[1].sender_name = "Marina Costa".into();
    history[2].sender_name = "Marina Costa".into();
    let last = history.last().expect("send-as fixture has a message");
    let dialog = DialogRow {
        id: PEER,
        kind: "channel".into(),
        title: "Canal Aurora".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: true,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: last.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    let identities = vec![
        online::SendAsIdentity {
            id: 914,
            title: "Marina Costa".into(),
            is_self: true,
        },
        online::SendAsIdentity {
            id: -1_000_000_000_916,
            title: "Oxigram Comunidade".into(),
            is_self: false,
        },
        online::SendAsIdentity {
            id: -1_000_000_000_917,
            title: "Clube de leitura".into(),
            is_self: false,
        },
    ];
    (dialog, history, identities)
}

fn history_scrollbar_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const MESSAGE_COUNT: i32 = 60;
    const EXAMPLES: [&str; 5] = [
        "Esta mensagem sintética ajuda a conferir a rolagem do histórico.",
        "A barra aparece sobre as mensagens e acompanha o tema selecionado.",
        "O conteúdo de demonstração não usa dados de uma conta.",
        "Passe o cursor sobre a barra para ver a largura completa de 10 pt.",
        "Ao sair da área do histórico, a barra se oculta quando o egui permite.",
    ];
    let (mut dialog, mut history, _) = pinned_fixture_data();
    let peer = dialog.id;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    for row in &mut history {
        row.date = now - i64::from(MESSAGE_COUNT - row.id) * 300;
    }
    for id in (history.len() as i32 + 1)..=MESSAGE_COUNT {
        let text = EXAMPLES[id as usize % EXAMPLES.len()];
        let date = now - i64::from(MESSAGE_COUNT - id) * 300;
        history.push(fixture_message(peer, id, text, date));
    }

    dialog.last_id = MESSAGE_COUNT;
    dialog.last_text = history.last().map_or_else(String::new, |row| row.text.clone());
    dialog.last_date = now;
    (dialog, history)
}

fn italic_entities_fixture_data() -> (DialogRow, Vec<MessageRow>, Pinned) {
    let (mut dialog, mut history, pinned) = pinned_fixture_data();
    history.retain(|row| row.id >= 16);
    let text = "🚀 Normal text, italic text, and bold italic text.";
    let mut message = fixture_message(
        dialog.id,
        19,
        text,
        history.last().map_or(dialog.last_date, |row| row.date + 60),
    );
    message.sender_name = "Marina".into();
    let italic_start = text
        .find("italic text")
        .expect("fixture italic text");
    let bold_start = text
        .find("bold italic text")
        .expect("fixture bold italic text");
    let nested_italic_start = text[bold_start..]
        .find("italic text")
        .map(|offset| bold_start + offset)
        .expect("fixture nested italic text");
    message.entities = vec![
        fixture_entity(
            text,
            "italic",
            italic_start,
            italic_start + "italic text".len(),
        ),
        fixture_entity(
            text,
            "bold",
            bold_start,
            bold_start + "bold italic text".len(),
        ),
        fixture_entity(
            text,
            "italic",
            nested_italic_start,
            nested_italic_start + "italic text".len(),
        ),
    ];
    message.reply_to_id = None;
    dialog.last_text = message.text.clone();
    dialog.last_date = message.date;
    dialog.last_id = message.id;
    history.push(message);
    (dialog, history, pinned)
}

fn fixture_entity(
    text: &str,
    kind: &str,
    start: usize,
    end: usize,
) -> oxigram_core::store::chats::Entity {
    oxigram_core::store::chats::Entity {
        kind: kind.into(),
        offset: text[..start].encode_utf16().count() as i32,
        length: text[start..end].encode_utf16().count() as i32,
        target: None,
    }
}

fn reply_preview_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -86;
    const FIXTURE_NOW: i64 = 1_796_400_000;

    let mut reply_target = fixture_message(
        PEER,
        11,
        "Capa do convite para a reunião de quinta-feira.",
        FIXTURE_NOW - 120,
    );
    reply_target.sender_id = Some(-8_601);
    reply_target.sender_name = "Lia Monteiro".into();
    reply_target.kind = "photo".into();
    reply_target.image_w = 1280;
    reply_target.image_h = 720;

    let mut edit_target = fixture_message(
        PEER,
        12,
        "A apresentação começa às 15h.",
        FIXTURE_NOW - 60,
    );
    edit_target.sender_id = Some(8_602);
    edit_target.sender_name = "Você".into();
    edit_target.outgoing = true;

    let mut last = fixture_message(
        PEER,
        13,
        "Vou enviar a versão final ainda hoje.",
        FIXTURE_NOW,
    );
    last.sender_id = Some(-8_601);
    last.sender_name = "Lia Monteiro".into();

    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Projeto Aurora · demonstração".into(),
        last_text: last.text.clone(),
        last_date: FIXTURE_NOW,
        last_outgoing: false,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 12,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![reply_target, edit_target, last])
}

/// One conversation showing every send state: an acknowledged but unread
/// send (single tick), a read one (double tick), a message still waiting
/// for the server (clock) and one the session refused (failed "!").
fn send_states_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -87;
    const FIXTURE_NOW: i64 = 1_796_400_000;

    let mut incoming = fixture_message(
        PEER,
        11,
        "Conseguiu reservar a sala para a demo?",
        FIXTURE_NOW - 90,
    );
    incoming.sender_id = Some(-87);
    incoming.sender_name = "Rafael Nunes".into();

    // Acknowledged but not read yet: single tick.
    let mut sent = fixture_message(
        PEER,
        12,
        "Reservei! A sala B fica livre às 15h.",
        FIXTURE_NOW - 60,
    );
    sent.sender_id = Some(8_701);
    sent.sender_name = "Você".into();
    sent.outgoing = true;

    // Read by the other side: double tick.
    let mut read = fixture_message(
        PEER,
        13,
        "Perfeito. Levo os protótipos impressos.",
        FIXTURE_NOW - 30,
    );
    read.sender_id = Some(8_701);
    read.sender_name = "Você".into();
    read.outgoing = true;

    // In flight: clock instead of ticks.
    let mut pending = fixture_message(
        PEER,
        14,
        "Ótimo, já adianto a pauta então.",
        FIXTURE_NOW - 10,
    );
    pending.sender_id = Some(8_701);
    pending.sender_name = "Você".into();
    pending.outgoing = true;
    pending.send_state = chats::SendState::Pending;

    // Refused by the session: red "!" with the retry click.
    let mut failed = fixture_message(
        PEER,
        15,
        "Enviando também o link da chamada: https://oxigram.app/demo",
        FIXTURE_NOW,
    );
    failed.sender_id = Some(8_701);
    failed.sender_name = "Você".into();
    failed.outgoing = true;
    failed.send_state = chats::SendState::Failed;

    let dialog = DialogRow {
        id: PEER,
        kind: "user".into(),
        title: "Rafael Nunes · demonstração".into(),
        last_text: failed.text.clone(),
        last_date: FIXTURE_NOW,
        last_outgoing: true,
        last_id: failed.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 13,
        unread_reactions: 0,
        muted: false,
        contact: true,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![incoming, sent, read, pending, failed])
}

fn poll_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -75;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    let mut context = fixture_message(
        PEER,
        1,
        "Vamos escolher uma atividade para a próxima pausa.",
        FIXTURE_NOW - 180,
    );
    context.sender_id = Some(-76);
    context.sender_name = "Marina".into();

    let mut poll = fixture_message(PEER, 2, "", FIXTURE_NOW);
    poll.sender_id = Some(-76);
    poll.sender_name = "Marina".into();
    poll.kind = "poll".into();
    poll.poll = Some(oxigram_core::store::chats::PollData {
        question: "Qual atividade fazemos na próxima pausa?".into(),
        options: vec![
            oxigram_core::store::chats::PollOption {
                text: "Uma caminhada curta".into(),
                result: Some(oxigram_core::store::chats::PollOptionResult {
                    voters: Some(8),
                    chosen: false,
                    correct: false,
                }),
            },
            oxigram_core::store::chats::PollOption {
                text: "Jogo de perguntas".into(),
                result: Some(oxigram_core::store::chats::PollOptionResult {
                    voters: Some(5),
                    chosen: true,
                    correct: false,
                }),
            },
            oxigram_core::store::chats::PollOption {
                text: "Pausa para desenho".into(),
                result: Some(oxigram_core::store::chats::PollOptionResult {
                    voters: Some(3),
                    chosen: false,
                    correct: false,
                }),
            },
        ],
        total_voters: Some(16),
        closed: false,
        multiple_choice: false,
        quiz: false,
        revoting_disabled: false,
    });

    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Grupo de demonstração".into(),
        last_text: "Qual atividade fazemos na próxima pausa?".into(),
        last_date: FIXTURE_NOW,
        last_outgoing: false,
        last_id: 2,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![context, poll])
}

fn folder_unread_fixture_data() -> (Vec<DialogRow>, Vec<Folder>) {
    let dialogs = vec![
        folder_fixture_dialog(-901, "group", "Grupo Aurora", 7, false, false, false, 1),
        folder_fixture_dialog(-902, "group", "Projeto Boreal", 18, false, false, false, 2),
        folder_fixture_dialog(-903, "group", "Equipe Laranja", 3, false, true, false, 3),
        folder_fixture_dialog(901, "user", "Contato sintético", 4, false, false, true, 4),
        folder_fixture_dialog(-904, "channel", "Canal de avisos", 75, false, false, false, 5),
        folder_fixture_dialog(-905, "group", "Grupo arquivado", 41, true, false, false, 6),
    ];
    let folders = vec![
        Folder {
            id: 1,
            title: "Equipe".into(),
            editable: true,
            emoticon: None,
            contacts: false,
            non_contacts: false,
            groups: true,
            channels: false,
            bots: false,
            exclude_muted: true,
            exclude_read: false,
            exclude_archived: true,
            include: Vec::new(),
            exclude: Vec::new(),
        },
        Folder {
            id: 2,
            title: "Projetos".into(),
            editable: true,
            emoticon: None,
            contacts: true,
            non_contacts: false,
            groups: false,
            channels: true,
            bots: false,
            exclude_muted: false,
            exclude_read: false,
            exclude_archived: true,
            include: vec![-902],
            exclude: Vec::new(),
        },
        Folder {
            id: 3,
            title: "Não lidas".into(),
            editable: true,
            emoticon: None,
            contacts: true,
            non_contacts: true,
            groups: true,
            channels: true,
            bots: true,
            exclude_muted: false,
            exclude_read: true,
            exclude_archived: false,
            include: Vec::new(),
            exclude: Vec::new(),
        },
    ];
    (dialogs, folders)
}

fn folder_fixture_dialog(
    id: i64,
    kind: &str,
    title: &str,
    unread: i32,
    archived: bool,
    muted: bool,
    contact: bool,
    order: i64,
) -> DialogRow {
    DialogRow {
        id,
        kind: kind.into(),
        title: title.into(),
        last_text: "Mensagem fictícia para a prévia da conversa.".into(),
        last_date: 1_796_400_000 + order,
        last_outgoing: false,
        last_id: 1,
        unread,
        read_inbox: None,
        details: Default::default(),
        pinned: false,
        archived,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted,
        contact,
        bot: false,
        presence: None,
        can_post: true,
    }
}

fn folder_unread_count(dialogs: &[DialogRow], folder: &Folder) -> i32 {
    dialogs
        .iter()
        .filter(|dialog| {
            !dialog.archived && crate::rich_text::folder_matches(dialog, folder)
        })
        .fold(0_i32, |count, dialog| {
            count.saturating_add(dialog.unread.max(0)).min(100)
        })
}

fn typing_preview_fixture_data() -> Vec<DialogRow> {
    let mut direct = folder_fixture_dialog(910, "user", "Marina Costa", 0, false, false, true, 4);
    direct.last_text = "Já revisei a proposta da tela.".into();
    direct.last_id = 14;

    let mut group = folder_fixture_dialog(
        -911,
        "group",
        "Equipe de produto",
        2,
        false,
        false,
        false,
        3,
    );
    group.last_text = "A próxima versão está pronta para revisão.".into();
    group.last_id = 27;
    group.details.last_sender = "Rafael Lima".into();

    let mut archived =
        folder_fixture_dialog(-912, "group", "Grupo arquivado", 0, true, false, false, 2);
    archived.last_text = "A ata da reunião ficou salva aqui.".into();
    archived.last_id = 31;

    let mut saved =
        folder_fixture_dialog(913, "saved", "Mensagens salvas", 0, false, false, false, 1);
    saved.last_text = "Link guardado para consultar depois.".into();
    saved.last_id = 8;

    vec![direct, group, archived, saved]
}

fn document_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    let peer = -73;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut message = fixture_message(
        peer,
        1,
        "Segue o guia sintético para a próxima revisão.",
        now,
    );
    message.sender_id = Some(-74);
    message.sender_name = "Equipe".into();
    message.kind = "document".into();
    message.file_name = "guia-de-interface.txt".into();
    message.file_size = DOCUMENT_FIXTURE.len() as i64;

    let dialog = DialogRow {
        id: peer,
        kind: "group".into(),
        title: "Projeto Aurora".into(),
        last_text: message.text.clone(),
        last_date: now,
        last_outgoing: false,
        last_id: message.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![message])
}

fn new_messages_fixture_data() -> (DialogRow, Vec<MessageRow>, VecDeque<(Duration, MessageRow)>) {
    const PEER: i64 = -73;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    const HISTORY_LINES: &[&str] = &[
        "A pauta da revisão está na pasta compartilhada.",
        "Separei as referências por tema para facilitar a leitura.",
        "A versão compacta já está pronta para conferência.",
        "Também deixei uma captura sintética para a equipe.",
        "O histórico mantém a posição enquanto carrega mensagens antigas.",
        "A navegação ficou mais clara nesta janela.",
        "Os espaçamentos combinam com o restante da interface.",
        "Vou atualizar a lista depois da próxima revisão.",
        "A tela está usando dados fictícios para esta demonstração.",
        "O botão de composição continua no rodapé da conversa.",
    ];
    const ARRIVALS: &[&str] = &[
        "Encontrei mais uma referência para a revisão.",
        "Enviei a captura sintética para esta conversa.",
        "As dimensões já estão anotadas no documento de exemplo.",
    ];

    let history = (1..=60)
        .map(|id| {
            let mut message = fixture_message(
                PEER,
                id,
                HISTORY_LINES[(id as usize - 1) % HISTORY_LINES.len()],
                FIXTURE_NOW - i64::from(60 - id) * 180,
            );
            if !message.outgoing {
                message.sender_id = Some(-74);
                message.sender_name = "Participante".into();
            }
            message
        })
        .collect::<Vec<_>>();
    let arrivals = ARRIVALS
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let id = 61 + index as i32;
            let mut message = fixture_message(PEER, id, text, FIXTURE_NOW + index as i64 * 30);
            message.outgoing = false;
            message.sender_id = Some(-74);
            message.sender_name = "Participante".into();
            (Duration::from_secs(index as u64 + 1), message)
        })
        .collect();
    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Projeto Aurora · demonstração".into(),
        last_text: history.last().map_or_else(String::new, |row| row.text.clone()),
        last_date: FIXTURE_NOW,
        last_outgoing: history.last().is_some_and(|row| row.outgoing),
        last_id: 60,
        unread: 8,
        read_inbox: Some(52),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 60,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, history, arrivals)
}

fn history_date_pill_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -75;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    const HISTORY_LINES: &[&str] = &[
        "A pauta da equipe está organizada por etapas.",
        "Separei os exemplos para revisar cada parte.",
        "As anotações usam somente dados de demonstração.",
        "A próxima versão já está pronta para conferência.",
        "O resumo ficou no histórico da conversa fictícia.",
        "A interface mantém a posição ao carregar mensagens.",
    ];

    let history = (1..=30)
        .map(|id| {
            let zero_based = i64::from(id - 1);
            let day = zero_based / 10;
            let within_day = zero_based % 10;
            let date = FIXTURE_NOW - 2 * 86_400 + day * 86_400 + within_day * 360;
            let mut message = fixture_message(
                PEER,
                id,
                HISTORY_LINES[(id as usize - 1) % HISTORY_LINES.len()],
                date,
            );
            if !message.outgoing {
                message.sender_id = Some(-76);
                message.sender_name = "Integrante".into();
            }
            message
        })
        .collect::<Vec<_>>();
    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Histórico · demonstração".into(),
        last_text: history.last().map_or_else(String::new, |row| row.text.clone()),
        last_date: history.last().map_or(FIXTURE_NOW, |row| row.date),
        last_outgoing: history.last().is_some_and(|row| row.outgoing),
        last_id: 30,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 30,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, history)
}

fn locale_formatting_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -96;
    let today = chrono::Local::now().date_naive();
    let timestamp = |date: chrono::NaiveDate, hour, minute| {
        date.and_hms_opt(hour, minute, 0)
            .and_then(|date| date.and_local_timezone(chrono::Local).earliest())
            .map(|date| date.timestamp())
            .unwrap_or_else(|| chrono::Local::now().timestamp())
    };
    let yesterday = today.pred_opt().unwrap_or(today);
    let two_days_ago = yesterday.pred_opt().unwrap_or(yesterday);
    let mut history = vec![
        fixture_message(
            PEER,
            1,
            "As datas acompanham o locale configurado.",
            timestamp(two_days_ago, 11, 20),
        ),
        fixture_message(
            PEER,
            2,
            "Este exemplo mostra ontem com um horário local.",
            timestamp(yesterday, 16, 42),
        ),
        fixture_message(
            PEER,
            3,
            "Hoje, a formatação compacta usa 1,5K reações.",
            timestamp(today, 9, 5),
        ),
        fixture_message(
            PEER,
            4,
            "Os horários e contagens vêm de dados sintéticos.",
            timestamp(today, 9, 18),
        ),
    ];
    history[2].reactions.push(chats::Reaction {
        emoji: "👍".into(),
        count: 1_500,
        mine: true,
    });
    history[3].comments = 23_400;
    let last = history.last().expect("locale fixture has messages");
    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Projeto Aurora · locale".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: last.outgoing,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: last.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, history)
}

/// Synthetic group history for `--fixture-sender-avatars`. Senders alternate in
/// chains, so only each chain's tail draws the avatar, like tdesktop's group
/// grouping; one sender carries no photo to show the initials fallback.
fn sender_avatars_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -97;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    // (sender name, sender id, photo id, outgoing, text)
    let script: [(&str, i64, Option<i64>, bool, &str); 8] = [
        (
            "Marina Costa",
            -841,
            Some(7),
            false,
            "Pessoal, o protótipo da lista já está no ramo.",
        ),
        (
            "Marina Costa",
            -841,
            Some(7),
            false,
            "Falta só o histórico dos grupos.",
        ),
        (
            "Bruno Rocha",
            -842,
            Some(8),
            false,
            "Achei! O avatar aparece na última mensagem do bloco.",
        ),
        (
            "Bruno Rocha",
            -842,
            Some(8),
            false,
            "Igual ao agrupamento do tdesktop.",
        ),
        (
            "Ana Prado",
            -843,
            None,
            false,
            "E quem não tem foto ganha as iniciais coloridas.",
        ),
        (
            "Você",
            -71,
            None,
            true,
            "Isso, nas conversas individuais não há avatar.",
        ),
        ("Você", -71, None, true, "Vou capturar as telas para o PR."),
        (
            "Marina Costa",
            -841,
            Some(7),
            false,
            "Perfeito, reviso o conjunto depois.",
        ),
    ];
    let history = script
        .into_iter()
        .enumerate()
        .map(|(index, (name, sender, photo, outgoing, text))| {
            let mut row = fixture_message(
                PEER,
                (index + 1) as i32,
                text,
                FIXTURE_NOW - (script.len() - index - 1) as i64 * 300,
            );
            row.outgoing = outgoing;
            row.sender_id = Some(sender);
            row.sender_name = name.into();
            row.sender_photo = photo.map(|photo| photo.to_string());
            row
        })
        .collect::<Vec<_>>();
    let last = history.last().expect("avatar fixture has messages");
    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Equipe Aurora · avatares".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: last.outgoing,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(last.id),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: last.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, history)
}

/// Background chat-list rows for `--fixture-sender-avatars`: an unread chat
/// with presence, a muted group and a chat that holds a draft, so the list
/// screenshot shows the shipped row polish (badges, ticks, "Rascunho:").
fn sender_avatars_list_fixture_data(now: i64) -> Vec<DialogRow> {
    use oxigram_core::store::chats::Presence;

    vec![
        DialogRow {
            id: -95,
            kind: "user".into(),
            title: "Marina Costa · demonstração".into(),
            last_text: "A captura está pronta para conferência.".into(),
            last_date: now - 1_200,
            last_outgoing: false,
            last_id: 9,
            unread: 3,
            read_inbox: Some(6),
            details: Default::default(),
            pinned: false,
            archived: false,
            photo_id: None,
            read_outbox: 6,
            unread_reactions: 0,
            muted: false,
            contact: true,
            bot: false,
            presence: Some(Presence {
                kind: "online",
                at: now + 60,
            }),
            can_post: true,
        },
        DialogRow {
            id: -93,
            kind: "group".into(),
            title: "Planejamento · demonstração".into(),
            last_text: "Bianca: a pauta da semana está anotada.".into(),
            last_date: now - 1_800,
            last_outgoing: false,
            last_id: 4,
            unread: 12,
            read_inbox: Some(2),
            details: Default::default(),
            pinned: false,
            archived: false,
            photo_id: None,
            read_outbox: 2,
            unread_reactions: 0,
            muted: true,
            contact: false,
            bot: false,
            presence: None,
            can_post: true,
        },
        DialogRow {
            id: -94,
            kind: "user".into(),
            title: "Paulo Freire · demonstração".into(),
            last_text: "O relatório final foi enviado ontem.".into(),
            last_date: now - 600,
            last_outgoing: false,
            last_id: 2,
            unread: 0,
            read_inbox: Some(2),
            details: Default::default(),
            pinned: false,
            archived: false,
            photo_id: None,
            read_outbox: 2,
            unread_reactions: 0,
            muted: false,
            contact: true,
            bot: false,
            presence: None,
            can_post: true,
        },
    ]
}

fn unread_divider_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -84;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    let messages = [
        (1, false, "Bom dia! A tela nova está pronta."),
        (2, true, "Legal. Como ficou a revisão?"),
        (3, false, "A composição ficou mais simples."),
        (4, true, "Ótimo, vou conferir."),
        (5, false, "Também ajustei o contraste."),
        (6, true, "Esse espaçamento ficou bom."),
        (7, false, "A navegação já está revisada."),
        (8, true, "Perfeito, obrigado."),
        (9, false, "Separei os últimos detalhes."),
        (10, false, "A próxima mensagem inicia as não lidas."),
        (11, true, "Vou revisar esse trecho também."),
        (12, false, "A captura está pronta para conferência."),
        (13, false, "Os dados desta conversa são fictícios."),
    ]
    .into_iter()
    .map(|(id, outgoing, text)| {
        let mut message = fixture_message(
            PEER,
            id,
            text,
            FIXTURE_NOW - i64::from(13 - id) * 300,
        );
        message.outgoing = outgoing;
        message.sender_id = Some(if outgoing { -840 } else { -841 });
        message.sender_name = if outgoing { "Você" } else { "Marina" }.into();
        message
    })
    .collect::<Vec<_>>();
    let last = messages.last().expect("fixture includes conversation messages");
    let dialog = DialogRow {
        id: PEER,
        kind: "user".into(),
        title: "Marina Costa · demonstração".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: last.outgoing,
        last_id: last.id,
        unread: 3,
        read_inbox: Some(9),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 11,
        unread_reactions: 0,
        muted: false,
        contact: true,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, messages)
}

fn contacts_fixture_data() -> Vec<actions::Contact> {
    use oxigram_core::store::chats::Presence;

    let mut contacts = vec![
        (9_000_000_001, "Aurora Vale", "aurora.vale.demo", Some(("online", 4_102_444_800))),
        (9_000_000_002, "Bento Sol", "bento.sol.demo", Some(("offline", 4_102_440_000))),
        (9_000_000_003, "Celeste Mar", "celeste.mar.demo", Some(("online", 4_102_444_800))),
        (9_000_000_004, "Davi Nuvem", "davi.nuvem.demo", Some(("recently", 4_102_440_000))),
        (9_000_000_005, "Eva Lume", "eva.lume.demo", None),
        (9_000_000_006, "Flora Azul", "flora.azul.demo", Some(("week", 4_102_440_000))),
        (9_000_000_007, "Gael Rio", "gael.rio.demo", Some(("online", 4_102_444_800))),
        (9_000_000_008, "Iris Prado", "iris.prado.demo", Some(("offline", 4_102_440_000))),
        (9_000_000_009, "Jade Serra", "jade.serra.demo", None),
        (9_000_000_010, "Kai Vento", "kai.vento.demo", Some(("month", 4_102_440_000))),
    ]
    .into_iter()
    .map(|(id, title, username, presence)| actions::Contact {
        id,
        title: title.into(),
        username: Some(username.into()),
        phone: None,
        photo_id: None,
        presence: presence.map(|(kind, at)| Presence { kind, at }),
    })
    .collect::<Vec<_>>();
    sort_contacts(&mut contacts);
    contacts
}

fn presence_is_online(presence: Option<&chats::Presence>, now: i64) -> bool {
    presence.is_some_and(|presence| presence.kind == "online" && presence.at > now)
}

fn sort_contacts(contacts: &mut [actions::Contact]) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default();
    contacts.sort_by(|left, right| {
        presence_is_online(right.presence.as_ref(), now)
            .cmp(&presence_is_online(left.presence.as_ref(), now))
            .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
    });
}

fn contact_dialog(contact: &actions::Contact) -> DialogRow {
    DialogRow {
        id: contact.id,
        kind: "user".into(),
        title: contact.title.clone(),
        last_text: String::new(),
        last_date: 0,
        last_outgoing: false,
        last_id: 0,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: contact.photo_id.clone(),
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: true,
        bot: false,
        presence: contact.presence.clone(),
        can_post: false,
    }
}

fn media_fixture_data() -> (DialogRow, Vec<MessageRow>, Pinned) {
    let (mut dialog, mut history, pinned) = pinned_fixture_data();
    let peer = dialog.id;
    let first_date = history.last().map_or(dialog.last_date, |row| row.date) + 300;
    for (id, text, kind, width, height) in [
        (19, "Prévia sintética do histórico", "photo", 384, 216),
        (20, "Animação local para conferir a navegação", "gif", 192, 108),
        (21, "Padrão local incluído no aplicativo", "photo", 360, 360),
    ] {
        let mut row = fixture_message(peer, id, text, first_date + i64::from(id - 19) * 300);
        row.kind = kind.into();
        row.image_w = width;
        row.image_h = height;
        row.playable = true;
        history.push(row);
    }
    dialog.last_id = 21;
    dialog.last_text = "Padrão local incluído no aplicativo".into();
    dialog.last_date = first_date + 600;
    (dialog, history, pinned)
}

fn viewer_filmstrip_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    let peer = -83;
    let date = 1_796_400_000;
    let mut intro = fixture_message(
        peer,
        100,
        "Alguns momentos da trilha deste fim de semana.",
        date - 1_500,
    );
    intro.sender_name = "Marina".into();

    let mut history = vec![intro];
    for (id, text, kind, width, height) in [
        (101, "A subida começou com céu limpo.", "photo", 1280, 900),
        (102, "Uma pausa no caminho para o mirante.", "photo", 900, 1200),
        (103, "A bandeira se mexendo com o vento.", "gif", 640, 360),
        (104, "A vista do vale lá de cima.", "photo", 1280, 900),
        (105, "Chegamos bem a tempo do pôr do sol.", "photo", 1200, 800),
    ] {
        let mut row = fixture_message(peer, id, text, date + i64::from(id - 101) * 300);
        row.kind = kind.into();
        row.image_w = width;
        row.image_h = height;
        row.sender_name = "Marina".into();
        history.push(row);
    }

    let last = history.last().expect("filmstrip fixture has media rows");
    let dialog = DialogRow {
        id: peer,
        kind: "user".into(),
        title: "Marina".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: false,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: last.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: false,
    };
    (dialog, history)
}

fn viewer_filmstrip_cache_root() -> PathBuf {
    std::env::var_os("OXIGRAM_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("oxigram-viewer-filmstrip-{}", std::process::id()))
        })
        .join("viewer-filmstrip-fixture")
        .join("media")
}

fn seed_viewer_filmstrip_cache(root: &Path, peer: i64) -> Result<(), String> {
    let messages = root.join("messages");
    let files = root.join("files");
    std::fs::create_dir_all(&messages).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&files).map_err(|error| error.to_string())?;

    for (id, extension, bytes) in [
        (101, "jpg", include_bytes!("../fixtures/preview.jpg").as_slice()),
        (102, "webp", include_bytes!("../fixtures/sticker-peach.png").as_slice()),
        (104, "webp", include_bytes!("../assets/pattern.png").as_slice()),
        (105, "webp", include_bytes!("../fixtures/sticker-sky.png").as_slice()),
    ] {
        std::fs::write(messages.join(format!("{peer}_{id}.{extension}")), bytes)
            .map_err(|error| error.to_string())?;
    }
    std::fs::write(
        files.join(format!("{peer}_103.gif")),
        include_bytes!("../fixtures/motion.gif"),
    )
    .map_err(|error| error.to_string())
}

fn special_media_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    let peer = -73;
    let first_date = 1_765_000_000;
    let mut history = [
        (1, "Contato compartilhado.", "contact"),
        (2, "Ponto de encontro.", "location"),
        (3, "Mais uma rodada.", "dice"),
    ]
    .into_iter()
    .map(|(id, caption, kind)| {
        let mut row = fixture_message(peer, id, caption, first_date + i64::from(id - 1) * 300);
        row.kind = kind.into();
        row.sender_name = "Demonstração".into();
        row.sender_id = Some(-74);
        row.special_media = None;
        row
    })
    .collect::<Vec<_>>();
    for row in &mut history {
        row.outgoing = false;
    }
    let last = history.last().expect("special media fixture has messages");
    let dialog = DialogRow {
        id: peer,
        kind: "group".into(),
        title: "Histórico de demonstração".into(),
        last_text: last.text.clone(),
        last_date: last.date,
        last_outgoing: false,
        last_id: last.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, history)
}

fn download_progress_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -83;
    const NOW: i64 = 1_704_067_200;
    let mut video = fixture_message(
        PEER,
        1,
        "Vídeo sintético para visualizar o andamento do download.",
        NOW,
    );
    video.sender_id = Some(-84);
    video.sender_name = "Equipe de demonstração".into();
    video.kind = "video".into();
    video.file_name = "revisao-sintetica.mp4".into();
    video.file_size = 12 * 1024 * 1024;
    video.image_w = 640;
    video.image_h = 360;
    video.playable = true;
    video.duration = 42;

    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Prévia de progresso · sintética".into(),
        last_text: video.text.clone(),
        last_date: NOW,
        last_outgoing: false,
        last_id: video.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![video])
}

fn fixture_message(peer: i64, id: i32, text: &str, date: i64) -> MessageRow {
    let outgoing = id % 3 == 0;
    MessageRow {
        id,
        peer_id: peer,
        sender_id: Some(if outgoing { -71 } else { -72 }),
        sender_name: if outgoing { "Você" } else { "Marina" }.into(),
        sender_photo: None,
        unread_mention: false,
        sender_rank: String::new(),
        date,
        text: text.into(),
        kind: "text".into(),
        special_media: None,
        outgoing,
        edited: false,
        send_state: chats::SendState::Sent,
        image_w: 0,
        image_h: 0,
        file_name: String::new(),
        file_size: 0,
        playable: false,
        duration: 0,
        waveform: Vec::new(),
        track: String::new(),
        grouped_id: None,
        reactions: Vec::new(),
        reply_to_id: (id == 14).then_some(11),
        comments: 0,
        entities: Vec::new(),
        web: None,
        buttons: Vec::new(),
        poll: None,
    }
}

/// Shift-click range select: extends `selection` with every loaded message
/// between `anchor` and `target`, like tdesktop extending from the last
/// selected message.
fn extend_selection_range(
    selection: &mut BTreeSet<i32>,
    history: &[MessageRow],
    anchor: i32,
    target: i32,
) {
    let (low, high) = (anchor.min(target), anchor.max(target));
    for row in history.iter().filter(|row| row.id >= low && row.id <= high) {
        selection.insert(row.id);
    }
    selection.insert(target);
}

fn service_messages_fixture_data(channel: bool) -> (DialogRow, Vec<MessageRow>) {
    const FIXTURE_NOW: i64 = 1_796_400_000;
    let peer = if channel { -73 } else { -72 };
    let (mut dialog, _, _) = pinned_fixture_data();
    dialog.id = peer;
    dialog.kind = if channel { "channel" } else { "group" }.into();
    dialog.title = if channel {
        "Aurora Updates".into()
    } else {
        "Projeto Aurora".into()
    };
    let events = if channel {
        [
            (1, "Channel «Aurora Updates» created", false),
            (2, "Marina pinned a message", false),
            (3, "You pinned a message", true),
        ]
    } else {
        [
            (1, "Marina joined the group", false),
            (2, "You pinned a message", true),
            (3, "Marina added members", false),
        ]
    };
    let history = events
        .into_iter()
        .map(|(id, text, outgoing)| {
            let mut row =
                fixture_message(peer, id, text, FIXTURE_NOW - i64::from(3 - id) * 300);
            row.kind = "service".into();
            row.outgoing = outgoing;
            row.sender_id = Some(if outgoing { 41 } else { 42 });
            row.sender_name = if outgoing { "You" } else { "Marina" }.into();
            row.reply_to_id = None;
            row
        })
        .collect::<Vec<_>>();
    dialog.last_text = history.last().map_or_else(String::new, |row| row.text.clone());
    dialog.last_date = FIXTURE_NOW;
    dialog.last_outgoing = history.last().is_some_and(|row| row.outgoing);
    dialog.last_id = history.last().map_or(0, |row| row.id);
    (dialog, history)
}

/// A channel post and its discussion group with a few comments, for the
/// original-post header pinned over the discussion history.
fn discussion_header_fixture_data() -> (DialogRow, DialogRow, Vec<MessageRow>, MessageRow) {
    const CHANNEL: i64 = -91;
    const GROUP: i64 = -92;
    const FIXTURE_NOW: i64 = 1_796_400_000;

    let mut post = fixture_message(CHANNEL, 7, "", FIXTURE_NOW - 5_400);
    post.sender_id = Some(CHANNEL);
    post.sender_name = "Canal Aurora".into();
    post.outgoing = false;
    post.reply_to_id = None;
    post.comments = 3;
    post.text =
        "Oxigram 2.4 no ar: visualizador de mídia em tela cheia, seleção de mensagens \
         e o cabeçalho de discussões que você está vendo agora. Atualizem e contem \
         o que acharam!"
            .into();

    let comments = [
        (101, -8_601, "Lia Monteiro", "O visualizador ficou excelente, parabéns!", false),
        (102, 8_602, "Você", "A seleção em bloco com shift é minha favorita.", true),
        (103, -8_603, "Rafa Nunes", "Alguém mais sentiu falta do modo noturno automático?", false),
    ]
    .into_iter()
    .map(|(id, sender, name, text, outgoing)| {
        let mut row = fixture_message(GROUP, id, text, FIXTURE_NOW - 3_600 + i64::from(id) * 60);
        row.sender_id = Some(sender);
        row.sender_name = name.into();
        row.outgoing = outgoing;
        row.reply_to_id = None;
        row
    })
    .collect::<Vec<_>>();

    let channel = DialogRow {
        id: CHANNEL,
        kind: "channel".into(),
        title: "Canal Aurora".into(),
        last_text: post.text.clone(),
        last_date: post.date,
        last_outgoing: false,
        last_id: post.id,
        unread: 0,
        read_inbox: Some(post.id),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: post.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: false,
    };
    let mut discussion = channel.clone();
    discussion.id = GROUP;
    discussion.kind = "supergroup".into();
    discussion.title = "Canal Aurora · comentários".into();
    discussion.last_text = comments.last().map_or_else(String::new, |row| row.text.clone());
    discussion.last_date = FIXTURE_NOW;
    discussion.last_outgoing = comments.last().is_some_and(|row| row.outgoing);
    discussion.last_id = comments.last().map_or(0, |row| row.id);
    discussion.can_post = true;
    (channel, discussion, comments, post)
}

fn sticker_history_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -83;
    const FIXTURE_NOW: i64 = 1_796_400_000;
    let mut sticker = fixture_message(PEER, 1, "Sticker estático de demonstração.", FIXTURE_NOW);
    sticker.kind = "sticker".into();
    sticker.image_w = 128;
    sticker.image_h = 128;
    sticker.sender_name = "Marina".into();
    sticker.sender_id = Some(-84);
    sticker.outgoing = false;

    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Referências · stickers".into(),
        last_text: sticker.text.clone(),
        last_date: FIXTURE_NOW,
        last_outgoing: false,
        last_id: sticker.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, vec![sticker])
}

fn shared_media_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    let peer = -81;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut rows = Vec::new();

    let mut photo = fixture_message(peer, 1, "Paleta inicial", now - 1_800);
    photo.kind = "photo".into();
    photo.image_w = 1280;
    photo.image_h = 900;
    rows.push(photo);

    let mut file = fixture_message(peer, 2, "Guia visual", now - 1_500);
    file.kind = "document".into();
    file.file_name = "guia-visual.pdf".into();
    file.file_size = 248_000;
    rows.push(file);

    let mut link = fixture_message(peer, 3, "https://example.com/referencias", now - 1_200);
    let link_length = link.text.encode_utf16().count() as i32;
    link.entities.push(oxigram_core::store::chats::Entity {
        kind: "url".into(),
        offset: 0,
        length: link_length,
        target: None,
    });
    rows.push(link);

    let mut music = fixture_message(peer, 4, "Trilha de demonstração", now - 900);
    music.kind = "audio".into();
    music.track = "Trilha de demonstração".into();
    music.duration = 96;
    rows.push(music);

    let voice = standard_voice_fixture(peer, 5, now - 600);
    debug_assert!(SharedMediaTab::Voice.includes(&voice));
    rows.push(voice);

    let mut gif = fixture_message(peer, 6, "Animação de exemplo", now - 300);
    gif.kind = "gif".into();
    gif.image_w = 480;
    gif.image_h = 270;
    rows.push(gif);

    let mut recent_photo = fixture_message(peer, 7, "Estudo de composição", now);
    recent_photo.kind = "photo".into();
    recent_photo.image_w = 1280;
    recent_photo.image_h = 900;
    rows.push(recent_photo);

    for (id, text, age) in [
        (8, "Grid da nova tela", 240),
        (9, "Teste de contraste", 120),
        (10, "Ícones revisados", 90),
        (11, "Tipografia final", 30),
    ] {
        let mut photo = fixture_message(peer, id, text, now - age);
        photo.kind = "photo".into();
        photo.image_w = 1280;
        photo.image_h = 900;
        rows.push(photo);
    }

    for row in &mut rows {
        row.sender_name = "Equipe".into();
        row.sender_id = None;
        row.outgoing = false;
    }

    let dialog = DialogRow {
        id: peer,
        kind: "group".into(),
        title: "Estúdio de amostra".into(),
        last_text: "Tipografia final".into(),
        last_date: now,
        last_outgoing: false,
        last_id: 11,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 11,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: true,
    };
    (dialog, rows)
}

/// A regular voice note; round video notes use a distinct message kind.
fn standard_voice_fixture(peer: i64, id: i32, date: i64) -> MessageRow {
    let mut voice = fixture_message(peer, id, "Mensagem de voz", date);
    voice.kind = "voice".into();
    voice.duration = 12;
    voice
}

fn audio_playback_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -82;
    const FIXTURE_NOW: i64 = 1_797_000_000;

    let mut voice = fixture_message(
        PEER,
        1,
        "Mensagem de voz de demonstração",
        FIXTURE_NOW - 120,
    );
    voice.kind = "voice".into();
    voice.file_name = "voice-demo.wav".into();
    voice.file_size = AUDIO_SAMPLE.len() as i64;
    voice.playable = true;
    voice.duration = 4;
    voice.waveform = vec![0x42, 0xA1, 0x5C, 0xE3, 0x39, 0x87, 0xD2, 0x4A, 0xBC, 0x51];

    let mut audio = fixture_message(PEER, 2, "Áudio sintético", FIXTURE_NOW);
    audio.kind = "audio".into();
    audio.file_name = "tone-demo.wav".into();
    audio.track = "Sinal de demonstração".into();
    audio.file_size = AUDIO_SAMPLE.len() as i64;
    audio.playable = true;
    audio.duration = 4;

    let dialog = DialogRow {
        id: PEER,
        kind: "group".into(),
        title: "Estúdio de amostra".into(),
        last_text: audio.text.clone(),
        last_date: FIXTURE_NOW,
        last_outgoing: false,
        last_id: audio.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: audio.id,
        unread_reactions: 0,
        muted: false,
        contact: false,
        bot: false,
        presence: None,
        can_post: false,
    };
    (dialog, vec![voice, audio])
}

/// Album ratio layouts plus the round voice bubble: a 2-, 3- and 4-photo
/// album (the 4-photo one with a video cell), a 5-photo album behind the
/// "+N" overflow tile, and round voices beside an unchanged rectangular
/// audio card.
fn album_voice_fixture_data() -> (DialogRow, Vec<MessageRow>) {
    const PEER: i64 = -84;
    const FIXTURE_NOW: i64 = 1_797_500_000;

    let media = |id: i32,
                     grouped: &str,
                     kind: &str,
                     width: i32,
                     height: i32,
                     date: i64,
                     outgoing: bool| {
        let mut row = fixture_message(PEER, id, "", date);
        row.kind = kind.into();
        row.image_w = width;
        row.image_h = height;
        row.grouped_id = Some(grouped.into());
        row.sender_id = Some(if outgoing { -71 } else { -84 });
        row.sender_name = if outgoing { "Você" } else { "Marina" }.into();
        row.outgoing = outgoing;
        row.reply_to_id = None;
        row
    };

    // Two square-ish photos: equal halves side by side.
    let two_a = media(1, "g1", "photo", 1600, 1200, FIXTURE_NOW - 400, false);
    let two_b = media(2, "g1", "photo", 1080, 1350, FIXTURE_NOW - 400, false);
    // Wide lead photo on top, two photos below (tdesktop groups
    // photo/video only, so the album stays all-photo).
    let three_a = media(3, "g2", "photo", 1920, 1080, FIXTURE_NOW - 300, true);
    let three_b = media(4, "g2", "photo", 800, 1000, FIXTURE_NOW - 300, true);
    let mut three_c = media(5, "g2", "photo", 1200, 1600, FIXTURE_NOW - 300, true);
    three_c.text = "Fotos do evento de ontem 📸".into();
    // Wide lead on top, photo + video + photo below (duration chip on the video).
    let four_a = media(6, "g3", "photo", 1920, 1080, FIXTURE_NOW - 200, false);
    let four_b = media(7, "g3", "photo", 1080, 1080, FIXTURE_NOW - 200, false);
    let mut four_c = media(8, "g3", "video", 1280, 720, FIXTURE_NOW - 200, false);
    four_c.duration = 37;
    let four_d = media(9, "g3", "photo", 1600, 900, FIXTURE_NOW - 200, false);
    // Five photos: four visible cells behind the "+1" overflow tile.
    let five = (10..=14)
        .map(|id| media(id, "g4", "photo", 1000, 1000, FIXTURE_NOW - 100, false))
        .collect::<Vec<_>>();

    let mut voice_in = fixture_message(PEER, 16, "", FIXTURE_NOW - 60);
    voice_in.kind = "voice".into();
    voice_in.file_name = "voice-in.wav".into();
    voice_in.file_size = AUDIO_SAMPLE.len() as i64;
    voice_in.playable = true;
    voice_in.duration = 7;
    voice_in.waveform = vec![0x42, 0xA1, 0x5C, 0xE3, 0x39, 0x87, 0xD2, 0x4A, 0xBC, 0x51];
    voice_in.sender_id = Some(-84);
    voice_in.sender_name = "Marina".into();
    voice_in.outgoing = false;

    let mut voice_out = fixture_message(PEER, 17, "", FIXTURE_NOW - 30);
    voice_out.kind = "voice".into();
    voice_out.file_name = "voice-out.wav".into();
    voice_out.file_size = AUDIO_SAMPLE.len() as i64;
    voice_out.playable = true;
    voice_out.duration = 42;
    voice_out.waveform = vec![0x1F, 0x64, 0x8C, 0x2A, 0xD5, 0x73, 0x90, 0x3B, 0xE1, 0x55];
    voice_out.sender_id = Some(-71);
    voice_out.sender_name = "Você".into();
    voice_out.outgoing = true;

    let mut audio = fixture_message(PEER, 18, "Áudio sintético", FIXTURE_NOW);
    audio.kind = "audio".into();
    audio.file_name = "tone-demo.wav".into();
    audio.track = "Sinal de demonstração".into();
    audio.file_size = AUDIO_SAMPLE.len() as i64;
    audio.playable = true;
    audio.duration = 4;

    let dialog = DialogRow {
        id: PEER,
        kind: "user".into(),
        title: "Marina · mídias de demonstração".into(),
        last_text: audio.text.clone(),
        last_date: FIXTURE_NOW,
        last_outgoing: false,
        last_id: audio.id,
        unread: 0,
        read_inbox: Some(0),
        details: Default::default(),
        pinned: false,
        archived: false,
        photo_id: None,
        read_outbox: 0,
        unread_reactions: 0,
        muted: false,
        contact: true,
        bot: false,
        presence: None,
        can_post: true,
    };
    let mut history = vec![
        two_a, two_b, three_a, three_b, three_c, four_a, four_b, four_c, four_d,
        voice_in, voice_out, audio,
    ];
    history.splice(9..9, five);
    (dialog, history)
}

fn worker(
    ctx: egui::Context,
    live: bool,
    notification_preferences: NotificationPreferences,
) -> (mpsc::Sender<Request>, mpsc::Receiver<Update>) {
    let (requests, incoming) = mpsc::channel();
    let (outgoing, updates) = mpsc::channel();
    std::thread::spawn(move || {
        let profile = Profile::locate();
        if live {
            online_worker(profile, ctx, incoming, outgoing, notification_preferences);
            return;
        }
        let mut connection = None;
        let publish = |update| {
            if outgoing.send(update).is_ok() {
                ctx.request_repaint();
                true
            } else {
                false
            }
        };
        loop {
            let request = incoming.recv_timeout(std::time::Duration::from_millis(500));
            if profile.as_ref().is_ok_and(Profile::protected) {
                publish(Update::Locked);
                return;
            }
            let request = match request {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let update = match request {
                Request::CacheSize | Request::ClearCache => continue,
                Request::MyAccount => continue,
                #[cfg(target_os = "linux")]
                Request::Clip(key) => Update::Clip(
                    key,
                    profile
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(|profile| cached_clip(&profile.media, key)),
                ),
                Request::Avatar { peer, photo } => Update::Avatar(
                    (peer, photo),
                    profile
                        .as_ref()
                        .ok()
                        .and_then(|profile| avatar(&profile.media, peer, photo)),
                ),
                Request::PickAttachment { peer, media_only } => {
                    let title = if media_only {
                        "Selecionar foto ou vídeo"
                    } else {
                        "Selecionar arquivo"
                    };
                    let mut dialog = rfd::FileDialog::new().set_title(title);
                    if media_only {
                        dialog = dialog.add_filter(
                            "Fotos e vídeos",
                            &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                        );
                    }
                    Update::PickedAttachment {
                        peer,
                        paths: dialog.pick_files().unwrap_or_default(),
                    }
                }
                Request::Dialogs => Update::Dialogs(
                    database(&profile, &mut connection)
                        .and_then(|db| chats::load_dialogs(db).map_err(|err| err.to_string())),
                ),
                Request::Page {
                    peer,
                    before,
                    revision,
                } => Update::Page {
                    revision,
                    before,
                    rows: database(&profile, &mut connection).and_then(|db| {
                        chats::load_messages(db, peer, before, PAGE_SIZE)
                            .map_err(|err| err.to_string())
                    }),
                },
                Request::Contacts
                | Request::BlockedUsers
                | Request::UnblockUser(_)
                | Request::PrivacySetting(_)
                | Request::SavePrivacy { .. }
                | Request::Sessions
                | Request::CloudPassword
                | Request::SaveFolder(_)
                | Request::NotificationPreferences(_)
                | Request::ActiveChat(_)
                | Request::RequestCode(_)
                | Request::QrLogin
                | Request::SubmitLoginCode(_)
                | Request::SubmitLoginPassword(_)
                | Request::BackToPhone(_)
                | Request::Send { .. }
                | Request::SendPoll { .. }
                | Request::PrepareVoice { .. }
                | Request::SendVoice { .. }
                | Request::Edit { .. }
                | Request::Read(_)
                | Request::Unread(_)
                | Request::Search { .. }
                | Request::GlobalSearch { .. }
                | Request::Pinned(_)
                | Request::ScheduledMessages(_)
                | Request::DeleteScheduled { .. }
                | Request::SharedMedia { .. }
                | Request::Attach { .. }
                | Request::PickerMedia(_)
                | Request::PickerStickerSets
                | Request::PickerThumbnail(_)
                | Request::SendPickerMedia { .. }
                | Request::Delete { .. }
                | Request::DeleteEveryone { .. }
                | Request::Forward { .. }
                | Request::React { .. }
                | Request::PinMessage { .. }
                | Request::PressButton { .. }
                | Request::PhotoReactions(_)
                | Request::ExportPhoto(..)
                | Request::DownloadDocument(..)
                | Request::MessageLink(_)
                | Request::Report { .. }
                | Request::Archive { .. }
                | Request::PinDialog { .. }
                | Request::ClearHistory(_)
                | Request::DeleteChat(_)
                | Request::Mute { .. }
                | Request::PeerInfo(_)
                | Request::GroupMembers(_)
                | Request::SendAs(_)
                | Request::BotCommands(_)
                | Request::Lock
                | Request::Unlock(_)
                | Request::ManagePasscode(_)
                | Request::SetProxy(_)
                | Request::SignOut
                | Request::Discussion { .. }
                | Request::DiscussionRoot { .. }
                | Request::PollVote { .. } => continue,
                Request::Image { key, original } => Update::Image(
                    key,
                    profile
                        .as_ref()
                        .ok()
                        .and_then(|profile| thumbnail(&profile.media, key, original)),
                ),
            };
            if !publish(update) {
                break;
            }
        }
    });
    (requests, updates)
}

fn viewer_filmstrip_image_worker(
    ctx: egui::Context,
    root: PathBuf,
) -> (mpsc::Sender<Request>, mpsc::Receiver<Update>) {
    let (requests, incoming) = mpsc::channel();
    let (outgoing, updates) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(request) = incoming.recv() {
            let Request::Image { key, original } = request else {
                continue;
            };
            let update = Update::Image(key, thumbnail(&root, key, original));
            if outgoing.send(update).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    (requests, updates)
}

#[derive(Clone)]
struct LiveSink {
    ctx: egui::Context,
    updates: mpsc::Sender<Update>,
}

impl LiveSink {
    fn publish(&self, update: Update) {
        if self.updates.send(update).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

impl EventSink for LiveSink {
    fn send(&self, events: Vec<UiEvent>) -> bool {
        let sent = self.updates.send(Update::Event(events)).is_ok();
        if sent {
            self.ctx.request_repaint();
        }
        sent
    }
}

fn live_error(error: oxigram_core::error::UiError) -> String {
    match error.code.as_str() {
        "ALREADY_RUNNING" => {
            "O outro cliente está usando esta sessão. Feche-o e clique em Conectar.".into()
        }
        "LOCKED" => "Este perfil está protegido. Abra-o no cliente Oxigram.".into(),
        _ => error.message,
    }
}

fn login_error_text(error: oxigram_core::error::UiError) -> String {
    let code = error.code.clone();
    match code.as_str() {
        "PHONE_NUMBER_INVALID" => "Enter a valid phone number.".into(),
        "PHONE_CODE_INVALID" => "That login code is incorrect. Try again.".into(),
        "PHONE_CODE_EXPIRED" => "That login code has expired. Request a new one.".into(),
        "PASSWORD_INVALID" => "That two-step verification password is incorrect.".into(),
        "NETWORK" => "Could not connect to Telegram. Try again.".into(),
        _ => live_error(error),
    }
}

fn publish_login_ready(
    telegram: &Arc<Telegram>,
    runtime: &tokio::runtime::Runtime,
    sink: &LiveSink,
    me: oxigram_core::tg::Me,
) {
    sink.publish(Update::LoginAuthenticated);
    let folders_telegram = Arc::clone(telegram);
    let folders_sink = sink.clone();
    runtime.spawn(async move {
        let folders = online::folders(&folders_telegram, me.id)
            .await
            .map_err(live_error);
        folders_sink.publish(Update::Folders(folders));
    });
}

fn passcode_error(error: &oxigram_core::error::UiError) -> String {
    match error.code.as_str() {
        "PASSCODE_WRONG" => "Código incorreto. Tente novamente.".into(),
        "PASSCODE_WAIT" => format!(
            "Muitas tentativas. Aguarde {} s antes de tentar novamente.",
            error.wait_seconds.unwrap_or(1)
        ),
        "PASSCODE_DAMAGED" => "Os dados criptografados não podem ser lidos.".into(),
        _ => error.message.clone(),
    }
}

fn online_worker(
    profile: Result<Profile, String>,
    ctx: egui::Context,
    requests: mpsc::Receiver<Request>,
    updates: mpsc::Sender<Update>,
    notification_preferences: NotificationPreferences,
) {
    let notification_context = ctx.clone();
    let sink = LiveSink { ctx, updates };
    let profile = match profile {
        Ok(profile) => profile,
        Err(error) => {
            sink.publish(Update::Connected(Err(error)));
            return;
        }
    };
    // Create the core handle before checking the locked state. Its constructor
    // recognizes the existing core vault; the client must not read the DB or
    // maintain its own passcode store.
    let telegram = Arc::new(Telegram::new(
        profile.config.clone(),
        profile.data.clone(),
        profile.media.clone(),
    ));
    crate::notifications::DesktopNotifier::install(
        notification_context,
        &telegram.ui,
        notification_preferences,
    );
    sink.publish(Update::PasscodeAvailable(telegram.passcode_on()));
    if profile.protected() && (!telegram.passcode_on() || !telegram.is_locked()) {
        sink.publish(Update::LockUnavailable(
            "Este perfil está protegido, mas o cofre local não pode ser desbloqueado aqui.".into(),
        ));
        return;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            sink.publish(Update::Connected(Err(error.to_string())));
            return;
        }
    };
    telegram.ui.attach(Box::new(sink.clone()));
    let mut connected = false;
    for request in requests {
        let request = match request {
            Request::NotificationPreferences(preferences) => {
                telegram.ui.set_notification_preferences(preferences);
                continue;
            }
            Request::ActiveChat(peer_id) => {
                telegram.ui.set_active_chat(peer_id);
                continue;
            }
            Request::RequestCode(phone) => {
                match runtime.block_on(telegram.request_code(&phone)) {
                    Ok(UiState::NeedCode { sent }) => sink.publish(Update::CodeSent {
                        phone: sent.phone,
                        via: sent.via,
                        length: sent.length.and_then(|length| usize::try_from(length).ok()),
                    }),
                    Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                    Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                    Ok(_) => sink.publish(Update::LoginError {
                        message: "The phone sign-in step is not available in the current state."
                            .into(),
                        stage: PhoneLoginStage::EnterPhone,
                    }),
                    Err(error) => sink.publish(Update::LoginError {
                        message: login_error_text(error),
                        stage: PhoneLoginStage::EnterPhone,
                    }),
                }
                continue;
            }
            Request::QrLogin => {
                match runtime.block_on(telegram.qr_login()) {
                    Ok(UiState::NeedQr { path, size, expires }) => {
                        sink.publish(Update::QrReady { path, size, expires });
                    }
                    Ok(UiState::Ready { me }) => {
                        connected = true;
                        publish_login_ready(&telegram, &runtime, &sink, me);
                    }
                    Ok(UiState::NeedPassword { hint }) => {
                        sink.publish(Update::LoginNeedsPassword(hint));
                    }
                    Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                    Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                    Ok(UiState::Locked) => sink.publish(Update::Locked),
                    Ok(_) => sink.publish(Update::QrLoginError(
                        "The QR sign-in step is not available in the current state.".into(),
                    )),
                    Err(error) => sink.publish(Update::QrLoginError(login_error_text(error))),
                }
                continue;
            }
            Request::SubmitLoginCode(mut code) => {
                let result = runtime.block_on(telegram.submit_code(&code));
                code.zeroize();
                match result {
                    Ok(UiState::NeedPassword { hint }) => {
                        sink.publish(Update::LoginNeedsPassword(hint));
                    }
                    Ok(UiState::Ready { me }) => {
                        connected = true;
                        publish_login_ready(&telegram, &runtime, &sink, me);
                    }
                    Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                    Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                    Ok(_) => sink.publish(Update::LoginError {
                        message: "The code sign-in step is not available in the current state."
                            .into(),
                        stage: PhoneLoginStage::EnterCode,
                    }),
                    Err(error) => {
                        let expired = error.code == "PHONE_CODE_EXPIRED";
                        let message = login_error_text(error);
                        let stage = if expired {
                            let _ = runtime.block_on(telegram.back_to_phone());
                            PhoneLoginStage::EnterPhone
                        } else {
                            PhoneLoginStage::EnterCode
                        };
                        sink.publish(Update::LoginError { message, stage });
                    }
                }
                continue;
            }
            Request::SubmitLoginPassword(mut password) => {
                let result = runtime.block_on(telegram.submit_password(&password));
                password.zeroize();
                match result {
                    Ok(UiState::Ready { me }) => {
                        connected = true;
                        publish_login_ready(&telegram, &runtime, &sink, me);
                    }
                    Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                    Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                    Ok(UiState::NeedPassword { hint }) => {
                        sink.publish(Update::LoginNeedsPassword(hint));
                    }
                    Ok(_) => sink.publish(Update::LoginError {
                        message: "The password sign-in step is not available in the current state."
                            .into(),
                        stage: PhoneLoginStage::EnterPassword,
                    }),
                    Err(error) => {
                        let retryable = error.code == "PASSWORD_INVALID";
                        let message = login_error_text(error);
                        let stage = if retryable {
                            PhoneLoginStage::EnterPassword
                        } else {
                            let _ = runtime.block_on(telegram.back_to_phone());
                            PhoneLoginStage::EnterPhone
                        };
                        sink.publish(Update::LoginError { message, stage });
                    }
                }
                continue;
            }
            Request::BackToPhone(stage) => {
                match runtime.block_on(telegram.back_to_phone()) {
                    Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                    Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                    Ok(UiState::NeedCode { sent }) => sink.publish(Update::CodeSent {
                        phone: sent.phone,
                        via: sent.via,
                        length: sent.length.and_then(|length| usize::try_from(length).ok()),
                    }),
                    Ok(UiState::NeedPassword { hint }) => {
                        sink.publish(Update::LoginNeedsPassword(hint));
                    }
                    Ok(UiState::Ready { me }) => {
                        connected = true;
                        publish_login_ready(&telegram, &runtime, &sink, me);
                    }
                    Ok(UiState::Locked) => sink.publish(Update::Locked),
                    Ok(_) => sink.publish(Update::LoginError {
                        message: "Could not return to phone entry.".into(),
                        stage,
                    }),
                    Err(error) => sink.publish(Update::LoginError {
                        message: login_error_text(error),
                        stage,
                    }),
                }
                continue;
            }
            Request::Lock => {
                match runtime.block_on(telegram.lock()) {
                    Ok(UiState::Locked) => {
                        connected = false;
                        sink.publish(Update::Locked);
                    }
                    Ok(_) => sink.publish(Update::LockFailed(
                        "O perfil não foi bloqueado pelo núcleo.".into(),
                    )),
                    Err(error) => sink.publish(Update::LockFailed(live_error(error))),
                }
                continue;
            }
            Request::Unlock(passcode) => {
                let result = runtime
                    .block_on(telegram.unlock(passcode.expose()))
                    .map_err(|error| passcode_error(&error));
                if result.is_ok() {
                    connected = false;
                }
                sink.publish(Update::Unlock(result));
                // `passcode` is zeroized on drop after the core attempt.
                drop(passcode);
                continue;
            }
            Request::ManagePasscode(operation) => {
                let result = match operation {
                    PasscodeOperation::Enable { new } => runtime
                        .block_on(telegram.enable_passcode(new.expose()))
                        .map(|()| true)
                        .map_err(|error| passcode_error(&error)),
                    PasscodeOperation::Change { current, new } => runtime
                        .block_on(telegram.change_passcode(current.expose(), new.expose()))
                        .map(|()| true)
                        .map_err(|error| passcode_error(&error)),
                    PasscodeOperation::Disable { current } => runtime
                        .block_on(telegram.disable_passcode(current.expose()))
                        .map(|()| false)
                        .map_err(|error| passcode_error(&error)),
                };
                if result.is_ok() {
                    connected = false;
                }
                sink.publish(Update::PasscodeManaged(result));
                continue;
            }
            Request::SetProxy(config) => {
                let result = runtime
                    .block_on(telegram.set_proxy(config))
                    .map_err(live_error);
                if result.is_ok() {
                    connected = false;
                    sink.publish(Update::Connected(Err(
                        "Proxy settings saved. Reconnect to use the new route.".into(),
                    )));
                }
                sink.publish(Update::ProxyUpdated(result));
                continue;
            }
            request => request,
        };
        if !connected && !matches!(request, Request::CacheSize | Request::ClearCache) {
            if !matches!(request, Request::Dialogs) {
                continue;
            }
            let state = runtime.block_on(async {
                match tokio::time::timeout(std::time::Duration::from_secs(15), telegram.state())
                    .await
                {
                    Ok(Ok(state)) => Ok(state),
                    Ok(Err(error)) => Err(live_error(error)),
                    Err(_) => Err("Tempo de conexão esgotado. Tente novamente.".into()),
                }
            });
            match state {
                Ok(UiState::Ready { me }) => {
                    connected = true;
                    sink.publish(Update::Connected(Ok(())));
                    let folders_telegram = Arc::clone(&telegram);
                    let folders_sink = sink.clone();
                    runtime.spawn(async move {
                        let folders = online::folders(&folders_telegram, me.id)
                            .await
                            .map_err(live_error);
                        folders_sink.publish(Update::Folders(folders));
                    });
                }
                Ok(UiState::Locked) => sink.publish(Update::Locked),
                Ok(UiState::NeedPhone) => sink.publish(Update::PhoneRequired),
                Ok(UiState::NeedKeys) => sink.publish(Update::LoginNeedsKeys),
                Ok(_) => sink.publish(Update::Connected(Err(
                    "Continue signing in from the phone screen.".into(),
                ))),
                Err(error) => sink.publish(Update::Connected(Err(error))),
            }
            if !connected {
                continue;
            }
        }
        match request {
            Request::CacheSize => sink.publish(Update::CacheSize(telegram.cache_size())),
            Request::ClearCache => {
                telegram.clear_cache();
                sink.publish(Update::CacheCleared(telegram.cache_size()));
            }
            Request::Avatar { peer, photo } => {
                let root = profile.media.clone();
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let decode = |root: PathBuf| {
                        tokio::task::spawn_blocking(move || avatar(&root, peer, photo))
                    };
                    let mut image = decode(root.clone()).await.ok().flatten();
                    if image.is_none()
                        && online::avatar(&telegram, peer, &photo.to_string())
                            .await
                            .is_ok()
                    {
                        image = decode(root).await.ok().flatten();
                    }
                    sink.publish(Update::Avatar((peer, photo), image));
                });
            }
            Request::Dialogs => {
                let result = runtime.block_on(async {
                    let cached = online::cached_dialogs(&telegram).await.unwrap_or_default();
                    if !cached.is_empty() {
                        sink.publish(Update::CachedDialogs(cached.clone()));
                    }
                    let page = online::load_dialogs(&telegram, true).await?;
                    let mut rows = page.dialogs;
                    if !page.done {
                        let known: std::collections::HashSet<_> =
                            rows.iter().map(|row| row.id).collect();
                        rows.extend(cached.into_iter().filter(|row| !known.contains(&row.id)));
                    }
                    Ok::<_, oxigram_core::error::UiError>(rows)
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::Contacts => {
                let contacts = runtime
                    .block_on(actions::contacts(&telegram))
                    .map_err(live_error);
                sink.publish(Update::Contacts(contacts));
            }
            Request::BlockedUsers => {
                let users = runtime
                    .block_on(online::blocked_users(&telegram))
                    .map_err(live_error);
                sink.publish(Update::BlockedUsers(users));
            }
            Request::UnblockUser(peer) => {
                let result = runtime
                    .block_on(online::unblock_user(&telegram, peer))
                    .map_err(live_error);
                sink.publish(Update::UnblockedUser(peer, result));
            }
            Request::PrivacySetting(key) => {
                let result = runtime
                    .block_on(privacy::privacy_setting(&telegram, key))
                    .map_err(live_error);
                sink.publish(Update::PrivacySetting(key, result));
            }
            Request::SavePrivacy {
                key,
                visibility,
                always_allow,
                never_allow,
            } => {
                let result = runtime
                    .block_on(privacy::set_privacy_setting(
                        &telegram,
                        key,
                        visibility,
                        &always_allow,
                        &never_allow,
                    ))
                    .map_err(live_error);
                sink.publish(Update::PrivacySaved(key, result));
            }
            Request::Sessions => {
                let result = runtime
                    .block_on(privacy::sessions(&telegram))
                    .map_err(live_error);
                sink.publish(Update::Sessions(result));
            }
            Request::CloudPassword => {
                let result = runtime
                    .block_on(privacy::cloud_password_status(&telegram))
                    .map_err(live_error);
                sink.publish(Update::CloudPassword(result));
            }
            Request::SaveFolder(folder) => {
                let result = runtime
                    .block_on(online::save_folder(&telegram, &folder))
                    .map_err(live_error);
                sink.publish(Update::FolderSaved(result));
            }
            Request::PeerInfo(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let info = online::peer_info(&telegram, peer).await.map_err(live_error);
                    sink.publish(Update::PeerInfo(peer, info));
                });
            }
            Request::MyAccount => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let profile = async {
                        let me = match telegram.state().await.map_err(live_error)? {
                            UiState::Ready { me } => me,
                            _ => return Err("Sign in to view your account details.".into()),
                        };
                        let info = online::peer_info(&telegram, me.id)
                            .await
                            .map_err(live_error)?;
                        Ok(AccountProfile {
                            id: me.id,
                            name: if me.name.trim().is_empty() {
                                info.title.clone()
                            } else {
                                me.name
                            },
                            username: me.username.or(info.username),
                            phone: me.phone.or(info.phone),
                            bio: (!info.about.trim().is_empty()).then_some(info.about),
                            photo_id: me.photo_id.or(info.photo_id),
                        })
                    }
                    .await;
                    sink.publish(Update::MyAccount(profile));
                });
            }
            Request::GroupMembers(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let members = online::group_members(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::GroupMembers(peer, members));
                });
            }
            Request::SendAs(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let identities = online::send_as_identities(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::SendAsPeers(peer, identities));
                });
            }
            Request::BotCommands(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let commands = online::bot_commands(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::BotCommands(peer, commands));
                });
            }
            Request::Page {
                peer,
                before,
                revision,
            } => sink.publish(Update::Page {
                revision,
                before,
                rows: runtime
                    .block_on(online::history(&telegram, peer, before, PAGE_SIZE))
                    .map_err(live_error),
            }),
            Request::Send {
                peer,
                text,
                reply,
                schedule_date,
                send_as_id,
            } => sink.publish(Update::Sent {
                peer,
                result: runtime
                    .block_on(online::send_message(
                        &telegram, peer, &text, reply, schedule_date, send_as_id,
                    ))
                    .map(Some)
                    .map_err(live_error),
            }),
            Request::SendPoll {
                peer,
                question,
                answers,
                anonymous,
                multiple_choice,
                reply,
                send_as_id,
            } => sink.publish(Update::PollSent {
                peer,
                result: runtime
                    .block_on(online::send_poll(
                        &telegram,
                        peer,
                        &question,
                        &answers,
                        anonymous,
                        multiple_choice,
                        reply,
                        send_as_id,
                    ))
                    .map_err(live_error),
            }),
            Request::PrepareVoice {
                peer,
                sequence,
                samples,
                sample_rate,
            } => {
                let sink = sink.clone();
                runtime.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        crate::voice_recording::encode(samples, sample_rate)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result);
                    sink.publish(Update::VoicePrepared {
                        peer,
                        sequence,
                        result,
                    });
                });
            }
            Request::SendVoice {
                peer,
                sequence,
                reply,
                voice,
                send_as_id,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = actions::send_voice_as(
                        &telegram,
                        peer,
                        reply,
                        voice.bytes,
                        voice.duration,
                        voice.waveform,
                        send_as_id,
                    )
                    .await
                    .map_err(live_error);
                    sink.publish(Update::VoiceSent {
                        peer,
                        sequence,
                        result,
                    });
                });
            }
            Request::Edit { peer, id, text } => sink.publish(Update::Sent {
                peer,
                result: runtime
                    .block_on(actions::edit_message(&telegram, peer, id, &text))
                    .map(|_| None)
                    .map_err(live_error),
            }),
            Request::Attach {
                peer,
                paths,
                caption,
                captions,
                reply,
                send_as_id,
                group_as_album,
                compress_photos,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = send_attachments(
                        &telegram,
                        peer,
                        paths,
                        &caption,
                        &captions,
                        reply,
                        send_as_id,
                        AttachmentOptions {
                            group_as_album,
                            compress_photos,
                        },
                    )
                    .await;
                    sink.publish(Update::SentAttachments { peer, result });
                });
            }
            Request::PickAttachment { peer, media_only } => {
                let title = if media_only {
                    "Selecionar foto ou vídeo"
                } else {
                    "Selecionar arquivo"
                };
                let mut dialog = rfd::AsyncFileDialog::new().set_title(title);
                if media_only {
                    dialog = dialog.add_filter(
                        "Fotos e vídeos",
                        &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "webm"],
                    );
                }
                let paths = runtime.block_on(async {
                    dialog
                        .pick_files()
                        .await
                        .map(|files| files.into_iter().map(|file| file.path().to_owned()).collect())
                        .unwrap_or_default()
                });
                sink.publish(Update::PickedAttachment { peer, paths });
            }
            Request::PickerMedia(tab) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = actions::composer_media(&telegram, tab == PickerTab::Stickers)
                        .await
                        .map(|media| media.into_iter().map(Arc::new).collect())
                        .map_err(live_error);
                    sink.publish(Update::PickerMedia(tab, result));
                });
            }
            Request::PickerStickerSets => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = actions::composer_sticker_sets(&telegram)
                        .await
                        .map(|sets| {
                            sets.into_iter()
                                .map(|set| PickerStickerSet {
                                    title: set.title,
                                    items: set.items.into_iter().map(Arc::new).collect(),
                                })
                                .collect()
                        })
                        .map_err(live_error);
                    sink.publish(Update::PickerStickerSets(result));
                });
            }
            Request::PickerThumbnail(media) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let image = match actions::composer_thumbnail(&telegram, &media).await {
                        Ok(path) => tokio::task::spawn_blocking(move || {
                            let bytes = std::fs::read(path).ok()?;
                            let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
                            Some(crate::color_image(image))
                        })
                        .await
                        .ok()
                        .flatten(),
                        Err(_) => None,
                    };
                    sink.publish(Update::PickerThumbnail(media.id, image));
                });
            }
            Request::SendPickerMedia { peer, reply, media, send_as_id } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = actions::send_picker_media_as(
                        &telegram,
                        peer,
                        reply,
                        &media,
                        send_as_id,
                    )
                        .await
                        .map(Some)
                        .map_err(live_error);
                    sink.publish(Update::Sent { peer, result });
                });
            }
            Request::Delete { peer, ids } => {
                let result =
                    runtime.block_on(actions::delete_messages(&telegram, peer, &ids, false));
                match result {
                    Ok(()) => sink.publish(Update::Event(vec![UiEvent::Deleted {
                        peer_id: Some(peer),
                        ids,
                    }])),
                    Err(error) => sink.publish(Update::Action(Err(live_error(error)))),
                }
            }
            Request::DeleteEveryone { peer, ids } => {
                let result =
                    runtime.block_on(actions::delete_messages(&telegram, peer, &ids, true));
                match result {
                    Ok(()) => sink.publish(Update::Event(vec![UiEvent::Deleted {
                        peer_id: Some(peer),
                        ids,
                    }])),
                    Err(error) => sink.publish(Update::Action(Err(live_error(error)))),
                }
            }
            Request::Forward {
                source,
                ids,
                target,
                drop_author,
            } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::forward_with_options(
                        &telegram,
                        source,
                        &ids,
                        target,
                        drop_author,
                    ))
                    .map(|_| ())
                    .map_err(live_error),
            )),
            Request::React { peer, id, emoji } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::react(&telegram, peer, id, &emoji))
                    .map_err(live_error),
            )),
            Request::PinMessage { peer, id, pinned } => sink.publish(Update::Action(
                runtime
                    .block_on(actions::pin_message(&telegram, peer, id, pinned))
                    .map_err(live_error),
            )),
            Request::PressButton { peer, id, data } => sink.publish(Update::ButtonAnswer(
                runtime
                    .block_on(actions::press_button(&telegram, peer, id, &data))
                    .map_err(live_error),
            )),
            Request::PhotoReactions(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = async {
                        let mut allowed = match actions::allowed_reactions(&telegram, peer).await? {
                            Some(allowed) => allowed,
                            None => actions::standard_reactions(&telegram).await?,
                        };
                        let preferred = ["❤", "🔥", "🗿", "😎", "👻", "👍", "👎"];
                        allowed.sort_by_key(|emoji| {
                            preferred
                                .iter()
                                .position(|&item| item == emoji)
                                .unwrap_or(preferred.len())
                        });
                        Ok::<_, oxigram_core::error::UiError>(allowed)
                    }
                    .await;
                    sink.publish(Update::PhotoReactions(peer, result.map_err(live_error)));
                });
            }
            Request::DownloadDocument(key, cancel) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                let canceller = runtime.handle().clone();
                runtime.spawn(async move {
                    let Some(dir) = dirs::download_dir().map(|dir| dir.join("Oxigram")) else {
                        sink.publish(Update::DocumentSaved(
                            key,
                            Err("Não foi possível localizar a pasta de Downloads.".into()),
                        ));
                        return;
                    };
                    // Dropping `save_file` on cancel removes its partial file.
                    let progress_sink = sink.clone();
                    let saving = canceller.spawn(async move {
                        oxigram_core::chats::save_file(
                            &telegram,
                            key.0,
                            key.1,
                            dir,
                            None,
                            move |received| {
                                progress_sink.publish(Update::DownloadProgress(key, Some(received)))
                            },
                        )
                        .await
                        .map(|path| Some(PathBuf::from(path)))
                        .map_err(live_error)
                    });
                    let saver = saving.abort_handle();
                    canceller.spawn(async move {
                        if wait_cancel(cancel).await {
                            saver.abort();
                        }
                    });
                    let saved = saving.await.unwrap_or_else(|_| Ok(None));
                    sink.publish(Update::DocumentSaved(key, saved));
                });
            }
            Request::ExportPhoto(key, output) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let progress_sink = sink.clone();
                    sink.publish(Update::PhotoExport(
                        key,
                        export_photo(&telegram, key, output, move |received| {
                            progress_sink.publish(Update::DownloadProgress(key, received));
                        })
                        .await,
                    ));
                });
            }
            Request::MessageLink((peer, id)) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    sink.publish(Update::MessageLink(
                        actions::message_link(&telegram, peer, id)
                            .await
                            .map_err(live_error),
                    ));
                });
            }
            Request::Report {
                key: (peer, id),
                flow,
                option,
                comment,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    sink.publish(Update::Report(
                        flow,
                        actions::report_message(&telegram, peer, id, option, comment)
                            .await
                            .map_err(live_error),
                    ));
                });
            }
            Request::Search {
                peer,
                query,
                sequence,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = actions::search_chat(&telegram, peer, &query, 50)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::Search { sequence, rows });
                });
            }
            Request::GlobalSearch {
                query,
                sequence,
                tab,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = async {
                        match tab {
                            GlobalSearchTab::Chats => {
                                let peer_query = query.trim().trim_start_matches('@');
                                let mut chats = Vec::new();
                                if query.trim().starts_with('@')
                                    && let Ok(chat) = actions::resolve_username(&telegram, peer_query).await
                                {
                                    chats.push(global_chat_result(chat));
                                }
                                for chat in actions::search_peers(&telegram, peer_query, 20).await? {
                                    if !chats.iter().any(|found: &GlobalChatResult| found.id == chat.id) {
                                        chats.push(global_chat_result(chat));
                                    }
                                }
                                Ok(GlobalSearchResults::Chats(chats))
                            }
                            GlobalSearchTab::Messages => {
                                let (messages, total) = actions::search_global(&telegram, &query, 30).await?;
                                let messages = messages
                                    .into_iter()
                                    .map(|found| GlobalMessageResult {
                                        message: found.message,
                                        chat_title: found.peer.title,
                                        chat_kind: found.peer.kind,
                                        photo_id: found.peer.photo_id,
                                    })
                                    .collect();
                                Ok(GlobalSearchResults::Messages(messages, total))
                            }
                            kind => {
                                let kind = kind.kind().unwrap_or_default();
                                let (messages, total) =
                                    actions::search_global_media(&telegram, &query, kind, 30).await?;
                                let messages = messages
                                    .into_iter()
                                    .map(|found| GlobalMessageResult {
                                        message: found.message,
                                        chat_title: found.peer.title,
                                        chat_kind: found.peer.kind,
                                        photo_id: found.peer.photo_id,
                                    })
                                    .collect();
                                Ok(GlobalSearchResults::Messages(messages, total))
                            }
                        }
                    }
                    .await
                    .map_err(live_error);
                    sink.publish(Update::GlobalSearch { sequence, results: result });
                });
            }
            Request::Pinned(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = online::shared_media(
                        &telegram,
                        peer,
                        "pinned",
                        None,
                        PINNED_LIMIT,
                    )
                    .await
                    .map_err(live_error);
                    sink.publish(Update::Pinned(peer, rows));
                });
            }
            Request::ScheduledMessages(peer) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = online::scheduled_messages(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::ScheduledMessages(peer, rows));
                });
            }
            Request::DeleteScheduled { peer, ids } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    if let Err(error) = online::delete_scheduled_messages(&telegram, peer, &ids).await
                    {
                        sink.publish(Update::ScheduledMessages(
                            peer,
                            Err(live_error(error)),
                        ));
                        return;
                    }
                    // The list is refetched so the bar and the window drop the
                    // cancelled row right away.
                    let rows = online::scheduled_messages(&telegram, peer)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::ScheduledMessages(peer, rows));
                });
            }
            Request::Discussion { peer, id } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = online::discussion(&telegram, peer, id)
                        .await
                        .map_err(live_error);
                    sink.publish(Update::Discussion { peer, result });
                });
            }
            Request::DiscussionRoot { peer, id } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result = online::messages_by_id(&telegram, peer, &[id])
                        .await
                        .map_err(live_error)
                        .and_then(|rows| {
                            rows.into_iter()
                                .find_map(|(found, row)| (found == id).then_some(row).flatten())
                                .ok_or_else(|| {
                                    "A postagem original não está mais disponível.".into()
                                })
                        });
                    sink.publish(Update::DiscussionRoot { peer, id, result });
                });
            }
            Request::PollVote { peer, id, options } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let result =
                        online::poll_vote(&telegram, peer, id, &options).await.map_err(live_error);
                    sink.publish(Update::PollResults(result));
                });
            }
            Request::SharedMedia {
                peer,
                tab,
                sequence,
            } => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let rows = online::shared_media(
                        &telegram,
                        peer,
                        tab.api_kind(),
                        None,
                        PAGE_SIZE,
                    )
                    .await
                    .map_err(live_error);
                    sink.publish(Update::SharedMedia {
                        peer,
                        tab,
                        sequence,
                        rows,
                    });
                });
            }
            Request::Read(peer) => {
                let result = runtime.block_on(async {
                    online::mark_read(&telegram, peer).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::Unread(peer) => {
                let result = runtime.block_on(async {
                    actions::mark_unread(&telegram, peer, true).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::Archive { peer, archived } => {
                let result = runtime.block_on(async {
                    actions::archive(&telegram, peer, archived).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::PinDialog { peer, pinned } => {
                let result = runtime.block_on(async {
                    actions::pin_dialog(&telegram, peer, pinned).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::ClearHistory(peer) => {
                let result = runtime.block_on(async {
                    actions::clear_history(&telegram, peer).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::DeleteChat(peer) => {
                let result = runtime.block_on(async {
                    actions::delete_chat(&telegram, peer).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::Mute { peer, mute_until } => {
                let result = runtime.block_on(async {
                    online::set_mute_until(&telegram, peer, mute_until).await?;
                    online::cached_dialogs(&telegram).await
                });
                sink.publish(Update::Dialogs(result.map_err(live_error)));
            }
            Request::SignOut => {
                let result = runtime
                    .block_on(telegram.sign_out())
                    .map(|_| ())
                    .map_err(live_error);
                sink.publish(Update::SignedOut(result));
                return;
            }
            Request::Image { key, original } => {
                let root = profile.media.clone();
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let decode = |root: PathBuf| {
                        tokio::task::spawn_blocking(move || thumbnail(&root, key, original))
                    };
                    let mut image = decode(root.clone()).await.ok().flatten();
                    if image.is_none()
                        && online::message_image(&telegram, key.0, key.1).await.is_ok()
                    {
                        image = decode(root).await.ok().flatten();
                    }
                    sink.publish(Update::Image(key, image));
                });
            }
            #[cfg(target_os = "linux")]
            Request::Clip(key) => {
                let sink = sink.clone();
                let telegram = telegram.clone();
                runtime.spawn(async move {
                    let progress_sink = sink.clone();
                    let result = match online::message_file(
                        &telegram,
                        key.0,
                        key.1,
                        move |received| {
                            progress_sink
                                .publish(Update::DownloadProgress(key, Some(received)));
                        },
                    )
                    .await
                    {
                        Ok(path) => {
                            sink.publish(Update::DownloadProgress(key, None));
                            tokio::task::spawn_blocking(move || {
                                crate::chat_playback::prepare(path.into())
                            })
                            .await
                            .map_err(|error| error.to_string())
                            .and_then(|result| result)
                        }
                        Err(error) => Err(live_error(error)),
                    };
                    sink.publish(Update::Clip(key, result));
                });
            }
            Request::Lock
            | Request::Unlock(_)
            | Request::ManagePasscode(_)
            | Request::SetProxy(_)
            | Request::NotificationPreferences(_)
            | Request::ActiveChat(_)
            | Request::RequestCode(_)
            | Request::QrLogin
            | Request::SubmitLoginCode(_)
            | Request::SubmitLoginPassword(_)
            | Request::BackToPhone(_) => {
                unreachable!("handled before connection setup")
            }
        }
    }
}

async fn export_photo(
    tg: &Telegram,
    (peer, id): MediaKey,
    output: PhotoOutput,
    progress: impl Fn(Option<u64>),
) -> Result<PhotoExport, String> {
    let destination = match output {
        PhotoOutput::Clipboard => None,
        PhotoOutput::File(name) => {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Salvar imagem")
                .set_file_name(name)
                .save_file()
                .await;
            let Some(file) = file else {
                return Ok(PhotoExport::Cancelled);
            };
            Some(file.path().to_owned())
        }
    };
    let source = online::message_file(tg, peer, id, |received| progress(Some(received)))
        .await
        .map_err(live_error)?;
    progress(None);
    tokio::task::spawn_blocking(move || {
        let bytes =
            oxigram_core::vault::read_media(Path::new(&source)).map_err(|err| err.to_string())?;
        if let Some(path) = destination {
            std::fs::write(path, bytes).map_err(|err| err.to_string())?;
            return Ok(PhotoExport::Saved);
        }
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| err.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let picture = reader.decode().map_err(|err| err.to_string())?;
        Ok(PhotoExport::Copied(color_image(picture.into_rgba8())))
    })
    .await
    .map_err(|err| err.to_string())?
}

fn attachment_bytes(path: &Path) -> Result<(String, Vec<u8>), String> {
    use std::io::Read;
    const LIMIT: u64 = 64 * 1024 * 1024;
    let name = path
        .file_name()
        .ok_or("Nome de arquivo inválido")?
        .to_string_lossy()
        .into_owned();
    // Check before opening to avoid blocking on special files dropped onto the window.
    if !path
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= LIMIT)
    {
        return Err("Escolha um arquivo regular de até 64 MB neste cliente.".into());
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("O arquivo excede 64 MB.".into());
    }
    Ok((name, bytes))
}

/// Sends queued files as one album, or as separate messages when not
/// grouped. The caption goes under the first one.
async fn send_attachments(
    telegram: &Telegram,
    peer: i64,
    paths: Vec<PathBuf>,
    caption: &str,
    captions: &[String],
    reply: Option<i32>,
    send_as_id: Option<i64>,
    options: AttachmentOptions,
) -> Result<Vec<MessageRow>, String> {
    let album = options.group_as_album && paths.len() > 1;
    // Per-file captions from the SendFilesBox; the first one doubles as the
    // album caption, matching tdesktop's box.
    let caption_for = |index: usize| -> String {
        captions
            .get(index)
            .filter(|entry| !entry.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| (index == 0).then(|| caption.to_owned()).unwrap_or_default())
    };
    let album_caption = captions
        .iter()
        .find(|entry| !entry.trim().is_empty())
        .map_or(caption.to_owned(), |entry| entry.clone());
    static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(0);
    let upload_group = NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed);
    let mut tokens = Vec::with_capacity(paths.len());
    let mut items = Vec::with_capacity(paths.len());
    let mut rows = Vec::with_capacity(paths.len());

    for (index, path) in paths.into_iter().enumerate() {
        let as_photo = options.compress_photos && attachment_is_photo(&path);
        let file = match tokio::task::spawn_blocking(move || attachment_bytes(&path)).await {
            Ok(file) => file,
            Err(error) => {
                actions::discard_uploads(telegram, &tokens);
                return Err(error.to_string());
            }
        };
        let (name, bytes) = match file {
            Ok(file) => file,
            Err(error) => {
                actions::discard_uploads(telegram, &tokens);
                return Err(error);
            }
        };
        if album {
            let token = format!("composer-{peer}-{upload_group}-{index}");
            if let Err(error) = actions::upload_file(telegram, &name, &token, bytes).await {
                actions::discard_uploads(telegram, &tokens);
                return Err(live_error(error));
            }
            tokens.push(token.clone());
            items.push(actions::AlbumItem {
                token,
                as_photo,
                video: String::new(),
            });
        } else {
            // ponytail: a file that fails mid-queue leaves the whole queue to
            // be resent; drop the sent ones from the queue if that bites.
            let file = actions::OutgoingFile {
                peer_id: peer,
                name,
                caption: caption_for(index),
                reply_to: reply.filter(|_| rows.is_empty()),
                as_photo,
                token: String::new(),
                video: None,
            };
            let sent = match send_as_id {
                Some(send_as_id) => {
                    actions::send_file_as(telegram, file, bytes, send_as_id).await
                }
                None => actions::send_file(telegram, file, bytes).await,
            }
            .map_err(live_error)?;
            rows.push(sent);
        }
    }

    if album {
        actions::send_album_as(telegram, peer, items, &album_caption, reply, send_as_id)
            .await
            .map_err(live_error)
    } else {
        Ok(rows)
    }
}

fn database<'a>(
    profile: &Result<Profile, String>,
    connection: &'a mut Option<Connection>,
) -> Result<&'a Connection, String> {
    if connection.is_none() {
        *connection = Some(profile.as_ref().map_err(Clone::clone)?.open()?);
    }
    Ok(connection.as_ref().unwrap())
}

fn avatar(root: &Path, peer: i64, photo: i64) -> Option<ColorImage> {
    let path = root.join("avatars").join(format!("{peer}_{photo}.jpg"));
    if !path
        .metadata()
        .is_ok_and(|meta| meta.len() <= 4 * 1024 * 1024)
    {
        return None;
    }
    let bytes = oxigram_core::vault::read_media(&path).ok()?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    Some(color_image(
        image
            .resize_to_fill(96, 96, image::imageops::FilterType::Triangle)
            .into_rgba8(),
    ))
}

fn thumbnail(root: &Path, (peer, id): MediaKey, original: bool) -> Option<ColorImage> {
    for (folder, extensions) in [
        ("messages", &["jpg", "webp"][..]),
        (
            "files",
            if original {
                &["jpg", "png", "webp", "gif"][..]
            } else {
                &[][..]
            },
        ),
    ] {
        for extension in extensions {
            let path = root.join(folder).join(format!("{peer}_{id}.{extension}"));
            if !path
                .metadata()
                .is_ok_and(|meta| meta.len() <= 24 * 1024 * 1024)
            {
                continue;
            }
            let Ok(bytes) = oxigram_core::vault::read_media(&path) else {
                continue;
            };
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            if let Ok(image) = reader.decode() {
                return Some(color_image(image.thumbnail(640, 500).into_rgba8()));
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn cached_clip(root: &Path, (peer, id): MediaKey) -> Result<crate::chat_playback::Clip, String> {
    for extension in ["mp4", "webm", "mov", "mkv", "avi", "gif"] {
        let path = root
            .join("files")
            .join(format!("{peer}_{id}.{extension}"));
        if path
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 64 * 1024 * 1024)
        {
            return crate::chat_playback::prepare(path);
        }
    }
    Err("Este vídeo não está disponível no cache local.".into())
}

#[cfg(target_os = "linux")]
const VIDEO_SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

#[cfg(target_os = "linux")]
fn playback_time(seconds: f64) -> String {
    let seconds = seconds.max(0.0).floor() as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(target_os = "linux")]
fn video_controls_rect(media: Rect) -> Rect {
    Rect::from_min_max(
        pos2(media.left() + 5.0, media.bottom() - 40.0),
        pos2(media.right() - 5.0, media.bottom() - 5.0),
    )
}

#[cfg(target_os = "linux")]
fn draw_video_controls(
    ui: &mut Ui,
    media: Rect,
    key: MediaKey,
    fallback_duration: i32,
    mut playback: Option<&mut crate::chat_playback::Playback>,
    selected_speed: &mut f64,
    muted: &mut bool,
    volume: &mut f32,
) -> Option<VideoAction> {
    let controls = video_controls_rect(media);
    let colors = crate::theme::current(ui.ctx()).colors;
    ui.painter()
        .rect_filled(controls, 7, Color32::BLACK.gamma_multiply(0.8));

    let duration = playback
        .as_deref()
        .map(crate::chat_playback::Playback::duration)
        .filter(|duration| *duration > 0.0)
        .unwrap_or(fallback_duration.max(0) as f64);
    let mut position = playback
        .as_deref()
        .map(crate::chat_playback::Playback::position)
        .unwrap_or(0.0)
        .clamp(0.0, duration.max(0.0));
    let paused = playback
        .as_deref()
        .is_none_or(crate::chat_playback::Playback::is_paused);
    let mut action = None;

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(controls.shrink2(vec2(5.0, 1.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.set_clip_rect(controls);
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            let (fg, hover) = (colors.window_fg, colors.dialogs_bg_over);
            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
            if overlay_button(
                ui,
                rect,
                ui.scope_id().with("play"),
                if paused { Icon::Play } else { Icon::Pause },
                fg,
                hover,
                if paused { "Reproduzir" } else { "Pausar" },
            ) {
                if let Some(player) = playback.as_deref_mut() {
                    player.toggle();
                } else {
                    action = Some(VideoAction::Start);
                }
            }

            let fixed = 72.0 + 56.0 + 22.0 + 43.0 + 22.0 + 25.0;
            let seek_width = (ui.available_width() - fixed).max(12.0);
            ui.add_enabled_ui(playback.is_some() && duration > 0.0, |ui| {
                let fraction = (position / duration.max(0.1)) as f32;
                if let Some(fraction) =
                    draw_media_slider(ui, ui.scope_id().with("seek"), vec2(seek_width, 18.0), fraction)
                {
                    position = f64::from(fraction) * duration.max(0.1);
                    if let Some(player) = playback.as_deref_mut() {
                        player.seek(position);
                    }
                }
            });

            ui.add_sized(
                vec2(72.0, 18.0),
                egui::Label::new(format!(
                    "{} / {}",
                    playback_time(position),
                    playback_time(duration)
                )),
            );

            let level = if *muted { 0.0 } else { *volume };
            if let Some(level) =
                draw_media_slider(ui, ui.scope_id().with("volume"), vec2(56.0, 18.0), level)
            {
                *volume = level;
                *muted = false;
                if let Some(player) = playback.as_deref_mut() {
                    player.set_volume(level);
                    player.set_muted(false);
                }
            }
            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
            if overlay_button(
                ui,
                rect,
                ui.scope_id().with("mute"),
                if *muted { Icon::Mute } else { Icon::Unmute },
                fg,
                hover,
                if *muted { "Ativar som" } else { "Silenciar" },
            ) {
                *muted = !*muted;
                if let Some(player) = playback.as_deref_mut() {
                    player.set_muted(*muted);
                }
            }

            egui::ComboBox::from_id_salt(("video-speed", key))
                .width(43.0)
                .selected_text(format!("{}×", *selected_speed))
                .show_ui(ui, |ui| {
                    for speed in VIDEO_SPEEDS {
                        if ui
                            .selectable_label(
                                (*selected_speed - speed).abs() < f64::EPSILON,
                                format!("{speed}×"),
                            )
                            .clicked()
                        {
                            *selected_speed = speed;
                            if let Some(player) = playback.as_deref_mut() {
                                player.set_rate(speed);
                            }
                        }
                    }
                });

            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
            if overlay_button(
                ui,
                rect,
                ui.scope_id().with("fullscreen"),
                Icon::Fullscreen,
                fg,
                hover,
                "Tela cheia",
            ) {
                action = Some(VideoAction::Fullscreen);
            }
        },
    );
    action
}

#[cfg(target_os = "linux")]
enum VideoAction {
    Start,
    Fullscreen,
}

/// Round icon button on a media overlay; returns whether it was clicked.
#[cfg(target_os = "linux")]
fn overlay_button(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    icon: Icon,
    fg: Color32,
    hover: Color32,
    text: &str,
) -> bool {
    let response = ui.interact(rect, id, egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), rect.height() * 0.5, hover);
    }
    crate::icons::draw(ui.painter(), rect.center(), icon, rect.height() - 6.0, fg);
    let clicked = response.clicked();
    response.on_hover_text(text);
    clicked
}

/// tdesktop-style media slider: a thin rounded `historyScrollBarBg` rail, the
/// played part in `activeLineFg` and a light handle. Returns the picked fraction.
#[cfg(target_os = "linux")]
fn draw_media_slider(ui: &mut Ui, id: egui::Id, size: egui::Vec2, fraction: f32) -> Option<f32> {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let picked = (response.clicked() || response.dragged())
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pointer| ((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
    let colors = crate::theme::current(ui.ctx()).colors;
    let height = if response.hovered() { 6.0 } else { 4.0 };
    let rail = Rect::from_center_size(rect.center(), vec2(rect.width(), height));
    let painter = ui.painter();
    painter.rect_filled(rail, height / 2.0, colors.history_scroll_bar_bg);
    let played = Rect::from_min_max(
        rail.min,
        pos2(rail.left() + rail.width() * fraction.clamp(0.0, 1.0), rail.bottom()),
    );
    painter.rect_filled(played, height / 2.0, colors.active_line_fg);
    painter.circle_filled(
        played.right_center(),
        height / 2.0 + if response.hovered() { 2.0 } else { 1.0 },
        colors.window_fg,
    );
    picked
}

/// Play/pause button on a GIF bubble.
#[cfg(target_os = "linux")]
fn gif_toggle_rect(media: Rect) -> Rect {
    Rect::from_min_size(media.right_bottom() - vec2(30.0, 30.0), vec2(24.0, 24.0))
}

#[cfg(target_os = "linux")]
fn draw_audio_controls(
    ui: &mut Ui,
    key: MediaKey,
    output: &crate::bubble::PaintOutput,
    selected_speed: f64,
) -> (bool, Option<f64>, Option<f64>) {
    let toggle = output.audio_play_rect.is_some_and(|rect| {
        ui.interact(rect, ui.scope_id().with((key, "audio-play")), egui::Sense::click())
            .on_hover_text("Reproduzir ou pausar")
            .clicked()
    });
    let seek = output.audio_seek_rect.and_then(|rect| {
        let response = ui.interact(
            rect,
            ui.scope_id().with((key, "audio-seek")),
            egui::Sense::click_and_drag(),
        );
        if !(response.clicked() || response.dragged()) {
            return None;
        }
        let pointer = response.interact_pointer_pos()?;
        Some(((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64)
    });
    let mut speed = None;
    if let Some(rect) = output.audio_speed_rect {
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                egui::ComboBox::from_id_salt(("audio-speed", key))
                    .width(42.0)
                    .selected_text(format!("{selected_speed}×"))
                    .show_ui(ui, |ui| {
                        for rate in crate::chat_playback::VOICE_SPEEDS {
                            if ui
                                .selectable_label(
                                    (selected_speed - rate).abs() < f64::EPSILON,
                                    format!("{rate}×"),
                                )
                                .clicked()
                            {
                                speed = Some(rate);
                            }
                        }
                    });
            },
        );
    }
    (toggle, seek, speed)
}

struct Pictures {
    entries: HashMap<MediaKey, Option<TextureHandle>>,
    order: VecDeque<MediaKey>,
    pending: Vec<MediaKey>,
}

impl Pictures {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            pending: Vec::new(),
        }
    }

    fn get(&mut self, request: &mpsc::Sender<Request>, row: &MessageRow) -> Option<&TextureHandle> {
        let key = (row.peer_id, row.id);
        if self.entries.contains_key(&key) {
            self.order.retain(|old| *old != key);
            self.order.push_back(key);
        } else if self.pending.len() < THUMB_IN_FLIGHT
            && !self.pending.contains(&key)
            && request
                .send(Request::Image {
                    key,
                    original: matches!(row.kind.as_str(), "photo" | "gif" | "document" | "sticker"),
                })
                .is_ok()
        {
            self.pending.push(key);
        }
        self.entries.get(&key).and_then(Option::as_ref)
    }

    fn cached(&self, key: MediaKey) -> Option<&TextureHandle> {
        self.entries.get(&key).and_then(Option::as_ref)
    }

    fn finish(&mut self, ctx: &egui::Context, key: MediaKey, image: Option<ColorImage>) {
        self.pending.retain(|pending| *pending != key);
        self.entries.insert(
            key,
            image.map(|image| {
                ctx.load_texture("miniatura do histórico", image, TextureOptions::LINEAR)
            }),
        );
        self.order.push_back(key);
        while self.order.len() > THUMB_LIMIT {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

fn list_line(ui: &Ui, start: Pos2, width: f32, value: &str, font: FontId, color: Color32) {
    list_line_parts(ui, start, width, &[(value, font, color)]);
}

/// One clipped line built from coloured runs, e.g. a peer-coloured sender before the preview.
fn list_line_parts(ui: &Ui, start: Pos2, width: f32, parts: &[(&str, FontId, Color32)]) {
    if width <= 0.0 {
        return;
    }
    let (text, font, color) = &parts[0];
    let mut job = egui::text::LayoutJob::simple((*text).to_owned(), font.clone(), *color, width);
    for (text, font, color) in &parts[1..] {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color: *color,
                ..Default::default()
            },
        );
    }
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(start, galley, *color);
}

/// One clipped list line with `ranges` (byte ranges of the matched query)
/// painted over the highlight tint, as in tdesktop's chat-list search.
fn list_line_highlighted(
    ui: &Ui,
    start: Pos2,
    width: f32,
    value: &str,
    ranges: &[(usize, usize)],
    font: FontId,
    color: Color32,
    highlight: Color32,
) {
    if width <= 0.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let mut fmt = egui::TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    let mut push = |job: &mut egui::text::LayoutJob, piece: &str, matched: bool| {
        if piece.is_empty() {
            return;
        }
        fmt.background = if matched { highlight } else { Color32::TRANSPARENT };
        job.append(piece, 0.0, fmt.clone());
    };
    let mut cursor = 0;
    for (start_, end_) in ranges {
        if *start_ < cursor || *end_ > value.len() {
            continue;
        }
        push(&mut job, &value[cursor..*start_], false);
        push(&mut job, &value[*start_..*end_], true);
        cursor = *end_;
    }
    push(&mut job, &value[cursor..], false);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(start, galley, color);
}

/// A small square chevron button, as in tdesktop's search "N of M" bar.
fn chevron_button(ui: &mut Ui, up: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 22.0), egui::Sense::click());
    let colors = crate::theme::current(ui.ctx()).colors;
    let color = if response.hovered() {
        ui.painter().rect_filled(rect, 4, colors.dialogs_bg_over);
        colors.window_active_text_fg
    } else {
        colors.menu_icon_fg
    };
    let center = rect.center();
    let (apex, left, right) = if up {
        (
            pos2(center.x, center.y - 3.0),
            pos2(center.x - 4.5, center.y + 3.0),
            pos2(center.x + 4.5, center.y + 3.0),
        )
    } else {
        (
            pos2(center.x, center.y + 3.0),
            pos2(center.x - 4.5, center.y - 3.0),
            pos2(center.x + 4.5, center.y - 3.0),
        )
    };
    let stroke = egui::Stroke::new(1.6, color);
    ui.painter().line_segment([left, apex], stroke);
    ui.painter().line_segment([apex, right], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn drawer_row(
    ui: &mut Ui,
    id: &'static str,
    icon: Icon,
    label: &str,
    enabled: bool,
    trailing: Option<&str>,
    danger: bool,
    opacity: f32,
    disabled_hint: Option<&str>,
) -> egui::Response {
    let theme = crate::theme::current(ui.ctx());
    let colors = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.metrics.menu_row_height),
        egui::Sense::hover(),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with(id),
        if enabled { egui::Sense::click() } else { egui::Sense::hover() },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, 7, colors.window_bg_over.gamma_multiply(opacity));
    }
    let icon_color = if danger && enabled {
        colors.attention_button_fg.gamma_multiply(opacity)
    } else if enabled {
        colors.menu_icon_fg_over.gamma_multiply(opacity)
    } else {
        colors.window_sub_text_fg.gamma_multiply(opacity * 0.58)
    };
    crate::icons::draw(
        ui.painter(),
        pos2(rect.left() + 25.0, rect.center().y),
        icon,
        18.0,
        icon_color,
    );
    ui.painter().text(
        pos2(rect.left() + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        appearance::themed_font(ui.ctx(), appearance::STYLE_MENU),
        if danger && enabled {
            colors.attention_button_fg.gamma_multiply(opacity)
        } else if enabled {
            colors.window_fg.gamma_multiply(opacity)
        } else {
            colors.window_sub_text_fg.gamma_multiply(opacity * 0.66)
        },
    );
    if let Some(trailing) = trailing {
        ui.painter().text(
            pos2(rect.right() - 13.0, rect.center().y),
            Align2::RIGHT_CENTER,
            trailing,
            appearance::themed_font(ui.ctx(), appearance::STYLE_TINY),
            colors.window_sub_text_fg.gamma_multiply(opacity * if enabled { 0.9 } else { 0.66 }),
        );
    }
    if !enabled && let Some(hint) = disabled_hint {
        response.on_hover_text(hint)
    } else {
        response
    }
}

fn drawer_separator(ui: &mut Ui, opacity: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), egui::Sense::hover());
    ui.painter().hline(
        (rect.left() + 16.0)..=(rect.right() - 16.0),
        rect.center().y,
        egui::Stroke::new(1.0, crate::theme::current(ui.ctx()).colors.divider.gamma_multiply(opacity)),
    );
}

/// Crescent-moon glyph for the Night mode row; `icons.rs` is outside the drawer
/// region and has no moon. The cut circle uses the panel background, which is
/// exact because a disabled row never paints the hover highlight.
fn drawer_moon_glyph(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32, bg: Color32) {
    painter.circle_filled(center, radius, color);
    painter.circle_filled(center + vec2(radius * 0.45, -radius * 0.3), radius * 0.85, bg);
}

/// tdesktop's main-menu Night mode row with its toggle at the right edge. The
/// app is dark-only, so the switch renders on and disabled; the hover note
/// explains why instead of faking a working light theme.
fn drawer_night_mode_row(ui: &mut Ui, opacity: f32, hint: &'static str) -> egui::Response {
    let theme = crate::theme::current(ui.ctx());
    let colors = theme.colors;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.metrics.menu_row_height),
        egui::Sense::hover(),
    );
    let response =
        ui.interact(rect, ui.scope_id().with("drawer-night-mode"), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, false, "Modo noturno")
    });
    let dim = colors.window_sub_text_fg.gamma_multiply(opacity);
    drawer_moon_glyph(
        ui.painter(),
        pos2(rect.left() + 25.0, rect.center().y),
        9.0,
        dim.gamma_multiply(0.58),
        colors.window_bg,
    );
    ui.painter().text(
        pos2(rect.left() + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Modo noturno",
        appearance::themed_font(ui.ctx(), appearance::STYLE_MENU),
        dim.gamma_multiply(0.66),
    );
    let toggle = Rect::from_center_size(
        pos2(rect.right() - 30.0, rect.center().y),
        vec2(34.0, 18.0),
    );
    ui.painter().rect_filled(
        toggle,
        9,
        colors.window_active_text_fg.gamma_multiply(opacity * 0.6),
    );
    ui.painter().circle_filled(
        pos2(toggle.right() - 9.0, toggle.center().y),
        7.0,
        colors.active_button_fg.gamma_multiply(opacity * 0.8),
    );
    response.on_hover_text(hint)
}


/// The Settings section list in tdesktop's order. Stickers has no Oxigram
/// counterpart yet; Proxy lives under Advanced like upstream.
fn settings_nav_items() -> &'static [(&'static str, Icon, &'static str, &'static str)] {
    &[
        (
            "settings-nav-account",
            Icon::Contact,
            "My Account",
            "my account profile personal information username phone bio",
        ),
        (
            "settings-nav-notifications",
            Icon::Mute,
            "Notifications",
            "notifications alerts desktop messages",
        ),
        (
            "settings-nav-privacy",
            Icon::Lock,
            "Privacy & Security",
            "privacy security blocked users unblock passcode auto-lock",
        ),
        (
            "settings-nav-data",
            Icon::File,
            "Data and Storage",
            "data and storage media cache clear download",
        ),
        (
            "settings-nav-chat",
            Icon::Animations,
            "Chat Settings",
            "chat settings appearance wallpaper interface scale message text size large emoji",
        ),
        (
            "settings-nav-language",
            Icon::Location,
            "Language",
            "language locale localization english português dates numbers",
        ),
        (
            "settings-nav-folders",
            Icon::Folder,
            "Folder Settings",
            "folder settings folders chat folders",
        ),
        (
            "settings-nav-advanced",
            Icon::Settings,
            "Advanced",
            "advanced general autostart startup connection proxy keyboard shortcuts",
        ),
        (
            "settings-nav-about",
            Icon::InfoSidebar,
            "About",
            "about version help information",
        ),
    ]
}


fn dialog_title(row: &DialogRow) -> &str {
    if row.kind == "saved" {
        "Mensagens salvas"
    } else {
        &row.title
    }
}

/// The preview line as `(sender prefix, body)`; the sender is the first word of a group's last sender.
fn dialog_preview_parts(row: &DialogRow) -> (Option<String>, String) {
    let is_group = matches!(row.kind.as_str(), "group" | "supergroup" | "channel");
    let line = row.last_text.lines().next().unwrap_or_default();
    let marker_kind = line
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .filter(|kind| {
            matches!(
                *kind,
                "photo"
                    | "sticker"
                    | "video"
                    | "gif"
                    | "round"
                    | "voice"
                    | "audio"
                    | "document"
                    | "poll"
                    | "contact"
                    | "location"
                    | "dice"
            )
        });
    let text = if marker_kind.is_some() { "" } else { line };
    let kind = if !row.details.last_kind.is_empty() {
        row.details.last_kind.as_str()
    } else if row.details.last_has_image {
        "photo"
    } else {
        marker_kind.unwrap_or_default()
    };
    let kind = if row.details.last_has_image && kind == "document" {
        "photo"
    } else {
        kind
    };
    let media = match kind {
        "text" | "service" | "" => None,
        "round" => Some("Vídeo curto"),
        "dice" => Some("Dado"),
        _ => Some(crate::rich_text::media_kind_label(kind).unwrap_or("Anexo")),
    };
    let preview = if !text.is_empty() {
        if is_group {
            match media {
                Some(label) => format!("{label} · {text}"),
                None => text.to_owned(),
            }
        } else {
            text.to_owned()
        }
    } else {
        media.unwrap_or_default().to_owned()
    };
    let sender = (is_group && !preview.is_empty() && kind != "service")
        .then(|| {
            if row.last_outgoing {
                "Você".to_owned()
            } else {
                row.details
                    .last_sender
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            }
        })
        .filter(|sender| !sender.is_empty());
    (sender, preview)
}

fn dialog_date(unix: i64) -> String {
    crate::rich_text::format_dialog_date(unix)
}

fn mute_until_after(seconds: u64) -> i32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i32::try_from(now.saturating_add(seconds)).unwrap_or(i32::MAX - 1)
}

fn local_time(unix: i64) -> String {
    crate::rich_text::format_time(unix)
}

/// A local calendar date for the Sessions list, like tdesktop's
/// created/last-active captions.
fn session_date(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|date| date.with_timezone(&Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// The activity phrase behind a typing event, without the trailing ellipsis.
fn typing_phrase(action: &str) -> &'static str {
    match action {
        "voice" => "gravando áudio",
        "round" => "gravando vídeo",
        "video" => "enviando vídeo",
        "photo" => "enviando foto",
        "file" => "enviando arquivo",
        "sticker" => "escolhendo uma figurinha",
        _ => "digitando",
    }
}

/// A tdesktop profile action: round icon with a small caption underneath.
fn info_action_button(
    ui: &mut Ui,
    id: &'static str,
    icon: Icon,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let colors = crate::theme::current(ui.ctx()).colors;
    // A fixed cell keeps the row compact inside the centered layout; the
    // caption is painted under the icon so the cell stays one widget.
    let (cell, _) = ui.allocate_exact_size(vec2(64.0, 48.0), egui::Sense::hover());
    let response = icon_button(
        ui,
        Rect::from_center_size(
            pos2(cell.center().x, cell.top() + 19.0),
            vec2(cell.width(), 38.0),
        ),
        id,
        icon,
        colors.menu_icon_fg,
        enabled,
    );
    ui.painter().text(
        pos2(cell.center().x, cell.bottom() - 6.0),
        Align2::CENTER_CENTER,
        label,
        appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
        if enabled {
            colors.dialogs_text_fg
        } else {
            colors.dialogs_text_fg.gamma_multiply(0.55)
        },
    );
    response
}

#[derive(Default)]
struct MessageStash {
    draft: ComposerDraft,
    composing: Option<(i32, bool)>,
    attachments: Vec<PathBuf>,
    /// Per-file captions, parallel to `attachments`.
    captions: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum AutocompleteKind {
    Mention,
    Hashtag,
    Emoji,
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AutocompleteToken {
    kind: AutocompleteKind,
    start: usize,
    end: usize,
    query: String,
}

#[derive(Clone, Debug)]
struct Suggestion {
    label: String,
    detail: String,
    insertion: String,
}

fn autocomplete_token(text: &str, selection: (usize, usize)) -> Option<AutocompleteToken> {
    if selection.0 != selection.1 {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let cursor = selection.0.min(chars.len());
    let mut start = cursor;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let marker = *chars.get(start)?;
    let kind = match marker {
        '@' => AutocompleteKind::Mention,
        '#' => AutocompleteKind::Hashtag,
        ':' => AutocompleteKind::Emoji,
        '/' => {
            let line_start = chars[..start]
                .iter()
                .rposition(|ch| *ch == '\n')
                .map_or(0, |index| index + 1);
            if chars[line_start..start].iter().any(|ch| !ch.is_whitespace()) {
                return None;
            }
            AutocompleteKind::Command
        }
        _ => return None,
    };
    let mut end = cursor;
    while end < chars.len() && !chars[end].is_whitespace() {
        end += 1;
    }
    let query = chars[start + 1..cursor].iter().collect();
    Some(AutocompleteToken {
        kind,
        start,
        end,
        query,
    })
}

fn token_signature(peer: i64, text: &str, token: &AutocompleteToken) -> String {
    format!("{peer}:{}:{}:{}", token.start, token.end, text)
}

fn synthetic_suggestions(kind: AutocompleteKind, query: &str) -> Vec<Suggestion> {
    let candidates: &[(&str, &str, &str)] = match kind {
        AutocompleteKind::Mention => &[
            ("@equipe_conteudo", "Equipe do projeto", "@equipe_conteudo"),
            ("@equipe_design", "Equipe do projeto", "@equipe_design"),
            ("@equipe_produto", "Equipe do projeto", "@equipe_produto"),
        ],
        AutocompleteKind::Hashtag => &[
            ("#design", "Usada nesta conversa", "#design"),
            ("#lancamento", "Usada nesta conversa", "#lancamento"),
            ("#revisao", "Usada nesta conversa", "#revisao"),
        ],
        AutocompleteKind::Emoji => &[
            ("🎉", ":tada:", "🎉"),
            ("✨", ":sparkles:", "✨"),
            ("👍", ":thumbsup:", "👍"),
        ],
        AutocompleteKind::Command => &[
            ("/ajuda", "Ajuda do bot", "/ajuda"),
            ("/iniciar", "Iniciar conversa", "/iniciar"),
            ("/status", "Ver status", "/status"),
        ],
    };
    let needle = query.to_lowercase();
    candidates
        .iter()
        .filter(|(_, _, insertion)| {
            insertion
                .trim_start_matches(|ch| matches!(ch, '@' | '#' | '/'))
                .to_lowercase()
                .starts_with(&needle)
        })
        .map(|(label, detail, insertion)| Suggestion {
            label: (*label).to_owned(),
            detail: (*detail).to_owned(),
            insertion: (*insertion).to_owned(),
        })
        .collect()
}

fn add_candidate(
    suggestions: &mut Vec<Suggestion>,
    seen: &mut HashSet<String>,
    label: String,
    detail: String,
    insertion: String,
) {
    if !label.is_empty() && seen.insert(label.to_lowercase()) {
        suggestions.push(Suggestion {
            label,
            detail,
            insertion,
        });
    }
}

fn autocomplete_sources(
    peer: i64,
    dialogs: &[DialogRow],
    history: &[MessageRow],
    group_members: &HashMap<i64, Vec<online::GroupMember>>,
    bot_commands: &HashMap<i64, Vec<(String, String)>>,
    fixture: bool,
) -> HashMap<AutocompleteKind, Vec<Suggestion>> {
    let mut sources = HashMap::new();
    let mut seen = HashSet::new();
    let mut mentions = Vec::new();
    if let Some(members) = group_members.get(&peer) {
        for member in members {
            let name = member.name.trim();
            let detail = if !member.rank.is_empty() {
                member.rank.clone()
            } else if member.creator {
                "Criador do grupo".to_owned()
            } else if member.administrator {
                "Administrador".to_owned()
            } else {
                "Membro do grupo".to_owned()
            };
            add_candidate(
                &mut mentions,
                &mut seen,
                format!("@{name}"),
                detail,
                format!("@{name}"),
            );
        }
    }
    for dialog in dialogs.iter().filter(|dialog| dialog.contact && dialog.kind == "user") {
        let name = dialog_title(dialog);
        add_candidate(
            &mut mentions,
            &mut seen,
            format!("@{name}"),
            "Contato".to_owned(),
            format!("@{name}"),
        );
    }
    let mut senders = BTreeSet::new();
    for row in history {
        if !row.sender_name.is_empty() && row.sender_name != "Você" {
            senders.insert(row.sender_name.clone());
        }
    }
    for name in senders {
        add_candidate(
            &mut mentions,
            &mut seen,
            format!("@{name}"),
            "Mencionado nesta conversa".to_owned(),
            format!("@{name}"),
        );
    }
    if fixture {
        mentions = synthetic_suggestions(AutocompleteKind::Mention, "");
    }
    sources.insert(AutocompleteKind::Mention, mentions);

    let mut hashtags = Vec::new();
    seen.clear();
    for row in history {
        for word in row.text.split_whitespace() {
            let word = word.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '#' && ch != '_');
            if let Some(tag) = word.strip_prefix('#')
                && !tag.is_empty()
            {
                let label = format!("#{tag}");
                add_candidate(
                    &mut hashtags,
                    &mut seen,
                    label.clone(),
                    "Usada nesta conversa".to_owned(),
                    label,
                );
            }
        }
    }
    if fixture {
        hashtags = synthetic_suggestions(AutocompleteKind::Hashtag, "");
    }
    sources.insert(AutocompleteKind::Hashtag, hashtags);

    let aliases = [
        ("smile", "😊"),
        ("smiley", "😃"),
        ("heart", "❤️"),
        ("fire", "🔥"),
        ("tada", "🎉"),
        ("thumbsup", "👍"),
        ("wave", "👋"),
        ("thinking", "🤔"),
        ("rocket", "🚀"),
        ("sparkles", "✨"),
    ];
    let emojis = aliases
        .into_iter()
        .map(|(name, emoji)| Suggestion {
            label: emoji.to_owned(),
            detail: format!(":{name}:"),
            insertion: emoji.to_owned(),
        })
        .collect();
    sources.insert(AutocompleteKind::Emoji, emojis);

    let commands = bot_commands
        .get(&peer)
        .into_iter()
        .flatten()
        .map(|(command, description)| Suggestion {
            label: command.clone(),
            detail: description.clone(),
            insertion: command.clone(),
        })
        .collect::<Vec<_>>();
    let commands = if fixture {
        synthetic_suggestions(AutocompleteKind::Command, "")
    } else {
        commands
    };
    sources.insert(AutocompleteKind::Command, commands);
    sources
}

fn matching_suggestions(
    sources: &HashMap<AutocompleteKind, Vec<Suggestion>>,
    token: &AutocompleteToken,
) -> Vec<Suggestion> {
    let query = token.query.to_lowercase();
    sources
        .get(&token.kind)
        .into_iter()
        .flatten()
        .filter(|suggestion| {
            let value = match token.kind {
                AutocompleteKind::Mention => suggestion.label.strip_prefix('@').unwrap_or(&suggestion.label).to_owned(),
                AutocompleteKind::Hashtag => suggestion.label.strip_prefix('#').unwrap_or(&suggestion.label).to_owned(),
                AutocompleteKind::Emoji => suggestion.detail.trim_matches(':').to_owned(),
                AutocompleteKind::Command => suggestion.label.strip_prefix('/').unwrap_or(&suggestion.label).to_owned(),
            };
            value.to_lowercase().starts_with(&query)
        })
        .take(6)
        .cloned()
        .collect()
}

impl MessageStash {
    fn has_content(&self) -> bool {
        self.draft.has_content() || self.composing.is_some() || !self.attachments.is_empty()
    }
}

/// A sticker set shown as one titled section of the picker's sticker grid.
#[derive(Clone)]
struct PickerStickerSet {
    /// `None` for the server-side recent stickers ("Usados recentemente").
    title: Option<String>,
    items: Vec<Arc<actions::ComposerMedia>>,
}

struct PickerState {
    tab: PickerTab,
    query: String,
    category: usize,
    media: HashMap<PickerTab, Vec<Arc<actions::ComposerMedia>>>,
    loaded: HashSet<PickerTab>,
    pending: HashSet<PickerTab>,
    thumbnails: HashMap<i64, TextureHandle>,
    pending_thumbnails: HashSet<i64>,
    error: Option<String>,
    fixture_stickers: Vec<TextureHandle>,
    fixture_gif: Option<TextureHandle>,
    sticker_sets: Option<Vec<PickerStickerSet>>,
    sets_pending: bool,
    tone_row_open: bool,
}

impl PickerState {
    fn new(ctx: &egui::Context) -> Self {
        Self {
            tab: PickerTab::Emoji,
            query: String::new(),
            category: 0,
            media: HashMap::new(),
            loaded: HashSet::new(),
            pending: HashSet::new(),
            thumbnails: HashMap::new(),
            pending_thumbnails: HashSet::new(),
            error: None,
            fixture_stickers: [
                fixture_texture(ctx, "sticker sol", PICKER_STICKER),
                fixture_texture(ctx, "sticker pêssego", PICKER_STICKER_PEACH),
                fixture_texture(ctx, "sticker céu", PICKER_STICKER_SKY),
            ]
            .into_iter()
            .flatten()
            .collect(),
            fixture_gif: fixture_gif_texture(ctx),
            sticker_sets: None,
            sets_pending: false,
            tone_row_open: false,
        }
    }

    fn select_tab(&mut self, tab: PickerTab, connected: bool, request: &mpsc::Sender<Request>) {
        self.tab = tab;
        self.query.clear();
        self.error = None;
        if !connected || !tab.is_remote() {
            return;
        }
        if tab == PickerTab::Stickers {
            if self.sticker_sets.is_some() || self.sets_pending {
                return;
            }
            if request.send(Request::PickerStickerSets).is_ok() {
                self.sets_pending = true;
            } else {
                self.error = Some("Não foi possível carregar a coleção.".into());
            }
            return;
        }
        if self.loaded.contains(&tab) || !self.pending.insert(tab) {
            return;
        }
        if request.send(Request::PickerMedia(tab)).is_err() {
            self.pending.remove(&tab);
            self.error = Some("Não foi possível carregar a coleção.".into());
        }
    }

    fn open(&mut self, connected: bool, request: &mpsc::Sender<Request>) {
        if connected && self.tab.is_remote() && !self.loaded.contains(&self.tab) {
            self.select_tab(self.tab, connected, request);
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        request: &mpsc::Sender<Request>,
        connected: bool,
        send_as_id: Option<i64>,
        sending: &mut Option<i64>,
        peer: i64,
        composing: Option<(i32, bool)>,
        draft: &mut ComposerDraft,
        refocus_editor: &mut bool,
        emoji_recents: &mut Vec<String>,
        emoji_skin_tone: &mut u8,
    ) {
        // `st::emojiPanWidth` / `st::defaultEmojiPan` (chat_helpers.style).
        ui.set_min_width(PICKER_WIDTH);
        ui.set_max_width(PICKER_WIDTH);
        ui.set_max_height(PICKER_MAX_HEIGHT);
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        self.show_tab_bar(ui, connected, request);
        let hint = match self.tab {
            PickerTab::Emoji => "Buscar emoji",
            PickerTab::Stickers => "Buscar stickers",
            PickerTab::Gifs => "Buscar GIFs salvos",
        };
        let tone_selector = self.tab == PickerTab::Emoji;
        let search_width = ui.available_width() - if tone_selector { 32.0 } else { 0.0 };
        ui.horizontal(|ui| {
            let theme = crate::theme::current(ui.ctx());
            // `st::defaultTabbedSearch` height 33 and `st::dialogsFilter` radius 18.
            egui::Frame::new()
                .fill(theme.colors.filter_input_inactive_bg)
                .corner_radius(18.0)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.style_mut().visuals.extreme_bg_color = Color32::TRANSPARENT;
                    ui.add_sized(
                        [search_width - 16.0, 29.0],
                        egui::TextEdit::singleline(&mut self.query).hint_text(hint),
                    );
                });
            if tone_selector {
                self.show_tone_selector(ui, emoji_skin_tone);
            }
        });
        if tone_selector && self.tone_row_open {
            self.show_tone_row(ui, emoji_skin_tone);
        }

        let query = self.query.trim().to_lowercase();
        match self.tab {
            PickerTab::Emoji => {
                ui.horizontal(|ui| {
                    for (index, (name, icon, _)) in EMOJI_CATEGORIES.iter().enumerate() {
                        let selected = query.is_empty() && self.category == index;
                        let response = ui
                            .add_sized(
                                [28.0, 27.0],
                                egui::Button::new(*icon).fill(if selected {
                                    crate::theme::current(ui.ctx()).colors.dialogs_bg_active
                                } else {
                                    Color32::TRANSPARENT
                                }),
                            )
                            .on_hover_text(*name);
                        if response.clicked() {
                            self.category = index;
                        }
                    }
                });
                let matches: Vec<String> = if query.is_empty() {
                    if self.category == 0 {
                        // The "Recentes" category shows the persisted recents.
                        emoji_recents.clone()
                    } else {
                        EMOJI_CATEGORIES[self.category.min(EMOJI_CATEGORIES.len() - 1)]
                            .2
                            .iter()
                            .map(|(emoji, _)| tone_applied(emoji, *emoji_skin_tone))
                            .collect()
                    }
                } else {
                    EMOJI_CATEGORIES
                        .iter()
                        .flat_map(|(_, _, emojis)| emojis.iter().copied())
                        .filter(|(emoji, keywords)| {
                            emoji.contains(&query) || keywords.contains(&query)
                        })
                        .map(|(emoji, _)| tone_applied(emoji, *emoji_skin_tone))
                        .collect()
                };
                let mut picked = None;
                egui::ScrollArea::vertical()
                    .max_height(PICKER_GRID_MAX_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new(("composer-picker-emoji-grid", self.category))
                            .num_columns(8)
                            .spacing(vec2(2.0, 2.0))
                            .show(ui, |ui| {
                                for (index, emoji) in matches.iter().enumerate() {
                                    if ui
                                        .add_sized(
                                            [39.0, 35.0],
                                            egui::Button::new(
                                                egui::RichText::new(emoji).size(21.0),
                                            )
                                            .corner_radius(7.0),
                                        )
                                        .clicked()
                                    {
                                        picked = Some(emoji.clone());
                                    }
                                    if (index + 1) % 8 == 0 {
                                        ui.end_row();
                                    }
                                }
                            });
                    });
                if let Some(emoji) = picked {
                    emoji_recents.retain(|used| used != &emoji);
                    emoji_recents.insert(0, emoji.clone());
                    emoji_recents.truncate(EMOJI_RECENTS_CAP);
                    draft.insert_at_selection(&emoji);
                    *refocus_editor = true;
                    ui.close();
                }
                if matches.is_empty() {
                    ui.label(
                        egui::RichText::new(if self.category == 0 {
                            "Nenhum emoji usado ainda"
                        } else {
                            "Nenhum emoji encontrado"
                        })
                        .small()
                        .color(crate::theme::current(ui.ctx()).colors.dialogs_text_fg),
                    );
                }
            }
            tab @ (PickerTab::Stickers | PickerTab::Gifs) => {
                let title = if tab == PickerTab::Stickers {
                    "Prévia local · conecte para enviar stickers"
                } else {
                    "Prévia local · conecte para enviar GIFs"
                };
                if !connected {
                    ui.label(
                        egui::RichText::new(title)
                            .small()
                            .color(crate::theme::current(ui.ctx()).colors.dialogs_text_fg),
                    );
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let fixtures: Vec<(Option<TextureHandle>, String, &str)> =
                                    if tab == PickerTab::Stickers {
                                        self.fixture_stickers
                                            .iter()
                                            .cloned()
                                            .enumerate()
                                            .map(|(index, texture)| {
                                                (
                                                    Some(texture),
                                                    ["Sol", "Pêssego", "Céu"][index].to_owned(),
                                                    "✨",
                                                )
                                            })
                                            .collect()
                                    } else {
                                        vec![(
                                            self.fixture_gif.clone(),
                                            "GIF de exemplo".to_owned(),
                                            "GIF",
                                        )]
                                    };
                                let mut found = false;
                                for (texture, label, placeholder) in fixtures {
                                    if !query.is_empty() && !label.to_lowercase().contains(&query) {
                                        continue;
                                    }
                                    found = true;
                                    picker_tile(
                                        ui,
                                        texture.as_ref(),
                                        placeholder,
                                        false,
                                        58.0,
                                        Some(&label),
                                    );
                                }
                                if !found {
                                    ui.label("Nenhum resultado");
                                }
                            });
                        });
                } else if self.pending.contains(&tab)
                    || (tab == PickerTab::Stickers && self.sets_pending)
                {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Carregando coleção…");
                    });
                } else if let Some(error) = &self.error {
                    ui.label(error);
                } else if tab == PickerTab::Stickers {
                    // Grouped under one titled section per installed set.
                    let sets = self.sticker_sets.clone().unwrap_or_default();
                    if sets.is_empty() {
                        ui.label("Nenhum sticker salvo");
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(PICKER_GRID_MAX_HEIGHT)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for set in &sets {
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(
                                            set.title.as_deref().unwrap_or("Usados recentemente"),
                                        )
                                        .small()
                                        .color(
                                            crate::theme::current(ui.ctx()).colors.dialogs_text_fg,
                                        ),
                                    );
                                    let assets = set.items.clone();
                                    self.media_tiles(
                                        ui,
                                        request,
                                        &assets,
                                        tab,
                                        connected,
                                        send_as_id,
                                        sending,
                                        peer,
                                        composing,
                                    );
                                }
                            });
                    }
                } else {
                    if query.is_empty() {
                        ui.label(
                            egui::RichText::new("GIFs salvos")
                                .small()
                                .color(crate::theme::current(ui.ctx()).colors.dialogs_text_fg),
                        );
                    }
                    let assets = self.media.get(&tab).cloned().unwrap_or_default();
                    let matching: Vec<_> = assets
                        .iter()
                        .enumerate()
                        .filter(|(index, asset)| {
                            query.is_empty()
                                || asset.label.to_lowercase().contains(&query)
                                || (tab == PickerTab::Gifs
                                    && (query == "gif" || query == format!("gif {}", index + 1)))
                        })
                        .map(|(_, asset)| asset.clone())
                        .collect();
                    if matching.is_empty() {
                        ui.label(if query.is_empty() {
                            "Nenhum GIF salvo"
                        } else {
                            "Nenhum resultado"
                        });
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(PICKER_GRID_MAX_HEIGHT)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.media_tiles(
                                    ui,
                                    request,
                                    &matching,
                                    tab,
                                    connected,
                                    send_as_id,
                                    sending,
                                    peer,
                                    composing,
                                );
                            });
                    }
                }
                if !query.is_empty() && tab == PickerTab::Gifs && connected {
                    ui.label(
                        egui::RichText::new("Busca local nos GIFs salvos")
                            .small()
                            .color(crate::theme::current(ui.ctx()).colors.dialogs_text_fg),
                    );
                }
            }
        }
    }

    /// The sticker/GIF tile grid with its click-to-send handling. Tiles are
    /// caption-free like tdesktop's panel; the label shows on hover.
    #[allow(clippy::too_many_arguments)]
    fn media_tiles(
        &mut self,
        ui: &mut Ui,
        request: &mpsc::Sender<Request>,
        assets: &[Arc<actions::ComposerMedia>],
        tab: PickerTab,
        connected: bool,
        send_as_id: Option<i64>,
        sending: &mut Option<i64>,
        peer: i64,
        composing: Option<(i32, bool)>,
    ) {
        ui.horizontal_wrapped(|ui| {
            for (index, asset) in assets.iter().enumerate() {
                let texture = self.thumbnails.get(&asset.id).cloned();
                if texture.is_none()
                    && self.pending_thumbnails.insert(asset.id)
                    && request.send(Request::PickerThumbnail(asset.clone())).is_err()
                {
                    self.pending_thumbnails.remove(&asset.id);
                }
                let label = if asset.label.is_empty() {
                    format!("{} {}", tab.label(), index + 1)
                } else {
                    asset.label.clone()
                };
                let response = picker_tile(
                    ui,
                    texture.as_ref(),
                    if tab == PickerTab::Stickers { "✨" } else { "GIF" },
                    connected
                        && *sending != Some(peer)
                        && composing.is_none_or(|(_, editing)| !editing),
                    PICKER_TILE_SIZE,
                    None,
                )
                .on_hover_text(&label);
                if response.clicked() {
                    let reply = composing
                        .map(|(id, editing)| (!editing).then_some(id))
                        .flatten();
                    if request
                        .send(Request::SendPickerMedia {
                            peer,
                            reply,
                            media: asset.clone(),
                            send_as_id,
                        })
                        .is_ok()
                    {
                        *sending = Some(peer);
                        ui.close();
                    }
                }
            }
        });
    }

    /// tdesktop's `defaultTabsSlider`: even segments with the accent underline
    /// under the active tab, instead of selectable-label chips.
    fn show_tab_bar(&mut self, ui: &mut Ui, connected: bool, request: &mpsc::Sender<Request>) {
        let theme = crate::theme::current(ui.ctx());
        let (bar, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 33.0), egui::Sense::hover());
        let segment = bar.width() / 3.0;
        for (index, tab) in [PickerTab::Emoji, PickerTab::Stickers, PickerTab::Gifs]
            .into_iter()
            .enumerate()
        {
            let rect = Rect::from_min_size(
                bar.left_top() + vec2(segment * index as f32, 0.0),
                vec2(segment, bar.height()),
            );
            let selected = self.tab == tab;
            let response =
                ui.interact(rect, ui.make_persistent_id(("composer-picker-tab", tab)), egui::Sense::click());
            if response.clicked() {
                self.select_tab(tab, connected, request);
            }
            let hovered = response.hovered() && !selected;
            if hovered {
                ui.painter().rect_filled(
                    rect.shrink2(vec2(6.0, 5.0)),
                    6.0,
                    theme.colors.dialogs_bg_over,
                );
            }
            let icon = match tab {
                PickerTab::Emoji => Icon::Emoji,
                PickerTab::Stickers => Icon::Sticker,
                PickerTab::Gifs => Icon::Gif,
            };
            let color = if selected {
                theme.colors.window_active_text_fg
            } else if hovered {
                theme.colors.menu_icon_fg_over
            } else {
                theme.colors.menu_icon_fg
            };
            crate::icons::draw(
                ui.painter(),
                Pos2::new(rect.center().x, rect.center().y - 2.0),
                icon,
                24.0,
                color,
            );
            if selected {
                ui.painter().rect_filled(
                    Rect::from_center_size(
                        Pos2::new(rect.center().x, rect.bottom() - 3.0),
                        vec2(30.0, 3.0),
                    ),
                    2.0,
                    theme.colors.slider_bg_active,
                );
            }
        }
    }

    /// Tone circle at the search row's right; clicking expands the tone row.
    fn show_tone_selector(&mut self, ui: &mut Ui, emoji_skin_tone: &u8) {
        let theme = crate::theme::current(ui.ctx());
        let tone = *emoji_skin_tone;
        let (rect, response) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::click());
        let fill = if tone == 0 || tone as usize > theme.colors.emoji_skin_tones.len() {
            theme.colors.emoji_tone_default
        } else {
            theme.colors.emoji_skin_tones[tone as usize - 1]
        };
        ui.painter().circle_filled(rect.center(), 10.0, fill);
        if self.tone_row_open || tone != 0 {
            ui.painter().circle_stroke(
                rect.center(),
                12.0,
                egui::Stroke::new(1.5, theme.colors.window_active_text_fg),
            );
        }
        if response.clicked() {
            self.tone_row_open = !self.tone_row_open;
        }
        response.on_hover_text("Tom de pele");
    }

    /// The expanded tone row: default swatch plus the five Unicode tones.
    fn show_tone_row(&mut self, ui: &mut Ui, emoji_skin_tone: &mut u8) {
        let theme = crate::theme::current(ui.ctx());
        ui.horizontal(|ui| {
            let mut chosen = None;
            for (index, fill) in std::iter::once(theme.colors.emoji_tone_default)
                .chain(theme.colors.emoji_skin_tones)
                .enumerate()
            {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::click());
                ui.painter().circle_filled(rect.center(), 11.0, fill);
                if *emoji_skin_tone as usize == index {
                    ui.painter().circle_stroke(
                        rect.center(),
                        12.0,
                        egui::Stroke::new(1.5, theme.colors.window_active_text_fg),
                    );
                }
                if response.clicked() {
                    chosen = Some(index as u8);
                }
            }
            if let Some(index) = chosen {
                *emoji_skin_tone = index;
            }
        });
    }
}

pub struct CacheChat {
    window_position_checked: bool,
    theme: Option<crate::theme::Watcher>,
    request: mpsc::Sender<Request>,
    updates: mpsc::Receiver<Update>,
    dialogs: Vec<DialogRow>,
    dialog_typing: HashMap<i64, Vec<DialogTyping>>,
    filtered: Vec<usize>,
    search: String,
    contacts: Vec<actions::Contact>,
    contacts_search: String,
    contacts_open: bool,
    contacts_loading: bool,
    contacts_request_sent: bool,
    contacts_loaded: bool,
    contacts_error: Option<String>,
    chat_filter: ChatListFilter,
    window_title: Option<String>,
    folders: Vec<Folder>,
    active_folder: Option<i32>,
    folder_editor: Option<FolderEditor>,
    folder_save_pending: bool,
    folder_editor_fixture: bool,
    archived: bool,
    peer: Option<i64>,
    peer_info: HashMap<i64, online::PeerInfo>,
    peer_info_requested: HashSet<i64>,
    peer_info_errors: HashMap<i64, String>,
    info_media_tab: SharedMediaTab,
    shared_media_pending: HashMap<(i64, SharedMediaTab), u64>,
    shared_media: HashMap<(i64, SharedMediaTab), Result<Vec<MessageRow>, String>>,
    shared_media_sequence: u64,
    group_members: HashMap<i64, Vec<online::GroupMember>>,
    group_members_requested: HashSet<i64>,
    group_members_errors: HashMap<i64, String>,
    send_as_identities: HashMap<i64, Vec<online::SendAsIdentity>>,
    send_as_requested: HashSet<i64>,
    send_as_errors: HashMap<i64, String>,
    send_as_selection: HashMap<i64, i64>,
    send_as_fixture: bool,
    send_as_media_fixture: bool,
    send_as_fixture_popup_pending: bool,
    poll_composer_fixture: bool,
    scheduled_message_fixture: bool,
    schedule_dialog: Option<ScheduleDialog>,
    /// The chat's pending scheduled messages, when fetched (`None` = not yet).
    scheduled: Option<Result<Vec<MessageRow>, String>>,
    scheduled_window_open: bool,
    confirm_cancel_schedule: Option<(i64, i32)>,
    bot_commands: HashMap<i64, Vec<(String, String)>>,
    bot_commands_requested: HashSet<i64>,
    bot_commands_errors: HashMap<i64, String>,
    autocomplete_index: usize,
    autocomplete_dismissed: Option<String>,
    autocomplete_fixture: bool,
    read_state_menu_fixture: bool,
    chat_context_actions_fixture: bool,
    message_context_menu_fixture: bool,
    reaction_picker_fixture: bool,
    chat_confirmation_fixture: bool,
    chat_context_menu_preview_pending: bool,
    composer_focus_pending: bool,
    member_search: String,
    revision: u64,
    history: Vec<MessageRow>,
    layout: Vec<Bubble>,
    offsets: Vec<f32>,
    layout_width: f32,
    layout_unread_index: Option<usize>,
    /// The search highlight the bubble layout was built with; a change
    /// re-measures the history.
    layout_search: Option<SearchHighlight>,
    layout_scale: f32,
    layout_theme: Option<crate::theme::Theme>,
    layout_message_text_size: crate::layout::MessageTextSize,
    layout_large_emoji: bool,
    reply_highlight: Option<(MediaKey, Instant)>,
    pending_jump: Option<MediaKey>,
    scroll_to_message: Option<MediaKey>,
    pinned: Pinned,
    /// Set while the chat shows a channel post's discussion: the original
    /// post pinned at the top of the history, tdesktop-style.
    discussion_header: Option<DiscussionHeader>,
    revealed_spoilers: HashSet<MediaKey>,
    at_bottom: bool,
    force_latest: bool,
    history_established: bool,
    history_latest_id: Option<i32>,
    new_message_count: usize,
    new_message_ids: HashSet<i32>,
    pending: bool,
    more: bool,
    prepend: usize,
    previous_top: f32,
    fixture_arrivals: VecDeque<(Duration, MessageRow)>,
    fixture_started: Option<Instant>,
    pictures: Pictures,
    local_cache_root: Option<PathBuf>,
    avatars: HashMap<(i64, i64), Option<TextureHandle>>,
    avatar_order: VecDeque<(i64, i64)>,
    pending_avatars: std::collections::HashSet<(i64, i64)>,
    error: Option<String>,
    locked: bool,
    passcode_enabled: bool,
    unlock_available: bool,
    passcode_input: String,
    passcode_form: Option<PasscodeForm>,
    passcode_current: PasscodeSecret,
    passcode_new: PasscodeSecret,
    passcode_confirmation: PasscodeSecret,
    passcode_management_busy: bool,
    passcode_management_status: Option<(String, bool)>,
    passcode_error: Option<String>,
    passcode_busy: bool,
    passcode_lock_fixture: bool,
    passcode_autolock_fixture: bool,
    passcode_settings_fixture: bool,
    last_user_activity: Instant,
    drawer_open: bool,
    about_open: bool,
    about_fixture: bool,
    settings_open: bool,
    settings_search: String,
    settings_account: bool,
    settings_general: bool,
    settings_data_storage: bool,
    settings_security: bool,
    blocked_users: Vec<online::BlockedUser>,
    blocked_users_loading: bool,
    blocked_users_loaded: bool,
    blocked_users_request_sent: bool,
    blocked_users_error: Option<String>,
    blocked_users_fixture: bool,
    confirm_unblock_user: Option<online::BlockedUser>,
    unblock_user_pending: Option<i64>,
    /// The open Privacy & Security sub-window, if any.
    privacy_pane: Option<PrivacyPane>,
    /// The four editable privacy rules, keyed like `PrivacyPane::key`.
    privacy_rules: HashMap<privacy::PrivacyKey, privacy::PrivacySetting>,
    /// Rule keys whose getPrivacy is still in flight.
    privacy_rules_pending: Vec<privacy::PrivacyKey>,
    privacy_rules_error: Option<String>,
    privacy_saving: bool,
    privacy_sessions: Vec<privacy::SessionRow>,
    privacy_sessions_loading: bool,
    privacy_sessions_requested: bool,
    privacy_sessions_error: Option<String>,
    privacy_cloud_password: Option<privacy::CloudPasswordStatus>,
    privacy_cloud_password_loading: bool,
    privacy_cloud_password_requested: bool,
    privacy_cloud_password_error: Option<String>,
    privacy_fixture: bool,
    privacy_editor_fixture: bool,
    settings_proxy: bool,
    settings_notifications: bool,
    my_account_fixture: bool,
    my_account: Option<AccountProfile>,
    my_account_requested: bool,
    my_account_error: Option<String>,
    notification_preferences: NotificationPreferences,
    notifications_fixture: bool,
    info_notifications_fixture: bool,
    info_presence_fixture: bool,
    chat_header_fixture: bool,
    shared_media_fixture: bool,
    proxy_entries: Vec<ProxyConfig>,
    active_proxy: Option<usize>,
    proxy_add_open: bool,
    proxy_draft_kind: String,
    proxy_draft_host: String,
    proxy_draft_port: String,
    proxy_draft_username: String,
    proxy_draft_password: String,
    proxy_validation_error: Option<String>,
    proxy_message: Option<(String, bool)>,
    proxy_apply_pending: bool,
    proxy_pending_selection: Option<Option<usize>>,
    proxy_pending_remove: Option<usize>,
    proxy_settings_fixture: bool,
    settings_shortcuts: bool,
    /// tdesktop-style section list; sections slide over it in the same modal.
    settings_home: bool,
    settings_language: bool,
    settings_advanced: bool,
    autostart: bool,
    shortcut_bindings: BTreeMap<crate::shortcuts::ShortcutAction, crate::shortcuts::ShortcutBinding>,
    shortcut_capture: Option<crate::shortcuts::ShortcutAction>,
    shortcut_conflict: Option<String>,
    cache_only: bool,
    media_cache_size: Option<u64>,
    media_cache_loading: bool,
    media_cache_clearing: bool,
    confirm_clear_cache: bool,
    message_text_size: crate::layout::MessageTextSize,
    auto_lock_duration: crate::layout::AutoLockDuration,
    interface_scale: u32,
    interface_scale_preference: Option<u32>,
    large_emoji: bool,
    confirm_logout: bool,
    signing_out: bool,
    wallpaper: Option<TextureHandle>,
    wallpaper_pattern: bool,
    wallpaper_index: u8,
    wallpaper_menu_open: bool,
    live: bool,
    info_open: bool,
    shortcuts_open: bool,
    chat_menu_open: bool,
    info_menu_open: bool,
    connected: bool,
    connection_activity: Option<ConnectionActivity>,
    drafts: HashMap<i64, ComposerDraft>,
    draft_stashes: HashMap<i64, MessageStash>,
    composing: Option<(i32, bool)>,
    editing_draft: ComposerDraft,
    closed_edit_drafts: HashMap<i64, ComposerDraft>,
    sending: Option<i64>,
    /// Sends the session refused, kept per peer for the failed "!" retry
    /// click, as tdesktop keeps failed messages until retried or deleted.
    failed_sends: HashMap<i64, FailedSend>,
    poll_composer: Option<PollComposer>,
    sending_closed_edit_draft: Option<i64>,
    voice: Option<VoiceDraft>,
    voice_sequence: u64,
    attachments: HashMap<i64, Vec<PathBuf>>,
    /// Per-file captions, parallel to the peer's `attachments` queue.
    attachment_captions: HashMap<i64, Vec<String>>,
    attachment_options: HashMap<i64, AttachmentOptions>,
    attachment_thumbnails: HashMap<PathBuf, Option<TextureHandle>>,
    picker: PickerState,
    emoji_recents: Vec<String>,
    emoji_skin_tone: u8,
    picker_fixture_popup: bool,
    media_viewer: Option<MediaKey>,
    media_viewer_transform: MediaViewerTransform,
    profile_photo_viewer: Option<(String, TextureHandle)>,
    confirm_delete: Option<ConfirmDelete>,
    confirm_chat_action: Option<ChatActionConfirmation>,
    confirm_chat_action_pending: bool,
    forward: Option<(i64, Vec<i32>)>,
    forward_query: String,
    forward_target: Option<i64>,
    forward_hide_sender: bool,
    selection: BTreeSet<i32>,
    /// Last plainly selected message; shift-click extends its range.
    selection_anchor: Option<i32>,
    photo_reactions: HashMap<i64, Vec<String>>,
    pending_photo_reactions: HashSet<i64>,
    exporting_photo: bool,
    download_progress: HashMap<MediaKey, DownloadProgress>,
    notice: Option<(String, Instant)>,
    report: Option<Report>,
    report_flow: u64,
    search_open: bool,
    search_sequence: u64,
    search_pending: bool,
    message_query: String,
    /// Focus the header search field once, when it opens.
    message_search_focus: bool,
    search_results: Vec<MessageRow>,
    /// The active match as (message id, occurrence in it), or none yet.
    search_active: Option<(i32, usize)>,
    /// The query the current `search_results` answer; Enter re-navigates
    /// instead of searching again while it matches the field.
    search_submitted: Option<String>,
    /// The chat-list search expands over the header, like the in-chat one.
    list_search_open: bool,
    list_search_focus: bool,
    global_search_fixture: bool,
    mute_durations_fixture: bool,
    global_search_open: bool,
    global_query: String,
    global_tab: GlobalSearchTab,
    global_sequence: u64,
    global_pending: bool,
    global_due: Option<Instant>,
    global_error: Option<String>,
    global_chats: Vec<GlobalChatResult>,
    global_messages: Vec<GlobalMessageResult>,
    global_total: usize,
    global_focus_requested: bool,
    /// Last global search strings, newest first (tdesktop's recent searches).
    global_recents: Vec<String>,
    recents_loaded: bool,
    #[cfg(target_os = "linux")]
    autoplay: bool,
    #[cfg(target_os = "linux")]
    video_speed: f64,
    #[cfg(target_os = "linux")]
    manual_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    wanted_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    pending_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    failed_clip: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    playing: Option<(MediaKey, crate::chat_playback::Playback)>,
    document_download: Option<(MediaKey, DocumentCancel)>,
    #[cfg(target_os = "linux")]
    audio_speed: f64,
    #[cfg(target_os = "linux")]
    video_muted: bool,
    #[cfg(target_os = "linux")]
    video_volume: f32,
    #[cfg(target_os = "linux")]
    video_fullscreen: Option<MediaKey>,
    #[cfg(target_os = "linux")]
    audio_playing: Option<(MediaKey, crate::chat_playback::Playback)>,
    #[cfg(target_os = "linux")]
    failed_audio: Option<MediaKey>,
    phone_login_stage: Option<PhoneLoginStage>,
    phone_login_fixture: bool,
    phone_country_iso: String,
    phone_country_search: String,
    phone_number: String,
    phone_code: String,
    phone_code_length: Option<usize>,
    phone_password: String,
    phone_password_hint: Option<String>,
    login_request_pending: bool,
    phone_error: Option<String>,
    phone_sent: Option<(String, String)>,
    qr_login_visible: bool,
    qr_login_path: Option<String>,
    qr_login_size: i32,
    qr_login_expires: Option<i64>,
    qr_login_next_poll: Option<Instant>,
    qr_login_error: Option<String>,
    tray_menu_fixture: bool,
    tray_initialized: bool,
    tray: Option<crate::tray::Controller>,
    all_notifications_muted: bool,
    quit_requested: bool,
}

#[derive(Clone, Copy)]
struct MediaViewerTransform {
    key: Option<MediaKey>,
    zoom: f32,
    offset: egui::Vec2,
    /// Local-only quarter turns (0-3) applied to the image, like tdesktop's
    /// lightbox rotate. Not persisted; navigation resets it.
    rotation: u8,
    /// Local-only horizontal mirror of the image.
    flipped: bool,
}

impl Default for MediaViewerTransform {
    fn default() -> Self {
        Self {
            key: None,
            zoom: 1.0,
            offset: egui::Vec2::ZERO,
            rotation: 0,
            flipped: false,
        }
    }
}

impl MediaViewerTransform {
    fn reset(&mut self, key: Option<MediaKey>) {
        self.key = key;
        self.zoom = 1.0;
        self.offset = egui::Vec2::ZERO;
        self.rotation = 0;
        self.flipped = false;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DownloadProgress {
    received: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionActivity {
    Connecting,
    Updating,
}

fn download_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else {
        format!("{:.0} KB", bytes as f64 / KIB as f64)
    }
}

fn draw_download_progress(
    ui: &mut Ui,
    media: Rect,
    received: u64,
    total: Option<u64>,
    cancel: bool,
) -> bool {
    let width = (media.width() - 16.0).max(96.0).min(320.0);
    let rect = Rect::from_min_size(
        pos2(media.right() - width - 8.0, media.top() + 8.0),
        vec2(width, 34.0),
    );
    let label = total.filter(|total| *total > 0).map_or_else(
        || format!("Baixando · {} recebidos", download_size(received)),
        |total| {
            format!(
                "Baixando · {} / {}",
                download_size(received),
                download_size(total)
            )
        },
    );
    let colors = crate::theme::current(ui.ctx()).colors;
    let mut cancel_clicked = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Frame::new()
            .fill(Color32::BLACK.gamma_multiply(0.85))
            .corner_radius(6.0)
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.set_clip_rect(rect);
                ui.horizontal_centered(|ui| {
                    ui.spinner();
                    ui.add(
                        egui::Label::new(egui::RichText::new(label).color(colors.window_fg).small())
                            .truncate(),
                    );
                    if cancel {
                        let (area, _) =
                            ui.allocate_exact_size(vec2(20.0, 18.0), egui::Sense::hover());
                        let response = ui.interact(
                            area,
                            ui.scope_id().with("cancel-download"),
                            egui::Sense::click(),
                        );
                        crate::icons::draw(
                            ui.painter(),
                            area.center(),
                            Icon::Close,
                            14.0,
                            colors.window_fg,
                        );
                        cancel_clicked = response.clicked();
                        response.on_hover_text("Cancelar download");
                    }
                });
                let track = Rect::from_min_max(
                    rect.left_bottom() + vec2(7.0, -3.0),
                    pos2(rect.right() - 7.0, rect.bottom() - 3.0),
                );
                let fraction = total.map_or(0.0, |total| received as f32 / total.max(1) as f32);
                let painter = ui.painter();
                painter.rect_filled(track, 1.0, colors.history_scroll_bar_bg);
                painter.rect_filled(
                    Rect::from_min_max(
                        track.min,
                        pos2(track.left() + track.width() * fraction.min(1.0), track.bottom()),
                    ),
                    1.0,
                    colors.active_line_fg,
                );
            });
    });
    cancel_clicked
}

enum ShortcutCaptureResult {
    NoKey,
    Cancel,
    Bind(crate::shortcuts::ShortcutBinding),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhoneLoginStage {
    EnterPhone,
    NeedsKeys,
    EnterCode,
    EnterPassword,
}

impl CacheChat {
    pub fn new(
        ctx: &egui::Context,
        live: bool,
        dev: bool,
        preferences: crate::layout::Preferences,
        pinned_fixture: bool,
        document_fixture: bool,
        poll_fixture: bool,
        poll_composer_fixture: bool,
        settings_fixture: bool,
        blocked_users_fixture: bool,
        privacy_settings_fixture: bool,
        privacy_editor_fixture: bool,
        autostart_settings_fixture: bool,
        new_messages_fixture: bool,
        history_date_pill_fixture: bool,
        locale_formatting_fixture: bool,
        contacts_fixture: bool,
        global_search_fixture: bool,
        autocomplete_fixture: bool,
        composer_counter_fixture: bool,
        media_fixture: bool,
        shared_media_fixture: bool,
        special_media_fixture: bool,
        mute_durations_fixture: bool,
        audio_fixture: bool,
        sticker_history_fixture: bool,
        folder_unread_fixture: bool,
        folder_editor_fixture: bool,
        read_state_menu_fixture: bool,
        passcode_lock_fixture: bool,
        download_progress_fixture: bool,
        voice_recording_fixture: bool,
        proxy_settings_fixture: bool,
        notifications_fixture: bool,
        info_notifications_fixture: bool,
        info_presence_fixture: bool,
        info_presence_last_seen_fixture: bool,
        typing_preview_fixture: bool,
        reply_preview_fixture: bool,
        viewer_filmstrip_fixture: bool,
        shortcut_editor_fixture: bool,
        passcode_autolock_fixture: bool,
        unread_divider_fixture: bool,
        connection_status_fixture: bool,
        italic_entities_fixture: bool,
        login_fixture: bool,
        login_code_fixture: bool,
        login_password_fixture: bool,
        attachment_queue_fixture: bool,
        chat_context_actions_fixture: bool,
        message_context_menu_fixture: bool,
        reaction_picker_fixture: bool,
        chat_confirmation_fixture: bool,
        history_scrollbar_fixture: bool,
        login_qr_fixture: bool,
        service_messages_fixture: bool,
        service_channel_fixture: bool,
        discussion_header_fixture: bool,
        tray_menu_fixture: bool,
        responsive_columns_fixture: bool,
        send_as_fixture: bool,
        my_account_fixture: bool,
        send_as_media_fixture: bool,
        about_fixture: bool,
        passcode_settings_fixture: bool,
        scheduled_message_fixture: bool,
        chat_header_fixture: bool,
        emoji_picker_fixture: bool,
        sticker_picker_fixture: bool,
        settings_sections_fixture: bool,
        settings_language_fixture: bool,
        selection_mode_fixture: bool,
        send_states_fixture: bool,
        sender_avatars_fixture: bool,
        message_search_fixture: bool,
        album_voice_fixture: bool,
    ) -> Self {
        let mut shortcut_bindings = if shortcut_editor_fixture {
            BTreeMap::new()
        } else {
            preferences.shortcut_bindings.clone()
        };
        if shortcut_editor_fixture {
            shortcut_bindings.insert(
                crate::shortcuts::ShortcutAction::GlobalSearch,
                crate::shortcuts::ShortcutBinding::new("K", true, false, false),
            );
            shortcut_bindings.insert(
                crate::shortcuts::ShortcutAction::ShowContacts,
                crate::shortcuts::ShortcutBinding::new("J", true, false, true),
            );
        }
        let interface_scale_preference = preferences
            .interface_scale
            .filter(|scale| crate::theme::INTERFACE_SCALES.contains(scale));
        let interface_scale = interface_scale_preference
            .unwrap_or_else(|| crate::theme::current(ctx).metrics.interface_scale);
        let auto_lock_duration = if passcode_autolock_fixture {
            crate::layout::AutoLockDuration::FiveMinutes
        } else {
            preferences.auto_lock_duration
        };
        let phone_country_iso = if login_fixture {
            "US"
        } else {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|key| std::env::var(key).ok())
                .as_deref()
                .and_then(crate::countries::from_locale)
                .map_or("US", |country| country.iso)
        }
        .to_owned();
        if let Some(scale) = interface_scale_preference {
            crate::theme::set_user_interface_scale(ctx, scale);
        }
        let synthetic_fixture = pinned_fixture
            || document_fixture
            || poll_fixture
            || poll_composer_fixture
            || settings_fixture
            || blocked_users_fixture
            || privacy_settings_fixture
            || privacy_editor_fixture
            || autostart_settings_fixture
            || new_messages_fixture
            || history_date_pill_fixture
            || locale_formatting_fixture
            || contacts_fixture
            || global_search_fixture
            || autocomplete_fixture
            || composer_counter_fixture
            || media_fixture
            || shared_media_fixture
            || special_media_fixture
            || mute_durations_fixture
            || audio_fixture
            || sticker_history_fixture
            || folder_unread_fixture
            || folder_editor_fixture
            || read_state_menu_fixture
            || chat_context_actions_fixture
            || message_context_menu_fixture
            || reaction_picker_fixture
            || chat_confirmation_fixture
            || blocked_users_fixture
            || passcode_lock_fixture
            || responsive_columns_fixture
            || passcode_settings_fixture
            || download_progress_fixture
            || voice_recording_fixture
            || proxy_settings_fixture
            || notifications_fixture
            || info_notifications_fixture
            || info_presence_fixture
            || typing_preview_fixture
            || reply_preview_fixture
            || viewer_filmstrip_fixture
            || shortcut_editor_fixture
            || passcode_autolock_fixture
            || passcode_settings_fixture
            || connection_status_fixture
            || chat_header_fixture
            || unread_divider_fixture
            || italic_entities_fixture
            || login_fixture
            || attachment_queue_fixture
            || service_messages_fixture
            || discussion_header_fixture
            || tray_menu_fixture
            || history_scrollbar_fixture
            || send_as_fixture
            || my_account_fixture
            || send_as_media_fixture
            || about_fixture
            || scheduled_message_fixture
            || emoji_picker_fixture
            || sticker_picker_fixture
            || folder_editor_fixture
            || settings_sections_fixture
            || settings_language_fixture
            || selection_mode_fixture
            || send_states_fixture
            || sender_avatars_fixture
            || album_voice_fixture;
        let sticker_fixture_without_isolated_home = sticker_history_fixture
            && std::env::var_os("OXIGRAM_HOME").is_none();
        let local_cache_root = if viewer_filmstrip_fixture {
            Some(viewer_filmstrip_cache_root())
        } else if read_state_menu_fixture
            || chat_context_actions_fixture
            || message_context_menu_fixture
            || selection_mode_fixture
            || chat_confirmation_fixture
            || passcode_lock_fixture
            || composer_counter_fixture
            || poll_composer_fixture
            || download_progress_fixture
            || voice_recording_fixture
            || sticker_fixture_without_isolated_home
            || proxy_settings_fixture
            || notifications_fixture
            || info_notifications_fixture
            || info_presence_fixture
            || typing_preview_fixture
            || reply_preview_fixture
            || connection_status_fixture
            || locale_formatting_fixture
            || shortcut_editor_fixture
            || passcode_autolock_fixture
            || passcode_settings_fixture
            || unread_divider_fixture
            || italic_entities_fixture
            || login_fixture
            || attachment_queue_fixture
            || service_messages_fixture
            || discussion_header_fixture
            || history_scrollbar_fixture
            || autostart_settings_fixture
            || privacy_settings_fixture
            || privacy_editor_fixture
            || tray_menu_fixture
            || responsive_columns_fixture
            || send_as_fixture
            || my_account_fixture
            || send_as_media_fixture
            || about_fixture
            || scheduled_message_fixture
            || folder_editor_fixture
            || settings_sections_fixture
            || settings_language_fixture
            || send_states_fixture
            || sender_avatars_fixture
        {
            None
        } else {
            Profile::locate().ok().map(|profile| profile.media)
        };
        let viewer_filmstrip_cache_error = if viewer_filmstrip_fixture {
            local_cache_root
                .as_deref()
                .and_then(|root| seed_viewer_filmstrip_cache(root, -83).err())
                .map(|error| format!("Não foi possível preparar as miniaturas sintéticas: {error}"))
        } else {
            None
        };
        let audio_fixture_error = if audio_fixture {
            if std::env::var_os("OXIGRAM_HOME").is_none() {
                Some("Defina OXIGRAM_HOME isolado para preparar o áudio sintético.".to_owned())
            } else if let Some(root) = &local_cache_root {
                let files = root.join("files");
                std::fs::create_dir_all(&files)
                    .and_then(|()| std::fs::write(files.join("-82_1.wav"), AUDIO_SAMPLE))
                    .and_then(|()| std::fs::write(files.join("-82_2.wav"), AUDIO_SAMPLE))
                    .err()
                    .map(|error| format!("Não foi possível preparar o áudio sintético: {error}"))
            } else {
                Some("Não foi possível localizar o cache sintético do áudio.".to_owned())
            }
        } else {
            None
        };
        // Voice samples for the album/voice fixture, written before the
        // cache root moves into the app.
        let album_voice_files = if album_voice_fixture {
            local_cache_root.as_ref().map(|root| root.join("files"))
        } else {
            None
        };
        let sticker_history_fixture_error = if sticker_history_fixture {
            if sticker_fixture_without_isolated_home {
                Some("Defina OXIGRAM_HOME isolado para preparar o sticker sintético.".to_owned())
            } else if let Some(root) = &local_cache_root {
                let files = root.join("files");
                std::fs::create_dir_all(&files)
                    .and_then(|()| std::fs::write(files.join("-83_1.png"), PICKER_STICKER))
                    .err()
                    .map(|error| format!("Não foi possível preparar o sticker sintético: {error}"))
            } else {
                Some("Não foi possível localizar o cache sintético do sticker.".to_owned())
            }
        } else {
            None
        };
        let notification_preferences = NotificationPreferences {
            enabled: preferences.desktop_notifications,
            show_sender: preferences.notification_sender,
            show_preview: preferences.message_preview,
            include_muted: preferences.include_muted_chats,
        };
        crate::notifications::set_mute_all(preferences.mute_all);
        let (request, updates) = if viewer_filmstrip_fixture {
            viewer_filmstrip_image_worker(
                ctx.clone(),
                local_cache_root
                    .clone()
                    .expect("filmstrip fixture has an isolated cache root"),
            )
        } else if synthetic_fixture {
            let (request, _incoming) = mpsc::channel();
            let (_outgoing, updates) = mpsc::channel();
            (request, updates)
        } else {
            worker(ctx.clone(), live, notification_preferences)
        };
        if !synthetic_fixture {
            let _ = request.send(Request::Dialogs);
        }
        let (proxy_entries, active_proxy) =
            proxy_settings_ui::initial_proxy_settings(&preferences, proxy_settings_fixture);
        let mut app = Self {
            window_position_checked: false,
            theme: dev.then(crate::theme::Watcher::new),
            request,
            updates,
            dialogs: Vec::new(),
            dialog_typing: HashMap::new(),
            filtered: Vec::new(),
            search: String::new(),
            contacts: Vec::new(),
            contacts_search: String::new(),
            contacts_open: false,
            contacts_loading: false,
            contacts_request_sent: false,
            contacts_loaded: false,
            contacts_error: None,
            chat_filter: ChatListFilter::All,
            window_title: None,
            folders: Vec::new(),
            active_folder: None,
            folder_editor: None,
            folder_save_pending: false,
            folder_editor_fixture,
            archived: false,
            peer: None,
            peer_info: HashMap::new(),
            peer_info_requested: HashSet::new(),
            peer_info_errors: HashMap::new(),
            info_media_tab: SharedMediaTab::default(),
            shared_media_pending: HashMap::new(),
            shared_media: HashMap::new(),
            shared_media_sequence: 0,
            group_members: HashMap::new(),
            group_members_requested: HashSet::new(),
            group_members_errors: HashMap::new(),
            send_as_identities: HashMap::new(),
            send_as_requested: HashSet::new(),
            send_as_errors: HashMap::new(),
            send_as_selection: HashMap::new(),
            send_as_fixture,
            send_as_media_fixture,
            send_as_fixture_popup_pending: send_as_fixture,
            poll_composer_fixture,
            scheduled_message_fixture,
            schedule_dialog: None,
            scheduled: None,
            scheduled_window_open: false,
            confirm_cancel_schedule: None,
            bot_commands: HashMap::new(),
            bot_commands_requested: HashSet::new(),
            bot_commands_errors: HashMap::new(),
            autocomplete_index: 0,
            autocomplete_dismissed: None,
            autocomplete_fixture,
            read_state_menu_fixture,
            chat_context_actions_fixture,
            message_context_menu_fixture,
            reaction_picker_fixture,
            chat_confirmation_fixture,
            chat_context_menu_preview_pending: chat_context_actions_fixture,
            composer_focus_pending: autocomplete_fixture || composer_counter_fixture,
            member_search: String::new(),
            revision: 0,
            history: Vec::new(),
            layout: Vec::new(),
            offsets: vec![0.0],
            layout_width: 0.0,
            layout_unread_index: None,
            layout_search: None,
            layout_scale: 0.0,
            layout_theme: None,
            layout_message_text_size: crate::layout::MessageTextSize::Normal,
            layout_large_emoji: false,
            reply_highlight: None,
            pending_jump: None,
            scroll_to_message: None,
            pinned: Pinned::default(),
            discussion_header: None,
            revealed_spoilers: HashSet::new(),
            at_bottom: true,
            force_latest: !(new_messages_fixture || history_date_pill_fixture),
            history_established: false,
            history_latest_id: None,
            new_message_count: 0,
            new_message_ids: HashSet::new(),
            pending: false,
            more: false,
            prepend: 0,
            previous_top: 0.0,
            fixture_arrivals: VecDeque::new(),
            fixture_started: None,
            pictures: Pictures::new(),
            local_cache_root,
            avatars: HashMap::new(),
            avatar_order: VecDeque::new(),
            pending_avatars: Default::default(),
            error: audio_fixture_error
                .or(sticker_history_fixture_error)
                .or(viewer_filmstrip_cache_error),
            locked: passcode_lock_fixture,
            passcode_enabled: passcode_lock_fixture || passcode_autolock_fixture,
            unlock_available: passcode_lock_fixture || passcode_autolock_fixture,
            passcode_input: String::new(),
            passcode_form: passcode_settings_fixture.then_some(PasscodeForm::Enable),
            passcode_current: PasscodeSecret::default(),
            passcode_new: PasscodeSecret::default(),
            passcode_confirmation: PasscodeSecret::default(),
            passcode_management_busy: false,
            passcode_management_status: None,
            passcode_error: passcode_lock_fixture.then(|| "Código incorreto. Tente novamente.".into()),
            passcode_busy: false,
            passcode_lock_fixture,
            passcode_autolock_fixture,
            passcode_settings_fixture,
            last_user_activity: Instant::now(),
            drawer_open: false,
            about_open: about_fixture,
            about_fixture,
            settings_open: settings_fixture
                || blocked_users_fixture
                || privacy_settings_fixture
                || privacy_editor_fixture
                || autostart_settings_fixture
                || proxy_settings_fixture
                || notifications_fixture
                || shortcut_editor_fixture
                || passcode_autolock_fixture
                || my_account_fixture
                || passcode_settings_fixture
                || settings_sections_fixture
                || settings_language_fixture,
            settings_search: String::new(),
            settings_home: settings_sections_fixture,
            settings_account: my_account_fixture,
            settings_general: autostart_settings_fixture,
            settings_data_storage: settings_fixture && !notifications_fixture,
            settings_security: passcode_autolock_fixture
                || passcode_settings_fixture
                || blocked_users_fixture
                || privacy_settings_fixture
                || privacy_editor_fixture,
            blocked_users: if blocked_users_fixture {
                synthetic_blocked_users()
            } else {
                Vec::new()
            },
            blocked_users_loading: false,
            blocked_users_loaded: blocked_users_fixture,
            blocked_users_request_sent: false,
            blocked_users_error: None,
            blocked_users_fixture,
            confirm_unblock_user: None,
            unblock_user_pending: None,
            privacy_pane: privacy_editor_fixture.then_some(PrivacyPane::LastSeen),
            privacy_rules: if privacy_settings_fixture || privacy_editor_fixture {
                synthetic_privacy_settings()
            } else {
                HashMap::new()
            },
            privacy_rules_pending: Vec::new(),
            privacy_rules_error: None,
            privacy_saving: false,
            privacy_sessions: if privacy_settings_fixture || privacy_editor_fixture {
                synthetic_sessions()
            } else {
                Vec::new()
            },
            privacy_sessions_loading: false,
            privacy_sessions_requested: privacy_settings_fixture || privacy_editor_fixture,
            privacy_sessions_error: None,
            privacy_cloud_password: if privacy_settings_fixture || privacy_editor_fixture {
                Some(privacy::CloudPasswordStatus {
                    set: true,
                    hint: Some("the usual".into()),
                    has_recovery: true,
                    pending_reset_date: None,
                })
            } else {
                None
            },
            privacy_cloud_password_loading: false,
            privacy_cloud_password_requested: privacy_settings_fixture || privacy_editor_fixture,
            privacy_cloud_password_error: None,
            privacy_fixture: privacy_settings_fixture || privacy_editor_fixture,
            privacy_editor_fixture,
            settings_proxy: proxy_settings_fixture && !notifications_fixture,
            settings_notifications: notifications_fixture,
            my_account_fixture,
            my_account: my_account_fixture.then(AccountProfile::synthetic),
            my_account_requested: my_account_fixture,
            my_account_error: None,
            notification_preferences,
            notifications_fixture,
            info_notifications_fixture,
            info_presence_fixture,
            chat_header_fixture,
            shared_media_fixture,
            proxy_entries,
            active_proxy,
            proxy_add_open: false,
            proxy_draft_kind: "socks5".into(),
            proxy_draft_host: String::new(),
            proxy_draft_port: String::new(),
            proxy_draft_username: String::new(),
            proxy_draft_password: String::new(),
            proxy_validation_error: None,
            proxy_message: None,
            proxy_apply_pending: false,
            proxy_pending_selection: None,
            proxy_pending_remove: None,
            proxy_settings_fixture,
            settings_shortcuts: shortcut_editor_fixture,
            settings_language: settings_language_fixture,
            settings_advanced: false,
            autostart: !autostart_settings_fixture && preferences.autostart,
            shortcut_bindings,
            shortcut_capture: None,
            shortcut_conflict: None,
            cache_only: !live || synthetic_fixture,
            media_cache_size: (!live || synthetic_fixture).then_some(DEMO_CACHE_SIZE),
            media_cache_loading: false,
            media_cache_clearing: false,
            confirm_clear_cache: false,
            message_text_size: preferences.message_text_size,
            auto_lock_duration,
            interface_scale,
            interface_scale_preference,
            large_emoji: preferences.large_emoji,
            confirm_logout: false,
            signing_out: false,
            wallpaper: Some(appearance::wallpaper_texture(
                ctx,
                preferences.wallpaper_index,
            )),
            wallpaper_pattern: preferences.wallpaper_pattern,
            wallpaper_index: preferences.wallpaper_index,
            wallpaper_menu_open: false,
            live,
            info_open: preferences.info_open
                || info_notifications_fixture
                || info_presence_fixture
                || responsive_columns_fixture,
            shortcuts_open: false,
            chat_menu_open: false,
            info_menu_open: false,
            connected: false,
            connection_activity: if connection_status_fixture {
                Some(ConnectionActivity::Updating)
            } else if live && !synthetic_fixture {
                Some(ConnectionActivity::Connecting)
            } else {
                None
            },
            drafts: HashMap::new(),
            draft_stashes: HashMap::new(),
            composing: None,
            editing_draft: ComposerDraft::default(),
            closed_edit_drafts: HashMap::new(),
            sending: None,
            failed_sends: HashMap::new(),
            poll_composer: None,
            sending_closed_edit_draft: None,
            voice: None,
            voice_sequence: 0,
            attachments: HashMap::new(),
            attachment_captions: HashMap::new(),
            attachment_options: HashMap::new(),
            attachment_thumbnails: HashMap::new(),
            picker: PickerState::new(ctx),
            emoji_recents: preferences.emoji_recents.clone(),
            emoji_skin_tone: preferences.emoji_skin_tone.min(5),
            picker_fixture_popup: false,
            media_viewer: None,
            media_viewer_transform: MediaViewerTransform::default(),
            profile_photo_viewer: None,
            confirm_delete: None,
            confirm_chat_action: chat_confirmation_fixture.then(|| ChatActionConfirmation {
                peer: -901,
                title: "Grupo sintético".into(),
                kind: "group".into(),
                action: ChatListAction::ClearHistory,
            }),
            confirm_chat_action_pending: false,
            forward: None,
            forward_query: String::new(),
            forward_target: None,
            forward_hide_sender: false,
            selection: BTreeSet::new(),
            selection_anchor: None,
            photo_reactions: HashMap::new(),
            pending_photo_reactions: HashSet::new(),
            exporting_photo: false,
            download_progress: HashMap::new(),
            notice: None,
            report: None,
            report_flow: 0,
            search_open: false,
            search_sequence: 0,
            search_pending: false,
            message_query: String::new(),
            message_search_focus: false,
            search_results: Vec::new(),
            search_active: None,
            search_submitted: None,
            list_search_open: false,
            list_search_focus: false,
            global_search_fixture,
            mute_durations_fixture,
            global_search_open: global_search_fixture,
            global_query: if global_search_fixture {
                "reunião".into()
            } else {
                String::new()
            },
            global_tab: if global_search_fixture {
                GlobalSearchTab::Messages
            } else {
                GlobalSearchTab::Chats
            },
            global_sequence: 0,
            global_pending: false,
            global_due: None,
            global_error: None,
            global_chats: Vec::new(),
            global_messages: Vec::new(),
            global_total: 0,
            global_focus_requested: false,
            global_recents: Vec::new(),
            recents_loaded: false,
            #[cfg(target_os = "linux")]
            autoplay: true,
            #[cfg(target_os = "linux")]
            video_speed: 1.0,
            #[cfg(target_os = "linux")]
            manual_clip: None,
            #[cfg(target_os = "linux")]
            wanted_clip: None,
            #[cfg(target_os = "linux")]
            pending_clip: None,
            #[cfg(target_os = "linux")]
            failed_clip: None,
            #[cfg(target_os = "linux")]
            playing: None,
            #[cfg(target_os = "linux")]
            audio_speed: 1.0,
            #[cfg(target_os = "linux")]
            video_muted: false,
            #[cfg(target_os = "linux")]
            video_volume: 1.0,
            #[cfg(target_os = "linux")]
            video_fullscreen: None,
            document_download: None,
            #[cfg(target_os = "linux")]
            audio_playing: None,
            #[cfg(target_os = "linux")]
            failed_audio: None,
            phone_login_stage: if login_qr_fixture {
                None
            } else if login_password_fixture {
                Some(PhoneLoginStage::EnterPassword)
            } else if login_code_fixture {
                Some(PhoneLoginStage::EnterCode)
            } else {
                login_fixture.then_some(PhoneLoginStage::EnterPhone)
            },
            phone_login_fixture: login_fixture,
            phone_country_iso,
            phone_country_search: String::new(),
            phone_number: if login_fixture {
                "202 555 0147".into()
            } else {
                String::new()
            },
            phone_code: if login_code_fixture || login_password_fixture {
                "48391".into()
            } else {
                String::new()
            },
            phone_code_length: (login_code_fixture || login_password_fixture).then_some(5),
            phone_password: if login_password_fixture {
                "sample-password".into()
            } else {
                String::new()
            },
            phone_password_hint: login_password_fixture.then(|| "Sample hint only".into()),
            login_request_pending: false,
            phone_error: None,
            phone_sent: (login_code_fixture || login_password_fixture)
                .then(|| ("+1 202 555 0147".into(), "Telegram".into())),
            qr_login_visible: login_qr_fixture,
            qr_login_path: None,
            qr_login_size: 0,
            qr_login_expires: None,
            qr_login_next_poll: None,
            qr_login_error: None,
            tray_menu_fixture,
            tray_initialized: false,
            tray: None,
            all_notifications_muted: preferences.mute_all,
            quit_requested: false,
        };
        if scheduled_message_fixture {
            let (dialog, history, identities) = send_as_fixture_data();
            let peer = dialog.id;
            let reply = history.last().map(|message| message.id);
            let text = "A pauta revisada chega antes da reunião.".to_owned();
            let send_as_id = default_send_as_id(&identities, peer);
            if let Some(send_as_id) = send_as_id {
                app.send_as_selection.insert(peer, send_as_id);
            }
            app.send_as_identities.insert(peer, identities);
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.composing = reply.map(|id| (id, false));
            app.drafts.entry(peer).or_default().text = text.clone();
            app.schedule_dialog = Some(ScheduleDialog::new(peer, text, reply, send_as_id));
            // Pending scheduled messages feed the bar above the composer and
            // the scheduled-messages window.
            let now = Local::now().timestamp();
            app.scheduled = Some(Ok(vec![
                fixture_message(
                    peer,
                    4101,
                    "Enviar o resumo revisado para a equipe.",
                    now + 3 * 3600,
                ),
                fixture_message(
                    peer,
                    4102,
                    "Lembrar o time do prazo da proposta.",
                    now + 26 * 3600,
                ),
            ]));
            app.filter();
            app.more = false;
        } else if send_as_fixture {
            let (dialog, history, identities) = send_as_fixture_data();
            let peer = dialog.id;
            if let Some(default) = default_send_as_id(&identities, peer) {
                app.send_as_selection.insert(peer, default);
            }
            app.send_as_identities.insert(peer, identities);
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            if send_as_media_fixture {
                app.attachments
                    .insert(peer, vec![PathBuf::from("fixtures/preview.jpg")]);
                app.drafts.insert(
                    peer,
                    ComposerDraft {
                        text: "Material para a reunião da equipe".to_owned(),
                        ..Default::default()
                    },
                );
            }
        } else if responsive_columns_fixture {
            let (dialog, history, pinned) = pinned_fixture_data();
            let mut marina = dialog.clone();
            marina.id = -72;
            marina.kind = "user".into();
            marina.title = "Marina Costa".into();
            marina.last_text = "Te envio os rascunhos hoje.".into();
            marina.contact = true;
            marina.pinned = true;
            let mut design_team = dialog.clone();
            design_team.id = -73;
            design_team.title = "Equipe de design".into();
            design_team.last_text = "A revisão visual está pronta.".into();
            design_team.unread = 2;
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog, marina, design_team];
            app.history = history;
            app.pinned = pinned;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if service_messages_fixture {
            let (dialog, history) = service_messages_fixture_data(service_channel_fixture);
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if discussion_header_fixture {
            let (channel, discussion, history, post) = discussion_header_fixture_data();
            let (group_id, channel_id, post_id) = (discussion.id, channel.id, post.id);
            app.peer = Some(group_id);
            app.dialogs = vec![discussion, channel];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            // As if the user had just clicked the post's replies chip: the
            // original post pins over the discussion history.
            app.discussion_header = Some(DiscussionHeader {
                peer: channel_id,
                id: post_id,
                chat: Some(group_id),
                post: Some(post),
            });
            app.filter();
            app.more = false;
        } else if unread_divider_fixture {
            let (dialog, history) = unread_divider_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if send_states_fixture {
            let (dialog, history) = send_states_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            // The failed message offers the same retry as a real refused send.
            let text = app.history.last().map(|row| row.text.clone());
            if let Some(text) = text {
                app.failed_sends.insert(
                    peer,
                    FailedSend {
                        text,
                        reply: None,
                    },
                );
            }
            app.filter();
            app.more = false;
        } else if reaction_picker_fixture {
            // Reaction picker preview: the context-menu channel carrying the
            // full default reaction set, menu open with the grid expanded.
            const PEER: i64 = -1_000_000_000_002;
            let (mut dialog, mut history) = reply_preview_fixture_data();
            dialog.id = PEER;
            dialog.kind = "channel".into();
            dialog.title = "Canal sintético · demonstração".into();
            for message in &mut history {
                message.peer_id = PEER;
            }
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                app.pictures.finish(ctx, (peer, 11), Some(color_image(image.to_rgba8())));
            }
            app.photo_reactions.insert(
                peer,
                ["❤", "🔥", "🗿", "😎", "👻", "👍", "👎", "😢", "😱", "😂", "🎉", "💯", "🙏", "👏", "😊"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            );
            app.filter();
            app.more = false;
        } else if message_context_menu_fixture {
            const PEER: i64 = -1_000_000_000_001;
            let (mut dialog, mut history) = reply_preview_fixture_data();
            dialog.id = PEER;
            dialog.kind = "channel".into();
            dialog.title = "Canal sintético · demonstração".into();
            for message in &mut history {
                message.peer_id = PEER;
                if message.id == 11 {
                    message.text = "A pauta da reunião está pronta.".into();
                    message.kind = "text".into();
                    message.image_w = 0;
                    message.image_h = 0;
                }
                // Message 12 previews the menu pinned, with formatted text so
                // the copy submenu shows both copy variants.
                if message.id == 12 {
                    message.entities = vec![chats::Entity {
                        kind: "bold".into(),
                        offset: 0,
                        length: "A apresentação".encode_utf16().count() as i32,
                        target: None,
                    }];
                }
            }
            app.pinned = Pinned {
                rows: history
                    .iter()
                    .find(|message| message.id == 12)
                    .map(|message| vec![(12, pinned_preview(message))])
                    .unwrap_or_default(),
                index: 0,
            };
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if selection_mode_fixture {
            // Selection mode preview: the reply-preview group with a photo and
            // the two latest messages already selected (range-select look).
            let (dialog, mut history) = reply_preview_fixture_data();
            for message in &mut history {
                if message.id == 12 {
                    message.text = "A apresentação começa às 15h — confirme se pode participar."
                        .into();
                }
            }
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            // Select the incoming photo and the latest message so the preview
            // shows both checkbox states and the top-bar count.
            app.selection.extend([11, 13]);
            app.selection_anchor = Some(13);
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                app.pictures.finish(
                    ctx,
                    (peer, 11),
                    Some(color_image(image.to_rgba8())),
                );
            }
            app.filter();
            app.more = false;
        } else if reply_preview_fixture {
            let (dialog, history) = reply_preview_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.composing = Some((11, false));
            let text = "Perfeito, vou usar essa capa.".to_owned();
            let cursor = text.chars().count();
            app.drafts.insert(
                peer,
                ComposerDraft {
                    text,
                    selection: (cursor, cursor),
                    ..Default::default()
                },
            );
            if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                app.pictures.finish(
                    ctx,
                    (peer, 11),
                    Some(color_image(image.to_rgba8())),
                );
            }
            app.filter();
            app.more = false;
        } else if typing_preview_fixture {
            app.dialogs = typing_preview_fixture_data();
            let now = Instant::now();
            app.dialog_typing.insert(
                910,
                vec![DialogTyping {
                    user_id: 910,
                    action: "typing",
                    last_id: 14,
                    updated_at: now,
                }],
            );
            app.dialog_typing.insert(
                -911,
                vec![DialogTyping {
                    user_id: 911,
                    action: "voice",
                    last_id: 27,
                    updated_at: now,
                }],
            );
            app.dialog_typing.insert(
                -912,
                vec![DialogTyping {
                    user_id: 912,
                    action: "typing",
                    last_id: 31,
                    updated_at: now,
                }],
            );
            app.filter();
            app.more = false;
        } else if poll_fixture {
            let (dialog, history) = poll_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if document_fixture {
            let (dialog, history) = document_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.filter();
            app.more = false;
        } else if audio_fixture {
            let (dialog, history) = audio_playback_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if album_voice_fixture {
            let (dialog, history) = album_voice_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            // The synthetic albums share the bundled photo; the cells are
            // what differ (tdesktop ratio layouts per the row metadata).
            if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                let texture = ctx.load_texture(
                    "sintético de álbum",
                    color_image(image.to_rgba8()),
                    TextureOptions::LINEAR,
                );
                for row in app.history.iter().filter(|row| {
                    matches!(row.kind.as_str(), "photo" | "gif" | "video")
                }) {
                    let key = (row.peer_id, row.id);
                    app.pictures.entries.insert(key, Some(texture.clone()));
                    app.pictures.order.push_back(key);
                }
            }
            // Cached voice samples so the round bubbles show a play button
            // and the speed pick (same mechanism as the audio fixture).
            if let Some(files) = &album_voice_files {
                let _ = std::fs::create_dir_all(files);
                for id in [16, 17] {
                    let _ = std::fs::write(files.join(format!("-84_{id}.wav")), AUDIO_SAMPLE);
                }
            }
        } else if sticker_history_fixture {
            let (dialog, history) = sticker_history_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            let preview = app
                .local_cache_root
                .as_deref()
                .and_then(|root| thumbnail(root, (peer, 1), true));
            app.pictures.finish(ctx, (peer, 1), preview);
        } else if read_state_menu_fixture {
            let mut unread = pinned_fixture_data().0;
            unread.id = -81;
            unread.title = "Conversa não lida".into();
            unread.last_text = "Esta conversa tem mensagens não lidas".into();
            unread.unread = 3;
            let mut read = unread.clone();
            read.id = -82;
            read.title = "Conversa lida".into();
            read.last_text = "Esta conversa já foi lida".into();
            read.unread = 0;
            app.dialogs = vec![unread, read];
            app.filter();
            app.more = false;
        } else if chat_context_actions_fixture || chat_confirmation_fixture {
            let contact = folder_fixture_dialog(
                901,
                "user",
                "Contato sintético",
                4,
                false,
                false,
                true,
                1,
            );
            let mut group = folder_fixture_dialog(
                -901,
                "group",
                "Grupo sintético",
                0,
                false,
                true,
                false,
                2,
            );
            group.pinned = true;
            let channel = folder_fixture_dialog(
                -904,
                "channel",
                "Canal sintético",
                2,
                false,
                false,
                false,
                3,
            );
            app.dialogs = vec![contact, group, channel];
            app.filter();
            app.more = false;
        } else if download_progress_fixture {
            let (dialog, history) = download_progress_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            if let Some(row) = app.history.last() {
                app.download_progress.insert(
                    (row.peer_id, row.id),
                    DownloadProgress {
                        received: 4 * 1024 * 1024,
                    },
                );
                app.document_download = Some(((row.peer_id, row.id), Arc::default()));
                if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                    app.pictures.finish(
                        ctx,
                        (row.peer_id, row.id),
                        Some(color_image(image.to_rgba8())),
                    );
                }
            }
            app.filter();
            app.more = false;
        } else if info_notifications_fixture {
            let (mut dialog, history, pinned) = pinned_fixture_data();
            dialog.title = "Conversa de demonstração".into();
            dialog.muted = false;
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = pinned;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if info_presence_fixture {
            let (mut dialog, history, _) = pinned_fixture_data();
            let now = chrono::Utc::now().timestamp();
            dialog.kind = "user".into();
            dialog.title = if info_presence_last_seen_fixture {
                "Rafa (demo)".into()
            } else {
                "Lia (demo)".into()
            };
            dialog.contact = true;
            dialog.presence = Some(chats::Presence {
                kind: if info_presence_last_seen_fixture { "offline" } else { "online" },
                at: if info_presence_last_seen_fixture {
                    now - 30 * 60
                } else {
                    now + 5 * 60
                },
            });
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if chat_header_fixture {
            // The open chat header: verified badge, member count subtitle,
            // a typing participant and the connecting bar.
            let (mut dialog, history, _) = pinned_fixture_data();
            dialog.details.verified = true;
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog.clone()];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.peer_info.insert(
                dialog.id,
                online::PeerInfo {
                    id: dialog.id,
                    kind: dialog.kind.clone(),
                    title: dialog.title.clone(),
                    photo_id: None,
                    username: None,
                    phone: None,
                    about: String::new(),
                    members: Some(24),
                    online: Some(3),
                    birthday: None,
                    common_chats: None,
                    invite_link: None,
                    muted: false,
                    can_manage: false,
                    verified: true,
                    media: Vec::new(),
                },
            );
            app.group_members.insert(
                dialog.id,
                vec![
                    online::GroupMember {
                        id: -72,
                        name: "Marina".into(),
                        rank: String::new(),
                        administrator: false,
                        creator: false,
                    },
                    online::GroupMember {
                        id: -73,
                        name: "Rafael Lima".into(),
                        rank: String::new(),
                        administrator: true,
                        creator: true,
                    },
                ],
            );
            app.dialog_typing.insert(
                dialog.id,
                vec![DialogTyping {
                    user_id: -72,
                    action: "typing",
                    last_id: dialog.last_id,
                    updated_at: Instant::now(),
                }],
            );
            app.connection_activity = Some(ConnectionActivity::Connecting);
            app.filter();
            app.more = false;
        } else if emoji_picker_fixture || sticker_picker_fixture {
            // Composer picker open on a chosen tab; offline, so the sticker
            // tab shows the fixture previews.
            let (dialog, history, _) = pinned_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            if emoji_picker_fixture {
                app.emoji_recents = [
                    "😀", "❤️", "👍", "🎉", "😂", "🙏", "🔥", "😍", "🥰", "😎", "🤔", "😢",
                    "😭", "😡", "😴", "🤗", "🙃", "😉",
                ]
                .into_iter()
                .map(String::from)
                .collect();
                app.picker.tab = PickerTab::Emoji;
                app.picker.tone_row_open = true;
            } else {
                app.picker.tab = PickerTab::Stickers;
            }
            app.picker_fixture_popup = true;
        } else if italic_entities_fixture {
            let (dialog, history, pinned) = italic_entities_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = pinned;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if history_scrollbar_fixture {
            let (dialog, history) = history_scrollbar_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        } else if about_fixture {
            app.filter();
            app.more = false;
        } else if synthetic_fixture && !passcode_lock_fixture && !notifications_fixture {
            let (mut dialog, mut history, pinned) = pinned_fixture_data();
            let pinned = if connection_status_fixture {
                Pinned::default()
            } else {
                pinned
            };
            if mute_durations_fixture {
                const FIXTURE_NOW: i64 = 1_796_400_000;
                dialog.last_date = FIXTURE_NOW;
                let history_len = history.len();
                for (index, row) in history.iter_mut().enumerate() {
                    row.date = FIXTURE_NOW - (history_len - index - 1) as i64 * 300;
                }
            }
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = pinned;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            if autocomplete_fixture || composer_counter_fixture {
                let text = if composer_counter_fixture {
                    let mut text =
                        "Mensagem sintética para demonstrar o contador próximo ao limite de 255 caracteres".to_owned();
                    while text.chars().count() <= COMPOSER_CHARACTER_LIMIT {
                        text.push_str(" mais");
                    }
                    text
                } else {
                    "Revisão concluída, @equi".to_owned()
                };
                let cursor = text.chars().count();
                app.drafts.insert(
                    -71,
                    ComposerDraft {
                        text,
                        selection: (cursor, cursor),
                        ..Default::default()
                    },
                );
            }
            app.filter();
            app.more = false;
            if poll_composer_fixture {
                app.poll_composer = Some(PollComposer::fixture());
            }
        }
        if special_media_fixture {
            let (dialog, history) = special_media_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        }
        if contacts_fixture {
            app.contacts = contacts_fixture_data();
            app.contacts_loaded = true;
            app.contacts_open = true;
        }
        if global_search_fixture {
            let (fixture_chats, fixture_messages) = global_search_fixture_data();
            if let (Some(chat), Some(message)) = (
                fixture_chats.first(),
                fixture_messages
                    .into_iter()
                    .find(|result| result.message.peer_id == -8_101),
            ) {
                app.ensure_search_dialog(
                    chat.id,
                    &chat.kind,
                    &chat.title,
                    chat.photo_id.clone(),
                    &message.message.text,
                    message.message.date,
                    message.message.id,
                );
                app.peer = Some(chat.id);
                app.history = vec![message.message];
                app.pending = false;
                app.more = false;
            }
            app.refresh_global_fixture();
        }
        if media_fixture {
            let (dialog, history, pinned) = media_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = pinned;
            app.filter();
            app.more = false;
            for (id, bytes) in [
                (19, include_bytes!("../fixtures/preview.jpg").as_slice()),
                (20, include_bytes!("../fixtures/motion.gif").as_slice()),
                (21, include_bytes!("../assets/pattern.png").as_slice()),
            ] {
                if let Ok(decoded) = image::load_from_memory(bytes) {
                    app.pictures
                        .finish(ctx, (peer, id), Some(color_image(decoded.to_rgba8())));
                }
            }
            app.media_viewer = Some((peer, 20));
        }
        if viewer_filmstrip_fixture {
            let (dialog, history) = viewer_filmstrip_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            // A photo opens the viewer so the ⋮ menu shows the save/copy
            // actions; the gif stays in the filmstrip.
            app.media_viewer = Some((peer, 101));
        }
        if shared_media_fixture {
            let (dialog, history) = shared_media_fixture_data();
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.filter();
            app.more = false;
            // The shared media lives in the info panel; open it directly.
            app.info_open = true;
            if let Ok(image) = image::load_from_memory(include_bytes!("../fixtures/preview.jpg")) {
                let texture = ctx.load_texture(
                    "synthetic shared-media photo",
                    color_image(image.to_rgba8()),
                    TextureOptions::LINEAR,
                );
                for row in app.history.iter().filter(|row| row.kind == "photo") {
                    let key = (row.peer_id, row.id);
                    app.pictures.entries.insert(key, Some(texture.clone()));
                    app.pictures.order.push_back(key);
                }
            }
        }
        if new_messages_fixture {
            let (dialog, history, arrivals) = new_messages_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.fixture_arrivals = arrivals;
            app.at_bottom = false;
            app.filter();
            app.more = false;
        }
        if history_date_pill_fixture {
            let (dialog, history) = history_date_pill_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.at_bottom = false;
            app.filter();
            app.more = false;
        }
        if sender_avatars_fixture {
            let (dialog, history) = sender_avatars_fixture_data();
            app.peer = Some(dialog.id);
            let mut dialogs = sender_avatars_list_fixture_data(dialog.last_date);
            dialogs.push(dialog);
            app.dialogs = dialogs;
            app.history = history;
            // The generic synthetic fallback above seeds the pinned bar for
            // every unmatched fixture; this chat has no pinned message.
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
            // A draft on a background chat exercises the shipped "Rascunho:"
            // preview label without touching the open conversation.
            app.drafts.insert(
                -94,
                ComposerDraft {
                    text: "Segue o resumo da reunião de hoje.".into(),
                    ..Default::default()
                },
            );
            // Fixture mode has no worker to answer Request::Avatar (the
            // synthetic channels above are dummies), so the shared avatar
            // cache is seeded directly for the two senders that have photos.
            for (key, bytes, name) in [
                (
                    (-841, 7),
                    PICKER_STICKER_PEACH,
                    "Avatar de Marina (sintético)",
                ),
                ((-842, 8), PICKER_STICKER_SKY, "Avatar de Bruno (sintético)"),
            ] {
                if let Some(texture) = fixture_texture(ctx, name, bytes) {
                    app.avatars.insert(key, Some(texture));
                    app.avatar_order.push_back(key);
                }
            }
        }
        if message_search_fixture {
            // In-chat search preview: results in the window, the active match
            // highlighted inside its bubble.
            let (dialog, mut history) = reply_preview_fixture_data();
            for message in &mut history {
                match message.id {
                    11 => {
                        message.text =
                            "Capa do convite para a reunião de quinta; levei a pauta da reunião."
                                .into();
                        message.kind = "text".into();
                        message.image_w = 0;
                        message.image_h = 0;
                    }
                    12 => message.text = "A reunião começa às 15h.".into(),
                    13 => message.text = "Confirmo a reunião e envio a versão final.".into(),
                    _ => {}
                }
            }
            let peer = dialog.id;
            app.peer = Some(peer);
            app.dialogs = vec![dialog];
            app.history = history;
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.search_open = true;
            app.message_query = "reunião".into();
            app.search_submitted = Some("reunião".into());
            app.search_results = app
                .history
                .iter()
                .filter(|row| row.text.contains("reunião"))
                .cloned()
                .collect();
            app.search_results.reverse();
            app.search_active = Some((13, 0));
            app.filter();
            app.more = false;
        }
        if locale_formatting_fixture {
            let (dialog, history) = locale_formatting_fixture_data();
            app.peer = Some(dialog.id);
            app.dialogs = vec![dialog];
            app.history = history;
            app.pinned = Pinned::default();
            app.history_established = true;
            app.history_latest_id = app.history.last().map(|row| row.id);
            app.filter();
            app.more = false;
        }
        if folder_unread_fixture {
            let (dialogs, folders) = folder_unread_fixture_data();
            app.peer = None;
            app.dialogs = dialogs;
            app.folders = folders;
            app.history.clear();
            app.history_established = false;
            app.history_latest_id = None;
            app.pinned = Pinned::default();
            app.active_folder = None;
            app.archived = false;
            app.chat_filter = ChatListFilter::All;
            app.search.clear();
            app.filter();
            app.more = false;
        }
        if folder_editor_fixture {
            let (dialogs, folders) = folder_unread_fixture_data();
            app.dialogs = dialogs;
            app.folders = folders;
            app.active_folder = None;
            app.archived = false;
            app.chat_filter = ChatListFilter::All;
            app.search.clear();
            app.filter();
            app.more = false;
            app.folder_editor = Some(FolderEditor::new(
                app.folders.iter().find(|folder| folder.id == 2),
            ));
        }
        if voice_recording_fixture {
            let peer = app.peer.unwrap_or(-71);
            app.voice = Some(VoiceDraft {
                peer,
                sequence: app.voice_sequence,
                reply: None,
                state: VoiceState::Fixture(VoicePreview {
                    encoded: None,
                    duration: Duration::from_secs(4),
                    bars: fixture_voice_bars(),
                }),
            });
        }
        if attachment_queue_fixture {
            if let Some(peer) = app.peer {
                app.attachments.insert(
                    peer,
                    vec![
                        PathBuf::from("fixtures/preview.jpg"),
                        PathBuf::from("fixtures/document-demo.txt"),
                    ],
                );
                let caption = "Referências do projeto para revisar juntos.".to_owned();
                let cursor = caption.chars().count();
                app.drafts.insert(
                    peer,
                    ComposerDraft {
                        text: caption,
                        selection: (cursor, cursor),
                        ..Default::default()
                    },
                );
            }
        }
        app
    }

    fn initialize_tray(&mut self, ctx: &egui::Context) {
        if self.tray_initialized || !self.live || self.tray_menu_fixture {
            return;
        }
        self.tray_initialized = true;
        self.tray = Some(crate::tray::Controller::new(ctx));
    }

    fn handle_tray_actions(&mut self, ctx: &egui::Context) {
        let actions = self
            .tray
            .as_mut()
            .map(crate::tray::Controller::drain)
            .unwrap_or_default();
        if !self.live
            || !self
                .tray
                .as_ref()
                .is_some_and(crate::tray::Controller::available)
        {
            return;
        }

        for action in actions {
            match action {
                crate::tray::Action::Open => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::Action::ToggleNotifications => {
                    self.all_notifications_muted = !self.all_notifications_muted;
                    crate::notifications::set_mute_all(self.all_notifications_muted);
                    ctx.request_repaint();
                }
                crate::tray::Action::Lock => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.lock_profile(ctx);
                }
                crate::tray::Action::Quit => {
                    self.quit_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn refresh_global_fixture(&mut self) {
        let query = self.global_query.trim().to_lowercase();
        let (chats, messages) = global_search_fixture_data();
        self.global_chats = chats
            .into_iter()
            .filter(|chat| {
                query.is_empty()
                    || chat.title.to_lowercase().contains(&query)
                    || chat.username.as_deref().is_some_and(|name| name.to_lowercase().contains(&query))
                    || chat.preview.as_deref().is_some_and(|preview| preview.to_lowercase().contains(&query))
            })
            .collect();
        self.global_messages = messages
            .into_iter()
            .filter(|result| {
                query.is_empty()
                    || result.chat_title.to_lowercase().contains(&query)
                    || result.message.sender_name.to_lowercase().contains(&query)
                    || result.message.text.to_lowercase().contains(&query)
            })
            .collect();
        self.global_total = self.global_messages.len();
    }

    fn enter_global_search(&mut self) {
        self.global_search_open = true;
        self.search_open = false;
        self.global_focus_requested = true;
        self.global_error = None;
        self.global_pending = false;
        self.global_due = None;
        self.global_sequence = self.global_sequence.wrapping_add(1);
    }

    fn close_global_search(&mut self) {
        self.global_search_open = false;
        self.global_focus_requested = false;
        self.global_due = None;
        self.global_pending = false;
        self.global_sequence = self.global_sequence.wrapping_add(1);
    }

    /// Moves `query` to the front of the recents list, dropping duplicates
    /// and keeping it short, like tdesktop's recent searches.
    fn remember_global_search(&mut self, query: &str) {
        let query = query.trim().to_owned();
        if query.chars().count() < 2 {
            return;
        }
        self.global_recents
            .retain(|recent| !recent.eq_ignore_ascii_case(&query));
        self.global_recents.insert(0, query);
        self.global_recents.truncate(8);
    }

    /// tdesktop's recent searches, shown while the query is empty.
    fn global_recents_section(&mut self, ui: &mut Ui) {
        if self.global_recents.is_empty() {
            return;
        }
        ui.add_space(14.0);
        ui.weak("Recent");
        ui.add_space(4.0);
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let mut picked = None;
        let mut forgot = None;
        for (index, recent) in self.global_recents.clone().into_iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), theme.metrics.menu_row_height),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter()
                    .rect_filled(rect, theme.metrics.popup_radius, colors.dialogs_bg_over);
            }
            let text_rect = Rect::from_min_max(
                rect.left_top() + vec2(16.0, 0.0),
                rect.right_bottom() - vec2(36.0, 0.0),
            );
            ui.painter().text(
                text_rect.left_center(),
                Align2::LEFT_CENTER,
                &recent,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.window_fg,
            );
            let forget_rect = Rect::from_center_size(
                pos2(rect.right() - 18.0, rect.center().y),
                vec2(28.0, 28.0),
            );
            let forget = ui
                .interact(
                    forget_rect,
                    ui.make_persistent_id(("forget-recent", index)),
                    egui::Sense::click(),
                )
                .on_hover_text("Esquecer");
            if forget.hovered() {
                ui.painter()
                    .circle_filled(forget_rect.center(), 13.0, colors.dialogs_bg_over);
            }
            crate::icons::draw(
                ui.painter(),
                forget_rect.center(),
                Icon::Close,
                16.0,
                colors.menu_icon_fg,
            );
            if forget.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                forgot = Some(index);
            }
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                picked = Some(recent);
            }
        }
        if let Some(index) = forgot {
            self.global_recents.remove(index);
        }
        if let Some(recent) = picked {
            self.global_query = recent;
            self.schedule_global_search(ui.ctx());
        }
    }

    fn schedule_global_search(&mut self, ctx: &egui::Context) {
        self.global_sequence = self.global_sequence.wrapping_add(1);
        self.global_pending = false;
        self.global_error = None;
        self.global_total = 0;
        self.global_chats.clear();
        self.global_messages.clear();
        if self.global_search_fixture {
            self.refresh_global_fixture();
            return;
        }
        let due = Instant::now() + GLOBAL_SEARCH_DEBOUNCE;
        self.global_due = Some(due);
        ctx.request_repaint_after(GLOBAL_SEARCH_DEBOUNCE);
    }

    fn run_global_search_if_due(&mut self, ctx: &egui::Context) {
        let Some(due) = self.global_due else {
            return;
        };
        let now = Instant::now();
        if now < due {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.global_due = None;
        let query = self.global_query.trim().to_owned();
        if query.chars().count() < 2 {
            return;
        }
        if !self.live {
            if self.global_tab == GlobalSearchTab::Chats {
                let query = query.to_lowercase();
                self.global_chats = self
                    .dialogs
                    .iter()
                    .filter(|row| {
                        dialog_title(row).to_lowercase().contains(&query)
                            || row.last_text.to_lowercase().contains(&query)
                    })
                    .map(|row| GlobalChatResult {
                        id: row.id,
                        kind: row.kind.clone(),
                        title: dialog_title(row).to_owned(),
                        photo_id: row.photo_id.clone(),
                        username: None,
                        members: None,
                        preview: Some(row.last_text.clone()),
                    })
                    .collect();
            } else {
                self.global_error = Some(
                    "Conecte-se para pesquisar mensagens em todas as conversas.".into(),
                );
            }
            return;
        }
        if !self.connected {
            self.global_error = Some("Conecte-se para pesquisar no Telegram.".into());
            return;
        }
        self.global_pending = true;
        let sequence = self.global_sequence;
        if self
            .request
            .send(Request::GlobalSearch {
                query,
                sequence,
                tab: self.global_tab,
            })
            .is_err()
        {
            self.global_pending = false;
            self.global_error = Some("Não foi possível iniciar a busca.".into());
        }
    }

    fn ensure_search_dialog(
        &mut self,
        id: i64,
        kind: &str,
        title: &str,
        photo_id: Option<String>,
        last_text: &str,
        last_date: i64,
        last_id: i32,
    ) {
        if self.dialogs.iter().any(|dialog| dialog.id == id) {
            return;
        }
        self.dialogs.push(DialogRow {
            id,
            kind: kind.to_owned(),
            title: title.to_owned(),
            last_text: last_text.to_owned(),
            last_date,
            last_outgoing: false,
            last_id,
            unread: 0,
            read_inbox: Some(0),
            details: Default::default(),
            pinned: false,
            archived: false,
            photo_id,
            read_outbox: 0,
            unread_reactions: 0,
            muted: false,
            contact: false,
            bot: false,
            presence: None,
            can_post: false,
        });
        self.filter();
    }

    fn open_global_chat(&mut self, chat: &GlobalChatResult, ctx: &egui::Context) {
        let query = self.global_query.clone();
        self.remember_global_search(&query);
        self.ensure_search_dialog(
            chat.id,
            &chat.kind,
            &chat.title,
            chat.photo_id.clone(),
            "",
            0,
            0,
        );
        self.close_global_search();
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::All;
        self.search.clear();
        self.filter();
        self.open(chat.id);
        if self.global_search_fixture {
            self.history = global_search_fixture_data()
                .1
                .into_iter()
                .filter(|result| result.message.peer_id == chat.id)
                .map(|result| result.message)
                .collect();
            self.history.sort_by_key(|row| row.id);
            self.pending = false;
        }
        if let Some(row) = self.history.last() {
            self.navigate_to_message(chat.id, row.id, ctx);
        }
    }

    fn open_global_message(&mut self, result: &GlobalMessageResult, ctx: &egui::Context) {
        let query = self.global_query.clone();
        self.remember_global_search(&query);
        self.ensure_search_dialog(
            result.message.peer_id,
            &result.chat_kind,
            &result.chat_title,
            result.photo_id.clone(),
            &result.message.text,
            result.message.date,
            result.message.id,
        );
        self.close_global_search();
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::All;
        self.search.clear();
        self.filter();
        self.open(result.message.peer_id);
        if self.global_search_fixture {
            self.history = global_search_fixture_data()
                .1
                .into_iter()
                .filter(|item| item.message.peer_id == result.message.peer_id)
                .map(|item| item.message)
                .collect();
            self.history.sort_by_key(|row| row.id);
            self.pending = false;
        }
        self.navigate_to_message(result.message.peer_id, result.message.id, ctx);
    }

    fn filter(&mut self) {
        let query = self.search.trim().to_owned();
        let archived = self.archived;
        let chat_filter = self.chat_filter;
        let folder = self
            .active_folder
            .and_then(|id| self.folders.iter().find(|folder| folder.id == id));
        self.filtered = self
            .dialogs
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                archived == row.archived
                    && (archived
                        || folder.map_or_else(
                            || chat_filter.includes(row),
                            |folder| crate::rich_text::folder_matches(row, folder),
                        ))
                    && self.dialog_matches(row, &query)
            })
            .map(|(index, _)| index)
            .collect();
    }

    /// The chat-list filter: title, or the contact's username or phone for
    /// the chat, all case-insensitive.
    fn dialog_matches(&self, row: &DialogRow, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let query = query.to_lowercase();
        if dialog_title(row).to_lowercase().contains(&query) {
            return true;
        }
        self.contacts
            .iter()
            .find(|contact| contact.id == row.id)
            .is_some_and(|contact| {
                contact.username.as_deref().is_some_and(|name| {
                    name.trim_start_matches('@').to_lowercase().contains(&query)
                }) || contact
                    .phone
                    .as_deref()
                    .is_some_and(|phone| phone.contains(query.trim_start_matches('+')))
            })
    }

    fn update_window_title(&mut self, ctx: &egui::Context) {
        let title = self
            .peer
            .and_then(|peer| self.dialogs.iter().find(|row| row.id == peer))
            .map(|dialog| {
                let unread = self
                    .dialogs
                    .iter()
                    .map(|row| row.unread.max(0) as u64)
                    .sum::<u64>();
                format!("{} – ({unread})", dialog_title(dialog))
            })
            .unwrap_or_else(|| "Oxigram".to_owned());
        if self.window_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = Some(title);
        }
    }

    fn navigate_folder(&mut self, direction: isize) {
        if self.folders.is_empty() {
            return;
        }
        let current = self
            .active_folder
            .and_then(|id| self.folders.iter().position(|folder| folder.id == id))
            .map_or(0, |index| index + 1);
        let count = self.folders.len() + 1;
        let next = (current as isize + direction).rem_euclid(count as isize) as usize;
        self.active_folder = (next > 0).then(|| self.folders[next - 1].id);
        self.chat_filter = ChatListFilter::All;
        self.archived = false;
        self.search.clear();
        self.filter();
    }

    fn open_folder_editor(&mut self, id: Option<i32>) {
        let existing = id.and_then(|id| self.folders.iter().find(|folder| folder.id == id));
        if let Some(folder) = existing
            && !folder.editable
        {
            self.folder_editor = Some(FolderEditor::new(Some(folder)));
            return;
        }
        self.folder_editor = Some(FolderEditor::new(existing));
        self.folder_save_pending = false;
    }

    fn open(&mut self, peer: i64) {
        self.cancel_voice();
        self.peer = Some(peer);
        let _ = self.request.send(Request::ActiveChat(Some(peer)));
        self.info_media_tab = SharedMediaTab::default();
        self.reply_highlight = None;
        self.pending_jump = None;
        self.scroll_to_message = None;
        self.pinned = Pinned::default();
        // A chat opened from the list is not a discussion view; the header is
        // only set through the replies-chip flow.
        self.discussion_header = None;
        self.media_viewer = None;
        self.composing = None;
        self.member_search.clear();
        self.selection.clear();
        self.selection_anchor = None;
        self.search_open = false;
        self.search_sequence += 1;
        self.search_pending = false;
        self.search_results.clear();
        self.search_active = None;
        self.search_submitted = None;
        self.message_query.clear();
        self.revision += 1;
        self.history.clear();
        self.layout.clear();
        self.offsets.truncate(1);
        self.previous_top = 0.0;
        self.prepend = 0;
        self.at_bottom = true;
        self.force_latest = true;
        self.history_established = false;
        self.history_latest_id = None;
        self.new_message_count = 0;
        self.new_message_ids.clear();
        self.error = None;
        self.page(None);
        self.load_pinned(peer);
        self.scheduled = None;
        self.scheduled_window_open = false;
        self.confirm_cancel_schedule = None;
        self.load_scheduled(peer);
        if self.connected {
            self.mark_read(peer);
        }
    }

    fn load_pinned(&mut self, peer: i64) {
        if self.connected {
            let _ = self.request.send(Request::Pinned(peer));
        }
    }

    fn load_scheduled(&mut self, peer: i64) {
        if self.connected {
            let _ = self.request.send(Request::ScheduledMessages(peer));
        }
    }

    fn load_shared_media(&mut self, peer: i64, tab: SharedMediaTab) {
        if !self.connected {
            return;
        }
        let key = (peer, tab);
        if self.shared_media.contains_key(&key) || self.shared_media_pending.contains_key(&key) {
            return;
        }
        self.shared_media_sequence = self.shared_media_sequence.wrapping_add(1);
        let sequence = self.shared_media_sequence;
        self.shared_media_pending.insert(key, sequence);
        if self
            .request
            .send(Request::SharedMedia {
                peer,
                tab,
                sequence,
            })
            .is_err()
        {
            self.shared_media_pending.remove(&key);
            self.shared_media.insert(
                key,
                Err("Não foi possível iniciar a busca de mídia.".into()),
            );
        }
    }

    fn navigate_to_message(&mut self, peer: i64, id: i32, ctx: &egui::Context) {
        if self.peer != Some(peer) {
            return;
        }
        let key = (peer, id);
        if self.history.binary_search_by_key(&id, |row| row.id).is_ok() {
            self.at_bottom = false;
            self.scroll_to_message = Some(key);
            self.highlight_message(key, ctx);
            return;
        }
        self.revision += 1;
        self.history.clear();
        self.layout.clear();
        self.offsets.truncate(1);
        self.previous_top = 0.0;
        self.at_bottom = false;
        self.force_latest = false;
        self.history_established = false;
        self.history_latest_id = None;
        self.new_message_count = 0;
        self.new_message_ids.clear();
        self.prepend = 0;
        self.pending_jump = Some(key);
        self.scroll_to_message = None;
        self.page(Some(id.saturating_add(1)));
    }

    fn highlight_message(&mut self, key: MediaKey, ctx: &egui::Context) {
        self.reply_highlight = Some((key, Instant::now() + REPLY_JUMP_HIGHLIGHT_FOR));
        ctx.request_repaint();
        ctx.request_repaint_after(REPLY_JUMP_HIGHLIGHT_FOR);
    }

    /// The "↩ N" replies chip was clicked: channel posts resolve their
    /// discussion group via core, anything else jumps to the replied-to
    /// message (no-op when it is not loaded).
    fn open_comments(&mut self, key: MediaKey, ctx: &egui::Context) {
        if self.connected
            && self
                .dialogs
                .iter()
                .any(|dialog| dialog.id == key.0 && dialog.kind == "channel")
        {
            // Remember the post so the discussion opens with its original
            // post pinned at the top; dropped if the resolution fails.
            self.discussion_header = Some(DiscussionHeader {
                peer: key.0,
                id: key.1,
                chat: None,
                post: None,
            });
            let _ = self.request.send(Request::Discussion {
                peer: key.0,
                id: key.1,
            });
            return;
        }
        self.jump_to_replied(key, ctx);
    }

    /// Jumps to the message `key` replies to when it is loaded; no-op otherwise.
    fn jump_to_replied(&mut self, key: MediaKey, ctx: &egui::Context) {
        let replied = self
            .history
            .iter()
            .find(|row| (row.peer_id, row.id) == key)
            .and_then(|row| row.reply_to_id);
        if let Some(reply_id) = replied
            && self
                .history
                .binary_search_by_key(&reply_id, |item| item.id)
                .is_ok()
        {
            self.scroll_to_message = Some((key.0, reply_id));
            self.highlight_message((key.0, reply_id), ctx);
        }
    }

    fn finish_pending_jump(&mut self, ctx: &egui::Context) {
        let Some(key @ (peer, id)) = self.pending_jump else {
            return;
        };
        if self.peer != Some(peer) {
            self.pending_jump = None;
            return;
        }
        if self.history.binary_search_by_key(&id, |row| row.id).is_ok() {
            self.pending_jump = None;
            self.scroll_to_message = Some(key);
            self.highlight_message(key, ctx);
        } else {
            self.pending_jump = None;
            self.error = Some("A mensagem não está disponível no histórico.".into());
        }
    }

    fn mark_read(&mut self, peer: i64) {
        if self.connected {
            let _ = self.request.send(Request::Read(peer));
        }
        if let Some(row) = self.dialogs.iter_mut().find(|row| row.id == peer) {
            row.unread = 0;
            row.details.unread_mentions = 0;
        }
    }

    fn open_message_search(&mut self) {
        self.search_open = true;
        self.message_search_focus = true;
    }

    fn submit_message_search(&mut self, peer: i64) {
        self.search_sequence += 1;
        let query = self.message_query.trim().to_owned();
        self.search_submitted = Some(query.clone());
        self.search_active = None;
        self.search_pending = self
            .request
            .send(Request::Search {
                peer,
                query,
                sequence: self.search_sequence,
            })
            .is_ok();
    }

    /// Every occurrence of the current query in the fetched results, as
    /// (message id, occurrence in that message), oldest last.
    fn search_match_list(&self) -> Vec<(i32, usize)> {
        let query = self.message_query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for row in &self.search_results {
            for (ordinal, _) in search_match_ranges(&row.text, query).into_iter().enumerate() {
                matches.push((row.id, ordinal));
            }
        }
        matches
    }

    /// Steps through the matches (1 next, -1 previous) and jumps to them,
    /// like tdesktop's in-chat search chevrons.
    fn goto_search_match(&mut self, step: isize, ctx: &egui::Context) {
        let matches = self.search_match_list();
        if matches.is_empty() {
            return;
        }
        let current = self
            .search_active
            .and_then(|active| matches.iter().position(|match_| *match_ == active));
        let next = current
            .map_or(if step < 0 { matches.len() - 1 } else { 0 }, |index| {
                (index as isize + step).rem_euclid(matches.len() as isize) as usize
            });
        let (id, occurrence) = matches[next];
        self.search_active = Some((id, occurrence));
        if let Some(peer) = self.peer {
            self.navigate_to_message(peer, id, ctx);
        }
    }

    /// The search highlight the history bubbles are built with, if any.
    fn search_highlight_state(&self) -> Option<SearchHighlight> {
        let query = self.message_query.trim();
        (self.search_open && !query.is_empty()).then(|| SearchHighlight {
            query: query.to_owned(),
            active: self.search_active,
        })
    }

    fn navigate_chat(&mut self, direction: isize) {
        let count = self.filtered.len();
        if count == 0 {
            return;
        }
        let current = self.peer.and_then(|peer| {
            self.filtered
                .iter()
                .position(|index| self.dialogs[*index].id == peer)
        });
        let origin = current.unwrap_or(if direction > 0 { count - 1 } else { 0 });
        let target = (origin as isize + direction).rem_euclid(count as isize) as usize;
        let peer = self.dialogs[self.filtered[target]].id;
        if self.peer != Some(peer) {
            self.open(peer);
        }
    }

    fn navigate_chat_to_edge(&mut self, last: bool) {
        let index = if last {
            self.filtered.last()
        } else {
            self.filtered.first()
        };
        if let Some(peer) = index.map(|index| self.dialogs[*index].id)
            && self.peer != Some(peer)
        {
            self.open(peer);
        }
    }

    fn open_shortcut_chat(&mut self, number: u8) {
        let peer = if number == 0 {
            self.dialogs
                .iter()
                .find(|row| row.kind == "saved")
                .map(|row| row.id)
        } else {
            self.dialogs
                .iter()
                .filter(|row| row.pinned && !row.archived)
                .nth(number.saturating_sub(1) as usize)
                .map(|row| row.id)
        };
        if let Some(peer) = peer {
            self.archived = false;
            self.chat_filter = ChatListFilter::All;
            self.search.clear();
            self.filter();
            self.open(peer);
        } else if number == 0 {
            self.notify("Mensagens salvas não estão disponíveis neste perfil.");
        } else {
            self.notify(format!("Não há conversa fixada para Ctrl+{number}."));
        }
    }

    fn open_archived_chats(&mut self) {
        self.archived = true;
        self.filter();
    }

    fn open_contacts(&mut self) {
        self.drawer_open = false;
        self.archived = false;
        self.active_folder = None;
        self.contacts_open = true;
        self.contacts_search.clear();
        self.request_contacts();
    }

    fn request_contacts(&mut self) {
        if self.contacts_loaded || self.contacts_request_sent {
            return;
        }
        if !self.live {
            self.contacts_loading = false;
            self.contacts_error = Some("Conecte-se para carregar os contatos da conta.".into());
            return;
        }
        self.contacts_loading = true;
        self.contacts_error = None;
        if !self.connected {
            if let Some(error) = self.error.clone() {
                self.contacts_loading = false;
                self.contacts_error = Some(error);
            }
            return;
        }
        if self.request.send(Request::Contacts).is_ok() {
            self.contacts_request_sent = true;
        } else {
            self.contacts_loading = false;
            self.contacts_error = Some("Não foi possível carregar os contatos.".into());
        }
    }


    fn open_privacy_security(&mut self) {
        self.settings_general = false;
        self.settings_data_storage = false;
        self.settings_security = true;
        self.settings_proxy = false;
        self.settings_notifications = false;
        self.settings_shortcuts = false;
        self.settings_search.clear();
        if !self.cache_only {
            self.request_blocked_users();
            self.request_privacy_data();
        }
    }

    /// Loads everything the Privacy & Security summaries and sub-windows
    /// show: the four privacy rules, the sessions, and the 2FA status.
    fn request_privacy_data(&mut self) {
        if self.privacy_fixture {
            return;
        }
        if !self.live || !self.connected {
            return;
        }
        if !self.privacy_rules_pending.is_empty() {
            // A batch is already in flight; the section re-reads on reopen.
            return;
        }
        for key in [
            privacy::PrivacyKey::LastSeen,
            privacy::PrivacyKey::ProfilePhoto,
            privacy::PrivacyKey::Calls,
            privacy::PrivacyKey::Forwards,
        ] {
            if self.request.send(Request::PrivacySetting(key)).is_ok() {
                self.privacy_rules_pending.push(key);
            } else {
                self.privacy_rules_error =
                    Some("Could not load privacy rules.".into());
            }
        }
        if !self.privacy_sessions_requested
            && self.request.send(Request::Sessions).is_ok()
        {
            self.privacy_sessions_requested = true;
            self.privacy_sessions_loading = true;
        }
        if !self.privacy_cloud_password_requested
            && self.request.send(Request::CloudPassword).is_ok()
        {
            self.privacy_cloud_password_requested = true;
            self.privacy_cloud_password_loading = true;
        }
    }

    fn request_blocked_users(&mut self) {
        if self.blocked_users_loading || self.blocked_users_request_sent {
            return;
        }
        self.blocked_users_loading = true;
        self.blocked_users_error = None;
        if !self.live || !self.connected {
            self.blocked_users_loading = false;
            self.blocked_users_error = Some("Connect to load this account's blocked users.".into());
            return;
        }
        if self.request.send(Request::BlockedUsers).is_ok() {
            self.blocked_users_request_sent = true;
        } else {
            self.blocked_users_loading = false;
            self.blocked_users_error = Some("Could not load blocked users.".into());
        }
    }

    fn blocked_users_card(&mut self, ui: &mut egui::Ui) {
        let theme = crate::theme::current(ui.ctx());
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Blocked Users").size(15.0).strong());
                        ui.add_space(4.0);
                        let count = self.blocked_users.len();
                        let summary = if count == 1 {
                            "1 blocked user".to_owned()
                        } else {
                            format!("{count} blocked users")
                        };
                        ui.label(egui::RichText::new(summary).color(theme.colors.dialogs_text_fg));
                    });
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui
                                .add_enabled(
                                    !self.cache_only && !self.blocked_users_loading,
                                    egui::Button::new("Refresh"),
                                )
                                .clicked()
                            {
                                self.request_blocked_users();
                            }
                        },
                    );
                });
                ui.add_space(16.0);
                ui.separator();
                ui.add_space(10.0);
                if self.blocked_users_loading {
                    ui.weak("Loading…");
                    return;
                }
                let error = self.blocked_users_error.clone();
                if let Some(error) = error {
                    ui.colored_label(theme.colors.attention_button_fg, error);
                    if ui.add(egui::Button::new("Retry")).clicked() {
                        self.request_blocked_users();
                    }
                    return;
                }
                if self.cache_only && !self.blocked_users_fixture {
                    ui.weak("Unavailable in cache-only previews.");
                    return;
                }
                let count = self.blocked_users.len();
                for index in 0..count {
                    let user = self.blocked_users[index].clone();
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&user.title).strong());
                            if let Some(username) = &user.username {
                                ui.label(
                                    egui::RichText::new(format!("@{username}"))
                                        .color(theme.colors.dialogs_text_fg),
                                );
                            }
                        });
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                let pending = self.unblock_user_pending == Some(user.id);
                                let button = egui::Button::new(if pending {
                                    "Unblocking…"
                                } else {
                                    "Unblock"
                                })
                                .corner_radius(7);
                                if ui.add_enabled(!pending && !self.cache_only, button).clicked() {
                                    self.confirm_unblock_user = Some(user.clone());
                                }
                            },
                        );
                    });
                    if index + 1 < count {
                        ui.add_space(10.0);
                    }
                }
                if count == 0 {
                    ui.weak("Nobody is blocked.");
                }
            });
    }

    /// The Privacy & Security rows card, in tdesktop's order: the four
    /// privacy rules, Sessions and Cloud Password, each opening its
    /// sub-window. Data Settings has no Oxigram backend yet, so its row is
    /// skipped.
    fn privacy_rows_card(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                let rows = [
                    (PrivacyPane::LastSeen, "privacy-last-seen", Icon::Read, "Last Seen & Online"),
                    (PrivacyPane::ProfilePhoto, "privacy-photo", Icon::Photo, "Profile Photo"),
                    (PrivacyPane::Calls, "privacy-calls", Icon::Voice, "Calls"),
                    (PrivacyPane::Forwards, "privacy-forwards", Icon::Forward, "Forwarded Messages"),
                    (PrivacyPane::Sessions, "privacy-sessions", Icon::InfoSidebar, "Sessions"),
                    (PrivacyPane::CloudPassword, "privacy-password", Icon::Lock, "Cloud Password"),
                ];
                let mut picked = None;
                for (pane, id, icon, label) in rows {
                    if drawer_row(
                        ui,
                        id,
                        icon,
                        label,
                        true,
                        self.privacy_summary(pane).as_deref(),
                        false,
                        1.0,
                        None,
                    )
                    .clicked()
                    {
                        picked = Some(pane);
                    }
                }
                if let Some(pane) = picked {
                    self.privacy_pane = Some(pane);
                }
                if let Some(error) = &self.privacy_rules_error.clone() {
                    ui.add_space(8.0);
                    ui.colored_label(theme.colors.attention_button_fg, error);
                }
            });
    }

    /// The trailing summary of a Privacy & Security row, like tdesktop's
    /// current-value captions; `None` leaves the row without a caption.
    fn privacy_summary(&self, pane: PrivacyPane) -> Option<String> {
        match pane {
            PrivacyPane::LastSeen
            | PrivacyPane::ProfilePhoto
            | PrivacyPane::Calls
            | PrivacyPane::Forwards => {
                let key = pane.key()?;
                if self.privacy_rules_pending.contains(&key) {
                    return Some("…".into());
                }
                self.privacy_rules.get(&key).map(|setting| {
                    let exceptions = setting.always_allow.len() + setting.never_allow.len();
                    if exceptions == 0 {
                        setting.visibility.label().to_owned()
                    } else {
                        format!(
                            "{} · {} exception{}",
                            setting.visibility.label(),
                            exceptions,
                            if exceptions == 1 { "" } else { "s" }
                        )
                    }
                })
            }
            PrivacyPane::Sessions => {
                if !self.privacy_sessions_requested && self.privacy_sessions_loading {
                    return Some("…".into());
                }
                if !self.privacy_sessions_requested {
                    return None;
                }
                let count = self.privacy_sessions.len();
                Some(match count {
                    0 => "No sessions".into(),
                    1 => "1 session".into(),
                    _ => format!("{count} sessions"),
                })
            }
            PrivacyPane::CloudPassword => match &self.privacy_cloud_password {
                Some(status) => Some(if status.set { "Set" } else { "Not set" }.into()),
                None if self.privacy_cloud_password_loading => Some("…".into()),
                None => None,
            },
        }
    }

    /// The Privacy & Security sub-window, one modal in the settings visual
    /// family per `PrivacyPane`.
    fn privacy_window(&mut self, ctx: &egui::Context) {
        let Some(pane) = self.privacy_pane else {
            return;
        };
        let theme = crate::theme::current(ctx);
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(20))
            .corner_radius(10)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let mut close = false;
        let mut save = None;
        let modal = egui::Modal::new(egui::Id::unique("privacy_pane_window"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(640.0);
                ui.heading(pane.title());
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(pane.question()).color(theme.colors.dialogs_text_fg),
                );
                ui.add_space(16.0);
                match pane {
                    PrivacyPane::LastSeen
                    | PrivacyPane::ProfilePhoto
                    | PrivacyPane::Calls
                    | PrivacyPane::Forwards => {
                        self.privacy_rule_editor(ui, &theme, pane, &mut close, &mut save);
                    }
                    PrivacyPane::Sessions => self.privacy_sessions_body(ui, &theme),
                    PrivacyPane::CloudPassword => self.privacy_cloud_password_body(ui, &theme),
                }
            });
        if modal.should_close() {
            close = true;
        }
        if let Some(visibility) = save {
            self.save_privacy_visibility(pane, visibility);
        }
        if close {
            self.privacy_pane = None;
        }
    }

    /// The everyone/contacts/nobody rule editor for one privacy key. The
    /// exception lists ride along as counts; editing their members needs a
    /// user picker that is not part of the first pass.
    fn privacy_rule_editor(
        &mut self,
        ui: &mut Ui,
        theme: &crate::theme::Theme,
        pane: PrivacyPane,
        close: &mut bool,
        save: &mut Option<privacy::Visibility>,
    ) {
        let key = pane.key().expect("rule pane has a key");
        let Some(setting) = self.privacy_rules.get(&key).cloned() else {
            if self.privacy_rules_pending.contains(&key) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Loading…");
                });
            } else {
                ui.weak("Could not load this rule.");
                if ui.add(egui::Button::new("Retry")).clicked() {
                    self.request_privacy_rule(key);
                }
            }
            return;
        };
        let can_save = !self.privacy_fixture
            && !self.privacy_saving
            && self.live
            && self.connected;
        let mut selected = setting.visibility;
        for visibility in [
            privacy::Visibility::Everybody,
            privacy::Visibility::Contacts,
            privacy::Visibility::Nobody,
        ] {
            ui.radio_value(&mut selected, visibility, visibility.label());
            ui.add_space(2.0);
        }
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        if !setting.never_allow.is_empty() {
            let count = setting.never_allow.len();
            ui.horizontal(|ui| {
                ui.label("Never allow");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!(
                        "{count} user{}",
                        if count == 1 { "" } else { "s" }
                    ));
                });
            });
        }
        if !setting.always_allow.is_empty() {
            let count = setting.always_allow.len();
            ui.horizontal(|ui| {
                ui.label("Always allow");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!(
                        "{count} user{}",
                        if count == 1 { "" } else { "s" }
                    ));
                });
            });
        }
        if setting.always_allow.is_empty() && setting.never_allow.is_empty() {
            ui.weak("No exceptions.");
        }
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("Exception lists show as counts; editing them is not available yet.")
                .small()
                .color(theme.colors.dialogs_text_fg),
        );
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                *close = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.privacy_saving { "Saving…" } else { "Save" };
                if ui.add_enabled(can_save, egui::Button::new(label)).clicked() {
                    *save = Some(selected);
                }
            });
        });
        if self.privacy_fixture {
            ui.add_space(8.0);
            let note = if self.privacy_editor_fixture {
                "Synthetic rule-editor preview. Saving is disabled."
            } else {
                "Synthetic preview only. Saving is disabled."
            };
            ui.weak(note);
        } else if !self.live || !self.connected {
            ui.add_space(8.0);
            ui.weak("Connect to Telegram to change this rule.");
        }
        if self.privacy_saving {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Saving…");
            });
        } else if let Some(error) = &self.privacy_rules_error {
            ui.add_space(8.0);
            ui.colored_label(theme.colors.attention_button_fg, error);
        }
    }

    /// Sends one privacy rule's new audience, keeping the exception lists.
    fn save_privacy_visibility(&mut self, pane: PrivacyPane, visibility: privacy::Visibility) {
        let key = pane.key().expect("rule pane has a key");
        let Some(setting) = self.privacy_rules.get(&key) else {
            return;
        };
        let request = Request::SavePrivacy {
            key,
            visibility,
            always_allow: setting.always_allow.clone(),
            never_allow: setting.never_allow.clone(),
        };
        if self.request.send(request).is_ok() {
            self.privacy_saving = true;
            self.privacy_rules_error = None;
        } else {
            self.privacy_rules_error = Some("Could not start saving.".into());
        }
    }

    /// Reads one privacy rule again, after a failed load or a retry click.
    fn request_privacy_rule(&mut self, key: privacy::PrivacyKey) {
        if self.privacy_fixture || !self.live || !self.connected {
            return;
        }
        if self.privacy_rules_pending.contains(&key) {
            return;
        }
        self.privacy_rules_error = None;
        if self.request.send(Request::PrivacySetting(key)).is_ok() {
            self.privacy_rules_pending.push(key);
        } else {
            self.privacy_rules_error = Some("Could not load privacy rules.".into());
        }
    }

    /// The read-only Sessions list: device, location and dates per
    /// authorization. Terminating sessions is not part of the first pass.
    fn privacy_sessions_body(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        if self.privacy_sessions_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Loading sessions…");
            });
        } else if let Some(error) = self.privacy_sessions_error.clone() {
            ui.colored_label(theme.colors.attention_button_fg, error);
            if ui.add(egui::Button::new("Retry")).clicked() {
                self.retry_privacy_sessions();
            }
        } else if self.privacy_sessions.is_empty() {
            ui.weak("No active sessions found.");
        }
        let sessions = self.privacy_sessions.clone();
        for (index, session) in sessions.iter().enumerate() {
            if index > 0 {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&session.device_model).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if session.current {
                        ui.colored_label(theme.colors.window_active_text_fg, "Current session");
                    }
                });
            });
            let app = if session.app_name.is_empty() {
                String::new()
            } else if session.app_version.is_empty() {
                session.app_name.clone()
            } else {
                format!("{} {}", session.app_name, session.app_version)
            };
            let mut detail = match (
                session.platform.is_empty(),
                session.system_version.is_empty(),
            ) {
                (false, false) => format!("{} · {}", session.platform, session.system_version),
                (false, true) => session.platform.clone(),
                (true, false) => session.system_version.clone(),
                (true, true) => String::new(),
            };
            if !app.is_empty() {
                if detail.is_empty() {
                    detail = app;
                } else {
                    detail = format!("{detail} · {app}");
                }
            }
            if !detail.is_empty() {
                ui.label(
                    egui::RichText::new(&detail).color(theme.colors.dialogs_text_fg),
                );
            }
            let mut location = String::new();
            if !session.region.is_empty() {
                location = session.region.clone();
            }
            if !session.country.is_empty() {
                location = if location.is_empty() {
                    session.country.clone()
                } else {
                    format!("{location}, {}", session.country)
                };
            }
            if !session.ip.is_empty() {
                location = if location.is_empty() {
                    session.ip.clone()
                } else {
                    format!("{} · {}", session.ip, location)
                };
            }
            if !location.is_empty() {
                ui.label(
                    egui::RichText::new(&location).small().color(theme.colors.dialogs_text_fg),
                );
            }
            let created = session_date(i64::from(session.date_created));
            let active = session_date(i64::from(session.date_active));
            ui.label(
                egui::RichText::new(format!("Created {created} · Last active {active}"))
                    .small()
                    .color(theme.colors.dialogs_text_fg),
            );
        }
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Signing out of other devices is not available yet.")
                .small()
                .color(theme.colors.dialogs_text_fg),
        );
    }

    fn retry_privacy_sessions(&mut self) {
        self.privacy_sessions_error = None;
        if self.privacy_fixture || !self.live || !self.connected {
            return;
        }
        if self.request.send(Request::Sessions).is_ok() {
            self.privacy_sessions_loading = true;
        } else {
            self.privacy_sessions_error = Some("Could not load sessions.".into());
        }
    }

    /// The cloud-password status card (read-only; the SRP change flow is
    /// out of scope for the first pass).
    fn privacy_cloud_password_body(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        if self.privacy_cloud_password_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Loading password status…");
            });
        } else if let Some(error) = self.privacy_cloud_password_error.clone() {
            ui.colored_label(theme.colors.attention_button_fg, error);
            if ui.add(egui::Button::new("Retry")).clicked() {
                self.retry_privacy_cloud_password();
            }
        } else if let Some(status) = &self.privacy_cloud_password {
            ui.label(
                egui::RichText::new(if status.set {
                    "A cloud password is set."
                } else {
                    "No cloud password is set."
                })
                .strong(),
            );
            if let Some(hint) = &status.hint {
                ui.label(
                    egui::RichText::new(format!("Hint: {hint}"))
                        .color(theme.colors.dialogs_text_fg),
                );
            }
            if status.has_recovery {
                ui.label(
                    egui::RichText::new("A recovery email is configured.")
                        .color(theme.colors.dialogs_text_fg),
                );
            }
            if let Some(reset_date) = status.pending_reset_date {
                let date = session_date(i64::from(reset_date));
                ui.colored_label(
                    theme.colors.attention_button_fg,
                    format!("A password reset requested from another device takes effect on {date}."),
                );
            }
        } else {
            ui.weak("Could not load the cloud password status.");
        }
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Changing the cloud password is not available yet.")
                .small()
                .color(theme.colors.dialogs_text_fg),
        );
    }

    fn retry_privacy_cloud_password(&mut self) {
        self.privacy_cloud_password_error = None;
        if self.privacy_fixture || !self.live || !self.connected {
            return;
        }
        if self.request.send(Request::CloudPassword).is_ok() {
            self.privacy_cloud_password_loading = true;
        } else {
            self.privacy_cloud_password_error =
                Some("Could not load the password status.".into());
        }
    }

    fn unblock_confirmation_window(&mut self, ctx: &egui::Context) {
        let Some(user) = self.confirm_unblock_user.clone() else {
            return;
        };
        let description = format!("Are you sure you want to unblock {}?", user.title);
        let response = crate::confirmation_dialog::show(
            ctx,
            "confirm_unblock_user",
            crate::confirmation_dialog::ConfirmationDialog {
                title: "Unblock user",
                description: &description,
                warning: None,
                note: None,
                checkbox: None,
                cancel_label: "Cancel",
                confirm_label: "Unblock",
                confirm_enabled: !self.cache_only,
                destructive: false,
            },
        );
        match response {
            crate::confirmation_dialog::Response::Open => {}
            crate::confirmation_dialog::Response::Confirmed => {
                self.confirm_unblock_user = None;
                self.blocked_users_error = None;
                self.unblock_user_pending = Some(user.id);
                if self.request.send(Request::UnblockUser(user.id)).is_err() {
                    self.unblock_user_pending = None;
                    self.blocked_users_error = Some("Could not start unblocking this user.".into());
                }
            }
            crate::confirmation_dialog::Response::Cancelled
            | crate::confirmation_dialog::Response::Dismissed => self.confirm_unblock_user = None,
        }
    }
    fn retry_contacts(&mut self) {
        self.contacts_loading = true;
        self.contacts_error = None;
        self.contacts_request_sent = false;
        self.error = None;
        if !self.request_dialogs() {
            self.contacts_loading = false;
            self.contacts_error = Some("Não foi possível iniciar a conexão.".into());
        }
    }

    fn select_contact(&mut self, contact: &actions::Contact) {
        self.contacts_open = false;
        self.archived = false;
        self.active_folder = None;
        self.chat_filter = ChatListFilter::All;
        self.search.clear();
        let dialog = contact_dialog(contact);
        if let Some(existing) = self.dialogs.iter_mut().find(|row| row.id == contact.id) {
            existing.title = dialog.title;
            existing.contact = true;
            existing.photo_id = dialog.photo_id;
            existing.presence = dialog.presence;
        } else {
            self.dialogs.push(dialog);
        }
        self.filter();
        self.open(contact.id);
    }

    fn page(&mut self, before: Option<i32>) {
        if let Some(peer) = self.peer {
            self.pending = self
                .request
                .send(Request::Page {
                    peer,
                    before,
                    revision: self.revision,
                })
                .is_ok();
        }
    }

    fn refresh(&mut self) {
        if self.request_dialogs() && let Some(peer) = self.peer {
            self.open(peer);
        }
    }

    fn request_dialogs(&mut self) -> bool {
        let sent = self.request.send(Request::Dialogs).is_ok();
        if self.live {
            self.connection_activity = if sent {
                Some(if self.connected {
                    ConnectionActivity::Updating
                } else {
                    ConnectionActivity::Connecting
                })
            } else {
                None
            };
        }
        sent
    }

    fn clear_passcode_input(&mut self, ctx: &egui::Context) {
        self.passcode_input.zeroize();
        let id = egui::Id::unique("oxigram-passcode-input");
        Self::clear_secret_widget(ctx, id);
    }

    fn clear_secret_widget(ctx: &egui::Context, id: egui::Id) {
        ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(id));
        ctx.memory_mut(|memory| {
            if memory.focused() == Some(id) {
                memory.surrender_focus(id);
                memory.stop_text_input();
            }
        });
    }

    fn clear_passcode_management_inputs(&mut self, ctx: &egui::Context) {
        self.passcode_current.0.zeroize();
        self.passcode_new.0.zeroize();
        self.passcode_confirmation.0.zeroize();
        for id in [
            egui::Id::unique("oxigram-passcode-current"),
            egui::Id::unique("oxigram-passcode-new"),
            egui::Id::unique("oxigram-passcode-confirmation"),
        ] {
            Self::clear_secret_widget(ctx, id);
        }
    }

    fn open_passcode_form(&mut self, form: PasscodeForm, ctx: &egui::Context) {
        self.clear_passcode_management_inputs(ctx);
        self.passcode_management_status = None;
        self.passcode_form = Some(form);
    }

    fn cancel_passcode_form(&mut self, ctx: &egui::Context) {
        self.clear_passcode_management_inputs(ctx);
        self.passcode_management_status = None;
        self.passcode_form = None;
        self.passcode_management_busy = false;
    }

    fn submit_passcode_management(&mut self, ctx: &egui::Context) {
        if !self.live || self.cache_only || self.locked || self.passcode_management_busy {
            self.clear_passcode_management_inputs(ctx);
            return;
        }
        let Some(form) = self.passcode_form else {
            return;
        };

        let current = std::mem::take(&mut self.passcode_current);
        let new = std::mem::take(&mut self.passcode_new);
        let confirmation = std::mem::take(&mut self.passcode_confirmation);
        self.clear_passcode_management_inputs(ctx);

        let operation = match form {
            PasscodeForm::Enable | PasscodeForm::Change => {
                if new.0 != confirmation.0 {
                    self.passcode_management_status =
                        Some(("The passcodes do not match.".into(), false));
                    return;
                }
                if !oxigram_core::vault::valid_passcode(&new.0) {
                    self.passcode_management_status =
                        Some(("Passcodes must have at least 4 characters.".into(), false));
                    return;
                }
                if form == PasscodeForm::Enable {
                    PasscodeOperation::Enable { new }
                } else {
                    if current.0.is_empty() {
                        self.passcode_management_status =
                            Some(("Enter your current passcode.".into(), false));
                        return;
                    }
                    PasscodeOperation::Change { current, new }
                }
            }
            PasscodeForm::Disable => {
                if current.0.is_empty() {
                    self.passcode_management_status =
                        Some(("Enter your current passcode.".into(), false));
                    return;
                }
                PasscodeOperation::Disable { current }
            }
        };
        drop(confirmation);
        self.passcode_management_status = None;
        self.passcode_management_busy = true;
        if self
            .request
            .send(Request::ManagePasscode(operation))
            .is_err()
        {
            self.passcode_management_busy = false;
            self.passcode_management_status = Some((
                "Passcode settings are unavailable right now.".into(),
                false,
            ));
        }
        ctx.request_repaint();
    }

    fn clear_locked_view(&mut self, ctx: &egui::Context) {
        self.dialogs.clear();
        self.filtered.clear();
        self.search.clear();
        self.contacts.clear();
        self.contacts_search.clear();
        self.contacts_loading = false;
        self.contacts_request_sent = false;
        self.contacts_loaded = false;
        self.contacts_error = None;
        self.window_title = None;
        self.folders.clear();
        self.active_folder = None;
        self.archived = false;
        self.cancel_voice();
        self.peer = None;
        let _ = self.request.send(Request::ActiveChat(None));
        self.peer_info.clear();
        self.peer_info_requested.clear();
        self.peer_info_errors.clear();
        self.my_account = None;
        self.my_account_requested = false;
        self.my_account_error = None;
        self.shared_media_pending.clear();
        self.shared_media.clear();
        self.group_members.clear();
        self.group_members_requested.clear();
        self.group_members_errors.clear();
        self.bot_commands.clear();
        self.bot_commands_requested.clear();
        self.bot_commands_errors.clear();
        self.member_search.clear();
        self.revision = self.revision.wrapping_add(1);
        self.history.clear();
        self.layout.clear();
        self.offsets.clear();
        self.offsets.push(0.0);
        self.reply_highlight = None;
        self.pending_jump = None;
        self.scroll_to_message = None;
        self.pinned = Pinned::default();
        self.revealed_spoilers.clear();
        self.history_established = false;
        self.history_latest_id = None;
        self.new_message_count = 0;
        self.new_message_ids.clear();
        self.pending = false;
        self.more = false;
        self.prepend = 0;
        self.fixture_arrivals.clear();
        self.fixture_started = None;
        self.pictures = Pictures::new();
        self.avatars.clear();
        self.avatar_order.clear();
        self.pending_avatars.clear();
        self.error = None;
        self.drawer_open = false;
        self.settings_open = false;
        self.settings_search.clear();
        self.settings_security = false;
        self.settings_shortcuts = false;
        self.shortcut_capture = None;
        self.shortcut_conflict = None;
        self.confirm_logout = false;
        self.signing_out = false;
        self.wallpaper_menu_open = false;
        self.info_open = false;
        self.shortcuts_open = false;
        self.chat_menu_open = false;
        self.info_menu_open = false;
        self.connected = false;
        self.connection_activity = None;
        self.drafts.clear();
        self.draft_stashes.clear();
        self.composing = None;
        self.editing_draft = ComposerDraft::default();
        self.closed_edit_drafts.clear();
        self.sending = None;
        self.sending_closed_edit_draft = None;
        self.attachments.clear();
        self.attachment_captions.clear();
        self.attachment_options.clear();
        self.attachment_thumbnails.clear();
        self.picker = PickerState::new(ctx);
        self.media_viewer = None;
        self.media_viewer_transform.reset(None);
        self.profile_photo_viewer = None;
        self.confirm_delete = None;
        self.confirm_unblock_user = None;
        self.unblock_user_pending = None;
        self.blocked_users.clear();
        self.blocked_users_loaded = false;
        self.forward = None;
        self.forward_query.clear();
        self.forward_target = None;
        self.selection.clear();
        self.selection_anchor = None;
        self.photo_reactions.clear();
        self.pending_photo_reactions.clear();
        self.exporting_photo = false;
        self.notice = None;
        self.report = None;
        self.report_flow = self.report_flow.wrapping_add(1);
        self.search_open = false;
        self.search_sequence = self.search_sequence.wrapping_add(1);
        self.search_pending = false;
        self.message_query.clear();
        self.search_results.clear();
        self.global_search_open = false;
        self.global_query.clear();
        self.global_sequence = self.global_sequence.wrapping_add(1);
        self.global_pending = false;
        self.global_due = None;
        self.global_error = None;
        self.global_chats.clear();
        self.global_messages.clear();
        self.global_total = 0;
        self.global_focus_requested = false;
        #[cfg(target_os = "linux")]
        {
            self.manual_clip = None;
            self.wanted_clip = None;
            self.pending_clip = None;
            self.failed_clip = None;
            self.playing = None;
        }
        self.clear_passcode_input(ctx);
        self.clear_passcode_management_inputs(ctx);
        self.passcode_form = None;
        self.passcode_management_status = None;
        self.passcode_busy = false;
        self.passcode_management_busy = false;
        ctx.memory_mut(|memory| memory.stop_text_input());
        // TextEditState includes undo history; drop it with the other transient
        // widget data so a cleared draft or search cannot be restored.
        ctx.data_mut(|data| data.clear());
    }

    fn submit_passcode(&mut self, ctx: &egui::Context) {
        if self.passcode_busy || !self.unlock_available {
            self.clear_passcode_input(ctx);
            return;
        }
        let mut passcode = std::mem::take(&mut self.passcode_input);
        let id = egui::Id::unique("oxigram-passcode-input");
        ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(id));
        ctx.memory_mut(|memory| {
            if memory.focused() == Some(id) {
                memory.surrender_focus(id);
                memory.stop_text_input();
            }
        });
        if self.passcode_lock_fixture {
            drop(PasscodeSecret(passcode));
            self.passcode_error = Some("Código incorreto. Tente novamente.".into());
            ctx.request_repaint();
            return;
        }
        if passcode.is_empty() {
            passcode.zeroize();
            self.passcode_error = Some("Digite o código para desbloquear.".into());
            return;
        }
        self.passcode_error = None;
        self.passcode_busy = true;
        if self
            .request
            .send(Request::Unlock(PasscodeSecret(std::mem::take(&mut passcode))))
            .is_err()
        {
            passcode.zeroize();
            self.passcode_busy = false;
            self.passcode_error = Some("Não foi possível verificar o código agora.".into());
        }
        passcode.zeroize();
        ctx.request_repaint();
    }

    fn update_auto_lock(&mut self, ctx: &egui::Context) {
        if self.locked || self.passcode_lock_fixture || self.passcode_autolock_fixture {
            return;
        }
        if !self.passcode_enabled {
            return;
        }
        let Some(duration) = self.auto_lock_duration.duration() else {
            return;
        };
        if self.last_user_activity.elapsed() >= duration {
            self.lock_profile(ctx);
            return;
        }
        let user_activity = ctx.input(|input| input.events.iter().any(meaningful_user_input));
        if user_activity {
            self.last_user_activity = Instant::now();
        }
        let remaining = duration.saturating_sub(self.last_user_activity.elapsed());
        ctx.request_repaint_after(remaining);
    }

    fn lock_profile(&mut self, ctx: &egui::Context) {
        if !self.passcode_enabled
            || self.passcode_lock_fixture
            || self.passcode_autolock_fixture
            || self.locked
        {
            return;
        }
        self.last_user_activity = Instant::now();
        self.locked = true;
        self.unlock_available = true;
        self.passcode_error = None;
        self.clear_locked_view(ctx);
        if self.request.send(Request::Lock).is_err() {
            self.locked = false;
            self.passcode_error = Some("Não foi possível bloquear este perfil.".into());
            let _ = self.request_dialogs();
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(update) = self.updates.try_recv() {
            if self.locked
                && !matches!(
                    &update,
                    Update::PasscodeAvailable(_)
                        | Update::PasscodeManaged(_)
                        | Update::Unlock(_)
                        | Update::LockFailed(_)
                        | Update::LockUnavailable(_)
                        | Update::Locked
                )
            {
                continue;
            }
            match update {
                Update::PasscodeAvailable(enabled) => {
                    self.passcode_enabled = enabled;
                    self.unlock_available = enabled;
                }
                Update::PasscodeManaged(Ok(enabled)) => {
                    let message = match self.passcode_form {
                        Some(PasscodeForm::Enable) => "Passcode protection enabled.",
                        Some(PasscodeForm::Change) => "Passcode changed.",
                        Some(PasscodeForm::Disable) => "Passcode protection disabled.",
                        None => "Passcode settings saved.",
                    };
                    self.passcode_enabled = enabled;
                    self.unlock_available = enabled;
                    self.passcode_management_busy = false;
                    self.passcode_management_status = Some((message.into(), true));
                    self.passcode_form = None;
                    self.clear_passcode_management_inputs(ctx);
                    self.last_user_activity = Instant::now();
                    let _ = self.request_dialogs();
                }
                Update::PasscodeManaged(Err(error)) => {
                    self.passcode_management_busy = false;
                    self.clear_passcode_management_inputs(ctx);
                    self.passcode_management_status = Some((error, false));
                }
                Update::PhoneRequired => {
                    self.qr_login_visible = false;
                    self.qr_login_path = None;
                    self.qr_login_expires = None;
                    self.qr_login_next_poll = None;
                    self.qr_login_error = None;
                    self.phone_login_stage = Some(PhoneLoginStage::EnterPhone);
                    self.login_request_pending = false;
                    self.phone_error = None;
                    self.phone_code.zeroize();
                    self.phone_code_length = None;
                    self.phone_password.zeroize();
                    self.phone_password_hint = None;
                    self.phone_sent = None;
                }
                Update::LoginNeedsKeys => {
                    self.qr_login_visible = false;
                    self.qr_login_path = None;
                    self.qr_login_expires = None;
                    self.qr_login_next_poll = None;
                    self.phone_login_stage = Some(PhoneLoginStage::NeedsKeys);
                    self.login_request_pending = false;
                }
                Update::CodeSent {
                    phone,
                    via,
                    length,
                } => {
                    self.phone_login_stage = Some(PhoneLoginStage::EnterCode);
                    self.login_request_pending = false;
                    self.phone_error = None;
                    self.phone_sent = Some((phone, via));
                    self.phone_code_length = length;
                    self.phone_code.clear();
                    self.phone_password.zeroize();
                    self.phone_password_hint = None;
                }
                Update::QrReady { path, size, expires } => {
                    self.qr_login_visible = true;
                    self.qr_login_path = Some(path);
                    self.qr_login_size = size;
                    self.qr_login_expires = Some(expires);
                    self.qr_login_next_poll = Some(Instant::now() + Duration::from_secs(5));
                    self.qr_login_error = None;
                    self.login_request_pending = false;
                    self.phone_login_stage = None;
                }
                Update::QrLoginError(message) => {
                    self.qr_login_error = Some(message);
                    self.qr_login_next_poll = None;
                    self.login_request_pending = false;
                }
                Update::LoginNeedsPassword(hint) => {
                    self.qr_login_visible = false;
                    self.qr_login_path = None;
                    self.qr_login_expires = None;
                    self.qr_login_next_poll = None;
                    self.qr_login_error = None;
                    self.phone_login_stage = Some(PhoneLoginStage::EnterPassword);
                    self.login_request_pending = false;
                    self.phone_error = None;
                    self.phone_code.zeroize();
                    self.phone_password.zeroize();
                    self.phone_password_hint = hint;
                }
                Update::LoginAuthenticated => {
                    self.qr_login_visible = false;
                    self.qr_login_path = None;
                    self.qr_login_expires = None;
                    self.qr_login_next_poll = None;
                    self.qr_login_error = None;
                    self.phone_login_stage = None;
                    self.login_request_pending = false;
                    self.phone_error = None;
                    self.connected = true;
                    self.phone_code.zeroize();
                    self.phone_password.zeroize();
                    self.phone_password_hint = None;
                    self.phone_sent = None;
                    let _ = self.request.send(Request::Dialogs);
                }
                Update::LoginError { message, stage } => {
                    self.qr_login_visible = false;
                    self.qr_login_path = None;
                    self.qr_login_expires = None;
                    self.qr_login_next_poll = None;
                    self.phone_login_stage = Some(stage);
                    self.login_request_pending = false;
                    self.phone_error = Some(message);
                    if stage == PhoneLoginStage::EnterPhone {
                        self.phone_code.zeroize();
                        self.phone_code_length = None;
                        self.phone_password.zeroize();
                        self.phone_password_hint = None;
                        self.phone_sent = None;
                    } else if stage == PhoneLoginStage::EnterPassword {
                        self.phone_password.zeroize();
                    }
                }
                Update::Unlock(Ok(())) => {
                    self.passcode_busy = false;
                    self.passcode_error = None;
                    self.locked = false;
                    self.last_user_activity = Instant::now();
                    self.clear_passcode_input(ctx);
                    let _ = self.request_dialogs();
                }
                Update::Unlock(Err(error)) => {
                    self.passcode_busy = false;
                    self.clear_passcode_input(ctx);
                    self.passcode_error = Some(error);
                }
                Update::ProxyUpdated(result) => {
                    self.proxy_apply_pending = false;
                    if let Some(selection) = self.proxy_pending_selection.take() {
                        let remove = self.proxy_pending_remove.take();
                        match result {
                            Ok(()) => {
                                self.finish_proxy_change(selection, remove);
                                self.proxy_message = Some((
                                    if selection.is_some() {
                                        "Saved. Reconnect to use the selected route; connection was not checked.".into()
                                    } else {
                                        "Proxy disabled. Connection was not checked.".into()
                                    },
                                    true,
                                ));
                            }
                            Err(error) => {
                                self.proxy_message = Some((
                                    format!("Could not save proxy settings: {error}"),
                                    false,
                                ));
                            }
                        }
                    }
                }
                Update::LockFailed(error) => {
                    self.locked = false;
                    self.passcode_busy = false;
                    self.error = Some(format!("Não foi possível bloquear o perfil. {error}"));
                    self.passcode_error = None;
                    let _ = self.request_dialogs();
                }
                Update::LockUnavailable(error) => {
                    self.connection_activity = None;
                    self.locked = true;
                    self.unlock_available = false;
                    self.passcode_error = Some(error);
                    self.clear_locked_view(ctx);
                }
                Update::CachedDialogs(dialogs) => {
                    self.dialogs = dialogs;
                    self.filter();
                }
                Update::Dialogs(Ok(dialogs)) => {
                    self.connection_activity = None;
                    self.dialogs = dialogs;
                    self.filter();
                }
                Update::Dialogs(Err(err)) => {
                    self.connection_activity = None;
                    self.error = Some(err);
                }
                Update::CacheSize(size) => {
                    self.media_cache_size = Some(size);
                    self.media_cache_loading = false;
                }
                Update::CacheCleared(size) => {
                    self.media_cache_size = Some(size);
                    self.media_cache_loading = false;
                    self.media_cache_clearing = false;
                    self.notify(format!(
                        "Media cache cleared · {} remaining",
                        format_cache_size(size)
                    ));
                }
                Update::Contacts(result) => {
                    self.contacts_request_sent = false;
                    self.contacts_loading = false;
                    match result {
                        Ok(mut contacts) => {
                            sort_contacts(&mut contacts);
                            self.contacts = contacts;
                            self.contacts_loaded = true;
                            self.contacts_error = None;
                        }
                        Err(error) => self.contacts_error = Some(error),
                    }
                }
                Update::BlockedUsers(result) => {
                    self.blocked_users_request_sent = false;
                    self.blocked_users_loading = false;
                    match result {
                        Ok(users) => {
                            self.blocked_users = users;
                            self.blocked_users_loaded = true;
                            self.blocked_users_error = None;
                        }
                        Err(error) => self.blocked_users_error = Some(error),
                    }
                }
                Update::UnblockedUser(peer, result) => {
                    self.unblock_user_pending = None;
                    match result {
                        Ok(()) => {
                            if let Some(index) =
                                self.blocked_users.iter().position(|user| user.id == peer)
                            {
                                let user = self.blocked_users.remove(index);
                                self.notify(format!("{} unblocked", user.title));
                            }
                        }
                        Err(error) => self.blocked_users_error = Some(error),
                    }
                }
                Update::PrivacySetting(key, result) => {
                    self.privacy_rules_pending
                        .retain(|pending| *pending != key);
                    match result {
                        Ok(setting) => {
                            self.privacy_rules.insert(key, setting);
                            self.privacy_rules_error = None;
                        }
                        Err(error) => self.privacy_rules_error = Some(error),
                    }
                }
                Update::PrivacySaved(key, result) => {
                    self.privacy_saving = false;
                    match result {
                        Ok(setting) => {
                            self.privacy_rules.insert(key, setting);
                            self.privacy_pane = None;
                            self.notify("Privacy rule updated");
                        }
                        Err(error) => self.privacy_rules_error = Some(error),
                    }
                }
                Update::Sessions(result) => {
                    self.privacy_sessions_loading = false;
                    self.privacy_sessions_requested = true;
                    match result {
                        Ok(rows) => {
                            self.privacy_sessions = rows;
                            self.privacy_sessions_error = None;
                        }
                        Err(error) => self.privacy_sessions_error = Some(error),
                    }
                }
                Update::CloudPassword(result) => {
                    self.privacy_cloud_password_loading = false;
                    self.privacy_cloud_password_requested = true;
                    match result {
                        Ok(status) => {
                            self.privacy_cloud_password = Some(status);
                            self.privacy_cloud_password_error = None;
                        }
                        Err(error) => self.privacy_cloud_password_error = Some(error),
                    }
                }
                Update::Folders(Ok(folders)) => {
                    self.folders = folders;
                    if self
                        .active_folder
                        .is_some_and(|id| !self.folders.iter().any(|folder| folder.id == id))
                    {
                        self.active_folder = None;
                    }
                    self.chat_filter = ChatListFilter::All;
                    self.archived = false;
                    self.filter();
                }
                Update::Folders(Err(err)) => self.error = Some(err),
                Update::FolderSaved(result) => {
                    self.folder_save_pending = false;
                    match result {
                        Ok(folders) => {
                            self.folders = folders;
                            if self
                                .active_folder
                                .is_some_and(|id| !self.folders.iter().any(|folder| folder.id == id))
                            {
                                self.active_folder = None;
                            }
                            self.folder_editor = None;
                            self.filter();
                            self.notify("Folder saved to Telegram.");
                        }
                        Err(error) => {
                            if let Some(editor) = self.folder_editor.as_mut() {
                                editor.error = Some(error);
                            }
                        }
                    }
                }
                Update::PeerInfo(peer, result) => match result {
                    Ok(info) => {
                        self.peer_info.insert(peer, info);
                        self.peer_info_errors.remove(&peer);
                    }
                    Err(error) => {
                        self.peer_info_errors.insert(peer, error);
                    }
                },
                Update::MyAccount(result) => match result {
                    Ok(profile) => {
                        self.my_account = Some(profile);
                        self.my_account_error = None;
                    }
                    Err(error) => self.my_account_error = Some(error),
                },
                Update::GroupMembers(peer, result) => match result {
                    Ok(members) => {
                        self.group_members.insert(peer, members);
                        self.group_members_errors.remove(&peer);
                    }
                    Err(error) => {
                        self.group_members_errors.insert(peer, error);
                    }
                },
                Update::SendAsPeers(peer, result) => {
                    self.send_as_requested.remove(&peer);
                    match result {
                        Ok(identities) => {
                            let selection_is_allowed =
                                self.send_as_selection.get(&peer).is_some_and(|selected| {
                                    identities.iter().any(|identity| identity.id == *selected)
                                });
                            if !selection_is_allowed {
                                let default = default_send_as_id(&identities, peer);
                                if let Some(default) = default {
                                    self.send_as_selection.insert(peer, default);
                                } else {
                                    self.send_as_selection.remove(&peer);
                                }
                            }
                            self.send_as_errors.remove(&peer);
                            self.send_as_identities.insert(peer, identities);
                        }
                        Err(error) => {
                            self.send_as_errors.insert(peer, error);
                        }
                    }
                }
                Update::BotCommands(peer, result) => match result {
                    Ok(commands) => {
                        self.bot_commands.insert(peer, commands);
                        self.bot_commands_errors.remove(&peer);
                    }
                    Err(error) => {
                        self.bot_commands_errors.insert(peer, error);
                    }
                },
                Update::Page {
                    revision,
                    before,
                    rows,
                } if revision == self.revision => {
                    self.pending = false;
                    self.connection_activity = None;
                    match rows {
                        Ok(mut rows) => {
                            let establish_history = !self.history_established;
                            if let Some(peer) = self.peer.filter(|_| rows.iter().any(image_message))
                            {
                                self.load_photo_reactions(peer);
                            }
                            self.more = rows.len() == PAGE_SIZE;
                            if before.is_some() {
                                rows.retain(|row| {
                                    self.history
                                        .binary_search_by_key(&row.id, |r| r.id)
                                        .is_err()
                                });
                                self.prepend = rows.len();
                                rows.reverse();
                                self.history.splice(0..0, rows);
                            } else {
                                for row in rows {
                                    self.upsert(row);
                                }
                            }
                            if establish_history {
                                self.history_established = true;
                                self.history_latest_id = self.history.last().map(|row| row.id);
                                self.new_message_count = 0;
                                self.new_message_ids.clear();
                            }
                            self.finish_pending_jump(ctx);
                        }
                        Err(err) => {
                            self.pending_jump = None;
                            self.error = Some(err);
                        }
                    }
                }
                Update::Avatar(key, image) => {
                    self.pending_avatars.remove(&key);
                    self.avatars.insert(
                        key,
                        image.map(|image| {
                            ctx.load_texture("foto do chat", image, TextureOptions::LINEAR)
                        }),
                    );
                    self.avatar_order.push_back(key);
                    if self.avatar_order.len() > 160
                        && let Some(old) = self.avatar_order.pop_front()
                    {
                        self.avatars.remove(&old);
                    }
                }
                Update::PickedAttachment { peer, paths } => self.queue_attachments(peer, paths),
                Update::PickerMedia(tab, result) => {
                    self.picker.pending.remove(&tab);
                    match result {
                        Ok(media) => {
                            self.picker.loaded.insert(tab);
                            self.picker.media.insert(tab, media);
                            self.picker.error = None;
                        }
                        Err(error) => self.picker.error = Some(error),
                    }
                }
                Update::PickerStickerSets(result) => {
                    self.picker.sets_pending = false;
                    match result {
                        Ok(sets) => {
                            self.picker.loaded.insert(PickerTab::Stickers);
                            self.picker.sticker_sets = Some(sets);
                            self.picker.error = None;
                        }
                        Err(_) => {
                            // Fall back to the flat saved-sticker list.
                            if self.picker.pending.insert(PickerTab::Stickers) {
                                let _ = self
                                    .request
                                    .send(Request::PickerMedia(PickerTab::Stickers));
                            }
                        }
                    }
                }
                Update::PickerThumbnail(id, image) => {
                    self.picker.pending_thumbnails.remove(&id);
                    if let Some(image) = image {
                        self.picker.thumbnails.insert(
                            id,
                            ctx.load_texture("mídia do seletor", image, TextureOptions::LINEAR),
                        );
                    }
                }
                Update::Image(key, image) => self.pictures.finish(ctx, key, image),
                Update::DownloadProgress(key, received) => {
                    if let Some(received) = received {
                        self.download_progress
                            .insert(key, DownloadProgress { received });
                    } else {
                        self.download_progress.remove(&key);
                    }
                }
                #[cfg(target_os = "linux")]
                Update::Clip(key, result) => {
                    self.pending_clip = None;
                    self.download_progress.remove(&key);
                    if self.wanted_clip == Some(key) {
                        match result.and_then(|clip| {
                            crate::chat_playback::Playback::open(clip, self.video_muted)
                        }) {
                            Ok(mut player) => {
                                player.set_rate(self.video_speed);
                                player.set_volume(self.video_volume);
                                self.playing = Some((key, player));
                            }
                            Err(_) => self.failed_clip = Some(key),
                        }
                    }
                }
                Update::Connected(result) => {
                    self.connected = result.is_ok();
                    self.connection_activity = if self.connected {
                        Some(ConnectionActivity::Updating)
                    } else {
                        None
                    };
                    self.error = result.err();
                    if !self.connected && self.voice.as_ref().is_some_and(|voice| {
                        matches!(&voice.state, VoiceState::Recording(_))
                    }) {
                        self.cancel_voice();
                    }
                    if self.connected
                        && self.global_search_open
                        && self.global_query.trim().chars().count() >= 2
                    {
                        self.global_error = None;
                        self.global_due = Some(Instant::now());
                    }
                    if self.connected && let Some(peer) = self.peer {
                        self.load_pinned(peer);
                    }
                    if self.connected && self.contacts_open {
                        self.request_contacts();
                    } else if !self.connected && self.contacts_loading {
                        self.contacts_loading = false;
                        self.contacts_error = self.error.clone();
                    }
                }
                Update::SignedOut(result) => match result {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(error) => {
                        self.signing_out = false;
                        self.confirm_logout = false;
                        self.error = Some(format!("Não foi possível sair da conta. {error}"));
                    }
                },
                Update::Search { sequence, rows } if self.search_sequence == sequence => {
                    self.search_pending = false;
                    match rows {
                        Ok(rows) => {
                            // Jump to the newest match, as tdesktop does on search.
                            if let Some(row) = rows.first()
                                && self.search_open
                                && Some(row.peer_id) == self.peer
                            {
                                let (peer, id) = (row.peer_id, row.id);
                                self.search_active = Some((id, 0));
                                self.navigate_to_message(peer, id, ctx);
                            }
                            self.search_results = rows;
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                Update::GlobalSearch { sequence, results } if sequence == self.global_sequence => {
                    self.global_pending = false;
                    self.global_error = None;
                    match results {
                        Ok(GlobalSearchResults::Chats(chats)) => self.global_chats = chats,
                        Ok(GlobalSearchResults::Messages(messages, total)) => {
                            self.global_messages = messages;
                            self.global_total = total;
                        }
                        Err(error) => self.global_error = Some(error),
                    }
                }
                Update::SharedMedia {
                    peer,
                    tab,
                    sequence,
                    rows,
                } if self.shared_media_pending.get(&(peer, tab)) == Some(&sequence) => {
                    self.shared_media_pending.remove(&(peer, tab));
                    self.shared_media.insert((peer, tab), rows);
                }
                Update::Pinned(peer, result) if self.peer == Some(peer) => match result {
                    Ok(rows) => self.pinned = Pinned::from_rows(rows),
                    Err(error) => self.error = Some(error),
                },
                Update::ScheduledMessages(peer, result) if self.peer == Some(peer) => {
                    self.scheduled = Some(result);
                }
                Update::Discussion { peer, result } if self.peer == Some(peer) => match result {
                    Ok((chat, message)) => {
                        // The post remembered on the chip click now pins over
                        // the discussion; open() resets it, so carry it over.
                        let mut header = self.discussion_header.take();
                        self.open(chat);
                        if let Some(header) = header.as_mut() {
                            header.chat = Some(chat);
                            let _ = self.request.send(Request::DiscussionRoot {
                                peer: header.peer,
                                id: header.id,
                            });
                        }
                        self.discussion_header = header;
                        self.navigate_to_message(chat, message, ctx);
                    }
                    Err(error) => {
                        self.discussion_header = None;
                        self.error = Some(error);
                    }
                },
                Update::DiscussionRoot {
                    peer,
                    id,
                    result,
                } => {
                    if let Some(header) = self.discussion_header.as_mut()
                        && header.peer == peer
                        && header.id == id
                    {
                        match result {
                            Ok(row) => header.post = Some(row),
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                Update::PollResults(result) => match result {
                    Ok(row) => self.upsert(row),
                    Err(error) => self.error = Some(error),
                },
                Update::Event(events) => {
                    for event in events {
                        self.event(event);
                    }
                }
                Update::Sent { peer, result } => {
                    self.sending = None;
                    let closed_edit_draft = self.sending_closed_edit_draft.take() == Some(peer);
                    match result {
                        Ok(row) => {
                            // The optimistic row leaves once the server named
                            // the message; the acknowledged row replaces it.
                            self.clear_transient_sends(peer);
                            if row.is_some() {
                                if closed_edit_draft {
                                    self.closed_edit_drafts.remove(&peer);
                                } else {
                                    self.drafts.remove(&peer);
                                }
                                self.attachments.remove(&peer);
                                self.attachment_captions.remove(&peer);
                            }
                            if self.peer == Some(peer) {
                                self.composing = None;
                                if let Some(row) = row {
                                    self.upsert(row);
                                }
                                self.force_latest = true;
                            }
                        }
                        Err(error) => {
                            self.fail_pending_send(peer);
                            self.error = Some(error);
                        }
                    }
                }
                Update::PollSent { peer, result } => {
                    self.sending = None;
                    match result {
                        Ok(row) => {
                            self.poll_composer = None;
                            if self.peer == Some(peer) {
                                self.composing = None;
                                self.upsert(row);
                                self.force_latest = true;
                            }
                        }
                        Err(error) => {
                            if let Some(composer) = self.poll_composer.as_mut() {
                                composer.waiting = false;
                                composer.error = Some(error);
                            } else {
                                self.error = Some(error);
                            }
                        }
                    }
                }
                Update::SentAttachments { peer, result } => {
                    self.sending = None;
                    let closed_edit_draft = self.sending_closed_edit_draft.take() == Some(peer);
                    match result {
                        Ok(rows) => {
                            if closed_edit_draft {
                                self.closed_edit_drafts.remove(&peer);
                            } else {
                                self.drafts.remove(&peer);
                            }
                            self.attachments.remove(&peer);
                            self.attachment_captions.remove(&peer);
                            self.attachment_options.remove(&peer);
                            self.attachment_thumbnails.clear();
                            if self.peer == Some(peer) {
                                self.composing = None;
                                for row in rows {
                                    self.upsert(row);
                                }
                                self.force_latest = true;
                            }
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                Update::VoicePrepared { peer, sequence, result }
                    if self.voice.as_ref().is_some_and(|voice| {
                        voice.peer == peer
                            && voice.sequence == sequence
                            && matches!(&voice.state, VoiceState::Preparing { .. })
                    }) => match result {
                        Ok(encoded) => {
                            if let Some(voice) = &mut self.voice {
                                voice.state = VoiceState::Preview(VoicePreview {
                                    duration: encoded.duration,
                                    bars: crate::voice_recording::waveform_bars(&encoded.waveform, 42),
                                    encoded: Some(encoded),
                                });
                            }
                        }
                        Err(error) => {
                            self.voice = None;
                            self.error = Some(format!("Não foi possível preparar o áudio. {error}"));
                        }
                    },
                Update::VoiceSent { peer, sequence, result } => {
                    self.sending = None;
                    let current = self.voice.as_ref().is_some_and(|voice| {
                        voice.peer == peer
                            && voice.sequence == sequence
                            && matches!(&voice.state, VoiceState::Sending(_))
                    });
                    let reply = self.voice.as_ref()
                        .filter(|voice| voice.peer == peer && voice.sequence == sequence)
                        .and_then(|voice| voice.reply);
                    match result {
                        Ok(row) => {
                            if current {
                                self.voice = None;
                            }
                            if self.peer == Some(peer) {
                                self.upsert(row);
                                self.force_latest = true;
                                if reply.is_some_and(|id| self.composing == Some((id, false))) {
                                    self.composing = None;
                                }
                            }
                        }
                        Err(error) => {
                            if current {
                                if let Some(draft) = self.voice.take() {
                                    let VoiceDraft { peer, sequence, reply, state } = draft;
                                    let state = match state {
                                        VoiceState::Sending(preview) => VoiceState::Preview(preview),
                                        state => state,
                                    };
                                    self.voice = Some(VoiceDraft { peer, sequence, reply, state });
                                }
                            }
                            self.error = Some(error);
                        }
                    }
                }
                Update::Action(result) => {
                    if let Err(error) = result {
                        self.error = Some(error);
                    }
                }
                Update::PhotoReactions(peer, result) => {
                    self.pending_photo_reactions.remove(&peer);
                    if let Ok(reactions) = result {
                        self.photo_reactions.insert(peer, reactions);
                    }
                }
                Update::DocumentSaved(key, result) => {
                    self.document_download = None;
                    self.download_progress.remove(&key);
                    match result {
                        Ok(Some(path)) => {
                            self.notify(format!("Arquivo salvo em {}", path.display()))
                        }
                        Ok(None) => self.notify("Download cancelado"),
                        Err(error) => {
                            self.notify(format!("Não foi possível salvar o arquivo: {error}"))
                        }
                    }
                }
                Update::PhotoExport(key, result) => {
                    self.exporting_photo = false;
                    self.download_progress.remove(&key);
                    match result {
                        Ok(PhotoExport::Copied(image)) => {
                            ctx.copy_image(image);
                            self.notify("Imagem copiada");
                        }
                        Ok(PhotoExport::Saved) => self.notify("Imagem salva"),
                        Ok(PhotoExport::Cancelled) => {}
                        Err(error) => {
                            self.error =
                                Some(format!("Não foi possível exportar a imagem. {error}"))
                        }
                    }
                }
                Update::MessageLink(result) => match result {
                    Ok(link) => {
                        ctx.copy_text(link);
                        self.notify("Link da mensagem copiado");
                    }
                    Err(error) => {
                        self.error = Some(format!("Não foi possível copiar o link. {error}"))
                    }
                },
                Update::ButtonAnswer(result) => {
                    match result {
                    Ok(answer) => {
                        if let Some(url) = answer.url.as_deref().filter(|url| {
                            url.starts_with("https://") || url.starts_with("http://")
                        }) {
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                        if let Some(message) = answer.message {
                            self.notify(message);
                        }
                    }
                    Err(error) => self.error = Some(error),
                    }
                }
                Update::Report(flow, result) => {
                    if let Some(report) = self.report.as_mut().filter(|report| report.flow == flow)
                    {
                        report.waiting = false;
                        match result {
                            Ok(actions::ReportStep::Reported) => {
                                self.report = None;
                                self.notify("Denúncia enviada");
                            }
                            Ok(step) => {
                                report.step = Some(step);
                                report.choice = None;
                                report.comment.clear();
                            }
                            Err(error) => report.error = Some(error),
                        }
                    }
                }
                Update::Locked => {
                    self.connection_activity = None;
                    self.locked = true;
                    self.passcode_busy = false;
                    self.passcode_error = (!self.unlock_available).then(|| {
                        "Abra este perfil no cliente Oxigram para desbloqueá-lo.".into()
                    });
                    self.clear_locked_view(ctx);
                }
                _ => {}
            }
        }
        self.prune_dialog_typing(ctx);
    }

    fn update_dialog_typing(&mut self, peer_id: i64, user_id: i64, action: &'static str) {
        if action == "cancel" {
            let empty = if let Some(entries) = self.dialog_typing.get_mut(&peer_id) {
                entries.retain(|entry| entry.user_id != user_id);
                entries.is_empty()
            } else {
                false
            };
            if empty {
                self.dialog_typing.remove(&peer_id);
            }
            return;
        }

        let Some(dialog) = self.dialogs.iter().find(|dialog| dialog.id == peer_id) else {
            return;
        };
        if dialog.kind == "saved" {
            return;
        }
        let last_id = dialog.last_id;
        let entries = self.dialog_typing.entry(peer_id).or_default();
        if let Some(entry) = entries.iter_mut().find(|entry| entry.user_id == user_id) {
            entry.action = action;
            entry.last_id = last_id;
            entry.updated_at = Instant::now();
        } else {
            entries.push(DialogTyping {
                user_id,
                action,
                last_id,
                updated_at: Instant::now(),
            });
        }
    }

    fn prune_dialog_typing(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.chat_header_fixture {
            // Keep the demo activity on screen instead of expiring.
            for entries in self.dialog_typing.values_mut() {
                for entry in entries {
                    entry.updated_at = now;
                }
            }
        }
        let latest_ids: HashMap<i64, i32> = self
            .dialogs
            .iter()
            .map(|dialog| (dialog.id, dialog.last_id))
            .collect();
        for (peer_id, entries) in &mut self.dialog_typing {
            let last_id = latest_ids.get(peer_id);
            entries.retain(|entry| {
                last_id == Some(&entry.last_id)
                    && now.saturating_duration_since(entry.updated_at) < DIALOG_TYPING_TTL
            });
        }
        self.dialog_typing.retain(|_, entries| !entries.is_empty());

        let next_expiry = self
            .dialog_typing
            .values()
            .flatten()
            .map(|entry| {
                DIALOG_TYPING_TTL.saturating_sub(now.saturating_duration_since(entry.updated_at))
            })
            .min();
        if let Some(delay) = next_expiry {
            ctx.request_repaint_after(delay);
        }
    }

    fn dialog_typing_preview(&self, dialog: &DialogRow) -> Option<String> {
        if dialog.kind == "saved" {
            return None;
        }
        let now = Instant::now();
        self.dialog_typing
            .get(&dialog.id)?
            .iter()
            .filter(|entry| {
                entry.last_id == dialog.last_id
                    && now.saturating_duration_since(entry.updated_at) < DIALOG_TYPING_TTL
            })
            .max_by_key(|entry| entry.updated_at)
            .map(|entry| format!("{}…", typing_phrase(entry.action)))
    }

    /// The open chat's subtitle while someone is active, as in tdesktop:
    /// private chats show the bare action, groups name who is doing it.
    fn chat_typing_status(&self, dialog: &DialogRow) -> Option<String> {
        if dialog.kind == "saved" {
            return None;
        }
        let now = Instant::now();
        let entries = self
            .dialog_typing
            .get(&dialog.id)?
            .iter()
            .filter(|entry| {
                entry.last_id == dialog.last_id
                    && now.saturating_duration_since(entry.updated_at) < DIALOG_TYPING_TTL
            })
            .collect::<Vec<_>>();
        let latest = entries.iter().max_by_key(|entry| entry.updated_at)?;
        let phrase = typing_phrase(latest.action);
        if !matches!(dialog.kind.as_str(), "group" | "supergroup") {
            return Some(format!("{phrase}…"));
        }
        let mut names = entries
            .iter()
            .filter_map(|entry| self.typing_user_name(dialog.id, entry.user_id))
            .collect::<Vec<_>>();
        names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
        match names.len() {
            0 => Some(format!("{phrase}…")),
            1 => Some(format!("{} está {phrase}…", names[0])),
            2 => Some(format!("{} e {} estão {phrase}…", names[0], names[1])),
            _ => Some(format!("Vários estão {phrase}…")),
        }
    }

    /// A typing participant's display name, from the loaded member list or
    /// any recent message they sent in the open history.
    fn typing_user_name(&self, peer: i64, user_id: i64) -> Option<String> {
        if let Some(member) = self
            .group_members
            .get(&peer)
            .and_then(|members| members.iter().find(|member| member.id == user_id))
        {
            return Some(member.name.clone());
        }
        self.history
            .iter()
            .rev()
            .find(|row| {
                row.peer_id == peer && row.sender_id == Some(user_id) && !row.sender_name.is_empty()
            })
            .map(|row| row.sender_name.clone())
    }

    fn upsert(&mut self, row: MessageRow) {
        if self.peer != Some(row.peer_id) {
            return;
        }
        match self.history.binary_search_by_key(&row.id, |row| row.id) {
            Ok(index) => self.history[index] = row,
            Err(index) => self.history.insert(index, row),
        }
        self.layout.clear();
    }

    /// Send state shown for a dialog's last message: the pending clock while
    /// a send is in flight, the failed "!" after a refusal, ticks otherwise.
    /// Read by the chat-list row paint, which the send-state painters serve.
    #[allow(dead_code)]
    fn dialog_send_state(&self, peer: i64) -> chats::SendState {
        if self.failed_sends.contains_key(&peer) {
            chats::SendState::Failed
        } else if self.sending == Some(peer) {
            chats::SendState::Pending
        } else {
            chats::SendState::Sent
        }
    }

    /// Enters an outgoing text message as a pending bubble, like tdesktop's
    /// optimistic send: the bubble carries the clock until the server names
    /// the message in `Update::Sent`. Only the composer's immediate send
    /// does this; voice, stickers and attachments keep their own progress
    /// UIs.
    fn begin_pending_send(&mut self, peer: i64, text: String, reply: Option<i32>) {
        if self.peer != Some(peer) {
            return;
        }
        let row = MessageRow {
            id: self.history.last().map_or(1, |row| row.id.max(0) + 1),
            peer_id: peer,
            sender_id: None,
            sender_name: "Você".into(),
            sender_photo: None,
            unread_mention: false,
            sender_rank: String::new(),
            date: Local::now().timestamp(),
            // The markup markers only become entities on the acknowledged
            // row, so the optimistic bubble shows the plain text as typed.
            text: oxigram_core::markup::parse(&text).0,
            kind: "text".into(),
            special_media: None,
            outgoing: true,
            edited: false,
            send_state: chats::SendState::Pending,
            image_w: 0,
            image_h: 0,
            file_name: String::new(),
            file_size: 0,
            playable: false,
            duration: 0,
            waveform: Vec::new(),
            track: String::new(),
            grouped_id: None,
            reactions: Vec::new(),
            reply_to_id: reply,
            comments: 0,
            entities: Vec::new(),
            web: None,
            buttons: Vec::new(),
            poll: None,
        };
        self.upsert(row);
    }

    /// Drops a peer's transient rows and failure entry once the session
    /// confirms the send (or the chat state resets).
    fn clear_transient_sends(&mut self, peer: i64) {
        self.failed_sends.remove(&peer);
        if self.peer != Some(peer) {
            return;
        }
        let before = self.history.len();
        self.history
            .retain(|row| row.peer_id != peer || !row.send_state.is_transient());
        if self.history.len() != before {
            self.layout.clear();
        }
    }

    /// A send was refused: its pending bubble becomes the failed "!" and the
    /// text is kept for the retry click. Without a pending bubble (the chat
    /// was switched away mid-send) there is nothing to mark.
    fn fail_pending_send(&mut self, peer: i64) {
        let failed = self
            .history
            .iter_mut()
            .find(|row| row.peer_id == peer && row.send_state == chats::SendState::Pending)
            .map(|row| {
                row.send_state = chats::SendState::Failed;
                (row.text.clone(), row.reply_to_id)
            });
        if let Some((text, reply)) = failed {
            self.layout.clear();
            self.failed_sends
                .entry(peer)
                .or_insert(FailedSend { text, reply });
        }
    }

    /// The failed "!" click: retries the send through the same request the
    /// composer uses, turning the bubble back into the pending clock. If the
    /// request cannot be issued the bubble stays failed and a toast explains.
    fn retry_failed_send(&mut self, peer: i64) {
        let Some(send) = self.failed_sends.remove(&peer) else {
            return;
        };
        if let Some(row) = self
            .history
            .iter_mut()
            .find(|row| row.peer_id == peer && row.send_state == chats::SendState::Failed)
        {
            row.send_state = chats::SendState::Pending;
            self.layout.clear();
        }
        // The request consumes the text; the retry keeps its copy in case the
        // request cannot be issued at all.
        let dispatch = self.request.send(Request::Send {
            peer,
            text: send.text.clone(),
            reply: send.reply,
            schedule_date: None,
            send_as_id: None,
        });
        if dispatch.is_ok() {
            self.sending = Some(peer);
        } else {
            if let Some(row) = self
                .history
                .iter_mut()
                .find(|row| row.peer_id == peer && row.send_state == chats::SendState::Pending)
            {
                row.send_state = chats::SendState::Failed;
                self.layout.clear();
            }
            self.failed_sends.insert(peer, send);
            self.notify("Não foi possível enviar a mensagem. Tente novamente.");
        }
    }

    fn event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Typing {
                peer_id,
                user_id,
                action,
            } => self.update_dialog_typing(peer_id, user_id, action),
            UiEvent::Message { message, .. } => {
                let peer_id = message.peer_id;
                self.dialog_typing.remove(&peer_id);
                let message_id = message.id;
                let is_new_incoming = self.peer == Some(peer_id)
                    && !message.outgoing
                    && !self.at_bottom
                    && self.history_established
                    && self
                        .history_latest_id
                        .is_none_or(|latest_id| message_id > latest_id)
                    && !self.new_message_ids.contains(&message_id);
                if is_new_incoming {
                    self.new_message_ids.insert(message_id);
                    self.new_message_count = self.new_message_ids.len();
                }
                if self.peer == Some(peer_id) && self.at_bottom {
                    self.force_latest = true;
                }
                if let Some(dialog) = self
                    .dialogs
                    .iter_mut()
                    .find(|row| row.id == peer_id)
                {
                    dialog.last_text =
                        chats::mask_spoilers(&message.text, &message.entities).into_owned();
                    dialog.last_date = message.date;
                    dialog.last_id = message.id;
                    if self.peer != Some(peer_id) && !message.outgoing {
                        dialog.unread = dialog.unread.saturating_add(1);
                    }
                }
                self.upsert(message);
            }
            UiEvent::Edited { message } => self.upsert(message),
            UiEvent::Pinned { peer_id } if self.peer == Some(peer_id) => {
                self.pinned = Pinned::default();
                self.load_pinned(peer_id);
            }
            UiEvent::Deleted { peer_id, ids } if peer_id.is_none() || peer_id == self.peer => {
                if peer_id.is_some() || self.peer.is_some_and(|peer| !channel_peer(peer)) {
                    self.selection.retain(|id| !ids.contains(id));
                    if self.selection.is_empty() {
                        self.selection_anchor = None;
                    }
                }
                self.history.retain(|row| {
                    !ids.contains(&row.id)
                        || (peer_id.is_none() && row.peer_id <= -1_000_000_000_000)
                });
                self.layout.clear();
            }
            UiEvent::ReadOutbox { peer_id, max_id } => {
                if let Some(dialog) = self.dialogs.iter_mut().find(|row| row.id == peer_id) {
                    dialog.read_outbox = dialog.read_outbox.max(max_id);
                }
            }
            UiEvent::ReadInbox { peer_id, unread, max_id } => {
                let mut boundary_changed = false;
                if let Some(dialog) = self.dialogs.iter_mut().find(|row| row.id == peer_id) {
                    dialog.unread = unread;
                    let next_boundary = Some(dialog.read_inbox.map_or(max_id, |id| id.max(max_id)));
                    boundary_changed = dialog.read_inbox != next_boundary;
                    dialog.read_inbox = next_boundary;
                }
                if boundary_changed && self.peer == Some(peer_id) {
                    self.layout.clear();
                }
            }
            UiEvent::Reactions {
                peer_id,
                id,
                reactions,
            } if self.peer == Some(peer_id) => {
                if let Ok(index) = self.history.binary_search_by_key(&id, |row| row.id) {
                    self.history[index].reactions = reactions;
                    self.layout.clear();
                }
            }
            _ => {}
        }
    }

    fn notify(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now() + TOAST_FOR));
    }

    fn queue_attachments(&mut self, peer: i64, paths: Vec<PathBuf>) {
        let full = Self::append_attachments(self.attachments.entry(peer).or_default(), paths);
        if let Some(queue) = self
            .attachments
            .get(&peer)
            .filter(|queue| !queue.is_empty())
        {
            sync_attachment_captions(self.attachment_captions.entry(peer).or_default(), queue);
            clamp_attachment_options(self.attachment_options.entry(peer).or_default(), queue);
        } else {
            self.attachments.remove(&peer);
            self.attachment_captions.remove(&peer);
            self.attachment_options.remove(&peer);
            self.attachment_thumbnails.clear();
        }
        if full {
            self.notify(format!("A fila aceita até {MAX_ATTACHMENT_FILES} arquivos."));
        }
    }

    fn append_attachments(queue: &mut Vec<PathBuf>, paths: Vec<PathBuf>) -> bool {
        let mut full = false;
        for path in paths {
            if queue.iter().any(|queued| queued == &path) {
                continue;
            }
            if queue.len() == MAX_ATTACHMENT_FILES {
                full = true;
                break;
            }
            queue.push(path);
        }
        full
    }

    fn cache_size_label(&self) -> String {
        if self.cache_only {
            format_cache_size(DEMO_CACHE_SIZE)
        } else if self.media_cache_loading {
            "Calculating…".to_owned()
        } else {
            self.media_cache_size
                .map(format_cache_size)
                .unwrap_or_else(|| "Not loaded".to_owned())
        }
    }

    /// Round "@" above the composer while the open chat has unread mentions; marks them read.
    fn mention_button(&mut self, ctx: &egui::Context, history_rect: Rect) {
        let mentioned = self.peer.is_some_and(|peer| {
            self.dialogs
                .iter()
                .any(|row| row.id == peer && row.details.unread_mentions > 0)
        });
        if !mentioned {
            return;
        }
        let theme = crate::theme::current(ctx);
        let position = pos2(
            history_rect.left() + 16.0,
            (history_rect.bottom() - 54.0).max(history_rect.top() + 8.0),
        );
        let clicked = egui::Area::new(egui::Id::unique(("history-mentions", self.peer)))
            .order(egui::Order::Foreground)
            .fixed_pos(position)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(42.0, 42.0), egui::Sense::click());
                ui.painter().circle_filled(
                    rect.center(),
                    21.0,
                    if response.hovered() {
                        theme.colors.active_button_bg_over
                    } else {
                        theme.colors.window_bg_active
                    },
                );
                crate::icons::draw(
                    ui.painter(),
                    rect.center(),
                    Icon::MentionAt,
                    22.0,
                    theme.colors.dialogs_unread_fg,
                );
                response
                    .on_hover_text("Marcar menção como lida")
                    .clicked()
            })
            .inner;
        if clicked && let Some(peer) = self.peer {
            self.mark_read(peer);
        }
    }

    fn start_fixture_arrivals(&mut self, ctx: &egui::Context) {
        if self.fixture_started.is_none()
            && let Some((first_arrival, _)) = self.fixture_arrivals.front()
        {
            self.fixture_started = Some(Instant::now());
            ctx.request_repaint_after(*first_arrival);
        }
    }

    fn advance_fixture_arrivals(&mut self, ctx: &egui::Context) {
        let Some(started) = self.fixture_started else {
            return;
        };
        let elapsed = started.elapsed();
        while self
            .fixture_arrivals
            .front()
            .is_some_and(|(arrival, _)| *arrival <= elapsed)
        {
            let Some((_, message)) = self.fixture_arrivals.pop_front() else {
                break;
            };
            self.event(UiEvent::Message {
                message,
                peer: online::PeerSummary {
                    kind: "group".into(),
                    title: "Projeto Aurora · demonstração".into(),
                    photo_id: None,
                    verified: false,
                },
            });
        }
        if let Some((next_arrival, _)) = self.fixture_arrivals.front() {
            ctx.request_repaint_after(next_arrival.saturating_sub(elapsed));
        }
    }

    fn can_stash_message(&self) -> bool {
        let Some(peer) = self.peer else {
            return false;
        };
        if self.composing.is_some_and(|(_, editing)| editing) {
            return false;
        }
        self.draft_stashes.contains_key(&peer)
            || self
                .drafts
                .get(&peer)
                .is_some_and(ComposerDraft::has_content)
            || self.composing.is_some()
            || self
                .attachments
                .get(&peer)
                .is_some_and(|attachments| !attachments.is_empty())
    }

    fn stash_message(&mut self) {
        let Some(peer) = self.peer else {
            return;
        };
        let current = MessageStash {
            draft: self.drafts.get(&peer).cloned().unwrap_or_default(),
            composing: self.composing,
            attachments: self.attachments.get(&peer).cloned().unwrap_or_default(),
            captions: self
                .attachment_captions
                .get(&peer)
                .cloned()
                .unwrap_or_default(),
        };
        let stashed = self.draft_stashes.remove(&peer);
        if current.has_content() {
            self.draft_stashes.insert(peer, current);
        }

        self.drafts.remove(&peer);
        self.composing = None;
        self.attachments.remove(&peer);
        self.attachment_captions.remove(&peer);

        if let Some(stashed) = stashed {
            if stashed.draft.has_content() {
                self.drafts.insert(peer, stashed.draft);
            }
            self.composing = stashed.composing;
            if !stashed.attachments.is_empty() {
                self.attachments.insert(peer, stashed.attachments);
                self.attachment_captions.insert(peer, stashed.captions);
            }
            self.notify("Rascunho anterior restaurado");
        } else {
            self.notify("Rascunho guardado");
        }
    }

    fn request_avatar(&mut self, dialog: &DialogRow) -> Option<TextureHandle> {
        let photo = dialog
            .photo_id
            .as_deref()
            .filter(|_| dialog.kind != "saved")
            .and_then(|id| id.parse::<i64>().ok())?;
        self.request_avatar_photo(dialog.id, photo)
    }

    fn request_avatar_photo(&mut self, peer: i64, photo: i64) -> Option<TextureHandle> {
        let key = (peer, photo);
        if let Some(cached) = self.avatars.get(&key) {
            return cached.clone();
        }
        if self.pending_avatars.len() < 8
            && !self.pending_avatars.contains(&key)
            && self
                .request
                .send(Request::Avatar {
                    peer,
                    photo,
                })
                .is_ok()
        {
            self.pending_avatars.insert(key);
        }
        None
    }

    fn start_forward(&mut self, peer: i64, ids: Vec<i32>) {
        self.forward = Some((peer, ids));
        self.forward_target = None;
        self.forward_hide_sender = false;
        self.forward_query.clear();
    }

    fn load_photo_reactions(&mut self, peer: i64) {
        if self.connected
            && !self.photo_reactions.contains_key(&peer)
            && !self.pending_photo_reactions.contains(&peer)
            && self.request.send(Request::PhotoReactions(peer)).is_ok()
        {
            self.pending_photo_reactions.insert(peer);
        }
    }

    fn report_step(&mut self, option: Vec<u8>, comment: String) {
        let Some(report) = &mut self.report else {
            return;
        };
        report.error = None;
        report.waiting = self
            .request
            .send(Request::Report {
                key: report.key,
                flow: report.flow,
                option,
                comment,
            })
            .is_ok();
        if !report.waiting {
            report.error = Some("Não foi possível iniciar a denúncia.".into());
        }
    }

    /// Whether this history row is the chat's pinned message.
    fn message_pinned(&self, row: &MessageRow) -> bool {
        self.pinned.rows.iter().any(|(id, _)| *id == row.id)
    }

    fn photo_action(&mut self, index: usize, action: photo_menu::Action, ctx: &egui::Context) {
        use photo_menu::Action;
        let row = &self.history[index];
        let key = (row.peer_id, row.id);
        match action {
            Action::Reply => self.composing = Some((row.id, false)),
            Action::Edit => {
                self.composing = Some((row.id, true));
                self.editing_draft = ComposerDraft {
                    text: row.text.clone(),
                    entities: row.entities.clone(),
                    ..Default::default()
                };
            }
            Action::Pin => {
                // The menu item reflected the pinned state; sending toggles it.
                let pinned = self.message_pinned(row);
                let _ = self.request.send(Request::PinMessage {
                    peer: key.0,
                    id: key.1,
                    pinned: !pinned,
                });
            }
            Action::OpenUrl => {
                if let Some(url) = row
                    .web
                    .as_ref()
                    .map(|web| web.url.as_str())
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            Action::Save | Action::CopyImage => {
                let output = if matches!(action, Action::Save) {
                    let name = Path::new(&row.file_name)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("foto-{}.jpg", row.id));
                    PhotoOutput::File(name)
                } else {
                    PhotoOutput::Clipboard
                };
                self.exporting_photo = self.request.send(Request::ExportPhoto(key, output)).is_ok();
            }
            Action::CopyLink => {
                let _ = self.request.send(Request::MessageLink(key));
            }
            Action::Forward => self.start_forward(key.0, vec![key.1]),
            Action::Report => {
                self.report_flow += 1;
                self.report = Some(Report {
                    key,
                    flow: self.report_flow,
                    waiting: false,
                    step: None,
                    choice: None,
                    comment: String::new(),
                    error: None,
                });
                self.report_step(Vec::new(), String::new());
            }
            Action::Select => {
                self.selection.insert(row.id);
                self.selection_anchor = Some(row.id);
            }
            Action::CopyText => {
                ctx.copy_text(chats::mask_spoilers(&row.text, &row.entities).into_owned())
            }
            Action::CopyFormatted => ctx.copy_text(message_with_formatting(row)),
            Action::Delete => {
                self.confirm_delete = Some(ConfirmDelete {
                    peer: key.0,
                    ids: vec![key.1],
                    revoke: false,
                })
            }
            Action::DeleteEveryone => {
                self.confirm_delete = Some(ConfirmDelete {
                    peer: key.0,
                    ids: vec![key.1],
                    revoke: true,
                })
            }
            Action::React(emoji) => {
                let _ = self.request.send(Request::React {
                    peer: key.0,
                    id: key.1,
                    emoji,
                });
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn cached_audio_path(&self, row: &MessageRow) -> Option<PathBuf> {
        if !row.playable || !matches!(row.kind.as_str(), "voice" | "audio") {
            return None;
        }
        let path = oxigram_core::chats::cached_message_file(
            self.local_cache_root.as_deref()?,
            row.peer_id,
            row.id,
        )?;
        path.extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "ogg" | "mp3" | "m4a" | "wav"
                )
            })?;
        Some(path)
    }

    #[cfg(target_os = "linux")]
    fn audio_display(&self, row: &MessageRow) -> crate::bubble::AudioDisplay {
        let key = (row.peer_id, row.id);
        let player = self
            .audio_playing
            .as_ref()
            .filter(|(playing, _)| *playing == key)
            .map(|(_, player)| player);
        let fallback = f64::from(row.duration.max(0));
        crate::bubble::AudioDisplay {
            available: self.cached_audio_path(row).is_some() && self.failed_audio != Some(key),
            playing: player.is_some_and(|player| !player.is_paused()),
            position: player.map_or(0.0, crate::chat_playback::Playback::position),
            duration: player
                .map(crate::chat_playback::Playback::duration)
                .filter(|duration| *duration > 0.0)
                .unwrap_or(fallback),
        }
    }

    #[cfg(target_os = "linux")]
    fn toggle_audio(&mut self, key: MediaKey, ctx: &egui::Context) {
        if self.audio_playing.as_ref().is_some_and(|(playing, player)| {
            *playing == key && !player.ended()
        }) {
            if let Some((_, player)) = &mut self.audio_playing {
                player.toggle();
            }
            ctx.request_repaint();
            return;
        }
        self.start_audio(key, 0.0, ctx);
    }

    #[cfg(target_os = "linux")]
    fn seek_audio(&mut self, key: MediaKey, fraction: f64, ctx: &egui::Context) {
        let target = self
            .history
            .iter()
            .find(|row| (row.peer_id, row.id) == key)
            .map(|row| f64::from(row.duration.max(0)) * fraction.clamp(0.0, 1.0));
        let Some(target) = target else { return };
        if let Some((playing, player)) = &mut self.audio_playing
            && *playing == key
        {
            player.seek(target);
            ctx.request_repaint();
        } else {
            self.start_audio(key, target, ctx);
        }
    }

    #[cfg(target_os = "linux")]
    fn start_audio(&mut self, key: MediaKey, start: f64, ctx: &egui::Context) {
        let Some(row) = self
            .history
            .iter()
            .find(|row| (row.peer_id, row.id) == key)
            .cloned()
        else {
            return;
        };
        let Some(path) = self.cached_audio_path(&row) else {
            self.notify("Este áudio não está disponível no cache local.");
            return;
        };
        match crate::chat_playback::Playback::open_audio(path, start) {
            Ok(mut player) => {
                player.set_rate(self.audio_speed);
                self.audio_playing = Some((key, player));
                self.failed_audio = None;
                ctx.request_repaint();
            }
            Err(error) => {
                self.failed_audio = Some(key);
                self.notify(&format!("Não foi possível reproduzir o áudio: {error}"));
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn animate_audio(&mut self, ctx: &egui::Context) {
        let Some((key, player)) = &mut self.audio_playing else { return };
        let key = *key;
        match player.tick(ctx) {
            Err(error) => {
                self.audio_playing = None;
                self.failed_audio = Some(key);
                self.notify(&format!("Não foi possível reproduzir o áudio: {error}"));
            }
            Ok(()) if player.ended() => self.audio_playing = None,
            Ok(()) => {}
        }
    }

    #[cfg(target_os = "linux")]
    fn animate(&mut self, ctx: &egui::Context, visible: std::ops::Range<usize>) {
        self.animate_audio(ctx);
        let visible_rows = || visible.clone().filter_map(|index| self.history.get(index));
        let requested = self.manual_clip.filter(|key| {
            visible_rows().any(|row| (row.peer_id, row.id) == *key)
        });
        let automatic = (self.connected && self.autoplay).then(|| {
            let playable = |row: &&MessageRow| {
                row.playable
                    && row.file_size <= 20 * 1024 * 1024
                    && matches!(row.kind.as_str(), "video" | "gif")
            };
            visible_rows()
                .filter(playable)
                .find(|row| row.kind == "video")
                .or_else(|| visible_rows().filter(playable).find(|row| row.kind == "gif"))
                .map(|row| (row.peer_id, row.id))
        })
        .flatten();
        let wanted = requested.or(automatic);
        if wanted != self.wanted_clip {
            self.wanted_clip = wanted;
            self.failed_clip = None;
            self.playing = None;
        }
        if let Some((key, player)) = &mut self.playing {
            if player.tick(ctx).is_err() {
                self.failed_clip = Some(*key);
                self.playing = None;
            }
        } else if let Some(key) = wanted
            && self.pending_clip.is_none()
            && self.failed_clip != Some(key)
            && self.request.send(Request::Clip(key)).is_ok()
        {
            self.pending_clip = Some(key);
        }
    }

    fn cancel_voice(&mut self) {
        self.voice_sequence = self.voice_sequence.wrapping_add(1);
        self.voice = None;
    }

    fn start_voice(&mut self, peer: i64) {
        if !self.live || !self.connected || self.voice.is_some() || self.sending == Some(peer) {
            return;
        }
        let capture = match crate::voice_recording::Capture::start() {
            Ok(capture) => capture,
            Err(error) => {
                self.error = Some(format!("Não foi possível abrir o microfone. {error}"));
                return;
            }
        };
        self.voice_sequence = self.voice_sequence.wrapping_add(1);
        self.voice = Some(VoiceDraft {
            peer,
            sequence: self.voice_sequence,
            reply: self.composing.and_then(|(id, editing)| (!editing).then_some(id)),
            state: VoiceState::Recording(capture),
        });
    }

    fn stop_voice(&mut self) {
        let Some(VoiceDraft {
            peer,
            sequence,
            reply,
            state: VoiceState::Recording(capture),
        }) = self.voice.take()
        else {
            return;
        };
        let duration = capture.elapsed();
        let (samples, sample_rate) = capture.stop();
        if samples.len() < sample_rate as usize / 4 {
            self.error = Some("A gravação ficou curta demais para enviar.".into());
            return;
        }
        if self.request.send(Request::PrepareVoice {
            peer,
            sequence,
            samples,
            sample_rate,
        }).is_ok() {
            self.voice = Some(VoiceDraft {
                peer,
                sequence,
                reply,
                state: VoiceState::Preparing { duration },
            });
        } else {
            self.error = Some("Não foi possível preparar a mensagem de voz.".into());
        }
    }

    fn send_recorded_voice(&mut self, peer: i64, send_as_id: Option<i64>) {
        let Some(draft) = self.voice.take() else { return };
        let VoiceDraft { peer: draft_peer, sequence, reply, state } = draft;
        if draft_peer != peer {
            self.voice = Some(VoiceDraft { peer: draft_peer, sequence, reply, state });
            return;
        }
        let preview = match state {
            VoiceState::Preview(preview) => preview,
            state => {
                self.voice = Some(VoiceDraft { peer: draft_peer, sequence, reply, state });
                return;
            }
        };
        let Some(encoded) = preview.encoded.as_ref().cloned() else {
            self.voice = Some(VoiceDraft {
                peer: draft_peer,
                sequence,
                reply,
                state: VoiceState::Preview(preview),
            });
            return;
        };
        let result = self.request.send(Request::SendVoice {
            peer,
            sequence,
            reply,
            voice: encoded,
            send_as_id,
        });
        let state = if result.is_ok() {
            self.sending = Some(peer);
            VoiceState::Sending(preview)
        } else {
            self.error = Some("Não foi possível enviar a mensagem de voz.".into());
            VoiceState::Preview(preview)
        };
        self.voice = Some(VoiceDraft { peer: draft_peer, sequence, reply, state });
    }

    fn voice_bar(
        &mut self,
        ui: &mut Ui,
        peer: i64,
        send_as_id: Option<i64>,
        send_as_ready: bool,
    ) {
        let Some(voice) = self.voice.as_ref().filter(|voice| voice.peer == peer) else { return };
        let theme = crate::theme::current(ui.ctx());
        let mut action = None;
        ui.horizontal_centered(|ui| match &voice.state {
            VoiceState::Recording(capture) => {
                ui.colored_label(theme.colors.attention_button_fg, format!("● Gravando {}", format_voice_duration(capture.elapsed())));
                if ui.button("Parar").clicked() { action = Some(1); }
                if ui.button("Cancelar").clicked() { action = Some(2); }
            }
            VoiceState::Preparing { duration } => {
                ui.spinner();
                ui.label(format!("Preparando prévia · {}", format_voice_duration(*duration)));
                if ui.button("Cancelar").clicked() { action = Some(2); }
            }
            VoiceState::Preview(preview) => {
                ui.label("Mensagem de voz");
                paint_voice_waveform(ui, &preview.bars, 180.0);
                ui.label(format_voice_duration(preview.duration));
                if ui.add_enabled(send_as_ready, egui::Button::new("Enviar")).clicked() {
                    action = Some(3);
                }
                if ui.button("Cancelar").clicked() { action = Some(2); }
            }
            VoiceState::Sending(preview) => {
                paint_voice_waveform(ui, &preview.bars, 150.0);
                ui.spinner();
                ui.label("Enviando mensagem de voz…");
            }
            VoiceState::Fixture(preview) => {
                ui.label("Prévia de mensagem de voz");
                paint_voice_waveform(ui, &preview.bars, 180.0);
                ui.label(format_voice_duration(preview.duration));
                ui.add_enabled(false, egui::Button::new("Enviar"));
                ui.add_enabled(false, egui::Button::new("Cancelar"));
            }
        });
        if action == Some(1) { self.stop_voice(); }
        else if action == Some(2) { self.cancel_voice(); }
        else if action == Some(3) && send_as_ready {
            self.send_recorded_voice(peer, send_as_id);
        }
        if self.voice.as_ref().is_some_and(|voice| voice.peer == peer && matches!(voice.state, VoiceState::Recording(_))) {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }

    fn composer_send_as(&mut self, ui: &mut Ui, peer: i64, editing: bool) -> (Option<i64>, bool) {
        let is_channel = self
            .dialogs
            .iter()
            .any(|dialog| dialog.id == peer && dialog.kind == "channel");
        if !is_channel || editing {
            return (None, true);
        }

        if self.live
            && self.connected
            && !self.send_as_fixture
            && self.send_as_requested.insert(peer)
        {
            let _ = self.request.send(Request::SendAs(peer));
        }

        let pending = self.send_as_requested.contains(&peer)
            && !self.send_as_identities.contains_key(&peer)
            && !self.send_as_errors.contains_key(&peer);
        if pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Carregando remetentes permitidos…");
            });
            return (None, false);
        }
        if self.send_as_errors.contains_key(&peer) {
            let mut retry = false;
            ui.horizontal(|ui| {
                ui.weak("Não foi possível carregar os remetentes permitidos.");
                retry = ui.small_button("Tentar novamente").clicked();
            });
            if retry {
                self.send_as_errors.remove(&peer);
                self.send_as_requested.insert(peer);
                let _ = self.request.send(Request::SendAs(peer));
            }
            return (None, false);
        }
        if self.live && !self.connected && !self.send_as_identities.contains_key(&peer) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Aguardando conexão para carregar remetentes permitidos…");
            });
            return (None, false);
        }

        let identities = self
            .send_as_identities
            .get(&peer)
            .cloned()
            .unwrap_or_default();
        if identities.is_empty() {
            ui.weak("Nenhum remetente permitido para esta conversa.");
            return (None, false);
        }
        let default_id = default_send_as_id(&identities, peer);
        let mut selected_id = self
            .send_as_selection
            .get(&peer)
            .copied()
            .filter(|selected| identities.iter().any(|identity| identity.id == *selected))
            .or(default_id);
        if let Some(selected_id) = selected_id {
            self.send_as_selection.insert(peer, selected_id);
        }

        if identities.len() == 1 {
            return (selected_id, true);
        }

        let Some(selected) =
            selected_id.and_then(|id| identities.iter().find(|identity| identity.id == id))
        else {
            return (None, true);
        };
        let selected_label = if selected.is_self {
            format!("{} · Sua conta", selected.title)
        } else {
            selected.title.clone()
        };
        ui.horizontal(|ui| {
            let combo_id = ui.make_persistent_id(egui::IdSalt::new(("composer-send-as", peer)));
            if self.send_as_fixture_popup_pending {
                egui::Popup::open_id(ui.ctx(), combo_id.with("popup"));
                self.send_as_fixture_popup_pending = false;
            }
            ui.label(
                egui::RichText::new("Enviar como")
                    .size(crate::theme::current(ui.ctx()).typography.small)
                    .color(crate::theme::current(ui.ctx()).colors.dialogs_text_fg),
            );
            egui::ComboBox::from_id_salt(("composer-send-as", peer))
                .selected_text(selected_label)
                .width(210.0)
                .show_ui(ui, |ui| {
                    for identity in &identities {
                        let label = if identity.is_self {
                            format!("{} · Sua conta", identity.title)
                        } else {
                            identity.title.clone()
                        };
                        if ui
                            .selectable_label(selected_id == Some(identity.id), label)
                            .clicked()
                        {
                            selected_id = Some(identity.id);
                        }
                    }
                });
        });
        if self.send_as_media_fixture {
            ui.weak("A identidade selecionada também vale para anexos, stickers, GIFs, álbuns e voz.");
        }
        if let Some(selected_id) = selected_id {
            self.send_as_selection.insert(peer, selected_id);
        }
        (selected_id, true)
    }

    fn composer(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let composer_height = theme.metrics.composer_height;
        let Some(peer) = self.peer else { return };
        if !self
            .dialogs
            .iter()
            .any(|row| row.id == peer && row.can_post)
        {
            return;
        }
        if self.voice.as_ref().is_some_and(|voice| voice.peer != peer) {
            self.cancel_voice();
        }
        let microphone_failed = self.voice.as_ref().is_some_and(|voice| {
            matches!(&voice.state, VoiceState::Recording(capture) if capture.failed())
        });
        if microphone_failed {
            self.cancel_voice();
            self.error = Some("O microfone foi desconectado.".into());
        }
        let recording_reached_limit = self.voice.as_ref().is_some_and(|voice| {
            matches!(&voice.state, VoiceState::Recording(capture)
                if capture.elapsed().as_secs() >= u64::from(crate::voice_recording::MAX_SECONDS))
        });
        if recording_reached_limit {
            if let Some(VoiceDraft { state: VoiceState::Recording(capture), .. }) = self.voice.as_ref() {
                capture.pause();
            }
            self.stop_voice();
        }
        let voice_active = self.voice.as_ref().is_some_and(|voice| voice.peer == peer);
        if let Some((id, edit)) = self.composing {
            let row = self
                .history
                .iter()
                .find(|row| row.peer_id == peer && row.id == id);
            let thumbnail = row
                .and_then(|_| self.pictures.cached((peer, id)))
                .cloned();
            if composer_preview(ui, id, edit, row, thumbnail.as_ref()) {
                if edit {
                    self.closed_edit_drafts
                        .insert(peer, self.editing_draft.clone());
                }
                self.composing = None;
            }
        }
        let editing = self.composing.is_some_and(|(_, edit)| edit);
        let (send_as_id, send_as_ready) = self.composer_send_as(ui, peer, editing);
        self.voice_bar(ui, peer, send_as_id, send_as_ready);
        if self.live && !editing
            && let Some(dialog) = self.dialogs.iter().find(|dialog| dialog.id == peer)
        {
            if matches!(dialog.kind.as_str(), "group" | "supergroup")
                && self.group_members_requested.insert(peer)
            {
                let _ = self.request.send(Request::GroupMembers(peer));
            }
            if dialog.bot && self.bot_commands_requested.insert(peer) {
                let _ = self.request.send(Request::BotCommands(peer));
            }
        }
        let sources = autocomplete_sources(
            peer,
            &self.dialogs,
            &self.history,
            &self.group_members,
            &self.bot_commands,
            self.autocomplete_fixture,
        );
        let draft_before = if editing {
            self.editing_draft.clone()
        } else if let Some(draft) = self.closed_edit_drafts.get(&peer) {
            draft.clone()
        } else {
            self.drafts.get(&peer).cloned().unwrap_or_default()
        };
        let token_before = (!editing)
            .then(|| autocomplete_token(&draft_before.text, draft_before.selection))
            .flatten();
        let suggestions_before = token_before
            .as_ref()
            .map(|token| matching_suggestions(&sources, token))
            .unwrap_or_default();
        let signature_before = token_before
            .as_ref()
            .map(|token| token_signature(peer, &draft_before.text, token));
        let autocomplete_visible_before = !suggestions_before.is_empty()
            && self.autocomplete_dismissed.as_deref() != signature_before.as_deref();
        let editor_id = ui.make_persistent_id(("composer-editor", peer));
        let editor_has_focus = ui.ctx().memory(|memory| memory.focused() == Some(editor_id));
        let latest_editable = (draft_before.text.trim().is_empty()
            && self.composing.is_none()
            && self
                .attachments
                .get(&peer)
                .is_none_or(|attachments| attachments.is_empty())
            && self.sending != Some(peer)
            && !voice_active)
            .then(|| {
                self.history
                    .iter()
                    .filter(|row| {
                        row.peer_id == peer
                            && row.outgoing
                            && row.kind == "text"
                            && row.entities.is_empty()
                    })
                    .max_by_key(|row| row.id)
                    .map(|row| (row.id, row.text.clone(), row.entities.clone()))
            })
            .flatten();
        let mut shortcut_edit = None;
        let autocomplete_key = if editor_has_focus && autocomplete_visible_before {
            ui.input_mut(|input| {
                use egui::{Key, Modifiers};
                if input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::ArrowDown)
                {
                    Some(3_u8)
                } else if input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::ArrowUp)
                {
                    Some(4_u8)
                } else if input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::Tab)
                {
                    Some(1_u8)
                } else if input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::Enter)
                {
                    Some(1_u8)
                } else if input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::Escape)
                {
                    Some(2_u8)
                } else {
                    None
                }
            })
        } else if editor_has_focus && latest_editable.is_some() {
            if ui.input_mut(|input| {
                use egui::{Key, Modifiers};
                input.modifiers.matches_exact(Modifiers::NONE)
                    && input.consume_key(Modifiers::NONE, Key::ArrowUp)
            }) {
                shortcut_edit = latest_editable;
            }
            None
        } else {
            None
        };
        let shortcut_edit_started = shortcut_edit.is_some();
        if let Some((id, text, entities)) = shortcut_edit {
            self.composing = Some((id, true));
            self.editing_draft = ComposerDraft {
                text,
                entities,
                ..Default::default()
            };
        }
        let editing = editing || shortcut_edit_started;
        let using_closed_edit_draft = !editing && self.closed_edit_drafts.contains_key(&peer);
        if matches!(autocomplete_key, Some(3)) {
            self.autocomplete_index = (self.autocomplete_index + 1) % suggestions_before.len();
        } else if matches!(autocomplete_key, Some(4)) {
            self.autocomplete_index = self
                .autocomplete_index
                .checked_sub(1)
                .unwrap_or(suggestions_before.len() - 1);
        }
        let fixture_focus_pending = self.composer_focus_pending && !editing;
        if fixture_focus_pending {
            self.composer_focus_pending = false;
        }
        let draft = if editing {
            &mut self.editing_draft
        } else if let Some(draft) = self.closed_edit_drafts.get_mut(&peer) {
            draft
        } else {
            self.drafts.entry(peer).or_default()
        };
        let mut refocus_editor = fixture_focus_pending || shortcut_edit_started;

        ui.horizontal(|ui| {
            let buttons = [
                (ComposerFormat::Bold, "B", "Negrito · Ctrl+B"),
                (ComposerFormat::Italic, "I", "Itálico · Ctrl+I"),
                (ComposerFormat::Underline, "U", "Sublinhado · Ctrl+U"),
                (ComposerFormat::Strike, "S", "Tachado · Ctrl+Shift+X"),
                (ComposerFormat::Code, "</>", "Código · Ctrl+Shift+M"),
            ];
            for (format, label, hint) in buttons {
                let text = match format {
                    ComposerFormat::Bold => egui::RichText::new(label).strong(),
                    ComposerFormat::Italic => egui::RichText::new(label).italics(),
                    ComposerFormat::Underline => egui::RichText::new(label).underline(),
                    ComposerFormat::Strike => egui::RichText::new(label).strikethrough(),
                    _ => egui::RichText::new(label),
                };
                let fill = if draft.is_active(format) {
                    theme.colors.dialogs_bg_active
                } else {
                    Color32::TRANSPARENT
                };
                if ui
                    .add_sized(
                        [32.0, 27.0],
                        egui::Button::new(text)
                            .fill(fill)
                            .corner_radius(6.0),
                    )
                    .on_hover_text(hint)
                    .clicked()
                {
                    draft.toggle(format);
                    refocus_editor = true;
                }
            }
            // Spoiler and Pre have no upstream glyph in the bundled icon
            // set, so they draw tdesktop's shapes directly.
            for (format, hint) in [
                (ComposerFormat::Spoiler, "Spoiler"),
                (ComposerFormat::Pre, "Bloco de código · ```"),
            ] {
                let (rect, response) = ui.allocate_exact_size(
                    vec2(32.0, 27.0),
                    egui::Sense::click(),
                );
                let response = response.on_hover_text(hint);
                let active = draft.is_active(format);
                let hovered = response.hovered();
                if active {
                    ui.painter().rect_filled(
                        rect,
                        6.0,
                        theme.colors.dialogs_bg_active,
                    );
                } else if hovered {
                    ui.painter().rect_filled(
                        rect,
                        6.0,
                        theme.colors.dialogs_bg_over,
                    );
                }
                let glyph_color = if active {
                    theme.colors.window_fg
                } else if hovered {
                    theme.colors.window_active_text_fg
                } else {
                    theme.colors.menu_icon_fg
                };
                draw_composer_glyph(ui, rect.center(), format, 17.0, glyph_color);
                if response.clicked() {
                    draft.toggle(format);
                    refocus_editor = true;
                }
            }
            ui.separator();
            let (link_rect, _) =
                ui.allocate_exact_size(vec2(32.0, 27.0), egui::Sense::hover());
            let link_button = icon_button(
                ui,
                Rect::from_center_size(link_rect.center(), vec2(32.0, 27.0)),
                "composer-link",
                Icon::Link,
                theme.colors.menu_icon_fg,
                true,
            );
            let link_button = if draft.is_active(ComposerFormat::Link) {
                ui.painter().rect_filled(link_rect, 6.0, theme.colors.dialogs_bg_active);
                link_button
            } else {
                link_button
            };
            if link_button.on_hover_text("Inserir link · Ctrl+K").clicked() {
                draft.link_selection = draft.selection;
                draft.link_text = draft.selected_text();
                draft.link_url = draft.link_url_for_selection().unwrap_or_default();
                draft.link_open = !draft.link_open;
                draft.link_focus_pending = draft.link_open;
            }
        });

        if draft.link_open {
            ui.horizontal(|ui| {
                ui.label("Texto");
                let label_field = ui.add_sized(
                    [150.0, 27.0],
                    egui::TextEdit::singleline(&mut draft.link_text)
                        .hint_text("Texto exibido"),
                );
                ui.label("Link");
                let url = ui.add_sized(
                    [190.0, 27.0],
                    egui::TextEdit::singleline(&mut draft.link_url)
                        .hint_text("https://exemplo.com")
                        .desired_width(190.0),
                );
                if draft.link_focus_pending {
                    label_field.request_focus();
                    draft.link_focus_pending = false;
                }
                let apply = ui.button("Aplicar").clicked();
                let enter = (url.lost_focus() || label_field.lost_focus())
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if apply || enter {
                    let link = draft.link_url.clone();
                    let label = draft.link_text.clone();
                    let selection = draft.link_selection;
                    draft.apply_link(&link, &label, selection);
                    draft.link_open = false;
                    draft.link_focus_pending = false;
                    refocus_editor = true;
                }
                if ui.button("Cancelar").clicked() {
                    draft.link_open = false;
                    draft.link_focus_pending = false;
                    refocus_editor = true;
                }
            });
        }

        let can_attach = !matches!(self.composing, Some((_, true)))
            && self.sending != Some(peer)
            && !voice_active;
        let mut attachment_queue_full = false;
        if can_attach {
            let dropped = ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .map(|file| file.path().to_path_buf())
                    .collect::<Vec<_>>()
            });
            if !dropped.is_empty() {
                attachment_queue_full =
                    Self::append_attachments(self.attachments.entry(peer).or_default(), dropped);
                if let Some(queue) = self
                    .attachments
                    .get(&peer)
                    .filter(|queue| !queue.is_empty())
                {
                    sync_attachment_captions(
                        self.attachment_captions.entry(peer).or_default(),
                        queue,
                    );
                    clamp_attachment_options(
                        self.attachment_options.entry(peer).or_default(),
                        queue,
                    );
                }
            }
        }
        let queued_attachments = self.attachments.get(&peer).cloned().unwrap_or_default();
        if send_as_id.is_some() && !queued_attachments.is_empty() {
            ui.weak("A seleção de remetente vale para texto; remova os anexos para enviar.");
        }
        // The album and compress choices live in the SendFilesBox modal.
        let options = self
            .attachment_options
            .get(&peer)
            .copied()
            .unwrap_or_default();
        let mut begin_voice = false;
        // Set when the send button dispatched an immediate text send; the
        // pending bubble is entered after the closure, which holds the draft
        // borrow.
        let mut pending_send = None;
        ui.horizontal_centered(|ui| {
            let button_size = composer_height - 12.0;
            let (attach_rect, _) = ui.allocate_exact_size(
                vec2(button_size, button_size),
                egui::Sense::hover(),
            );
            let attach = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(attach_rect.center(), vec2(36.0, 36.0)),
                    "composer-attach",
                    Icon::Attach,
                    theme.colors.menu_icon_fg,
                    can_attach,
                ),
                "Anexar arquivo",
            );
            egui::Popup::menu(&attach).show(|ui| {
                if ui.button("Foto ou vídeo…").clicked() {
                    let _ = self.request.send(Request::PickAttachment {
                        peer,
                        media_only: true,
                    });
                    ui.close();
                }
                if ui.button("Arquivo…").clicked() {
                    let _ = self.request.send(Request::PickAttachment {
                        peer,
                        media_only: false,
                    });
                    ui.close();
                }
                if ui
                    .add_enabled(
                        !matches!(self.composing, Some((_, true))) && self.sending.is_none(),
                        egui::Button::new("Enquete…"),
                    )
                    .clicked()
                {
                    self.poll_composer = Some(PollComposer::new());
                    ui.close();
                }
            });
            let (emoji_rect, _) =
                ui.allocate_exact_size(vec2(button_size, button_size), egui::Sense::hover());
            let emoji_button = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(emoji_rect.center(), vec2(36.0, 36.0)),
                    "composer-emoji",
                    Icon::Emoji,
                    theme.colors.menu_icon_fg,
                    self.sending != Some(peer) && !voice_active,
                ),
                "Emoji, stickers e GIFs",
            );
            if emoji_button.clicked() {
                self.picker.open(self.connected && send_as_ready, &self.request);
            }
            let picker_popup_id = ui.make_persistent_id("composer-picker");
            if self.picker_fixture_popup {
                // Fixture mode: open the picker without a click.
                egui::Popup::open_id(ui.ctx(), picker_popup_id);
                self.picker_fixture_popup = false;
            }
            egui::Popup::menu(&emoji_button)
                .id(picker_popup_id)
                .width(PICKER_WIDTH)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .frame(crate::photo_menu::popup_frame(ui.ctx()))
                .show(|ui| {
                    self.picker.show(
                        ui,
                        &self.request,
                        self.connected && send_as_ready,
                        send_as_id,
                        &mut self.sending,
                        peer,
                        self.composing,
                        draft,
                        &mut refocus_editor,
                        &mut self.emoji_recents,
                        &mut self.emoji_skin_tone,
                    );
                });
            let enabled = self.sending != Some(peer) && !voice_active;
            let show_schedule_button =
                !draft.text.trim().is_empty() && queued_attachments.is_empty() && !editing;
            let schedule_button_width = if show_schedule_button { button_size + 4.0 } else { 0.0 };
            let show_character_count =
                draft.text.chars().count() >= COMPOSER_COUNTER_VISIBLE_AT;
            let counter_width = if show_character_count { 68.0 } else { 0.0 };
            let counter_spacing = if show_character_count { 8.0 } else { 0.0 };
            let text_width = (ui.available_width()
                - button_size
                - schedule_button_width
                - 8.0
                - counter_width
                - counter_spacing)
                .max(100.0);
            let max_draft_height =
                (ui.text_style_height(&egui::TextStyle::Body) * 6.0).max(button_size);
            let entities = draft.entities.clone();
            // tdesktop's ``` toggles the pre block over a selection; egui
            // would replace the selection with the typed characters, so the
            // backticks are filtered out of the editor's input and applied
            // through the entity model instead.
            let backtick_selection = editor_has_focus
                && draft.selection.0 != draft.selection.1
                && ui.input_mut(|input| {
                    let had_backtick = input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Text(text) if text == "`"));
                    input.events.retain(|event| {
                        !matches!(event, egui::Event::Text(text) if text == "`")
                    });
                    had_backtick
                });
            if backtick_selection {
                draft.toggle(ComposerFormat::Pre);
                refocus_editor = true;
            }
            let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap_width: f32| {
                let (job, _, _) = crate::rich_text::build_message_job_with_theme(
                    ui.ctx(),
                    buffer.as_str(),
                    &entities,
                    true,
                    true,
                    wrap_width,
                    theme.colors,
                    1.0,
                );
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };
            let output = egui::ScrollArea::vertical()
                .id_salt(("composer-draft", peer))
                .max_width(text_width)
                .max_height(max_draft_height)
                .show(ui, |ui| {
                    egui::TextEdit::multiline(&mut draft.text)
                        .id(editor_id)
                        .interactive(enabled)
                        .layouter(&mut layouter)
                        .hint_text(if queued_attachments.len() > 1 {
                            "Legenda compartilhada…"
                        } else if !queued_attachments.is_empty() {
                            "Legenda do anexo…"
                        } else {
                            "Escreva uma mensagem…"
                        })
                        .frame(egui::Frame::NONE)
                        .align(Align2::LEFT_CENTER)
                        .desired_rows(1)
                        .min_size(vec2(0.0, composer_height - 12.0))
                        .desired_width(text_width)
                        .show(ui)
                })
                .inner;
            let cursor = output.cursor_range.map_or(draft.selection, |range| {
                (range.secondary.index.into(), range.primary.index.into())
            });
            if fixture_focus_pending {
                let char_count = draft.text.chars().count();
                draft.selection = (
                    draft.selection.0.min(char_count),
                    draft.selection.1.min(char_count),
                );
            } else if shortcut_edit_started {
                let cursor = draft.text.chars().count();
                draft.selection = (cursor, cursor);
            } else if output.response.changed() {
                let edited_text = draft.text.clone();
                draft.sync_text_edit(&edited_text, cursor);
                // tdesktop's input replacements: doubled markers wrap the
                // word or the opened span and are consumed from the text.
                if draft.consume_input_markers() {
                    refocus_editor = true;
                }
            } else {
                draft.selection = cursor;
            }

            if show_character_count {
                let character_count = draft.text.chars().count();
                let color = if character_count > COMPOSER_CHARACTER_LIMIT {
                    theme.colors.attention_button_fg
                } else {
                    theme.colors.dialogs_text_fg
                };
                ui.add_sized(
                    [counter_width, button_size],
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "{character_count} / {COMPOSER_CHARACTER_LIMIT}"
                        ))
                        .size(theme.typography.small)
                        .color(color),
                    )
                    .selectable(false),
                );
            }

            let mut accepted = None;
            if !editing {
                if let Some(token) = autocomplete_token(&draft.text, draft.selection) {
                    let signature = token_signature(peer, &draft.text, &token);
                    if autocomplete_key == Some(2) {
                        self.autocomplete_dismissed = Some(signature.clone());
                    } else if self.autocomplete_dismissed.as_deref() != Some(signature.as_str()) {
                        self.autocomplete_dismissed = None;
                        let suggestions = matching_suggestions(&sources, &token);
                        if !suggestions.is_empty() {
                            self.autocomplete_index %= suggestions.len();
                            if autocomplete_key == Some(1) {
                                accepted = Some(suggestions[self.autocomplete_index].clone());
                            } else if output.response.has_focus() || fixture_focus_pending {
                                let width = 300.0_f32.min(ui.ctx().content_rect().width() - 16.0);
                                let popup_height = 34.0 + suggestions.len() as f32 * 34.0;
                                let screen = ui.ctx().content_rect();
                                let left = output.response.rect.left().clamp(
                                    screen.left() + 8.0,
                                    (screen.right() - width - 8.0).max(screen.left() + 8.0),
                                );
                                let top = (output.response.rect.top() - popup_height - 6.0)
                                    .max(screen.top() + 8.0);
                                egui::Area::new(
                                    ui.make_persistent_id(("composer-autocomplete", peer)),
                                )
                                    .order(egui::Order::Foreground)
                                    .fixed_pos(pos2(left, top))
                                    .show(ui.ctx(), |ui| {
                                        egui::Frame::new()
                                            .fill(theme.colors.filter_input_inactive_bg)
                                            .stroke(egui::Stroke::new(1.0, theme.colors.border))
                                            .corner_radius(8.0)
                                            .inner_margin(6.0)
                                            .show(ui, |ui| {
                                                ui.set_width(width - 12.0);
                                                let heading = match token.kind {
                                                    AutocompleteKind::Mention => "Membros e contatos",
                                                    AutocompleteKind::Hashtag => "Hashtags recentes",
                                                    AutocompleteKind::Emoji => "Emoji",
                                                    AutocompleteKind::Command => "Comandos",
                                                };
                                                ui.label(
                                                    egui::RichText::new(heading)
                                                        .size(theme.typography.small)
                                                        .color(theme.colors.dialogs_text_fg),
                                                );
                                                for (index, suggestion) in
                                                    suggestions.iter().enumerate()
                                                {
                                                    let fill = if index == self.autocomplete_index {
                                                        theme.colors.dialogs_bg_active
                                                    } else {
                                                        Color32::TRANSPARENT
                                                    };
                                                    let response = ui
                                                        .add_sized(
                                                            [width - 12.0, 30.0],
                                                            egui::Button::new(
                                                                egui::RichText::new(
                                                                    suggestion.label.as_str(),
                                                                )
                                                                .color(theme.colors.window_fg),
                                                            )
                                                            .fill(fill)
                                                            .stroke(egui::Stroke::NONE)
                                                            .corner_radius(6.0),
                                                        )
                                                        .on_hover_text(&suggestion.detail);
                                                    if response.clicked() {
                                                        accepted = Some(suggestion.clone());
                                                    }
                                                }
                                            });
                                    });
                            }
                        } else {
                            self.autocomplete_index = 0;
                        }
                    }
                } else {
                    self.autocomplete_dismissed = None;
                    self.autocomplete_index = 0;
                }
            }
            if let Some(suggestion) = accepted
                && let Some(token) = autocomplete_token(&draft.text, draft.selection)
            {
                let chars: Vec<char> = draft.text.chars().collect();
                let mut replacement = suggestion.insertion;
                let trailing_space = token.end == chars.len();
                if trailing_space {
                    replacement.push(' ');
                }
                let updated = chars
                    .iter()
                    .take(token.start)
                    .copied()
                    .chain(replacement.chars())
                    .chain(chars.iter().skip(token.end).copied())
                    .collect::<String>();
                let cursor = token.start + replacement.chars().count();
                draft.sync_text_edit(&updated, (cursor, cursor));
                self.autocomplete_dismissed = None;
                self.autocomplete_index = 0;
                refocus_editor = true;
            }
            if refocus_editor {
                let mut state = output.state;
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(draft.selection.0),
                    egui::text::CCursor::new(draft.selection.1),
                )));
                state.store(ui.ctx(), output.response.id);
                output.response.request_focus();
            }

            let formatting_shortcut = if output.response.has_focus() {
                ui.input_mut(|input| {
                    use egui::{Key, Modifiers};
                    let plain = input.modifiers.matches_exact(Modifiers::CTRL);
                    let shifted = input
                        .modifiers
                        .matches_exact(Modifiers::CTRL | Modifiers::SHIFT);
                    if shifted && input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::X) {
                        Some(Some(ComposerFormat::Strike))
                    } else if shifted
                        && input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::M)
                    {
                        Some(Some(ComposerFormat::Code))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::B) {
                        Some(Some(ComposerFormat::Bold))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::I) {
                        Some(Some(ComposerFormat::Italic))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::U) {
                        Some(Some(ComposerFormat::Underline))
                    } else if plain && input.consume_key(Modifiers::CTRL, Key::K) {
                        Some(None)
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(shortcut) = formatting_shortcut {
                if let Some(format) = shortcut {
                    draft.toggle(format);
                } else {
                    draft.link_selection = draft.selection;
                    draft.link_text = draft.selected_text();
                    draft.link_url = draft.link_url_for_selection().unwrap_or_default();
                    draft.link_open = true;
                    draft.link_focus_pending = true;
                }
            }

            let send_shortcut = output.response.has_focus()
                && ui.input_mut(|input| {
                    input.modifiers.matches_exact(egui::Modifiers::CTRL)
                        && input.consume_key(egui::Modifiers::CTRL, egui::Key::Enter)
                });
            let has_attachment = can_attach && !queued_attachments.is_empty();
            let ready = self.connected
                && enabled
                && self.sending.is_none()
                && send_as_ready
                && (!draft.text.trim().is_empty() || has_attachment);
            let can_schedule = ready && show_schedule_button && self.live && !self.scheduled_message_fixture;
            let mut schedule_clicked = false;
            if show_schedule_button {
                let (schedule_rect, _) = ui.allocate_exact_size(
                    vec2(button_size, button_size),
                    egui::Sense::hover(),
                );
                let schedule = appearance::on_hover_text(
                    icon_button(
                        ui,
                        Rect::from_center_size(schedule_rect.center(), vec2(36.0, 36.0)),
                        "composer-schedule-message",
                        Icon::Schedule,
                        theme.colors.menu_icon_fg,
                        can_schedule,
                    ),
                    if can_schedule {
                        "Agendar mensagem"
                    } else {
                        "Conecte-se para agendar uma mensagem"
                    },
                );
                schedule_clicked = can_schedule && schedule.clicked();
            }
            let (button, _) = ui.allocate_exact_size(
                vec2(button_size, button_size),
                egui::Sense::hover(),
            );
            let empty_composer = draft.text.trim().is_empty() && !has_attachment && !editing;
            let can_record = self.live
                && self.connected
                && send_as_ready
                && self.sending.is_none()
                && !voice_active
                && empty_composer;
            let clicked = if empty_composer {
                let mic = appearance::on_hover_text(
                    icon_button(
                        ui,
                        Rect::from_center_size(button.center(), vec2(36.0, 36.0)),
                        "composer-voice-record",
                        Icon::Voice,
                        theme.colors.menu_icon_fg,
                        can_record,
                    ),
                    if can_record {
                        "Gravar mensagem de voz"
                    } else if !send_as_ready {
                        "Carregando ou sem remetentes permitidos"
                    } else {
                        "Conecte-se para gravar uma mensagem de voz"
                    },
                );
                begin_voice = can_record && mic.clicked();
                false
            } else {
                let send = crate::widgets::send_button(ui, button, Icon::Send, ready);
                ready && (send || send_shortcut)
            };
            if clicked {
                let text = draft.text.clone();
                // Toolbar entities and input replacements ride the wire as
                // typing markers; the core parser turns them into entities.
                let wire_text = draft.markdown_text();
                let attachment_paths = if can_attach {
                    self.attachments.get(&peer).cloned().unwrap_or_default()
                } else {
                    Vec::new()
                };
                let attachment_captions = self
                    .attachment_captions
                    .get(&peer)
                    .cloned()
                    .unwrap_or_default();
                let mut immediate_send = None;
                let request = match self.composing {
                    Some((id, true)) => Request::Edit {
                        peer,
                        id,
                        text: wire_text,
                    },
                    reply => {
                        let reply = reply.map(|(id, _)| id);
                        match attachment_paths {
                            paths if !paths.is_empty() => Request::Attach {
                                peer,
                                paths,
                                caption: text,
                                captions: attachment_captions,
                                reply,
                                send_as_id,
                                group_as_album: options.group_as_album,
                                compress_photos: options.compress_photos,
                            },
                            _ => {
                                immediate_send = Some((wire_text.clone(), reply));
                                Request::Send {
                                    peer,
                                    text: wire_text,
                                    reply,
                                    schedule_date: None,
                                    send_as_id,
                                }
                            }
                        }
                    }
                };
                if self.request.send(request).is_ok() {
                    self.sending = Some(peer);
                    self.sending_closed_edit_draft = using_closed_edit_draft.then_some(peer);
                    // The immediate text send enters as a pending bubble with
                    // the clock until the session confirms it. Call after the
                    // composer closure: it still holds the draft borrow.
                    pending_send = immediate_send;
                }
            }
            if schedule_clicked {
                let reply = self
                    .composing
                    .filter(|(_, editing)| !editing)
                    .map(|(id, _)| id);
                self.schedule_dialog = Some(ScheduleDialog::new(
                    peer,
                    draft.markdown_text(),
                    reply,
                    send_as_id,
                ));
            }
        });
        if attachment_queue_full {
            self.notify(format!("A fila aceita até {MAX_ATTACHMENT_FILES} arquivos."));
        }
        if let Some((text, reply)) = pending_send {
            self.begin_pending_send(peer, text, reply);
        }
        if begin_voice {
            self.start_voice(peer);
        }
        let reply_to = self
            .composing
            .filter(|(_, editing)| !editing)
            .map(|(id, _)| id);
        // tdesktop's drag hint: files over the window highlight the composer.
        if can_attach && ui.input(|input| !input.raw.hovered_files.is_empty()) {
            let rect = ui.min_rect();
            ui.painter().rect_filled(rect, 9.0, Color32::from_black_alpha(110));
            ui.painter().rect_stroke(
                rect,
                9.0,
                egui::Stroke::new(1.6, theme.colors.window_active_text_fg),
                egui::StrokeKind::Outside,
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Solte para anexar",
                FontId::proportional(15.0),
                theme.colors.window_fg,
            );
        }
        self.send_files_box(ui.ctx(), peer, send_as_id, reply_to, can_attach);
        self.poll_composer_window(ui.ctx(), peer, reply_to, send_as_id, send_as_ready);
    }

    /// tdesktop's SendFilesBox: one modal over the composer with a tile per
    /// queued file — thumbnail or file-type glyph, caption field, reorder
    /// and remove controls, the album and compress choices. It shows as
    /// soon as the chat has queued files (pick or drop) and sends through
    /// the same `Request::Attach` the composer uses.
    fn send_files_box(
        &mut self,
        ctx: &egui::Context,
        peer: i64,
        send_as_id: Option<i64>,
        reply: Option<i32>,
        can_attach: bool,
    ) {
        let Some(paths) = self
            .attachments
            .get(&peer)
            .filter(|queue| !queue.is_empty())
            .cloned()
        else {
            return;
        };
        let mut captions = self
            .attachment_captions
            .get(&peer)
            .cloned()
            .unwrap_or_default();
        sync_attachment_captions(&mut captions, &paths);
        let mut options = self
            .attachment_options
            .get(&peer)
            .copied()
            .unwrap_or_default();
        let theme = crate::theme::current(ctx);
        let sending = self.sending == Some(peer);
        let album = options.group_as_album && paths.len() > 1;
        let all_photos = paths.iter().all(|path| attachment_is_photo(path));
        let mut remove = None;
        let mut shift = None;
        let mut send = false;
        let mut cancel = false;

        egui::Modal::new(egui::Id::unique(("send-files-box", peer)))
            .frame(
                egui::Frame::popup(&ctx.global_style())
                    .fill(theme.colors.window_bg)
                    .inner_margin(egui::Margin::same(16))
                    .corner_radius(10)
                    .stroke(egui::Stroke::new(1.0, theme.colors.border)),
            )
            .backdrop_color(Color32::from_black_alpha(160))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                let count_label = if paths.len() == 1 {
                    "1 arquivo".to_owned()
                } else {
                    format!("{} arquivos", paths.len())
                };
                let size_label = format_cache_size(
                    paths
                        .iter()
                        .filter_map(|path| path.metadata().ok())
                        .map(|metadata| metadata.len())
                        .sum(),
                );
                ui.horizontal(|ui| {
                    ui.heading("Enviar arquivos");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{count_label} · {size_label}"))
                                .color(theme.colors.dialogs_text_fg),
                        );
                    });
                });
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .id_salt(("send-files-tiles", peer))
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for (index, path) in paths.iter().enumerate() {
                            ui.push_id(index, |ui| {
                                egui::Frame::new()
                                    .fill(theme.colors.filter_input_inactive_bg)
                                    .corner_radius(8)
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            // Thumbnail for photos, the file-type
                                            // glyph for everything else.
                                            let tile_size = vec2(96.0, 64.0);
                                            let (tile_rect, _) = ui.allocate_exact_size(
                                                tile_size,
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().rect_filled(
                                                tile_rect,
                                                6.0,
                                                theme.colors.window_bg,
                                            );
                                            match attachment_thumbnail(
                                                ui,
                                                &mut self.attachment_thumbnails,
                                                path,
                                            ) {
                                                Some(texture) => {
                                                    ui.painter().image(
                                                        texture.id(),
                                                        tile_rect,
                                                        Rect::from_min_max(
                                                            Pos2::ZERO,
                                                            Pos2::new(1.0, 1.0),
                                                        ),
                                                        Color32::WHITE,
                                                    );
                                                }
                                                None => crate::icons::draw(
                                                    ui.painter(),
                                                    tile_rect.center(),
                                                    attachment_kind_icon(path),
                                                    30.0,
                                                    theme.colors.menu_icon_fg,
                                                ),
                                            }
                                            ui.vertical(|ui| {
                                                let name = path
                                                    .file_name()
                                                    .map(|name| name.to_string_lossy())
                                                    .unwrap_or_else(|| "arquivo".into());
                                                ui.add(
                                                    egui::Label::new(name).truncate(),
                                                );
                                                let extension = path
                                                    .extension()
                                                    .and_then(|extension| {
                                                        extension.to_str()
                                                    })
                                                    .unwrap_or("ARQ")
                                                    .to_ascii_uppercase();
                                                let details = path
                                                    .metadata()
                                                    .ok()
                                                    .filter(|metadata| metadata.is_file())
                                                    .map_or(extension.clone(), |metadata| {
                                                        format!(
                                                            "{extension} · {}",
                                                            format_cache_size(metadata.len())
                                                        )
                                                    });
                                                ui.label(
                                                    egui::RichText::new(details)
                                                        .size(theme.typography.small)
                                                        .color(theme.colors.dialogs_text_fg),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .small_button("×")
                                                        .on_hover_text("Remover este arquivo")
                                                        .clicked()
                                                    {
                                                        remove = Some(index);
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            index + 1 < paths.len(),
                                                            egui::Button::new("↓"),
                                                        )
                                                        .on_hover_text("Mover para baixo")
                                                        .clicked()
                                                    {
                                                        shift = Some((index, false));
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            index > 0,
                                                            egui::Button::new("↑"),
                                                        )
                                                        .on_hover_text("Mover para cima")
                                                        .clicked()
                                                    {
                                                        shift = Some((index, true));
                                                    }
                                                },
                                            );
                                        });
                                        if !album {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut captions[index])
                                                    .desired_width(ui.available_width())
                                                    .hint_text("Legenda…"),
                                            );
                                        }
                                    });
                            });
                        }
                    });

                if album {
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut captions[0])
                            .desired_width(ui.available_width())
                            .hint_text("Legenda do álbum…"),
                    );
                }

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if paths.len() > 1 {
                        ui.checkbox(&mut options.group_as_album, "Agrupar como álbum");
                        ui.separator();
                    }
                    ui.add_enabled(
                        all_photos,
                        egui::Checkbox::new(&mut options.compress_photos, "Enviar como foto"),
                    )
                    .on_hover_text("Só para imagens");
                });

                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let send_label = if paths.len() == 1 {
                        "Enviar arquivo".to_owned()
                    } else {
                        format!("Enviar {} arquivos", paths.len())
                    };
                    if ui
                        .add_enabled(
                            can_attach && !sending,
                            egui::Button::new(send_label),
                        )
                        .clicked()
                    {
                        send = true;
                    }
                    if ui.button("Cancelar").clicked() {
                        cancel = true;
                    }
                });
            });

        if let Some(index) = remove {
            drop_attachment(
                &mut self.attachments,
                &mut self.attachment_captions,
                &mut self.attachment_options,
                &mut self.attachment_thumbnails,
                peer,
                index,
            );
            return;
        }
        if let Some((index, up)) = shift {
            if let Some(queue) = self.attachments.get_mut(&peer) {
                let target = if up { index.saturating_sub(1) } else { (index + 1).min(queue.len() - 1) };
                queue.swap(index, target);
            }
            if let Some(entry) = self.attachment_captions.get_mut(&peer) {
                let target = if up { index.saturating_sub(1) } else { (index + 1).min(entry.len() - 1) };
                entry.swap(index, target);
            }
            return;
        }
        if cancel {
            self.attachments.remove(&peer);
            self.attachment_captions.remove(&peer);
            self.attachment_options.remove(&peer);
            self.attachment_thumbnails.clear();
            return;
        }
        self.attachment_captions.insert(peer, captions.clone());
        self.attachment_options.insert(peer, options);
        if send {
            let request = Request::Attach {
                peer,
                paths,
                caption: captions.first().cloned().unwrap_or_default(),
                captions,
                reply,
                send_as_id,
                group_as_album: options.group_as_album,
                compress_photos: options.compress_photos,
            };
            if self.request.send(request).is_ok() {
                self.sending = Some(peer);
                self.sending_closed_edit_draft = None;
            } else {
                self.error = Some("Não foi possível iniciar o envio.".into());
            }
        }
    }

    fn poll_composer_window(
        &mut self,
        ctx: &egui::Context,
        peer: i64,
        reply_to: Option<i32>,
        send_as_id: Option<i64>,
        send_as_ready: bool,
    ) {
        let fixture = self.poll_composer_fixture;
        let live = self.live;
        let connected = self.connected;
        let sending = self.sending == Some(peer);
        let Some(form) = self.poll_composer.as_mut() else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("poll_composer")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Criar enquete");
            ui.label("Pergunta");
            ui.add(
                egui::TextEdit::singleline(&mut form.question)
                    .hint_text("Faça uma pergunta")
                    .char_limit(MAX_POLL_QUESTION_LEN)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            ui.label("Opções");
            let mut remove_last = false;
            egui::ScrollArea::vertical()
                .max_height(250.0)
                .show(ui, |ui| {
                    for (index, answer) in form.answers.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}.", index + 1));
                            ui.add_enabled_ui(!form.waiting, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(answer)
                                        .hint_text(format!("Opção {}", index + 1))
                                        .char_limit(MAX_POLL_ANSWER_LEN)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                        });
                    }
                });
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!form.waiting && form.answers.len() < MAX_POLL_ANSWERS, |ui| {
                    if ui.small_button("＋ Adicionar opção").clicked() {
                        form.answers.push(String::new());
                    }
                });
                ui.add_enabled_ui(!form.waiting && form.answers.len() > 2, |ui| {
                    remove_last = ui.small_button("− Remover última").clicked();
                });
            });
            if remove_last {
                form.answers.pop();
            }
            ui.add_space(8.0);
            ui.checkbox(&mut form.anonymous, "Votação anônima");
            ui.checkbox(&mut form.multiple_choice, "Permitir múltiplas respostas");

            if let Some(error) = form.validation_error() {
                ui.colored_label(crate::theme::current(ui.ctx()).colors.attention_button_fg, error);
            }
            if let Some(error) = &form.error {
                ui.colored_label(crate::theme::current(ui.ctx()).colors.attention_button_fg, error);
            }
            if fixture {
                ui.weak("Prévia sintética · o envio está desativado.");
            } else if !live || !connected {
                ui.weak("Conecte-se para enviar a enquete.");
            }

            let validation_error = form.validation_error().is_some();
            let can_send = !fixture
                && live
                && connected
                && send_as_ready
                && !sending
                && !form.waiting
                && !validation_error;
            let mut submission = None;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!form.waiting, egui::Button::new("Cancelar"))
                    .clicked()
                {
                    ui.close();
                }
                let label = if form.waiting {
                    "Enviando…"
                } else {
                    "Enviar enquete"
                };
                if ui.add_enabled(can_send, egui::Button::new(label)).clicked() {
                    submission = Some((
                        form.question.trim().to_owned(),
                        form.answers
                            .iter()
                            .map(|answer| answer.trim().to_owned())
                            .collect::<Vec<_>>(),
                        form.anonymous,
                        form.multiple_choice,
                    ));
                }
            });
            submission
        });
        let should_close = modal.should_close() && !form.waiting;
        let submission = modal.inner;
        if should_close {
            self.poll_composer = None;
            return;
        }
        if let Some((question, answers, anonymous, multiple_choice)) = submission {
            let request = Request::SendPoll {
                peer,
                question,
                answers,
                anonymous,
                multiple_choice,
                reply: reply_to,
                send_as_id,
            };
            match self.request.send(request) {
                Ok(()) => {
                    form.waiting = true;
                    form.error = None;
                    self.sending = Some(peer);
                }
                Err(error) => form.error = Some(format!("Não foi possível enviar: {error}")),
            }
        }
    }

    fn schedule_message_window(&mut self, ctx: &egui::Context) {
        let Some(mut schedule) = self.schedule_dialog.take() else {
            return;
        };
        let can_send = self.live
            && self.connected
            && !self.scheduled_message_fixture
            && self.sending != Some(schedule.peer);
        let theme = crate::theme::current(ctx);
        let mut close = false;
        let mut send_now = false;
        let mut send_date = None;

        egui::Modal::new(egui::Id::unique("schedule-message-dialog"))
            .frame(
                egui::Frame::popup(&ctx.global_style())
                    .fill(theme.colors.window_bg)
                    .inner_margin(egui::Margin::same(20))
                    .corner_radius(10)
                    .stroke(egui::Stroke::new(1.0, theme.colors.border)),
            )
            .backdrop_color(Color32::from_black_alpha(160))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.heading("Agendar mensagem");
                ui.add_space(4.0);
                ui.label("Escolha quando o Telegram deve enviar esta mensagem.");
                ui.add_space(12.0);

                egui::Frame::new()
                    .fill(theme.colors.filter_input_inactive_bg)
                    .corner_radius(8)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        if let Some(reply) = schedule.reply {
                            ui.label(format!("Resposta à mensagem #{reply}"));
                        }
                        let identity = schedule.send_as_id.and_then(|id| {
                            self.send_as_identities
                                .get(&schedule.peer)?
                                .iter()
                                .find(|identity| identity.id == id)
                        });
                        if let Some(identity) = identity {
                            ui.label(format!("Enviar como {}", identity.title));
                        }
                        ui.add(
                            egui::Label::new(&schedule.text)
                                .wrap()
                                .selectable(false),
                        );
                    });

                ui.add_space(14.0);
                ui.label(egui::RichText::new("Data e horário locais").strong());
                ui.add_space(4.0);

                // tdesktop's quick slots: one click, done.
                ui.horizontal_wrapped(|ui| {
                    for (label, day, hour, minute) in ScheduleDialog::quick_slots() {
                        let slot = format!("{label} · {hour:02}:{minute:02}");
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(slot)
                                        .size(theme.typography.small),
                                )
                                .corner_radius(6.0),
                            )
                            .clicked()
                        {
                            schedule.day = day;
                            schedule.hour = hour;
                            schedule.minute = minute;
                            schedule.view_month = (day.year(), day.month());
                            schedule.error = None;
                        }
                    }
                });

                schedule_calendar(ui, &mut schedule, &theme);

                ui.horizontal(|ui| {
                    let stepper = |ui: &mut Ui, label: &str, value: u32| {
                        ui.label(label);
                        if ui.small_button("−").clicked() {
                            return value.saturating_sub(1);
                        }
                        ui.label(egui::RichText::new(format!("{value:02}")).strong());
                        if ui.small_button("+").clicked() {
                            return value + 1;
                        }
                        value
                    };
                    let hour = stepper(ui, "Hora", schedule.hour);
                    schedule.hour = hour % 24;
                    ui.separator();
                    let minute = stepper(ui, "Minuto", schedule.minute);
                    schedule.minute = minute % 60;
                });
                ui.add_space(4.0);
                let picked = format!(
                    "{} · {:02}:{:02}",
                    crate::rich_text::format_day_pill(schedule.day),
                    schedule.hour,
                    schedule.minute,
                );
                ui.label(
                    egui::RichText::new(picked)
                        .size(theme.typography.small)
                        .color(theme.colors.dialogs_text_fg),
                );
                ui.weak("Envio no fuso deste dispositivo.");
                let validation = schedule.timestamp();
                if let Err(error) = &validation {
                    ui.colored_label(theme.colors.attention_button_fg, error);
                }
                if let Some(error) = &schedule.error {
                    ui.colored_label(theme.colors.attention_button_fg, error);
                }
                if self.scheduled_message_fixture {
                    ui.add_space(6.0);
                    ui.weak("Prévia sintética · envio e agendamento desativados");
                }

                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let schedule_enabled = can_send && validation.is_ok();
                    if ui
                        .add_enabled(schedule_enabled, egui::Button::new("Agendar mensagem"))
                        .clicked()
                    {
                        send_date = validation.ok();
                    }
                    if ui
                        .add_enabled(can_send, egui::Button::new("Enviar agora"))
                        .clicked()
                    {
                        send_now = true;
                    }
                    if ui.button("Voltar").clicked() {
                        close = true;
                    }
                });
            });

        if close {
            return;
        }
        let schedule_date = if send_now {
            Some(None)
        } else {
            send_date.map(Some)
        };
        if let Some(schedule_date) = schedule_date {
            let request = Request::Send {
                peer: schedule.peer,
                text: schedule.text.clone(),
                reply: schedule.reply,
                schedule_date,
                send_as_id: schedule.send_as_id,
            };
            if self.request.send(request).is_ok() {
                self.sending = Some(schedule.peer);
                self.sending_closed_edit_draft = None;
                return;
            }
            schedule.error = Some("Não foi possível iniciar o envio.".into());
        }
        self.schedule_dialog = Some(schedule);
    }

    /// The chat's pending scheduled messages, as a window in the same family
    /// as the in-chat search: one row per message with its send date and
    /// preview, a delete button per row (confirmed by the modal below) and a
    /// jump for rows already visible in the history.
    fn scheduled_messages_window(&mut self, ctx: &egui::Context) {
        let theme = crate::theme::current(ctx);
        if let Some((peer, id)) = self.confirm_cancel_schedule {
            let frame = egui::Frame::popup(&ctx.global_style())
                .fill(theme.colors.window_bg)
                .inner_margin(egui::Margin::same(18))
                .corner_radius(8)
                .stroke(egui::Stroke::new(1.0, theme.colors.border));
            let modal = egui::Modal::new(egui::Id::unique("confirm_cancel_scheduled"))
                .frame(frame)
                .backdrop_color(Color32::from_black_alpha(150))
                .show(ctx, |ui| {
                    ui.set_width(310.0);
                    ui.heading("Cancelar agendamento");
                    ui.add_space(6.0);
                    ui.label("Excluir esta mensagem agendada? Ela não será enviada.");
                    ui.add_space(14.0);
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            let cancel = egui::Button::new(
                                egui::RichText::new("Cancelar envio")
                                    .font(appearance::themed_font(
                                        ui.ctx(),
                                        appearance::STYLE_BUTTON,
                                    ))
                                    .color(Color32::WHITE),
                            )
                            .fill(theme.colors.attention_button_fg)
                            .corner_radius(16);
                            if ui.add(cancel).clicked() {
                                let _ = self.request.send(Request::DeleteScheduled {
                                    peer,
                                    ids: vec![id],
                                });
                                self.confirm_cancel_schedule = None;
                            }
                            if ui.button("Voltar").clicked() {
                                self.confirm_cancel_schedule = None;
                            }
                        },
                    );
                });
            if modal.should_close() {
                self.confirm_cancel_schedule = None;
            }
        }
        if !self.scheduled_window_open {
            return;
        }
        let Some(peer) = self.peer else {
            self.scheduled_window_open = false;
            return;
        };
        let mut open = true;
        egui::Window::new("Mensagens agendadas")
            .collapsible(false)
            .default_width(400.0)
            .open(&mut open)
            .show(ctx, |ui| {
                // Cloned so the rows do not borrow `self` across the jump
                // and cancel actions below.
                match self.scheduled.clone() {
                    None if self.connected => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Carregando mensagens agendadas…");
                        });
                    }
                    None => {
                        ui.label("Conecte-se para ver as mensagens agendadas.");
                        if ui.button("Conectar").clicked() {
                            self.refresh();
                        }
                    }
                    Some(Err(error)) => {
                        ui.colored_label(theme.colors.attention_button_fg, error);
                        if ui.button("Tentar novamente").clicked() {
                            self.load_scheduled(peer);
                        }
                    }
                    Some(Ok(rows)) if rows.is_empty() => {
                        ui.label("Nenhuma mensagem agendada.");
                    }
                    Some(Ok(rows)) => {
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for row in &rows {
                                    self.scheduled_row_line(ui, ctx, peer, row);
                                }
                            });
                    }
                }
            });
        if !open {
            self.scheduled_window_open = false;
        }
    }

    /// One scheduled message in the list, in the visual family of the shared
    /// media rows: icon tile, preview and send date, with a delete button.
    fn scheduled_row_line(&mut self, ui: &mut Ui, ctx: &egui::Context, peer: i64, row: &MessageRow) {
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), egui::Sense::hover());
        let response = ui.interact(
            rect,
            ui.make_persistent_id(("scheduled-message", peer, row.id)),
            egui::Sense::click(),
        );
        if response.hovered() {
            ui.painter().rect_filled(rect, 6, colors.dialogs_bg_over);
        }
        let icon_rect = Rect::from_min_size(rect.left_top() + vec2(4.0, 4.0), vec2(44.0, 44.0));
        ui.painter()
            .rect_filled(icon_rect, 6, colors.dialogs_bg_active);
        crate::icons::draw(
            ui.painter(),
            icon_rect.center(),
            Icon::Schedule,
            22.0,
            colors.window_active_text_fg,
        );
        let title = pinned_preview(row);
        // `dialog_date` already reads as a time for today; add the date
        // otherwise.
        let today = chrono::DateTime::from_timestamp(row.date, 0)
            .map(|date| date.with_timezone(&Local).date_naive() == Local::now().date_naive())
            .unwrap_or(false);
        let detail = if today {
            local_time(row.date)
        } else {
            format!("{} · {}", dialog_date(row.date), local_time(row.date))
        };
        list_line(
            ui,
            rect.left_top() + vec2(58.0, 8.0),
            rect.width() - 118.0,
            &title,
            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
            colors.window_fg,
        );
        list_line(
            ui,
            rect.left_top() + vec2(58.0, 28.0),
            rect.width() - 118.0,
            &detail,
            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
            colors.dialogs_text_fg,
        );
        let jumpable = self
            .history
            .binary_search_by_key(&row.id, |row| row.id)
            .is_ok();
        // A per-row close button, drawn like the shared icon buttons since
        // `icon_button` only takes static ids.
        let cancel_rect =
            Rect::from_center_size(rect.right_center() - vec2(24.0, 0.0), vec2(32.0, 32.0));
        let cancel = ui.interact(
            cancel_rect,
            ui.make_persistent_id(("cancel-scheduled-message", peer, row.id)),
            egui::Sense::click(),
        );
        if cancel.hovered() {
            ui.painter().circle_filled(
                cancel_rect.center(),
                cancel_rect.width() * 0.48,
                colors.dialogs_bg_over,
            );
        }
        crate::icons::draw(
            ui.painter(),
            cancel_rect.center(),
            Icon::Close,
            19.0,
            colors.menu_icon_fg,
        );
        if cancel
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Cancelar agendamento")
            .clicked()
        {
            self.confirm_cancel_schedule = Some((peer, row.id));
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if jumpable {
                "Abrir esta mensagem no histórico"
            } else {
                "Aguardando o horário de envio; só pode ser cancelada por aqui"
            })
            .clicked()
            && jumpable
        {
            self.navigate_to_message(peer, row.id, ctx);
        }
    }

    fn action_windows(&mut self, ctx: &egui::Context) {
        self.schedule_message_window(ctx);
        self.scheduled_messages_window(ctx);
        if self.search_open
            && let Some(peer) = self.peer
        {
            let theme = crate::theme::current(ctx);
            let colors = theme.colors;
            let mut open = true;
            let mut jumped = None;
            let mut stepped = None;
            egui::Window::new("Buscar na conversa")
                .default_width(400.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    let query = self.message_query.trim().to_owned();
                    if !query.is_empty() {
                        // "N of M" over every occurrence in the results.
                        let matches = self.search_match_list();
                        let total = matches.len();
                        let current = self
                            .search_active
                            .and_then(|active| matches.iter().position(|m| *m == active))
                            .map(|index| index + 1);
                        ui.horizontal(|ui| {
                            ui.label(match (current, total) {
                                (Some(current), total) if total > 0 => {
                                    format!("{current} de {total}")
                                }
                                _ => if total > 0 { format!("de {total}") } else { "0 de 0".to_owned() },
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if chevron_button(ui, false) {
                                    stepped = Some(1);
                                }
                                if chevron_button(ui, true) {
                                    stepped = Some(-1);
                                }
                                if self.search_pending {
                                    ui.spinner();
                                }
                            });
                        });
                    } else {
                        let ready = !self.search_pending;
                        if ui.add_enabled(ready, egui::Button::new("Buscar")).clicked() {
                            self.submit_message_search(peer);
                        }
                        if self.search_pending {
                            ui.spinner();
                        }
                    }
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for row in &self.search_results {
                                let masked = chats::mask_spoilers(&row.text, &row.entities);
                                let excerpt: String = masked.chars().take(120).collect();
                                let active =
                                    self.search_active.is_some_and(|(id, _)| id == row.id);
                                let label = egui::RichText::new(format!(
                                    "{}  {excerpt}",
                                    local_time(row.date)
                                ))
                                .color(if active { colors.window_active_text_fg } else { colors.window_fg });
                                if ui
                                    .add(egui::Button::new(label).fill(if active {
                                        colors.dialogs_bg_active
                                    } else {
                                        Color32::TRANSPARENT
                                    }))
                                    .clicked()
                                {
                                    jumped = Some(row.id);
                                }
                            }
                        });
                });
            self.search_open = open;
            if let Some(step) = stepped {
                self.goto_search_match(step, ctx);
            }
            if let Some(id) = jumped {
                self.search_active = Some((id, 0));
                self.navigate_to_message(peer, id, ctx);
            }
        }
        if let Some(confirm) = self.confirm_delete.clone() {
            let ConfirmDelete { peer, ids, revoke } = &confirm;
            let prompt = if ids.len() == 1 {
                "Excluir esta mensagem?".to_owned()
            } else {
                format!("Excluir {} mensagens?", ids.len())
            };
            let theme = crate::theme::current(ctx);
            let frame = egui::Frame::popup(&ctx.global_style())
                .fill(theme.colors.window_bg)
                .inner_margin(egui::Margin::same(18))
                .corner_radius(8)
                .stroke(egui::Stroke::new(1.0, theme.colors.border));
            let modal = egui::Modal::new(egui::Id::unique("confirm_delete_messages"))
                .frame(frame)
                .backdrop_color(Color32::from_black_alpha(150))
                .show(ctx, |ui| {
                    ui.set_width(310.0);
                    ui.heading("Excluir mensagem");
                    ui.add_space(6.0);
                    ui.label(prompt);
                    if *revoke {
                        ui.add_space(6.0);
                        ui.label("A mensagem será excluída para todos os participantes.");
                    } else if channel_peer(*peer) {
                        ui.add_space(6.0);
                        ui.label("Em canais e supergrupos a exclusão vale para todos.");
                    }
                    ui.add_space(14.0);
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            let delete = egui::Button::new(
                                egui::RichText::new(if *revoke {
                                    "Excluir para todos"
                                } else {
                                    "Excluir"
                                })
                                .font(appearance::themed_font(
                                    ui.ctx(),
                                    appearance::STYLE_BUTTON,
                                ))
                                .color(Color32::WHITE),
                            )
                            .fill(theme.colors.attention_button_fg)
                            .corner_radius(16);
                            let request = if *revoke {
                                Request::DeleteEveryone {
                                    peer: *peer,
                                    ids: ids.clone(),
                                }
                            } else {
                                Request::Delete {
                                    peer: *peer,
                                    ids: ids.clone(),
                                }
                            };
                            if ui.add(delete).clicked() {
                                let _ = self.request.send(request);
                                self.confirm_delete = None;
                            }
                            if ui.button("Cancelar").clicked() {
                                self.confirm_delete = None;
                            }
                        },
                    );
                });
            if modal.should_close() {
                self.confirm_delete = None;
            }
        }
        if let Some((source, ids)) = self.forward.clone() {
            let mut open = true;
            egui::Window::new("Encaminhar mensagem")
                .collapsible(false)
                .default_width(340.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.forward_query)
                            .hint_text("Buscar conversa"),
                    );
                    ui.checkbox(&mut self.forward_hide_sender, "Ocultar nome do remetente");
                    let query = self.forward_query.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for row in self
                                .dialogs
                                .iter()
                                .filter(|row| {
                                    row.can_post
                                        && dialog_title(row).to_lowercase().contains(&query)
                                })
                                .take(80)
                            {
                                if ui
                                    .selectable_label(
                                        self.forward_target == Some(row.id),
                                        dialog_title(row),
                                    )
                                    .clicked()
                                {
                                    self.forward_target = Some(row.id);
                                }
                            }
                        });
                    if let Some(target) = self.forward_target
                        && ui.button("Encaminhar").clicked()
                    {
                        let _ = self.request.send(Request::Forward {
                            source,
                            ids,
                            target,
                            drop_author: self.forward_hide_sender,
                        });
                        self.forward = None;
                        self.forward_hide_sender = false;
                        self.selection.clear();
                        self.selection_anchor = None;
                    }
                });
            if !open {
                self.forward = None;
                self.forward_hide_sender = false;
            }
        }
        self.report_window(ctx);
        self.media_viewer(ctx);
        self.profile_avatar_viewer(ctx);
        self.shortcuts_window(ctx);
    }

    fn report_window(&mut self, ctx: &egui::Context) {
        let Some(report) = &mut self.report else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("report_message")).show(ctx, |ui| {
            ui.set_width(310.0);
            ui.heading("Denunciar mensagem");
            if let Some(error) = &report.error {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
            if report.waiting {
                ui.spinner();
                return None;
            }
            match &report.step {
                Some(actions::ReportStep::Choose { title, options }) => {
                    ui.label(title);
                    egui::ScrollArea::vertical()
                        .max_height(270.0)
                        .show(ui, |ui| {
                            for (index, (label, _)) in options.iter().enumerate() {
                                ui.radio_value(&mut report.choice, Some(index), label);
                            }
                        });
                    if ui
                        .add_enabled(
                            report.choice.is_some(),
                            egui::Button::new("Confirmar motivo"),
                        )
                        .clicked()
                        && let Some(index) = report.choice
                    {
                        return Some((options[index].1.clone(), String::new()));
                    }
                }
                Some(actions::ReportStep::Comment { option, optional }) => {
                    ui.add(
                        egui::TextEdit::multiline(&mut report.comment)
                            .hint_text(if *optional {
                                "Comentário opcional"
                            } else {
                                "Descreva o motivo"
                            })
                            .char_limit(512),
                    );
                    if ui
                        .add_enabled(
                            *optional || !report.comment.trim().is_empty(),
                            egui::Button::new("Enviar denúncia"),
                        )
                        .clicked()
                    {
                        return Some((option.clone(), report.comment.trim().to_owned()));
                    }
                }
                None if ui.button("Tentar novamente").clicked() => {
                    return Some((Vec::new(), String::new()));
                }
                _ => {}
            }
            if ui.button("Cancelar").clicked() {
                ui.close();
            }
            None
        });
        if modal.should_close() {
            self.report = None;
        } else if let Some((option, comment)) = modal.inner {
            self.report_step(option, comment);
        }
    }

    /// tdesktop-style lightbox: a full-window dark overlay (not a content-sized
    /// modal) with zoom/pan, local rotate/flip, a ⋮ menu reusing the bubble
    /// action paths, the whole loaded history in a virtualised bottom filmstrip
    /// and the caption rendered through the message entities pipeline.
    fn media_viewer(&mut self, ctx: &egui::Context) {
        let Some(key) = self.media_viewer else {
            return;
        };
        let media: Vec<_> = self
            .history
            .iter()
            .filter(|row| viewable_media(row))
            .map(|row| (row.peer_id, row.id))
            .collect();
        let Some(position) = media.iter().position(|media_key| *media_key == key) else {
            self.media_viewer = None;
            self.media_viewer_transform.reset(None);
            return;
        };
        let Some(row) = self.history.iter().find(|row| (row.peer_id, row.id) == key).cloned()
        else {
            self.media_viewer = None;
            self.media_viewer_transform.reset(None);
            return;
        };
        let image = self.pictures.get(&self.request, &row).cloned();
        let previous = position.checked_sub(1).and_then(|index| media.get(index)).copied();
        let next = media.get(position + 1).copied();
        let theme = crate::theme::current(ctx);
        let colors = theme.colors;
        let channel = channel_peer(key.0);
        let can_post = self
            .dialogs
            .iter()
            .find(|dialog| dialog.id == key.0)
            .is_some_and(|dialog| dialog.can_post);
        // Screenshot fixture (`--fixture-viewer-menu`): preview the full ⋮
        // menu, including the actions that need a live connection.
        let viewer_menu_fixture = std::env::args().any(|arg| arg == "--fixture-viewer-menu");
        let connected = self.connected || viewer_menu_fixture;
        let exporting = self.exporting_photo;

        if self.media_viewer_transform.key != Some(key) {
            self.media_viewer_transform.reset(Some(key));
        }
        let mut zoom = self.media_viewer_transform.zoom;
        let mut offset = self.media_viewer_transform.offset;
        let mut rotation = self.media_viewer_transform.rotation;
        let mut flipped = self.media_viewer_transform.flipped;

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
            && let Some(previous) = previous
        {
            self.media_viewer = Some(previous);
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
            && let Some(next) = next
        {
            self.media_viewer = Some(next);
            return;
        }

        // ⋮ menu picks accumulate here: applying the photo actions needs
        // `&mut self`, which the modal content borrows, so they run once the
        // modal returns.
        enum ViewerAction {
            Photo(photo_menu::Action),
            Rotate,
            Flip,
        }

        // The ⋮ menu picks accumulate here: applying the photo actions needs
        // `&mut self`, which the overlay closure borrows, so they run once it
        // returns.
        let mut close = false;
        let mut destination = None;
        let mut menu_action = None;
        let screen = ctx.content_rect();
        let filmstrip_offset_id = egui::Id::unique(("history-media-filmstrip", key.0));
        let mut filmstrip_offset = ctx
            .data_mut(|data| {
                data.get_temp::<f32>(filmstrip_offset_id.with("offset"))
                    .unwrap_or(f32::NAN)
            });

        let menu_open_id = egui::Id::unique("history-media-viewer-menu-open");
        let mut menu_open = ctx
            .data(|data| data.get_temp::<bool>(menu_open_id))
            .unwrap_or(false);
        // Escape closes the menu first, the lightbox second.
        if menu_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            menu_open = false;
        } else if ctx
            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.media_viewer = None;
            self.media_viewer_transform.reset(None);
            ctx.data_mut(|data| data.remove::<bool>(menu_open_id));
            return;
        }

        let exportable = image_message(&row) && (row.playable || viewer_menu_fixture);
        let deletable = !channel;
        let deletable_everyone = if channel {
            row.outgoing || can_post
        } else {
            row.outgoing
        };
        let mut menu_items: Vec<(&'static str, Option<Icon>, Option<MenuGlyph>, bool, ViewerAction)> =
            Vec::new();
        if connected && exportable && !exporting {
            menu_items.push((
                "Salvar como…",
                Some(Icon::Save),
                None,
                false,
                ViewerAction::Photo(photo_menu::Action::Save),
            ));
        }
        if connected && exportable {
            menu_items.push((
                "Copiar imagem",
                Some(Icon::Copy),
                None,
                false,
                ViewerAction::Photo(photo_menu::Action::CopyImage),
            ));
        }
        if !row.text.is_empty() {
            menu_items.push((
                "Copiar legenda",
                Some(Icon::Copy),
                None,
                false,
                ViewerAction::Photo(photo_menu::Action::CopyText),
            ));
        }
        if connected && channel {
            menu_items.push((
                "Copiar link da mensagem",
                Some(Icon::Link),
                None,
                false,
                ViewerAction::Photo(photo_menu::Action::CopyLink),
            ));
        }
        if connected {
            menu_items.push((
                "Encaminhar…",
                Some(Icon::Forward),
                None,
                false,
                ViewerAction::Photo(photo_menu::Action::Forward),
            ));
        }
        if image.is_some() {
            menu_items.push(("Girar", None, Some(MenuGlyph::Rotate), false, ViewerAction::Rotate));
            menu_items.push(("Espelhar", None, Some(MenuGlyph::Flip), false, ViewerAction::Flip));
        }
        if connected && deletable {
            menu_items.push((
                "Excluir para mim",
                Some(Icon::Delete),
                None,
                true,
                ViewerAction::Photo(photo_menu::Action::Delete),
            ));
        }
        if connected && deletable_everyone {
            menu_items.push((
                "Excluir para todos",
                Some(Icon::Delete),
                None,
                true,
                ViewerAction::Photo(photo_menu::Action::DeleteEveryone),
            ));
        }

        // Top bar geometry, shared by the overlay and the ⋮ menu anchoring.
        let top_h = 52.0;
        let top_bar = Rect::from_min_max(screen.min, pos2(screen.right(), screen.top() + top_h));
        let bar_cy = top_bar.center().y;
        let mut bar_x = top_bar.right() - 12.0;
        let (close_rect, more_rect, separator_rect, fit_rect, percent_rect, zoom_out_rect, zoom_in_rect) = {
            let mut slot = |width: f32| {
                bar_x -= width + 8.0;
                Rect::from_center_size(pos2(bar_x + width * 0.5, bar_cy), vec2(width, 28.0))
            };
            (
                slot(28.0),
                slot(28.0),
                slot(1.0),
                slot(96.0),
                slot(44.0),
                slot(28.0),
                slot(28.0),
            )
        };

        // Tooltip order: above every app layer, including the Foreground
        // date-pill painter that punches over Foreground modals.
        egui::Area::new(egui::Id::unique("history_media_viewer"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .sense(egui::Sense::hover())
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());

                // The caption shares the message pipeline, entities and link
                // spans included; spoilers render revealed.
                let caption_width = (screen.width() - 88.0).clamp(220.0, 640.0);
                let (caption, caption_links) = if !row.text.trim().is_empty() {
                    let (job, links, _) = crate::rich_text::build_message_job_with_theme(
                        ctx,
                        &row.text,
                        &row.entities,
                        row.outgoing,
                        true,
                        caption_width,
                        colors,
                        1.0,
                    );
                    (Some(ui.fonts_mut(|fonts| fonts.layout_job(job))), links)
                } else {
                    (None, Vec::new())
                };

                let info_h = 26.0;
                let filmstrip_h = if media.len() > 1 { 74.0 } else { 0.0 };
                let caption_h = caption
                    .as_ref()
                    .map_or(0.0, |galley| galley.size().y.min(132.0) + 8.0);
                let bottom_h = filmstrip_h + info_h + caption_h;
                let image_area = Rect::from_min_max(
                    pos2(screen.left(), screen.top() + top_h),
                    pos2(screen.right(), screen.bottom() - bottom_h),
                );

                // The overlay surface spans the whole window, so clicks on
                // empty lightbox space close the viewer like the backdrop of
                // the old content-sized modal did; with the ⋮ menu open the
                // first click only dismisses the menu.
                let mut surface = ui.new_child(
                    egui::UiBuilder::new().max_rect(screen).sense(egui::Sense::click()),
                );
                surface.set_min_size(screen.size());
                // The scrim lives here rather than on a Modal backdrop, so it
                // keeps covering every app layer (the date pill included).
                surface
                    .painter()
                    .rect_filled(screen, 0.0, colors.media_viewer_scrim);
                if surface.response().clicked() {
                    if menu_open {
                        menu_open = false;
                    } else {
                        close = true;
                    }
                }

                let mut bar = ui.new_child(
                    egui::UiBuilder::new().max_rect(top_bar).sense(egui::Sense::click()),
                );
                bar.painter()
                    .rect_filled(top_bar, 0.0, colors.media_viewer_bar_bg);
                bar.painter().text(
                    pos2(top_bar.left() + 18.0, bar_cy),
                    Align2::LEFT_CENTER,
                    format!("{} de {}", position + 1, media.len()),
                    appearance::themed_font(ui.ctx(), appearance::STYLE_CAPTION_STRONG),
                    colors.window_fg,
                );

                if bar
                    .put(
                        close_rect,
                        egui::Button::new(egui::RichText::new("×").size(18.0)),
                    )
                    .on_hover_text("Fechar")
                    .clicked()
                {
                    close = true;
                }

                // The ⋮ menu button, tdesktop's lightbox actions entry point.
                let more_id = egui::Id::unique("history-media-viewer-more");
                let more_response = bar.interact(more_rect, more_id, egui::Sense::click());
                if more_response.hovered() {
                    bar.painter()
                        .rect_filled(more_rect, 8.0, Color32::from_white_alpha(26));
                }
                crate::icons::draw(
                    bar.painter(),
                    more_rect.center(),
                    Icon::More,
                    17.0,
                    colors.window_fg,
                );

                bar.painter().line_segment(
                    [
                        pos2(separator_rect.center().x, bar_cy - 11.0),
                        pos2(separator_rect.center().x, bar_cy + 11.0),
                    ],
                    egui::Stroke::new(1.0, Color32::from_white_alpha(46)),
                );

                if bar
                    .put(fit_rect, egui::Button::new("Ajustar"))
                    .on_hover_text("Ajustar à tela")
                    .clicked()
                {
                    zoom = 1.0;
                    offset = egui::Vec2::ZERO;
                }
                bar.painter().text(
                    percent_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.0}%", zoom * 100.0),
                    appearance::themed_font(ui.ctx(), appearance::STYLE_CAPTION),
                    colors.dialogs_date_fg,
                );
                if bar
                    .put(zoom_out_rect, egui::Button::new("−"))
                    .on_hover_text("Reduzir zoom")
                    .clicked()
                {
                    let new_zoom = (zoom / 1.25).max(1.0);
                    offset *= new_zoom / zoom;
                    zoom = new_zoom;
                }
                if bar
                    .put(zoom_in_rect, egui::Button::new("+"))
                    .on_hover_text("Ampliar imagem")
                    .clicked()
                {
                    let new_zoom = (zoom * 1.25).min(6.0);
                    offset *= new_zoom / zoom;
                    zoom = new_zoom;
                }

                if more_response.clicked() {
                    menu_open = !menu_open;
                }
                // Screenshot fixture: open the menu straight away once.
                if viewer_menu_fixture {
                    let seeded_id = menu_open_id.with("fixture-seeded");
                    if bar.data(|data| data.get_temp::<bool>(seeded_id).is_none()) {
                        bar.data_mut(|data| {
                            data.insert_temp(seeded_id, true);
                            data.insert_temp(menu_open_id, true);
                        });
                        menu_open = true;
                    }
                }

                let mut image_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(image_area)
                        .sense(egui::Sense::click_and_drag()),
                );
                let (area, response) = image_ui
                    .allocate_exact_size(image_area.size(), egui::Sense::click_and_drag());

                if response.dragged() {
                    offset += response.drag_delta();
                }
                if response.hovered() {
                    let scroll = ctx.input(|input| input.smooth_scroll_delta.y);
                    if scroll.abs() > f32::EPSILON {
                        let new_zoom = (zoom * (scroll * 0.004).exp()).clamp(1.0, 6.0);
                        if let Some(pointer) = response.interact_pointer_pos() {
                            let anchor = pointer - area.center();
                            let ratio = new_zoom / zoom;
                            offset = anchor - (anchor - offset) * ratio;
                        }
                        zoom = new_zoom;
                    }
                }

                let painter = image_ui.painter().with_clip_rect(area);
                if let Some(image) = &image {
                    let natural = image.size_vec2().max(vec2(1.0, 1.0));
                    let quarter_turns = rotation % 4;
                    let effective_natural = if quarter_turns % 2 == 1 {
                        vec2(natural.y, natural.x)
                    } else {
                        natural
                    };
                    let fit_scale = (area.width() / effective_natural.x)
                        .min(area.height() / effective_natural.y);
                    // The bounding box after the rotation, which the pan
                    // offsets are clamped against.
                    let effective_size = effective_natural * fit_scale * zoom;
                    let overflow = ((effective_size - area.size()) * 0.5).max(egui::Vec2::ZERO);
                    offset.x = offset.x.clamp(-overflow.x, overflow.x);
                    offset.y = offset.y.clamp(-overflow.y, overflow.y);

                    let (sin, cos) = match quarter_turns {
                        1 => (1.0, 0.0),
                        2 => (0.0, -1.0),
                        3 => (-1.0, 0.0),
                        _ => (0.0, 1.0),
                    };
                    let center = area.center() + offset;
                    let (half_w, half_h) = if quarter_turns % 2 == 1 {
                        (effective_size.y * 0.5, effective_size.x * 0.5)
                    } else {
                        (effective_size.x * 0.5, effective_size.y * 0.5)
                    };
                    let mut mesh = egui::Mesh::default();
                    mesh.texture_id = image.id();
                    for &(dx, dy, u, v) in &[
                        (-half_w, -half_h, 0.0, 0.0),
                        (half_w, -half_h, 1.0, 0.0),
                        (half_w, half_h, 1.0, 1.0),
                        (-half_w, half_h, 0.0, 1.0),
                    ] {
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: center + vec2(dx * cos - dy * sin, dx * sin + dy * cos),
                            uv: pos2(if flipped { 1.0 - u } else { u }, v),
                            color: Color32::WHITE,
                        });
                    }
                    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                    painter.add(mesh);
                    if response.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if response.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                } else if row.kind == "sticker" {
                    let animated = Path::new(&row.file_name)
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            matches!(extension.to_ascii_lowercase().as_str(), "tgs" | "webm")
                        });
                    painter.text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        if animated {
                            "Prévia animada indisponível"
                        } else {
                            "Prévia do sticker indisponível"
                        },
                        appearance::themed_font(ui.ctx(), appearance::STYLE_BODY),
                        colors.window_fg,
                    );
                } else {
                    painter.text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        "Carregando mídia do histórico local…",
                        appearance::themed_font(ui.ctx(), appearance::STYLE_BODY),
                        colors.window_fg,
                    );
                }

                // Side chevrons, like tdesktop's neighbour navigation. Added
                // after the image interact so the buttons win the hit test.
                if let Some(previous) = previous {
                    let rect = Rect::from_center_size(
                        pos2(screen.left() + 26.0, image_area.center().y),
                        vec2(36.0, 60.0),
                    );
                    if ui
                        .put(rect, egui::Button::new(egui::RichText::new("‹").size(22.0)))
                        .clicked()
                    {
                        destination = Some(previous);
                    }
                }
                if let Some(next) = next {
                    let rect = Rect::from_center_size(
                        pos2(screen.right() - 26.0, image_area.center().y),
                        vec2(36.0, 60.0),
                    );
                    if ui
                        .put(rect, egui::Button::new(egui::RichText::new("›").size(22.0)))
                        .clicked()
                    {
                        destination = Some(next);
                    }
                }

                // Bottom band: caption over the info row over the filmstrip.
                let bottom_top = screen.bottom() - bottom_h;
                let bottom_bar =
                    Rect::from_min_max(pos2(screen.left(), bottom_top), screen.max);
                let band = ui.new_child(
                    egui::UiBuilder::new().max_rect(bottom_bar).sense(egui::Sense::click()),
                );
                band.painter()
                    .rect_filled(bottom_bar, 0.0, colors.media_viewer_bar_bg);

                if let Some(galley) = &caption {
                    let caption_rect = Rect::from_min_size(
                        pos2(screen.left() + 24.0, bottom_top + 6.0),
                        vec2(galley.size().x, galley.size().y.min(132.0)),
                    );
                    band.painter()
                        .with_clip_rect(caption_rect)
                        .galley(caption_rect.min, galley.clone(), colors.window_fg);
                    // Link rects from the same galley, clickable like bubble text.
                    let text = &galley.job.text;
                    let chars =
                        |bytes: usize| text.get(..bytes).map(|head| head.chars().count());
                    let rows = galley.rows.iter().map(|row| row.rect()).collect::<Vec<_>>();
                    for (index, link) in caption_links.iter().enumerate() {
                        let (Some(start), Some(end)) = (chars(link.start), chars(link.end))
                        else {
                            continue;
                        };
                        let first = galley.pos_from_cursor(egui::text::CCursor::new(start));
                        let last = galley.pos_from_cursor(egui::text::CCursor::new(end));
                        // Lines the link wraps through span the whole row.
                        let rect = rows
                            .iter()
                            .filter(|row| {
                                row.top() >= first.min.y - 1.0
                                    && row.bottom() <= last.max.y + 1.0
                            })
                            .fold(
                                Rect::from_two_pos(
                                    caption_rect.min + first.min.to_vec2(),
                                    caption_rect.min + last.max.to_vec2(),
                                ),
                                |acc, row| acc.union(*row),
                            );
                        if !rect.is_positive() {
                            continue;
                        }
                        let response = band.interact(
                            rect,
                            egui::Id::unique("history-viewer-caption-link").with(index),
                            egui::Sense::click(),
                        );
                        if response.clicked() {
                            ctx.open_url(egui::OpenUrl::new_tab(link.url.clone()));
                        }
                        if response.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                    }
                }

                let info_rect = Rect::from_min_max(
                    pos2(screen.left() + 24.0, bottom_top + caption_h),
                    pos2(screen.right() - 24.0, bottom_top + caption_h + info_h),
                );
                let mut info_parts = Vec::new();
                if !row.sender_name.is_empty() {
                    info_parts.push(row.sender_name.clone());
                }
                info_parts.push(local_time(row.date));
                let dimensions = image
                    .as_ref()
                    .map(|image| image.size_vec2())
                    .or_else(|| {
                        (row.image_w > 0 && row.image_h > 0)
                            .then(|| vec2(row.image_w as f32, row.image_h as f32))
                    });
                if let Some(size) = dimensions {
                    info_parts.push(format!("{} × {}", size.x as i32, size.y as i32));
                }
                if row.file_size > 0 {
                    info_parts.push(download_size(row.file_size as u64));
                }
                let info_font = appearance::themed_font(ui.ctx(), appearance::STYLE_CAPTION);
                band.painter().text(
                    pos2(info_rect.left(), info_rect.center().y),
                    Align2::LEFT_CENTER,
                    info_parts.join(" · "),
                    info_font.clone(),
                    colors.dialogs_date_fg,
                );
                if info_rect.width() > 560.0 {
                    band.painter().text(
                        pos2(info_rect.right(), info_rect.center().y),
                        Align2::RIGHT_CENTER,
                        "Role para ampliar · arraste para mover · Esc fecha · ← → navegam",
                        info_font.clone(),
                        colors.dialogs_date_fg,
                    );
                }

                if filmstrip_h > 0.0 {
                    let strip_top = bottom_top + caption_h + info_h;
                    let strip_rect = Rect::from_min_max(
                        pos2(screen.left(), strip_top),
                        pos2(screen.right(), screen.bottom()),
                    );
                    let strip_pad = 12.0;
                    let step = 66.0; // 58 tile + 8 gap
                    let total_w = strip_pad * 2.0 + media.len() as f32 * step - 8.0;
                    let view_w = strip_rect.width();
                    let clamp_offset =
                        |value: f32| value.clamp(0.0, (total_w - view_w).max(0.0));
                    let centered = clamp_offset(
                        strip_pad + position as f32 * step + 29.0 - view_w * 0.5,
                    );
                    if !filmstrip_offset.is_finite() {
                        filmstrip_offset = centered;
                    }
                    // Recenter when the selection moved by any other path
                    // (keys, chevrons, thumbnails).
                    let centered_for = band
                        .data(|data| {
                            data.get_temp::<Option<MediaKey>>(filmstrip_offset_id.with("centered"))
                        })
                        .flatten();
                    if centered_for != Some(key) {
                        filmstrip_offset = centered;
                        band.data_mut(|data| {
                            data.insert_temp(filmstrip_offset_id.with("centered"), Some(key))
                        });
                    }
                    let response = band.interact(
                        strip_rect,
                        filmstrip_offset_id.with("band"),
                        egui::Sense::click_and_drag(),
                    );
                    if response.dragged() {
                        filmstrip_offset = clamp_offset(
                            filmstrip_offset - response.drag_delta().x,
                        );
                    }
                    if response.hovered() {
                        let scroll = ctx.input(|input| input.smooth_scroll_delta.y);
                        if scroll.abs() > f32::EPSILON {
                            filmstrip_offset = clamp_offset(filmstrip_offset + scroll);
                        }
                    }
                    let painter = band.painter().with_clip_rect(strip_rect);
                    let visible = ((view_w / step).ceil() as usize).saturating_add(2);
                    let first = ((filmstrip_offset / step).floor().max(0.0) as usize)
                        .saturating_sub(2);
                    let last = (first + visible + 4).min(media.len());
                    for index in first..last {
                        let tile = Rect::from_min_size(
                            pos2(
                                strip_rect.left()
                                    + strip_pad
                                    + index as f32 * step
                                    - filmstrip_offset,
                                strip_rect.top() + 8.0,
                            ),
                            vec2(58.0, 58.0),
                        );
                        if !tile.intersects(strip_rect) {
                            continue;
                        }
                        // The viewport window prefetches thumbnails; tiles
                        // further out are placeholders until scrolled to.
                        let media_key = media[index];
                        if let Some(candidate) = self
                            .history
                            .iter()
                            .find(|row| (row.peer_id, row.id) == media_key)
                            && let Some(texture) =
                                self.pictures.get(&self.request, candidate)
                        {
                            painter.rect_filled(tile, 7.0, colors.dialogs_bg_active);
                            let inner = tile.shrink(4.0);
                            let size = texture.size_vec2().max(vec2(1.0, 1.0));
                            let scale =
                                (inner.width() / size.x).min(inner.height() / size.y);
                            painter.image(
                                texture.id(),
                                Rect::from_center_size(inner.center(), size * scale),
                                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        painter.rect_stroke(
                            tile,
                            7.0,
                            egui::Stroke::new(
                                if index == position { 2.5 } else { 1.0 },
                                if index == position {
                                    colors.window_active_text_fg
                                } else {
                                    colors.border
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        let tile_response = band.interact(
                            tile,
                            filmstrip_offset_id.with(("tile", index)),
                            egui::Sense::click(),
                        )
                        .on_hover_text(format!("{} de {}", index + 1, media.len()));
                        if tile_response.clicked() {
                            destination = Some(media_key);
                        }
                    }
                }
            });
        ctx.data_mut(|data| {
            data.insert_temp(filmstrip_offset_id.with("offset"), filmstrip_offset)
        });

        // The ⋮ menu, a sibling Tooltip area so it stacks with the overlay
        // above every app layer (egui menu popups are Foreground areas and
        // would fall under Foreground painters like the history date pill).
        if menu_open && !menu_items.is_empty() {
            let style = theme.photo_menu;
            let menu_width = style.width;
            let menu_height = 2.0 * f32::from(style.padding)
                + menu_items.len() as f32 * style.row_height
                + (menu_items.len() as f32 - 1.0).max(0.0) * 2.0;
            let menu_pos = pos2(
                (more_rect.right() - menu_width).max(screen.left() + 8.0),
                (more_rect.bottom() + 4.0)
                    .min(screen.bottom() - menu_height - 8.0),
            );
            let picked = egui::Area::new(egui::Id::unique("history-media-viewer-menu"))
                .order(egui::Order::Tooltip)
                .fixed_pos(menu_pos)
                .constrain(true)
                .show(ctx, |ui| {
                    ui.set_width(menu_width);
                    photo_menu::popup_frame(ctx)
                        .show(ui, |ui| {
                            ui.set_min_width(menu_width - 2.0 * f32::from(style.padding));
                            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                            let mut picked = None;
                            for (index, (label, icon, glyph, danger, _)) in
                                menu_items.iter().enumerate()
                            {
                                if picked.is_none()
                                    && Self::viewer_menu_row(
                                        ui,
                                        label,
                                        *icon,
                                        *glyph,
                                        *danger,
                                        style,
                                    )
                                {
                                    picked = Some(index);
                                }
                            }
                            picked
                        })
                        .inner
                })
                .inner;
            if let Some(index) = picked {
                match menu_items.swap_remove(index).4 {
                    ViewerAction::Rotate => rotation = (rotation + 1) % 4,
                    ViewerAction::Flip => flipped = !flipped,
                    ViewerAction::Photo(action) => menu_action = Some(action),
                }
                menu_open = false;
            }
        }
        ctx.data_mut(|data| {
            if menu_open {
                data.insert_temp(menu_open_id, true);
            } else {
                data.remove::<bool>(menu_open_id);
            }
        });
        if close {
            self.media_viewer = None;
            self.media_viewer_transform.reset(None);
            ctx.data_mut(|data| {
                data.remove::<bool>(menu_open_id);
            });
        } else if let Some(destination) = destination {
            self.media_viewer = Some(destination);
        } else {
            if let Some(action) = menu_action {
                // Forward and delete hand over to their own windows, so the
                // lightbox closes first, like tdesktop's.
                if matches!(
                    action,
                    photo_menu::Action::Forward
                        | photo_menu::Action::Delete
                        | photo_menu::Action::DeleteEveryone
                ) {
                    self.media_viewer = None;
                    self.media_viewer_transform.reset(None);
                }
                if connected
                    && let Some(index) = self
                        .history
                        .iter()
                        .position(|row| (row.peer_id, row.id) == key)
                {
                    self.photo_action(index, action, ctx);
                }
            }
            if self.media_viewer.is_some() {
                self.media_viewer_transform.key = Some(key);
                self.media_viewer_transform.zoom = zoom;
                self.media_viewer_transform.offset = offset;
                self.media_viewer_transform.rotation = rotation;
                self.media_viewer_transform.flipped = flipped;
            }
        }
    }

    /// One ⋮ row in the lightbox menu, painted with the photo-menu metrics so
    /// the two menus read as one (`photo_menu` is reused read-only here).
    fn viewer_menu_row(
        ui: &mut Ui,
        label: &str,
        icon: Option<Icon>,
        glyph: Option<MenuGlyph>,
        danger: bool,
        style: crate::theme::PhotoMenuStyle,
    ) -> bool {
        let (row, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), style.row_height), egui::Sense::click());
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
        let icon_center = pos2(row.left() + 18.0, row.center().y);
        if let Some(icon) = icon {
            crate::icons::draw(painter, icon_center, icon, 16.5, icon_color);
        } else if let Some(glyph) = glyph {
            draw_menu_glyph(painter, icon_center, glyph, icon_color);
        }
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

    fn profile_avatar_viewer(&mut self, ctx: &egui::Context) {
        let Some((title, image)) = self.profile_photo_viewer.clone() else {
            return;
        };
        let screen = ctx.content_rect();
        let max_width = (screen.width() - 64.0).clamp(320.0, 540.0);
        let max_height = (screen.height() - 180.0).max(220.0);

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.profile_photo_viewer = None;
            return;
        }

        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("profile_avatar_viewer")).show(ctx, |ui| {
            ui.set_min_width(max_width.min(360.0));
            ui.set_max_width(max_width);
            ui.horizontal(|ui| {
                ui.label(title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("×").clicked() {
                        close = true;
                    }
                });
            });
            ui.separator();

            // The shared avatar loader supplies a cached 96 × 96 image; cap upscaling to keep it tidy.
            let natural = image.size_vec2().max(vec2(1.0, 1.0));
            let available = vec2(max_width - 28.0, max_height - 90.0).max(vec2(120.0, 120.0));
            let scale = (available.x / natural.x)
                .min(available.y / natural.y)
                .min(4.0);
            let size = natural * scale;
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new((image.id(), size)).fit_to_exact_size(size));
            });
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Prévia em cache · 96 × 96 px · Esc fecha");
                });
            });
        });
        if close || modal.should_close() {
            self.profile_photo_viewer = None;
        }
    }

    fn shortcut_binding(&self, action: crate::shortcuts::ShortcutAction) -> crate::shortcuts::ShortcutBinding {
        self.shortcut_bindings
            .get(&action)
            .cloned()
            .unwrap_or_else(|| action.default_binding())
    }

    fn consume_shortcut(
        &self,
        ctx: &egui::Context,
        action: crate::shortcuts::ShortcutAction,
    ) -> bool {
        let binding = self.shortcut_binding(action);
        let mut modifiers = egui::Modifiers::NONE;
        modifiers.ctrl = binding.ctrl;
        modifiers.alt = binding.alt;
        modifiers.shift = binding.shift;
        ctx.input_mut(|input| {
            let matches = |event: &egui::Event| match event {
                egui::Event::Key {
                    key,
                    physical_key,
                    modifiers: event_modifiers,
                    pressed: true,
                    ..
                } => {
                    let key_matches = format!("{key:?}") == binding.key
                        || physical_key
                            .is_some_and(|physical| format!("{physical:?}") == binding.key);
                    key_matches && event_modifiers.matches_logically(modifiers)
                }
                _ => false,
            };
            let pressed = input.events.iter().any(matches);
            if pressed {
                input.events.retain(|event| !matches(event));
            }
            pressed
        })
    }

    fn capture_shortcut_input(&mut self, ctx: &egui::Context) {
        let Some(action) = self.shortcut_capture else {
            return;
        };
        let captured = ctx.input_mut(|input| {
            let event_index = input.events.iter().position(|event| {
                matches!(event, egui::Event::Key { pressed: true, .. })
            });
            let Some(event_index) = event_index else {
                return ShortcutCaptureResult::NoKey;
            };
            let event = input.events.remove(event_index);
            let egui::Event::Key { key, modifiers, .. } = event else {
                return ShortcutCaptureResult::NoKey;
            };
            if key == egui::Key::Escape {
                ShortcutCaptureResult::Cancel
            } else {
                ShortcutCaptureResult::Bind(crate::shortcuts::ShortcutBinding::new(
                    &format!("{key:?}"),
                    modifiers.ctrl,
                    modifiers.alt,
                    modifiers.shift,
                ))
            }
        });
        match captured {
            ShortcutCaptureResult::NoKey => {}
            ShortcutCaptureResult::Cancel => {
                self.shortcut_capture = None;
                self.shortcut_conflict = None;
            }
            ShortcutCaptureResult::Bind(binding) => {
                self.shortcut_capture = None;
                if let Some(conflict) = crate::shortcuts::ShortcutAction::ALL
                    .into_iter()
                    .filter(|candidate| *candidate != action)
                    .find(|candidate| self.shortcut_binding(*candidate) == binding)
                {
                    self.shortcut_conflict = Some(format!(
                        "{} is already assigned to {}.",
                        binding.display_label(),
                        conflict.label()
                    ));
                    return;
                }
                self.shortcut_conflict = None;
                if binding == action.default_binding() {
                    self.shortcut_bindings.remove(&action);
                } else {
                    self.shortcut_bindings.insert(action, binding);
                }
            }
        }
    }

    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_open {
            return;
        }
        let theme = crate::theme::current(ctx);
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(18))
            .corner_radius(8)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let modal = egui::Modal::new(egui::Id::unique("keyboard_shortcuts"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading("Keyboard shortcuts");
                ui.add_space(8.0);
                egui::ScrollArea::vertical().max_height(430.0).show(ui, |ui| {
                    for action in crate::shortcuts::ShortcutAction::ALL {
                        ui.horizontal(|ui| {
                            ui.label(action.label());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.monospace(self.shortcut_binding(action).display_label());
                                },
                            );
                        });
                        ui.separator();
                    }
                });
                ui.add_space(8.0);
                if ui.button("Customize in Settings").clicked() {
                    self.shortcuts_open = false;
                    self.settings_open = true;
                    self.settings_home = false;
                    self.settings_account = false;
                    self.settings_general = false;
                    self.settings_data_storage = false;
                    self.settings_security = false;
                    self.settings_shortcuts = true;
                }
                if ui.button("Close").clicked() {
                    self.shortcuts_open = false;
                }
            });
        if modal.should_close() {
            self.shortcuts_open = false;
        }
    }

    /// Top-bar-styled selection strip that replaces the composer while
    /// selecting: "N de M selecionadas", a peer-colored accent and the
    /// tdesktop copy/forward/delete/close icon actions.
    fn selection_bar(&mut self, ui: &mut Ui) {
        let Some(peer) = self.peer.filter(|_| !self.selection.is_empty()) else {
            return;
        };
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let height = theme.metrics.top_bar_height;
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0, colors.selection_bar_bg);
        // Accent line in the peer's name color, like the tdesktop top bar.
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(rect.left(), rect.top()),
                pos2(rect.right(), rect.top() + 3.0),
            ),
            0,
            appearance::peer_name_color(&colors, peer),
        );

        let total = self
            .history
            .iter()
            .filter(|row| row.kind != "service")
            .count();
        let selected = self.selection.len();
        let label = ui.painter().layout_no_wrap(
            if selected == 1 {
                format!("1 de {total} selecionada")
            } else {
                format!("{selected} de {total} selecionadas")
            },
            appearance::themed_font(ui.ctx(), appearance::STYLE_BODY_STRONG),
            colors.selection_bar_fg,
        );
        ui.painter().galley(
            pos2(rect.left() + 14.0, rect.center().y - label.size().y * 0.5),
            label,
            colors.selection_bar_fg,
        );

        let button_size = (height - 12.0).min(34.0);
        let button = |ui: &mut Ui, right: f32, id: &'static str, icon: Icon| {
            let rect = Rect::from_min_size(
                pos2(right - button_size, rect.center().y - button_size * 0.5),
                vec2(button_size, button_size),
            );
            icon_button(ui, rect, id, icon, colors.selection_bar_fg, true)
        };
        let mut right = rect.right() - 8.0;
        if appearance::on_hover_text(
            button(ui, right, "sel-close", Icon::Close),
            "Cancelar seleção",
        )
        .clicked()
        {
            self.selection.clear();
            self.selection_anchor = None;
            return;
        }
        right -= button_size + 4.0;
        if appearance::on_hover_text(button(ui, right, "sel-delete", Icon::Delete), "Excluir…")
            .clicked()
        {
            self.confirm_delete = Some(ConfirmDelete {
                peer,
                ids: self.selection.iter().copied().collect(),
                revoke: false,
            });
        }
        right -= button_size + 4.0;
        if appearance::on_hover_text(
            button(ui, right, "sel-forward", Icon::Forward),
            "Encaminhar…",
        )
        .clicked()
        {
            self.start_forward(peer, self.selection.iter().copied().collect());
        }
        right -= button_size + 4.0;
        if appearance::on_hover_text(button(ui, right, "sel-copy", Icon::Copy), "Copiar selecionadas")
            .clicked()
        {
            let text = self.selected_message_text();
            if !text.is_empty() {
                ui.ctx().copy_text(text);
            }
        }
    }

    fn shortcut_settings_panel(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Actions and key combinations").strong(),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui
                                .add_enabled(
                                    !self.shortcut_bindings.is_empty(),
                                    egui::Button::new("Restore defaults"),
                                )
                                .clicked()
                            {
                                self.shortcut_bindings.clear();
                                self.shortcut_capture = None;
                                self.shortcut_conflict = None;
                            }
                        },
                    );
                });
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Choose Change, then press the combination you want. Escape cancels.",
                    )
                    .small()
                    .color(theme.colors.dialogs_text_fg),
                );
                if let Some(conflict) = &self.shortcut_conflict {
                    ui.add_space(6.0);
                    ui.colored_label(theme.colors.attention_button_fg, conflict);
                }
                ui.add_space(10.0);
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut actions = crate::shortcuts::ShortcutAction::ALL;
                        actions.sort_by_key(|action| {
                            !self.shortcut_bindings.contains_key(action)
                        });
                        for action in actions {
                            let binding = self.shortcut_binding(action);
                            let customized = binding != action.default_binding();
                            egui::Frame::new()
                                .inner_margin(egui::Margin::symmetric(4, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(action.label());
                                            if customized {
                                                ui.label(
                                                    egui::RichText::new("Customized")
                                                        .small()
                                                        .color(theme.colors.window_active_text_fg),
                                                );
                                            }
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let capturing = self.shortcut_capture == Some(action);
                                                let label = if capturing {
                                                    "Press keys…"
                                                } else {
                                                    "Change"
                                                };
                                                if ui
                                                    .add_sized(
                                                        vec2(102.0, 30.0),
                                                        egui::Button::new(label),
                                                    )
                                                    .clicked()
                                                {
                                                    self.shortcut_capture = Some(action);
                                                    self.shortcut_conflict = None;
                                                }
                                                ui.monospace(binding.display_label());
                                            },
                                        );
                                    });
                                });
                            ui.separator();
                        }
                    });
            });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        if self.settings_account
            && !self.my_account_fixture
            && self.connected
            && !self.my_account_requested
        {
            self.my_account_requested = self.request.send(Request::MyAccount).is_ok();
            if self.my_account_requested {
                self.my_account_error = None;
            }
        }
        let account_profile = self.my_account.clone();
        let account_avatar = account_profile.as_ref().and_then(|profile| {
            profile
                .photo_id
                .as_deref()
                .and_then(|photo| photo.parse::<i64>().ok())
                .and_then(|photo| self.request_avatar_photo(profile.id, photo))
        });
        if !self.settings_security && self.passcode_form.is_some() {
            if self.passcode_management_busy {
                self.clear_passcode_management_inputs(ctx);
                self.passcode_form = None;
            } else {
                self.cancel_passcode_form(ctx);
            }
        }
        let was_capturing_shortcut = self.shortcut_capture.is_some();
        if was_capturing_shortcut {
            self.capture_shortcut_input(ctx);
        }
        let theme = crate::theme::current(ctx);
        let screen = ctx.content_rect();
        let size = vec2(
            (screen.width() - 48.0).clamp(520.0, 780.0),
            (screen.height() - 48.0).clamp(360.0, 560.0),
        );
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(0))
            .corner_radius(12)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let mut close = false;
        let mut open_about = false;
        let mut back_clicked = false;
        let mut notification_preferences_changed = false;
        let description = if self.settings_account {
            "Read-only details for your signed-in account. Copy values when needed."
        } else if self.settings_general {
            "Choose how Oxigram starts on this device."
        } else if self.settings_security {
            "Manage privacy rules, sessions, and when this profile locks after inactivity."
        } else if self.settings_notifications {
            "Choose what appears in desktop message alerts."
        } else if self.settings_data_storage {
            "Manage downloaded media stored on this device."
        } else if self.settings_proxy {
            "Choose a proxy for new Telegram connections."
        } else if self.settings_language {
            "Dates, times, and numbers follow your system language."
        } else if self.settings_advanced {
            "Connection details, startup, and shortcuts."
        } else if self.settings_shortcuts {
            "Customize actions with key combinations that work for you."
        } else {
            "Customize how messages appear in chats."
        };
        let modal = egui::Modal::new(egui::Id::unique("telegram-settings"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(176))
            .show(ctx, |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                // tdesktop Settings layout: one column that slides between the
                // section list and the section page (title + back chevron),
                // all inside the same modal.
                let title = if self.settings_account {
                    "My Account"
                } else if self.settings_general {
                    "General"
                } else if self.settings_security {
                    "Privacy & Security"
                } else if self.settings_notifications {
                    "Notifications"
                } else if self.settings_data_storage {
                    "Data and Storage"
                } else if self.settings_proxy {
                    "Proxy Settings"
                } else if self.settings_language {
                    "Language"
                } else if self.settings_advanced {
                    "Advanced"
                } else if self.settings_shortcuts {
                    "Keyboard Shortcuts"
                } else {
                    "Chat Settings"
                };
                ui.horizontal(|ui| {
                    if self.settings_home {
                        ui.heading("Settings");
                    } else {
                        let (back_rect, _) =
                            ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
                        if appearance::icon_button(
                            ui,
                            back_rect,
                            "settings-back",
                            Icon::Back,
                            theme.colors.menu_icon_fg,
                            true,
                        )
                        .clicked()
                        {
                            back_clicked = true;
                        }
                        ui.add_space(4.0);
                        ui.heading(title);
                    }
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            close = ui
                                .add_sized(
                                    vec2(34.0, 34.0),
                                    egui::Button::new(egui::RichText::new("×").size(23.0))
                                        .fill(theme.colors.filter_input_inactive_bg)
                                        .corner_radius(17),
                                )
                                .clicked();
                        },
                    );
                });
                ui.add_space(14.0);
                if self.settings_home {
                    let search_width = ui.available_width();
                    ui.add_sized(
                        vec2(search_width, 34.0),
                        egui::TextEdit::singleline(&mut self.settings_search)
                            .hint_text("Search settings"),
                    );
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let query = self.settings_search.trim().to_lowercase();
                            let mut shown = 0;
                            for &(id, icon, label, keywords) in settings_nav_items() {
                                if !query.is_empty() && !keywords.contains(&query) {
                                    continue;
                                }
                                shown += 1;
                                if drawer_row(ui, id, icon, label, true, None, false, 1.0, None)
                                    .clicked()
                                {
                                    match id {
                                        "settings-nav-account" => {
                                            self.clear_settings_sections();
                                            self.settings_account = true;
                                            self.settings_home = false;
                                            self.settings_search.clear();
                                        }
                                        "settings-nav-notifications" => {
                                            self.clear_settings_sections();
                                            self.settings_notifications = true;
                                            self.settings_home = false;
                                            self.settings_search.clear();
                                        }
                                        "settings-nav-privacy" => {
                                            self.clear_settings_sections();
                                            self.open_privacy_security();
                                            self.settings_home = false;
                                        }
                                        "settings-nav-data" => {
                                            self.clear_settings_sections();
                                            self.open_data_storage();
                                            self.settings_home = false;
                                        }
                                        "settings-nav-chat" => {
                                            self.clear_settings_sections();
                                            self.settings_home = false;
                                            self.settings_search.clear();
                                        }
                                        "settings-nav-language" => {
                                            self.clear_settings_sections();
                                            self.settings_language = true;
                                            self.settings_home = false;
                                            self.settings_search.clear();
                                        }
                                        "settings-nav-folders" => {
                                            self.open_folder_editor(None);
                                            close = true;
                                        }
                                        "settings-nav-advanced" => {
                                            self.clear_settings_sections();
                                            self.settings_advanced = true;
                                            self.settings_home = false;
                                            self.settings_search.clear();
                                        }
                                        "settings-nav-about" => {
                                            open_about = true;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if shown == 0 {
                                ui.weak("No categories found");
                            }
                        });
                } else {
                    ui.label(
                        egui::RichText::new(description).color(theme.colors.dialogs_text_fg),
                    );
                }
                ui.add_space(18.0);
                if self.settings_home {
                    // The section list above is the whole home page.
                } else if self.settings_account {
                            egui::Frame::new()
                                .fill(theme.colors.filter_input_inactive_bg)
                                .stroke(egui::Stroke::new(1.0, theme.colors.border))
                                .corner_radius(10)
                                .inner_margin(egui::Margin::same(18))
                                .show(ui, |ui| {
                                    if self.my_account_fixture {
                                        ui.label(
                                            egui::RichText::new(
                                                "SYNTHETIC PREVIEW · all profile values are fictional",
                                            )
                                            .small()
                                            .strong()
                                            .color(theme.colors.window_active_text_fg),
                                        );
                                        ui.add_space(10.0);
                                    }
                                    if let Some(profile) = account_profile.as_ref() {
                                        ui.vertical_centered(|ui| {
                                            if let Some(avatar) = account_avatar.as_ref() {
                                                ui.add(
                                                    egui::Image::new((
                                                        avatar.id(),
                                                        vec2(80.0, 80.0),
                                                    ))
                                                    .corner_radius(40),
                                                );
                                            } else {
                                                let (rect, _) = ui.allocate_exact_size(
                                                    vec2(80.0, 80.0),
                                                    egui::Sense::hover(),
                                                );
                                                appearance::draw_initials_avatar(
                                                    ui.painter(),
                                                    rect.center(),
                                                    40.0,
                                                    profile.id,
                                                    &profile.name,
                                                );
                                            }
                                            ui.add_space(8.0);
                                            ui.heading(&profile.name);
                                            if let Some(username) = profile.username.as_deref() {
                                                ui.label(
                                                    egui::RichText::new(format!("@{username}"))
                                                        .color(theme.colors.dialogs_text_fg),
                                                );
                                            }
                                        });
                                        ui.add_space(14.0);
                                        ui.separator();
                                        ui.add_space(10.0);
                                        let username = profile
                                            .username
                                            .as_deref()
                                            .map(|username| format!("@{username}"));
                                        let phone = profile
                                            .phone
                                            .as_deref()
                                            .filter(|phone| !phone.trim().is_empty());
                                        let bio = profile
                                            .bio
                                            .as_deref()
                                            .filter(|bio| !bio.trim().is_empty());
                                        if let Some(value) = account_detail_row(
                                            ui,
                                            "Display name",
                                            Some(profile.name.as_str()),
                                            theme.colors.dialogs_text_fg,
                                        ) {
                                            ui.ctx().copy_text(value);
                                        }
                                        ui.separator();
                                        if let Some(value) = account_detail_row(
                                            ui,
                                            "Username",
                                            username.as_deref(),
                                            theme.colors.dialogs_text_fg,
                                        ) {
                                            ui.ctx().copy_text(value);
                                        }
                                        ui.separator();
                                        if let Some(value) = account_detail_row(
                                            ui,
                                            "Phone",
                                            phone,
                                            theme.colors.dialogs_text_fg,
                                        ) {
                                            ui.ctx().copy_text(value);
                                        }
                                        ui.separator();
                                        if let Some(value) = account_detail_row(
                                            ui,
                                            "Bio",
                                            bio,
                                            theme.colors.dialogs_text_fg,
                                        ) {
                                            ui.ctx().copy_text(value);
                                        }
                                    } else if let Some(error) = self.my_account_error.clone() {
                                        ui.label(
                                            egui::RichText::new("Could not load account details")
                                                .strong(),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(error)
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        ui.add_space(12.0);
                                        if ui.button("Retry").clicked() {
                                            self.my_account_requested = false;
                                            self.my_account_error = None;
                                        }
                                    } else if self.connected {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label("Loading account details…");
                                        });
                                    } else {
                                        ui.label(
                                            egui::RichText::new(
                                                "Sign in to view your account details.",
                                            )
                                            .color(theme.colors.dialogs_text_fg),
                                        );
                                    }
                                });
                        } else if self.settings_general {
                            self.autostart_card(ui, &theme);
                        } else if self.settings_security {
                            self.privacy_rows_card(ui, &theme);
                            ui.add_space(14.0);
                            egui::Frame::new()
                                .fill(theme.colors.filter_input_inactive_bg)
                                .stroke(egui::Stroke::new(1.0, theme.colors.border))
                                .corner_radius(10)
                                .inner_margin(egui::Margin::same(18))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new("Automatic Lock")
                                            .size(15.0)
                                            .strong(),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Lock this profile after a period without keyboard, mouse, or touch input.",
                                        )
                                        .color(theme.colors.dialogs_text_fg),
                                    );
                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        for duration in crate::layout::AutoLockDuration::OPTIONS {
                                            let button = egui::Button::new(duration.label())
                                                .selected(self.auto_lock_duration == duration)
                                                .corner_radius(7);
                                            if ui.add(button).clicked() {
                                                self.auto_lock_duration = duration;
                                                self.last_user_activity = Instant::now();
                                            }
                                        }
                                    });
                                    ui.add_space(16.0);
                                    ui.separator();
                                    ui.add_space(12.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new("Passcode protection")
                                                .strong(),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.colored_label(
                                                    if self.passcode_enabled {
                                                        theme.colors.window_active_text_fg
                                                    } else {
                                                        theme.colors.dialogs_text_fg
                                                    },
                                                    if self.passcode_enabled {
                                                        "Enabled"
                                                    } else {
                                                        "Not set"
                                                    },
                                                );
                                            },
                                        );
                                    });
                                    ui.add_space(5.0);
                                    let description = match (
                                        self.passcode_enabled,
                                        self.auto_lock_duration.duration(),
                                    ) {
                                        (false, _) => {
                                            "Set a passcode in Oxigram to use automatic locking."
                                        }
                                        (true, None) => {
                                            "This profile stays unlocked until you lock it with Ctrl+L."
                                        }
                                        (true, Some(_)) => "Your profile locks after the selected period without input.",
                                    };
                                    ui.label(
                                        egui::RichText::new(description)
                                            .color(theme.colors.dialogs_text_fg),
                                    );
                                    self.passcode_settings_controls(ui, &theme);
                                });
                            ui.add_space(14.0);
                            self.blocked_users_card(ui);
                        } else if self.settings_data_storage {
                            egui::Frame::new()
                                .fill(theme.colors.filter_input_inactive_bg)
                                .stroke(egui::Stroke::new(1.0, theme.colors.border))
                                .corner_radius(10)
                                .inner_margin(egui::Margin::same(18))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                egui::RichText::new("Media Cache")
                                                    .size(15.0)
                                                    .strong(),
                                            );
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    "Downloaded photos, videos, files, and avatars.",
                                                )
                                                .color(theme.colors.dialogs_text_fg),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add_enabled(
                                                        !self.cache_only
                                                            && !self.media_cache_loading
                                                            && !self.media_cache_clearing,
                                                        egui::Button::new("Refresh"),
                                                    )
                                                    .clicked()
                                                {
                                                    self.refresh_media_cache_size();
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(22.0);
                                    ui.label(
                                        egui::RichText::new("Current size")
                                            .color(theme.colors.dialogs_text_fg),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        egui::RichText::new(self.cache_size_label())
                                            .size(26.0)
                                            .strong(),
                                    );
                                    if self.cache_only {
                                        ui.add_space(6.0);
                                        ui.label(
                                            egui::RichText::new(
                                                "Synthetic demo fixture · sample value only",
                                            )
                                            .color(theme.colors.window_active_text_fg),
                                        );
                                    }
                                    ui.add_space(18.0);
                                    ui.horizontal(|ui| {
                                        let label = if self.media_cache_clearing {
                                            "Clearing…"
                                        } else {
                                            "Clear Cache"
                                        };
                                        let button = egui::Button::new(
                                            egui::RichText::new(label).color(Color32::WHITE),
                                        )
                                        .fill(theme.colors.attention_button_fg)
                                        .corner_radius(7);
                                        if ui
                                            .add_enabled(
                                                !self.cache_only && !self.media_cache_clearing,
                                                button,
                                            )
                                            .clicked()
                                        {
                                            self.confirm_clear_cache = true;
                                        }
                                        ui.label(
                                            egui::RichText::new(
                                                "Only downloaded media and cache files are removed.",
                                            )
                                            .small()
                                            .color(theme.colors.dialogs_text_fg),
                                        );
                                    });
                                    ui.add_space(14.0);
                                    ui.label(
                                        egui::RichText::new(
                                            "Message history and account data are kept. Media can be downloaded again when needed.",
                                        )
                                        .color(theme.colors.dialogs_text_fg),
                                    );
                                });
                        } else if self.settings_proxy {
                            self.proxy_settings_contents(ui);
                        } else if self.settings_notifications {
                            egui::Frame::new()
                                .fill(theme.colors.filter_input_inactive_bg)
                                .stroke(egui::Stroke::new(1.0, theme.colors.border))
                                .corner_radius(10)
                                .inner_margin(egui::Margin::same(16))
                                .show(ui, |ui| {
                                    notification_preferences_changed |= notification_option(
                                        ui,
                                        &mut self.notification_preferences.enabled,
                                        "Desktop notifications",
                                        "Show a desktop alert when a new message arrives.",
                                        theme.colors.dialogs_text_fg,
                                    );
                                    ui.separator();
                                    notification_preferences_changed |= notification_option(
                                        ui,
                                        &mut self.notification_preferences.show_sender,
                                        "Show sender name",
                                        "Include the sender name in message alerts.",
                                        theme.colors.dialogs_text_fg,
                                    );
                                    ui.separator();
                                    notification_preferences_changed |= notification_option(
                                        ui,
                                        &mut self.notification_preferences.show_preview,
                                        "Message preview",
                                        "Show message text in desktop alerts.",
                                        theme.colors.dialogs_text_fg,
                                    );
                                    ui.separator();
                                    notification_preferences_changed |= notification_option(
                                        ui,
                                        &mut self.notification_preferences.include_muted,
                                        "Include muted chats",
                                        "Show alerts for chats muted in Telegram.",
                                        theme.colors.dialogs_text_fg,
                                    );
                                });
                            if !self.notification_preferences.show_preview {
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(
                                        "With previews off, alerts say “New message”.",
                                    )
                                    .small()
                                    .color(theme.colors.dialogs_text_fg),
                                );
                            }
                        } else if self.settings_shortcuts {
                            self.shortcut_settings_panel(ui);
                        } else if self.settings_language {
                            self.language_settings_contents(ui, &theme);
                        } else if self.settings_advanced {
                            self.advanced_settings_contents(ui, &theme);
                        } else {
                        egui::Frame::new()
                            .fill(theme.colors.filter_input_inactive_bg)
                            .stroke(egui::Stroke::new(1.0, theme.colors.border))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::same(18))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new("Interface Scale")
                                        .size(15.0)
                                        .strong(),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Choose the size of controls and other interface elements.",
                                    )
                                    .color(theme.colors.dialogs_text_fg),
                                );
                                ui.add_space(12.0);
                                egui::Grid::new("interface-scale-options")
                                    .num_columns(6)
                                    .spacing(vec2(6.0, 6.0))
                                    .show(ui, |ui| {
                                        for (index, scale) in crate::theme::INTERFACE_SCALES
                                            .into_iter()
                                            .enumerate()
                                        {
                                            let button = egui::Button::new(format!("{scale}%"))
                                                .selected(self.interface_scale == scale)
                                                .corner_radius(7);
                                            if ui
                                                .add_sized(vec2(55.0, 34.0), button)
                                                .clicked()
                                            {
                                                self.interface_scale = scale;
                                                self.interface_scale_preference = Some(scale);
                                                crate::theme::set_user_interface_scale(
                                                    ui.ctx(),
                                                    scale,
                                                );
                                            }
                                            if index % 6 == 5 {
                                                ui.end_row();
                                            }
                                        }
                                    });
                                ui.add_space(16.0);
                                ui.separator();
                                ui.add_space(14.0);
                                ui.label(
                                    egui::RichText::new("Message Text Size")
                                        .size(15.0)
                                        .strong(),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Choose the size used for message text in your chats.",
                                    )
                                    .color(theme.colors.dialogs_text_fg),
                                );
                                ui.add_space(16.0);
                                ui.horizontal(|ui| {
                                    for size_option in crate::layout::MessageTextSize::OPTIONS {
                                        let selected = self.message_text_size == size_option;
                                        let button = egui::Button::new(size_option.label())
                                            .selected(selected)
                                            .corner_radius(7);
                                        if ui.add_sized(vec2(76.0, 36.0), button).clicked() {
                                            self.message_text_size = size_option;
                                        }
                                    }
                                });
                                ui.add_space(8.0);
                                let preview_size = self.message_text_size.scale(
                                    theme.typography.message,
                                ) * theme.typography.message;
                                ui.label(
                                    egui::RichText::new("A quick message preview")
                                        .size(preview_size)
                                        .color(theme.colors.window_fg),
                                );
                                ui.add_space(18.0);
                                ui.separator();
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    let (toggle, response) = ui.allocate_exact_size(
                                        vec2(44.0, 24.0),
                                        egui::Sense::click(),
                                    );
                                    if response.clicked() {
                                        self.large_emoji = !self.large_emoji;
                                    }
                                    ui.painter().rect_filled(
                                        toggle,
                                        12,
                                        if self.large_emoji {
                                            theme.colors.window_active_text_fg
                                        } else {
                                            theme.colors.border
                                        },
                                    );
                                    let thumb_x = if self.large_emoji {
                                        toggle.right() - 12.0
                                    } else {
                                        toggle.left() + 12.0
                                    };
                                    ui.painter().circle_filled(
                                        pos2(thumb_x, toggle.center().y),
                                        8.0,
                                        Color32::WHITE,
                                    );
                                    ui.add_space(8.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new("Large Emoji")
                                                .size(15.0)
                                                .strong(),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(
                                                "Show emoji-only messages at a larger size.",
                                            )
                                            .color(theme.colors.dialogs_text_fg),
                                        );
                                    });
                                });
                            });
                        }
            });
        if notification_preferences_changed && !self.notifications_fixture {
            let _ = self.request.send(Request::NotificationPreferences(
                self.notification_preferences,
            ));
        }
        if back_clicked {
            self.reset_settings_transients(ctx);
            self.clear_settings_sections();
            self.settings_home = true;
            self.settings_search.clear();
        }
        if open_about || close || (modal.should_close() && !was_capturing_shortcut) {
            self.settings_open = false;
            self.settings_home = true;
            self.confirm_clear_cache = false;
            self.reset_settings_transients(ctx);
            if open_about {
                self.about_open = true;
            }
        }
        self.cache_confirmation_window(ctx);
    }

    fn open_data_storage(&mut self) {
        self.settings_account = false;
        self.settings_general = false;
        self.settings_data_storage = true;
        self.settings_security = false;
        self.settings_proxy = false;
        self.settings_notifications = false;
        self.settings_shortcuts = false;
        self.settings_search.clear();
        if !self.cache_only {
            self.refresh_media_cache_size();
        }
    }

    /// Leaves no section active so the nav highlight lands on Chat Settings,
    /// the default page.
    fn clear_settings_sections(&mut self) {
        self.settings_account = false;
        self.settings_general = false;
        self.settings_data_storage = false;
        self.settings_security = false;
        self.settings_proxy = false;
        self.settings_notifications = false;
        self.settings_shortcuts = false;
        self.settings_language = false;
        self.settings_advanced = false;
    }

    /// Undoes in-progress section state (shortcut capture, passcode forms)
    /// when the section closes, whether via ×, back, or a modal hand-off.
    fn reset_settings_transients(&mut self, ctx: &egui::Context) {
        self.settings_shortcuts = false;
        self.privacy_pane = None;
        self.shortcut_capture = None;
        if self.passcode_form.is_some() {
            self.clear_passcode_management_inputs(ctx);
            self.passcode_form = None;
            if !self.passcode_management_busy {
                self.passcode_management_status = None;
            }
        }
    }

    /// The autostart toggle card, shared by General and Advanced.
    fn autostart_card(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                if self.cache_only {
                    ui.horizontal(|ui| {
                        let (checkbox, _) =
                            ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                        ui.painter().rect_filled(
                            checkbox,
                            3,
                            theme.colors.filter_input_inactive_bg,
                        );
                        ui.painter().rect_stroke(
                            checkbox,
                            3,
                            egui::Stroke::new(1.0, theme.colors.dialogs_text_fg),
                            egui::StrokeKind::Inside,
                        );
                        ui.label(
                            egui::RichText::new("Start with the system")
                                .size(15.0)
                                .strong(),
                        );
                    });
                } else {
                    let changed = ui
                        .checkbox(
                            &mut self.autostart,
                            egui::RichText::new("Start with the system")
                                .size(15.0)
                                .strong(),
                        )
                        .changed();
                    if changed {
                        crate::autostart::set(self.autostart);
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Start Oxigram automatically when you sign in to your device.",
                    )
                    .color(theme.colors.dialogs_text_fg),
                );
                if self.cache_only {
                    ui.add_space(10.0);
                    ui.weak("Unavailable in cache-only previews.");
                }
            });
    }

    /// Language section: the locales the app's date/number formatting can
    /// render (see `rich_text`). Switching is read-only for now — the app
    /// follows the system locale, so clicking explains that instead.
    fn language_settings_contents(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        // Mirrors rich_text's FormatLocale detection: `en*` formats as
        // English, everything else (including the C/POSIX fallback) as
        // Portuguese.
        fn system_language() -> &'static str {
            let configured = ["LC_ALL", "LC_TIME", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|key| std::env::var(key).ok().filter(|value| !value.trim().is_empty()))
                .or_else(sys_locale::get_locale);
            let tag = configured.as_deref().unwrap_or("pt-BR");
            let tag = tag.split(['.', '@']).next().unwrap_or_default();
            if matches!(tag.to_ascii_uppercase().as_str(), "C" | "POSIX") {
                return "pt-BR";
            }
            let language = tag.split(['-', '_']).next().unwrap_or_default();
            if language.eq_ignore_ascii_case("en") {
                "en"
            } else {
                "pt-BR"
            }
        }
        let languages = [("en", "English"), ("pt-BR", "Português (Brasil)")];
        let active = system_language();
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Interface language")
                        .size(15.0)
                        .strong(),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Oxigram follows the system language for dates, times, and numbers.",
                    )
                    .color(theme.colors.dialogs_text_fg),
                );
                ui.add_space(14.0);
                for (code, name) in languages {
                    let selected = code == active;
                    let text = egui::RichText::new(name).size(theme.typography.body);
                    let button = egui::Button::new(if selected { text.strong() } else { text })
                        .selected(selected)
                        .corner_radius(7);
                    if ui
                        .add_sized(
                            vec2(ui.available_width(), theme.metrics.menu_row_height),
                            button,
                        )
                        .clicked()
                        && !selected
                    {
                        self.notify(
                            "Oxigram uses the system language for now; switching in-app is not available yet.",
                        );
                    }
                }
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(format!(
                        "System language: {}.",
                        languages
                            .iter()
                            .find(|(code, _)| *code == active)
                            .map_or(active, |(_, name)| name)
                    ))
                    .small()
                    .color(theme.colors.dialogs_text_fg),
                );
            });
    }

    /// Advanced section, tdesktop-style: the General group (autostart),
    /// connection details, and the shortcuts entry point.
    fn advanced_settings_contents(&mut self, ui: &mut Ui, theme: &crate::theme::Theme) {
        ui.label(egui::RichText::new("General").size(15.0).strong());
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            self.autostart_card(ui, theme);
        });
        ui.add_space(14.0);
        egui::Frame::new()
            .fill(theme.colors.filter_input_inactive_bg)
            .stroke(egui::Stroke::new(1.0, theme.colors.border))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Connection").size(15.0).strong());
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("How Oxigram reaches Telegram on this device.")
                        .color(theme.colors.dialogs_text_fg),
                );
                ui.add_space(12.0);
                let status = if self.connected {
                    "Connected"
                } else {
                    match self.connection_activity {
                        Some(ConnectionActivity::Connecting) => "Connecting…",
                        Some(ConnectionActivity::Updating) => "Updating…",
                        None => "Offline",
                    }
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Status").strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(status).color(theme.colors.dialogs_text_fg),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                let proxy = self
                    .active_proxy
                    .and_then(|index| self.proxy_entries.get(index));
                let proxy_label = match proxy {
                    Some(proxy) => format!("{} · {}:{}", proxy.kind, proxy.host, proxy.port),
                    None => "Off".to_owned(),
                };
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Proxy").strong());
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(proxy_label)
                                .color(theme.colors.dialogs_text_fg),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Settings").clicked() {
                            self.clear_settings_sections();
                            self.open_proxy_settings();
                            self.settings_home = false;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Keyboard shortcuts").strong());
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(
                                "Remap actions with your own key combinations.",
                            )
                            .color(theme.colors.dialogs_text_fg),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Customize").clicked() {
                            self.clear_settings_sections();
                            self.settings_shortcuts = true;
                            self.settings_home = false;
                            self.settings_search.clear();
                        }
                    });
                });
            });
    }

    fn refresh_media_cache_size(&mut self) {
        if self.cache_only || self.media_cache_loading || self.media_cache_clearing {
            return;
        }
        self.media_cache_loading = true;
        if self.request.send(Request::CacheSize).is_err() {
            self.media_cache_loading = false;
            self.notify("Could not read the local media cache.");
        }
    }

    fn cache_confirmation_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_clear_cache || !self.settings_open {
            return;
        }
        let theme = crate::theme::current(ctx);
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(18))
            .corner_radius(8)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let modal = egui::Modal::new(egui::Id::unique("confirm_clear_media_cache"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(160))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Clear downloaded media cache?");
                ui.add_space(8.0);
                ui.label(
                    "This removes locally downloaded photos, videos, files, and avatars. Message history and account data are kept.",
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirm_clear_cache = false;
                    }
                    let clear = egui::Button::new(
                        egui::RichText::new("Clear Cache").color(Color32::WHITE),
                    )
                    .fill(theme.colors.attention_button_fg)
                    .corner_radius(16);
                    if ui
                        .add_enabled(!self.media_cache_clearing, clear)
                        .clicked()
                    {
                        self.confirm_clear_cache = false;
                        self.media_cache_clearing = true;
                        if self.request.send(Request::ClearCache).is_err() {
                            self.media_cache_clearing = false;
                            self.notify("Could not clear the local media cache.");
                        }
                    }
                });
            });
        if modal.should_close() {
            self.confirm_clear_cache = false;
        }
    }

    fn navigation_drawer(&mut self, ctx: &egui::Context) {
        let progress = ctx.animate_bool(
            egui::Id::unique("main-navigation-drawer"),
            self.drawer_open,
        );
        if progress <= 0.0 {
            return;
        }
        if progress < 1.0 {
            ctx.request_repaint();
        }
        if self.drawer_open
            && self.connected
            && !self.my_account_fixture
            && !self.my_account_requested
            && self.my_account.is_none()
        {
            self.my_account_requested = self.request.send(Request::MyAccount).is_ok();
        }
        let colors = crate::theme::current(ctx).colors;

        let viewport = ctx.content_rect();
        egui::Area::new(egui::Id::unique("main-navigation-scrim"))
            .order(egui::Order::Foreground)
            .fixed_pos(viewport.min)
            .constrain(false)
            .show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(viewport.size(), egui::Sense::click());
                let alpha = (progress * 164.0).round() as u8;
                ui.painter().rect_filled(
                    rect,
                    0,
                    colors.window_shadow_fg.gamma_multiply(alpha as f32 / 255.0),
                );
                if self.drawer_open && response.clicked() {
                    self.drawer_open = false;
                }
            });

        let panel_pos = pos2(viewport.left() - DRAWER_WIDTH * (1.0 - progress), viewport.top());
        egui::Area::new(egui::Id::unique("main-navigation-panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(panel_pos)
            .default_size(vec2(DRAWER_WIDTH, viewport.height()))
            .constrain(false)
            .show(ctx, |area| {
                egui::Frame::new()
                    .fill(colors.window_bg)
                    .inner_margin(egui::Margin::same(0))
                    .show(area, |ui| {
                        ui.set_min_size(vec2(DRAWER_WIDTH, viewport.height()));
                        ui.set_max_size(vec2(DRAWER_WIDTH, viewport.height()));
                        let opacity = progress;
                        let can_interact = self.drawer_open && progress > 0.95;
                        let account = self.my_account.clone();
                        // The header is tdesktop's account entry: clicking it opens My Account.
                        let header_enabled = account.is_some() && can_interact;
                        let (header, header_response) = ui.allocate_exact_size(
                            vec2(DRAWER_WIDTH, 138.0),
                            if header_enabled {
                                egui::Sense::click()
                            } else {
                                egui::Sense::hover()
                            },
                        );
                        header_response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, header_enabled, "My Account")
                        });
                        if header_enabled && header_response.hovered() {
                            ui.painter().rect_filled(
                                header,
                                0,
                                colors.window_bg_over.gamma_multiply(opacity),
                            );
                            ui.ctx()
                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let painter = ui.painter();
                        let avatar = pos2(header.left() + 38.0, header.top() + 39.0);
                        let (name, handle) = match account.as_ref() {
                            Some(account) => (
                                account.name.clone(),
                                account
                                    .username
                                    .as_deref()
                                    .map(|username| format!("@{username}"))
                                    .or_else(|| account.phone.clone())
                                    .unwrap_or_default(),
                            ),
                            None => ("Oxigram".to_owned(), "Entre para ver sua conta".to_owned()),
                        };
                        let photo = account
                            .as_ref()
                            .filter(|_| self.connected)
                            .and_then(|account| account.photo_id.as_deref())
                            .and_then(|id| id.parse::<i64>().ok())
                            .and_then(|photo| self.request_avatar_photo(account.as_ref()?.id, photo));
                        if let Some(photo) = photo {
                            egui::Image::new((photo.id(), vec2(50.0, 50.0)))
                                .corner_radius(25)
                                .paint_at(ui, Rect::from_center_size(avatar, vec2(50.0, 50.0)));
                        } else {
                            appearance::draw_initials_avatar(
                                &painter,
                                avatar,
                                25.0,
                                account.as_ref().map_or(0, |account| account.id),
                                &name,
                            );
                        }
                        painter.text(
                            pos2(header.left() + 18.0, header.top() + 87.0),
                            Align2::LEFT_CENTER,
                            name,
                            appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
                            colors.window_fg.gamma_multiply(opacity),
                        );
                        painter.text(
                            pos2(header.left() + 18.0, header.top() + 111.0),
                            Align2::LEFT_CENTER,
                            handle,
                            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                            colors.window_sub_text_fg.gamma_multiply(opacity),
                        );
                        if header_enabled && header_response.clicked() {
                            self.drawer_open = false;
                            self.clear_settings_sections();
                            self.settings_open = true;
                            self.settings_account = true;
                            self.settings_home = false;
                            self.settings_search.clear();
                        }

                        egui::ScrollArea::vertical()
                            .id_salt("main-navigation-items")
                            .max_height((viewport.height() - 220.0).max(120.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(DRAWER_WIDTH);
                                let response = drawer_row(
                                    ui,
                                    "drawer-new-group",
                                    Icon::Group,
                                    "Novo grupo",
                                    false,
                                    Some("Indisponível"),
                                    false,
                                    opacity,
                                    Some("Criação de grupos não está disponível nesta visualização."),
                                );
                                drop(response);
                                let response = drawer_row(
                                    ui,
                                    "drawer-new-channel",
                                    Icon::Channel,
                                    "Novo canal",
                                    false,
                                    Some("Indisponível"),
                                    false,
                                    opacity,
                                    Some("Criação de canais não está disponível nesta visualização."),
                                );
                                drop(response);
                                let archived_shortcut = self
                                    .shortcut_binding(crate::shortcuts::ShortcutAction::OpenArchivedChats)
                                    .display_label();
                                if drawer_row(
                                    ui,
                                    "drawer-new-contact",
                                    Icon::Contact,
                                    "Novo contato",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.open_contacts();
                                }
                                if drawer_row(
                                    ui,
                                    "drawer-contacts",
                                    Icon::Contacts,
                                    "Contatos",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.open_contacts();
                                }
                                if drawer_row(
                                    ui,
                                    "drawer-saved-messages",
                                    Icon::Saved,
                                    "Mensagens salvas",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.open_shortcut_chat(0);
                                }

                                drawer_separator(ui, opacity);
                                let refresh = if self.connected {
                                    "Sincronizar"
                                } else if self.live {
                                    "Conectar"
                                } else {
                                    "Atualizar cache"
                                };
                                if drawer_row(
                                    ui,
                                    "drawer-refresh",
                                    Icon::Refresh,
                                    refresh,
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.refresh();
                                }
                                // Same convention as the archive bar in the list: the
                                // number of archived chats with unread messages, as a
                                // badge in place of the shortcut label while it is set.
                                let archived_unread = self
                                    .dialogs
                                    .iter()
                                    .filter(|row| row.archived && row.unread > 0)
                                    .count() as i32;
                                let archived_trailing: Option<&str> =
                                    if archived_unread > 0 { None } else { Some(&archived_shortcut) };
                                let archived_response = drawer_row(
                                    ui,
                                    "drawer-archived",
                                    Icon::Archive,
                                    "Arquivados",
                                    can_interact,
                                    archived_trailing,
                                    false,
                                    opacity,
                                    None,
                                );
                                if archived_unread > 0 {
                                    crate::widgets::badge(
                                        ui.painter(),
                                        archived_response.rect.right() - 13.0,
                                        archived_response.rect.center().y,
                                        archived_unread,
                                        false,
                                        crate::theme::current(ui.ctx()),
                                    );
                                }
                                if archived_response.clicked() {
                                    self.drawer_open = false;
                                    self.open_archived_chats();
                                }
                                if drawer_row(
                                    ui,
                                    "drawer-shortcuts",
                                    Icon::InfoSidebar,
                                    "Atalhos do teclado",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.shortcuts_open = true;
                                }

                                drawer_separator(ui, opacity);
                                let response = drawer_row(
                                    ui,
                                    "drawer-settings",
                                    Icon::Settings,
                                    "Configurações",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                );
                                if response.clicked() {
                                    self.drawer_open = false;
                                    self.settings_search.clear();
                                    self.settings_open = true;
                                    self.settings_home = true;
                                }
                                // tdesktop's Night mode row: the switch reflects the
                                // dark-only app honestly (on, but cannot be changed).
                                let response = drawer_night_mode_row(
                                    ui,
                                    opacity,
                                    "O tema claro não está disponível nesta visualização.",
                                );
                                drop(response);
                                if drawer_row(
                                    ui,
                                    "drawer-about",
                                    Icon::InfoSidebar,
                                    "Sobre o Oxigram",
                                    can_interact,
                                    None,
                                    false,
                                    opacity,
                                    None,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.about_open = true;
                                }
                                #[cfg(target_os = "linux")]
                                {
                                    let enabled = can_interact && self.connected;
                                    let state = if !self.connected {
                                        "Indisponível"
                                    } else if self.autoplay {
                                        "Ativadas"
                                    } else {
                                        "Desativadas"
                                    };
                                    if drawer_row(
                                        ui,
                                        "drawer-animations",
                                        Icon::Animations,
                                        "Animações",
                                        enabled,
                                        Some(state),
                                        false,
                                        opacity,
                                        Some("A reprodução automática exige conexão com o Telegram."),
                                    )
                                    .clicked()
                                    {
                                        self.autoplay = !self.autoplay;
                                    }
                                }
                                #[cfg(not(target_os = "linux"))]
                                {
                                    let response = drawer_row(
                                        ui,
                                        "drawer-animations",
                                        Icon::Animations,
                                        "Animações",
                                        false,
                                        Some("Indisponível"),
                                        false,
                                        opacity,
                                        Some("Animações não estão disponíveis nesta visualização."),
                                    );
                                    drop(response);
                                }
                                if self.live && self.connected {
                                    let response = drawer_row(
                                        ui,
                                        "drawer-lock-telegram",
                                        Icon::Lock,
                                        "Bloquear Telegram",
                                        false,
                                        Some("Indisponível"),
                                        false,
                                        opacity,
                                        Some("O bloqueio de sessão não está disponível nesta visualização."),
                                    );
                                    drop(response);
                                }
                            });

                        ui.with_layout(
                            egui::Layout::bottom_up(egui::Align::Min),
                            |ui| {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Oxigram · v{}",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .size(11.0)
                                    .color(colors.window_sub_text_fg.gamma_multiply(opacity * 0.8)),
                                );
                                ui.add_space(4.0);
                                let logout_enabled = can_interact
                                    && (!self.live || self.connected)
                                    && !self.signing_out;
                                let logout_state = if self.signing_out {
                                    Some("Em andamento")
                                } else if self.live && !self.connected {
                                    Some("Indisponível")
                                } else {
                                    None
                                };
                                let logout_hint = if self.signing_out {
                                    Some("O encerramento da sessão está em andamento.")
                                } else if self.live && !self.connected {
                                    Some("Conecte-se ao Telegram antes de sair da conta.")
                                } else {
                                    None
                                };
                                if drawer_row(
                                    ui,
                                    "drawer-logout",
                                    Icon::LogOut,
                                    "Sair",
                                    logout_enabled,
                                    logout_state,
                                    true,
                                    opacity,
                                    logout_hint,
                                )
                                .clicked()
                                {
                                    self.drawer_open = false;
                                    self.confirm_logout = true;
                                }
                                ui.add_space(8.0);
                            },
                        );
                    });
            });
    }

    fn about_dialog(&mut self, ctx: &egui::Context) {
        if self.about_open && crate::about_dialog::show(ctx, self.about_fixture) {
            self.about_open = false;
        }
    }

    fn logout_confirmation(&mut self, ctx: &egui::Context) {
        if !self.confirm_logout {
            return;
        }
        let colors = crate::theme::current(ctx).colors;
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(colors.window_bg)
            .inner_margin(egui::Margin::same(18))
            .corner_radius(8)
            .stroke(egui::Stroke::new(1.0, colors.divider));
        let modal = egui::Modal::new(egui::Id::unique("confirm-cache-window-close"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(356.0);
                ui.heading(if self.live {
                    "Sair do Telegram?"
                } else {
                    "Sair do Oxigram?"
                });
                ui.add_space(8.0);
                if self.live {
                    ui.label("A sessão atual do Telegram será encerrada e os dados locais da conta serão esquecidos.");
                } else {
                    ui.label("Isso fecha apenas esta janela de histórico em cache. A sessão do Telegram não será encerrada.");
                }
                if self.signing_out {
                    ui.add_space(14.0);
                    ui.label("Encerrando a sessão do Telegram…");
                }
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.signing_out, egui::Button::new("Cancelar")).clicked() {
                        self.confirm_logout = false;
                    }
                    if ui
                        .add_enabled(
                            !self.signing_out,
                            egui::Button::new(egui::RichText::new(if self.live {
                                "Sair"
                            } else {
                                "Fechar janela"
                            }).color(Color32::WHITE))
                            .fill(colors.attention_button_fg),
                        )
                        .clicked()
                    {
                        if self.live {
                            if self.request.send(Request::SignOut).is_ok() {
                                self.signing_out = true;
                            } else {
                                self.confirm_logout = false;
                                self.error = Some("Não foi possível iniciar o encerramento da sessão.".into());
                            }
                        } else {
                            self.confirm_logout = false;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                });
            });
        if modal.should_close() && !self.signing_out {
            self.confirm_logout = false;
        }
    }

    fn chat_context_confirmation_window(&mut self, ctx: &egui::Context) {
        if self.confirm_chat_action_pending {
            self.confirm_chat_action_pending = false;
            ctx.request_repaint();
            return;
        }
        let Some(confirmation) = self.confirm_chat_action.clone() else {
            return;
        };
        let peer = confirmation.peer;
        let (heading, description, confirm_label) = match confirmation.action {
            ChatListAction::ClearHistory => (
                "Limpar histórico?",
                format!(
                    "Todas as mensagens de “{}” serão removidas do seu histórico.",
                    confirmation.title
                ),
                "Limpar histórico",
            ),
            ChatListAction::DeleteChat => match confirmation.kind.as_str() {
                "group" | "supergroup" => (
                    "Sair do grupo?",
                    format!(
                        "Você sairá de “{}” e ela será removida da sua lista.",
                        confirmation.title
                    ),
                    "Sair do grupo",
                ),
                "channel" => (
                    "Sair do canal?",
                    format!(
                        "Você sairá de “{}” e ele será removido da sua lista.",
                        confirmation.title
                    ),
                    "Sair do canal",
                ),
                _ => (
                    "Excluir conversa?",
                    format!(
                        "“{}” será removida da sua lista de conversas.",
                        confirmation.title
                    ),
                    "Excluir conversa",
                ),
            },
        };
        let fixture = self.chat_context_actions_fixture || self.chat_confirmation_fixture;
        let response = crate::confirmation_dialog::show(
            ctx,
            "confirm_chat_context_action",
            crate::confirmation_dialog::ConfirmationDialog {
                title: heading,
                description: &description,
                warning: None,
                note: fixture.then_some(
                    "Prévia sintética: nenhuma conversa real será alterada.",
                ),
                checkbox: None,
                cancel_label: "Cancelar",
                confirm_label,
                confirm_enabled: self.live && self.connected && !fixture,
                destructive: true,
            },
        );
        match response {
            crate::confirmation_dialog::Response::Open => {}
            crate::confirmation_dialog::Response::Confirmed => {
                let request = match confirmation.action {
                    ChatListAction::ClearHistory => Request::ClearHistory(peer),
                    ChatListAction::DeleteChat => Request::DeleteChat(peer),
                };
                if self.request.send(request).is_err() {
                    self.notify("Não foi possível iniciar esta ação.");
                }
                self.confirm_chat_action = None;
                self.confirm_chat_action_pending = false;
            }
            crate::confirmation_dialog::Response::Cancelled
            | crate::confirmation_dialog::Response::Dismissed => {
                self.confirm_chat_action = None;
                self.confirm_chat_action_pending = false;
            }
        }
    }

    fn folder_editor_window(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.folder_editor.take() else {
            return;
        };
        let mut peers: Vec<(i64, String, String)> = self
            .dialogs
            .iter()
            .map(|row| {
                (
                    row.id,
                    dialog_title(row).to_owned(),
                    match row.kind.as_str() {
                        "group" => "Grupo".to_owned(),
                        "channel" => "Canal".to_owned(),
                        "saved" => "Mensagens salvas".to_owned(),
                        _ if row.bot => "Bot".to_owned(),
                        _ if row.contact => "Contato".to_owned(),
                        _ => "Pessoa".to_owned(),
                    },
                )
            })
            .collect();
        let mut candidate_ids: HashSet<i64> = peers.iter().map(|(id, _, _)| *id).collect();
        for id in editor.folder.include.iter().chain(&editor.folder.exclude) {
            if candidate_ids.insert(*id) {
                peers.push((*id, format!("Conversa {id}"), "não carregada".into()));
            }
        }
        peers.sort_by(|a, b| {
            let selected = |id: i64| {
                editor.folder.include.contains(&id) || editor.folder.exclude.contains(&id)
            };
            selected(b.0)
                .cmp(&selected(a.0))
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });

        let theme = crate::theme::current(ctx);
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme.colors.window_bg)
            .inner_margin(egui::Margin::same(20))
            .corner_radius(10)
            .stroke(egui::Stroke::new(1.0, theme.colors.border));
        let create = editor.folder.id == 0;
        let title = if create { "Nova pasta" } else { "Editar pasta" };
        let title_valid = !editor.folder.title.trim().is_empty()
            && editor.folder.title.encode_utf16().count() <= 12;
        let folder_limit = create && self.folders.iter().filter(|folder| folder.editable).count() >= 10;
        let can_save = self.live
            && self.connected
            && !self.folder_editor_fixture
            && editor.folder.editable
            && !self.folder_save_pending
            && title_valid
            && !folder_limit;
        let mut close = false;
        let mut save = false;
        let modal = egui::Modal::new(egui::Id::unique("chat_folder_editor"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(780.0);
                ui.heading(title);
                ui.add_space(8.0);
                ui.label("Nome da pasta");
                ui.add(
                    egui::TextEdit::singleline(&mut editor.folder.title)
                        .hint_text("Ex.: Projetos")
                        .char_limit(12)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(12.0);
                ui.label(egui::RichText::new("Tipos de conversa").strong());
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut editor.folder.contacts, "Contatos");
                    ui.checkbox(&mut editor.folder.non_contacts, "Não contatos");
                    ui.checkbox(&mut editor.folder.groups, "Grupos");
                    ui.checkbox(&mut editor.folder.channels, "Canais");
                    ui.checkbox(&mut editor.folder.bots, "Bots");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut editor.folder.exclude_muted, "Excluir silenciadas");
                    ui.checkbox(&mut editor.folder.exclude_read, "Excluir lidas");
                    ui.checkbox(&mut editor.folder.exclude_archived, "Excluir arquivadas");
                });
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Incluir ou excluir conversas").strong());
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.query)
                                    .hint_text("Buscar conversas")
                                    .desired_width(190.0),
                            );
                        },
                    );
                });
                ui.weak("Selecione regras individuais; conversas excluídas sempre ficam de fora.");
                let matching = peers
                    .iter()
                    .filter(|(_, name, kind)| {
                        editor.query.trim().is_empty()
                            || name
                                .to_lowercase()
                                .contains(&editor.query.trim().to_lowercase())
                            || kind
                                .to_lowercase()
                                .contains(&editor.query.trim().to_lowercase())
                    })
                    .collect::<Vec<_>>();
                let has_matching = !matching.is_empty();
                egui::ScrollArea::vertical()
                    .id_salt("chat_folder_peer_rules")
                    .max_height(280.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (id, name, kind) in matching {
                            ui.horizontal(|ui| {
                                ui.label(name);
                                ui.weak(kind);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let excluded = editor.folder.exclude.contains(id);
                                        if ui.selectable_label(excluded, "Excluir").clicked() {
                                            if excluded {
                                                editor.folder.exclude.retain(|peer| peer != id);
                                            } else if !editor.folder.exclude.contains(id) {
                                                editor.folder.exclude.push(*id);
                                            }
                                        }
                                        let included = editor.folder.include.contains(id);
                                        if ui.selectable_label(included, "Incluir").clicked() {
                                            if included {
                                                editor.folder.include.retain(|peer| peer != id);
                                            } else if !editor.folder.include.contains(id) {
                                                editor.folder.include.push(*id);
                                            }
                                        }
                                    },
                                );
                            });
                            ui.separator();
                        }
                        if !has_matching {
                            ui.add_space(12.0);
                            ui.weak("Nenhuma conversa encontrada.");
                        }
                    });

                if self.folder_editor_fixture {
                    ui.add_space(4.0);
                    ui.weak("Prévia sintética: nenhuma alteração será enviada ao Telegram.");
                } else if !editor.folder.editable {
                    ui.add_space(4.0);
                    ui.weak("Listas compartilhadas não podem ser editadas como pastas.");
                } else if !self.live || !self.connected {
                    ui.add_space(4.0);
                    ui.weak("Conecte-se ao Telegram para salvar esta pasta.");
                }
                if folder_limit {
                    ui.colored_label(theme.colors.attention_button_fg, "O Telegram permite até 10 pastas.");
                }
                if let Some(error) = editor.error.as_deref() {
                    ui.colored_label(theme.colors.attention_button_fg, error);
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancelar").clicked() {
                        close = true;
                    }
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            let label = if self.folder_save_pending {
                                "Salvando…"
                            } else {
                                "Salvar pasta"
                            };
                            if ui.add_enabled(can_save, egui::Button::new(label)).clicked() {
                                save = true;
                            }
                        },
                    );
                });
            });
        if modal.should_close() {
            close = true;
        }
        if save && can_save {
            editor.folder.title = editor.folder.title.trim().to_owned();
            if self.request.send(Request::SaveFolder(editor.folder.clone())).is_ok() {
                self.folder_save_pending = true;
            } else {
                editor.error = Some("Não foi possível iniciar o salvamento.".into());
            }
        }
        if !close {
            self.folder_editor = Some(editor);
        } else {
            self.folder_save_pending = false;
        }
    }

    fn selected_message_text(&self) -> String {
        self.history
            .iter()
            .filter(|row| self.selection.contains(&row.id))
            .filter_map(|row| {
                if row.text.is_empty() {
                    crate::bubble::attachment_label(row)
                } else {
                    Some(chats::mask_spoilers(&row.text, &row.entities).into_owned())
                }
            })
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Shift-click range select: adds every loaded message between `anchor`
    /// and `target`, like tdesktop extending from the last selected message.
    fn select_range(&mut self, anchor: i32, target: i32) {
        extend_selection_range(&mut self.selection, &self.history, anchor, target);
    }

    fn contacts_page(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(colors.window_bg))
            .show(ui, |ui| {
                ui.add_space(12.0);
                let (header, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), theme.metrics.top_bar_height),
                    egui::Sense::hover(),
                );
                if icon_button(
                    ui,
                    Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
                    "contacts-back",
                    Icon::Back,
                    colors.menu_icon_fg,
                    true,
                )
                .clicked()
                {
                    self.contacts_open = false;
                }
                ui.painter().text(
                    header.left_center() + vec2(54.0, 0.0),
                    Align2::LEFT_CENTER,
                    "Contatos",
                    appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
                    colors.window_fg,
                );
                ui.add_space(18.0);

                let mut selected = None;
                let content_width = ui.available_width().min(680.0);
                let content_rect = Rect::from_min_size(
                    pos2(
                        ui.max_rect().center().x - content_width * 0.5,
                        ui.next_widget_position().y,
                    ),
                    vec2(content_width, ui.available_height()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(content_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                    let search_height = theme.metrics.search_height.max(34.0);
                    let search = Rect::from_min_size(
                        ui.next_widget_position(),
                        vec2(ui.available_width(), search_height),
                    );
                    ui.painter().rect_filled(search, theme.metrics.search_radius, colors.filter_input_inactive_bg);
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(search.shrink2(vec2(12.0, 0.0))),
                        |ui| {
                            ui.centered_and_justified(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.contacts_search)
                                        .hint_text("Buscar por nome ou nome de usuário")
                                        .background_color(Color32::TRANSPARENT)
                                        .frame(egui::Frame::NONE)
                                        .desired_width(ui.available_width()),
                                );
                            });
                        },
                    );
                    ui.add_space(12.0);

                    if self.contacts_loading {
                        ui.add_space(80.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new("Carregando contatos…").color(colors.dialogs_text_fg));
                        });
                        return;
                    }
                    if let Some(error) = self.contacts_error.clone() {
                        ui.add_space(70.0);
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new("Não foi possível mostrar os contatos").strong());
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(error).color(colors.dialogs_text_fg));
                            if self.live && ui.button("Tentar novamente").clicked() {
                                self.retry_contacts();
                            }
                        });
                        return;
                    }
                    if self.contacts.is_empty() {
                        ui.add_space(70.0);
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new("Nenhum contato encontrado").color(colors.dialogs_text_fg));
                        });
                        return;
                    }

                    let query = self.contacts_search.trim().to_lowercase();
                    let mut visible: Vec<_> = self.contacts.iter()
                        .filter(|contact| {
                            query.is_empty()
                                || contact.title.to_lowercase().contains(&query)
                                || contact.username.as_deref().is_some_and(|username| {
                                    username.to_lowercase().contains(&query)
                                })
                        })
                        .cloned()
                        .collect();
                    sort_contacts(&mut visible);
                    if visible.is_empty() {
                        ui.add_space(70.0);
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new("Nenhum contato corresponde à busca").color(colors.dialogs_text_fg));
                        });
                        return;
                    }

                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_secs() as i64)
                        .unwrap_or_default();
                    egui::ScrollArea::vertical()
                        .id_salt("contacts-list")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for contact in &visible {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 64.0),
                                    egui::Sense::click(),
                                );
                                let painter = ui.painter().with_clip_rect(rect);
                                if response.hovered() {
                                    painter.rect_filled(rect, 0, colors.dialogs_bg_over);
                                }
                                let online = presence_is_online(contact.presence.as_ref(), now);
                                let avatar_size = 44.0;
                                let avatar_center = pos2(rect.left() + 30.0, rect.center().y);
                                let dialog = contact_dialog(contact);
                                if let Some(photo) = self.request_avatar(&dialog) {
                                    let area = Rect::from_center_size(avatar_center, vec2(avatar_size, avatar_size));
                                    egui::Image::new((photo.id(), area.size()))
                                        .corner_radius(22)
                                        .paint_at(ui, area);
                                } else {
                                    appearance::draw_initials_avatar(
                                        &painter,
                                        avatar_center,
                                        avatar_size * 0.5,
                                        contact.id,
                                        &contact.title,
                                    );
                                }
                                if online {
                                    let status = avatar_center + vec2(15.0, 15.0);
                                    painter.circle_filled(status, 5.0, colors.window_bg);
                                    painter.circle_filled(status, 3.8, ONLINE_GREEN);
                                }
                                let name_pos = pos2(rect.left() + 66.0, rect.center().y - 8.0);
                                painter.text(
                                    name_pos,
                                    Align2::LEFT_CENTER,
                                    &contact.title,
                                    appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                                    colors.window_fg,
                                );
                                let username = contact.username.as_deref()
                                    .map(|username| format!("@{username}"))
                                    .unwrap_or_else(|| "Sem nome de usuário".into());
                                painter.text(
                                    pos2(name_pos.x, rect.center().y + 13.0),
                                    Align2::LEFT_CENTER,
                                    username,
                                    appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                                    colors.dialogs_text_fg,
                                );
                                if let Some(presence) = &contact.presence {
                                    let status = if online {
                                        Some(("online", ONLINE_GREEN))
                                    } else {
                                        match presence.kind {
                                            "recently" => Some(("visto recentemente", colors.dialogs_text_fg)),
                                            "week" => Some(("visto esta semana", colors.dialogs_text_fg)),
                                            "month" => Some(("visto este mês", colors.dialogs_text_fg)),
                                            "offline" | "online" => Some(("offline", colors.dialogs_text_fg)),
                                            _ => None,
                                        }
                                    };
                                    if let Some((label, color)) = status {
                                        painter.text(
                                            rect.right_top() + vec2(-14.0, 20.0),
                                            Align2::RIGHT_CENTER,
                                            label,
                                            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                                            color,
                                        );
                                    }
                                }
                                if response.clicked() {
                                    selected = Some(contact.clone());
                                }
                            }
                        });
                });
                if let Some(contact) = selected {
                    self.select_contact(&contact);
                }
            });
    }

    fn global_search_surface(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        ui.spacing_mut().item_spacing.y = 0.0;
        let (header, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme.metrics.top_bar_height),
            egui::Sense::hover(),
        );
        let back = icon_button(
            ui,
            Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
            "global-search-back",
            Icon::Back,
            colors.menu_icon_fg,
            true,
        );
        if back.clicked() {
            self.close_global_search();
            return;
        }
        // Grows out of the search icon's slot; `ui` steps this animation every frame.
        let mut changed = false;
        let expand = ui.ctx().animate_bool(egui::Id::unique("global-search-expand"), true);
        if expand < 1.0 {
            ui.ctx().request_repaint();
        }
        let search = Rect::from_min_max(
            pos2(
                header.left() + 60.0,
                header.center().y - theme.metrics.search_height * 0.5,
            ),
            pos2(
                header.left() + egui::emath::lerp(36.0..=header.width() - 70.0, expand),
                header.center().y + theme.metrics.search_height * 0.5,
            ),
        );
        ui.painter()
            .rect_filled(search, theme.metrics.search_radius, colors.filter_input_inactive_bg);
        crate::icons::draw(
            ui.painter(),
            pos2(search.left() + 18.0, search.center().y),
            Icon::Search,
            16.0,
            colors.dialogs_text_fg,
        );
        let edit_rect = Rect::from_min_max(
            search.left_top() + vec2(36.0, 0.0),
            search.right_bottom() - vec2(36.0, 0.0),
        );
        if edit_rect.width() > 1.0 {
            let edit = ui.place(
                edit_rect,
                egui::TextEdit::singleline(&mut self.global_query)
                    .id(ui.make_persistent_id("global-search-query"))
                    .hint_text("Search chats or messages")
                    .background_color(Color32::TRANSPARENT)
                    .frame(egui::Frame::NONE)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(edit_rect.width())
                    .min_size(vec2(0.0, search.height())),
            );
            if self.global_focus_requested {
                edit.request_focus();
                self.global_focus_requested = false;
            }
            changed = edit.changed();
            // Enter searches right away and remembers the query.
            if edit.lost_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Enter))
                && self.global_query.trim().chars().count() >= 2
            {
                let query = self.global_query.clone();
                self.remember_global_search(&query);
                self.global_due = Some(Instant::now());
                ui.ctx().request_repaint();
            }
        }
        // Like tdesktop's cancel: clears the query, or closes the search when it is already empty.
        if icon_button(
            ui,
            Rect::from_center_size(pos2(search.right() - 18.0, search.center().y), vec2(28.0, 28.0)),
            "global-search-cancel",
            Icon::Close,
            colors.menu_icon_fg,
            true,
        )
        .on_hover_text("Cancelar")
        .clicked()
        {
            if self.global_query.is_empty() {
                self.close_global_search();
                return;
            }
            self.global_query.clear();
            changed = true;
        }
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        if changed {
            self.schedule_global_search(ui.ctx());
        }
        ui.add_space(8.0);
        let mut selected_tab = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for tab in [
                GlobalSearchTab::Chats,
                GlobalSearchTab::Messages,
                GlobalSearchTab::Files,
                GlobalSearchTab::Links,
                GlobalSearchTab::Music,
                GlobalSearchTab::Voice,
            ] {
                let selected = self.global_tab == tab;
                if ui
                    .selectable_label(
                        selected,
                        egui::RichText::new(tab.label()).size(theme.typography.small),
                    )
                    .clicked()
                {
                    selected_tab = Some(tab);
                }
            }
        });
        if let Some(tab) = selected_tab {
            self.global_tab = tab;
            self.schedule_global_search(ui.ctx());
        }
        ui.painter().hline(
            ui.min_rect().x_range(),
            ui.cursor().top() + 4.0,
            egui::Stroke::new(1.0, colors.border),
        );
        self.run_global_search_if_due(ui.ctx());

        egui::ScrollArea::vertical()
            .id_salt("global-search-results")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                if self.global_query.trim().chars().count() < 2 {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.weak("Type at least 2 characters to search.");
                    });
                    self.global_recents_section(ui);
                } else if self.global_pending || self.global_due.is_some() {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.weak(if self.global_pending {
                            "Searching…"
                        } else {
                            "Waiting to search…"
                        });
                    });
                } else if let Some(error) = self.global_error.clone() {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        ui.colored_label(Color32::LIGHT_RED, &error);
                        if self.live && !self.connected && ui.button("Connect").clicked() {
                            self.refresh();
                        }
                    });
                } else {
                    match self.global_tab {
                        GlobalSearchTab::Chats => self.global_chat_rows(ui),
                        GlobalSearchTab::Messages
                        | GlobalSearchTab::Files
                        | GlobalSearchTab::Links
                        | GlobalSearchTab::Music
                        | GlobalSearchTab::Voice => self.global_message_rows(ui),
                    }
                }
            });
    }

    fn global_chat_rows(&mut self, ui: &mut Ui) {
        if self.global_chats.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak(self.global_tab.empty_result());
            });
            return;
        }
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let mut selected = None;
        for (index, chat) in self.global_chats.iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), theme.metrics.dialog_row_height),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.dialogs_bg_over);
            }
            let avatar = rect.left_top()
                + vec2(
                    theme.metrics.dialog_avatar_left + theme.metrics.dialog_avatar * 0.5,
                    theme.metrics.dialog_avatar_top + theme.metrics.dialog_avatar * 0.5,
                );
            appearance::draw_initials_avatar(
                ui.painter(),
                avatar,
                theme.metrics.dialog_avatar * 0.5,
                chat.id,
                &chat.title,
            );
            let left = rect.left() + theme.metrics.dialog_name_left;
            let text_width = rect.right() - left - 12.0;
            list_line(
                ui,
                pos2(left, rect.top() + theme.metrics.dialog_name_top),
                text_width,
                &chat.title,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.window_fg,
            );
            let subtitle = chat
                .preview
                .as_deref()
                .map(str::to_owned)
                .or_else(|| chat.username.as_deref().map(|name| format!("@{name}")))
                .or_else(|| chat.members.map(|count| format!("{count} members")))
                .unwrap_or_else(|| match chat.kind.as_str() {
                    "user" => "Person".into(),
                    "channel" => "Channel".into(),
                    _ => "Group".into(),
                });
            list_line(
                ui,
                pos2(left, rect.top() + theme.metrics.dialog_preview_top),
                text_width,
                &subtitle,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                colors.dialogs_text_fg,
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                selected = Some(index);
            }
        }
        if let Some(index) = selected {
            let chat = &self.global_chats[index];
            let id = chat.id;
            let kind = chat.kind.clone();
            let title = chat.title.clone();
            let photo_id = chat.photo_id.clone();
            let username = chat.username.clone();
            let members = chat.members;
            let preview = chat.preview.clone();
            self.open_global_chat(
                &GlobalChatResult {
                    id,
                    kind,
                    title,
                    photo_id,
                    username,
                    members,
                    preview,
                },
                ui.ctx(),
            );
        }
    }

    fn global_message_rows(&mut self, ui: &mut Ui) {
        if self.global_messages.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak(self.global_tab.empty_result());
            });
            return;
        }
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let mut selected = None;
        // Messages grouped under day headers, like tdesktop's search results.
        let mut last_day = None;
        for (index, result) in self.global_messages.iter().enumerate() {
            let day = crate::bubble::local_date(result.message.date);
            if day != last_day {
                if let Some(day) = day {
                    ui.add_space(10.0);
                    let label = crate::rich_text::format_day_pill(day);
                    ui.painter().text(
                        pos2(ui.min_rect().left() + 16.0, ui.cursor().top() + 8.0),
                        Align2::LEFT_CENTER,
                        label,
                        appearance::themed_font(ui.ctx(), appearance::STYLE_CAPTION_STRONG),
                        colors.dialogs_text_fg,
                    );
                    ui.add_space(20.0);
                }
                last_day = day;
            }
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), 82.0),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.dialogs_bg_over);
            }
            let left = rect.left() + 16.0;
            let right = rect.right() - 14.0;
            let width = right - left;
            list_line(
                ui,
                pos2(left, rect.top() + 10.0),
                width - 54.0,
                &result.chat_title,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.window_fg,
            );
            list_line(
                ui,
                pos2(right - 48.0, rect.top() + 10.0),
                48.0,
                &dialog_date(result.message.date),
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                colors.dialogs_text_fg,
            );
            list_line(
                ui,
                pos2(left, rect.top() + 32.0),
                width,
                &result.message.sender_name,
                appearance::themed_font(ui.ctx(), appearance::STYLE_SENDER_NAME),
                colors.window_active_text_fg,
            );
            // Media tabs show the file/audio label when the caption is empty.
            let snippet: String = if result.message.text.is_empty() {
                crate::bubble::attachment_label(&result.message)
                    .unwrap_or_else(|| result.message.file_name.clone())
                    .chars()
                    .take(110)
                    .collect()
            } else {
                chats::mask_spoilers(&result.message.text, &result.message.entities)
                    .chars()
                    .take(110)
                    .collect()
            };
            list_line(
                ui,
                pos2(left, rect.top() + 53.0),
                width,
                &snippet,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                colors.dialogs_text_fg,
            );
            ui.painter().hline(
                rect.x_range(),
                rect.bottom() - 0.5,
                egui::Stroke::new(1.0, colors.border.gamma_multiply(0.65)),
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                selected = Some(index);
            }
        }
        if self.global_total > self.global_messages.len() {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.weak(format!("{} results", self.global_total));
            });
        }
        if let Some(index) = selected {
            let result = &self.global_messages[index];
            let result = GlobalMessageResult {
                message: result.message.clone(),
                chat_title: result.chat_title.clone(),
                chat_kind: result.chat_kind.clone(),
                photo_id: result.photo_id.clone(),
            };
            self.open_global_message(&result, ui.ctx());
        }
    }

    fn chats(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let metrics = theme.metrics;
        let colors = theme.colors;
        let (header, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), metrics.top_bar_height),
                egui::Sense::hover(),
            );
        let menu = icon_button(
            ui,
            Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
            "sidebar-menu",
            if self.archived {
                Icon::Back
            } else {
                Icon::Menu
            },
            colors.menu_icon_fg,
            true,
        );
        if self.archived {
            if menu.clicked() {
                self.archived = false;
                self.filter();
            }
            ui.painter().text(
                header.left_center() + vec2(metrics.dialog_name_left - 13.0, 0.0),
                Align2::LEFT_CENTER,
                "Arquivados",
                appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING),
                colors.window_fg,
            );
        } else {
            if menu.clicked() {
                self.drawer_open = !self.drawer_open;
            }
            // tdesktop's header search: an icon button; the field grows from it in the search surface.
            let shortcut = self
                .shortcut_binding(crate::shortcuts::ShortcutAction::GlobalSearch)
                .display_label();
            if appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(header.right_center() - vec2(28.0, 0.0), vec2(36.0, 36.0)),
                    "global-search",
                    Icon::Search,
                    colors.menu_icon_fg,
                    true,
                ),
                format!("Buscar ({shortcut})"),
            )
            .clicked()
            {
                self.enter_global_search();
            }
            // The local list filter: its own expanding field over the header.
            if appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(header.right_center() - vec2(68.0, 0.0), vec2(36.0, 36.0)),
                    "list-search",
                    Icon::Search,
                    colors.menu_icon_fg,
                    self.list_search_open,
                ),
                "Filtrar a lista",
            )
            .clicked()
            {
                self.list_search_open = !self.list_search_open;
                self.list_search_focus = self.list_search_open;
                if self.list_search_open && self.live && self.connected {
                    // Usernames and phones come from the contacts.
                    self.request_contacts();
                }
            }
            let expand = ui
                .ctx()
                .animate_bool(egui::Id::unique("list-search-expand"), self.list_search_open);
            if expand > 0.0 {
                if expand < 1.0 {
                    ui.ctx().request_repaint();
                }
                let left = header.left() + 16.0;
                let right = egui::emath::lerp(left..=header.right() - 96.0, expand);
                let field = Rect::from_min_max(pos2(left, header.top()), pos2(right, header.bottom()));
                ui.interact(
                    field,
                    ui.scope_id().with("list-search-field"),
                    egui::Sense::click(),
                );
                let painter = ui.painter().with_clip_rect(field);
                painter.rect_filled(field, 0, colors.window_bg);
                let pill = Rect::from_center_size(
                    pos2(field.center().x, header.center().y),
                    vec2(field.width(), metrics.search_height),
                );
                painter.rect_filled(pill, metrics.search_radius, colors.filter_input_inactive_bg);
                let edit_rect = Rect::from_min_max(
                    pill.left_top() + vec2(12.0, 0.0),
                    pill.right_bottom() - vec2(36.0, 0.0),
                );
                if edit_rect.width() > 1.0 {
                    let mut changed = false;
                    let edit = ui.place(
                        edit_rect,
                        egui::TextEdit::singleline(&mut self.search)
                            .id(ui.make_persistent_id("list-search-query"))
                            .hint_text("Filtrar a lista")
                            .background_color(Color32::TRANSPARENT)
                            .frame(egui::Frame::NONE)
                            .align(Align2::LEFT_CENTER)
                            .desired_width(edit_rect.width())
                            .min_size(vec2(0.0, pill.height())),
                    );
                    changed |= edit.changed();
                    if self.list_search_focus {
                        edit.request_focus();
                        self.list_search_focus = false;
                    }
                    if changed {
                        self.filter();
                    }
                    // Like the other search fields: empty query closes, otherwise clears.
                    if icon_button(
                        ui,
                        Rect::from_center_size(pos2(pill.right() - 18.0, pill.center().y), vec2(28.0, 28.0)),
                        "list-search-cancel",
                        Icon::Close,
                        colors.menu_icon_fg,
                        true,
                    )
                    .on_hover_text("Cancelar")
                    .clicked()
                    {
                        if self.search.is_empty() {
                            self.list_search_open = false;
                        } else {
                            self.search.clear();
                            self.filter();
                        }
                    }
                }
            }
        }
        let mut edit_folder = None;
        if !self.archived {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if self.folders.is_empty() {
                    for filter in ChatListFilter::OPTIONS {
                        let selected = self.chat_filter == filter;
                        if crate::widgets::tab(ui, filter.label(), selected, 0, theme).clicked() {
                            self.active_folder = None;
                            self.chat_filter = filter;
                            self.filter();
                        }
                    }
                } else {
                    if crate::widgets::tab(ui, "Todos", self.active_folder.is_none(), 0, theme)
                        .clicked()
                    {
                        self.active_folder = None;
                        self.chat_filter = ChatListFilter::All;
                        self.filter();
                    }
                    let folders: Vec<_> = self
                        .folders
                        .iter()
                        .map(|folder| {
                            (
                                folder.id,
                                folder.title.clone(),
                                folder_unread_count(&self.dialogs, folder),
                            )
                        })
                        .collect();
                    for (id, title, unread) in folders {
                        let response =
                            crate::widgets::tab(ui, &title, self.active_folder == Some(id), unread, theme);
                        response.context_menu(|ui| {
                            if ui.button("Editar pasta").clicked() {
                                edit_folder = Some(Some(id));
                                ui.close();
                            }
                        });
                        if response.clicked() {
                            self.active_folder = Some(id);
                            self.chat_filter = ChatListFilter::All;
                            self.filter();
                        }
                    }
                }
                if ui.small_button("+").on_hover_text("Criar pasta").clicked() {
                    edit_folder = Some(None);
                }
            });
        }
        if let Some(id) = edit_folder {
            self.open_folder_editor(id);
        }
        if !self.archived && self.search.is_empty() && self.dialogs.iter().any(|row| row.archived) {
            let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), metrics.dialog_row_height),
                    egui::Sense::click(),
                );
            if response.hovered() {
                ui.painter().rect_filled(rect, 0, colors.dialogs_bg_over);
            }
            let avatar = rect.left_top()
                + vec2(
                metrics.dialog_avatar_left + metrics.dialog_avatar * 0.5,
                metrics.dialog_avatar_top + metrics.dialog_avatar * 0.5,
            );
            appearance::draw_folder_avatar(ui.painter(), avatar, FolderAvatar::Archived);
            ui.painter().text(
                rect.left_top() + vec2(metrics.dialog_name_left, metrics.dialog_name_top),
                Align2::LEFT_TOP,
                "Arquivados",
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_NAME),
                colors.window_fg,
            );
            if let Some(last) = self
                .dialogs
                .iter()
                .filter(|row| row.archived)
                .max_by_key(|row| row.last_date)
            {
                list_line(
                    ui,
                    rect.left_top() + vec2(metrics.dialog_name_left, metrics.dialog_preview_top),
                    rect.width() - metrics.dialog_name_left - 44.0,
                    dialog_title(last),
                    appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                    colors.dialogs_text_fg,
                );
            }
            let unread = self
                .dialogs
                .iter()
                .filter(|row| row.archived && row.unread > 0)
                .count();
            if unread > 0 {
                crate::widgets::badge(
                    ui.painter(),
                    rect.right() - 10.0,
                    rect.center().y,
                    unread.min(i32::MAX as usize) as i32,
                    true,
                    theme,
                );
            }
            if response.clicked() {
                self.archived = true;
                self.filter();
            }
        }
        let mut open = None;
        let mut chat_action_confirmation = None;
        let open_fixture_context_menu =
            self.chat_context_actions_fixture && self.chat_context_menu_preview_pending;
        self.chat_context_menu_preview_pending = false;
        // tdesktop's list scrollbar: a `historyScrollBarBg` handle, thin while idle.
        let widgets = &mut ui.visuals_mut().widgets;
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            widget.fg_stroke.color = colors.history_scroll_bar_bg;
        }
        ui.spacing_mut().scroll.foreground_color = true;
        ui.spacing_mut().scroll.dormant_handle_opacity = 0.4;
        ui.spacing_mut().scroll.active_handle_opacity = 1.0;
        ui.spacing_mut().scroll.interact_handle_opacity = 1.0;
        egui::ScrollArea::vertical()
            .id_salt(("dialogs", self.archived))
            .show_rows(
                ui,
                metrics.dialog_row_height,
                self.filtered.len(),
                |ui, visible| {
                let list_query = self.search.trim().to_owned();
                for index in visible {
                    let row = &self.dialogs[self.filtered[index]];
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), metrics.dialog_row_height),
                        egui::Sense::click(),
                    );
                    let p = ui.painter().with_clip_rect(rect);
                    let active = self.peer == Some(row.id);
                    let show_online_presence = !row.archived
                        && row.kind == "user"
                        && !row.bot
                        && row
                            .presence
                            .as_ref()
                            .is_some_and(|presence| presence.kind == "online");
                    if active || response.hovered() {
                        p.rect_filled(
                            rect,
                            0,
                                if active {
                                    colors.msg_out_bg
                                } else {
                                    colors.dialogs_bg_over
                                },
                        );
                    }
                        let avatar = rect.left_top()
                            + vec2(
                        metrics.dialog_avatar_left + metrics.dialog_avatar * 0.5,
                        metrics.dialog_avatar_top + metrics.dialog_avatar * 0.5,
                    );
                    let mut photo = None;
                    if let Some(id) = row
                        .photo_id
                        .as_deref()
                        .filter(|_| row.kind != "saved")
                        .and_then(|id| id.parse::<i64>().ok())
                    {
                        let key = (row.id, id);
                        if let Some(cached) = self.avatars.get(&key) {
                            photo = cached.as_ref();
                        } else if self.pending_avatars.len() < 8
                            && !self.pending_avatars.contains(&key)
                            && self
                                .request
                                .send(Request::Avatar {
                                    peer: row.id,
                                    photo: id,
                                })
                                .is_ok()
                        {
                            self.pending_avatars.insert(key);
                        }
                    }
                    if row.kind == "saved" {
                        appearance::draw_folder_avatar(&p, avatar, FolderAvatar::Saved);
                    } else if let Some(photo) = photo {
                        let area = Rect::from_center_size(
                            avatar,
                            vec2(metrics.dialog_avatar, metrics.dialog_avatar),
                        );
                        egui::Image::new((photo.id(), area.size()))
                            .corner_radius((metrics.dialog_avatar * 0.5).round() as u8)
                            .paint_at(ui, area);
                    } else {
                        appearance::draw_initials_avatar(
                            &p,
                            avatar,
                            metrics.dialog_avatar * 0.5,
                            row.id,
                            &row.title,
                        );
                    }
                    if show_online_presence {
                        let status = avatar
                            + vec2(metrics.dialog_avatar * 0.32, metrics.dialog_avatar * 0.32);
                        p.circle_filled(status, 5.0, colors.window_bg);
                        p.circle_filled(status, 3.8, ONLINE_GREEN);
                    }
                    let date = if show_online_presence {
                        "online".to_owned()
                    } else {
                        dialog_date(row.last_date)
                    };
                    let date_width = p
                            .layout_no_wrap(
                                date.clone(),
                                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                                colors.dialogs_text_fg,
                            )
                        .size()
                        .x;
                    p.text(
                            rect.right_top()
                                + vec2(-metrics.dialog_right_padding, metrics.dialog_date_top),
                        Align2::RIGHT_TOP,
                        date,
                        appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_DATE),
                        if show_online_presence {
                            ONLINE_GREEN
                        } else if active {
                            colors.window_fg
                        } else {
                            colors.dialogs_text_fg
                        },
                    );
                        let mut status_right =
                            rect.right() - metrics.dialog_right_padding - date_width - 4.0;
                    let status_icons = usize::from(row.pinned) + usize::from(row.muted);
                    for (shown, icon) in [(row.pinned, Icon::Pin), (row.muted, Icon::Mute)] {
                        if shown {
                            crate::icons::draw(
                                &p,
                                    pos2(
                                        status_right - 6.0,
                                        rect.top() + metrics.dialog_date_top + 6.0,
                                    ),
                                icon,
                                13.0,
                                colors.dialogs_text_fg,
                            );
                            status_right -= 15.0;
                        }
                    }
                        let left = rect.left_top()
                            + vec2(metrics.dialog_name_left, metrics.dialog_name_top);
                        let name_width =
                            rect.right() - left.x - date_width - 18.0 - status_icons as f32 * 15.0;
                    let title = dialog_title(row);
                    // tdesktop sets the name in semibold on chats with an unread, unmuted counter.
                    let name_font = appearance::themed_font(
                        ui.ctx(),
                        if row.unread > 0 && !row.muted {
                            appearance::STYLE_DIALOG_NAME_STRONG
                        } else {
                            appearance::STYLE_DIALOG_NAME
                        },
                    );
                    let ranges = if list_query.is_empty() {
                        Vec::new()
                    } else {
                        search_match_ranges(title, &list_query)
                    };
                    if ranges.is_empty() {
                        list_line(ui, left, name_width, title, name_font.clone(), colors.window_fg);
                    } else {
                        list_line_highlighted(
                            ui,
                            left,
                            name_width,
                            title,
                            &ranges,
                            name_font.clone(),
                            colors.window_fg,
                            colors.search_highlight_bg,
                        );
                    }
                    if row.details.verified {
                        let measured = p
                            .layout_no_wrap(title.to_owned(), name_font, colors.window_fg)
                            .size()
                            .x;
                        let badge_x = left.x + measured.min(name_width) + 9.0;
                        if badge_x + 6.5 < rect.right() - date_width - 8.0 {
                            appearance::draw_verified_badge(
                                &p,
                                pos2(badge_x, left.y + 8.0),
                                    if active {
                                        colors.msg_out_bg
                                    } else {
                                        colors.window_bg
                                    },
                                colors.window_bg_active,
                            );
                        }
                    }
                    let typing_preview = self.dialog_typing_preview(row);
                    // A draft stashed for another chat replaces its last message, as in tdesktop.
                    let draft = (!active && typing_preview.is_none())
                        .then(|| self.drafts.get(&row.id))
                        .flatten()
                        .map(|draft| draft.text.lines().next().unwrap_or_default().to_owned())
                        .filter(|text| !text.trim().is_empty());
                    let (sender, body) = dialog_preview_parts(row);
                    let mentions = row.details.unread_mentions > 0;
                    let unread_badge_width = if mentions && row.unread > 0 {
                        crate::widgets::badge_width(&p, row.unread).unwrap_or(19.0)
                    } else {
                        0.0
                    };
                    let badges = if mentions {
                        18.0 + if row.unread > 0 { 5.0 + unread_badge_width } else { 0.0 }
                    } else if row.unread > 0 {
                        unread_badge_width
                    } else {
                        0.0
                    };
                    // Own last messages carry the sent/read ticks before any counter.
                    let ticks = if row.last_outgoing { 18.0 } else { 0.0 };
                    let preview_font = appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW);
                    let preview_color = if typing_preview.is_some() {
                        colors.window_active_text_fg
                    } else if active {
                        colors.history_text_out_fg
                    } else {
                        colors.dialogs_text_fg
                    };
                    let line: Vec<(String, FontId, Color32)> =
                        if let Some(typing) = &typing_preview {
                            [(typing.clone(), preview_font, preview_color)].into()
                        } else if let Some(draft) = &draft {
                            [
                                (
                                    "Rascunho: ".to_owned(),
                                    preview_font.clone(),
                                    if active {
                                        colors.dialogs_draft_fg_active
                                    } else {
                                        colors.dialogs_draft_fg
                                    },
                                ),
                                (draft.clone(), preview_font.clone(), preview_color),
                            ]
                            .into()
                        } else {
                            let mut line = Vec::new();
                            if let Some(sender) = sender.as_ref().filter(|_| !row.last_outgoing) {
                                line.push((
                                    format!("{sender}: "),
                                    preview_font.clone(),
                                    appearance::sender_name_color(&colors, sender),
                                ));
                            }
                            line.push((body, preview_font, preview_color));
                            line
                        };
                    let line: Vec<(&str, FontId, Color32)> = line
                        .iter()
                        .map(|(text, font, color)| (text.as_str(), font.clone(), *color))
                        .collect();
                    list_line_parts(
                        ui,
                        rect.left_top()
                            + vec2(metrics.dialog_name_left, metrics.dialog_preview_top),
                        rect.right() - left.x - badges - ticks - metrics.dialog_right_padding,
                        &line,
                    );
                    if row.last_outgoing {
                        let read = row.last_id <= row.read_outbox;
                        appearance::draw_checkmarks(
                            &p,
                            pos2(
                                rect.right() - metrics.dialog_right_padding - badges - 9.0,
                                rect.top() + metrics.dialog_badge_top,
                            ),
                            read,
                            if read {
                                colors.window_active_text_fg
                            } else {
                                colors.msg_out_date_fg
                            },
                        );
                    }
                    if mentions {
                        let badge_right = rect.right() - metrics.dialog_right_padding;
                        let mention_right = badge_right
                            - unread_badge_width
                            - if row.unread > 0 { 5.0 } else { 0.0 };
                        let mention = Rect::from_center_size(
                            pos2(
                                mention_right - 9.0,
                                rect.top() + metrics.dialog_badge_top,
                            ),
                            vec2(18.0, 19.0),
                        );
                        p.rect_filled(mention, 9, colors.dialogs_unread_bg);
                        crate::icons::draw(&p, mention.center(), Icon::MentionAt, 20.0, Color32::WHITE);
                    }
                    if row.unread > 0 {
                        crate::widgets::badge(
                            ui.painter(),
                            rect.right() - metrics.dialog_right_padding,
                            rect.top() + metrics.dialog_badge_top,
                            row.unread,
                            row.muted,
                            theme,
                        );
                    }
                    if self.mute_durations_fixture && self.peer == Some(row.id) {
                        let popup_id = egui::Popup::default_response_id(&response);
                        egui::Popup::open_id(ui.ctx(), popup_id);
                    }
                    if self.connected
                        || self.mute_durations_fixture
                        || self.read_state_menu_fixture
                        || self.chat_context_actions_fixture
                    {
                        let connected = self.connected;
                        let context_preview = self.chat_context_actions_fixture;
                        let context_peer = row.id;
                        let context_title = dialog_title(row).to_owned();
                        let context_kind = row.kind.clone();
                        let preview_context_menu =
                            open_fixture_context_menu && row.id == 901;
                        crate::widgets::menu(ui, &response, preview_context_menu, |items| {
                            if connected || self.read_state_menu_fixture || context_preview {
                                let (icon, label) = if row.unread > 0 {
                                    (Icon::Read, "Marcar como lida")
                                } else {
                                    (Icon::Unread, "Marcar como não lida")
                                };
                                if items.item(icon, label) && connected {
                                    let request = if row.unread > 0 {
                                        Request::Read(row.id)
                                    } else {
                                        Request::Unread(row.id)
                                    };
                                    let _ = self.request.send(request);
                                }
                            }
                            if connected || context_preview {
                                let archive_label = if row.archived {
                                    "Desarquivar"
                                } else {
                                    "Arquivar"
                                };
                                let archive_icon = if row.archived {
                                    Icon::Unarchive
                                } else {
                                    Icon::Archive
                                };
                                if items.item(archive_icon, archive_label) && connected {
                                    let _ = self.request.send(Request::Archive {
                                        peer: row.id,
                                        archived: !row.archived,
                                    });
                                }
                                let pin_label = if row.pinned { "Desafixar" } else { "Fixar" };
                                let pin_icon = if row.pinned { Icon::Unpin } else { Icon::Pin };
                                if items.item(pin_icon, pin_label) && connected {
                                    let _ = self.request.send(Request::PinDialog {
                                        peer: row.id,
                                        pinned: !row.pinned,
                                    });
                                }
                            }
                            if row.muted {
                                if items.item(Icon::Unmute, "Ativar som") && connected {
                                    let _ = self.request.send(Request::Mute {
                                        peer: row.id,
                                        mute_until: 0,
                                    });
                                }
                            } else {
                                let mut mute_until = None;
                                items.submenu("Silenciar por", |ui| {
                                    for (label, until) in [
                                        ("1 hora", mute_until_after(60 * 60)),
                                        ("8 horas", mute_until_after(8 * 60 * 60)),
                                        ("2 dias", mute_until_after(2 * 24 * 60 * 60)),
                                        ("Para sempre", i32::MAX),
                                    ] {
                                        if ui
                                            .add_enabled(connected, egui::Button::new(label))
                                            .clicked()
                                        {
                                            mute_until = Some(until);
                                            ui.close();
                                        }
                                    }
                                    if !connected {
                                        ui.separator();
                                        ui.weak("Conecte-se para alterar notificações");
                                    }
                                });
                                if let Some(mute_until) = mute_until {
                                    let _ = self.request.send(Request::Mute {
                                        peer: row.id,
                                        mute_until,
                                    });
                                }
                            }
                            if connected || context_preview {
                                items.separator();
                                if context_kind != "channel"
                                    && items.item(Icon::Clear, "Limpar histórico")
                                {
                                    chat_action_confirmation = Some(ChatActionConfirmation {
                                        peer: context_peer,
                                        title: context_title.clone(),
                                        kind: context_kind.clone(),
                                        action: ChatListAction::ClearHistory,
                                    });
                                }
                                if context_kind != "saved" {
                                    let (icon, label) = match context_kind.as_str() {
                                        "group" | "supergroup" => {
                                            (Icon::Leave, "Sair do grupo")
                                        }
                                        "channel" => (Icon::Leave, "Sair do canal"),
                                        _ => (Icon::Delete, "Excluir conversa"),
                                    };
                                    if items.danger(icon, label) {
                                        chat_action_confirmation = Some(ChatActionConfirmation {
                                            peer: context_peer,
                                            title: context_title,
                                            kind: context_kind,
                                            action: ChatListAction::DeleteChat,
                                        });
                                    }
                                }
                            }
                        });
                    }
                    if response.clicked() {
                        open = Some(row.id);
                    }
                }
                },
            );
        if let Some(confirmation) = chat_action_confirmation {
            self.confirm_chat_action = Some(confirmation);
            self.confirm_chat_action_pending = true;
        }
        if let Some(peer) = open {
            self.open(peer);
        }
    }

    /// The ⋯ items for an open chat, as in tdesktop's conversation menu:
    /// mute, search, then the destructive actions behind confirmations. The
    /// sync item stays at the bottom for the connectivity controls.
    fn chat_menu_contents(
        &mut self,
        ui: &mut Ui,
        dialog: &DialogRow,
    ) -> Option<ChatActionConfirmation> {
        let colors = crate::theme::current(ui.ctx()).colors;
        let connected = self.connected;
        let mut confirmation = None;
        if dialog.muted {
            if ui
                .add_enabled(connected, egui::Button::new("Ativar som"))
                .clicked()
            {
                let _ = self.request.send(Request::Mute {
                    peer: dialog.id,
                    mute_until: 0,
                });
                ui.close();
            }
        } else {
            let mut mute_until = None;
            ui.menu_button("Silenciar por", |ui| {
                for (label, until) in [
                    ("1 hora", mute_until_after(60 * 60)),
                    ("8 horas", mute_until_after(8 * 60 * 60)),
                    ("2 dias", mute_until_after(2 * 24 * 60 * 60)),
                    ("Para sempre", i32::MAX),
                ] {
                    if ui.add_enabled(connected, egui::Button::new(label)).clicked() {
                        mute_until = Some(until);
                        ui.close();
                    }
                }
                if !connected {
                    ui.separator();
                    ui.weak("Conecte-se para alterar notificações");
                }
            });
            if let Some(mute_until) = mute_until {
                let _ = self.request.send(Request::Mute {
                    peer: dialog.id,
                    mute_until,
                });
                ui.close();
            }
        }
        if ui
            .add_enabled(connected, egui::Button::new("Buscar"))
            .clicked()
        {
            self.search_open = true;
            self.message_search_focus = true;
            ui.close();
        }
        ui.separator();
        if dialog.kind != "channel" {
            let clear = egui::Button::new(
                egui::RichText::new("Limpar histórico").color(colors.window_fg),
            );
            if ui.add_enabled(connected, clear).clicked() {
                confirmation = Some(ChatActionConfirmation {
                    peer: dialog.id,
                    title: dialog_title(dialog).to_owned(),
                    kind: dialog.kind.clone(),
                    action: ChatListAction::ClearHistory,
                });
                ui.close();
            }
        }
        if dialog.kind != "saved" {
            let label = match dialog.kind.as_str() {
                "group" | "supergroup" => "Sair do grupo",
                "channel" => "Sair do canal",
                _ => "Excluir conversa",
            };
            let leave =
                egui::Button::new(egui::RichText::new(label).color(colors.attention_button_fg));
            if ui.add_enabled(connected, leave).clicked() {
                confirmation = Some(ChatActionConfirmation {
                    peer: dialog.id,
                    title: dialog_title(dialog).to_owned(),
                    kind: dialog.kind.clone(),
                    action: ChatListAction::DeleteChat,
                });
                ui.close();
            }
        }
        ui.separator();
        self.chat_menu_sync_item(ui);
        #[cfg(target_os = "linux")]
        if self.connected {
            ui.checkbox(&mut self.autoplay, "Autoplay");
        }
        confirmation
    }

    fn chat_menu_sync_item(&mut self, ui: &mut Ui) {
        let label = if self.connected {
            "Sincronizar"
        } else if self.live {
            "Conectar"
        } else {
            "Atualizar cache"
        };
        if ui.button(label).clicked() {
            self.refresh();
            ui.close();
        }
    }

    /// The thin full-width bar tdesktop shows over the chat while the
    /// connection is busy: amber while connecting, grey while updating.
    fn connection_status_bar(&mut self, ui: &mut Ui, activity: ConnectionActivity) {
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let (bg, fg, label) = match activity {
            ConnectionActivity::Connecting => (
                colors.connecting_bar_bg,
                colors.window_bg,
                "Connecting…",
            ),
            ConnectionActivity::Updating => (
                colors.updating_bar_bg,
                colors.dialogs_text_fg,
                "Updating…",
            ),
        };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 0, bg);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.add(egui::Spinner::new().size(12.0).color(fg));
                ui.add(
                    egui::Label::new(egui::RichText::new(label).small().color(fg)).truncate(),
                );
            });
        });
    }

    fn show_conversation(&mut self, ui: &mut Ui, show_back: bool, can_open_info: bool) {
        appearance::wallpaper(ui, self.wallpaper.as_ref(), self.wallpaper_pattern);
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(activity) = self.connection_activity {
            self.connection_status_bar(ui, activity);
        }
        self.conversation(ui, show_back, can_open_info);
    }

    fn jump_to_latest_control(&mut self, ctx: &egui::Context, history_rect: Rect) {
        if self.at_bottom || self.history.is_empty() {
            return;
        }
        let theme = crate::theme::current(ctx);
        let colors = theme.colors;
        let count = self.new_message_count;
        let label = (count > 0).then(|| format!("{count} novas mensagens"));
        let size = if let Some(label) = &label {
            vec2((50.0 + label.chars().count() as f32 * 7.0).clamp(150.0, 220.0), 42.0)
        } else {
            vec2(42.0, 42.0)
        };
        let position = pos2(
            (history_rect.right() - size.x - 16.0).max(history_rect.left() + 8.0),
            (history_rect.bottom() - size.y - 12.0).max(history_rect.top() + 8.0),
        );
        let clicked = egui::Area::new(egui::Id::unique(("history-jump-to-latest", self.peer)))
            .order(egui::Order::Foreground)
            .fixed_pos(position)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                ui.painter().rect_filled(
                    rect,
                    21.0,
                    if response.hovered() {
                        colors.dialogs_bg_over
                    } else {
                        colors.filter_input_inactive_bg
                    },
                );
                ui.painter().rect_stroke(
                    rect,
                    21.0,
                    egui::Stroke::new(1.0, colors.border),
                    egui::StrokeKind::Inside,
                );
                if let Some(label) = &label {
                    ui.painter().text(
                        rect.left_center() + vec2(14.0, 0.0),
                        Align2::LEFT_CENTER,
                        label,
                        appearance::themed_font(ctx, appearance::STYLE_SMALL),
                        colors.window_fg,
                    );
                    crate::icons::draw(
                        ui.painter(),
                        rect.right_center() - vec2(19.0, 0.0),
                        Icon::DownArrow,
                        18.0,
                        colors.menu_icon_fg,
                    );
                } else {
                    crate::icons::draw(
                        ui.painter(),
                        rect.center(),
                        Icon::DownArrow,
                        20.0,
                        colors.menu_icon_fg,
                    );
                }
                response
                    .on_hover_text("Ir para a última mensagem")
                    .clicked()
            })
            .inner;
        if clicked {
            self.new_message_count = 0;
            self.new_message_ids.clear();
            self.force_latest = true;
            ctx.request_repaint();
        }
    }

    fn set_wallpaper_pattern(&mut self, ctx: &egui::Context, enabled: bool) {
        self.wallpaper_pattern = enabled;
        if enabled {
            self.set_wallpaper_index(ctx, 0);
        }
    }

    fn set_wallpaper_index(&mut self, ctx: &egui::Context, index: u8) {
        self.wallpaper_index = index;
        self.wallpaper_pattern = index == 0;
        self.wallpaper = Some(appearance::wallpaper_texture(ctx, index));
    }

    fn pinned_bar(&mut self, ui: &mut Ui) {
        let Some((id, preview)) = self
            .pinned
            .rows
            .get(self.pinned.index)
            .map(|(id, preview)| (*id, preview.clone()))
        else {
            return;
        };
        let Some(peer) = self.peer else {
            return;
        };
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let count = self.pinned.rows.len();
        let title = if count > 1 {
            format!("Mensagem fixada · {} de {count}", count - self.pinned.index)
        } else {
            "Mensagem fixada".to_owned()
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 48.0), egui::Sense::click());
        ui.painter().rect_filled(
            rect,
            0,
            if response.hovered() {
                colors.dialogs_bg_over
            } else {
                colors.window_bg
            },
        );
        ui.painter().rect_filled(
            Rect::from_min_size(rect.left_top() + vec2(14.0, 8.0), vec2(2.0, rect.height() - 16.0)),
            1,
            colors.window_active_text_fg,
        );
        list_line(
            ui,
            rect.left_top() + vec2(26.0, 7.0),
            rect.width() - 40.0,
            &title,
            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
            colors.window_active_text_fg,
        );
        list_line(
            ui,
            rect.left_top() + vec2(26.0, 25.0),
            rect.width() - 40.0,
            &preview,
            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
            colors.window_fg,
        );
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Abrir esta mensagem fixada e mostrar a próxima")
            .clicked()
        {
            self.pinned.index = (self.pinned.index + 1) % count;
            self.navigate_to_message(peer, id, ui.ctx());
        }
    }

    /// The original channel post pinned at the top of a discussion opened
    /// from its replies chip, tdesktop-style: avatar, name+time, post preview
    /// and a "Ver no chat" jump back to the channel post.
    fn discussion_header_bar(&mut self, ui: &mut Ui) {
        let Some(header) = self
            .discussion_header
            .as_ref()
            .filter(|header| header.chat == self.peer)
        else {
            return;
        };
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let metrics = theme.metrics;
        // Plain data first, so the card can borrow `self` mutably afterwards.
        let channel = self.dialogs.iter().find(|row| row.id == header.peer);
        let title = channel
            .map(dialog_title)
            .unwrap_or_default()
            .to_owned();
        let photo_id = channel
            .and_then(|row| row.photo_id.as_deref())
            .filter(|_| channel.is_some_and(|row| row.kind != "saved"))
            .and_then(|id| id.parse::<i64>().ok());
        let (peer, id, post) = (header.peer, header.id, header.post.clone());
        let (preview, time) = match &post {
            Some(row) => {
                let text = pinned_preview(row);
                (
                    if text.is_empty() {
                        "Mensagem".to_owned()
                    } else {
                        text
                    },
                    Some(crate::bubble::local_time(row.date)),
                )
            }
            None => ("Carregando postagem original…".to_owned(), None),
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 54.0), egui::Sense::click());
        ui.painter().rect_filled(
            rect,
            0,
            if response.hovered() {
                colors.dialogs_bg_over
            } else {
                colors.window_bg
            },
        );
        // The forward-style accent strip marks the card as coming from the
        // linked channel, like tdesktop's forwarded-post header.
        ui.painter().rect_filled(
            Rect::from_min_size(rect.left_top() + vec2(0.0, 8.0), vec2(2.0, rect.height() - 16.0)),
            1,
            colors.msg_in_reply_bar_color,
        );
        let avatar_diameter = metrics.chat_avatar.min(40.0);
        let avatar_center = pos2(
            rect.left() + 14.0 + avatar_diameter * 0.5,
            rect.center().y,
        );
        let texture = photo_id.and_then(|photo| self.request_avatar_photo(peer, photo));
        if let Some(texture) = texture {
            let area =
                Rect::from_center_size(avatar_center, vec2(avatar_diameter, avatar_diameter));
            egui::Image::new((texture.id(), area.size()))
                .corner_radius((avatar_diameter * 0.5).round() as u8)
                .paint_at(ui, area);
        } else {
            appearance::draw_initials_avatar(
                ui.painter(),
                avatar_center,
                avatar_diameter * 0.5,
                peer,
                &title,
            );
        }
        let text_left = avatar_center.x + avatar_diameter * 0.5 + 10.0;
        let text_width = rect.right() - text_left - 110.0;
        let name_color = appearance::peer_name_color(&colors, peer);
        let time = time.unwrap_or_default();
        list_line_parts(
            ui,
            pos2(text_left, rect.top() + 8.0),
            text_width,
            &[
                (title.as_str(), appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL), name_color),
                (
                    &format!(" · {time}"),
                    appearance::themed_font(ui.ctx(), appearance::STYLE_METADATA),
                    colors.dialogs_text_fg,
                ),
            ],
        );
        list_line(
            ui,
            pos2(text_left, rect.top() + 29.0),
            text_width,
            &preview,
            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
            colors.window_fg,
        );
        // "View in chat": the accent link that closes back to the channel
        // post, at the right edge of the card.
        let link = "Ver no chat";
        let link_font = appearance::themed_font(ui.ctx(), appearance::STYLE_CAPTION_STRONG);
        let link_color = colors.window_active_text_fg;
        let link_galley = ui
            .painter()
            .layout_no_wrap(link.to_owned(), link_font, link_color);
        let link_rect = Rect::from_center_size(
            pos2(rect.right() - 14.0 - link_galley.size().x * 0.5, rect.center().y),
            link_galley.size() + vec2(12.0, 8.0),
        );
        ui.painter().galley(
            link_rect.left_top() + vec2(6.0, 4.0),
            link_galley,
            link_color,
        );
        if response.hovered() {
            ui.painter().hline(
                link_rect.left() + 6.0..=link_rect.right() - 6.0,
                link_rect.bottom() - 1.0,
                egui::Stroke::new(1.0, link_color),
            );
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Abrir a postagem original no canal")
            .clicked()
        {
            self.open(peer);
            self.navigate_to_message(peer, id, ui.ctx());
        }
    }

    /// The bar above the composer for a chat with pending scheduled messages,
    /// as in tdesktop; clicking it opens the scheduled-messages list.
    fn scheduled_bar(&mut self, ui: &mut Ui) {
        let Some(rows) = self.scheduled.as_ref().and_then(|result| result.as_ref().ok()) else {
            return;
        };
        let count = rows.len();
        if count == 0 {
            return;
        }
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 44.0), egui::Sense::click());
        ui.painter().rect_filled(
            rect,
            0,
            if response.hovered() {
                colors.dialogs_bg_over
            } else {
                colors.window_bg
            },
        );
        let icon_rect = Rect::from_center_size(
            rect.left_center() + vec2(24.0, 0.0),
            vec2(32.0, 32.0),
        );
        ui.painter()
            .rect_filled(icon_rect, 6, colors.dialogs_bg_active);
        crate::icons::draw(
            ui.painter(),
            icon_rect.center(),
            Icon::Schedule,
            20.0,
            colors.window_active_text_fg,
        );
        list_line(
            ui,
            rect.left_top() + vec2(50.0, 5.0),
            rect.width() - 60.0,
            &format!("Mensagens agendadas · {count}"),
            appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
            colors.window_active_text_fg,
        );
        list_line(
            ui,
            rect.left_top() + vec2(50.0, 23.0),
            rect.width() - 60.0,
            &pinned_preview(&rows[0]),
            appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
            colors.window_fg,
        );
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Ver as mensagens agendadas desta conversa")
            .clicked()
        {
            self.scheduled_window_open = true;
            if let Some(peer) = self.peer {
                self.load_scheduled(peer);
            }
        }
    }

    fn shared_media_section(
        &mut self,
        ui: &mut Ui,
        peer: i64,
        colors: crate::theme::Palette,
    ) {
        ui.separator();
        ui.label("Mídia compartilhada");
        for tabs in SharedMediaTab::ALL.chunks(3) {
            ui.horizontal(|ui| {
                for tab in tabs {
                    ui.selectable_value(&mut self.info_media_tab, *tab, tab.label());
                }
            });
        }

        let tab = self.info_media_tab;
        self.load_shared_media(peer, tab);
        let key = (peer, tab);
        let remote = self.shared_media.get(&key).cloned();
        let mut cached_rows = self
            .history
            .iter()
            .filter(|row| row.peer_id == peer && tab.includes(row))
            .cloned()
            .collect::<Vec<_>>();
        cached_rows.reverse();
        let rows = remote
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .cloned()
            .unwrap_or_else(|| cached_rows.clone());
        let pending = self.shared_media_pending.contains_key(&key);

        if pending && !rows.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Atualizando mídia…");
            });
        }
        if let Some(Err(error)) = remote.as_ref() {
            let message = if rows.is_empty() {
                format!("Mídia indisponível: {error}")
            } else {
                "Não foi possível atualizar. Exibindo o histórico carregado.".to_owned()
            };
            ui.colored_label(colors.dialogs_text_fg, message);
            if ui.button("Tentar novamente").clicked() {
                self.shared_media.remove(&key);
                self.load_shared_media(peer, tab);
            }
        }

        if rows.is_empty() {
            if pending || (remote.is_none() && self.pending) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if pending {
                        "Carregando mídia…"
                    } else {
                        "Carregando histórico…"
                    });
                });
            } else if matches!(remote.as_ref(), Some(Ok(_))) {
                ui.label("Nenhum item encontrado.");
            } else if remote.is_none() && self.more {
                ui.label("Nenhuma mídia nesta parte do histórico.");
            } else if remote.is_none() {
                ui.label("Nenhuma mídia no histórico carregado.");
            }
            return;
        }

        // Photos and GIFs fill a 3-column tile grid, as in tdesktop; the
        // other tabs keep their list rows.
        if matches!(tab, SharedMediaTab::Photos | SharedMediaTab::Gifs) {
            self.shared_media_grid(ui, peer, tab, &rows, colors);
            return;
        }

        for row in &rows {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 52.0), egui::Sense::hover());
            let response = ui.interact(
                rect,
                ui.make_persistent_id(("info-shared-media", peer, row.id)),
                egui::Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(rect, 6, colors.dialogs_bg_over);
            }
            let thumb = Rect::from_min_size(rect.left_top() + vec2(4.0, 4.0), vec2(44.0, 44.0));
            let texture = if image_message(row) || row.kind == "gif" {
                self.pictures.get(&self.request, row).cloned()
            } else {
                None
            };
            if let Some(texture) = texture {
                egui::Image::new((texture.id(), thumb.size()))
                    .corner_radius(6)
                    .paint_at(ui, thumb);
            } else {
                ui.painter().rect_filled(thumb, 6, colors.dialogs_bg_active);
                crate::icons::draw(
                    ui.painter(),
                    thumb.center(),
                    tab.icon(),
                    22.0,
                    colors.window_active_text_fg,
                );
            }
            let title = pinned_preview(row);
            let detail = if row.sender_name.is_empty() {
                dialog_date(row.date)
            } else {
                format!("{} · {}", row.sender_name, dialog_date(row.date))
            };
            list_line(
                ui,
                rect.left_top() + vec2(58.0, 8.0),
                rect.width() - 66.0,
                &title,
                appearance::themed_font(ui.ctx(), appearance::STYLE_DIALOG_PREVIEW),
                colors.window_fg,
            );
            list_line(
                ui,
                rect.left_top() + vec2(58.0, 28.0),
                rect.width() - 66.0,
                &detail,
                appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                colors.dialogs_text_fg,
            );
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Abrir esta mensagem no histórico")
                .clicked()
            {
                self.navigate_to_message(peer, row.id, ui.ctx());
            }
        }
    }

    /// Photos and GIFs as a 3-column square tile grid, as in tdesktop's
    /// shared media, with the date shown on hover.
    fn shared_media_grid(
        &mut self,
        ui: &mut Ui,
        peer: i64,
        tab: SharedMediaTab,
        rows: &[MessageRow],
        colors: crate::theme::Palette,
    ) {
        let gap = 2.0;
        let tile = ((ui.available_width() - 2.0 * gap) / 3.0).max(48.0);
        let mut opened = None;
        for chunk in rows.chunks(3) {
            ui.horizontal(|ui| {
                for row in chunk {
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(tile, tile), egui::Sense::hover());
                    let response = ui.interact(
                        rect,
                        ui.make_persistent_id(("info-shared-media", peer, row.id)),
                        egui::Sense::click(),
                    );
                    let texture = if image_message(row) || row.kind == "gif" {
                        self.pictures.get(&self.request, row).cloned()
                    } else {
                        None
                    };
                    let hovered = response.hovered();
                    if let Some(texture) = texture {
                        egui::Image::new((texture.id(), rect.size()))
                            .corner_radius(2)
                            .paint_at(ui, rect);
                        if hovered {
                            ui.painter()
                                .rect_filled(rect, 2, colors.msg_date_img_bg);
                            ui.painter().text(
                                rect.right_bottom() - vec2(6.0, 5.0),
                                Align2::RIGHT_BOTTOM,
                                dialog_date(row.date),
                                appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                                colors.msg_date_img_fg,
                            );
                        }
                    } else {
                        ui.painter().rect_filled(rect, 2, colors.dialogs_bg_active);
                        crate::icons::draw(
                            ui.painter(),
                            rect.center(),
                            tab.icon(),
                            22.0,
                            colors.window_active_text_fg,
                        );
                    }
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Abrir esta mensagem no histórico")
                        .clicked()
                    {
                        opened = Some(row.id);
                    }
                }
            });
        }
        if let Some(id) = opened {
            self.navigate_to_message(peer, id, ui.ctx());
        }
    }

    fn info_panel(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let colors = theme.colors;
        let dialog = self
            .peer
            .and_then(|peer| self.dialogs.iter().find(|row| row.id == peer))
            .cloned();
        let (header, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), theme.metrics.top_bar_height),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(header, 0, colors.window_bg);
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        ui.painter().text(
            header.left_center() + vec2(16.0, 0.0),
            Align2::LEFT_CENTER,
            "Informações",
            appearance::themed_font(ui.ctx(), appearance::STYLE_TITLE),
            colors.window_fg,
        );
        let close = icon_button(
            ui,
            Rect::from_center_size(header.right_center() - vec2(24.0, 0.0), vec2(36.0, 36.0)),
            "close-chat-info",
            Icon::Close,
            colors.menu_icon_fg,
            true,
        );
        if close.clicked() {
            self.info_open = false;
        }

        let Some(dialog) = dialog else {
            ui.label("Selecione uma conversa.");
            return;
        };
        if self.connected && self.peer_info_requested.insert(dialog.id) {
            let _ = self.request.send(Request::PeerInfo(dialog.id));
        }
        if self.connected
            && dialog.kind == "group"
            && self.group_members_requested.insert(dialog.id)
        {
            let _ = self.request.send(Request::GroupMembers(dialog.id));
        }
        let avatar_photo = self.request_avatar(&dialog);
        let peer_info_username = self
            .peer_info
            .get(&dialog.id)
            .and_then(|info| info.username.clone());
        let peer_info_phone = self
            .peer_info
            .get(&dialog.id)
            .and_then(|info| info.phone.clone());
        let peer_info_about = self
            .peer_info
            .get(&dialog.id)
            .map(|info| info.about.clone())
            .unwrap_or_default();
        let peer_info_members = self.peer_info.get(&dialog.id).and_then(|info| info.members);
        let peer_info_online = self.peer_info.get(&dialog.id).and_then(|info| info.online);
        let peer_info_channel = self
            .peer_info
            .get(&dialog.id)
            .is_some_and(|info| info.kind == "channel");
        let peer_info_birthday = self
            .peer_info
            .get(&dialog.id)
            .and_then(|info| info.birthday.clone());
        let peer_info_common_chats = self
            .peer_info
            .get(&dialog.id)
            .and_then(|info| info.common_chats);
        let peer_info_invite_link = self
            .peer_info
            .get(&dialog.id)
            .and_then(|info| info.invite_link.clone());
        let peer_info_loaded = self.peer_info.contains_key(&dialog.id);
        let peer_info_error = self.peer_info_errors.get(&dialog.id).cloned();
        let group_members = self.group_members.get(&dialog.id).map(|members| {
            members
                .iter()
                .map(|member| {
                    (
                        member.name.clone(),
                        member.rank.clone(),
                        member.creator,
                        member.administrator,
                    )
                })
                .collect::<Vec<_>>()
        });
        let group_members_error = self.group_members_errors.get(&dialog.id).cloned();
        egui::Frame::new()
            .inner_margin(12.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        let avatar_size = ui.available_width().min(88.0);
                        let (avatar, response) = ui.allocate_exact_size(
                            vec2(avatar_size, avatar_size),
                            if avatar_photo.is_some() {
                                egui::Sense::click()
                            } else {
                                egui::Sense::hover()
                            },
                        );
                        if let Some(photo) = avatar_photo.as_ref() {
                            egui::Image::new((photo.id(), avatar.size()))
                                .corner_radius((avatar_size * 0.5).round() as u8)
                                .paint_at(ui, avatar);
                            let clicked = response.clicked();
                            let _ = response
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Ampliar foto do perfil");
                            if clicked {
                                self.profile_photo_viewer =
                                    Some((dialog_title(&dialog).to_owned(), photo.clone()));
                            }
                        } else {
                            appearance::draw_initials_avatar(
                                ui.painter(),
                                avatar.center(),
                                avatar_size * 0.5,
                                dialog.id,
                                &dialog.title,
                            );
                        }
                        ui.add_space(12.0);
                        ui.label(
                            egui::RichText::new(dialog_title(&dialog))
                                .font(appearance::themed_font(ui.ctx(), appearance::STYLE_HEADING))
                                .color(colors.window_fg),
                        );
                        if dialog.kind == "user"
                            && let Some(presence) = dialog.presence.as_ref()
                        {
                            let (status, online) = crate::rich_text::format_presence(presence);
                            if !status.is_empty() {
                                ui.label(
                                    egui::RichText::new(status)
                                        .small()
                                        .color(if online { ONLINE_GREEN } else { colors.dialogs_text_fg }),
                                );
                            }
                        }
                        ui.label(match dialog.kind.as_str() {
                            "group" => "Grupo",
                            "channel" => "Canal",
                            "saved" => "Mensagens salvas",
                            _ if dialog.bot => "Bot",
                            _ if dialog.contact => "Contato",
                            _ => "Conversa",
                        });
                        if let Some(username) = peer_info_username.as_deref() {
                            ui.label(egui::RichText::new(format!("@{username}")).color(colors.dialogs_text_fg));
                        }
                    });
                    ui.add_space(6.0);
                    // tdesktop's profile action row: mute, search, more.
                    let actions_enabled = self.connected && !self.cache_only;
                    let mute_label = if dialog.muted { "Ativar som" } else { "Silenciar" };
                    let mute_icon = if dialog.muted { Icon::Unmute } else { Icon::Mute };
                    let (mute, search, more) = ui.vertical_centered(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 22.0;
                            (
                                info_action_button(ui, "info-mute", mute_icon, mute_label, actions_enabled),
                                info_action_button(ui, "info-search", Icon::Search, "Buscar", self.connected),
                                info_action_button(ui, "info-more", Icon::More, "Mais", true),
                            )
                        })
                        .inner
                    })
                    .inner;
                    if mute.clicked() && actions_enabled {
                        let mute_until = if dialog.muted { 0 } else { i32::MAX };
                        let _ = self.request.send(Request::Mute {
                            peer: dialog.id,
                            mute_until,
                        });
                    }
                    if search.clicked() {
                        // Jump to the in-chat search, as in tdesktop's profile.
                        self.info_open = false;
                        self.search_open = true;
                        self.message_search_focus = true;
                    }
                    let mut info_menu_open = self.info_menu_open;
                    if more.clicked() {
                        info_menu_open = !info_menu_open;
                    }
                    let mut info_confirmation = None;
                    egui::Popup::menu(&more)
                        .open_bool(&mut info_menu_open)
                        .show(|ui| {
                            info_confirmation = self.chat_menu_contents(ui, &dialog);
                        });
                    self.info_menu_open = info_menu_open;
                    if let Some(confirmation) = info_confirmation {
                        self.confirm_chat_action = Some(confirmation);
                        self.confirm_chat_action_pending = true;
                    }
                    ui.add_space(12.0);

                    let can_change_notifications = self.connected && !self.cache_only;
                    let mut notifications_enabled = !dialog.muted;
                    let mut notifications_changed = false;
                    ui.add_enabled_ui(can_change_notifications, |ui| {
                        notifications_changed = notification_option(
                            ui,
                            &mut notifications_enabled,
                            "Notificações",
                            "Permitir alertas para esta conversa.",
                            colors.dialogs_text_fg,
                        );
                    });
                    if !can_change_notifications {
                        ui.label(
                            egui::RichText::new("Conecte-se para alterar notificações")
                                .small()
                                .color(colors.dialogs_text_fg),
                        );
                    }
                    if notifications_changed && can_change_notifications {
                        let mute_until = if notifications_enabled { 0 } else { i32::MAX };
                        let _ = self.request.send(Request::Mute {
                            peer: dialog.id,
                            mute_until,
                        });
                    }
                    ui.separator();

                    if let Some(phone) = &peer_info_phone {
                        ui.label("Telefone");
                        ui.label(phone);
                        ui.add_space(8.0);
                    }
                    if !peer_info_about.trim().is_empty() {
                        ui.label("Bio");
                        ui.label(&peer_info_about);
                        ui.add_space(8.0);
                    }
                    if let Some(members) = peer_info_members {
                        let label = if peer_info_channel {
                            "inscritos"
                        } else {
                            "participantes"
                        };
                        ui.label(if let Some(online) = peer_info_online {
                            format!("{members} {label} · {online} online")
                        } else {
                            format!("{members} {label}")
                        });
                        ui.add_space(8.0);
                    }
                    if let Some(birthday) = &peer_info_birthday {
                        ui.label(format!("Aniversário · {birthday}"));
                        ui.add_space(8.0);
                    }
                    if let Some(common_chats) = peer_info_common_chats {
                        let label = if common_chats == 1 {
                            "conversa em comum"
                        } else {
                            "conversas em comum"
                        };
                        ui.label(format!("{common_chats} {label}"));
                        ui.add_space(8.0);
                    }
                    if let Some(invite_link) = &peer_info_invite_link {
                        ui.label("Link de convite");
                        ui.hyperlink_to(
                            egui::RichText::new(invite_link).color(colors.history_link_in_fg),
                            invite_link,
                        );
                        ui.add_space(8.0);
                    }
                    if !peer_info_loaded {
                        if let Some(error) = peer_info_error {
                            ui.colored_label(
                                colors.dialogs_text_fg,
                                format!("Detalhes indisponíveis: {error}"),
                            );
                            if ui.button("Tentar novamente").clicked() {
                                self.peer_info_requested.remove(&dialog.id);
                                self.peer_info_errors.remove(&dialog.id);
                            }
                        } else if self.connected {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Carregando detalhes…");
                            });
                        }
                    }

                    self.shared_media_section(ui, dialog.id, colors);

                    if dialog.kind == "group"
                        && (self.connected
                            || group_members.is_some()
                            || group_members_error.is_some())
                    {
                        ui.separator();
                        let heading = if group_members.is_some() {
                            peer_info_members.map_or_else(
                                || "Membros".to_owned(),
                                |count| format!("Membros ({count})"),
                            )
                        } else {
                            "Membros".to_owned()
                        };
                        ui.label(heading);
                        if let Some(members) = group_members.as_ref() {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.member_search)
                                    .hint_text("Buscar membros")
                                    .desired_width(f32::INFINITY),
                            );
                            let query = self.member_search.trim().to_lowercase();
                            let visible = members
                                .iter()
                                .filter(|member| {
                                    query.is_empty() || member.0.to_lowercase().contains(&query)
                                })
                                .collect::<Vec<_>>();
                            let administrators = visible
                                .iter()
                                .copied()
                                .filter(|member| member.2 || member.3)
                                .collect::<Vec<_>>();
                            let regular_members = visible
                                .iter()
                                .copied()
                                .filter(|member| !member.2 && !member.3)
                                .collect::<Vec<_>>();
                            if administrators.is_empty() && regular_members.is_empty() {
                                ui.label("Nenhum membro encontrado.");
                            } else {
                                for (heading, section) in [
                                    ("Administradores", &administrators),
                                    ("Membros", &regular_members),
                                ] {
                                    if section.is_empty() {
                                        continue;
                                    }
                                    ui.label(heading);
                                    for (name, rank, creator, administrator) in section {
                                        ui.horizontal(|ui| {
                                            ui.label(name);
                                            let detail = if !rank.is_empty() {
                                                rank.as_str()
                                            } else if *creator {
                                                "Proprietário"
                                            } else if *administrator {
                                                "Administrador"
                                            } else {
                                                ""
                                            };
                                            if !detail.is_empty() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            egui::RichText::new(detail)
                                                                .color(colors.dialogs_text_fg),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    }
                                }
                            }
                        } else if let Some(error) = group_members_error {
                            ui.colored_label(
                                colors.dialogs_text_fg,
                                format!("Membros indisponíveis: {error}"),
                            );
                            if ui.button("Tentar novamente").clicked() {
                                self.group_members_requested.remove(&dialog.id);
                                self.group_members_errors.remove(&dialog.id);
                            }
                        } else {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Carregando membros…");
                            });
                        }
                    }

                    ui.separator();
                    ui.label("Estado");
                    ui.label(if self.connected {
                        "Conectado".to_owned()
                    } else if self.live {
                        "Histórico em cache".to_owned()
                    } else {
                        "Histórico local".to_owned()
                    });
                    ui.add_space(8.0);
                    ui.label("Última mensagem");
                    ui.label(if dialog.last_text.is_empty() {
                        "Sem mensagens".to_owned()
                    } else {
                        dialog.last_text.clone()
                    });
                    if dialog.pinned {
                        ui.add_space(8.0);
                        ui.label("📌 Conversa fixada");
                    }
                    if dialog.muted {
                        ui.label("🔕 Notificações silenciadas");
                    }
                    if dialog.unread > 0 {
                        ui.add_space(8.0);
                        let unread_label = if dialog.unread == 1 {
                            "mensagem não lida"
                        } else {
                            "mensagens não lidas"
                        };
                        ui.label(format!("{} {unread_label}", dialog.unread));
                    }
                });
            });
    }

    fn conversation(&mut self, ui: &mut Ui, show_back: bool, can_open_info: bool) {
        let theme = crate::theme::current(ui.ctx());
        let metrics = theme.metrics;
        let colors = theme.colors;
        let (header, _) = ui.allocate_exact_size(
                vec2(ui.available_width(), metrics.top_bar_height),
                egui::Sense::hover(),
            );
        ui.painter().rect_filled(header, 0, colors.window_bg);
        ui.painter().hline(
            header.x_range(),
            header.bottom() - 0.5,
            egui::Stroke::new(1.0, colors.border),
        );
        let selected_dialog = self
            .dialogs
            .iter()
            .find(|row| Some(row.id) == self.peer)
            .cloned();
        let title = selected_dialog.as_ref().map_or("Oxigram", dialog_title);
        let status = if self.connected {
            if let Some(presence) = selected_dialog.as_ref().and_then(|row| row.presence.as_ref()) {
                crate::rich_text::format_presence(presence).0
            } else {
                match selected_dialog.as_ref().map(|row| row.kind.as_str()) {
                    Some(kind @ ("group" | "supergroup" | "channel")) => {
                        // tdesktop appends the participant count when known.
                        let label = if kind == "channel" {
                            ("Canal", "inscritos")
                        } else {
                            ("Grupo", "participantes")
                        };
                        let members = selected_dialog
                            .as_ref()
                            .and_then(|row| self.peer_info.get(&row.id))
                            .and_then(|info| info.members);
                        match members {
                            Some(members) => {
                                let online = selected_dialog
                                    .as_ref()
                                    .and_then(|row| self.peer_info.get(&row.id))
                                    .and_then(|info| info.online);
                                match online {
                                    Some(online) => {
                                        format!("{} · {members} {} · {online} online", label.0, label.1)
                                    }
                                    None => format!("{} · {members} {}", label.0, label.1),
                                }
                            }
                            None => label.0.to_owned(),
                        }
                    }
                    Some("bot") => "Bot".to_owned(),
                    Some(_) => "Telegram".to_owned(),
                    None => "Telegram".to_owned(),
                }
            }
        } else if self.live {
            "Conexão pendente".to_owned()
        } else {
            "Histórico local".to_owned()
        };
        let title_left = if show_back {
            let back = icon_button(
                ui,
                Rect::from_center_size(header.left_center() + vec2(27.0, 0.0), vec2(36.0, 36.0)),
                "back-to-dialogs",
                Icon::Back,
                colors.menu_icon_fg,
                true,
            );
            if back.clicked() {
                self.cancel_voice();
                self.peer = None;
                let _ = self.request.send(Request::ActiveChat(None));
                self.composing = None;
                self.search_open = false;
                return;
            }
            56.0
        } else if selected_dialog.is_some() {
            58.0
        } else {
            16.0
        };
        if !show_back
            && let Some(dialog) = selected_dialog.as_ref()
        {
            let center = header.left_center() + vec2(34.0, 0.0);
            let size = vec2(36.0, 36.0);
            if let Some(photo) = self.request_avatar(dialog) {
                let area = Rect::from_center_size(center, size);
                egui::Image::new((photo.id(), size))
                    .corner_radius(18)
                    .paint_at(ui, area);
            } else {
                appearance::draw_initials_avatar(
                    ui.painter(),
                    center,
                    size.x * 0.5,
                    dialog.id,
                    &dialog.title,
                );
            }
            let avatar = appearance::on_hover_text(
                ui.interact(
                    Rect::from_center_size(center, size),
                    ui.scope_id().with("chat-peer-avatar"),
                    egui::Sense::click(),
                ),
                if can_open_info {
                    "Abrir informações"
                } else {
                    "Amplie a janela para abrir Informações"
                },
            );
            if avatar.clicked() {
                if can_open_info {
                    self.info_open = true;
                } else {
                    self.notify("Amplie a janela para mostrar Informações.");
                }
            }
        }
        let title_width =
            (header.width() - title_left - if self.peer.is_some() { 192.0 } else { 108.0 })
                .max(0.0);
        let title_font = appearance::themed_font(ui.ctx(), appearance::STYLE_TITLE);
        list_line(
            ui,
            header.left_top() + vec2(title_left, 8.0),
            title_width,
            title,
            title_font.clone(),
            colors.window_fg,
        );
        // tdesktop marks verified chats right after the header title.
        if selected_dialog.as_ref().is_some_and(|row| row.details.verified) {
            let measured = ui
                .painter()
                .layout_no_wrap(title.to_owned(), title_font, colors.window_fg)
                .size()
                .x
                .min(title_width);
            appearance::draw_verified_badge(
                ui.painter(),
                pos2(
                    header.left() + title_left + measured + 10.0,
                    header.top() + 16.0,
                ),
                colors.window_bg,
                colors.window_bg_active,
            );
        }
        // An active participant replaces the subtitle, as in tdesktop; the
        // connect state moved to the full-width bar above the header.
        let typing_status = selected_dialog
            .as_ref()
            .and_then(|dialog| self.chat_typing_status(dialog));
        if let Some(typing) = &typing_status {
            list_line(
                ui,
                header.left_top() + vec2(title_left, 28.0),
                title_width,
                typing,
                appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                colors.window_active_text_fg,
            );
        } else {
            list_line(
                ui,
                header.left_top() + vec2(title_left, 28.0),
                title_width,
                &status,
                appearance::themed_font(ui.ctx(), appearance::STYLE_SMALL),
                colors.dialogs_text_fg,
            );
        }
        let menu = icon_button(
            ui,
            Rect::from_center_size(header.right_center() - vec2(24.0, 0.0), vec2(36.0, 36.0)),
            "chat-menu",
            Icon::More,
            colors.menu_icon_fg,
            true,
        );
        if menu.clicked() {
            self.chat_menu_open = !self.chat_menu_open;
        }
        let mut chat_menu_open = self.chat_menu_open;
        let mut chat_menu_confirmation = None;
        egui::Popup::menu(&menu)
            .open_bool(&mut chat_menu_open)
            .show(|ui| {
                if let Some(dialog) = selected_dialog.as_ref() {
                    chat_menu_confirmation = self.chat_menu_contents(ui, dialog);
                } else {
                    self.chat_menu_sync_item(ui);
                }
            });
        self.chat_menu_open = chat_menu_open;
        if let Some(confirmation) = chat_menu_confirmation {
            self.confirm_chat_action = Some(confirmation);
            self.confirm_chat_action_pending = true;
        }
        if self.peer.is_some() {
            let wallpaper = appearance::on_hover_text(
                appearance::icon_button_active(
                    ui,
                    Rect::from_center_size(
                        header.right_center() - vec2(147.0, 0.0),
                        vec2(36.0, 36.0),
                    ),
                    "chat-wallpaper",
                    Icon::Wallpaper,
                    self.wallpaper_pattern,
                ),
                if self.wallpaper_pattern {
                    "Plano de fundo: padrão"
                } else {
                    "Plano de fundo: sólido"
                },
            );
            let mut wallpaper_menu_open = self.wallpaper_menu_open;
            if wallpaper.clicked() {
                wallpaper_menu_open = !wallpaper_menu_open;
            }
            egui::Popup::menu(&wallpaper)
                .open_bool(&mut wallpaper_menu_open)
                .show(|ui| {
                    ui.label("Plano de fundo");
                    ui.separator();
                    if ui
                        .selectable_label(!self.wallpaper_pattern, "Sólido")
                        .clicked()
                    {
                        self.set_wallpaper_pattern(ui.ctx(), false);
                        ui.close();
                    }
                    for (index, name) in appearance::wallpaper_names().enumerate() {
                        let index = index as u8;
                        let selected = self.wallpaper_index == index
                            && (index > 0 || self.wallpaper_pattern);
                        if ui.selectable_label(selected, name).clicked() {
                            self.set_wallpaper_index(ui.ctx(), index);
                            ui.close();
                        }
                    }
                });
            self.wallpaper_menu_open = wallpaper_menu_open;

            let info = appearance::on_hover_text(
                icon_button(
                    ui,
                    Rect::from_center_size(
                        header.right_center() - vec2(102.0, 0.0),
                        vec2(36.0, 36.0),
                    ),
                    "chat-info",
                    Icon::InfoSidebar,
                    colors.menu_icon_fg,
                    true,
                ),
                if can_open_info {
                    "Informações (Ctrl+])"
                } else {
                    "Amplie a janela para abrir Informações"
                },
            );
            if info.clicked() {
                if can_open_info {
                    self.info_open = !self.info_open;
                } else {
                    self.notify("Amplie a janela para mostrar Informações.");
                }
            }
        }
        let search_open = self.search_open && self.connected && self.peer.is_some();
        if self.connected
            && self.peer.is_some()
            && appearance::on_hover_text(
                appearance::icon_button_active(
                    ui,
                    Rect::from_center_size(
                        header.right_center() - vec2(63.0, 0.0),
                        vec2(36.0, 36.0),
                    ),
                    "chat-search",
                    Icon::Search,
                    search_open,
                ),
                "Buscar na conversa",
            )
            .clicked()
        {
            self.search_open = !self.search_open;
            self.message_search_focus = self.search_open;
        }
        // Open, the search expands into a field over the title, with a cancel button.
        let expand = ui
            .ctx()
            .animate_bool(egui::Id::unique("chat-search-expand"), search_open);
        if expand > 0.0 {
            if expand < 1.0 {
                ui.ctx().request_repaint();
            }
            let left = header.left() + if show_back { 56.0 } else { 16.0 };
            let right = egui::emath::lerp(left..=header.right() - 130.0, expand);
            let field = Rect::from_min_max(pos2(left, header.top()), pos2(right, header.bottom()));
            ui.interact(
                field,
                ui.scope_id().with("chat-search-field"),
                egui::Sense::click(),
            );
            let painter = ui.painter().with_clip_rect(field);
            painter.rect_filled(field, 0, colors.window_bg);
            let pill = Rect::from_center_size(
                pos2(field.center().x, header.center().y),
                vec2(field.width(), metrics.search_height),
            );
            painter.rect_filled(pill, metrics.search_radius, colors.filter_input_inactive_bg);
            let edit_rect = Rect::from_min_max(
                pill.left_top() + vec2(12.0, 0.0),
                pill.right_bottom() - vec2(36.0, 0.0),
            );
            if edit_rect.width() > 1.0 {
                let edit = ui.place(
                    edit_rect,
                    egui::TextEdit::singleline(&mut self.message_query)
                        .id(ui.make_persistent_id("chat-search-query"))
                        .hint_text("Buscar na conversa")
                        .background_color(Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .align(Align2::LEFT_CENTER)
                        .desired_width(edit_rect.width())
                        .min_size(vec2(0.0, pill.height())),
                );
                if self.message_search_focus {
                    edit.request_focus();
                    self.message_search_focus = false;
                }
                if edit.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    && let Some(peer) = self.peer
                {
                    // Enter searches a new query and steps through an old one;
                    // Shift+Enter goes back, like tdesktop's field.
                    let shift = ui.input(|input| input.modifiers.shift);
                    let query = self.message_query.trim();
                    if !query.is_empty()
                        && self.search_submitted.as_deref() == Some(query)
                        && !self.search_results.is_empty()
                    {
                        self.goto_search_match(if shift { -1 } else { 1 }, ui.ctx());
                    } else if !query.is_empty() {
                        self.submit_message_search(peer);
                    }
                }
                if icon_button(
                    ui,
                    Rect::from_center_size(pos2(pill.right() - 18.0, pill.center().y), vec2(28.0, 28.0)),
                    "chat-search-cancel",
                    Icon::Close,
                    colors.menu_icon_fg,
                    true,
                )
                .on_hover_text("Cancelar")
                .clicked()
                {
                    self.search_open = false;
                    self.search_active = None;
                    self.search_submitted = None;
                }
            }
        }
        if self.live && !self.connected && ui.button("Conectar").clicked() {
            self.refresh();
        }
        self.pinned_bar(ui);
        self.scheduled_bar(ui);
        self.discussion_header_bar(ui);
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if self.peer.is_some() {
            let composer_height = crate::theme::current(ui.ctx()).metrics.composer_height;
            let composing_edit = self.composing.is_some_and(|(_, editing)| editing);
            let closed_edit_draft = self
                .peer
                .and_then(|peer| self.closed_edit_drafts.get(&peer));
            let (draft_text, link_open) = if composing_edit {
                (self.editing_draft.text.as_str(), self.editing_draft.link_open)
            } else if let Some(draft) = closed_edit_draft {
                (draft.text.as_str(), draft.link_open)
            } else {
                let draft = self.peer
                    .and_then(|peer| self.drafts.get(&peer))
                    ;
                (
                    draft.map_or("", |draft| draft.text.as_str()),
                    draft.is_some_and(|draft| draft.link_open),
                )
            };
            let draft_rows = draft_text.matches('\n').count().saturating_add(1).clamp(1, 6);
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            let voice_height = if self
                .voice
                .as_ref()
                .is_some_and(|voice| Some(voice.peer) == self.peer)
            {
                42.0
            } else {
                0.0
            };
            let preview_height = if self.composing.is_some() { 60.0 } else { 0.0 };
            let selecting = !self.selection.is_empty();
            let panel_height = if selecting {
                // The selection strip replaces the whole composer block at
                // top-bar height.
                crate::theme::current(ui.ctx()).metrics.top_bar_height
            } else {
                // The attachment box is a modal (SendFilesBox), so it takes
                // no space in the composer panel.
                composer_height.max(line_height * draft_rows as f32 + 12.0)
                    + 40.0
                    + voice_height
                    + preview_height
                    + if link_open { 32.0 } else { 0.0 }
            };
            egui::Panel::bottom("composer")
                .exact_size(panel_height)
                .frame(egui::Frame::new().fill(colors.window_bg).inner_margin(if selecting {
                    0
                } else {
                    6
                }))
                .show(ui, |ui| {
                    if selecting {
                        self.selection_bar(ui);
                    } else {
                        self.composer(ui);
                    }
                });
        }
        if self.history.is_empty() {
            #[cfg(target_os = "linux")]
            self.animate(ui.ctx(), 0..0);
            ui.label(if self.pending {
                "Carregando…"
            } else if self.peer.is_none() {
                "Selecione uma conversa."
            } else {
                "Esta conversa ainda não tem mensagens no cache."
            });
            return;
        }

        let dialog = self.dialogs.iter().find(|row| Some(row.id) == self.peer);
        let read_inbox = dialog.and_then(|row| row.read_inbox);
        let history_oldest_id = self.history.first().map(|row| row.id);
        let unread_history_is_complete = read_inbox.is_some_and(|boundary| {
            !self.more || history_oldest_id.is_some_and(|oldest_id| oldest_id <= boundary)
        });
        let has_unread = dialog.is_some_and(|row| row.unread > 0);
        let unread_index = if has_unread && unread_history_is_complete {
            read_inbox.and_then(|boundary| {
                self.history
                    .iter()
                    .position(|row| !row.outgoing && row.id > boundary)
            })
        } else {
            None
        };
        if has_unread && read_inbox.is_none() {
            ui.colored_label(
                colors.dialogs_text_fg,
                "Limite de leitura indisponível; não é possível localizar mensagens não lidas no cache.",
            );
        } else if has_unread && !unread_history_is_complete {
            ui.colored_label(
                colors.dialogs_text_fg,
                "Carregue mensagens anteriores para localizar a primeira mensagem não lida.",
            );
        } else if has_unread && unread_index.is_none() {
            ui.colored_label(
                colors.dialogs_text_fg,
                "O limite de leitura está carregado, mas não há mensagem recebida não lida no histórico.",
            );
        }
        let group = dialog.is_some_and(|row| row.kind == "group");
        let read_outbox = dialog.map_or(0, |row| row.read_outbox);
        let can_post = dialog.is_none_or(|row| row.can_post);
        let can_report = dialog.is_some_and(|row| channel_peer(row.id) || row.bot);
        let width = ((ui.available_width() - 32.0) * 0.74)
            .clamp(136.0, metrics.bubble_max_width)
            .floor();
        let scale = ui.ctx().pixels_per_point();
        let message_scale = self.message_text_size.scale(theme.typography.message);
        if self.layout_unread_index != unread_index {
            self.layout.clear();
            self.layout_unread_index = unread_index;
        }
        // The search highlight rides along with the bubble layout.
        let search = self.search_highlight_state();
        if self.layout_search != search {
            self.layout.clear();
            self.layout_search = search.clone();
        }
        let resize = self.layout_width != width
            || self.layout_scale != scale
            || self.layout_theme != Some(theme)
            || self.layout_message_text_size != self.message_text_size
            || self.layout_large_emoji != self.large_emoji;
        let resize_anchor = if resize && !self.layout.is_empty() && !self.at_bottom {
            let index = self
                .offsets
                .partition_point(|offset| *offset <= self.previous_top)
                .saturating_sub(1)
                .min(self.layout.len() - 1);
            let extent = self.offsets[index + 1] - self.offsets[index];
            let within = if extent > f32::EPSILON {
                (self.previous_top - self.offsets[index]) / extent
            } else {
                0.0
            };
            Some((index + self.prepend, within.clamp(0.0, 1.0)))
        } else {
            None
        };
        if resize || self.layout.is_empty() || self.prepend > 0 {
            self.layout_width = width;
            self.layout_scale = scale;
            self.layout_theme = Some(theme);
            self.layout_message_text_size = self.message_text_size;
            self.layout_large_emoji = self.large_emoji;
            let revealed = &self.revealed_spoilers;
            let full_rebuild = resize || self.layout.is_empty() || unread_index.is_some();
            let mut rebuild_end = if full_rebuild {
                self.history.len()
            } else {
                self.prepend.saturating_add(1).min(self.history.len())
            };
            if !full_rebuild && rebuild_end > 0 && rebuild_end < self.history.len() {
                let mut album_start = rebuild_end - 1;
                while album_start > 0 && rebuild_end - album_start <= 10 {
                    let row = &self.history[album_start];
                    let previous = &self.history[album_start - 1];
                    if matches!(row.kind.as_str(), "photo" | "video")
                        && row.peer_id == previous.peer_id
                        && row.grouped_id.as_deref().is_some_and(|grouped_id| {
                            !grouped_id.is_empty()
                                && previous.grouped_id.as_deref() == Some(grouped_id)
                        })
                        && matches!(previous.kind.as_str(), "photo" | "video")
                    {
                        album_start -= 1;
                    } else {
                        break;
                    }
                }
                rebuild_end = rebuild_end.max(album_end(&self.history, album_start));
            }
            let mut measured = Vec::with_capacity(rebuild_end);
            let mut index = 0;
            while index < rebuild_end {
                let row = &self.history[index];
                let mut end = album_end(&self.history, index);
                if let Some(unread_index) = unread_index
                    && index < unread_index
                    && unread_index < end
                {
                    end = unread_index;
                }
                if end > index + 1 {
                    let album = Bubble::measure_album(
                        ui,
                        &self.history,
                        index,
                        end,
                        width,
                        group,
                        false,
                        revealed,
                        theme,
                        message_scale,
                        self.large_emoji,
                        unread_index,
                        search.as_ref(),
                    );
                    measured.push(album.clone());
                    measured
                        .extend((index + 1..end).map(|_| album.hidden_after_album()));
                    index = end;
                } else {
                    measured.push(Bubble::measure(
                        ui,
                        &self.history,
                        index,
                        width,
                        group,
                        false,
                        revealed.contains(&(row.peer_id, row.id)),
                        theme,
                        message_scale,
                        self.large_emoji,
                        unread_index,
                        search.as_ref(),
                    ));
                    index += 1;
                }
            }
            if full_rebuild {
                self.layout = measured;
            } else {
                self.layout.splice(..rebuild_end, measured);
            }
            self.offsets.clear();
            self.offsets.push(0.0);
            for layout in &self.layout {
                self.offsets
                    .push(self.offsets.last().unwrap() + layout.extent());
            }
        }
        if self.more {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.pending, egui::Button::new("Mensagens anteriores"))
                    .clicked()
                {
                    self.page(self.history.first().map(|row| row.id));
                }
                if self.pending {
                    ui.spinner();
                }
            });
        }
        let total = *self.offsets.last().unwrap();
        let viewport_height = ui.available_height();
        let lift = (viewport_height - total).max(0.0);
        ui.add_space(lift);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(self.peer)
            .auto_shrink([false; 2]);
        let force_latest = std::mem::take(&mut self.force_latest);
        let scroll_target = self
            .scroll_to_message
            .take()
            .filter(|(peer, _)| Some(*peer) == self.peer);
        if let Some((_, id)) = scroll_target
            && let Ok(index) = self.history.binary_search_by_key(&id, |row| row.id)
        {
            let center = self.offsets[index] + self.layout[index].height * 0.5;
            scroll = scroll.vertical_scroll_offset((center - viewport_height * 0.5).max(0.0));
        } else if force_latest {
            scroll = scroll.vertical_scroll_offset((total - ui.available_height()).max(0.0));
        } else if let Some((index, fraction)) = resize_anchor {
            let from = self.offsets[index];
            let to = self.offsets[index + 1];
            scroll = scroll.vertical_scroll_offset(from + fraction * (to - from));
        } else if self.prepend > 0 {
            scroll = scroll.vertical_scroll_offset(self.previous_top + self.offsets[self.prepend]);
        }
        self.prepend = 0;
        let mut jump_to_reply = None;
        let mut open_comments = None;
        let mut retry_send = None;
        let mut first_visible_date = None;
        let previous_style = ui.style().clone();
        let style = ui.style_mut();
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_width = metrics.history_scrollbar_width;
        style.spacing.scroll.floating_width = metrics.history_scrollbar_idle_width;
        style.spacing.scroll.floating_allocated_width = 0.0;
        style.spacing.scroll.bar_inner_margin = 0.0;
        style.spacing.scroll.bar_outer_margin = 0.0;
        style.spacing.scroll.foreground_color = true;
        style.visuals.widgets.noninteractive.fg_stroke.color = colors.history_scroll_bar_bg;
        style.visuals.widgets.inactive.fg_stroke.color = colors.history_scroll_bar_bg;
        style.visuals.widgets.hovered.fg_stroke.color = colors.history_scroll_bar_bg;
        style.visuals.widgets.active.fg_stroke.color = colors.history_scroll_bar_bg;
        style.visuals.extreme_bg_color = colors.history_scroll_bg;
        scroll = scroll.scroll_bar_visibility(
            egui::containers::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
        );
        let scroll_output = scroll.show_viewport(ui, |ui, viewport| {
            self.previous_top = viewport.min.y;
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), total), egui::Sense::hover());
            let visible_rows = visible(&self.offsets, viewport.min.y, viewport.max.y);
            first_visible_date = visible_rows
                .clone()
                .filter(|index| !self.layout[*index].is_hidden())
                .filter_map(|index| self.history.get(index))
                .find_map(|row| {
                    crate::bubble::local_date(row.date).map(crate::rich_text::format_day_pill)
                });
            #[cfg(target_os = "linux")]
            {
                let mut animation_end = visible_rows.end;
                for index in visible_rows.clone() {
                    animation_end = animation_end.max(album_end(&self.history, index));
                }
                self.animate(ui.ctx(), visible_rows.start..animation_end);
            }
            let mut interaction_targets = Vec::new();
            for layout_index in visible_rows {
                // Group tails carry the sender's avatar (tdesktop). The flag is
                // laid out in `bubble::measure`; feed the photo through the
                // shared avatar cache and fall back to the peer-coloured
                // initials the bubble paints while it loads (or on rows from
                // disk, which carry no `sender_photo`).
                let avatar_key = if self.layout[layout_index].avatar {
                    self.history[layout_index].sender_id.zip(
                        self.history[layout_index]
                            .sender_photo
                            .as_deref()
                            .and_then(|photo| photo.parse::<i64>().ok()),
                    )
                } else {
                    None
                };
                if let Some((sender, photo)) = avatar_key {
                    self.request_avatar_photo(sender, photo);
                }
                let sender_avatar = avatar_key
                    .and_then(|key| self.avatars.get(&key))
                    .and_then(|cached| cached.as_ref());
                let bubble = &self.layout[layout_index];
                if bubble.is_hidden() {
                    continue;
                }
                let grouped_end = album_end(&self.history, layout_index);
                let row = &self.history[layout_index];
                #[cfg(target_os = "linux")]
                let audio = self.audio_display(row);
                #[cfg(not(target_os = "linux"))]
                let audio = crate::bubble::AudioDisplay::default();
                let mut album_images = if grouped_end > layout_index + 1 {
                    self.history[layout_index..grouped_end]
                        .iter()
                        .map(|row| self.pictures.get(&self.request, row).cloned())
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                #[cfg(target_os = "linux")]
                if grouped_end > layout_index + 1 {
                    for (row, image) in self.history[layout_index..grouped_end]
                        .iter()
                        .zip(&mut album_images)
                    {
                        *image = self
                            .playing
                            .as_ref()
                            .filter(|(key, _)| *key == (row.peer_id, row.id))
                            .and_then(|(_, player)| player.texture.as_ref().cloned())
                            .or_else(|| image.take());
                    }
                }
                let reply_image = row
                    .reply_to_id
                    .and_then(|id| self.history.binary_search_by_key(&id, |item| item.id).ok())
                    .and_then(|index| self.pictures.get(&self.request, &self.history[index]).cloned());
                let image = if grouped_end > layout_index + 1 {
                    album_images.first().and_then(Option::as_ref)
                } else {
                    let image = (bubble.media > 0.0)
                        .then(|| self.pictures.get(&self.request, row))
                        .flatten();
                    #[cfg(target_os = "linux")]
                    let image = self
                        .playing
                        .as_ref()
                        .filter(|(key, _)| *key == (row.peer_id, row.id))
                        .and_then(|(_, player)| player.texture.as_ref())
                        .or(image);
                    image
                };
                let output = bubble.paint(
                    ui,
                    rect,
                    rect.top() + self.offsets[layout_index],
                    row,
                    image,
                    sender_avatar,
                    read_outbox,
                    0.0,
                    theme,
                    audio,
                    reply_image.as_ref(),
                    (grouped_end > layout_index + 1)
                        .then_some((&self.history[layout_index..grouped_end], &album_images)),
                    !self.selection.is_empty(),
                    self.selection.contains(&row.id),
                );
                let mut targets = if grouped_end > layout_index + 1 {
                    let caption_index = bubble
                        .album_caption_index()
                        .unwrap_or(layout_index);
                    output
                        .media_cells
                        .iter()
                        .enumerate()
                        .map(|(offset, (cell, _))| {
                            let target_index = layout_index + offset;
                            let mut target = output.clone();
                            target.bounds = *cell;
                            target.media_rect = Some(*cell);
                            target.media_cells.clear();
                            if target_index != layout_index {
                                target.reply_rect = None;
                                target.reactions.clear();
                                target.buttons.clear();
                                // The checkbox marks the album's lead message.
                                target.selection_checkbox = None;
                            }
                            if target_index != caption_index {
                                target.body_rect = None;
                                target.links.clear();
                            }
                            (target_index, target)
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![(layout_index, output)]
                };
                #[cfg(target_os = "linux")]
                for (target_index, target) in &mut targets {
                    let target_row = &self.history[*target_index];
                    // The GIF overlay only reserves space while it has something to do.
                    let gif = target_row.kind == "gif"
                        && (!self.autoplay
                            || self.playing.as_ref().is_some_and(|(playing, _)| {
                                *playing == (target_row.peer_id, target_row.id)
                            }));
                    if (target_row.kind != "video" || !target_row.playable) && !gif {
                        continue;
                    }
                    let Some(media_rect) = target.media_rect else {
                        continue;
                    };
                    target.video_controls_rect = Some(if gif {
                        gif_toggle_rect(media_rect)
                    } else {
                        video_controls_rect(media_rect)
                    });
                }
                let has_spoiler = bubble.has_spoiler;
                interaction_targets.extend(
                    targets.into_iter().map(|(index, output)| (index, output, has_spoiler)),
                );
            }
            #[cfg(target_os = "linux")]
            let mut audio_actions = Vec::new();
            let mut cancel_document_download = false;
            'targets: for (index, output, has_spoiler) in interaction_targets {
                let row = &self.history[index];
                let bounds = output.bounds;
                let key = (row.peer_id, row.id);
                if row.kind == "service" {
                    continue;
                }
                let downloading_document = self
                    .document_download
                    .as_ref()
                    .is_some_and(|(active, _)| *active == key);
                if let Some(progress) = self.download_progress.get(&key)
                    && let Some(media_rect) =
                        output.media_rect.or(downloading_document.then_some(bounds))
                {
                    if draw_download_progress(
                        ui,
                        media_rect,
                        progress.received,
                        u64::try_from(row.file_size).ok().filter(|total| *total > 0),
                        downloading_document,
                    ) {
                        cancel_document_download = true;
                    }
                }
                let bubble_response = self.selection.is_empty().then(|| {
                    ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click())
                });
                if self
                    .reply_highlight
                    .is_some_and(|(highlighted, expires)| {
                        highlighted == key && expires > Instant::now()
                    })
                {
                    ui.painter().rect_filled(
                        bounds,
                        10,
                        colors.window_active_text_fg.gamma_multiply(0.12),
                    );
                    ui.painter().rect_stroke(
                        bounds,
                        10,
                        egui::Stroke::new(1.5, colors.window_active_text_fg.gamma_multiply(0.75)),
                        egui::StrokeKind::Inside,
                    );
                }
                if let (Some(reply_rect), Some(reply_id)) = (output.reply_rect, row.reply_to_id)
                    && appearance::on_hover_text(
                        ui.interact(
                            reply_rect,
                            ui.scope_id().with((key, "reply")),
                            egui::Sense::click(),
                        ),
                        "Ir para a mensagem respondida",
                    )
                        .clicked()
                {
                    if let Ok(target) = self.history.binary_search_by_key(&reply_id, |item| item.id)
                    {
                        ui.scroll_to_rect(
                            Rect::from_min_size(
                                pos2(rect.left(), rect.top() + self.offsets[target]),
                                vec2(rect.width(), self.layout[target].height),
                            ),
                            Some(egui::Align::Center),
                        );
                        self.reply_highlight = Some((
                            (self.history[target].peer_id, self.history[target].id),
                            Instant::now() + REPLY_JUMP_HIGHLIGHT_FOR,
                        ));
                        ui.ctx().request_repaint();
                        ui.ctx().request_repaint_after(REPLY_JUMP_HIGHLIGHT_FOR);
                    } else {
                        jump_to_reply = Some((key.0, reply_id));
                    }
                }
                if let Some(comments_chip) = output.comments_chip
                    && appearance::on_hover_text(
                        ui.interact(
                            comments_chip,
                            ui.scope_id().with((key, "comments")),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand),
                        "Abrir comentários",
                    )
                        .clicked()
                {
                    open_comments = Some(key);
                }
                if let Some(retry_rect) = output.retry_rect
                    && appearance::on_hover_text(
                        ui.interact(
                            retry_rect,
                            ui.scope_id().with((key, "send_retry")),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand),
                        "Não foi possível enviar. Clique para tentar de novo",
                    )
                        .clicked()
                {
                    retry_send = Some(key.0);
                }
                if has_spoiler
                    && !self.revealed_spoilers.contains(&key)
                    && output.body_rect.is_some_and(|body| {
                        ui.interact(
                            body,
                            ui.scope_id().with((key, "spoiler")),
                            egui::Sense::click(),
                        )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                    })
                {
                    self.revealed_spoilers.insert(key);
                    self.layout.clear();
                    break 'targets;
                }
                for (button, code) in &output.copy_code {
                    if appearance::on_hover_text(
                        ui.interact(*button, ui.scope_id().with((key, "copy_code")), egui::Sense::click()),
                        "Copiar código",
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(code.clone());
                    }
                }
                for (link_index, (link_rect, url)) in output.links.iter().enumerate() {
                    if ui
                        .interact(
                            *link_rect,
                            ui.scope_id().with((key, "link", link_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                for (reaction_index, (reaction_rect, emoji)) in output.reactions.iter().enumerate()
                {
                    if ui
                        .interact(
                            *reaction_rect,
                            ui.scope_id().with((key, "reaction", reaction_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                        && self.connected
                    {
                        let selected = row
                            .reactions
                            .iter()
                            .any(|reaction| reaction.mine && reaction.emoji == *emoji);
                        let _ = self.request.send(Request::React {
                            peer: key.0,
                            id: key.1,
                            emoji: if selected {
                                String::new()
                            } else {
                                emoji.clone()
                            },
                        });
                    }
                }
                for (button_index, (button_rect, button)) in output.buttons.iter().enumerate() {
                    if !ui
                        .interact(
                            *button_rect,
                            ui.scope_id().with((key, "inline-button", button_index)),
                            egui::Sense::click(),
                        )
                        .clicked()
                    {
                        continue;
                    }
                    match button.kind.as_str() {
                        "url"
                            if button.value.starts_with("https://")
                            || button.value.starts_with("http://") =>
                        {
                            ui.ctx()
                                .open_url(egui::OpenUrl::new_tab(button.value.clone()));
                        }
                        "copy" => ui.ctx().copy_text(button.value.clone()),
                        "callback" if self.connected => {
                            let _ = self.request.send(Request::PressButton {
                                peer: key.0,
                                id: key.1,
                                data: button.value.clone(),
                            });
                        }
                        _ => {}
                    }
                }
                if let Some(options) = &output.poll_vote
                    && self.connected
                    && self.selection.is_empty()
                {
                    let _ = self.request.send(Request::PollVote {
                        peer: key.0,
                        id: key.1,
                        options: options.clone(),
                    });
                }
                #[cfg(target_os = "linux")]
                if row.kind == "gif" && let Some(rect) = output.video_controls_rect {
                    let playing = self.playing.as_ref().filter(|(playing, _)| *playing == key);
                    // Shown while playing (pause/play) or when autoplay is off (play).
                    let playing_key = playing.is_some();
                    let paused = match playing {
                        Some((_, player)) => Some(player.is_paused()),
                        None => (!self.autoplay).then_some(true),
                    };
                    if let Some(paused) = paused
                        && overlay_button(
                            ui,
                            rect,
                            ui.scope_id().with((key, "gif-toggle")),
                            if paused { Icon::Play } else { Icon::Pause },
                            colors.window_fg,
                            colors.dialogs_bg_over,
                            if paused { "Reproduzir" } else { "Pausar" },
                        )
                    {
                        if playing_key {
                            if let Some((_, player)) = &mut self.playing {
                                player.toggle();
                            }
                        } else {
                            self.manual_clip = Some(key);
                        }
                    }
                }
                let response = ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click());
                #[cfg(target_os = "linux")]
                if row.kind == "video"
                    && row.playable
                    && let Some(media_rect) = output.media_rect
                {
                    let playback = self
                        .playing
                        .as_mut()
                        .filter(|(playing, _)| *playing == key)
                        .map(|(_, playback)| playback);
                    if let Some(action) = draw_video_controls(
                        ui,
                        media_rect,
                        key,
                        row.duration,
                        playback,
                        &mut self.video_speed,
                        &mut self.video_muted,
                        &mut self.video_volume,
                    ) {
                        match action {
                            VideoAction::Start => self.manual_clip = Some(key),
                            VideoAction::Fullscreen => {
                                self.video_fullscreen =
                                    (self.video_fullscreen != Some(key)).then_some(key);
                            }
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                if matches!(row.kind.as_str(), "voice" | "audio") && row.playable {
                    let (toggle, seek, speed) =
                        draw_audio_controls(ui, key, &output, self.audio_speed);
                    if let Some(speed) = speed {
                        self.audio_speed = speed;
                        if let Some((playing, player)) = &mut self.audio_playing
                            && *playing == key
                        {
                            player.set_rate(speed);
                        }
                    }
                    if toggle || seek.is_some() {
                        audio_actions.push((key, toggle, seek));
                    }
                }
                let checkbox_click = output
                    .selection_checkbox
                    .is_some_and(|checkbox| {
                        ui.interact(
                            checkbox,
                            ui.scope_id().with((key, "select-box")),
                            egui::Sense::click(),
                        )
                        .clicked()
                    });
                if !self.selection.is_empty() {
                    if self.selection.contains(&row.id) {
                        ui.painter().rect_filled(bounds, 10, colors.msg_select_overlay);
                    }
                    if checkbox_click {
                        // Checkbox clicks always toggle; they set the range
                        // anchor like a plain click on the bubble.
                        if !self.selection.remove(&row.id) {
                            self.selection.insert(row.id);
                        }
                        self.selection_anchor = Some(row.id);
                        continue;
                    }
                    if response.clicked() {
                        let shift = ui.input(|input| input.modifiers.shift);
                        if shift && let Some(anchor) = self.selection_anchor {
                            self.select_range(anchor, row.id);
                        } else {
                            if !self.selection.remove(&row.id) {
                                self.selection.insert(row.id);
                            }
                            self.selection_anchor = Some(row.id);
                        }
                    }
                    continue;
                }
                let response = bubble_response.unwrap_or_else(|| {
                    ui.interact(bounds, ui.scope_id().with(key), egui::Sense::click())
                });
                if row.kind == "document"
                    && self.connected
                    && self.selection.is_empty()
                    && self.document_download.is_none()
                    && response.clicked()
                    && output.comments_chip.is_none_or(|chip| {
                        !ui.input(|input| {
                            input
                                .pointer
                                .interact_pos()
                                .is_some_and(|pointer| chip.contains(pointer))
                        })
                    })
                {
                    let cancel = Arc::default();
                    if self
                        .request
                        .send(Request::DownloadDocument(key, Arc::clone(&cancel)))
                        .is_ok()
                    {
                        self.download_progress.insert(key, DownloadProgress { received: 0 });
                        self.document_download = Some((key, cancel));
                    }
                }
                if self.selection.is_empty()
                    && viewable_media(row)
                    && response.clicked()
                        && output.media_rect.is_some_and(|media_rect| {
                            ui.input(|input| {
                                input
                                    .pointer
                                    .interact_pos()
                                    .is_some_and(|pointer| {
                                        media_rect.contains(pointer)
                                            && !output
                                                .video_controls_rect
                                                .is_some_and(|controls| controls.contains(pointer))
                                            && !output
                                                .comments_chip
                                                .is_some_and(|chip| chip.contains(pointer))
                                    })
                            })
                        })
                {
                    self.media_viewer = Some(key);
                }
                if self.connected
                    || self.message_context_menu_fixture
                    || self.reaction_picker_fixture
                {
                    let preview_context_menu = row.id == 12
                        && (self.message_context_menu_fixture || self.reaction_picker_fixture);
                    // Channels and supergroups only ever delete for everyone.
                    let channel = channel_peer(row.peer_id);
                    let options = photo_menu::Options {
                        reply: can_post,
                        // Plain text messages and captions of own media; the
                        // edit path re-parses markup, so formatted text is
                        // left out for now.
                        edit: row.outgoing
                            && row.entities.is_empty()
                            && (row.kind == "text" || editable_caption(row)),
                        pin: true,
                        pinned: self.message_pinned(row),
                        export: image_message(row) && row.playable && !self.exporting_photo,
                        copy_image: image_message(row) && row.playable,
                        link: channel,
                        open_url: row.web.as_ref().is_some_and(|web| {
                            web.url.starts_with("https://") || web.url.starts_with("http://")
                        }),
                        forward: true,
                        report: !row.outgoing && can_report,
                        select: true,
                        copy_text: !row.text.is_empty(),
                        copy_label: "Copiar texto",
                        copy_formatted: !row.text.is_empty() && round_trips_markdown(row),
                        delete: !channel,
                        delete_everyone: if channel {
                            row.outgoing || can_post
                        } else {
                            row.outgoing
                        },
                        expand_reactions: self.reaction_picker_fixture,
                        reactions: self
                            .photo_reactions
                            .get(&row.peer_id)
                            .map_or(&[], Vec::as_slice),
                        mine: &row.reactions,
                    };
                    if let Some(action) = photo_menu::show(&response, options, preview_context_menu) {
                        if self.connected {
                            self.photo_action(index, action, ui.ctx());
                        }
                    }
                    if response.secondary_clicked() && self.connected {
                        self.load_photo_reactions(key.0);
                    }
                    continue;
                }
                let web_url = row
                    .web
                    .as_ref()
                    .map(|web| web.url.as_str())
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
                response.context_menu(|ui| {
                    if ui.button("Selecionar").clicked() {
                        self.selection.insert(row.id);
                        self.selection_anchor = Some(row.id);
                        ui.close();
                    }
                    if !row.text.is_empty() && ui.button("Copiar texto").clicked() {
                        ui.ctx()
                            .copy_text(chats::mask_spoilers(&row.text, &row.entities).into_owned());
                        ui.close();
                    }
                    if let Some(url) = web_url
                        && ui.button("Abrir link").clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        ui.close();
                    }
                });
            }
            #[cfg(target_os = "linux")]
            for (key, toggle, seek) in audio_actions {
                if toggle {
                    self.toggle_audio(key, ui.ctx());
                }
                if let Some(fraction) = seek {
                    self.seek_audio(key, fraction, ui.ctx());
                }
            }
            if cancel_document_download && let Some((_, cancel)) = self.document_download.take() {
                cancel_document(&cancel);
            }

        });
        ui.set_style(previous_style);
        #[cfg(target_os = "linux")]
        {
            let fullscreen = self
                .playing
                .as_ref()
                .filter(|(key, _)| self.video_fullscreen == Some(*key))
                .and_then(|(_, player)| player.texture.clone());
            if let Some(texture) = fullscreen {
                let fill = crate::theme::current(ui.ctx()).colors.history_scroll_bg;
                // An immediate viewport: it closes as soon as it stops being shown.
                let close = ui
                    .ctx()
                    .show_viewport_immediate(
                        egui::ViewportId(egui::Id::unique("oxigram-video-fullscreen")),
                        egui::ViewportBuilder::default()
                            .with_fullscreen(true)
                            .with_decorations(false),
                        |ui, _| {
                            let close = ui.input(|input| input.key_pressed(egui::Key::Escape));
                            egui::CentralPanel::default()
                                .frame(egui::Frame::NONE.fill(fill))
                                .show(ui, |ui| {
                                    let area = ui.max_rect();
                                    let size = texture.size_vec2();
                                    let scale = (area.width() / size.x).min(area.height() / size.y);
                                    let shown = size * scale;
                                    egui::Image::new((texture.id(), shown)).paint_at(
                                        ui,
                                        Rect::from_center_size(area.center(), shown),
                                    );
                                });
                            close
                        },
                    )
                ;
                if close {
                    self.video_fullscreen = None;
                }
            }
        }
        if let Some(label) = first_visible_date {
            let history_rect = scroll_output.inner_rect;
            let painter = ui
                .ctx()
                .layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::NULL.with(("history-date-pill", self.peer)),
                ))
                .with_clip_rect(history_rect);
            crate::bubble::paint_date_pill(
                &painter,
                history_rect.center().x,
                history_rect.top() + 16.0,
                &label,
                theme,
            );
        }
        let max_scroll = (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
        self.at_bottom = scroll_output.state.clamped_offset().y >= max_scroll - 1.0;
        self.jump_to_latest_control(ui.ctx(), scroll_output.inner_rect);
        self.mention_button(ui.ctx(), scroll_output.inner_rect);
        self.start_fixture_arrivals(ui.ctx());
        if let Some((peer, id)) = jump_to_reply {
            self.navigate_to_message(peer, id, ui.ctx());
        }
        if let Some(key) = open_comments {
            self.open_comments(key, ui.ctx());
        }
        if let Some(peer) = retry_send {
            self.retry_failed_send(peer);
        }
    }
}

fn visible(offsets: &[f32], top: f32, bottom: f32) -> std::ops::Range<usize> {
    let last = offsets.len() - 1;
    let start = offsets
        .partition_point(|offset| *offset <= top)
        .saturating_sub(1)
        .min(last);
    let end = offsets.partition_point(|offset| *offset < bottom).min(last);
    start..end
}

fn draw_qr_path(ui: &mut Ui, side: f32, path: &str, size: i32) {
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - side) * 0.5).max(0.0));
        let (rect, _) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, 4.0, Color32::WHITE);
        painter.rect_stroke(
            rect,
            4.0,
            egui::Stroke::new(1.0, Color32::from_gray(190)),
            egui::StrokeKind::Inside,
        );
        if size <= 0 {
            return;
        }
        let cell = side / size as f32;
        for command in path.split('z').filter(|command| !command.is_empty()) {
            let Some(command) = command.strip_prefix('M') else {
                continue;
            };
            let Some((x, y)) = command.split_once(' ') else {
                continue;
            };
            let Some((y, _)) = y.split_once("h1v1h-1") else {
                continue;
            };
            let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) else {
                continue;
            };
            if x < 0 || y < 0 || x >= size || y >= size {
                continue;
            }
            let module = Rect::from_min_size(
                rect.min + vec2(x as f32 * cell, y as f32 * cell),
                vec2(cell + 0.02, cell + 0.02),
            );
            painter.rect_filled(module, 0.0, Color32::from_rgb(20, 31, 43));
        }
    });
}

fn draw_qr_placeholder(ui: &mut Ui, side: f32) {
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - side) * 0.5).max(0.0));
        let (rect, _) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, 4.0, Color32::WHITE);
        painter.rect_stroke(
            rect,
            4.0,
            egui::Stroke::new(1.0, Color32::from_gray(190)),
            egui::StrokeKind::Inside,
        );
        let cell = side / 15.0;
        for y in 1..14 {
            for x in 1..14 {
                if (x * 7 + y * 11 + x * y) % 4 == 0 {
                    painter.rect_filled(
                        Rect::from_min_size(
                            rect.min + vec2(x as f32 * cell, y as f32 * cell),
                            vec2(cell - 1.0, cell - 1.0),
                        ),
                        0.0,
                        Color32::from_gray(135),
                    );
                }
            }
        }
        let label = Rect::from_center_size(rect.center(), vec2(side * 0.62, 52.0));
        painter.rect_filled(label, 4.0, Color32::WHITE);
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "DEMO",
            FontId::proportional(25.0),
            Color32::from_rgb(174, 68, 63),
        );
    });
}

impl CacheChat {
    fn open_qr_login(&mut self) {
        if self.phone_login_fixture
            || self.login_request_pending
            || self.phone_login_stage != Some(PhoneLoginStage::EnterPhone)
        {
            return;
        }
        self.qr_login_visible = true;
        self.phone_login_stage = None;
        self.qr_login_path = None;
        self.qr_login_expires = None;
        self.qr_login_error = None;
        self.request_qr_login();
    }

    fn request_qr_login(&mut self) {
        if self.phone_login_fixture || self.login_request_pending || !self.qr_login_visible {
            return;
        }
        self.qr_login_error = None;
        self.qr_login_next_poll = None;
        self.login_request_pending = true;
        if self.request.send(Request::QrLogin).is_err() {
            self.login_request_pending = false;
            self.qr_login_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn return_to_phone_from_qr(&mut self) {
        if self.phone_login_fixture {
            self.qr_login_visible = false;
            self.qr_login_path = None;
            self.qr_login_expires = None;
            self.qr_login_next_poll = None;
            self.qr_login_error = None;
            self.phone_login_stage = Some(PhoneLoginStage::EnterPhone);
            return;
        }
        if self.login_request_pending || !self.qr_login_visible {
            return;
        }
        self.qr_login_next_poll = None;
        self.login_request_pending = true;
        if self
            .request
            .send(Request::BackToPhone(PhoneLoginStage::EnterPhone))
            .is_err()
        {
            self.login_request_pending = false;
            self.qr_login_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn tick_qr_login(&mut self, ctx: &egui::Context) {
        if self.phone_login_fixture || !self.qr_login_visible {
            return;
        }
        if self
            .qr_login_next_poll
            .is_some_and(|next| next <= Instant::now())
        {
            self.request_qr_login();
        } else if self.qr_login_expires.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        } else if let Some(next) = self.qr_login_next_poll {
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
        }
    }

    fn request_phone_code(&mut self) {
        if self.phone_login_fixture
            || self.login_request_pending
            || self.phone_login_stage != Some(PhoneLoginStage::EnterPhone)
        {
            return;
        }
        let input = self.phone_number.trim();
        let digits = crate::countries::digits(input);
        if !(5..=15).contains(&digits.len()) {
            self.phone_error = Some("Enter a phone number with 5 to 15 digits.".into());
            return;
        }
        let phone = if input.starts_with('+') {
            format!("+{digits}")
        } else {
            let Some(country) = crate::countries::by_iso(&self.phone_country_iso)
                .or_else(|| crate::countries::by_iso("US"))
            else {
                self.phone_error = Some("Choose a country first.".into());
                return;
            };
            format!("+{}{}", country.dial, digits)
        };

        self.phone_error = None;
        self.phone_sent = None;
        self.login_request_pending = true;
        if self.request.send(Request::RequestCode(phone)).is_err() {
            self.login_request_pending = false;
            self.phone_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn submit_login_code(&mut self) {
        if self.phone_login_fixture
            || self.login_request_pending
            || self.phone_login_stage != Some(PhoneLoginStage::EnterCode)
        {
            return;
        }
        let code = self.phone_code.trim();
        if code.is_empty() {
            self.phone_error = Some("Enter the login code.".into());
            return;
        }
        if let Some(length) = self.phone_code_length
            && (code.len() != length || !code.bytes().all(|byte| byte.is_ascii_digit()))
        {
            self.phone_error = Some(format!("Enter the {length}-digit login code."));
            return;
        }

        self.phone_error = None;
        self.login_request_pending = true;
        if self
            .request
            .send(Request::SubmitLoginCode(code.to_owned()))
            .is_err()
        {
            self.login_request_pending = false;
            self.phone_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn submit_login_password(&mut self) {
        if self.phone_login_fixture
            || self.login_request_pending
            || self.phone_login_stage != Some(PhoneLoginStage::EnterPassword)
        {
            return;
        }
        if self.phone_password.trim().is_empty() {
            self.phone_error = Some("Enter your two-step verification password.".into());
            return;
        }

        self.phone_error = None;
        self.login_request_pending = true;
        if self
            .request
            .send(Request::SubmitLoginPassword(self.phone_password.clone()))
            .is_err()
        {
            self.login_request_pending = false;
            self.phone_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn return_to_phone_entry(&mut self) {
        if self.phone_login_fixture || self.login_request_pending {
            return;
        }
        let Some(stage @ (PhoneLoginStage::EnterCode | PhoneLoginStage::EnterPassword)) =
            self.phone_login_stage
        else {
            return;
        };
        self.phone_error = None;
        self.login_request_pending = true;
        if self.request.send(Request::BackToPhone(stage)).is_err() {
            self.login_request_pending = false;
            self.phone_error = Some("The sign-in service is unavailable.".into());
        }
    }

    fn phone_login_screen(&mut self, ui: &mut Ui) {
        match self.phone_login_stage {
            Some(PhoneLoginStage::EnterCode) => {
                self.login_code_screen(ui);
                return;
            }
            Some(PhoneLoginStage::EnterPassword) => {
                self.login_password_screen(ui);
                return;
            }
            _ => self.phone_entry_screen(ui),
        }
    }

    fn phone_entry_screen(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let available = ui.available_size();
        let card_width = available.x.min(440.0).max(300.0);
        let top_space = ((available.y - 540.0) * 0.5).max(20.0);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(top_space);
                    egui::Frame::new()
                        .fill(theme.colors.filter_input_inactive_bg)
                        .stroke(egui::Stroke::new(1.0, theme.colors.border))
                        .corner_radius(18)
                        .inner_margin(egui::Margin::same(30))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 60.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("✈")
                                        .size(40.0)
                                        .color(theme.colors.window_active_text_fg),
                                );
                                ui.add_space(5.0);
                                ui.heading("Telegram");
                                ui.add_space(3.0);
                                ui.label(
                                    egui::RichText::new("Sign in with your phone number")
                                        .color(theme.colors.dialogs_text_fg),
                                );
                                if self.phone_login_fixture {
                                    ui.add_space(12.0);
                                    ui.label(
                                        egui::RichText::new("PREVIEW · SYNTHETIC SAMPLE ONLY")
                                            .small()
                                            .strong()
                                            .color(theme.colors.window_active_text_fg),
                                    );
                                }
                                ui.add_space(28.0);

                                ui.with_layout(
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new("Country")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        let country = crate::countries::by_iso(
                                            &self.phone_country_iso,
                                        )
                                        .or_else(|| crate::countries::by_iso("US"));
                                        let selected_country = country.map_or_else(
                                            || "Choose a country".to_owned(),
                                            |country| {
                                                format!(
                                                    "{}  {}  (+{})",
                                                    country.iso,
                                                    country.name,
                                                    country.dial
                                                )
                                            },
                                        );
                                        let mut picked_country = None;
                                        egui::ComboBox::from_id_salt("phone-login-country")
                                            .selected_text(selected_country)
                                            .width(ui.available_width())
                                            .show_ui(ui, |ui| {
                                                ui.add_sized(
                                                    vec2(ui.available_width(), 34.0),
                                                    egui::TextEdit::singleline(
                                                        &mut self.phone_country_search,
                                                    )
                                                    .hint_text("Search countries"),
                                                );
                                                let countries = crate::countries::search(
                                                    &self.phone_country_search,
                                                    |country| country.name.to_owned(),
                                                );
                                                egui::ScrollArea::vertical()
                                                    .max_height(220.0)
                                                    .show(ui, |ui| {
                                                        for country in countries {
                                                            let label = format!(
                                                                "{}  {}  (+{})",
                                                                country.iso,
                                                                country.name,
                                                                country.dial
                                                            );
                                                            if ui
                                                                .selectable_label(
                                                                    self.phone_country_iso
                                                                        == country.iso,
                                                                    label,
                                                                )
                                                                .clicked()
                                                            {
                                                                picked_country =
                                                                    Some(country.iso.to_owned());
                                                                ui.close();
                                                            }
                                                        }
                                                    });
                                            });
                                        if let Some(iso) = picked_country {
                                            self.phone_country_iso = iso;
                                            self.phone_country_search.clear();
                                            if let Some(country) = crate::countries::by_iso(
                                                &self.phone_country_iso,
                                            ) {
                                                self.phone_number = crate::countries::format(
                                                    country,
                                                    &crate::countries::digits(&self.phone_number),
                                                );
                                            }
                                            self.phone_error = None;
                                        }

                                        ui.add_space(16.0);
                                        ui.label(
                                            egui::RichText::new("Phone number")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        let country = crate::countries::by_iso(
                                            &self.phone_country_iso,
                                        )
                                        .or_else(|| crate::countries::by_iso("US"));
                                        let phone_edit = ui.add_sized(
                                            vec2(ui.available_width(), 46.0),
                                            egui::TextEdit::singleline(&mut self.phone_number)
                                                .hint_text("Phone number")
                                                .font(FontId::proportional(18.0)),
                                        );
                                        if phone_edit.changed() {
                                            if self.phone_number.trim_start().starts_with('+') {
                                                if let Some((country, rest)) =
                                                    crate::countries::split(&self.phone_number)
                                                {
                                                    self.phone_country_iso =
                                                        country.iso.to_owned();
                                                    self.phone_number =
                                                        crate::countries::format(country, &rest);
                                                } else {
                                                    self.phone_number = format!(
                                                        "+{}",
                                                        crate::countries::digits(
                                                            &self.phone_number
                                                        )
                                                    );
                                                }
                                            } else if let Some(country) = country {
                                                self.phone_number = crate::countries::format(
                                                    country,
                                                    &crate::countries::digits(&self.phone_number),
                                                );
                                            } else {
                                                self.phone_number = crate::countries::digits(
                                                    &self.phone_number,
                                                );
                                            }
                                            self.phone_error = None;
                                        }

                                        ui.add_space(8.0);
                                        ui.label(
                                            egui::RichText::new(
                                                "We’ll send a login code to this number.",
                                            )
                                            .small()
                                            .color(theme.colors.dialogs_text_fg),
                                        );
                                        if let Some(error) = &self.phone_error {
                                            ui.add_space(8.0);
                                            ui.colored_label(theme.colors.attention_button_fg, error);
                                        }
                                        if self.phone_login_stage
                                            == Some(PhoneLoginStage::NeedsKeys)
                                        {
                                            ui.add_space(8.0);
                                            ui.colored_label(
                                                theme.colors.attention_button_fg,
                                                "API keys are not configured for this profile.",
                                            );
                                        }
                                        if self.login_request_pending {
                                            ui.add_space(12.0);
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label("Requesting login code…");
                                            });
                                        }
                                        ui.add_space(22.0);
                                        let can_request = !self.phone_login_fixture
                                            && self.phone_login_stage
                                                == Some(PhoneLoginStage::EnterPhone)
                                            && !self.login_request_pending
                                            && !self.phone_number.is_empty();
                                        let next = ui.add_enabled(
                                            can_request,
                                            egui::Button::new("Next")
                                                .fill(theme.colors.active_button_bg)
                                                .min_size(vec2(ui.available_width(), 46.0)),
                                        );
                                        if next.clicked() {
                                            self.request_phone_code();
                                        }
                                        ui.add_space(10.0);
                                        ui.label(
                                            egui::RichText::new("or")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        ui.add_space(6.0);
                                        let can_start_qr = !self.phone_login_fixture
                                            && !self.login_request_pending
                                            && self.phone_login_stage
                                                == Some(PhoneLoginStage::EnterPhone);
                                        let qr = ui.add_enabled(
                                            can_start_qr,
                                            egui::Button::new("Sign in with QR code")
                                                .min_size(vec2(ui.available_width(), 40.0)),
                                        );
                                        if qr.clicked() {
                                            self.open_qr_login();
                                        }
                                        if self.phone_login_fixture {
                                            ui.add_space(12.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    "This preview is inert. No login request will be sent.",
                                                )
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                            );
                                        }
                                    },
                                );
                            });
                        });
                });
            });
    }

    fn qr_login_screen(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let available = ui.available_size();
        let card_width = available.x.min(480.0).max(320.0);
        let top_space = ((available.y - 700.0) * 0.5).max(12.0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let remaining = self.qr_login_expires.map(|expires| expires - now);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(top_space);
                    egui::Frame::new()
                        .fill(theme.colors.filter_input_inactive_bg)
                        .stroke(egui::Stroke::new(1.0, theme.colors.border))
                        .corner_radius(18)
                        .inner_margin(egui::Margin::same(20))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 52.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("▦")
                                        .size(38.0)
                                        .color(theme.colors.window_active_text_fg),
                                );
                                ui.add_space(5.0);
                                ui.heading("Sign in with QR code");
                                ui.add_space(5.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Scan with Telegram on your phone",
                                    )
                                    .color(theme.colors.dialogs_text_fg),
                                );
                                if self.phone_login_fixture {
                                    ui.add_space(10.0);
                                    ui.label(
                                        egui::RichText::new("PREVIEW · SYNTHETIC SAMPLE ONLY")
                                            .small()
                                            .strong()
                                            .color(theme.colors.window_active_text_fg),
                                    );
                                }

                                ui.add_space(10.0);
                                if self.phone_login_fixture {
                                    draw_qr_placeholder(ui, 168.0);
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("NONFUNCTIONAL QR PLACEHOLDER")
                                            .small()
                                            .strong()
                                            .color(theme.colors.attention_button_fg),
                                    );
                                } else if remaining.is_some_and(|seconds| seconds > 0)
                                    && let Some(path) = &self.qr_login_path
                                {
                                    draw_qr_path(ui, 168.0, path, self.qr_login_size);
                                } else {
                                    ui.add_space(12.0);
                                    ui.label(
                                        egui::RichText::new(if self.login_request_pending {
                                            "Creating a QR code…"
                                        } else {
                                            "Your QR code has expired."
                                        })
                                        .color(theme.colors.dialogs_text_fg),
                                    );
                                    ui.add_space(12.0);
                                }

                                ui.add_space(6.0);
                                if let Some(error) = &self.qr_login_error {
                                    ui.colored_label(theme.colors.attention_button_fg, error);
                                } else if self.phone_login_fixture {
                                    ui.label(
                                        egui::RichText::new(
                                            "This preview is inert. No QR token or login request was created.",
                                        )
                                        .small()
                                        .color(theme.colors.dialogs_text_fg),
                                    );
                                } else if let Some(seconds) = remaining {
                                    if seconds > 0 {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "QR code expires in {seconds} seconds"
                                            ))
                                            .small()
                                            .color(theme.colors.dialogs_text_fg),
                                        );
                                    } else {
                                        ui.label(
                                            egui::RichText::new("QR code expired")
                                                .small()
                                                .color(theme.colors.attention_button_fg),
                                        );
                                    }
                                } else if self.login_request_pending {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label("Requesting a QR code…");
                                    });
                                }

                                ui.add_space(10.0);
                                let refresh = ui.add_enabled(
                                    !self.phone_login_fixture && !self.login_request_pending,
                                    egui::Button::new(if remaining.is_some_and(|s| s <= 0) {
                                        "Get a new QR code"
                                    } else {
                                        "Refresh QR code"
                                    })
                                    .fill(theme.colors.active_button_bg)
                                    .min_size(vec2(ui.available_width(), 44.0)),
                                );
                                if refresh.clicked() {
                                    self.request_qr_login();
                                }
                                ui.add_space(6.0);
                                let back = ui.add_enabled(
                                    self.phone_login_fixture || !self.login_request_pending,
                                    egui::Button::new("Use phone number")
                                        .min_size(vec2(ui.available_width(), 40.0)),
                                );
                                if back.clicked() {
                                    self.return_to_phone_from_qr();
                                }
                            });
                        });
                });
            });
    }

    fn login_code_screen(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let available = ui.available_size();
        let card_width = available.x.min(440.0).max(300.0);
        let top_space = ((available.y - 500.0) * 0.5).max(20.0);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(top_space);
                    egui::Frame::new()
                        .fill(theme.colors.filter_input_inactive_bg)
                        .stroke(egui::Stroke::new(1.0, theme.colors.border))
                        .corner_radius(18)
                        .inner_margin(egui::Margin::same(30))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 60.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("✉")
                                        .size(38.0)
                                        .color(theme.colors.window_active_text_fg),
                                );
                                ui.add_space(8.0);
                                ui.heading("Enter login code");
                                ui.add_space(6.0);
                                let sent_to = self.phone_sent.as_ref().map_or_else(
                                    || "Enter the code sent to your phone.".to_owned(),
                                    |(phone, via)| {
                                        format!("We sent a code to {phone} via {via}.")
                                    },
                                );
                                ui.label(
                                    egui::RichText::new(sent_to)
                                        .color(theme.colors.dialogs_text_fg),
                                );
                                if self.phone_login_fixture {
                                    ui.add_space(12.0);
                                    ui.label(
                                        egui::RichText::new("PREVIEW · SYNTHETIC SAMPLE ONLY")
                                            .small()
                                            .strong()
                                            .color(theme.colors.window_active_text_fg),
                                    );
                                }
                                ui.add_space(26.0);
                                ui.with_layout(
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new("Login code")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        let code_edit = ui.add_sized(
                                            vec2(ui.available_width(), 46.0),
                                            egui::TextEdit::singleline(&mut self.phone_code)
                                                .hint_text("Code")
                                                .char_limit(12)
                                                .font(FontId::proportional(20.0)),
                                        );
                                        if code_edit.changed() {
                                            self.phone_error = None;
                                        }
                                        ui.add_space(8.0);
                                        ui.label(
                                            egui::RichText::new("Check your Telegram messages.")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        if let Some(error) = &self.phone_error {
                                            ui.add_space(10.0);
                                            ui.colored_label(theme.colors.attention_button_fg, error);
                                        }
                                        if self.login_request_pending {
                                            ui.add_space(12.0);
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label("Checking code…");
                                            });
                                        }
                                        ui.add_space(22.0);
                                        let can_submit = !self.phone_login_fixture
                                            && !self.login_request_pending;
                                        let submit = ui.add_enabled(
                                            can_submit,
                                            egui::Button::new("Continue")
                                                .fill(theme.colors.active_button_bg)
                                                .min_size(vec2(ui.available_width(), 46.0)),
                                        );
                                        if submit.clicked() {
                                            self.submit_login_code();
                                        }
                                        ui.add_space(8.0);
                                        let back = ui.add_enabled(
                                            !self.phone_login_fixture
                                                && !self.login_request_pending,
                                            egui::Button::new("Change phone number")
                                                .min_size(vec2(ui.available_width(), 40.0)),
                                        );
                                        if back.clicked() {
                                            self.return_to_phone_entry();
                                        }
                                        if self.phone_login_fixture {
                                            ui.add_space(12.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    "This preview is inert. No code will be submitted.",
                                                )
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                            );
                                        }
                                    },
                                );
                            });
                        });
                });
            });
    }

    fn login_password_screen(&mut self, ui: &mut Ui) {
        let theme = crate::theme::current(ui.ctx());
        let available = ui.available_size();
        let card_width = available.x.min(440.0).max(300.0);
        let top_space = ((available.y - 500.0) * 0.5).max(20.0);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(top_space);
                    egui::Frame::new()
                        .fill(theme.colors.filter_input_inactive_bg)
                        .stroke(egui::Stroke::new(1.0, theme.colors.border))
                        .corner_radius(18)
                        .inner_margin(egui::Margin::same(30))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 60.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("🔒")
                                        .size(38.0)
                                        .color(theme.colors.window_active_text_fg),
                                );
                                ui.add_space(8.0);
                                ui.heading("Two-Step Verification");
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new("Enter your cloud password")
                                        .color(theme.colors.dialogs_text_fg),
                                );
                                if self.phone_login_fixture {
                                    ui.add_space(12.0);
                                    ui.label(
                                        egui::RichText::new("PREVIEW · SYNTHETIC SAMPLE ONLY")
                                            .small()
                                            .strong()
                                            .color(theme.colors.window_active_text_fg),
                                    );
                                }
                                ui.add_space(26.0);
                                ui.with_layout(
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        if let Some(hint) = &self.phone_password_hint {
                                            ui.label(
                                                egui::RichText::new(format!("Hint: {hint}"))
                                                    .small()
                                                    .color(theme.colors.dialogs_text_fg),
                                            );
                                            ui.add_space(10.0);
                                        }
                                        ui.label(
                                            egui::RichText::new("Password")
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                        );
                                        let password_edit = ui.add_sized(
                                            vec2(ui.available_width(), 46.0),
                                            egui::TextEdit::singleline(&mut self.phone_password)
                                                .hint_text("Cloud password")
                                                .password(true)
                                                .font(FontId::proportional(18.0)),
                                        );
                                        if password_edit.changed() {
                                            self.phone_error = None;
                                        }
                                        if let Some(error) = &self.phone_error {
                                            ui.add_space(10.0);
                                            ui.colored_label(theme.colors.attention_button_fg, error);
                                        }
                                        if self.login_request_pending {
                                            ui.add_space(12.0);
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label("Checking password…");
                                            });
                                        }
                                        ui.add_space(22.0);
                                        let can_submit = !self.phone_login_fixture
                                            && !self.login_request_pending;
                                        let submit = ui.add_enabled(
                                            can_submit,
                                            egui::Button::new("Continue")
                                                .fill(theme.colors.active_button_bg)
                                                .min_size(vec2(ui.available_width(), 46.0)),
                                        );
                                        if submit.clicked() {
                                            self.submit_login_password();
                                        }
                                        ui.add_space(8.0);
                                        let back = ui.add_enabled(
                                            !self.phone_login_fixture
                                                && !self.login_request_pending,
                                            egui::Button::new("Return to phone entry")
                                                .min_size(vec2(ui.available_width(), 40.0)),
                                        );
                                        if back.clicked() {
                                            self.return_to_phone_entry();
                                        }
                                        if self.phone_login_fixture {
                                            ui.add_space(12.0);
                                            ui.label(
                                                egui::RichText::new(
                                                    "This preview is inert. No password will be submitted.",
                                                )
                                                .small()
                                                .color(theme.colors.dialogs_text_fg),
                                            );
                                        }
                                    },
                                );
                            });
                        });
                });
            });
    }

    fn passcode_settings_controls(
        &mut self,
        ui: &mut Ui,
        theme: &crate::theme::Theme,
    ) {
        let ctx = ui.ctx().clone();
        let can_manage =
            self.live && !self.cache_only && !self.locked && !self.passcode_management_busy;
        if self.passcode_settings_fixture {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Synthetic preview only. Saving passcode changes is disabled.",
                )
                .small()
                .color(theme.colors.dialogs_text_fg),
            );
        } else if !can_manage {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Open the connected profile to manage its passcode.")
                    .small()
                    .color(theme.colors.dialogs_text_fg),
            );
        }

        if self.passcode_form.is_none() {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if !self.passcode_enabled {
                    if ui
                        .add_enabled(
                            can_manage,
                            egui::Button::new("Set passcode")
                                .fill(theme.colors.active_button_bg),
                        )
                        .clicked()
                    {
                        self.open_passcode_form(PasscodeForm::Enable, &ctx);
                    }
                } else {
                    if ui
                        .add_enabled(can_manage, egui::Button::new("Change passcode"))
                        .clicked()
                    {
                        self.open_passcode_form(PasscodeForm::Change, &ctx);
                    }
                    if ui
                        .add_enabled(
                            can_manage,
                            egui::Button::new("Turn off").fill(theme.colors.attention_button_fg),
                        )
                        .clicked()
                    {
                        self.open_passcode_form(PasscodeForm::Disable, &ctx);
                    }
                }
            });
            return;
        }

        let form = self.passcode_form.expect("passcode form is open");
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(match form {
                PasscodeForm::Enable => "Set a passcode",
                PasscodeForm::Change => "Change passcode",
                PasscodeForm::Disable => "Turn off passcode protection",
            })
            .strong(),
        );
        ui.add_space(8.0);
        ui.add_enabled_ui(can_manage && !self.passcode_management_busy, |ui| {
            if matches!(form, PasscodeForm::Change | PasscodeForm::Disable) {
                ui.add_sized(
                    vec2(ui.available_width(), 36.0),
                    egui::TextEdit::singleline(&mut self.passcode_current.0)
                        .id(egui::Id::unique("oxigram-passcode-current"))
                        .password(true)
                        .hint_text("Current passcode"),
                );
                ui.add_space(8.0);
            }
            if matches!(form, PasscodeForm::Enable | PasscodeForm::Change) {
                ui.add_sized(
                    vec2(ui.available_width(), 36.0),
                    egui::TextEdit::singleline(&mut self.passcode_new.0)
                        .id(egui::Id::unique("oxigram-passcode-new"))
                        .password(true)
                        .hint_text("New passcode · at least 4 characters"),
                );
                ui.add_space(8.0);
                ui.add_sized(
                    vec2(ui.available_width(), 36.0),
                    egui::TextEdit::singleline(&mut self.passcode_confirmation.0)
                        .id(egui::Id::unique("oxigram-passcode-confirmation"))
                        .password(true)
                        .hint_text("Confirm new passcode"),
                );
            }
        });
        if let Some((status, success)) = &self.passcode_management_status {
            ui.add_space(8.0);
            ui.colored_label(
                if *success {
                    theme.colors.window_active_text_fg
                } else {
                    theme.colors.attention_button_fg
                },
                status,
            );
        }
        if self.passcode_management_busy {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(match form {
                    PasscodeForm::Enable => "Encrypting profile data…",
                    PasscodeForm::Change => "Changing passcode…",
                    PasscodeForm::Disable => "Decrypting profile data…",
                });
            });
        }

        let mut submit = false;
        let mut cancel = false;
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    can_manage && !self.passcode_management_busy,
                    egui::Button::new(match form {
                        PasscodeForm::Enable => "Set passcode",
                        PasscodeForm::Change => "Change passcode",
                        PasscodeForm::Disable => "Turn off passcode",
                    })
                    .fill(if form == PasscodeForm::Disable {
                        theme.colors.attention_button_fg
                    } else {
                        theme.colors.active_button_bg
                    }),
                )
                .clicked()
            {
                submit = true;
            }
            if ui
                .add_enabled(
                    !self.passcode_management_busy,
                    egui::Button::new("Cancel"),
                )
                .clicked()
            {
                cancel = true;
            }
        });
        if submit {
            self.submit_passcode_management(&ctx);
        } else if cancel {
            self.cancel_passcode_form(&ctx);
        }
    }

    fn passcode_screen(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let theme = crate::theme::current(&ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme.colors.window_bg))
            .show(ui, |ui| {
                let available = ui.available_size();
                let card_width = available.x.min(430.0).max(300.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    ui.add_space(((available.y - 390.0) * 0.5).max(24.0));
                    egui::Frame::new()
                        .fill(theme.colors.filter_input_inactive_bg)
                        .stroke(egui::Stroke::new(1.0, theme.colors.border))
                        .corner_radius(16)
                        .inner_margin(egui::Margin::same(30))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 60.0);
                            ui.vertical_centered(|ui| {
                                ui.label(egui::RichText::new("🔒").size(38.0));
                                ui.add_space(12.0);
                                ui.heading("Perfil protegido");
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Digite o código de acesso para continuar.",
                                    )
                                    .color(theme.colors.dialogs_text_fg),
                                );
                                ui.add_space(24.0);

                                if self.unlock_available {
                                    let response = ui
                                        .add_enabled_ui(!self.passcode_busy, |ui| {
                                            ui.add_sized(
                                                vec2(ui.available_width(), 44.0),
                                                egui::TextEdit::singleline(
                                                    &mut self.passcode_input,
                                                )
                                                .id(egui::Id::unique(
                                                    "oxigram-passcode-input",
                                                ))
                                                .password(true)
                                                .hint_text("Código de acesso"),
                                            )
                                        })
                                        .inner;
                                    let enter = response.has_focus()
                                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                                    if self.passcode_busy {
                                        ui.add_space(12.0);
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label("Verificando código…");
                                        });
                                    }
                                    if let Some(error) = &self.passcode_error {
                                        ui.add_space(10.0);
                                        ui.colored_label(theme.colors.attention_button_fg, error);
                                    }
                                    ui.add_space(14.0);
                                    let button_width = ui.available_width();
                                    let unlock = ui.add_enabled(
                                        !self.passcode_busy,
                                        egui::Button::new("Desbloquear")
                                            .fill(theme.colors.active_button_bg)
                                            .min_size(vec2(button_width, 42.0)),
                                    );
                                    if unlock.clicked() || enter {
                                        self.submit_passcode(&ctx);
                                    }
                                } else {
                                    ui.add_space(16.0);
                                    let message = self.passcode_error.as_deref().unwrap_or(
                                        "Abra este perfil no cliente Oxigram para desbloqueá-lo.",
                                    );
                                    ui.colored_label(theme.colors.attention_button_fg, message);
                                }

                                ui.add_space(24.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Os dados locais ficam criptografados enquanto o perfil está bloqueado.",
                                    )
                                    .small()
                                    .color(theme.colors.dialogs_text_fg),
                                );
                            });
                        });
                });
            });
    }
}

impl eframe::App for CacheChat {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.initialize_tray(ctx);
        self.handle_tray_actions(ctx);
        if !self.recents_loaded
            && let Some(storage) = frame.storage_mut()
        {
            self.global_recents = eframe::get_value(storage, SEARCH_RECENTS_KEY).unwrap_or_default();
            self.recents_loaded = true;
        }
        if !self.window_position_checked {
            crate::layout::restore_visible_window(ctx, frame);
            self.window_position_checked = true;
        }
        if let Some(watcher) = &mut self.theme {
            watcher.poll(ctx);
        }
        if self.interface_scale_preference.is_none() {
            self.interface_scale = crate::theme::current(ctx).metrics.interface_scale;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx();
        self.receive(ctx);
        // Steps the global search field's grow animation while its surface is not shown.
        ctx.animate_bool(egui::Id::unique("global-search-expand"), self.global_search_open);
        if self.tray_menu_fixture {
            crate::tray::preview(ui);
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            if self.quit_requested {
                self.quit_requested = false;
            } else if self
                .tray
                .as_ref()
                .is_some_and(crate::tray::Controller::available)
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                return;
            }
        }
        self.update_auto_lock(ctx);
        self.advance_fixture_arrivals(ctx);
        if self
            .reply_highlight
            .is_some_and(|(_, expires)| expires <= Instant::now())
        {
            self.reply_highlight = None;
        }
        if self.locked {
            self.passcode_screen(ui);
            self.update_window_title(ui.ctx());
            return;
        }
        self.tick_qr_login(ui.ctx());
        if self.qr_login_visible {
            self.qr_login_screen(ui);
            return;
        }
        if self.phone_login_stage.is_some() {
            self.phone_login_screen(ui);
            return;
        }
        let can_use_chat_shortcut = !self.search_open
            && !self.global_search_open
            && !self.shortcuts_open
            && !self.about_open
            && !self.settings_open
            && !self.drawer_open
            && !self.chat_menu_open
            && !self.wallpaper_menu_open
            && !self.confirm_clear_cache
            && self.confirm_chat_action.is_none()
            && !self.confirm_logout
            && self.media_viewer.is_none()
            && self.profile_photo_viewer.is_none()
            && self.report.is_none()
            && self.confirm_delete.is_none()
            && self.confirm_unblock_user.is_none()
            && self.forward.is_none()
            && self.selection.is_empty();
        let can_use_global_shortcut = can_use_chat_shortcut
            && !ui.ctx().text_edit_focused()
            && !ui.ctx().egui_wants_keyboard_input();
        if self.passcode_enabled
            && can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::LockProfile)
        {
            self.lock_profile(ui.ctx());
        }
        let stash_message = can_use_global_shortcut
            && !self.contacts_open
            && self.can_stash_message()
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::StashDraft);
        if stash_message {
            self.stash_message();
        }
        let quit_window = can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::QuitApp);
        let minimize_window = can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::MinimizeWindow);
        let close_window = can_use_global_shortcut
            && (self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::CloseWindow)
                || self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::CloseWindowF4));
        if quit_window || close_window {
            self.quit_requested = quit_window;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if minimize_window {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            return;
        }
        let mark_read = can_use_global_shortcut
            && !self.contacts_open
            && self.peer.is_some()
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::MarkRead);
        if mark_read && let Some(peer) = self.peer {
            self.mark_read(peer);
        }
        let show_chat_menu = can_use_global_shortcut
            && !self.contacts_open
            && self.peer.is_some()
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::OpenChatMenu);
        if show_chat_menu {
            self.chat_menu_open = !self.chat_menu_open;
        }
        let show_contacts = can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::ShowContacts);
        if show_contacts {
            self.open_contacts();
        }
        let previous_folder = can_use_global_shortcut
            && !self.contacts_open
            && !self.folders.is_empty()
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::PreviousFolder);
        let next_folder = can_use_global_shortcut
            && !self.contacts_open
            && !self.folders.is_empty()
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::NextFolder);
        if previous_folder {
            self.navigate_folder(-1);
        } else if next_folder {
            self.navigate_folder(1);
        }
        let number_shortcut = if can_use_global_shortcut && !self.contacts_open {
            [
                (crate::shortcuts::ShortcutAction::SavedMessages, 0),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat1, 1),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat2, 2),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat3, 3),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat4, 4),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat5, 5),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat6, 6),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat7, 7),
                (crate::shortcuts::ShortcutAction::OpenPinnedChat8, 8),
                (crate::shortcuts::ShortcutAction::OpenArchivedChats, 9),
            ]
            .into_iter()
            .find_map(|(action, number)| {
                self.consume_shortcut(ui.ctx(), action)
                    .then_some(number)
            })
        } else {
            None
        };
        if let Some(number) = number_shortcut {
            if number == 9 {
                self.open_archived_chats();
            } else {
                self.open_shortcut_chat(number);
            }
        }
        let open_search = can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::GlobalSearch);
        if open_search {
            if !self.contacts_open && self.connected && self.peer.is_some() {
                self.open_message_search();
            } else {
                self.enter_global_search();
            }
        }
        let can_navigate_chat = can_use_global_shortcut;
        let previous_chat = can_navigate_chat
            && (self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::PreviousChatAlt)
                || self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::PreviousChatPage));
        let next_chat = can_navigate_chat
            && (self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::NextChatAlt)
                || self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::NextChatPage));
        let first_chat = can_navigate_chat
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::FirstChat);
        let last_chat = can_navigate_chat
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::LastChat);
        if first_chat {
            self.navigate_chat_to_edge(false);
        } else if last_chat {
            self.navigate_chat_to_edge(true);
        } else if previous_chat {
            self.navigate_chat(-1);
        } else if next_chat {
            self.navigate_chat(1);
        }
        let theme = crate::theme::current(ui.ctx());
        let width = ui.available_width();
        let info_panel_id = ui.make_persistent_id("chat-info");
        let info_width = egui::PanelState::load(ui.ctx(), info_panel_id)
            .map(|state| state.size().x)
            .unwrap_or(theme.metrics.info_panel_width)
            .clamp(crate::layout::MIN_INFO_WIDTH, 392.0);
        let can_open_info = crate::layout::Columns::for_width(
            width,
            true,
            info_width,
            self.peer.is_some(),
        )
        .info;
        let toggle_info = can_use_global_shortcut
            && self.consume_shortcut(ui.ctx(), crate::shortcuts::ShortcutAction::ToggleInfo);
        if toggle_info && !self.contacts_open && self.peer.is_some() {
            if can_open_info {
                self.info_open = !self.info_open;
            } else {
                self.notify("Amplie a janela para mostrar Informações.");
            }
        }
        if self.contacts_open {
            self.contacts_page(ui);
        } else {
            let columns = if self.info_notifications_fixture
                || self.info_presence_fixture
                || self.shared_media_fixture
            {
                crate::layout::Columns {
                    mode: crate::layout::ColumnMode::Small,
                    dialogs: false,
                    history: false,
                    info: false,
                }
            } else {
                crate::layout::Columns::for_width(
                    width,
                    self.info_open,
                    info_width,
                    self.peer.is_some(),
                )
            };
            match columns.mode {
                crate::layout::ColumnMode::Small => {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(theme.colors.window_bg))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if self.info_notifications_fixture
                                || self.info_presence_fixture
                                || self.shared_media_fixture
                            {
                                self.info_panel(ui);
                            } else if self.global_search_open {
                                self.global_search_surface(ui);
                            } else if columns.history {
                                self.show_conversation(ui, true, false);
                            } else if columns.dialogs {
                                self.chats(ui);
                            }
                        });
                }
                crate::layout::ColumnMode::Medium | crate::layout::ColumnMode::Big => {
                    let show_info = columns.info && self.peer.is_some();
                    let sidebar_cap = columns.dialog_width_limit(width, show_info, info_width);
                    let mut list_rect = None;
                    let mut info_rect = None;
                    if columns.dialogs {
                        let list = egui::Panel::left("chat-list")
                            .default_size(theme.metrics.sidebar_default_width.min(sidebar_cap))
                            .size_range(crate::layout::MIN_DIALOG_WIDTH..=sidebar_cap)
                            .resizable(true)
                            .frame(egui::Frame::new().fill(theme.colors.window_bg))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                if self.global_search_open {
                                    self.global_search_surface(ui);
                                } else {
                                    self.chats(ui);
                                }
                            });
                            list_rect = Some(list.response.rect);
                    }
                    if show_info {
                        let info = egui::Panel::right("chat-info")
                            .default_size(info_width)
                            .size_range(crate::layout::MIN_INFO_WIDTH..=392.0)
                            .resizable(true)
                            .frame(egui::Frame::new().fill(theme.colors.window_bg))
                            .show(ui, |ui| self.info_panel(ui));
                        info_rect = Some(info.response.rect);
                    }
                    if columns.history {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::new().fill(theme.colors.history_bg))
                            .show(ui, |ui| self.show_conversation(ui, false, can_open_info));
                    }
                    // tdesktop's `windowShadowFg` 1px separators between the columns.
                    let shadow =
                        egui::Stroke::new(1.0, theme.colors.window_shadow_fg.gamma_multiply(0.45));
                    if let Some(rect) = list_rect {
                        ui.painter().vline(rect.right() - 0.5, rect.y_range(), shadow);
                    }
                    if let Some(rect) = info_rect {
                        ui.painter().vline(rect.left() + 0.5, rect.y_range(), shadow);
                    }
                }
            }
        }
        self.action_windows(ui.ctx());
        self.navigation_drawer(ui.ctx());
        self.settings_window(ui.ctx());
        self.logout_confirmation(ui.ctx());
        self.unblock_confirmation_window(ui.ctx());
        self.chat_context_confirmation_window(ui.ctx());
        self.folder_editor_window(ui.ctx());
        self.privacy_window(ui.ctx());
        self.about_dialog(ui.ctx());
        if let Some((message, expires)) = self.notice.as_ref() {
            if let Some(remaining) = expires.checked_duration_since(Instant::now()) {
                ui.ctx().request_repaint_after(remaining);
                egui::Area::new(egui::Id::unique("photo_action_feedback"))
                    .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -72.0))
                    .interactable(false)
                    .order(egui::Order::Foreground)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(theme.colors.filter_input_inactive_bg)
                            .corner_radius(8)
                            .inner_margin(10)
                            .show(ui, |ui| {
                                ui.label(message);
                            });
                    });
            } else {
                self.notice = None;
            }
        }
        self.update_window_title(ui.ctx());
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.about_fixture
            || self.proxy_settings_fixture
            || self.notifications_fixture
            || self.tray_menu_fixture
        {
            return;
        }
        eframe::set_value(
            storage,
            crate::layout::PREFERENCES_KEY,
            &crate::layout::Preferences {
                info_open: self.info_open,
                message_text_size: self.message_text_size,
                large_emoji: self.large_emoji,
                wallpaper_pattern: self.wallpaper_pattern,
                wallpaper_index: self.wallpaper_index,
                emoji_recents: self.emoji_recents.clone(),
                emoji_skin_tone: self.emoji_skin_tone,
                interface_scale: self.interface_scale_preference,
                proxies: self.proxy_entries.clone(),
                desktop_notifications: self.notification_preferences.enabled,
                notification_sender: self.notification_preferences.show_sender,
                message_preview: self.notification_preferences.show_preview,
                include_muted_chats: self.notification_preferences.include_muted,
                mute_all: self.all_notifications_muted,
                autostart: self.autostart,
                shortcut_bindings: self.shortcut_bindings.clone(),
                auto_lock_duration: self.auto_lock_duration,
            },
        );
        eframe::set_value(storage, SEARCH_RECENTS_KEY, &self.global_recents);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reader_is_read_only_and_respects_the_profile_lock() {
        let temp = tempfile::tempdir().unwrap();
        let profile = Profile {
            config: temp.path().to_owned(),
            data: temp.path().to_owned(),
            media: temp.path().join("media"),
        };
        {
            let db = oxigram_core::store::open(profile.data.join("oxigram.db")).unwrap();
            let db = db.lock().unwrap();
            db.execute(
                "INSERT INTO dialogs (peer_id, kind, title, last_text, last_date, last_outgoing, unread, pinned, archived, read_outbox, unread_reactions, last_id, muted, contact, bot, position)
                 VALUES (42, 'user', 'Conversa de teste', 'Olá', 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
                [],
            ).unwrap();
        }
        let reader = profile.open().unwrap();
        let dialogs = chats::load_dialogs(&reader).unwrap();
        assert_eq!(dialogs[0].id, 42);
        assert!(reader.execute("DELETE FROM dialogs", []).is_err());
        std::fs::write(profile.config.join(oxigram_core::vault::FILE_NAME), []).unwrap();
        assert!(profile.open().is_err());
    }

    #[test]
    fn virtual_history_selects_intersecting_bubbles() {
        let offsets = [0.0, 36.0, 121.0, 190.0];
        assert_eq!(visible(&offsets, 36.0, 121.0), 1..2);
        assert_eq!(visible(&offsets, 20.0, 130.0), 0..3);
        assert!(visible(&offsets, 190.0, 200.0).is_empty());
    }

    #[test]
    fn shift_click_extends_over_the_contiguous_loaded_span() {
        let history: Vec<MessageRow> = [3, 7, 8, 9, 15]
            .into_iter()
            .map(|id| fixture_message(-86, id, "", 0))
            .collect();
        let mut selection = BTreeSet::from([7]);
        extend_selection_range(&mut selection, &history, 7, 15);
        assert_eq!(selection, BTreeSet::from([7, 8, 9, 15]));
        // Extending upwards from the same anchor keeps the union.
        extend_selection_range(&mut selection, &history, 7, 3);
        assert_eq!(selection, BTreeSet::from([3, 7, 8, 9, 15]));
        // The clicked message is selected even when it is not loaded.
        extend_selection_range(&mut selection, &history, 15, 40);
        assert!(selection.contains(&40));
    }

    #[test]
    fn discussion_header_fixture_belongs_to_its_channel_and_group() {
        let (channel, discussion, comments, post) = discussion_header_fixture_data();
        // The post lives in the channel; the comments in its discussion group.
        assert_eq!(post.peer_id, channel.id);
        assert!(comments.iter().all(|row| row.peer_id == discussion.id));
        assert_ne!(channel.id, discussion.id);
        assert_ne!(channel.kind, discussion.kind);
        // The header slot built from it pins the post over the group, as if
        // the replies chip had resolved the discussion.
        let header = DiscussionHeader {
            peer: channel.id,
            id: post.id,
            chat: Some(discussion.id),
            post: Some(post),
        };
        assert_eq!(header.chat, Some(discussion.id));
        assert!(pinned_preview(header.post.as_ref().unwrap()).ends_with("que acharam!"));
    }
}
