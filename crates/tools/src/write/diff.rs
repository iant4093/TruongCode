//! Bounded, complete diffs for the live event stream. File and patch limits
//! apply to the changes themselves. This smaller budget applies only to the
//! copy retained by each viewer. A partial diff must never look applicable.
use super::DiffKind;
use opencode_core::tool::ToolOutput;
use similar::TextDiff;
use std::fmt::{self, Write};
use std::time::{Duration, Instant};

const BYTES: usize = 1024 * 1024;
const ROWS: usize = 20_000;
const CONTEXT: usize = 3;
const OMITTED: &str = "\nInline diff omitted. Review the changed files for the complete result.";

pub(crate) struct LiveDiff {
    text: String,
    rows: usize,
    omitted: bool,
    deadline: Instant,
}

impl LiveDiff {
    pub(crate) fn new() -> Self {
        Self {
            text: String::new(),
            rows: 0,
            omitted: false,
            // Bound time spent finding a minimal edit script across files.
            // A non-minimal hunk still carries the exact changed bytes.
            deadline: Instant::now() + Duration::from_millis(150),
        }
    }

    pub(crate) fn file(&mut self, display: &str, before: &str, after: &str, kind: DiffKind) {
        if self.omitted || (before == after && kind == DiffKind::Modified) {
            return;
        }
        if self.section(display, before, after, kind).is_err() {
            self.text = String::new();
            self.omitted = true;
        }
    }

    fn section(&mut self, display: &str, before: &str, after: &str, kind: DiffKind) -> fmt::Result {
        // A newline or tab in an unquoted label can forge another file or
        // be interpreted as a timestamp by a patch reader.
        if display.len() > BYTES || display.chars().any(char::is_control) {
            return Err(fmt::Error);
        }
        let (old, new) = match kind {
            DiffKind::Created => ("/dev/null".to_owned(), format!("b/{display}")),
            DiffKind::Deleted => (format!("a/{display}"), "/dev/null".to_owned()),
            DiffKind::Modified => (format!("a/{display}"), format!("b/{display}")),
        };
        // Whole-file additions/deletions need no edit script. For a large
        // generated file avoid allocating a line table proportional to the
        // file size. Count CR too, as the ordinary differ recognizes it.
        if before.is_empty()
            || after.is_empty()
            || before.len().saturating_add(after.len()) > 4 * BYTES
            || before
                .bytes()
                .chain(after.bytes())
                .filter(|b| matches!(b, b'\n' | b'\r'))
                .nth(100_000)
                .is_some()
            || Instant::now() >= self.deadline
        {
            writeln!(self, "--- {old}\n+++ {new}")?;
            return self.linear(before, after);
        }
        let diff = TextDiff::configure()
            .deadline(self.deadline)
            .diff_lines(before, after);
        write!(
            self,
            "{}",
            diff.unified_diff()
                .context_radius(CONTEXT)
                .header(&old, &new)
        )
    }

    /// Emit one exact hunk between the common prefix and suffix. Compare
    /// complete lines with their original terminators and never overlap the
    /// two runs, even when a file consists solely of repeated blank lines.
    fn linear(&mut self, before: &str, after: &str) -> fmt::Result {
        if before.is_empty() && after.is_empty() {
            return Ok(());
        }
        let mut prefix = 0;
        let mut lines = 0;
        for (a, b) in before
            .split_inclusive('\n')
            .zip(after.split_inclusive('\n'))
        {
            if a != b {
                break;
            }
            prefix += a.len();
            lines += 1;
        }
        let mut suffix = 0;
        for (a, b) in before[prefix..]
            .split_inclusive('\n')
            .rev()
            .zip(after[prefix..].split_inclusive('\n').rev())
        {
            if a != b {
                break;
            }
            suffix += a.len();
        }
        let removed = &before[prefix..before.len() - suffix];
        let inserted = &after[prefix..after.len() - suffix];
        if removed.len() + inserted.len() > BYTES - self.text.len() {
            return Err(fmt::Error);
        }
        let leading = &before[..prefix];
        let kept: usize = leading
            .split_inclusive('\n')
            .rev()
            .take(CONTEXT)
            .map(str::len)
            .sum();
        let leading = &leading[prefix - kept..];
        let trailing = &before[before.len() - suffix..];
        let kept: usize = trailing
            .split_inclusive('\n')
            .take(CONTEXT)
            .map(str::len)
            .sum();
        let trailing = &trailing[..kept];
        let left = leading.split_inclusive('\n').count();
        let unchanged = left + trailing.split_inclusive('\n').count();
        let range = |body: &str| {
            let offset = lines - left;
            match unchanged + body.split_inclusive('\n').count() {
                0 => format!("{offset},0"),
                1 => (offset + 1).to_string(),
                count => format!("{},{count}", offset + 1),
            }
        };
        writeln!(self, "@@ -{} +{} @@", range(removed), range(inserted))?;
        for (mark, body) in [
            (' ', leading),
            ('-', removed),
            ('+', inserted),
            (' ', trailing),
        ] {
            for row in body.split_inclusive('\n') {
                write!(self, "{mark}{row}")?;
                if !row.ends_with('\n') {
                    writeln!(self, "\n\\ No newline at end of file")?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn finish(self, mut content: String, mut metadata: serde_json::Value) -> ToolOutput {
        if self.omitted {
            content.push_str(OMITTED);
            metadata["diff_omitted"] = true.into();
        }
        ToolOutput {
            content,
            diff: (!self.omitted).then_some(self.text),
            metadata,
            truncated: self.omitted,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        }
    }
}

impl Write for LiveDiff {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > BYTES - self.text.len() {
            return Err(fmt::Error);
        }
        self.rows += text.matches('\n').count();
        if self.rows > ROWS {
            return Err(fmt::Error);
        }
        self.text.push_str(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn whole_files_match_the_regular_differ_including_crlf_and_unterminated_rows() {
        for body in [
            "\n",
            "one",
            "one\r\n",
            "one\r\ntwo\r\n",
            "🕰\n\nlast",
            "\n\n",
        ] {
            for (a, b, kind, left, right) in [
                ("", body, DiffKind::Created, "/dev/null", "b/file"),
                (body, "", DiffKind::Deleted, "a/file", "/dev/null"),
                (body, "", DiffKind::Modified, "a/file", "b/file"),
                ("", body, DiffKind::Modified, "a/file", "b/file"),
            ] {
                let mut live = LiveDiff::new();
                live.file("file", a, b, kind);
                let expected = TextDiff::from_lines(a, b)
                    .unified_diff()
                    .header(left, right)
                    .to_string();
                assert_eq!(
                    live.finish("ok".into(), json!({})).diff.as_deref(),
                    Some(expected.as_str())
                );
            }
        }
        for (kind, header) in [
            (DiffKind::Created, "--- /dev/null\n+++ b/name\n"),
            (DiffKind::Deleted, "--- a/name\n+++ /dev/null\n"),
            (DiffKind::Modified, ""),
        ] {
            let mut live = LiveDiff::new();
            live.file("name", "", "", kind);
            assert_eq!(live.finish("ok".into(), json!({})).diff.unwrap(), header);
        }
    }

    #[test]
    fn linear_hunk_counts_nonoverlapping_repeated_lines_and_keeps_context() {
        let prefix = "x\r\n".repeat(55_000);
        let suffix = "a\nb\nc\nd\ne\n";
        for (a, b, range, body) in [
            ("old\n", "new\n", "-54998,7 +54998,7", "-old\n+new\n"),
            ("", "new\n", "-54998,6 +54998,7", "+new\n"),
            ("old\n", "", "-54998,7 +54998,6", "-old\n"),
        ] {
            let mut live = LiveDiff::new();
            live.file(
                "test",
                &format!("{prefix}{a}{suffix}"),
                &format!("{prefix}{b}{suffix}"),
                DiffKind::Modified,
            );
            assert_eq!(
                live.finish("ok".into(), json!({})).diff.unwrap(),
                format!(
                    "--- a/test\n+++ b/test\n@@ {range} @@\n x\r\n x\r\n x\r\n{body} a\n b\n c\n"
                )
            );
        }
        let mut live = LiveDiff::new();
        live.file(
            "test",
            &prefix,
            &format!("{prefix}x\r\n"),
            DiffKind::Modified,
        );
        assert_eq!(
            live.text,
            "--- a/test\n+++ b/test\n@@ -54998,3 +54998,4 @@\n x\r\n x\r\n x\r\n+x\r\n"
        );
    }

    #[test]
    fn shared_live_budget_is_inclusive_and_unsafe_labels_never_forge_a_section() {
        let mut diff = LiveDiff::new();
        diff.write_str(&"\n".repeat(ROWS)).unwrap();
        diff.write_str(&"x".repeat(BYTES - ROWS)).unwrap();
        assert!(diff.write_str("x").is_err());
        let mut diff = LiveDiff::new();
        diff.write_str(&"\n".repeat(ROWS)).unwrap();
        assert!(diff.write_str("\n").is_err());
        for path in ["a\n+++ b/forged", "ordinary\tlabel", "\r"] {
            let mut diff = LiveDiff::new();
            diff.file("kept", "", "first", DiffKind::Created);
            diff.file(path, "old", "new", DiffKind::Modified);
            let result = diff.finish("updated".into(), json!({}));
            assert!(result.truncated && result.diff.is_none());
            assert!(result.content.contains("Inline diff omitted"));
        }
    }
}
