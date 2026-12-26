//! A Git review never carries raw patch text, branch names or command
//! output back to the terminal. Reuse the live viewer’s strict hunk parser.
use super::{hunk, safe_path, sensitive_line, File, Menu, ProtectedValues, BYTES, LINES, SECTIONS};
use crate::tui::state::diff::image::Raster;
use opencode_core::secret_redaction::Redactor;
use opencode_storage::review::{ReviewFile, ReviewFileStatus, SessionReview};

pub(in crate::tui) fn git_path(
    path: &str,
    protected: &ProtectedValues,
    redactor: &Redactor,
) -> bool {
    safe_path(path, protected)
        && !sensitive_line(path)
        && (!redactor.is_active() || redactor.redact(path) == path)
        && path.split('/').all(|part| {
            let name = part.to_ascii_lowercase();
            !matches!(
                name.as_str(),
                ".aws"
                    | ".gnupg"
                    | ".docker"
                    | ".kube"
                    | "auth.json"
                    | ".git-credentials"
                    | ".pypirc"
                    | ".yarnrc"
                    | ".yarnrc.yml"
                    | "id_dsa"
                    | "id_ecdsa"
            ) && !name.contains("credential")
                && !name.ends_with(".jks")
        })
}

struct Change {
    file: File,
    old: Option<String>,
}

pub(in crate::tui) struct GitChanges {
    changes: Vec<Change>,
    limited: bool,
    omitted: usize,
}

impl GitChanges {
    pub(in crate::tui) fn read(
        review: SessionReview,
        protected: &ProtectedValues,
        redactor: &Redactor,
        raster: impl Fn(&ReviewFile) -> Option<Raster>,
    ) -> Self {
        let mut result = Self {
            changes: Vec::new(),
            limited: review.totals.truncated,
            omitted: 0,
        };
        let mut bytes = BYTES;
        let mut lines = LINES;
        for item in review.files {
            if item.binary || item.truncated {
                if !item.truncated && !review.totals.truncated && result.changes.len() < SECTIONS {
                    if let Some(raster) = raster(&item) {
                        result.changes.push(Change {
                            file: File {
                                path: item.path,
                                operation: if item.status == ReviewFileStatus::Added {
                                    "created"
                                } else {
                                    "modified"
                                },
                                source: "Git",
                                reviewed: false,
                                raster: Some(raster),
                                added: 0,
                                removed: 0,
                                hidden: 0,
                                longest: 0,
                                rows: Vec::new(),
                                pairs: Vec::new(),
                            },
                            old: None,
                        });
                        continue;
                    }
                }
                result.omitted += 1;
                continue;
            }
            let used = item.diff.lines().take(lines + 1).count();
            if item.diff.len() > bytes || used > lines || result.changes.len() >= SECTIONS {
                result.limited = true;
                continue;
            }
            bytes -= item.diff.len();
            lines -= used;
            if let Some(mut file) = parse_file(&item, protected) {
                filter_rows(&mut file, protected, redactor);
                result.changes.push(Change {
                    file,
                    old: item.old_path,
                });
            } else {
                result.omitted += 1;
            }
        }
        result
    }

    pub(in crate::tui) fn install(
        self,
        menu: &mut Menu,
        protected: &ProtectedValues,
        redactor: &Redactor,
        allowed: impl Fn(&str) -> bool,
        current: impl Fn(&str, Raster) -> bool,
    ) {
        menu.loading = None;
        menu.limited = self.limited;
        menu.omitted = self.omitted;
        for Change { mut file, old } in self.changes {
            if !allowed(&file.path) || !old.as_deref().is_none_or(&allowed) {
                continue;
            }
            if file
                .raster
                .is_some_and(|image| self.limited || !current(&file.path, image))
            {
                menu.omitted += 1;
                continue;
            }
            // Stored credentials may have changed during the read.
            filter_rows(&mut file, protected, redactor);
            if let Some(old) = old {
                file.path = format!("{old} → {}", file.path);
            }
            menu.files.push(file);
        }
    }
}

fn filter_rows(file: &mut File, protected: &ProtectedValues, redactor: &Redactor) {
    for row in &mut file.rows {
        if protected.contains_diff_value(&row.text)
            || redactor.is_active() && redactor.redact(&row.text) != row.text
        {
            row.text = "[line hidden]".to_owned();
            row.searchable = 0;
            file.hidden += 1;
        }
    }
}

fn parse_file(item: &ReviewFile, protected: &ProtectedValues) -> Option<File> {
    use ReviewFileStatus::*;
    if !item.diff.ends_with('\n')
        || item.diff.contains("PRIVATE KEY-----")
        || item.diff.contains(['\u{fffd}', '\0'])
    {
        return None;
    }
    let path = &item.path;
    let old = item.old_path.as_ref().unwrap_or(path);
    let operation = match (item.status, item.old_path.is_some()) {
        (Added, true) => "copied",
        (Renamed, true) => "renamed",
        (Added, false) => "created",
        (Deleted, false) => "deleted",
        (Modified, false) => "modified",
        _ => return None,
    };

    let mut input = item.diff.lines().peekable();
    if input.next()? != format!("diff --git a/{old} b/{path}") {
        return None;
    }
    let mut mode = false;
    let mut moved = false;
    let mut headers = false;
    while let Some(line) = input.next() {
        if let Some(before) = line.strip_prefix("--- ") {
            let after = input.next()?.strip_prefix("+++ ")?;
            let a = if operation == "created" {
                "/dev/null".into()
            } else {
                format!("a/{old}")
            };
            let b = if operation == "deleted" {
                "/dev/null".into()
            } else {
                format!("b/{path}")
            };
            if before.trim_end_matches('\t') != a || after.trim_end_matches('\t') != b {
                return None;
            }
            headers = true;
            break;
        } else if line.starts_with("index ") {
            let mut fields = line.split_whitespace();
            if fields.nth(2).is_some_and(|value| !regular(value)) || fields.next().is_some() {
                return None;
            }
        } else if line.starts_with("similarity index ") && item.old_path.is_some() {
            let verb = if operation == "copied" {
                "copy"
            } else {
                "rename"
            };
            if input.next()? != format!("{verb} from {old}")
                || input.next()? != format!("{verb} to {path}")
            {
                return None;
            }
            moved = true;
        } else if let Some(value) = line.strip_prefix("old mode ") {
            if !regular(value) || !regular(input.next()?.strip_prefix("new mode ")?) {
                return None;
            }
            mode = true;
        } else if (operation == "created"
            && line.strip_prefix("new file mode ").is_some_and(regular))
            || (operation == "deleted"
                && line.strip_prefix("deleted file mode ").is_some_and(regular))
        {
            mode = true;
        } else {
            return None;
        }
    }
    if moved != item.old_path.is_some() || !(headers || moved || mode) {
        return None;
    }
    let mut file = File {
        path: path.clone(),
        operation,
        source: "Git",
        reviewed: false,
        raster: None,
        added: 0,
        removed: 0,
        hidden: 0,
        longest: 0,
        rows: Vec::new(),
        pairs: Vec::new(),
    };
    let mut ends = (0, 0);
    while input.peek().is_some() {
        ends = hunk(&mut input, &mut file, protected, ends)?;
    }
    if (file.added as u64, file.removed as u64) != (item.additions, item.deletions) {
        return None;
    }
    if file.rows.is_empty() && operation == "modified" {
        if !mode {
            return None;
        }
        file.operation = "mode changed";
    }
    file.pair();
    Some(file)
}

fn regular(mode: &str) -> bool {
    matches!(mode, "100644" | "100755")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_diff_hunks_ignore_function_context_and_reject_ambiguous_or_incomplete_patches() {
        let protected = ProtectedValues::default();
        let item = ReviewFile {
            path: "demo".into(),
            status: ReviewFileStatus::Modified,
            old_path: None,
            additions: 1,
            deletions: 1,
            diff: "diff --git a/demo b/demo\nindex aaaaaaa..bbbbbbb 100644\n--- a/demo\n+++ b/demo\n@@ -12 +12 @@ fn sensitive_context()\n-previous\n+next\n".into(),
            binary: false,
            truncated: false,
        };
        let file = parse_file(&item, &protected).unwrap();
        assert_eq!(file.rows[0].text, "@@ -12 +12 @@");
        assert_eq!(file.rows[1].text, "previous");
        for diff in [
            item.diff.replace("100644", "120000"),
            item.diff.replace("100644", "160000"),
            item.diff.replace("--- a/demo", "--- a/elsewhere"),
            item.diff.replace("+++ b/demo", "+++ b/elsewhere"),
            item.diff.replace("@@ -12 +12", "@@ -12,2 +12"),
            item.diff.replace("+next\n", "+next"),
            format!("{}{}", item.diff, item.diff),
        ] {
            let changed = ReviewFile {
                diff,
                ..item.clone()
            };
            assert!(parse_file(&changed, &protected).is_none());
        }
    }

    #[test]
    fn git_diff_accepts_regular_mode_only_changes_and_rejects_encoded_credentials_in_paths() {
        let protected = ProtectedValues::from_values(vec!["opaque-value".into()]);
        let redactor = protected.output_redactor();
        assert!(!git_path("opaque-value.log", &protected, &redactor));
        assert!(!git_path("b3BhcXVlLXZhbHVl.log", &protected, &redactor));
        assert!(git_path("normal.rs", &protected, &redactor));
        let item = ReviewFile {
            path: "script".into(),
            status: ReviewFileStatus::Modified,
            old_path: None,
            additions: 0,
            deletions: 0,
            diff: "diff --git a/script b/script\nold mode 100644\nnew mode 100755\n".into(),
            binary: false,
            truncated: false,
        };
        let file = parse_file(&item, &protected).unwrap();
        assert_eq!(file.operation, "mode changed");
        assert!(file.rows.is_empty());
    }
}
