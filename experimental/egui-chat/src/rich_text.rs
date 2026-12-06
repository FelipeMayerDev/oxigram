use std::sync::OnceLock;

use chrono::{DateTime, Datelike, Local, NaiveDate};
use eframe::egui::{
    Color32, Context, FontId, Stroke, TextFormat, text::LayoutJob,
};
use oxigram_core::chats::Folder;
use oxigram_core::store::chats::{DialogRow, Entity, Presence, entity_byte_range};

use crate::appearance::{self, strong};
use crate::theme::{DEFAULT_THEME, Palette};

#[derive(Clone, Debug)]
pub struct LinkSpan {
    pub url: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug)]
struct FormatLocale {
    english: bool,
    twelve_hour_clock: bool,
    month_first: bool,
    decimal_comma: bool,
}

impl FormatLocale {
    fn portuguese() -> Self {
        Self {
            english: false,
            twelve_hour_clock: false,
            month_first: false,
            decimal_comma: true,
        }
    }

    fn from_tag(tag: &str) -> Self {
        let normalized = tag
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .replace('_', "-");
        let mut parts = normalized.split('-');
        let language = parts.next().unwrap_or_default().to_ascii_lowercase();
        let region = parts
            .find(|part| part.len() == 2 && part.chars().all(char::is_alphabetic))
            .map(str::to_ascii_uppercase);
        let english = language == "en";
        let locale_uses_twelve_hour_clock = english
            && region.as_deref().is_some_and(|region| {
                matches!(region, "US" | "CA" | "AU" | "NZ" | "PH" | "IN")
            });
        Self {
            english,
            twelve_hour_clock: locale_uses_twelve_hour_clock,
            month_first: locale_uses_twelve_hour_clock,
            decimal_comma: !english,
        }
    }
}

fn format_locale() -> FormatLocale {
    static LOCALE: OnceLock<FormatLocale> = OnceLock::new();
    *LOCALE.get_or_init(|| {
        let configured = ["LC_ALL", "LC_TIME", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.trim().is_empty()))
            .or_else(sys_locale::get_locale);
        let Some(configured) = configured else {
            return FormatLocale::portuguese();
        };
        let tag = configured.split(['.', '@']).next().unwrap_or_default();
        if matches!(tag.to_ascii_uppercase().as_str(), "C" | "POSIX") {
            FormatLocale::portuguese()
        } else {
            FormatLocale::from_tag(&configured)
        }
    })
}

fn translated_or_fallback(source: &str, portuguese: &str) -> String {
    let translated = oxigram_core::i18n::tr(source);
    if translated != source {
        translated
    } else if format_locale().english {
        source.to_owned()
    } else {
        portuguese.to_owned()
    }
}

fn format_clock(date: DateTime<Local>, include_space: bool) -> String {
    if format_locale().twelve_hour_clock {
        date.format(if include_space { "%-I:%M %p" } else { "%-I:%M%p" })
            .to_string()
    } else {
        date.format("%H:%M").to_string()
    }
}

pub fn build_message_job(
    text: &str,
    entities: &[Entity],
    outgoing: bool,
    revealed_spoiler: bool,
    max_width: f32,
    colors: Palette,
) -> (LayoutJob, Vec<LinkSpan>, bool) {
    build_message_job_with_fonts(
        text,
        entities,
        outgoing,
        revealed_spoiler,
        max_width,
        colors,
        FontId::proportional(DEFAULT_THEME.typography.message),
        strong(DEFAULT_THEME.typography.message),
        FontId::monospace(DEFAULT_THEME.typography.monospace),
    )
}

pub fn build_message_job_with_theme(
    ctx: &Context,
    text: &str,
    entities: &[Entity],
    outgoing: bool,
    revealed_spoiler: bool,
    max_width: f32,
    colors: Palette,
    message_scale: f32,
) -> (LayoutJob, Vec<LinkSpan>, bool) {
    let mut message = appearance::themed_font(ctx, appearance::STYLE_MESSAGE);
    let mut strong_message = appearance::themed_font(ctx, appearance::STYLE_MESSAGE_STRONG);
    let mut monospace = appearance::themed_font(ctx, appearance::STYLE_MONOSPACE);
    message.size *= message_scale;
    strong_message.size *= message_scale;
    monospace.size *= message_scale;
    build_message_job_with_fonts(
        text,
        entities,
        outgoing,
        revealed_spoiler,
        max_width,
        colors,
        message,
        strong_message,
        monospace,
    )
}

pub fn is_emoji_only(text: &str) -> bool {
    let has_keycap = text.contains('\u{20e3}');
    let mut has_emoji = false;
    for ch in text.chars() {
        if ch.is_whitespace() || is_emoji_continuation(ch) {
            continue;
        }
        if is_emoji_base(ch) {
            has_emoji = true;
            continue;
        }
        if has_keycap && matches!(ch, '#' | '*' | '0'..='9') {
            continue;
        }
        return false;
    }
    has_emoji
}

fn is_emoji_continuation(ch: char) -> bool {
    matches!(
        ch as u32,
        0x200d | 0xfe0e..=0xfe0f | 0x1f3fb..=0x1f3ff | 0xe0020..=0xe007f
    )
}

fn is_emoji_base(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00a9
            | 0x00ae
            | 0x203c
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x21ff
            | 0x2300..=0x23ff
            | 0x2460..=0x24ff
            | 0x25a0..=0x27ff
            | 0x2934..=0x2935
            | 0x2b00..=0x2bff
            | 0x3030
            | 0x303d
            | 0x3297
            | 0x3299
            | 0x1f000..=0x1faff
    )
}

fn build_message_job_with_fonts(
    text: &str,
    entities: &[Entity],
    outgoing: bool,
    revealed_spoiler: bool,
    max_width: f32,
    colors: Palette,
    message_font: FontId,
    bold_message_font: FontId,
    monospace_font: FontId,
) -> (LayoutJob, Vec<LinkSpan>, bool) {
    let fg = if outgoing { colors.history_text_out_fg } else { colors.window_fg };
    let link_fg = if outgoing { colors.history_link_out_fg } else { colors.history_link_in_fg };
    let mono_fg = if outgoing { colors.msg_out_mono_fg } else { colors.msg_in_mono_fg };
    let code_bg = if outgoing { colors.code_out_bg } else { colors.code_in_bg };
    let spoiler_bg = if outgoing { colors.spoiler_out_bg } else { colors.spoiler_in_bg };

    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(16.0);
    let mut links = Vec::new();

    let mut resolved: Vec<(usize, usize, &Entity)> = entities
        .iter()
        .filter_map(|e| entity_byte_range(text, e.offset, e.length).map(|(s, end)| (s, end, e)))
        .collect();
    let has_spoiler = resolved.iter().any(|(_, _, e)| e.kind == "spoiler");

    if resolved.is_empty() {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: message_font,
                color: fg,
                ..Default::default()
            },
        );
        return (job, links, false);
    }

    let mut cuts = vec![0usize, text.len()];
    for &(s, e, entity) in &resolved {
        cuts.push(s);
        cuts.push(e);
        if let Some(url) = entity_url(text, s, e, entity) {
            links.push(LinkSpan {
                url,
                start: s,
                end: e,
            });
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    resolved.sort_unstable_by_key(|&(s, e, _)| (s, e));

    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        let slice = &text[start..end];
        let mut bold = false;
        let mut italic = false;
        let mut underline = false;
        let mut strike = false;
        let mut mono = false;
        let mut spoiler = false;
        let mut is_link = false;

        for &(es, ee, e) in &resolved {
            if es <= start && ee >= end {
                match e.kind.as_str() {
                    "bold" => bold = true,
                    "italic" => italic = true,
                    "underline" => underline = true,
                    "strike" => strike = true,
                    "code" | "pre" => mono = true,
                    "spoiler" => spoiler = true,
                    "url" | "textUrl" | "mention" | "mentionName" | "hashtag" | "email"
                    | "phone" | "command" => is_link = true,
                    _ => {}
                }
            }
        }

        let font_id = if mono {
            monospace_font.clone()
        } else if bold {
            bold_message_font.clone()
        } else {
            message_font.clone()
        };
        let mut fmt = TextFormat {
            font_id,
            color: if is_link {
                link_fg
            } else if mono {
                mono_fg
            } else {
                fg
            },
            // egui applies a synthetic glyph slant, so the bundled regular and semibold
            // faces cover italic entities without a separate italic font asset.
            italics: italic,
            underline: if underline {
                Stroke::new(1.0, if is_link { link_fg } else { fg })
            } else {
                Stroke::NONE
            },
            strikethrough: if strike {
                Stroke::new(1.0, fg)
            } else {
                Stroke::NONE
            },
            background: if mono { code_bg } else { Color32::TRANSPARENT },
            ..Default::default()
        };

        if spoiler && !revealed_spoiler {
            fmt.color = spoiler_bg;
            fmt.background = spoiler_bg;
            fmt.underline = Stroke::NONE;
        }
        job.append(slice, 0.0, fmt);
    }

    (job, links, has_spoiler)
}

fn entity_url(text: &str, start: usize, end: usize, entity: &Entity) -> Option<String> {
    let slice = text.get(start..end)?;
    match entity.kind.as_str() {
        "textUrl" => entity
            .target
            .as_deref()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(str::to_owned),
        "url" => {
            if slice.starts_with("https://") || slice.starts_with("http://") {
                Some(slice.to_owned())
            } else {
                Some(format!("https://{slice}"))
            }
        }
        _ => None,
    }
}

pub fn format_presence(presence: &Presence) -> (String, bool) {
    let now = chrono::Utc::now().timestamp();
    match presence.kind {
        "online" if presence.at == 0 || presence.at > now => ("online".to_owned(), true),
        "online" | "offline" if presence.at > 0 => {
            let delta = now.saturating_sub(presence.at);
            let label = if delta < 60 {
                "visto agora há pouco".to_owned()
            } else if delta < 3600 {
                format!("visto há {} min", delta / 60)
            } else if delta < 86_400 {
                let dt = chrono::DateTime::from_timestamp(presence.at, 0)
                    .map(|d| format_clock(d.with_timezone(&Local), true))
                    .unwrap_or_default();
                format!("visto às {dt}")
            } else {
                let dt = chrono::DateTime::from_timestamp(presence.at, 0)
                    .map(|d| {
                        let d = d.with_timezone(&Local);
                        format!("{} {}", format_short_date(d), format_clock(d, true))
                    })
                    .unwrap_or_default();
                format!("visto em {dt}")
            };
            (label, false)
        }
        "recently" => ("visto recentemente".to_owned(), false),
        "week" => ("visto nesta semana".to_owned(), false),
        "month" => ("visto neste mês".to_owned(), false),
        _ => (String::new(), false),
    }
}

pub fn format_day_pill(date: NaiveDate) -> String {
    let today = Local::now().date_naive();
    if date == today {
        return translated_or_fallback("Today", "Hoje");
    }
    if today.pred_opt() == Some(date) {
        return translated_or_fallback("Yesterday", "Ontem");
    }
    const ENGLISH_MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August",
        "September", "October", "November", "December",
    ];
    const PORTUGUESE_MONTHS: [&str; 12] = [
        "jan.", "fev.", "mar.", "abr.", "mai.", "jun.", "jul.", "ago.", "set.", "out.",
        "nov.", "dez.",
    ];
    let month_index = (date.month() as usize).saturating_sub(1).min(11);
    let english_month = ENGLISH_MONTHS[month_index];
    let portuguese_month = PORTUGUESE_MONTHS[month_index];
    let year = (date.year() != today.year()).then_some(date.year());
    let source = if year.is_some() {
        format!("{english_month} {{}}, {{}}")
    } else {
        format!("{english_month} {{}}")
    };
    let translated = oxigram_core::i18n::tr(&source);
    if translated != source {
        let mut formatted = translated.replacen("{}", &date.day().to_string(), 1);
        if let Some(year) = year {
            formatted = formatted.replacen("{}", &year.to_string(), 1);
        }
        return formatted;
    }
    if format_locale().english {
        return match year {
            Some(year) => format!("{english_month} {}, {year}", date.day()),
            None => format!("{english_month} {}", date.day()),
        };
    }
    if let Some(year) = year {
        format!("{} de {portuguese_month} de {year}", date.day())
    } else {
        format!("{} de {portuguese_month}", date.day())
    }
}

fn format_short_date(date: DateTime<Local>) -> String {
    if format_locale().month_first {
        date.format("%-m/%-d").to_string()
    } else {
        date.format("%d/%m").to_string()
    }
}

pub fn format_time(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|date| format_clock(date.with_timezone(&Local), true))
        .unwrap_or_default()
}

pub fn format_dialog_date(unix: i64) -> String {
    let Some(date) = chrono::DateTime::from_timestamp(unix, 0) else {
        return String::new();
    };
    if unix <= 0 {
        return String::new();
    }
    let date = date.with_timezone(&Local);
    if date.date_naive() == Local::now().date_naive() {
        format_clock(date, false)
    } else {
        format_short_date(date)
    }
}

pub fn format_compact_count(count: i32) -> String {
    if count >= 1_000_000 {
        format!("{}M", compact_decimal(count as f64 / 1_000_000.0))
    } else if count >= 10_000 {
        format!("{}K", count / 1_000)
    } else if count >= 1_000 {
        format!("{}K", compact_decimal(count as f64 / 1_000.0))
    } else {
        count.to_string()
    }
}

fn compact_decimal(value: f64) -> String {
    let formatted = format!("{value:.1}");
    if format_locale().decimal_comma {
        formatted.replace('.', ",")
    } else {
        formatted
    }
}

pub fn format_file_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    const KB: f64 = 1024.0;
    if b >= KB * KB * KB {
        format!("{:.1} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else if b >= KB {
        format!("{} KB", (b / KB).round() as u64)
    } else {
        format!("{bytes} B")
    }
}

pub fn folder_matches(dialog: &DialogRow, folder: &Folder) -> bool {
    if folder.exclude.contains(&dialog.id) {
        return false;
    }
    if folder.include.contains(&dialog.id) {
        return true;
    }
    if folder.exclude_archived && dialog.archived {
        return false;
    }
    if folder.exclude_muted && dialog.muted {
        return false;
    }
    if folder.exclude_read && dialog.unread == 0 {
        return false;
    }
    match dialog.kind.as_str() {
        "group" => folder.groups,
        "channel" => folder.channels,
        "saved" => folder.contacts || folder.non_contacts,
        _ if dialog.bot => folder.bots,
        _ if dialog.contact => folder.contacts,
        _ => folder.non_contacts,
    }
}

pub fn media_kind_label(kind: &str) -> Option<&'static str> {
    match kind {
        "photo" => Some("Foto"),
        "video" => Some("Vídeo"),
        "gif" => Some("GIF"),
        "sticker" => Some("Sticker"),
        "voice" => Some("Mensagem de voz"),
        "audio" => Some("Áudio"),
        "document" => Some("Arquivo"),
        "poll" => Some("Enquete"),
        "contact" => Some("Contato"),
        "location" => Some("Localização"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DEFAULT_THEME;

    #[test]
    fn formats_rich_entities_and_hides_spoilers_until_revealed() {
        let text = "Olá mundo secreto https://example.com";
        let entities = vec![
            Entity { kind: "bold".into(), offset: 0, length: 3, target: None },
            Entity { kind: "spoiler".into(), offset: 10, length: 7, target: None },
            Entity { kind: "url".into(), offset: 18, length: 19, target: None },
        ];
        let (hidden, links, has_spoiler) =
            build_message_job(text, &entities, false, false, 300.0, DEFAULT_THEME.colors);
        assert!(has_spoiler);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://example.com");
        assert!(hidden.sections.iter().any(|s| s.format.font_id.family == FontFamily::Name(crate::appearance::STRONG.into())));
        let spoiler_sec = hidden.sections.iter().find(|s| &hidden.text[s.byte_range.clone()] == "secreto").unwrap();
        assert_eq!(spoiler_sec.format.color, spoiler_sec.format.background);

        let (shown, _, _) =
            build_message_job(text, &entities, false, true, 300.0, DEFAULT_THEME.colors);
        let revealed_sec = shown.sections.iter().find(|s| &shown.text[s.byte_range.clone()] == "secreto").unwrap();
        assert_eq!(revealed_sec.format.color, DEFAULT_THEME.colors.window_fg);
    }

    #[test]
    fn formats_compact_counts_and_relative_days() {
        assert_eq!(format_compact_count(42), "42");
        assert_eq!(
            format_compact_count(1_500),
            if format_locale().decimal_comma { "1,5K" } else { "1.5K" }
        );
        assert_eq!(format_compact_count(23_400), "23K");
        let today = Local::now().date_naive();
        assert_eq!(format_day_pill(today), translated_or_fallback("Today", "Hoje"));
        assert_eq!(
            format_day_pill(today.pred_opt().unwrap()),
            translated_or_fallback("Yesterday", "Ontem")
        );
    }
}
