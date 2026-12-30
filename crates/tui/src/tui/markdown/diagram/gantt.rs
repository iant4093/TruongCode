//! Compact Gantt charts with deterministic UTC dates. Dependencies always
//! reference completed definitions, so resolution takes one bounded pass.
mod dates;
#[cfg(test)]
mod tests;

use super::{
    labels,
    layout::{cells, ink, pad, wrap},
    Theme, MAX_BYTES,
};
use ratatui::{style::Color, text::Line};
use std::collections::BTreeMap;

pub(super) struct Schedule {
    title: Option<String>,
    entries: Vec<Entry>,
    range: (i64, i64),
    axis: (String, String),
}

enum Entry {
    Section(String),
    Task(Task),
}

struct Task {
    label: String,
    start: i64,
    end: i64,
    flags: Flags,
}

#[derive(Default)]
struct Flags {
    active: bool,
    critical: bool,
    done: bool,
    milestone: bool,
    vertical: bool,
}

impl Flags {
    fn parse(fields: &mut &[&str]) -> Option<Self> {
        let mut flags = Self::default();
        while let Some((name, rest)) = fields.split_first() {
            let value = match name.to_ascii_lowercase().as_str() {
                "active" => &mut flags.active,
                "done" => &mut flags.done,
                "crit" => &mut flags.critical,
                "milestone" => &mut flags.milestone,
                "vert" => &mut flags.vertical,
                _ => break,
            };
            if std::mem::replace(value, true) {
                return None;
            }
            *fields = rest;
        }
        (!(flags.active && flags.done)).then_some(flags)
    }

    fn color(&self, theme: &Theme) -> Color {
        if self.critical {
            theme.error
        } else if self.done {
            theme.success
        } else if self.active || self.milestone {
            theme.accent
        } else {
            theme.text
        }
    }

    fn caption(&self, mut label: String) -> String {
        for (flag, name) in [
            (self.critical, "crit"),
            (self.done, "done"),
            (self.active, "active"),
            (self.milestone, "milestone"),
            (self.vertical, "vert"),
        ] {
            if flag {
                label.push_str(&format!(" [{name}]"));
            }
        }
        label
    }
}

fn start(value: &str, format: &str, ends: &BTreeMap<String, i64>) -> Option<i64> {
    if let Some((prefix, ids)) = value.split_once(char::is_whitespace) {
        if prefix.eq_ignore_ascii_case("after") {
            let mut latest = None;
            for id in ids.split_whitespace() {
                let end = *ends.get(id)?;
                latest = Some(latest.map_or(end, |prior: i64| prior.max(end)));
            }
            return latest;
        }
    }
    dates::instant(value, format)
}

fn task(row: &str, format: &str, ends: &mut BTreeMap<String, i64>) -> Option<Task> {
    let (name, fields) = row.split_once(':')?;
    let fields = fields.split(',').map(str::trim).collect::<Vec<_>>();
    let mut rest = fields.as_slice();
    let flags = Flags::parse(&mut rest)?;
    let (key, from, to) = match *rest {
        [from, to] => (None, from, to),
        [id, from, to] => {
            let mut id = id;
            let key = labels::identifier(&mut id)?;
            if !id.is_empty() || ends.contains_key(key) {
                return None;
            }
            (Some(key), from, to)
        }
        _ => return None,
    };
    let start = start(from, format, ends)?;
    let end = if let Some(length) = dates::duration(to) {
        start.checked_add(length)?
    } else {
        dates::instant(to, format)?
    };
    if end < start {
        return None;
    }
    if let Some(id) = key {
        ends.insert(id.to_owned(), end);
    }
    let label = flags.caption(labels::label(name)?);
    Some(Task {
        label,
        start,
        end,
        flags,
    })
}

pub(super) fn parse(rows: &[&str]) -> Option<Schedule> {
    let mut title = None;
    let mut date = None;
    let mut axis = None;
    let mut entries = Vec::new();
    let mut ends = BTreeMap::new();
    let mut first = i64::MAX;
    let mut last = i64::MIN;
    for row in rows {
        let (directive, value) = row.split_once(char::is_whitespace).unwrap_or((row, ""));
        match directive.to_ascii_lowercase().as_str() {
            "title" if title.is_none() && entries.is_empty() => title = Some(labels::label(value)?),
            "dateformat" if date.is_none() && entries.is_empty() => date = Some(value.trim()),
            "axisformat" if axis.is_none() && entries.is_empty() => {
                axis = Some(labels::label(value)?)
            }
            "section" if !matches!(entries.last(), Some(Entry::Section(_))) => {
                entries.push(Entry::Section(labels::label(value)?));
            }
            "title" | "section" | "dateformat" | "axisformat" | "tickinterval" | "excludes"
            | "todaymarker" => return None,
            _ => {
                let item = task(row, date.unwrap_or("YYYY-MM-DD"), &mut ends)?;
                first = first.min(item.start);
                last = last.max(item.end);
                entries.push(Entry::Task(item));
            }
        }
    }
    if !matches!(entries.last(), Some(Entry::Task(_))) {
        return None;
    }
    let format = axis.as_deref().unwrap_or(
        if last.saturating_sub(first) < 86_400_000 && first != last {
            "%Y-%m-%d %H:%M:%S"
        } else {
            "%Y-%m-%d"
        },
    );
    let axis = (dates::stamp(first, format)?, dates::stamp(last, format)?);
    let schedule = Schedule {
        title,
        entries,
        range: (first, last),
        axis,
    };
    (schedule.text().len() <= MAX_BYTES).then_some(schedule)
}

impl Schedule {
    pub(super) fn text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(title) = &self.title {
            parts.push(title.as_str());
        }
        parts.push(&self.axis.0);
        if self.range.0 != self.range.1 {
            parts.push(&self.axis.1);
        }
        parts.extend(self.entries.iter().map(|entry| match entry {
            Entry::Section(title) => title.as_str(),
            Entry::Task(task) => task.label.as_str(),
        }));
        parts.join("\n")
    }

    pub(super) fn fits(&self, width: usize) -> bool {
        width >= 8
    }

    fn column(&self, instant: i64, width: usize) -> usize {
        let (first, last) = self.range;
        if first == last {
            return 0;
        }
        let span = last - first;
        // The parser accepts only four-digit UTC years, and the parent
        // caps width at 240, so this product fits in i64.
        (((instant - first) * (width - 1) as i64 + span / 2) / span) as usize
    }

    pub(super) fn render(&self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if width == 0 {
            return lines;
        }
        let rows = |value: &str, color| {
            wrap(value, width)
                .into_iter()
                .map(move |line| Line::from(ink(line, color)))
        };
        if let Some(title) = &self.title {
            lines.extend(rows(title, theme.accent));
        }
        let size = self
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Task(t) => Some(cells(&t.label) + 2),
                _ => None,
            })
            .max()
            .unwrap_or_default();
        let indent = if size + 16 <= width && size <= width / 2 {
            size
        } else {
            0
        };
        let track = width - indent;
        let (left, right) = &self.axis;
        let length = cells(left) + cells(right);
        if self.range.0 != self.range.1 && length < track {
            lines.push(Line::from(vec![
                pad(indent),
                ink(left, theme.secondary),
                pad(track - length),
                ink(right, theme.secondary),
            ]));
        } else {
            lines.extend(rows(left, theme.secondary));
            if self.range.0 != self.range.1 {
                lines.extend(rows(right, theme.secondary));
            }
        }
        for entry in &self.entries {
            let task = match entry {
                Entry::Section(title) => {
                    lines.extend(rows(&format!("━ {title}"), theme.accent));
                    continue;
                }
                Entry::Task(task) => task,
            };
            let color = task.flags.color(theme);
            let mut spans = Vec::new();
            if indent > 0 {
                spans.push(ink(&task.label, color));
                spans.push(pad(indent - cells(&task.label)));
            } else {
                lines.extend(rows(&task.label, color));
            }
            let left = self.column(task.start, track);
            let right = if task.flags.milestone {
                left
            } else {
                self.column(task.end, track)
            };
            spans.push(ink("─".repeat(left), theme.muted));
            let mark = if task.flags.milestone || task.start == task.end {
                "◆".to_owned()
            } else {
                "━".repeat(right - left + 1)
            };
            spans.push(ink(mark, color));
            spans.push(ink("─".repeat(track - right - 1), theme.muted));
            lines.push(Line::from(spans));
        }
        lines
    }
}
