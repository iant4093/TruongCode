//! Three-tier fuzzy string replacement tool (owned by T1.B1).
//!
//! Matching runs against the LF view of the file, so CRLF files can be edited
//! with strings written in `\n`. The tiers are tried in order:
//!
//! 1. **exact** — `old_string` occurs verbatim in the LF view;
//! 2. **line-trimmed** — whole lines are compared after trimming leading and
//!    trailing whitespace and normalizing typographic quote/dash/space variants
//!    (`‘’‚‛`→`'`, `“”„‟`→`"`, `‐‑‒–—―−`→`-`, NBSP/en/em/thin spaces→` `);
//! 3. **block-anchor fuzzy** — a candidate block starts at a line matching the
//!    first non-empty line of `old_string`, spans the same number of lines, and
//!    ends on a line matching its last non-empty anchor (both anchors compared
//!    as in tier 2). The candidate is accepted only when its character-level
//!    similarity ([`similar::TextDiff::from_chars`] `.ratio()`) to `old_string`
//!    is at least [`BLOCK_ANCHOR_MIN_SIMILARITY`] (0.80).
//!
//! The first tier that finds candidates wins. If that tier finds more than one
//! candidate and `replace_all` is false the edit fails with an ambiguity error
//! and lower tiers are never consulted. `replace_all` replaces every candidate
//! found in the winning tier.
//!
//! In mixed LF/CRLF files, retained and updated lines keep their endings.
//! Insertions use the matched region's dominant ending or the file's for a
//! tie. Edits changing only carriage returns use exact bytes instead.
//! The BLAKE3 hash recorded by `read`/`write` is verified before
//! matching and refreshed after the write.

mod lines;

use crate::file_io;
use std::borrow::Cow;
use std::path::PathBuf;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use similar::TextDiff;

use opencode_core::path_util::normalize_path;
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use crate::file_tracker::blake3_hex;
use crate::path_guard::guard_workspace_path;
use crate::read::publish_diagnostics;
use crate::write::{
    check_text_target, commit_text, display_path, render_unified_diff, resolve_without_context,
    DiffKind,
};

/// Minimum character-level similarity for a block-anchor fuzzy candidate to be
/// accepted by tier 3 of [`EditTool`].
pub const BLOCK_ANCHOR_MIN_SIMILARITY: f32 = 0.8;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    path: String,
    #[serde(alias = "oldString")]
    old_string: String,
    #[serde(alias = "newString")]
    new_string: String,
    #[serde(default, alias = "replaceAll")]
    replace_all: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Match {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy)]
struct ViewLine<'a> {
    start: usize,
    content_end: usize,
    end: usize,
    text: &'a str,
    has_newline: bool,
}

/// Edits a file by replacing `old_string` with `new_string`.
///
/// Requires a prior `read` (or `write`) so the tracker holds a fresh hash:
/// missing tracker record → [`ToolError::ReadRequired`], hash mismatch →
/// [`ToolError::StaleFile`]. `old_string == new_string` and an empty
/// `old_string` are rejected with [`ToolError::InvalidInput`].
///
/// The mutating flow is: `ensure_writable` → `edit` permission check → read &
/// freshness check → three-tier match → snapshot → write → update tracker →
/// unified diff + LSP diagnostics. See the module docs for the matching tiers
/// and their similarity threshold.
#[derive(Debug, Clone, Default)]
pub struct EditTool {
    formatters: crate::formatter::Formatters,
}

impl EditTool {
    /// Create the `edit` tool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Install trusted formatter commands for this runtime.
    pub fn with_formatters(mut self, formatters: crate::formatter::Formatters) -> Self {
        self.formatters = formatters;
        self
    }
}

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Edit a file by replacing `old_string` with `new_string` (they must differ and \
             `old_string` must not be empty). The file must have been read or written first; a \
             stale hash aborts the edit. Matching tries exact text, then line-trimmed lines \
             (ignoring surrounding whitespace and typographic quote/dash/space variants), then a \
             sufficiently similar block anchored on the first and last non-empty lines. By \
             default `old_string` must match exactly once; multiple matches fail unless \
             `replace_all` is true. Existing LF/CRLF line endings are preserved unless the \
             edit changes only carriage returns, which matches exact bytes. Returns a unified diff.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File to edit"
                    },
                    "old_string": {
                        "type": "string",
                        "description": "Text to find and replace; omit any read line-number prefix"
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement text; must differ from old_string"
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace every occurrence found in the winning match tier (default false)"
                    }
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Edit)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, args: &Value) -> Vec<PathBuf> {
        match args.get("path").and_then(Value::as_str) {
            Some(path) => vec![resolve_without_context(path)],
            None => Vec::new(),
        }
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: EditArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;
        if args.old_string == args.new_string {
            return Err(ToolError::InvalidInput(
                "No changes to apply: old_string and new_string are identical".to_owned(),
            ));
        }
        if args.old_string.is_empty() {
            return Err(ToolError::InvalidInput(
                "old_string must not be empty; use write to create or overwrite a file".to_owned(),
            ));
        }
        let replace_all = args.replace_all.unwrap_or(false);

        let guarded = guard_workspace_path(ctx, &args.path)?;
        let snapshot_path = guarded.snapshot_path();
        let resolved = guarded.logical.clone();
        let target = normalize_path(&resolved);
        let display = display_path(ctx, &resolved);
        guarded
            .check_edit(
                ctx,
                crate::proposal::edit(&args.old_string, &args.new_string, replace_all),
            )
            .await?;

        check_text_target(ctx, &args.path, &guarded)?;
        let original = file_io::read(ctx, &guarded, file_io::FILE_LIMIT)
            .await?
            .ok_or_else(|| ToolError::NotFound(display.clone()))?;
        let source = std::str::from_utf8(&original).map_err(|_| {
            ToolError::InvalidInput(format!(
                "{display} is not valid UTF-8 text and cannot be edited"
            ))
        })?;

        let Some(record) = ctx.file_tracker.get(&resolved) else {
            return Err(ToolError::ReadRequired(display));
        };
        if record.hash != blake3_hex(source.as_bytes()) {
            return Err(ToolError::StaleFile(format!(
                "{display} changed since it was last read; re-read it before editing"
            )));
        }

        let (mut new_content, replacements) = replace_in_source(
            source,
            &args.old_string,
            &args.new_string,
            replace_all,
            &display,
        )?;
        if new_content == source || source.strip_prefix('\u{feff}') == Some(new_content.as_str()) {
            return Err(ToolError::InvalidInput(format!(
                "No changes to apply: the edit leaves {display} unchanged"
            )));
        }

        ctx.snapshots
            .snapshot(
                ctx.session_id,
                ctx.message_id,
                std::slice::from_ref(&snapshot_path),
            )
            .await
            .map_err(|error| ToolError::Snapshot(error.to_string()))?;

        let mut report = crate::formatter::Report::default();
        self.formatters
            .apply(ctx, &guarded, &mut new_content, &mut report)
            .await?;
        let (new_content, original) =
            commit_text(ctx, guarded, Some(original), new_content).await?;
        let source = original
            .as_deref()
            .map(String::from_utf8_lossy)
            .unwrap_or_default();

        let hash = blake3_hex(new_content.as_bytes());
        ctx.file_tracker.record(&resolved, &hash);
        let diff = render_unified_diff(&display, &source, &new_content, DiffKind::Modified);
        publish_diagnostics(ctx, &resolved).await;

        let plural = if replacements == 1 { "" } else { "s" };
        Ok(ToolOutput {
            content: report.describe(format!(
                "Edited {display} ({replacements} replacement{plural})"
            )),
            diff: Some(diff),
            metadata: json!({
                "path": target,
                "replacements": replacements,
            }),
            truncated: false,
            images: Vec::new(),
        })
    }
}

/// Pick the winning match tier, build the new file content, and return it with
/// the number of replacements performed.
fn replace_in_source(
    source: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    display: &str,
) -> Result<(String, usize), ToolError> {
    file_io::check_file_size(new_string.len())?;
    // A request to strip or add carriage returns must bypass normalization
    // and all fuzzy tiers, including the whitespace-trimmed fallback.
    let endings_only = old_string
        .bytes()
        .filter(|&b| b != b'\r')
        .eq(new_string.bytes().filter(|&b| b != b'\r'));
    let view = match_view(source, endings_only);
    let needle = match_view(old_string, endings_only);
    let replacement = match_view(new_string, endings_only);

    let exact = find_occurrences(&view, &needle, endings_only);
    let matches = if endings_only || !exact.is_empty() {
        exact
    } else {
        let trimmed = line_trimmed_matches(&view, &needle);
        if !trimmed.is_empty() {
            trimmed
        } else {
            block_anchor_matches(&view, &needle)
        }
    };

    if matches.is_empty() {
        // Only refer to the supplied replacement. Never quote nearby source
        // text or reveal a match location on a failed edit.
        let hint =
            if replacement.trim().chars().count() >= 20 && view.contains(replacement.as_ref()) {
                ". The file already contains new_string, so this edit may already be applied."
            } else {
                ""
            };
        let requirement = if endings_only {
            "line-ending conversions require an exact byte match"
        } else {
            "it must match the file text exactly, after trimming each line, or as a sufficiently similar anchored block"
        };
        return Err(ToolError::InvalidInput(format!(
            "Could not find old_string in {display}; {requirement}{hint}"
        )));
    }
    if matches.len() > 1 && !replace_all {
        return Err(ToolError::InvalidInput(format!(
            "Found {} matches for old_string in {display}; add more surrounding context to make \
             old_string unique, or set replace_all to true to replace every occurrence",
            matches.len()
        )));
    }

    let selected: &[Match] = if replace_all { &matches } else { &matches[..1] };
    // Reject a large replace-all expansion before allocating its output.
    // A normalized LF is a lower bound for every emitted line ending.
    file_io::check_file_size(replacement.len().saturating_mul(selected.len()))?;
    let removed = if view.len() != source.len() {
        removed_cr_offsets(source)
    } else {
        Vec::new()
    };
    let (file_ending, _) = lines::ending(source, "\n");
    let mut output = String::with_capacity(source.len());
    let mut source_cursor = 0usize;
    for matched in selected {
        let start = map_to_source(matched.start, &removed);
        let end = map_to_source(matched.end, &removed);
        if start < source_cursor || start > end || end > source.len() {
            return Err(ToolError::Other(format!(
                "internal edit mapping error while editing {display}"
            )));
        }
        output.push_str(&source[source_cursor..start]);
        if endings_only {
            output.push_str(new_string);
        } else {
            lines::append(&mut output, &source[start..end], &replacement, file_ending);
        }
        file_io::check_file_size(output.len())?;
        source_cursor = end;
    }
    file_io::check_file_size(output.len().saturating_add(source.len() - source_cursor))?;
    output.push_str(&source[source_cursor..]);
    Ok((output, selected.len()))
}

fn match_view(text: &str, endings_only: bool) -> Cow<'_, str> {
    if endings_only || !text.contains("\r\n") {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.replace("\r\n", "\n"))
    }
}

/// All non-overlapping occurrences of `needle` in `haystack`.
fn find_occurrences(haystack: &str, needle: &str, endings_only: bool) -> Vec<Match> {
    let mut matches = Vec::new();
    if needle.is_empty() {
        return matches;
    }
    let mut cursor = 0usize;
    while let Some(offset) = haystack[cursor..].find(needle) {
        let start = cursor + offset;
        // An LF-to-CRLF conversion must not turn existing CRLFs into CRCRLF.
        if endings_only && needle.starts_with('\n') && haystack[..start].ends_with('\r') {
            cursor = start + 1;
            continue;
        }
        let end = start + needle.len();
        matches.push(Match { start, end });
        cursor = end;
    }
    matches
}

/// Normalize typographic quote, dash and space variants the same way the
/// reference edit tool does, so model output using plain ASCII can match prose
/// containing typographic punctuation.
fn normalize_for_match(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => '-',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

/// Split an LF view into line spans.
fn view_lines(view: &str) -> Vec<ViewLine<'_>> {
    let bytes = view.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            lines.push(ViewLine {
                start,
                content_end: index,
                end: index + 1,
                text: &view[start..index],
                has_newline: true,
            });
            start = index + 1;
        }
        index += 1;
    }
    if start < bytes.len() {
        lines.push(ViewLine {
            start,
            content_end: bytes.len(),
            end: bytes.len(),
            text: &view[start..],
            has_newline: false,
        });
    }
    lines
}

/// Tier 2: whole-line matches that agree after trimming leading/trailing
/// whitespace and normalizing typographic variants.
fn line_trimmed_matches(view: &str, old: &str) -> Vec<Match> {
    let trailing_newline = old.ends_with('\n');
    let mut expected: Vec<&str> = old.split('\n').collect();
    if trailing_newline {
        expected.pop();
    }
    if expected.is_empty() {
        return Vec::new();
    }
    let lines = view_lines(view);
    if expected.len() > lines.len() {
        return Vec::new();
    }
    let normalized_expected: Vec<String> = expected
        .iter()
        .map(|line| normalize_for_match(line.trim()))
        .collect();
    let mut candidates = Vec::new();
    for start_index in 0..=(lines.len() - expected.len()) {
        let window = &lines[start_index..start_index + expected.len()];
        let all_match = window
            .iter()
            .zip(normalized_expected.iter())
            .all(|(actual, wanted)| normalize_for_match(actual.text.trim()) == *wanted);
        if !all_match {
            continue;
        }
        let last = &window[window.len() - 1];
        if trailing_newline && !last.has_newline {
            continue;
        }
        let start = window[0].start;
        let end = if trailing_newline {
            last.end
        } else {
            last.content_end
        };
        // Non-overlapping, earliest-first, matching the semantics of the exact tier.
        if candidates
            .last()
            .is_some_and(|previous: &Match| previous.end > start)
        {
            continue;
        }
        candidates.push(Match { start, end });
    }
    candidates
}

/// Tier 3: candidate blocks anchored on `old`'s first and last non-empty lines
/// and accepted only when their character-level similarity is at least
/// [`BLOCK_ANCHOR_MIN_SIMILARITY`].
fn block_anchor_matches(view: &str, old: &str) -> Vec<Match> {
    let trailing_newline = old.ends_with('\n');
    let mut expected: Vec<&str> = old.split('\n').collect();
    if trailing_newline {
        expected.pop();
    }
    let line_count = expected.len();
    if line_count == 0 {
        return Vec::new();
    }
    let normalized_expected: Vec<String> = expected
        .iter()
        .map(|line| normalize_for_match(line.trim()))
        .collect();
    let Some(first_anchor) = normalized_expected.iter().position(|line| !line.is_empty()) else {
        return Vec::new();
    };
    let last_anchor = normalized_expected
        .iter()
        .rposition(|line| !line.is_empty())
        .unwrap_or(first_anchor);
    let lines = view_lines(view);
    if line_count > lines.len() {
        return Vec::new();
    }
    let mut candidates: Vec<Match> = Vec::new();
    for start_index in 0..=(lines.len() - line_count) {
        let window = &lines[start_index..start_index + line_count];
        let first_matches = normalize_for_match(window[first_anchor].text.trim())
            == normalized_expected[first_anchor];
        let last_matches = normalize_for_match(window[last_anchor].text.trim())
            == normalized_expected[last_anchor];
        if !first_matches || !last_matches {
            continue;
        }
        let last = &window[line_count - 1];
        if trailing_newline && !last.has_newline {
            continue;
        }
        let start = window[0].start;
        let end = if trailing_newline {
            last.end
        } else {
            last.content_end
        };
        let candidate_text = &view[start..end];
        let similarity = TextDiff::from_chars(old, candidate_text).ratio();
        if similarity < BLOCK_ANCHOR_MIN_SIMILARITY {
            continue;
        }
        if candidates
            .last()
            .is_some_and(|previous: &Match| previous.end > start)
        {
            continue;
        }
        candidates.push(Match { start, end });
    }
    candidates
}

/// View offsets of the `\n` bytes that replaced a `\r\n` pair in `source`.
fn removed_cr_offsets(source: &str) -> Vec<usize> {
    let bytes = source.as_bytes();
    let mut removed = Vec::new();
    let mut view_index = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            removed.push(view_index);
            view_index += 1;
            index += 2;
        } else {
            view_index += 1;
            index += 1;
        }
    }
    removed
}

/// Map a byte offset in the LF view back to a byte offset in `source`.
fn map_to_source(view_offset: usize, removed: &[usize]) -> usize {
    view_offset + removed.partition_point(|&position| position < view_offset)
}
