//! Shared bounds and numbered rows for workspace excerpts and named
//! references. Keep the unnumbered rows too for multiline secret checks.
use super::{LocalContext, INVALID, UNSUPPORTED};

const MAX_LINES: usize = 200;
pub(crate) const SNIPPET_LIMIT: usize = 16 * 1024;

pub(super) const LARGE: &str = "Choose up to 200 lines and 16 KiB from a file up to 1 MiB.";
pub(super) const OUTSIDE: &str = "These lines are outside the file. Check the range.";
pub(super) const RANGE: &str = "Use NAME/file#7 or NAME/file#7-12 with up to 200 lines.";

pub(crate) fn unsafe_character(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lines {
    first: usize,
    through: Option<usize>,
}

impl Lines {
    pub(crate) fn bounded(first: u32, last: u32) -> Option<Self> {
        if first == 0 || last < first || (last - first) as usize >= MAX_LINES {
            return None;
        }
        Some(Self {
            first: first as usize,
            through: Some(last as usize),
        })
    }

    pub(crate) fn label(&self) -> String {
        let first = self.first;
        match self.through {
            Some(last) if last == first => format!("#{first}"),
            Some(last) => format!("#{first}-{last}"),
            None => format!("#{first}-"),
        }
    }

    pub(crate) fn parse(range: &str) -> Option<Self> {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let number = |v: &str| {
            if !v.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            v.parse::<usize>().ok().filter(|&n| n > 0)
        };
        let first = number(first)?;
        let through = if last.is_empty() {
            None
        } else {
            Some(number(last)?)
        };
        if through.is_some_and(|n| n < first || n - first >= MAX_LINES) {
            return None;
        }
        Some(Lines { first, through })
    }

    pub(crate) fn select(
        self,
        raw: &str,
        unsupported: &'static str,
        large: &'static str,
    ) -> Result<Passage, &'static str> {
        let mut body = String::new();
        let mut plain = String::new();
        let mut last = 0;
        for (index, line) in raw.lines().enumerate().skip(self.first - 1) {
            let number = index + 1;
            if self.through.is_some_and(|end| number > end) {
                break;
            }
            if number - self.first >= MAX_LINES || body.len() + line.len() > SNIPPET_LIMIT {
                return Err(large);
            }
            if line.chars().any(|ch| ch != '\t' && unsafe_character(ch)) {
                return Err(unsupported);
            }
            body.push_str(&format!("{number}: {line}\n"));
            plain.push_str(line);
            plain.push('\n');
            last = number;
        }
        if last == 0 || self.through.is_some_and(|end| last != end) {
            return Err(OUTSIDE);
        }

        Ok(Passage {
            body,
            plain,
            first: self.first,
            last,
        })
    }
}

pub(crate) struct Passage {
    pub(crate) first: usize,
    pub(crate) last: usize,
    pub(crate) body: String,
    pub(crate) plain: String,
}

/// Relative reference names already forbid literal '#'. Only an
/// explicit, closed span may be removed before component validation.
pub(super) fn split(spec: &str) -> Result<(&str, Option<Lines>), &'static str> {
    let Some((path, suffix)) = spec.split_once('#') else {
        return Ok((spec, None));
    };
    if path.ends_with('/') || !path.contains('/') {
        return Err(INVALID);
    }
    Ok((path, Some(closed(suffix)?)))
}

pub(super) fn closed(suffix: &str) -> Result<Lines, &'static str> {
    if suffix.split('-').any(|part| part.starts_with('0')) {
        return Err(RANGE);
    }
    let lines = Lines::parse(suffix)
        .filter(|lines| {
            lines
                .through
                .is_some_and(|end| end <= super::MAX_CONTEXT_BYTES)
        })
        .ok_or(RANGE)?;
    Ok(lines)
}

impl Lines {
    pub(super) fn project(
        self,
        value: &LocalContext,
    ) -> Result<(LocalContext, String), &'static str> {
        let raw = value.text().trim_start_matches('\u{feff}');
        let passage = self.select(raw, UNSUPPORTED, LARGE)?;
        // Keep the line span visible even for a maximum-length basename.
        let label = self.label();
        let available = opencode_core::image::MAX_IMAGE_NAME_CHARS.saturating_sub(label.len());
        let mut name = value.name().chars().take(available).collect::<String>();
        if name.len() < value.name().len() {
            name.pop();
            name.push('…');
        }
        name.push_str(&label);
        let context = LocalContext::file(&name, passage.body).map_err(|_| UNSUPPORTED)?;
        if context.formatted().len() > SNIPPET_LIMIT {
            return Err(LARGE);
        }
        Ok((context, passage.plain))
    }
}
