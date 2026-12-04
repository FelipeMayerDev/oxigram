use oxigram_core::store::chats::Entity;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Link,
}

impl Format {
    pub fn entity_kind(self) -> &'static str {
        match self {
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Strike => "strike",
            Self::Code => "code",
            Self::Link => "textUrl",
        }
    }
}

#[derive(Clone, Default)]
pub struct Draft {
    pub text: String,
    pub entities: Vec<Entity>,
    pub selection: (usize, usize),
    pub active: Vec<Format>,
    pub inactive: Vec<Format>,
    pub active_link: Option<String>,
    pub link_open: bool,
    pub link_url: String,
    pub link_selection: (usize, usize),
    pub link_focus_pending: bool,
}

impl Draft {
    pub fn has_content(&self) -> bool {
        !self.text.is_empty() || !self.entities.is_empty() || !self.active.is_empty()
    }

    pub fn is_active(&self, format: Format) -> bool {
        let (start, end) = sorted(self.selection);
        if start == end {
            if self.active.contains(&format) {
                return true;
            }
            if self.inactive.contains(&format) {
                return false;
            }
            let point = char_to_utf16(&self.text, start);
            return self.entities.iter().any(|entity| {
                entity.kind == format.entity_kind()
                    && entity.offset <= point
                    && point <= entity.offset.saturating_add(entity.length)
            });
        }
        let (start, end) = char_range_to_utf16(&self.text, start, end);
        is_covered(&self.entities, format.entity_kind(), start, end)
    }

    pub fn toggle(&mut self, format: Format) {
        let (start, end) = sorted(self.selection);
        if start == end {
            if self.is_active(format) {
                self.active.retain(|active| *active != format);
                if !self.inactive.contains(&format) {
                    self.inactive.push(format);
                }
                if format == Format::Link {
                    self.active_link = None;
                }
            } else {
                self.inactive.retain(|inactive| *inactive != format);
                if !self.active.contains(&format) {
                    self.active.push(format);
                }
            }
            return;
        }

        let (start, end) = char_range_to_utf16(&self.text, start, end);
        if is_covered(&self.entities, format.entity_kind(), start, end) {
            subtract_entity_range(&mut self.entities, format.entity_kind(), start, end);
        } else {
            self.entities.push(Entity {
                kind: format.entity_kind().to_owned(),
                offset: start,
                length: end - start,
                target: None,
            });
            normalize_entities(&mut self.entities);
        }
    }

    pub fn apply_link(&mut self, url: &str, selection: (usize, usize)) {
        let url = normalize_url(url);
        if url.is_empty() {
            return;
        }
        let (start, end) = sorted(selection);
        if start == end {
            self.active_link = Some(url);
            self.inactive.retain(|format| *format != Format::Link);
            if !self.active.contains(&Format::Link) {
                self.active.push(Format::Link);
            }
            return;
        }

        let (start, end) = char_range_to_utf16(&self.text, start, end);
        subtract_entity_range(&mut self.entities, "textUrl", start, end);
        self.entities.push(Entity {
            kind: "textUrl".to_owned(),
            offset: start,
            length: end - start,
            target: Some(url),
        });
        normalize_entities(&mut self.entities);
    }

    pub fn link_url_for_selection(&self) -> Option<String> {
        let (start, end) = sorted(self.selection);
        let (start, end) = if start == end {
            let point = char_to_utf16(&self.text, start);
            (point, point)
        } else {
            char_range_to_utf16(&self.text, start, end)
        };
        let existing = self
            .entities
            .iter()
            .find(|entity| {
                if entity.kind != "textUrl" {
                    return false;
                }
                let Some(entity_end) = entity.offset.checked_add(entity.length) else {
                    return false;
                };
                if start == end {
                    entity.offset <= start && start <= entity_end
                } else {
                    entity.offset <= start && end <= entity_end
                }
            })
            .and_then(|entity| entity.target.clone());
        existing.or_else(|| {
            if start == end {
                self.active_link.clone()
            } else {
                None
            }
        })
    }

    pub fn insert_at_selection(&mut self, inserted: &str) {
        if inserted.is_empty() {
            return;
        }
        let (start, end) = sorted(self.selection);
        let start_byte = char_to_byte(&self.text, start);
        let end_byte = char_to_byte(&self.text, end);
        let mut updated = self.text.clone();
        updated.replace_range(start_byte..end_byte, inserted);
        let cursor = start + inserted.chars().count();
        self.sync_text_edit(&updated, (cursor, cursor));
    }

    pub fn sync_text_edit(&mut self, updated: &str, selection: (usize, usize)) {
        let old_text = self.text.clone();
        let (old_start, old_end, new_end) = changed_char_range(&old_text, updated);
        let (old_start_units, old_end_units) = char_range_to_utf16(&old_text, old_start, old_end);
        let new_end_units = char_to_utf16(updated, new_end);
        let delta = new_end_units - old_end_units;

        let mut transformed = Vec::new();
        for entity in &self.entities {
            let entity_start = entity.offset;
            let Some(entity_end) = entity.offset.checked_add(entity.length) else {
                continue;
            };

            let inserted_length = new_end_units - old_start_units;
            let inherited_format = format_for_entity_kind(&entity.kind);
            if old_start_units == old_end_units
                && inserted_length > 0
                && entity_start <= old_start_units
                && old_start_units <= entity_end
                && !inherited_format.is_some_and(|format| self.inactive.contains(&format))
            {
                let mut extended = entity.clone();
                extended.length = extended.length.saturating_add(inserted_length);
                transformed.push(extended);
            } else if old_end_units <= entity_start {
                let mut shifted = entity.clone();
                shifted.offset = shifted.offset.saturating_add(delta);
                transformed.push(shifted);
            } else if old_start_units >= entity_end {
                transformed.push(entity.clone());
            } else {
                if entity_start < old_start_units {
                    let mut left = entity.clone();
                    left.length = old_start_units - entity_start;
                    transformed.push(left);
                }
                if entity_end > old_end_units {
                    let mut right = entity.clone();
                    right.offset = new_end_units;
                    right.length = entity_end - old_end_units;
                    transformed.push(right);
                }
                // Replacing text within a formatted span keeps the replacement
                // inside that span, including insertions at its boundaries.
                if entity_start <= old_start_units && old_end_units <= entity_end {
                    let inserted_length = new_end_units - old_start_units;
                    if inserted_length > 0 {
                        let mut middle = entity.clone();
                        middle.offset = old_start_units;
                        middle.length = inserted_length;
                        transformed.push(middle);
                    }
                }
            }
        }

        let (active_start, active_end) = char_range_to_utf16(updated, old_start, new_end);
        if active_end > active_start {
            for format in &self.inactive {
                subtract_entity_range(
                    &mut transformed,
                    format.entity_kind(),
                    active_start,
                    active_end,
                );
            }
            for format in &self.active {
                if *format == Format::Link {
                    if let Some(url) = &self.active_link {
                        transformed.push(Entity {
                            kind: "textUrl".to_owned(),
                            offset: active_start,
                            length: active_end - active_start,
                            target: Some(url.clone()),
                        });
                    }
                } else {
                    transformed.push(Entity {
                        kind: format.entity_kind().to_owned(),
                        offset: active_start,
                        length: active_end - active_start,
                        target: None,
                    });
                }
            }
        }

        self.text.clear();
        self.text.push_str(updated);
        self.entities = transformed;
        normalize_entities(&mut self.entities);
        let char_count = self.text.chars().count();
        self.selection = (selection.0.min(char_count), selection.1.min(char_count));
    }
}

pub fn normalize_url(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        String::new()
    } else if value.starts_with("https://") || value.starts_with("http://") {
        value.to_owned()
    } else {
        format!("https://{value}")
    }
}

fn sorted(range: (usize, usize)) -> (usize, usize) {
    if range.0 <= range.1 { range } else { (range.1, range.0) }
}

fn format_for_entity_kind(kind: &str) -> Option<Format> {
    match kind {
        "bold" => Some(Format::Bold),
        "italic" => Some(Format::Italic),
        "underline" => Some(Format::Underline),
        "strike" => Some(Format::Strike),
        "code" | "pre" => Some(Format::Code),
        "textUrl" => Some(Format::Link),
        _ => None,
    }
}

fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn char_to_utf16(text: &str, index: usize) -> i32 {
    text.chars()
        .take(index)
        .map(char::len_utf16)
        .sum::<usize>() as i32
}

fn char_range_to_utf16(text: &str, start: usize, end: usize) -> (i32, i32) {
    let start = start.min(text.chars().count());
    let end = end.min(text.chars().count());
    (char_to_utf16(text, start), char_to_utf16(text, end))
}

fn changed_char_range(before: &str, after: &str) -> (usize, usize, usize) {
    let before_chars: Vec<char> = before.chars().collect();
    let after_chars: Vec<char> = after.chars().collect();
    let mut start = 0;
    while start < before_chars.len()
        && start < after_chars.len()
        && before_chars[start] == after_chars[start]
    {
        start += 1;
    }
    let mut suffix = 0;
    while suffix < before_chars.len() - start
        && suffix < after_chars.len() - start
        && before_chars[before_chars.len() - 1 - suffix]
            == after_chars[after_chars.len() - 1 - suffix]
    {
        suffix += 1;
    }
    (
        start,
        before_chars.len() - suffix,
        after_chars.len() - suffix,
    )
}

fn is_covered(entities: &[Entity], kind: &str, start: i32, end: i32) -> bool {
    let mut ranges: Vec<_> = entities
        .iter()
        .filter(|entity| entity.kind == kind)
        .filter_map(|entity| {
            entity
                .offset
                .checked_add(entity.length)
                .map(|entity_end| (entity.offset, entity_end))
        })
        .collect();
    ranges.sort_unstable();
    let mut covered = start;
    for (range_start, range_end) in ranges {
        if range_end <= covered || range_start > covered {
            continue;
        }
        covered = covered.max(range_end);
        if covered >= end {
            return true;
        }
    }
    false
}

fn subtract_entity_range(entities: &mut Vec<Entity>, kind: &str, start: i32, end: i32) {
    let mut kept = Vec::new();
    for entity in entities.drain(..) {
        let entity_end = entity.offset.saturating_add(entity.length);
        if entity.kind != kind || entity_end <= start || entity.offset >= end {
            kept.push(entity);
            continue;
        }
        if entity.offset < start {
            let mut left = entity.clone();
            left.length = start - entity.offset;
            kept.push(left);
        }
        if entity_end > end {
            let mut right = entity;
            right.offset = end;
            right.length = entity_end - end;
            kept.push(right);
        }
    }
    *entities = kept;
}

fn normalize_entities(entities: &mut Vec<Entity>) {
    entities.retain(|entity| entity.length > 0 && entity.offset >= 0);
    entities.sort_by(|a, b| {
        (a.kind.as_str(), a.target.as_deref(), a.offset)
            .cmp(&(b.kind.as_str(), b.target.as_deref(), b.offset))
    });
    let mut merged: Vec<Entity> = Vec::with_capacity(entities.len());
    for entity in entities.drain(..) {
        if let Some(previous) = merged.last_mut()
            && previous.kind == entity.kind
            && previous.target == entity.target
            && previous.offset.saturating_add(previous.length) >= entity.offset
        {
            let end = entity.offset.saturating_add(entity.length);
            previous.length = previous
                .offset
                .saturating_add(previous.length)
                .max(end)
                - previous.offset;
        } else {
            merged.push(entity);
        }
    }
    merged.sort_by_key(|entity| (entity.offset, entity.length));
    *entities = merged;
}
