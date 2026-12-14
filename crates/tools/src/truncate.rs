//! Tool output spillover / truncation helper (owned by T1.B2).
//!
//! The agent runtime applies [`truncate_tool_output`] centrally to every
//! LLM-bound tool result. Output that fits inside both caps is returned
//! untouched. Larger output keeps a head and a tail around a truncation marker,
//! and the complete original is written to a per-call file under
//! `${TMPDIR}/opencode-rs/outputs/` so the model (or the user) can inspect it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use opencode_core::normalize_path;

/// Maximum number of lines kept in LLM-bound tool output. A line is counted
/// the same way [`str::lines`] counts it (a trailing newline does not add an
/// extra line).
pub const MAX_TOOL_OUTPUT_LINES: usize = 200;

/// Maximum number of UTF-8 bytes kept in LLM-bound tool output.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;

/// Result of applying spillover truncation to one tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedOutput {
    /// LLM-bound content: the original output when it fits, otherwise a
    /// head + truncation marker + tail rendering that respects both caps.
    pub content: String,
    /// Whether the output exceeded the line or byte cap.
    pub truncated: bool,
    /// Where the complete output was written, when truncation happened.
    pub full_output_path: Option<PathBuf>,
}

/// Apply spillover truncation with the default system output directory
/// (`${TMPDIR}/opencode-rs/outputs/`).
///
/// The full output is written only when truncation happens, and the returned
/// `content` includes the saved path so the model can read it back.
pub fn truncate_tool_output(output: &str, call_id: &str) -> io::Result<TruncatedOutput> {
    let output_dir = std::env::temp_dir().join("opencode-rs").join("outputs");
    truncate_tool_output_to(output, call_id, output_dir)
}

/// Testable form of [`truncate_tool_output`] that writes spillover files under
/// `output_dir` instead of the system temp directory.
///
/// `call_id` is sanitized to a safe file name: only ASCII alphanumerics, `-`
/// and `_` are kept; every other character becomes `_`. An empty sanitized id
/// becomes `output`.
pub fn truncate_tool_output_to(
    output: &str,
    call_id: &str,
    output_dir: impl AsRef<Path>,
) -> io::Result<TruncatedOutput> {
    let output_dir = output_dir.as_ref();
    let total_lines = output.lines().count();
    let total_bytes = output.len();

    if total_lines <= MAX_TOOL_OUTPUT_LINES && total_bytes <= MAX_TOOL_OUTPUT_BYTES {
        return Ok(TruncatedOutput {
            content: output.to_owned(),
            truncated: false,
            full_output_path: None,
        });
    }

    let sanitized = sanitize_call_id(call_id);
    let full_path = output_dir.join(format!("{sanitized}.txt"));
    fs::create_dir_all(output_dir)?;
    fs::write(&full_path, output)?;

    let saved_path = normalize_path(&full_path);
    let marker = format!(
        "... [output truncated: showing head and tail of {total_lines} lines ({total_bytes} bytes); \
         full output saved to {saved_path}] ..."
    );

    // The marker occupies one line and `marker.len()` bytes. Two newlines join
    // head, marker and tail. Both caps are strict.
    let available_lines = MAX_TOOL_OUTPUT_LINES.saturating_sub(1);
    let available_bytes = MAX_TOOL_OUTPUT_BYTES.saturating_sub(marker.len() + 2);
    let head_line_cap = available_lines / 2;
    let tail_line_cap = available_lines - head_line_cap;
    let head_bytes = available_bytes / 2;
    let tail_bytes = available_bytes - head_bytes;

    let lines: Vec<&str> = output.lines().collect();

    // Head: as many leading whole lines as fit in `head_bytes` (and the line
    // cap). If even the first line is too large, keep a char-boundary prefix.
    let mut head = String::new();
    let mut head_line_count = 0usize;
    let mut head_whole_lines = 0usize;
    for line in lines.iter().take(head_line_cap) {
        let separator = usize::from(head_line_count > 0);
        if head.len() + separator + line.len() > head_bytes {
            break;
        }
        if separator == 1 {
            head.push('\n');
        }
        head.push_str(line);
        head_line_count += 1;
        head_whole_lines += 1;
    }
    if head_line_count == 0 && head_bytes > 0 {
        if let Some(first) = lines.first() {
            let end = floor_char_boundary(first, head_bytes);
            if end > 0 {
                head.push_str(&first[..end]);
            }
        }
    }

    // Tail: as many trailing whole lines as fit in `tail_bytes` (and the line
    // cap), never revisiting lines already taken by the head. If even the last
    // line is too large, keep a char-boundary suffix.
    let mut tail_reversed: Vec<&str> = Vec::new();
    let mut tail_used = 0usize;
    for index in (0..lines.len()).rev().take(tail_line_cap) {
        if index < head_whole_lines {
            break;
        }
        let separator = usize::from(!tail_reversed.is_empty());
        let line = lines[index];
        if tail_used + separator + line.len() > tail_bytes {
            break;
        }
        tail_used += separator + line.len();
        tail_reversed.push(line);
    }
    tail_reversed.reverse();
    let mut tail = tail_reversed.join("\n");
    if tail.is_empty() && tail_bytes > 0 {
        if let Some(last) = lines.last() {
            if last.len() <= tail_bytes {
                tail = (*last).to_owned();
            } else {
                let start = ceil_char_boundary(last, last.len() - tail_bytes);
                tail = last[start..].to_owned();
            }
        }
    }

    let mut parts: Vec<&str> = Vec::with_capacity(3);
    if !head.is_empty() {
        parts.push(&head);
    }
    parts.push(&marker);
    if !tail.is_empty() {
        parts.push(&tail);
    }
    let content = parts.join("\n");

    debug_assert!(content.len() <= MAX_TOOL_OUTPUT_BYTES);
    debug_assert!(content.lines().count() <= MAX_TOOL_OUTPUT_LINES);

    Ok(TruncatedOutput {
        content,
        truncated: true,
        full_output_path: Some(full_path),
    })
}

/// Reduce a tool-call id to characters that are always safe in a file name.
fn sanitize_call_id(call_id: &str) -> String {
    let sanitized: String = call_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "output".to_owned()
    } else {
        sanitized
    }
}

/// Largest char boundary of `text` that is `<= index`.
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Smallest char boundary of `text` that is `>= index`.
fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_call_id_keeps_only_safe_characters() {
        assert_eq!(sanitize_call_id("call-1_valid"), "call-1_valid");
        assert_eq!(sanitize_call_id("../../etc/passwd"), "______etc_passwd");
        assert_eq!(sanitize_call_id(""), "output");
    }

    #[test]
    fn char_boundary_helpers_round_to_valid_boundaries() {
        let text = "aébc";
        assert_eq!(floor_char_boundary(text, 0), 0);
        assert_eq!(floor_char_boundary(text, 1), 1);
        assert_eq!(floor_char_boundary(text, 2), 1);
        assert_eq!(floor_char_boundary(text, 3), 3);
        assert_eq!(floor_char_boundary(text, 99), text.len());
        assert_eq!(ceil_char_boundary(text, 0), 0);
        assert_eq!(ceil_char_boundary(text, 1), 1);
        assert_eq!(ceil_char_boundary(text, 2), 3);
        assert_eq!(ceil_char_boundary(text, 99), text.len());
    }
}
