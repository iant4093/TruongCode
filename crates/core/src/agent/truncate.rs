//! LLM-bound tool-output spillover for the agent runtime.
//!
//! This is a local re-implementation of the T1.B2 truncation contract
//! (`opencode-tools::truncate`): `opencode-core` cannot depend on the tools
//! crate, so the same behavior is reproduced here. Output that fits inside
//! both caps — **200 lines or 32 KiB** (whichever is exceeded first) — is
//! returned untouched. Larger output is rendered as a head, a truncation
//! marker and a tail that strictly respect both caps, and the complete original
//! is written to `${TMPDIR}/opencode-rs/outputs/<sanitized call_id>.txt` (or to
//! an override directory supplied through
//! [`super::AgentRunnerConfig::tool_output_dir`]). The marker includes the
//! absolute, `/`-normalized path of that file so the model can read it back.
//!
//! Nothing is written to disk unless the output actually exceeds a cap.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::path_util::normalize_path;

/// Maximum number of lines kept in LLM-bound tool output. Lines are counted
/// the same way [`str::lines`] counts them (a trailing newline does not add an
/// extra line).
pub const MAX_TOOL_OUTPUT_LINES: usize = 200;

/// Maximum number of UTF-8 bytes kept in LLM-bound tool output.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;

/// Default directory for complete tool outputs: `${TMPDIR}/opencode-rs/outputs`.
pub fn default_tool_output_dir() -> PathBuf {
    std::env::temp_dir().join("opencode-rs").join("outputs")
}

/// Result of applying spillover truncation to one tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TruncatedOutput {
    /// LLM-bound content: the original output when it fits, otherwise a
    /// head + truncation marker + tail rendering that respects both caps.
    pub(crate) content: String,
    /// Whether the output exceeded the line or byte cap.
    pub(crate) truncated: bool,
    /// Where the complete output was written, when truncation happened.
    pub(crate) full_output_path: Option<PathBuf>,
}

/// Apply spillover truncation, writing the complete output under `output_dir`
/// when — and only when — truncation happens.
///
/// `call_id` is sanitized to a safe file name: only ASCII alphanumerics, `-`
/// and `_` are kept; every other character becomes `_`. An empty sanitized id
/// becomes `output`, so two empty ids collide on `output.txt` (call ids are
/// expected to be unique per tool call).
pub(crate) fn truncate_tool_output_to(
    output: &str,
    call_id: &str,
    output_dir: &Path,
) -> io::Result<TruncatedOutput> {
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
    use uuid::Uuid;

    /// Minimal self-cleaning temp directory so core tests need no extra
    /// dev-dependency and never leave state behind.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("opencode-core-truncate-test-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_call_id_keeps_only_safe_characters() {
        assert_eq!(sanitize_call_id("call-1_valid"), "call-1_valid");
        assert_eq!(sanitize_call_id("../../etc/passwd"), "______etc_passwd");
        assert_eq!(sanitize_call_id(""), "output");
    }

    #[test]
    fn small_output_is_returned_untouched_without_writing_a_file() {
        let dir = TempDir::new();
        let output = "one\ntwo\nthree\n";
        let result = truncate_tool_output_to(output, "call_1", dir.path()).expect("truncate");
        assert_eq!(result.content, output);
        assert!(!result.truncated);
        assert_eq!(result.full_output_path, None);
        assert!(
            !dir.path().join("call_1.txt").exists(),
            "no spillover file may be written when output fits"
        );
    }

    #[test]
    fn oversized_line_count_keeps_head_and_tail_within_caps() {
        let dir = TempDir::new();
        let output = (0..500)
            .map(|index| format!("line {index:04}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = truncate_tool_output_to(&output, "call/lines", dir.path()).expect("truncate");
        assert!(result.truncated);
        assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
        assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(result.content.starts_with("line 0000\n"));
        assert!(result.content.ends_with("line 0499"));
        let path = dir.path().join("call_lines.txt");
        assert_eq!(
            normalize_path(&path),
            normalize_path(result.full_output_path.as_ref().expect("saved path"))
        );
        assert!(result.content.contains(&normalize_path(&path)));
        assert_eq!(std::fs::read_to_string(&path).expect("read spill"), output);
    }

    #[test]
    fn oversized_single_line_keeps_char_boundary_prefix_and_suffix() {
        let dir = TempDir::new();
        let output = "é".repeat(40_000);
        let result = truncate_tool_output_to(&output, "", dir.path()).expect("truncate");
        assert!(result.truncated);
        assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
        // `é` is two bytes; splitting must never leave invalid UTF-8 (String ensures it).
        assert!(result.content.starts_with('é'));
        assert!(result.content.ends_with('é'));
        let path = dir.path().join("output.txt");
        assert!(path.exists(), "empty call id maps to output.txt");
    }
}
