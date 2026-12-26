//! Bounded previews and exclusive, private spill files shared by the
//! runner and the built-in tools. Runtime tools can also use an opaque
//! session reference in a preview instead of writing a temporary file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::normalize_path;
use std::io::Write;

/// Default directory for complete tool outputs: `${TMPDIR}/opencode-rs/outputs`.
pub fn default_tool_output_dir() -> PathBuf {
    std::env::temp_dir().join("opencode-rs").join("outputs")
}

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
    let output_dir = default_tool_output_dir();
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
    truncate_capture_to(output, call_id, output_dir.as_ref(), Capture::Complete)
}

/// A spill can only preserve the bytes the tool returned. A process may
/// already have omitted its middle, or stopped early with a timeout error.
pub(super) enum Capture {
    Complete,
    Partial,
    Error,
}

pub(super) fn truncate_capture_to(
    output: &str,
    call_id: &str,
    output_dir: &Path,
    capture: Capture,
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
    let full_path = save_output(output_dir, &sanitized, output)?;

    let saved_path = normalize_path(&full_path);
    let saved = match capture {
        Capture::Complete => "full output",
        Capture::Partial => "partial output",
        Capture::Error => "error details",
    };
    let marker = format!(
        "... [output truncated: showing head and tail of {total_lines} lines ({total_bytes} bytes); \
         {saved} saved to {saved_path}] ..."
    );

    let content = preview(output, &marker);
    Ok(TruncatedOutput {
        content,
        truncated: true,
        full_output_path: Some(full_path),
    })
}

// Never truncate an existing result, even when provider IDs repeat or
// sanitize to the same filename. A pre-existing symlink is a collision too.
fn save_output(dir: &Path, name: &str, output: &str) -> io::Result<PathBuf> {
    let redirected = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing a symlink in the tool output directory",
        )
    };
    // The system temporary directory itself can be an OS-managed alias (macOS).
    // Verify the two application-owned components before creating children.
    if dir == default_tool_output_dir() && dir.parent().is_some_and(Path::is_symlink) {
        return Err(redirected());
    }
    fs::create_dir_all(dir)?;
    if dir.is_symlink() {
        return Err(redirected());
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut path = dir.join(format!("{name}.txt"));
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            path = dir.join(format!("{name}-{}.txt", uuid::Uuid::new_v4()));
            options.open(&path)?
        }
        Err(e) => return Err(e),
    };
    if let Err(error) = file.write_all(output.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

/// Present the head and tail of a long, redacted result around a short
/// single-line marker. The marker can point at an opaque session handle.
pub fn preview(output: &str, marker: &str) -> String {
    let marker = &marker[..floor_char_boundary(marker, marker.len().min(1024))];
    let marker = marker.replace(['\n', '\r'], " ");
    // The marker occupies one line and `marker.len()` bytes. Two newlines join
    // head, marker and tail. Both caps are strict.
    let available_lines = MAX_TOOL_OUTPUT_LINES.saturating_sub(1);
    let available_bytes = MAX_TOOL_OUTPUT_BYTES.saturating_sub(marker.len() + 2);
    let head_line_cap = available_lines / 2;
    let tail_line_cap = available_lines - head_line_cap;
    let head_bytes = available_bytes / 2;
    let tail_bytes = available_bytes - head_bytes;

    // Keep complete lines plus the fitting part of the adjacent line.
    // In particular a short exit status may follow a very long diagnostic.
    // Sharing the double-ended iterator prevents head/tail overlap.
    let mut lines = output.lines();
    let mut remainder = None;
    let mut head = String::new();
    for (index, line) in lines.by_ref().take(head_line_cap).enumerate() {
        let separator = usize::from(index > 0);
        let Some(room) = head_bytes.checked_sub(head.len() + separator) else {
            remainder = Some(line);
            break;
        };
        let end = floor_char_boundary(line, room);
        if index > 0 && (end > 0 || line.is_empty()) {
            head.push('\n');
        }
        head.push_str(&line[..end]);
        if end < line.len() {
            remainder = Some(&line[end..]);
            break;
        }
    }

    let mut tail_reversed = Vec::new();
    let mut tail_used = 0usize;
    for line in lines.rev().chain(remainder).take(tail_line_cap) {
        let separator = usize::from(!tail_reversed.is_empty());
        let Some(room) = tail_bytes.checked_sub(tail_used + separator) else {
            break;
        };
        if line.len() > room {
            let start = ceil_char_boundary(line, line.len() - room);
            if start < line.len() {
                tail_reversed.push(&line[start..]);
            }
            break;
        }
        tail_used += separator + line.len();
        tail_reversed.push(line);
    }
    tail_reversed.reverse();
    let tail = tail_reversed.join("\n");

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

    content
}

/// Reduce a tool-call id to characters that are always safe in a file name.
fn sanitize_call_id(call_id: &str) -> String {
    let sanitized: String = call_id
        .chars()
        .take(120)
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
    fn preview_preserves_diagnostic_beside_short_status_lines() {
        for suffix in ["\r\nexit 1\r\n", "\n\n", "\nexit 1\nelapsed 20ms"] {
            let log = format!(
                "starting build\r\nwarning: main.rs:12 {} error: 無効な型{suffix}",
                "🧪".repeat(MAX_TOOL_OUTPUT_BYTES)
            );
            let content = preview(&log, "middle omitted");
            assert!(content.starts_with("starting build\nwarning: main.rs:12 🧪"));
            assert!(content.contains("🧪 error: 無効な型"));
            assert!(content.contains("\nmiddle omitted\n"));
            if suffix.contains("exit") {
                assert!(content.contains("\nexit 1"));
            }
            assert!(content.len() <= MAX_TOOL_OUTPUT_BYTES);
            assert!(content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
            assert!(!content.contains('\r'));
        }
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

    #[test]
    fn spill_preserves_collisions_and_bounds_untrusted_call_ids() {
        let dir = TempDir::new();
        let original = "a".repeat(MAX_TOOL_OUTPUT_BYTES + 1);
        let other = "b".repeat(MAX_TOOL_OUTPUT_BYTES + 1);
        let first = truncate_tool_output_to(&original, "a/b", dir.path())
            .unwrap()
            .full_output_path
            .unwrap();
        let second = truncate_tool_output_to(&other, "a?b", dir.path())
            .unwrap()
            .full_output_path
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first).unwrap(), original);
        assert_eq!(fs::read_to_string(second).unwrap(), other);
        let bounded = truncate_tool_output_to(&other, &"x".repeat(10000), dir.path()).unwrap();
        assert!(bounded.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(bounded.full_output_path.unwrap().file_name().unwrap().len() < 255);
    }

    #[cfg(unix)]
    #[test]
    fn spill_rejects_redirected_directory_and_never_follows_a_file_link() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = TempDir::new();
        let output = "secret".repeat(8000);
        let protected = dir.path().join("protected");
        fs::write(&protected, "keep").unwrap();
        symlink(&protected, dir.path().join("link.txt")).unwrap();
        let result = truncate_tool_output_to(&output, "link", dir.path()).unwrap();
        let saved = result.full_output_path.unwrap();
        assert_eq!(
            fs::metadata(&saved).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(fs::read_to_string(saved).unwrap(), output);
        assert_eq!(fs::read_to_string(protected).unwrap(), "keep");
        let other = TempDir::new();
        let redirected = dir.path().join("redirected");
        symlink(other.path(), &redirected).unwrap();
        assert!(truncate_tool_output_to(&output, "bad", &redirected).is_err());
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod preview_tests {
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
