//! Links in message text: bare URLs, hidden links (TextUrl), @mentions,
//! mentions by name, #hashtags and e-mail addresses.
//!
//! The bubble draws a message with links through Slint's `StyledText`, built
//! from markdown. Everything that is not a link is escaped, so the message's
//! own characters never turn into markup. Where a link points is encoded in
//! its target: `oxi-hidden:`, `oxi-mention:`, `oxi-user:` and `oxi-tag:` are
//! handled here; anything else is a plain URL for the browser.
//!
//! Formatting is retained in rich text, including click-to-reveal spoilers.

use rustgram_core::actions;
use rustgram_core::tr;
use rustgram_core::store::chats::{Entity, MessageRow, entity_byte_range as byte_range, mask_spoiler, spoiler_ranges};

use crate::{format, run, tg, ui, with_app};

/// A link in a message, for "Копировать ссылку".
pub struct Link {
    /// What is copied: the URL, "@name" or "#tag".
    pub copy: String,
}

pub fn wire(ui: &crate::AppWindow) {
    ui.on_open_link(|target| open(target.as_str()));
    ui.on_open_reply(crate::replies::open);
    ui.on_reveal_spoiler(|id| {
        with_app(|app| {
            if app.revealed_spoilers.insert(id)
                && let Some(index) = app.messages.iter().position(|message| message.id == id)
            {
                app.refresh_row(index);
            }
        });
    });
}

/// The kinds of entities drawn as links.
fn is_link(kind: &str) -> bool {
    matches!(kind, "url" | "textUrl" | "mention" | "mentionName" | "hashtag" | "email")
}

/// The kinds of entities drawn as text styles.
fn is_style(kind: &str) -> bool {
    matches!(kind, "bold" | "italic" | "strike" | "underline" | "code" | "pre")
}

/// Where a link entity leads, as the StyledText target.
fn target(entity: &Entity, shown: &str) -> Option<String> {
    let shown = shown.trim();
    Some(match entity.kind.as_str() {
        "url" => with_scheme(shown),
        "textUrl" => {
            let url = entity.target.as_deref()?.trim();
            // A link whose text is its own address opens without asking.
            if same_address(url, shown) { with_scheme(url) } else { format!("oxi-hidden:{url}") }
        }
        "mention" => format!("oxi-mention:{}", shown.trim_start_matches('@')),
        "mentionName" => format!("oxi-user:{}", entity.target.as_deref()?),
        "hashtag" => format!("oxi-tag:{shown}"),
        "email" => format!("mailto:{shown}"),
        _ => return None,
    })
}

fn with_scheme(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("mailto:") || lower.starts_with("tg:") {
        url.to_owned()
    } else {
        format!("https://{url}")
    }
}

/// "https://example.com/" and "example.com" are the same address.
fn same_address(a: &str, b: &str) -> bool {
    fn bare(s: &str) -> String {
        let s = s.trim().to_ascii_lowercase();
        let s = s.split_once("://").map_or(s.as_str(), |(_, rest)| rest).to_owned();
        let s = s.strip_prefix("www.").unwrap_or(&s).to_owned();
        s.trim_end_matches('/').to_owned()
    }
    bare(a) == bare(b)
}

/// The links of a message, in order, without overlaps.
fn spans<'a>(text: &str, entities: &'a [Entity]) -> Vec<(usize, usize, String, &'a Entity)> {
    let mut out: Vec<(usize, usize, String, &Entity)> = Vec::new();
    let mut sorted: Vec<&Entity> = entities.iter().filter(|e| is_link(&e.kind)).collect();
    sorted.sort_by_key(|e| e.offset);
    for entity in sorted {
        let Some((start, end)) = byte_range(text, entity.offset, entity.length) else { continue };
        if out.last().is_some_and(|(_, last_end, _, _)| start < *last_end) {
            continue;
        }
        if let Some(target) = target(entity, &text[start..end]) {
            out.push((start, end, target, entity));
        }
    }
    out
}

/// The links to offer in the message menu.
pub fn links(m: &MessageRow) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    for (start, end, _, entity) in spans(&m.text, &m.entities) {
        let shown = m.text[start..end].trim().to_owned();
        let copy = match entity.kind.as_str() {
            "textUrl" => entity.target.clone().unwrap_or(shown),
            "url" => with_scheme(&shown),
            "mentionName" => continue,
            _ => shown,
        };
        if !out.iter().any(|l| l.copy == copy) {
            out.push(Link { copy });
        }
    }
    out
}

/// "Копировать ссылку" (`link-N` is the N-th link of the menu).
pub fn copy_link(id: i32, action: &str) {
    let Some(index) = action.strip_prefix("link-").and_then(|n| n.parse::<usize>().ok()) else { return };
    let Some(Some(row)) = with_app(|app| app.messages.iter().find(|m| m.id == id).cloned()) else { return };
    let Some(link) = links(&row).into_iter().nth(index) else { return };
    if let Some(ui) = ui() {
        ui.invoke_copy_text(link.copy.into());
    }
    crate::menus::toast(tr!("Link copied"));
}

/// The text with its links and styles as markdown for `StyledText`, or
/// `None` when the message has neither (it is then drawn as plain text,
/// which is cheaper).
#[cfg(test)]
pub fn markdown(text: &str, entities: &[Entity]) -> Option<String> {
    message_markdown(text, entities, false)
}

pub fn message_markdown(text: &str, entities: &[Entity], revealed: bool) -> Option<String> {
    let spoilers = if revealed { Vec::new() } else { spoiler_ranges(text, entities) };
    let mut spans: Vec<(usize, usize, String, bool)> = spans(text, entities).into_iter()
        .filter(|(start, end, _, _)| !spoilers.iter().any(|&(a, b)| *start < b && *end > a))
        .map(|(start, end, target, _)| (start, end, target, false))
        .collect();
    for (start, end) in spoilers {
        let mut at = start;
        for line in text[start..end].split_inclusive('\n') {
            let body = line.trim_end_matches('\n');
            if !body.is_empty() {
                spans.push((at, at + body.len(), "oxi-spoiler".to_owned(), true));
            }
            at += line.len();
        }
    }
    spans.sort_by_key(|(start, ..)| *start);
    let styles: Vec<(usize, usize, &str)> = entities
        .iter()
        .filter(|e| is_style(&e.kind))
        .filter_map(|e| byte_range(text, e.offset, e.length).map(|(s, e2)| (s, e2, e.kind.as_str())))
        .collect();
    if spans.is_empty() && styles.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() * 2);
    let mut at = 0;
    for (start, end, target, spoiler) in spans {
        styled_into(&mut out, text, at, start, &styles, true);
        out.push('[');
        if spoiler {
            mask_spoiler(&mut out, text[start..end].trim());
        } else {
            styled_into(&mut out, text, start, end, &styles, false);
        }
        out.push_str("](<");
        out.push_str(&escape_target(&target));
        out.push_str(">)");
        at = end;
    }
    styled_into(&mut out, text, at, text.len(), &styles, at == 0);
    Some(out)
}

/// `text[from..to]` escaped, with markdown marks opened and closed where
/// the styles change. The text is cut at every style edge and line break;
/// open marks are kept as a stack, so overlapping entities still nest. A
/// mark never touches whitespace (spaces go outside it), and next to
/// punctuation it gets a zero-width space, so it stays "flanking" in
/// CommonMark terms and parses.
fn styled_into(out: &mut String, text: &str, from: usize, to: usize, styles: &[(usize, usize, &str)], may_start_line: bool) {
    const MARKS: [(&str, &str, &str); 4] = [("underline", "<u>", "</u>"), ("strike", "~~", "~~"), ("bold", "**", "**"), ("italic", "*", "*")];
    let mut cuts: Vec<usize> = vec![from, to];
    cuts.extend(styles.iter().flat_map(|&(s, e, _)| [s, e]).filter(|&c| c > from && c < to));
    cuts.extend(text[from..to].match_indices('\n').map(|(i, _)| from + i + 1).filter(|&c| c < to));
    cuts.sort_unstable();
    cuts.dedup();
    let mut open: Vec<usize> = Vec::new();
    // Whitespace that ended the previous piece, written once we know
    // whether marks close before it.
    let mut pending = String::new();
    let mut last_char = None;
    let close = |out: &mut String, open: &mut Vec<usize>, keep: usize, last: Option<char>| {
        if open.len() > keep && last.is_some_and(|c| c.is_ascii_punctuation()) {
            out.push('\u{200B}');
        }
        while open.len() > keep {
            out.push_str(MARKS[open.pop().unwrap()].2);
        }
    };
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let line_start = (a == 0 && may_start_line) || (a > 0 && text[..a].ends_with('\n'));
        let piece = &text[a..b];
        let on = |kind: &str| styles.iter().any(|&(s, e, k)| k == kind && s <= a && e >= b);
        let want: Vec<usize> = (0..MARKS.len()).filter(|&i| on(MARKS[i].0)).collect();
        let code = (on("code") || on("pre")) && !piece.contains('`');
        let body = piece.trim();
        if body.is_empty() {
            // Only spaces or a line break: they stay inside the open marks
            // unless the marks end here.
            pending.push_str(piece);
            continue;
        }
        let keep = open.iter().zip(&want).take_while(|(x, y)| x == y).count();
        close(out, &mut open, keep, last_char);
        escape_into(out, &pending, false);
        pending.clear();
        let lead = &piece[..piece.len() - piece.trim_start().len()];
        escape_into(out, lead, line_start);
        if open.len() < want.len() {
            for &i in &want[open.len()..] {
                out.push_str(MARKS[i].1);
                open.push(i);
            }
            if body.starts_with(|c: char| c.is_ascii_punctuation()) && !code {
                out.push('\u{200B}');
            }
        }
        if code {
            out.push('`');
            out.push_str(body);
            out.push('`');
        } else {
            escape_into(out, body, false);
        }
        last_char = body.chars().last().filter(|_| !code);
        pending.push_str(&piece[lead.len() + body.len()..]);
    }
    close(out, &mut open, 0, last_char);
    escape_into(out, &pending, false);
}

/// Markdown-safe text: every ASCII punctuation character escaped, leading
/// spaces kept (as no-break spaces), empty lines kept (as a zero-width space,
/// since a blank line would only end the paragraph).
fn escape_into(out: &mut String, text: &str, mut line_start: bool) {
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => {
                if line_start {
                    out.push('\u{200B}');
                }
                out.push('\n');
                line_start = true;
                continue;
            }
            ' ' | '\t' if line_start => {
                // Still at the start of the line: the next space too.
                out.push('\u{00A0}');
                continue;
            }
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
        line_start = false;
    }
}

/// A link target inside `<…>`: no line breaks or angle brackets.
fn escape_target(target: &str) -> String {
    let mut out = String::with_capacity(target.len());
    for ch in target.chars() {
        match ch {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            '\n' | '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Asks before opening an address the user has not seen (hidden links,
/// inline buttons, bot answers).
pub fn confirm_url(url: &str) {
    open(&format!("oxi-hidden:{url}"));
}

/// A click on a link.
fn open(target: &str) {
    if let Some(url) = target.strip_prefix("oxi-hidden:") {
        let shown = url.to_owned();
        let url = url.to_owned();
        crate::menus::confirm(&tr!("Open the link?"), &shown, &tr!("Open"), "", move |_| open_url(&url));
    } else if let Some(name) = target.strip_prefix("oxi-mention:") {
        open_username(name.to_owned(), None);
    } else if let Some(id) = target.strip_prefix("oxi-user:") {
        if let Ok(id) = id.parse::<i64>() {
            crate::open_chat(id);
        }
    } else if let Some(tag) = target.strip_prefix("oxi-tag:") {
        // As in Telegram Desktop: the hashtag is searched in this chat.
        if let Some(ui) = ui() {
            ui.invoke_search_in_chat(tag.into());
        }
    } else {
        open_url(target);
    }
}

/// t.me/name and tg://resolve?domain=name open the chat in Rustgram; other
/// addresses go to the browser.
pub fn open_url(url: &str) {
    if let Some(name) = telegram_username(url) {
        open_username(name, Some(url.to_owned()));
        return;
    }
    browse(url);
}

/// The @username a Telegram link points to.
fn telegram_username(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower.split_once("://").map_or(lower.as_str(), |(_, r)| r);
    if let Some(query) = rest.strip_prefix("resolve?") {
        return query.split('&').find_map(|p| p.strip_prefix("domain=")).map(str::to_owned);
    }
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = rest.strip_prefix("t.me/").or_else(|| rest.strip_prefix("telegram.me/"))?;
    let name = path.split(['/', '?', '#']).next()?;
    // Invites (+…, joinchat) and service paths are not usernames.
    let valid = name.len() >= 4
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(name, "joinchat" | "addstickers" | "addemoji" | "share" | "proxy" | "socks" | "setlanguage");
    // A link to a post (t.me/name/123) still opens the chat.
    valid.then(|| name.to_owned())
}

/// Opens the chat of @name, or the link (or t.me/name) in the browser when
/// the name does not resolve.
fn open_username(name: String, fallback: Option<String>) {
    let query = name.clone();
    run(async move { actions::resolve_username(tg(), &query).await }, move |result| match result {
        Ok(chat) => {
            with_app(|app| crate::search::remember_stranger(app, &chat));
            crate::open_chat(chat.id);
        }
        Err(err) if err.code == "USERNAME_NOT_OCCUPIED" || err.code == "USERNAME_INVALID" => {
            browse(&fallback.unwrap_or_else(|| format!("https://t.me/{name}")));
        }
        Err(err) => crate::menus::toast(&format::error(&err)),
    });
}

/// The system's browser.
fn browse(url: &str) {
    let lower = url.to_ascii_lowercase();
    // Only web and mail addresses: never a local file or program.
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        crate::menus::toast(tr!("This link cannot be opened"));
        return;
    }
    #[cfg(windows)]
    let result: Result<(), ()> = {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{PCWSTR, w};
        let wide: Vec<u16> = std::ffi::OsStr::new(url).encode_wide().chain(Some(0)).collect();
        let code = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
        if code.0 as usize > 32 { Ok(()) } else { Err(()) }
    };
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn().map(drop).map_err(drop);
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(url).spawn().map(drop).map_err(drop);
    if result.is_err() {
        crate::menus::toast(tr!("Could not open the browser"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoiler_masks_links_at_utf16_offsets_until_revealed() {
        let text = "🌟 example.org\nsecret";
        let entities = [
            Entity { kind: "url".into(), offset: 3, length: 11, target: None },
            Entity { kind: "spoiler".into(), offset: 3, length: 18, target: None },
        ];
        let hidden = message_markdown(text, &entities, false).unwrap();
        assert_eq!(hidden.matches("oxi-spoiler").count(), 2);
        assert!(!hidden.contains("example.org") && !hidden.contains("secret"));
        let revealed = message_markdown(text, &entities, true).unwrap();
        assert!(revealed.contains("https://example.org") && revealed.contains("secret"));
    }


    fn entity(kind: &str, offset: i32, length: i32, target: Option<&str>) -> Entity {
        Entity { kind: kind.into(), offset, length, target: target.map(Into::into) }
    }

    #[test]
    fn plain_text_has_no_markdown() {
        assert_eq!(markdown("hello *world*", &[]), None);
    }

    #[test]
    fn styles_become_markdown() {
        assert_eq!(markdown("bold", &[entity("bold", 0, 4, None)]).as_deref(), Some("**bold**"));
        // Overlapping bold and italic are cut into pieces that nest.
        let md = markdown("ab cd", &[entity("bold", 0, 5, None), entity("italic", 3, 2, None)]).unwrap();
        assert_eq!(md, "**ab *cd***");
        assert_eq!(markdown("x = 1", &[entity("code", 0, 5, None)]).as_deref(), Some("`x = 1`"));
        assert_eq!(markdown("\"hi\"", &[entity("strike", 0, 4, None)]).as_deref(), Some("~~\u{200B}\\\"hi\\\"\u{200B}~~"));
        for (text, kind) in [("\"quoted\" word", "bold"), ("a, b.", "italic"), ("under", "underline"), ("two\nlines", "bold")] {
            let md = markdown(text, &[entity(kind, 0, text.encode_utf16().count() as i32, None)]).unwrap();
            assert!(slint::StyledText::from_markdown(&md).is_ok(), "{text:?} -> {md:?}");
        }
    }

    #[test]
    fn links_and_escaping() {
        let text = "see example.com, *now*";
        let md = markdown(text, &[entity("url", 4, 11, None)]).unwrap();
        assert_eq!(md, "see [example\\.com](<https://example.com>)\\, \\*now\\*");
    }

    #[test]
    fn hidden_link_asks() {
        let md = markdown("click here", &[entity("textUrl", 6, 4, Some("https://x.org/a"))]).unwrap();
        assert!(md.ends_with("[here](<oxi-hidden:https://x.org/a>)"));
        // Text equal to the address opens directly.
        let md = markdown("x.org/a", &[entity("textUrl", 0, 7, Some("https://x.org/a"))]).unwrap();
        assert!(md.contains("(<https://x.org/a>)"));
    }

    #[test]
    fn utf16_offsets() {
        // "😀 " is 3 UTF-16 units.
        let md = markdown("😀 @name!", &[entity("mention", 3, 5, None)]).unwrap();
        assert_eq!(md, "😀 [\\@name](<oxi-mention:name>)\\!");
    }

    #[test]
    fn lines_survive() {
        let md = markdown("a\n\n  b #tag", &[entity("hashtag", 7, 4, None)]).unwrap();
        assert_eq!(md, "a\n\u{200B}\n\u{00A0}\u{00A0}b [\\#tag](<oxi-tag:#tag>)");
        let parsed = slint::StyledText::from_markdown(&md);
        assert!(parsed.is_ok(), "{parsed:?}");
    }

    #[test]
    fn markdown_parses_for_awkward_text() {
        for text in ["1. list", "# head", "> quote", "    code", "<b>html</b>", "a\n===", "`x`", "[a](b)", "- item"] {
            let full = format!("{text} t.me/x");
            let offset = full.encode_utf16().count() as i32 - 6;
            let md = markdown(&full, &[entity("url", offset, 6, None)]).unwrap();
            assert!(slint::StyledText::from_markdown(&md).is_ok(), "{text:?} -> {md:?}");
        }
    }

    #[test]
    fn telegram_links() {
        assert_eq!(telegram_username("https://t.me/durov").as_deref(), Some("durov"));
        assert_eq!(telegram_username("t.me/durov/123").as_deref(), Some("durov"));
        assert_eq!(telegram_username("tg://resolve?domain=durov").as_deref(), Some("durov"));
        assert_eq!(telegram_username("https://t.me/+AbCdEf"), None);
        assert_eq!(telegram_username("https://t.me/joinchat/abc"), None);
        assert_eq!(telegram_username("https://example.com/durov"), None);
    }
}
