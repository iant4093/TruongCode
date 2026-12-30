//! Timelines share a vertical spine. When there is no room for columns,
//! keep events immediately below their period, indented under the marker.
use super::{
    labels,
    layout::{cells, ink, pad, wrap},
    Theme, MAX_ROWS,
};
use ratatui::text::Line;

pub(super) struct Timeline(Vec<Entry>);

enum Entry {
    Title(String),
    Section(String),
    Period(String),
    Event(String),
}

impl Entry {
    fn label(&self) -> &str {
        match self {
            Self::Title(s) | Self::Section(s) | Self::Period(s) | Self::Event(s) => s,
        }
    }
}

pub(super) fn header(input: &str) -> bool {
    let mut parts = input.split_whitespace();
    parts
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("timeline"))
        && parts
            .next()
            .is_none_or(|s| s.eq_ignore_ascii_case("td") || s.eq_ignore_ascii_case("lr"))
        && parts.next().is_none()
}

// Only a colon followed by whitespace (or end of line) separates
// fields. A quoted caption, time of day or apostrophe remains literal.
fn field(input: &mut Option<&str>) -> Option<String> {
    let text = input.take()?.trim();
    let quote = text.chars().next().filter(|ch| matches!(ch, '"' | '\''));
    let offset = match quote {
        Some(ch) => text[1..].find(ch)? + 2,
        None => 0,
    };
    let (value, rest) = text[offset..]
        .match_indices(':')
        .map(|(i, _)| offset + i)
        .find(|&i| text[i + 1..].is_empty() || text[i + 1..].starts_with(char::is_whitespace))
        .map_or((text, None), |i| (&text[..i], Some(&text[i + 1..])));
    *input = rest;
    let value = value.trim();
    if quote.is_some() && value.len() != offset {
        return None;
    }
    labels::label(if quote == Some('\'') {
        &value[1..offset - 1]
    } else {
        value
    })
}

pub(super) fn parse(rows: &[&str]) -> Option<Timeline> {
    let mut entries = Vec::new();
    let mut period = false;
    for row in rows {
        let (kind, title) = row.split_once(char::is_whitespace).unwrap_or((row, ""));
        if kind.eq_ignore_ascii_case("title") {
            if !entries.is_empty() {
                return None;
            }
            entries.push(Entry::Title(labels::label(title)?));
        } else if kind.eq_ignore_ascii_case("section") {
            if matches!(entries.last(), Some(Entry::Section(_))) {
                return None;
            }
            entries.push(Entry::Section(labels::label(title)?));
            period = false;
        } else {
            let mut fields = if let Some(rest) = row.strip_prefix(':') {
                if !period {
                    return None;
                }
                Some(rest)
            } else {
                let mut fields = Some(*row);
                entries.push(Entry::Period(field(&mut fields)?));
                period = true;
                fields
            };
            while fields.is_some() {
                if entries.len() >= MAX_ROWS {
                    return None;
                }
                entries.push(Entry::Event(field(&mut fields)?));
            }
        }
        if entries.len() > MAX_ROWS {
            return None;
        }
    }
    period.then_some(Timeline(entries))
}

impl Timeline {
    pub(super) fn text(&self) -> String {
        self.0
            .iter()
            .map(Entry::label)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn render(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let column = self
            .0
            .iter()
            .filter_map(|entry| match entry {
                Entry::Period(value) => Some(cells(value)),
                _ => None,
            })
            .max()
            .unwrap_or_default();
        let paired = column + 12 <= width && column <= width / 2;
        let mut lines = Vec::new();
        let mut entries = self.0.iter().peekable();
        while let Some(entry) = entries.next() {
            let label = entry.label();
            if paired && matches!(entry, Entry::Period(_)) {
                let mut first = true;
                loop {
                    let event = match entries.peek() {
                        Some(Entry::Event(value)) => {
                            entries.next();
                            Some(value.as_str())
                        }
                        _ if first => None,
                        _ => break,
                    };
                    let parts = event.map_or_else(
                        || vec![String::new()],
                        |text| wrap(text, width - column - 5),
                    );
                    for (i, part) in parts.into_iter().enumerate() {
                        let name = if first { label } else { "" };
                        let mark = if first {
                            " ● "
                        } else if i == 0 {
                            " ├ "
                        } else {
                            " │ "
                        };
                        lines.push(Line::from(vec![
                            pad(column - cells(name)),
                            ink(name, theme.accent),
                            ink(mark, theme.muted),
                            ink(
                                if i == 0 && event.is_some() {
                                    "─ "
                                } else {
                                    "  "
                                },
                                theme.muted,
                            ),
                            ink(part, theme.text),
                        ]));
                        first = false;
                    }
                }
                continue;
            }
            let (sign, color) = match entry {
                Entry::Title(_) => ("", theme.accent),
                Entry::Section(_) => ("━ ", theme.accent),
                Entry::Period(_) => ("● ", theme.accent),
                Entry::Event(_) => ("│ • ", theme.text),
            };
            let sign = if cells(sign) < width { sign } else { "" };
            let indent = cells(sign);
            for (i, part) in wrap(label, width - indent).into_iter().enumerate() {
                let prefix = if i == 0 {
                    ink(sign, theme.muted)
                } else {
                    pad(indent)
                };
                lines.push(Line::from(vec![prefix, ink(part, color)]));
            }
        }
        lines
    }
}
