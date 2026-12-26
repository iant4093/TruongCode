//! Resolve a bounded set of plain reference links for one message. Edits
//! target source offsets once, never recursively generated Markdown. The
//! ordinary inline renderer shows the label AND the original destination.
//! No destination is opened or converted into a terminal control sequence.
use super::{fence_closing, fence_open};
use std::{collections::BTreeMap, ops::Range};

#[cfg(test)]
mod tests;

const MAX_MESSAGE: usize = 128 * 1024;
const MAX_LABEL: usize = 1024;
const MAX_URL: usize = 2048;
const MAX_DEFINITIONS: usize = 128;
const MAX_CANDIDATES: usize = 1024;
const MAX_LINKS: usize = 256;
const MAX_ADDED: usize = 64 * 1024;

struct Definition<'a> {
    row: Range<usize>,
    url: &'a str,
    used: bool,
}

#[derive(Default)]
struct Document<'a> {
    definitions: BTreeMap<String, Definition<'a>>,
    uses: Vec<(Range<usize>, &'a str)>,
}

fn key(label: &str) -> Option<String> {
    if label.len() > MAX_LABEL || label.contains(['[', ']', '\\', '`', '|']) {
        return None;
    }
    // Like Find, unify lower-case sigma variants without treating a
    // dotless i as plain i. Keys have no visible offsets, so expanding
    // case mappings (e.g. sharp s to SS) are also safe here.
    let mut key = String::new();
    for word in label.split_whitespace() {
        if !key.is_empty() {
            key.push(' ');
        }
        for c in word.chars().flat_map(char::to_lowercase) {
            if c == 'ı' {
                key.push(c);
            } else {
                key.extend(c.to_uppercase().flat_map(char::to_lowercase));
            }
        }
    }
    (!key.is_empty()).then_some(key)
}

fn destination(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let url = if let Some(rest) = raw.strip_prefix('<') {
        rest.strip_suffix('>')?
    } else {
        raw
    };
    // Never introduce another link, formatting run, table column or
    // parenthesis into the existing single-line inline-link grammar.
    if url.len() > MAX_URL
        || url.contains(char::is_whitespace)
        || url.contains(['<', '>', '(', ')', '[', ']', '|', '\\', '`', '*'])
        || url.contains("~~")
    {
        return None;
    }
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let parsed = reqwest::Url::parse(url).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.has_host()).then_some(url)
}

// A single pass over the runs. An incomplete run leaves the entire
// projection unchanged, including any definition still being streamed.
fn after_code(text: &str) -> Option<usize> {
    let mut runs = text
        .as_bytes()
        .chunk_by(|a, b| (*a == b'`') == (*b == b'`'));
    let width = runs.next()?.len();
    let mut offset = width;
    for run in runs {
        offset += run.len();
        if run[0] == b'`' && run.len() == width {
            return Some(offset);
        }
    }
    None
}

fn bracket(text: &str) -> Option<&str> {
    let (body, _) = text.strip_prefix('[')?.split_once(']')?;
    if body.len() > MAX_LABEL || body.contains('[') {
        return None;
    }
    Some(body)
}

impl<'a> Document<'a> {
    fn line(&mut self, line: &'a str, base: usize) -> Option<()> {
        let trimmed = line.trim_start_matches(' ');
        if trimmed.starts_with('[') {
            let label = bracket(trimmed)?;
            if let Some(raw) = trimmed[label.len() + 2..].strip_prefix(':') {
                if self.definitions.len() == MAX_DEFINITIONS {
                    return None;
                }
                let def = Definition {
                    row: base..base + line.len(),
                    url: destination(raw)?,
                    used: false,
                };
                if self.definitions.insert(key(label)?, def).is_some() {
                    return None;
                }
                return Some(());
            }
        }

        // A reference inside TeX or a formula delimiter is not a link.
        if line.contains('$') || line.contains("\\(") || line.contains("\\]") {
            return Some(());
        }
        let mut next = 0;
        while let Some(offset) = line[next..].find(['[', '`']) {
            let start = next + offset;
            let tail = &line[start..];
            if tail.starts_with('`') {
                next = start + after_code(tail)?;
                continue;
            }
            let label = bracket(tail)?;
            let from = start + label.len() + 2;
            next = from;
            let rest = &line[from..];
            if let Some(suffix) = rest.strip_prefix('(') {
                // An explicit inline link wins over a shortcut reference.
                next += suffix.find(')')? + 2;
                continue;
            }
            let id = if rest.starts_with('[') {
                let id = bracket(rest)?;
                next += id.len() + 2;
                if id.is_empty() {
                    label
                } else {
                    id
                }
            } else {
                label
            };
            if line[..start].ends_with(['!', '\\'])
                || label.trim().is_empty()
                || label.contains(['`', '\\', '|'])
            {
                continue;
            }
            if self.uses.len() == MAX_CANDIDATES {
                return None;
            }
            self.uses.push((base + from..base + next, id));
        }
        Some(())
    }

    fn expand(mut self, text: &str) -> Option<String> {
        if self.definitions.is_empty() {
            return None;
        }
        let mut edits = Vec::new();
        let mut added = 0;
        for (span, id) in self.uses {
            let Some(def) = self.definitions.get_mut(&key(id)?) else {
                continue;
            };
            added += def.url.len() + 2;
            if edits.len() == MAX_LINKS || added > MAX_ADDED {
                return None;
            }
            edits.push((span, Some(def.url)));
            def.used = true;
        }
        if edits.is_empty() {
            return None;
        }
        // Leave an empty line instead of joining unrelated blocks. A
        // definition without a resolved use stays visible and searchable.
        edits.extend(
            self.definitions
                .into_values()
                .filter(|d| d.used)
                .map(|d| (d.row, None)),
        );
        edits.sort_unstable_by_key(|(span, _)| span.start);
        let mut out = String::with_capacity(text.len() + added);
        let mut at = 0;
        for (span, url) in edits {
            out.push_str(text.get(at..span.start)?);
            if let Some(url) = url {
                out.push('(');
                out.push_str(url);
                out.push(')');
            }
            at = span.end;
        }
        out.push_str(text.get(at..)?);
        Some(out)
    }
}

pub(super) fn resolve(text: &str) -> Option<String> {
    if text.len() > MAX_MESSAGE || !crate::tui::aside::printable(text) {
        return None;
    }
    let mut document = Document::default();
    let mut block: Option<String> = None;
    let mut offset = 0;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if let Some(marker) = &block {
            if fence_closing(trimmed, marker) {
                block = None;
            }
        } else if let Some((marker, _)) = fence_open(trimmed) {
            block = Some(marker);
        } else if matches!(trimmed.trim_end(), "$$" | "\\[") {
            block = Some(
                if trimmed.starts_with('$') {
                    "$$"
                } else {
                    "\\]"
                }
                .to_owned(),
            );
        } else if !line.starts_with("    ") {
            document.line(line, offset)?;
        }
        offset += line.len() + 1;
    }
    document.expand(text)
}
