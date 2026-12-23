//! Validate the native unified form. A removed source line can itself
//! begin with two dashes. Only hunk counts identify true path headers.
use std::collections::HashSet;

fn label<'a>(line: &'a str, prefix: &str, side: &str) -> Option<&'a str> {
    let raw = line.strip_prefix(prefix)?;
    if raw == "/dev/null" {
        return Some("");
    }
    let path = raw.strip_prefix(side)?;
    if path.len() > 1024
        || path.contains(['\\', ':', '*', '?', '"', '|', '<', '>'])
        || path.chars().any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{fffd}'))
        || path.split('/').any(|part| {
            let lower = part.to_ascii_lowercase();
            part.is_empty() || part.starts_with('.') || part.ends_with('.') || part.trim()!=part
                || matches!(lower.as_str(), "auth.json"|"credentials"|"secrets"|"id_rsa"|"id_ed25519"|"id_ecdsa"|"id_dsa")
                || lower.starts_with("secrets.") || lower.starts_with("credentials.")
                || lower.ends_with(".key") || lower.ends_with(".p12") || lower.ends_with(".pem")
        }) {
        return None;
    }
    Some(path)
}

fn count(number: &str) -> Option<usize> {
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn range(label: &str, prefix: char) -> Option<(usize, usize)> {
    let label = label.strip_prefix(prefix)?;
    let (line, size) = label.split_once(',').unwrap_or((label, "1"));
    let rows = count(size)?;
    let start = count(line)?.checked_sub(usize::from(rows != 0))?;
    Some((start, rows))
}

pub(super) fn parse(diff: &str) -> Option<Vec<&str>> {
    if diff.is_empty()
        || diff.len() > 1024 * 1024
        || !diff.ends_with('\n')
        || diff.contains('\0')
        || diff.lines().nth(20_000).is_some()
    {
        return None;
    }
    let mut lines = diff.lines().peekable();
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    while let Some(header) = lines.next() {
        let old = label(header, "--- ", "a/")?;
        let new = label(lines.next()?, "+++ ", "b/")?;
        let name = match (old, new) {
            ("", "") => return None,
            ("", path) | (path, "") => path,
            (a, b) if a == b => a,
            _ => return None,
        };
        if names.len() >= 128 || !seen.insert(name) {
            return None;
        }
        names.push(name);
        let mut changed = false;
        let mut previous = (0, 0);
        while let Some(header) = lines.next_if(|line| line.starts_with("@@ ")) {
            let (left, right) = header
                .strip_prefix("@@ ")?
                .strip_suffix(" @@")?
                .split_once(' ')?;
            let (a, mut before) = range(left, '-')?;
            let (b, mut after) = range(right, '+')?;
            // Both unchanged gaps must describe the same source. Otherwise
            // inflated counts can absorb the next file's header as content.
            if a.checked_sub(previous.0)? != b.checked_sub(previous.1)? {
                return None;
            }
            previous = (a.checked_add(before)?, b.checked_add(after)?);
            if (old.is_empty() && before != 0)
                || (new.is_empty() && after != 0)
                || (before == 0 && after == 0)
            {
                return None;
            }
            while before != 0 || after != 0 {
                match lines.next()?.as_bytes().first()? {
                    b' ' => {
                        before = before.checked_sub(1)?;
                        after = after.checked_sub(1)?;
                    }
                    b'-' => {
                        before = before.checked_sub(1)?;
                        changed = true;
                    }
                    b'+' => {
                        after = after.checked_sub(1)?;
                        changed = true;
                    }
                    _ => return None,
                }
                lines.next_if_eq(&"\\ No newline at end of file");
            }
        }
        // The native writer emits just two headers for an empty add/delete.
        if !changed && !old.is_empty() && !new.is_empty() {
            return None;
        }
    }
    (!names.is_empty()).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_real_section_headers_are_subjects() {
        let diff="--- a/a b\n+++ b/a b\n@@ -1,2 +1,2 @@\n common\r\n--- a/fake\n+++ b/fake\n\\ No newline at end of file\n--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+x\n--- a/empty\n+++ /dev/null\n";
        assert_eq!(parse(diff).unwrap(), ["a b", "new", "empty"]);
        for broken in [
            diff.replace("1,2", "1,3"),
            diff.replace("+++ b/a b", "+++ b/other"),
            diff.replace("b/new", "b/a b"),
            diff.replace("0,0", "1,1"),
            diff.replace("+x", "?x"),
            diff.replace("-1,2", "-0,2"),
            diff.replace("-1,2", "-1,18446744073709551616"),
            format!("{diff}garbage\n"),
        ] {
            assert!(parse(&broken).is_none(), "{broken}");
        }
    }
    #[test]
    fn never_admit_a_hidden_ambiguous_or_sensitive_path() {
        for path in [
            "",
            "../x",
            "a//b",
            "a/./x",
            "x\u{202e}q",
            "Q:\u{005c}data",
            "/etc/a",
            "b/credentials.json",
            "nested/.env",
            "AUTH.json",
            "a/b.PEM",
            "test.key",
            "s/../secret",
            "path\tdate",
            "a\rz",
            "path.",
            " space",
            "space ",
        ] {
            assert!(
                parse(&format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+x\n")).is_none(),
                "{path}"
            );
        }
    }
}
