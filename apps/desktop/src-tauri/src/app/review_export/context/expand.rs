//! Verify the exact new side of a single regular-file patch before filling
//! gaps. No fuzzy matching, whitespace normalization (except CRLF) or reads
//! of a second path. The original Git patch remains the export source.

use opencode_storage::review::{
    ReviewFile, ReviewFileStatus, MAX_REVIEW_FILE_DIFF_BYTES, MAX_REVIEW_LINE_CHARS,
};

const MAX_ROWS: usize = 4096;
const NO_EOL: &str = "\\ No newline at end of file";

fn plain(text: &str) -> bool {
    text.len() <= MAX_REVIEW_FILE_DIFF_BYTES
        && !text.chars().any(|c| {
            matches!(c, '\u{fffd}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                || (c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        })
        && text
            .lines()
            .all(|line| !line.contains('\r') && line.chars().count() <= MAX_REVIEW_LINE_CHARS)
}

fn metadata(file: &ReviewFile) -> Option<&str> {
    let path = &file.path;
    let (prefix, _) = file.diff.split_once("\n@@ ")?;
    let mut headers = prefix.lines();
    if headers.next()? != format!("diff --git a/{path} b/{path}") {
        return None;
    }
    let index = headers.next()?.strip_prefix("index ")?;
    let (ids, mode) = index.split_once(' ')?;
    let (old, new) = ids.split_once("..")?;
    if !matches!(mode, "100644" | "100755")
        || ![old, new]
            .iter()
            .all(|id| (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    for expected in [format!("--- a/{path}"), format!("+++ b/{path}")] {
        let header = headers.next()?;
        if header.strip_suffix('\t').unwrap_or(header) != expected {
            return None;
        }
    }
    headers.next().is_none().then_some(prefix)
}

pub(super) fn eligible(file: &ReviewFile) -> bool {
    file.status == ReviewFileStatus::Modified
        && file.old_path.is_none()
        && !file.binary
        && !file.truncated
        && (file.additions > 0 || file.deletions > 0)
        && file.diff.ends_with('\n')
        && plain(&file.diff)
        && metadata(file).is_some()
}

// Unified ranges with count zero identify the boundary *after* start.
// Otherwise their first line is one-based.
fn range(raw: &str) -> Option<std::ops::Range<usize>> {
    let (start, count) = raw.split_once(',').unwrap_or((raw, "1"));
    let number = |n: &str| {
        n.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| n.parse::<usize>().ok())?
    };
    let count = number(count)?;
    let start = number(start)?.checked_sub(usize::from(count > 0))?;
    Some(start..start.checked_add(count)?)
}

fn emit(body: &mut String, prefix: &str, line: &str, marker: bool) {
    body.push_str(prefix);
    body.push_str(line);
    body.push('\n');
    if marker {
        body.push_str(NO_EOL);
        body.push('\n');
    }
}

/// Outer None rejects the request. An inner None means all lines were
/// already visible, so there's no expanded view to send to the renderer.
pub(super) fn display(file: &ReviewFile, text: &str) -> Option<Option<String>> {
    if !eligible(file) || !plain(text) {
        return None;
    }
    let prefix = metadata(file)?;
    let mut patch = file.diff[prefix.len() + 1..].lines().peekable();
    let lines: Vec<_> = text.lines().take(MAX_ROWS + 1).collect();
    let rows = lines
        .len()
        .checked_add(usize::try_from(file.deletions).ok()?)?;
    if rows > MAX_ROWS {
        return None;
    }
    let old_total = rows.checked_sub(usize::try_from(file.additions).ok()?)?;
    let no_eol = !text.ends_with('\n');
    let (mut old, mut new) = (0usize, 0usize);
    let (mut additions, mut deletions) = (0, 0);
    let mut body = String::new();
    let mut expanded = false;
    while let Some(header) = patch.next() {
        let (ranges, _) = header.strip_prefix("@@ -")?.split_once(" @@")?;
        let (left, right) = ranges.split_once(" +")?;
        let left = range(left)?;
        let right = range(right)?;
        if left.end > old_total
            || right.end > lines.len()
            || left.start.checked_sub(old)? != right.start.checked_sub(new)?
            || (left.is_empty() && right.is_empty())
        {
            return None;
        }
        for &line in &lines[new..right.start] {
            expanded = true;
            emit(&mut body, " ", line, false);
        }
        old = left.start;
        new = right.start;
        while old < left.end || new < right.end {
            let row = patch.next()?;
            let (sign, line) = if row.is_empty() {
                (" ", "")
            } else {
                row.split_at_checked(1)?
            };
            if !matches!(sign, "-" | "+" | " ") {
                return None;
            }
            if sign != "+" {
                old += 1;
            }
            if sign != "-" {
                if *lines.get(new)? != line {
                    return None;
                }
                new += 1;
            }
            additions += u64::from(sign == "+");
            deletions += u64::from(sign == "-");
            let marker = patch.next_if_eq(&NO_EOL).is_some();
            if old > left.end
                || new > right.end
                || (marker && sign != "+" && old != old_total)
                || (sign != "-" && marker != (new == lines.len() && no_eol))
            {
                return None;
            }
            emit(&mut body, sign, line, marker);
        }
    }
    if additions != file.additions
        || deletions != file.deletions
        || lines.len() - new != old_total - old
    {
        return None;
    }
    for &line in &lines[new..] {
        new += 1;
        expanded = true;
        emit(&mut body, " ", line, new == lines.len() && no_eol);
    }
    if !expanded {
        return Some(None);
    }
    let full = |total| format!("{},{total}", usize::from(total != 0));
    let display = format!(
        "{prefix}\n@@ -{} +{} @@\n{body}",
        full(old_total),
        full(lines.len())
    );
    plain(&display).then_some(Some(display))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::review_export::context::{approved_paths, SessionReview, Uuid};

    fn file(path: &str, patch: &str) -> ReviewFile {
        ReviewFile {
            path: path.into(), old_path: None,
            status: ReviewFileStatus::Modified, binary: false, truncated: false,
            additions: 1, deletions: 1,
            diff: format!("diff --git a/{path} b/{path}\nindex 17ab..ab20 100644\n--- a/{path}\n+++ b/{path}\n{patch}"),
        }
    }

    const PATCH: &str = "@@ -2 +2 @@ test\n-before\n+after\n";

    #[test]
    fn only_unique_visible_regular_text_changes_are_eligible() {
        let mut review = SessionReview::empty(Uuid::nil(), None);
        for path in [
            "",
            ".",
            "..",
            "secret",
            "secrets/key.txt",
            ".env",
            ".git/config",
            "a/.hidden/file",
            "a/../b",
            "a//b",
            "a/./b",
            "/absolute",
            "//server",
            "C:/dir",
            "CON",
            "app.xlsx",
            "a\\b",
            "app\t.txt",
            "trick\u{202e}exe",
            "app.",
        ] {
            review.files = vec![file(path, PATCH)];
            assert!(approved_paths(&review, false).is_empty(), "{path}");
        }
        let normal = file("docs/你好 world.txt", PATCH);
        review.files = vec![normal.clone()];
        assert_eq!(approved_paths(&review, false).len(), 1);
        assert!(approved_paths(&review, true).is_empty());
        for other in [
            ReviewFile {
                old_path: Some("other".into()),
                ..normal.clone()
            },
            ReviewFile {
                status: ReviewFileStatus::Added,
                ..normal.clone()
            },
            ReviewFile {
                binary: true,
                ..normal.clone()
            },
            ReviewFile {
                truncated: true,
                ..normal.clone()
            },
            ReviewFile {
                diff: normal.diff.replace("100644", "120000"),
                ..normal.clone()
            },
            ReviewFile {
                diff: normal.diff.replace("+++ b/", "+++ b/other/"),
                ..normal.clone()
            },
        ] {
            review.files = vec![other.clone()];
            assert!(approved_paths(&review, false).is_empty());
            review.files.push(normal.clone());
            assert!(approved_paths(&review, false).is_empty());
        }
    }

    #[test]
    fn rejects_mismatched_hunk_headers_bytes_markers_and_counts() {
        let text = "start\nafter\nend\n";
        for patch in [
            "@@ -2 +2 @@\n-before\n+stale\n",
            "@@ -1 +2 @@\n-before\n+after\n",
            "@@ -2,2 +2 @@\n-before\n+after\n",
            "@@ -2 +2 @@\n-before\n+after\n\\ No newline at end of file\n",
            "@@ -2 +2 @@\n-before\n+after\n@@ -1 +1 @@\n start\n",
            "@@ -2 +2 @@\n-before\n+after\n--- a/else\n+++ b/else\n",
            "@@ -18446744073709551615,3 +2 @@\n-before\n+after\n",
            "@@ -2 +2 @@\n-�\n+after\n",
            "@@ -2 +2 @@\n-before\n+after",
        ] {
            assert!(display(&file("a", patch), text).is_none(), "{patch}");
        }
        assert!(
            display(&file("a", PATCH), "start\nafter").is_none(),
            "missing marker"
        );
        assert!(display(&file("a", PATCH), "start\nafter \nend\n").is_none());
        assert!(display(&file("a", PATCH), "start\nafter\nend\0\n").is_none());
        assert!(display(&file("a", PATCH), "start\nafter\nend\rhidden\n").is_none());
        let mut incorrect = file("a", PATCH);
        incorrect.deletions += 1;
        assert!(display(&incorrect, text).is_none());
    }

    #[test]
    fn gaps_preserve_empty_lines_crlf_unicode_and_eof_markers() {
        let patch = "@@ -2,3 +2,3 @@\n \r\n-before\r\n+after\r\n\n";
        let diff = display(&file("a", patch), "🪴\r\n\r\nafter\r\n\r\n終")
            .expect("valid")
            .expect("hidden");
        assert!(diff.ends_with(
            "@@ -1,5 +1,5 @@\n 🪴\n \n-before\n+after\n \n 終\n\\ No newline at end of file\n"
        ));
        let patch = "@@ -2 +2 @@\n-before\n\\ No newline at end of file\n+after\n\\ No newline at end of file\n";
        let diff = display(&file("a", patch), "start\nafter")
            .expect("valid")
            .expect("hidden");
        assert_eq!(diff.matches(NO_EOL).count(), 2);
        let zero = "@@ -0,0 +1 @@\n+after\n@@ -2 +2,0 @@\n-before\n";
        let diff = display(&file("a", zero), "after\nmiddle\n")
            .expect("zero count")
            .expect("hidden");
        assert!(diff.ends_with("@@ -1,2 +1,2 @@\n+after\n middle\n-before\n"));
    }

    #[test]
    fn both_source_and_expanded_display_respect_limits() {
        let sample = file("a", PATCH);
        let rows = |n| format!("start\nafter\n{}", "\n".repeat(n));
        assert!(display(&sample, &rows(MAX_ROWS - 3)).is_some());
        assert!(display(&sample, &rows(MAX_ROWS - 2)).is_none());
        let line = |n| format!("start\nafter\n{}\n", "a".repeat(n));
        assert!(display(&sample, &line(MAX_REVIEW_LINE_CHARS - 1)).is_some());
        assert!(display(&sample, &line(MAX_REVIEW_LINE_CHARS)).is_none());
        let text = format!("start\nafter\n{}", "abcdefghijklmno\n".repeat(3990));
        assert!(text.len() < MAX_REVIEW_FILE_DIFF_BYTES);
        assert!(
            display(&sample, &text).is_none(),
            "expanded patch too large"
        );
        assert!(display(&sample, &format!("{text}{}", "a\n".repeat(1024))).is_none());
    }
}
