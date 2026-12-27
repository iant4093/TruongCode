//! Parse only the unified format produced by the native file tools. Hunk
//! counts delimit source lines, including lines beginning with --- or +++.
use super::{builtin, File, Kind, Menu, Row};
use crate::tui::{
    editor::{sensitive_line, ProtectedValues},
    palette::unsafe_character,
    state::{ToolStatus, TranscriptEntry},
};
use opencode_storage::repository::{SavedChangeKey, SavedToolChange};
use std::{collections::HashMap, iter::Peekable, str::Lines};

#[path = "git.rs"]
pub(in crate::tui) mod git;

const SCAN: usize = 4096;
const BYTES: usize = 512 * 1024;
const LINES: usize = 8192;
const SECTIONS: usize = 128;
const LINE_BYTES: usize = 4096;

impl Menu {
    pub(super) fn latest_prompt(transcript: &[TranscriptEntry]) -> Option<usize> {
        transcript
            .iter()
            .enumerate()
            .rev()
            .take(SCAN)
            .find_map(|(index, entry)| {
                matches!(entry, TranscriptEntry::User { text }
                if !opencode_core::agent::starts_with_background_result(text))
                .then_some(index)
            })
    }

    pub(in crate::tui) fn review_rows<'a>(
        &self,
        transcript: &'a [TranscriptEntry],
    ) -> &'a [TranscriptEntry] {
        if self.last_turn {
            // A partial Mini history may contain tools but no user prompt.
            // Never silently fall back to the entire chat.
            self.turn_start
                .and_then(|index| transcript.get(index + 1..))
                .unwrap_or_default()
        } else {
            transcript
        }
    }

    pub(in crate::tui) fn saved_keys(
        transcript: &[TranscriptEntry],
    ) -> impl Iterator<Item = &SavedChangeKey> {
        transcript
            .iter()
            .rev()
            .take(SCAN)
            .filter_map(|entry| match entry {
                TranscriptEntry::Tool(card) => card.saved_change.as_deref(),
                _ => None,
            })
    }
    pub(in crate::tui) fn collect(
        &mut self,
        transcript: &[TranscriptEntry],
        protected: &ProtectedValues,
        saved: &[SavedToolChange],
    ) {
        let entries = &transcript[transcript.len().saturating_sub(SCAN)..];
        let scoped = self.review_rows(transcript);
        self.limited = scoped.len() > entries.len()
            || (self.last_turn && self.turn_start.is_none() && transcript.len() >= SCAN);
        // Keep ambiguity checks across the entire visible window. Selecting
        // a smaller period must never make a duplicate call ID trustworthy.
        let mut counts = HashMap::new();
        for entry in entries {
            if let TranscriptEntry::Tool(card) = entry {
                if !card.call_id.is_empty() && card.call_id.len() <= 256 {
                    *counts
                        .entry((card.message_id, card.call_id.as_str()))
                        .or_insert(0usize) += 1;
                }
            }
        }
        let mut bytes = BYTES;
        let mut lines = LINES;
        for entry in scoped.iter().rev().take(SCAN) {
            let TranscriptEntry::Tool(card) = entry else {
                continue;
            };
            let Some(source) = builtin(&card.name) else {
                continue;
            };
            if card.status != ToolStatus::Completed
                || card.is_error
                || card.truncated
                || card.message_id.is_none_or(|id| id.is_nil())
                || card.call_id.len() > 256
                || counts.get(&(card.message_id, card.call_id.as_str())) != Some(&1)
            {
                self.omitted += 1;
                continue;
            }
            let restored = card.saved_change.as_deref().and_then(|key| {
                let (message, _, id, name) = key.call();
                if Some(message) != card.message_id || id != card.call_id || name != card.name {
                    return None;
                }
                saved
                    .iter()
                    .find(|c| key.matches(c))
                    .map(|c| c.diff.as_str())
            });
            let text = if card.diff_origin.as_ref() == Some(&self.origin) {
                card.diff.as_deref()
            } else {
                restored
            };
            let Some(text) = text else {
                self.omitted += 1;
                continue;
            };
            if text.is_empty() {
                continue;
            }
            if text.len() > bytes || self.files.len() == SECTIONS {
                self.limited = true;
                continue;
            }
            bytes -= text.len();
            let used = text.lines().take(lines + 1).count();
            if used > lines {
                self.limited = true;
                continue;
            }
            lines -= used;
            let Some(files) = tool_files(text, source, restored.is_some(), protected) else {
                self.omitted += 1;
                continue;
            };
            if files.len() + self.files.len() > SECTIONS {
                self.limited = true;
                continue;
            }
            self.saved |= restored.is_some();
            self.files.extend(files);
        }
    }
}

pub(super) fn unsafe_text(value: &str) -> bool {
    value.chars().any(|c| {
        unsafe_character(c)
            || matches!(
                c,
                '\u{00ad}' | '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
            )
    })
}

fn safe_path(path: &str, protected: &ProtectedValues) -> bool {
    if path.len() > 512
        || path.contains(['\\', ':'])
        || unsafe_text(path)
        || protected.contains_diff_value(path)
    {
        return false;
    }
    path.split('/').all(|part| {
        let name = part.to_ascii_lowercase();
        !part.is_empty()
            && part.trim() == part
            && !matches!(
                name.as_str(),
                "." | ".."
                    | ".git"
                    | ".ssh"
                    | ".netrc"
                    | ".npmrc"
                    | "auth.toml"
                    | "id_rsa"
                    | "id_ed25519"
            )
            && !name.starts_with(".env")
            && ![".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|ext| name.ends_with(ext))
            && !["sk-", "ghp_", "github_pat_"]
                .iter()
                .any(|key| name.starts_with(key))
    })
}

// The tool determines the allowed operations and section count. Decorating
// the source before parsing would reject saved deletes and multi-file patches,
// and would let an edit be presented as a creation after restart.
fn tool_files(
    text: &str,
    source: &'static str,
    saved: bool,
    protected: &ProtectedValues,
) -> Option<Vec<File>> {
    let mut files = parse(text, source, protected)?;
    if saved {
        let label = match source {
            "write" => "saved write",
            "edit" => "saved edit",
            "apply_patch" => "saved apply_patch",
            _ => return None,
        };
        for file in &mut files {
            file.source = label;
        }
    }
    Some(files)
}

fn parse(text: &str, source: &'static str, protected: &ProtectedValues) -> Option<Vec<File>> {
    if !text.ends_with('\n') || text.contains("PRIVATE KEY-----") {
        return None;
    }
    let mut input = text.lines().peekable();
    let mut files = vec![];
    while let Some(header) = input.next() {
        if files.len() == SECTIONS || (!files.is_empty() && source != "apply_patch") {
            return None;
        }
        let old = header.strip_prefix("--- ")?;
        let new = input.next()?.strip_prefix("+++ ")?;
        let (path, operation) = match (old, new) {
            ("/dev/null", new) => (new.strip_prefix("b/")?, "created"),
            (old, "/dev/null") if source == "apply_patch" => (old.strip_prefix("a/")?, "deleted"),
            (old, new) => {
                let path = old.strip_prefix("a/")?;
                if new.strip_prefix("b/")? != path {
                    return None;
                }
                (path, "modified")
            }
        };
        if !safe_path(path, protected) || (source == "edit" && operation != "modified") {
            return None;
        }
        let mut file = File {
            path: path.to_owned(),
            source,
            operation,
            reviewed: false,
            raster: None,
            added: 0,
            removed: 0,
            hidden: 0,
            longest: 0,
            rows: vec![],
            pairs: vec![],
        };
        let mut ends = (0, 0);
        while input.peek().is_some_and(|line| line.starts_with("@@ ")) {
            ends = hunk(&mut input, &mut file, protected, ends)?;
        }
        if file.rows.is_empty() && operation == "modified" {
            return None;
        }
        file.pair();
        files.push(file);
    }
    Some(files)
}

// A live patch can include header-shaped source lines. Reuse the hunk
// parser once at receipt and keep only complete checked names for redraws.
#[derive(Clone, PartialEq)]
pub(in crate::tui::state) struct PatchHeading {
    // A real filename can contain " · ". Keep the separator out of the
    // approved labels until the terminal chooses its presentation.
    pub(in crate::tui::state) paths: Vec<String>,
    pub(in crate::tui::state) count: String,
    pub(in crate::tui::state) lines: Option<String>,
}

impl PatchHeading {
    fn files(
        text: &str,
        source: &'static str,
        guard: &super::super::LabelProtection,
    ) -> Option<Vec<File>> {
        if text.is_empty() || text.len() > BYTES || text.lines().take(LINES + 1).count() > LINES {
            return None;
        }
        parse(text, source, &guard.values)
    }

    // A write or edit is eligible only for its own target. Use the
    // tool-specific grammar so an edit cannot claim a creation and
    // neither operation can claim a deletion or multiple files.
    pub(in crate::tui::state) fn reviewable_edit(
        text: &str,
        name: &str,
        target: &str,
        guard: &super::super::LabelProtection,
    ) -> bool {
        let Some(source @ ("write" | "edit")) = builtin(name) else {
            return false;
        };
        let path = target.strip_prefix("./").unwrap_or(target);
        super::super::simple_label(target)
            && !path.split('/').any(|part| part.starts_with('.'))
            && guard.allows(target, path)
            && Self::files(text, source, guard).is_some_and(|files| {
                matches!(files.as_slice(), [file] if file.path == path && file.hidden == 0
                    && file.added + file.removed > 0)
            })
    }

    pub(in crate::tui::state) fn checked(
        text: &str,
        guard: &super::super::LabelProtection,
    ) -> Option<Self> {
        let files = Self::files(text, "apply_patch", guard)?;
        let mut seen = std::collections::HashSet::new();
        let mut paths = Vec::new();
        for file in &files {
            let path = &file.path;
            if !seen.insert(path)
                || path.split('/').any(|part| part.starts_with('.'))
                || !super::super::simple_label(path)
                || !guard.allows(path, path)
            {
                return None;
            }
            if files.len() <= 3 {
                let action = match file.operation {
                    "created" => "added",
                    "modified" => "updated",
                    "deleted" => "deleted",
                    _ => return None,
                };
                paths.push(format!("{action} {path}"));
            }
        }
        let count = match files.len() {
            0 => return None,
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        // Each changed row consumed by the hunk parser contributes once.
        // Both totals are bounded by LINES. Header-only changes have no
        // line receipt, and redacted sections must not yield partial sums.
        let lines = if files.iter().any(|file| file.hidden != 0) {
            None
        } else {
            let added: usize = files.iter().map(|file| file.added).sum();
            let removed: usize = files.iter().map(|file| file.removed).sum();
            match (added, removed) {
                (0, 0) => None,
                (1, 0) => Some("+1 line".to_owned()),
                (0, 1) => Some("-1 line".to_owned()),
                (n, 0) => Some(format!("+{n} lines")),
                (0, n) => Some(format!("-{n} lines")),
                _ => Some(format!("+{added}/-{removed} lines")),
            }
        };
        Some(Self {
            paths,
            count,
            lines,
        })
    }
}

fn number(value: &str) -> Option<u32> {
    if value.len() > 10 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn range(value: &str) -> Option<(u32, u32)> {
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    let (start, count) = (number(start)?, number(count)?);
    if count > LINES as u32 || (count != 0 && start == 0) {
        return None;
    }
    Some((start, start.checked_add(count)?))
}

fn hunk(
    input: &mut Peekable<Lines<'_>>,
    file: &mut File,
    protected: &ProtectedValues,
    ends: (u32, u32),
) -> Option<(u32, u32)> {
    let header = input.next()?;
    // Git appends arbitrary source context to a hunk header. Only show
    // the range, which is validated below, just like native tool hunks.
    let header = if file.source == "Git" {
        &header[..header.find(" @@")? + 3]
    } else {
        header
    };
    let (a, b) = header
        .strip_prefix("@@ -")?
        .strip_suffix(" @@")?
        .split_once(" +")?;
    let ((mut old, end_old), (mut new, end_new)) = (range(a)?, range(b)?);
    if old < ends.0
        || new < ends.1
        || (old == end_old && new == end_new)
        || (file.operation == "created" && (old != 0 || end_old != 0))
        || (file.operation == "deleted" && (new != 0 || end_new != 0))
    {
        return None;
    }
    file.rows.push(Row {
        kind: Kind::Hunk,
        text: header.to_owned(),
        searchable: 0,
        old: None,
        new: None,
        lane: 0,
    });
    let previous = file.added + file.removed;
    while old < end_old || new < end_new {
        let line = input.next()?;
        let (kind, before, after) = match line.as_bytes().first()? {
            b' ' if old < end_old && new < end_new => (Kind::Context, Some(old), Some(new)),
            b'-' if old < end_old => {
                file.removed += 1;
                (Kind::Remove, Some(old), None)
            }
            b'+' if new < end_new => {
                file.added += 1;
                (Kind::Add, None, Some(new))
            }
            _ => return None,
        };
        old += u32::from(before.is_some());
        new += u32::from(after.is_some());
        let hidden = file.hidden;
        let mut text = safe_line(file, &line[1..], protected);
        let searchable = if file.hidden == hidden { text.len() } else { 0 };
        if input.next_if_eq(&"\\ No newline at end of file").is_some() {
            text.push_str("  ⟨no newline⟩");
        }
        let width = ratatui::text::Span::raw(text.as_str())
            .styled_graphemes(ratatui::style::Style::new())
            .count();
        file.longest = file.longest.max(width);
        file.rows.push(Row {
            kind,
            text,
            searchable,
            old: before,
            new: after,
            lane: 0,
        });
    }
    (file.added + file.removed > previous).then_some((end_old, end_new))
}

fn safe_line(file: &mut File, value: &str, protected: &ProtectedValues) -> String {
    if value.len() > LINE_BYTES {
        file.hidden += 1;
        return "[long line hidden]".into();
    }
    let safe = value.replace('\t', "    ");
    if unsafe_text(&safe)
        || sensitive_line(&safe)
        || protected.contains_diff_value(value)
        || (value != safe && protected.contains_diff_value(&safe))
    {
        file.hidden += 1;
        return "[line hidden]".into();
    }
    safe
}

impl File {
    fn pair(&mut self) {
        let mut i = 0;
        while i < self.rows.len() {
            if matches!(self.rows[i].kind, Kind::Hunk | Kind::Context) {
                self.rows[i].lane = self.pairs.len();
                self.pairs.push((Some(i), Some(i)));
                i += 1;
                continue;
            }
            let start = i;
            while self.rows.get(i).is_some_and(|row| row.kind == Kind::Remove) {
                i += 1;
            }
            let middle = i;
            while self.rows.get(i).is_some_and(|row| row.kind == Kind::Add) {
                i += 1;
            }
            for step in 0..(middle - start).max(i - middle) {
                let old = (start + step < middle).then_some(start + step);
                let new = (middle + step < i).then_some(middle + step);
                for index in old.into_iter().chain(new) {
                    self.rows[index].lane = self.pairs.len();
                }
                self.pairs.push((old, new));
            }
        }
    }
}

#[cfg(test)]
mod tool_source_tests {
    use super::*;

    #[test]
    fn saved_and_live_tools_accept_identical_file_operations() {
        let protected = ProtectedValues::default();
        let add = "--- /dev/null\n+++ b/a.rs\n@@ -0,0 +1 @@\n+new\n";
        let remove = "--- a/b.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
        let both = format!("{add}{remove}");
        for saved in [false, true] {
            assert!(tool_files(add, "edit", saved, &protected).is_none());
            assert!(tool_files(remove, "edit", saved, &protected).is_none());
            assert!(tool_files(remove, "write", saved, &protected).is_none());
            assert!(tool_files(&both, "write", saved, &protected).is_none());
            assert!(tool_files(&both, "edit", saved, &protected).is_none());
            let created = tool_files(add, "write", saved, &protected).unwrap();
            assert_eq!(created[0].operation, "created");
            let deleted = tool_files(remove, "apply_patch", saved, &protected).unwrap();
            assert_eq!(deleted[0].operation, "deleted");
            let files = tool_files(&both, "apply_patch", saved, &protected).unwrap();
            assert_eq!(files.len(), 2);
            assert_eq!(files[0].path, "a.rs");
            assert_eq!(files[1].path, "b.rs");
            let label = if saved {
                "saved apply_patch"
            } else {
                "apply_patch"
            };
            assert!(files.iter().all(|file| file.source == label));
        }
    }
}
