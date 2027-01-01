//! Optional navigation hints for failed workspace edits. Receipts contain
//! line ranges, never a copy of the file. No read or extra prompt is made.
use super::matching::normalize_for_match;
use crate::file_io::{HintVersion, SourceVersion};
use crate::path_guard::{protected_component, DenyFilter, GuardedPath};
use opencode_core::{PermissionAction, ToolContext, ToolError, ToolOutput};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[path = "preflight.rs"]
mod preflight;

type Lookup = dyn Fn(&str, Uuid, Uuid, &str) -> Option<String> + Send + Sync;

type WriteLookup = dyn Fn(&str, Uuid, Uuid, &str, &str) -> Option<String> + Send + Sync;

#[derive(Clone)]
enum Receipt {
    Read(Uuid, String, HintVersion),
    Write(Uuid, String, String, HintVersion),
}

/// The most recent visible page or verified write per file, scoped to one runtime.
#[derive(Clone, Default)]
pub struct ReadPages {
    pages: Arc<Mutex<VecDeque<Page>>>,
    lookup: Option<Arc<Lookup>>,
    written: Option<Arc<WriteLookup>>,
}

impl std::fmt::Debug for ReadPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReadPages")
    }
}

struct Page {
    owner: Uuid,
    target: GuardedPath,
    hash: String,
    lines: Range<usize>,
    receipt: Option<Receipt>,
}

impl ReadPages {
    /// Reuse only a result already returned to this conversation. Never
    /// open a source file in the lookup or retain a second copy of its text.
    pub fn with_transcript(
        lookup: impl Fn(&str, Uuid, Uuid, &str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lookup: Some(Arc::new(lookup)),
            ..Self::default()
        }
    }

    /// Resolve a previously approved write in this same conversation.
    pub fn with_writes(
        mut self,
        lookup: impl Fn(&str, Uuid, Uuid, &str, &str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.written = Some(Arc::new(lookup));
        self
    }

    pub(crate) async fn record_write(
        &self,
        ctx: &ToolContext,
        target: GuardedPath,
        hash: String,
        path: &str,
        len: usize,
    ) {
        if self.written.is_none()
            || ctx.call_id.is_empty()
            || ctx.call_id.len() > 512
            || path.len() > 4096
        {
            return;
        }
        let Some(version) = tokio::fs::symlink_metadata(&target.canonical)
            .await
            .ok()
            .filter(|meta| meta.len() == len as u64)
            .and_then(|meta| HintVersion::from_metadata(&meta))
        else {
            return;
        };
        // A write is not a read page. Never suggest snippets or line numbers
        // from the write, even after an ordinary edit approval.
        self.remember(
            ctx,
            target,
            hash,
            0..0,
            Some(Receipt::Write(
                ctx.message_id,
                ctx.call_id.clone(),
                path.to_owned(),
                version,
            )),
        );
    }

    pub(crate) fn record(
        &self,
        ctx: &ToolContext,
        target: GuardedPath,
        hash: String,
        version: SourceVersion,
        output: &ToolOutput,
    ) {
        let number = |key: &str| {
            output.metadata[key]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
        };
        let (Some(first), Some(count), Some(0)) = (
            number("offset"),
            number("lines_returned"),
            number("lines_omitted"),
        ) else {
            return;
        };
        if first == 0 || count == 0 {
            return;
        }
        let receipt = version
            .hint_version()
            .filter(|_| {
                first == 1
                    && number("total_lines") == Some(count)
                    && !output.truncated
                    && self.lookup.is_some()
                    && !ctx.call_id.is_empty()
                    && ctx.call_id.len() <= 512
            })
            .map(|version| Receipt::Read(ctx.message_id, ctx.call_id.clone(), version));
        self.remember(
            ctx,
            target,
            hash,
            first..first.saturating_add(count),
            receipt,
        );
    }

    fn remember(
        &self,
        ctx: &ToolContext,
        target: GuardedPath,
        hash: String,
        lines: Range<usize>,
        receipt: Option<Receipt>,
    ) {
        if [&target.logical, &target.canonical].iter().any(|path| {
            path.iter()
                .any(|p| p.to_str().is_none_or(protected_component))
        }) {
            return;
        }
        if let Ok(mut pages) = self.pages.lock() {
            pages.retain(|p| p.owner != ctx.session_id || p.target.logical != target.logical);
            if pages.len() >= 128 {
                pages.pop_front();
            }
            pages.push_back(Page {
                owner: ctx.session_id,
                target,
                hash,
                lines,
                receipt,
            });
        }
    }

    pub(super) fn for_edit(
        &self,
        ctx: &ToolContext,
        target: &GuardedPath,
        hash: &str,
    ) -> Option<Hints> {
        let page = self
            .pages
            .lock()
            .ok()?
            .iter()
            .rev()
            .find(|p| p.owner == ctx.session_id && p.target == *target && p.hash == hash)?
            .lines
            .clone();
        let policy = DenyFilter::new(ctx, PermissionAction::Read).ok()?;
        if policy.blocked(target) {
            return None;
        }
        Some(Hints {
            guard: Some((policy, target.clone())),
            page,
            line: 1,
            ..Hints::default()
        })
    }
}

#[derive(Default)]
pub(super) struct Hints {
    guard: Option<(DenyFilter, GuardedPath)>,
    page: Range<usize>,
    line: usize,
    next_line: usize,
    matches: Vec<(usize, usize)>,
    extra: usize,
    suggestion: String,
}

impl Hints {
    /// Match ranges arrive ordered, in a single LF, CRLF or punctuation view.
    /// Walk each line once, even for a file with millions of one-byte hits.
    pub(super) fn found(&mut self, view: &str, start: usize, end: usize) {
        if self.line >= self.page.end {
            return;
        }
        let rest = view[start..end].trim_start_matches(['\n', '\r']);
        let anchor = if rest.is_empty() {
            start
        } else {
            end - rest.len()
        };
        if self.next_line == 0 {
            self.next_line = next_line(view, 0);
        }
        while self.next_line <= anchor {
            self.line += 1;
            if self.line >= self.page.end {
                return;
            }
            self.next_line = next_line(view, self.next_line);
        }
        if self.line < self.page.start {
            return;
        }
        if let Some((_, count)) = self
            .matches
            .last_mut()
            .filter(|(line, _)| *line == self.line)
        {
            *count += 1;
        } else if self.matches.len() < 5 {
            self.matches.push((self.line, 1));
        } else {
            self.extra += 1;
        }
    }

    pub(super) fn ambiguous(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        let found = self
            .matches
            .iter()
            .map(|(line, count)| {
                if *count > 1 {
                    format!("{line} ({count} matches)")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let more = match self.extra {
            0 => String::new(),
            1 => " and 1 more match".into(),
            n => format!(" and {n} more matches"),
        };
        self.suggestion = format!(". Matches on previously read lines: {found}{more}.");
    }

    pub(super) fn miss(&mut self, view: &str, needle: &str, cancel: &CancellationToken) {
        if self.page.is_empty() || needle.len() > 16 * 1024 {
            return;
        }
        let Some((line, relative)) = closest(view, needle, self.page.clone(), cancel) else {
            return;
        };
        self.suggestion = format!(
            ". Compare old_string line {relative} with previously read line {line}. \
             Use read with offset={line} and limit=1 to check the exact text."
        );
    }

    pub(super) fn explain(self, mut error: ToolError, cancel: &CancellationToken) -> ToolError {
        if cancel.is_cancelled() {
            return ToolError::Cancelled;
        }
        if let (ToolError::InvalidInput(message), Some((policy, target))) = (&mut error, self.guard)
        {
            if !self.suggestion.is_empty() && !policy.blocked(&target) {
                message.push_str(&self.suggestion);
            }
        }
        error
    }
}

fn next_line(view: &str, pos: usize) -> usize {
    view[pos..]
        .find('\n')
        .map_or(view.len() + 1, |i| pos + i + 1)
}

fn key(line: &str) -> String {
    normalize_for_match(line)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

// Similarity is advisory only. Compare whole short selections as multisets
// of character pairs. Repetition cannot inflate a score by reusing one pair.
fn pairs(text: &[String]) -> Vec<(char, char)> {
    let mut pairs = Vec::new();
    for line in text {
        pairs.extend(line.chars().zip(line.chars().skip(1)));
    }
    pairs.sort_unstable();
    pairs
}

fn similarity(proposed: &[(char, char)], rows: &[String]) -> usize {
    if proposed.len() < 4 {
        return 0;
    }
    let actual = pairs(rows);
    let mut remaining = actual.as_slice();
    let mut shared = 0;
    for pair in proposed {
        while remaining.first().is_some_and(|p| p < pair) {
            remaining = &remaining[1..];
        }
        if remaining.first() == Some(pair) {
            shared += 1;
            remaining = &remaining[1..];
        }
    }
    200 * shared / (actual.len() + proposed.len())
}

/// Only rank windows wholly inside the last read page. Exclude blank padding
/// before comparing. Ignore ambiguous candidates instead of guessing a line.
fn closest(
    view: &str,
    needle: &str,
    page: Range<usize>,
    cancel: &CancellationToken,
) -> Option<(usize, usize)> {
    let requested: Vec<_> = needle.lines().take(129).collect();
    if requested.len() > 128 {
        return None;
    }
    let first = requested.iter().position(|row| !row.trim().is_empty())?;
    let last = requested.iter().rposition(|row| !row.trim().is_empty())?;
    let expected = &requested[first..=last];
    let rows: Vec<_> = view
        .lines()
        .skip(page.start.checked_sub(1)?)
        .take(page.len())
        .collect();
    if rows.len() < expected.len() {
        return None;
    }
    let search: Vec<_> = expected.iter().map(|row| key(row)).collect();
    let actual: Vec<_> = rows.iter().map(|row| key(row)).collect();
    let searched = search.iter().filter(|s| !s.is_empty()).count();
    let short = (search.len() <= 3).then(|| pairs(&search));
    let mut best = 0;
    let mut result = None;
    for (offset, candidate) in actual.windows(search.len()).enumerate() {
        if cancel.is_cancelled() {
            return None;
        }
        let equal = candidate
            .iter()
            .zip(&search)
            .filter(|(a, b)| !a.is_empty() && a == b)
            .count();
        let rank = if equal > 0 && equal * 2 >= searched {
            100 + equal
        } else if let Some(proposed) = &short {
            similarity(proposed, candidate)
        } else {
            continue;
        };
        if rank < 65 || rank < best {
            continue;
        }
        if rank == best {
            result = None;
            continue;
        }
        best = rank;
        let difference = rows[offset..]
            .iter()
            .zip(expected)
            .position(|(a, b)| {
                normalize_for_match(a.trim_end()) != normalize_for_match(b.trim_end())
            })
            .unwrap_or(0);
        result = Some((page.start + offset + difference, 1 + first + difference));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_hints_bound_repeated_hits_by_distinct_visible_lines() {
        let mut hints = Hints {
            line: 1,
            page: 2..10,
            ..Hints::default()
        };
        let view = "🥭\r\n".to_owned() + &"x\n".repeat(6) + &"x".repeat(8000) + "\nnext\nx";
        for (start, _) in view.match_indices('x') {
            hints.found(&view, start, start + 1);
        }
        hints.ambiguous();
        assert_eq!(hints.matches, [(2, 1), (3, 1), (4, 1), (5, 1), (6, 1)]);
        // Line 7 contributes one, line 8 contributes 8,000, and "next"
        // on line 9 contributes another. The isolated x on line 10 is hidden.
        assert_eq!(hints.extra, 1 + 8000 + 1);
        assert_eq!(
            hints.extra + hints.matches.iter().map(|(_, hits)| *hits).sum::<usize>(),
            view.lines()
                .take(9)
                .map(|line| line.matches('x').count())
                .sum::<usize>()
        );
        assert!(hints.suggestion.ends_with("5, 6 and 8002 more matches."));
    }

    #[test]
    fn miss_hints_skip_ties_oversized_queries_and_unseen_neighbors() {
        let view = "item = first;\nitem = first;\nitem = later;\n";
        let token = CancellationToken::new();
        assert_eq!(closest(view, "item = frist;", 1..4, &token), None);
        assert_eq!(closest(view, "item = firs;", 2..3, &token), Some((2, 1)));
        assert_eq!(closest(view, "item = first;\nsecret", 2..3, &token), None);
        assert_eq!(closest(view, " \t \n\n", 1..3, &token), None);
        assert_eq!(
            closest(view, &"item = first;\n".repeat(129), 1..4, &token),
            None
        );
        assert_eq!(similarity(&pairs(&["aaaaaa".into()]), &["aa".into()]), 33);
        token.cancel();
        assert_eq!(closest(view, "item = firs;", 2..3, &token), None);
    }
}
