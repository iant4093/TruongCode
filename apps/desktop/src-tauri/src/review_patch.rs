//! T92 — unified patch assembly and atomic `.patch` writer for Review export.
//!
//! `export_review_patch` re-reads the selected review source on the host (the
//! same validation as `review_changes`), assembles a real unified patch from
//! the returned per-file diffs and writes it atomically to the `.patch` path
//! the user chose in the native save dialog. The frontend never supplies
//! patch content, so the exported bytes always match the live review source
//! and cannot be tampered with or go stale between copy and export.
//!
//! Assembly mirrors `apps/desktop/src/lib/reviewPatch.ts`:
//!   * every text `ReviewFile.diff` from the host is already a complete
//!     `git diff` patch (`diff --git`, `---`, `+++`, hunks, file-mode/rename
//!     headers); it is concatenated byte-for-byte, only separated/normalized
//!     with a final newline;
//!   * a headerless unified diff (`---`/`+++` only) gets a `diff --git` line
//!     derived from the review row's own old/new paths; hunks stay exact;
//!   * binary files carry no diff text; they produce an honest
//!     `diff --git` + `Binary files … differ` marker (not an applicable Git
//!     binary patch — the review DTO has no blob data);
//!   * truncated/omitted files are counted and reported so the UI can warn;
//!     their partial hunks are written as returned.
//!
//! Deleted/added files keep Git's own `/dev/null` `---`/`+++` headers and
//! renamed files keep `a/old` → `b/new` headers; nothing is fabricated beyond
//! the standard `diff --git` line for headerless fixtures and the binary
//! marker. The writer caps the patch at 8 MiB, validates the destination
//! (absolute, regular target, existing parent, `.patch` extension enforced or
//! appended) and replaces the target through a same-directory temp file +
//! fsync + rename so a failed write never truncates an existing file.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use opencode_storage::review::{ReviewFile, ReviewFileStatus};
use uuid::Uuid;

/// Maximum accepted patch payload for one export (8 MiB). Review payloads
/// themselves are bounded to 512 KiB, so this is a defensive outer cap.
pub const MAX_REVIEW_PATCH_BYTES: usize = 8 * 1024 * 1024;

/// Assembled patch plus honest counters for the export result/toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewPatch {
    /// Unified patch text (`diff --git` sections, newline-terminated).
    pub text: String,
    /// File sections written (text diffs + binary markers).
    pub files: usize,
    /// Binary files represented by a `Binary files … differ` marker.
    pub binary: usize,
    /// Selected files flagged truncated by the review bounds.
    pub truncated: usize,
    /// Selected files with no textual diff and no binary marker (omitted).
    pub skipped: usize,
}

/// Git C-style quoting for one path token only when it needs it. Spaces stay
/// unquoted (matching `git diff`); quotes, backslashes and control characters
/// are escaped so a header line can never be split.
pub fn quote_git_path(prefix: &str, path: &str) -> String {
    let raw = format!("{prefix}{path}");
    if !raw
        .chars()
        .any(|ch| ch == '"' || ch == '\\' || ch.is_control())
    {
        return raw;
    }
    let mut escaped = String::with_capacity(raw.len() + 2);
    escaped.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other if other.is_control() => {
                let code = other as u32;
                escaped.push_str(&format!("\\{code:03o}"));
            }
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

fn old_path_of(file: &ReviewFile) -> &str {
    file.old_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .unwrap_or(&file.path)
}

/// A real host diff already starts with `diff --git`; a headerless unified
/// diff gets the matching `diff --git` line derived from the review row's own
/// old/new paths. Hunk bytes are never rewritten.
pub fn ensure_file_header(file: &ReviewFile, diff: &str) -> String {
    let mut first_two = diff.split('\n').take(2);
    let first = first_two.next().unwrap_or("");
    let second = first_two.next().unwrap_or("");
    if first.starts_with("diff --git ") {
        return diff.to_owned();
    }
    if first.starts_with("--- ") && second.starts_with("+++ ") {
        return format!(
            "diff --git {} {}\n{}",
            quote_git_path("a/", old_path_of(file)),
            quote_git_path("b/", &file.path),
            diff
        );
    }
    diff.to_owned()
}

/// Honest binary marker for a binary review file (empty `diff`): the standard
/// `diff --git` + `Binary files … differ` lines. Not an applicable Git binary
/// patch — the review DTO carries no binary blob data.
pub fn binary_patch_marker(file: &ReviewFile) -> String {
    let old_path = old_path_of(file);
    let explicit_old = file
        .old_path
        .as_deref()
        .is_some_and(|path| !path.trim().is_empty());
    // A copy is reported as `added` with `old_path` set; a real new file has
    // no old path (and therefore /dev/null in the marker).
    let copied = file.status == ReviewFileStatus::Added && explicit_old && old_path != file.path;
    let renamed = file.status == ReviewFileStatus::Renamed && explicit_old && old_path != file.path;
    let old_ref = if file.status == ReviewFileStatus::Added && !copied {
        "/dev/null".to_owned()
    } else {
        quote_git_path("a/", old_path)
    };
    let new_ref = if file.status == ReviewFileStatus::Deleted {
        "/dev/null".to_owned()
    } else {
        quote_git_path("b/", &file.path)
    };
    let detail = if copied {
        format!(
            "copy from {}\ncopy to {}\n",
            quote_git_path("", old_path),
            quote_git_path("", &file.path)
        )
    } else if renamed {
        format!(
            "rename from {}\nrename to {}\n",
            quote_git_path("", old_path),
            quote_git_path("", &file.path)
        )
    } else {
        String::new()
    };
    format!(
        "diff --git {} {}\n{}Binary files {} and {} differ\n",
        quote_git_path("a/", old_path),
        quote_git_path("b/", &file.path),
        detail,
        old_ref,
        new_ref
    )
}

fn file_patch_part(file: &ReviewFile) -> Option<(String, bool)> {
    if !file.diff.trim().is_empty() {
        return Some((ensure_file_header(file, &file.diff), false));
    }
    if file.binary {
        return Some((binary_patch_marker(file), true));
    }
    None
}

/// Assemble the unified patch for the whole review (`only: None`) or one
/// reviewed file path (`only: Some(path)` — must match a row in `files`).
///
/// Validation: an unknown `only` path, an empty review, a selected file with
/// no patch content and a patch over the 8 MiB cap are clean `String` errors.
pub fn assemble_review_patch(
    files: &[ReviewFile],
    only: Option<&str>,
) -> Result<ReviewPatch, String> {
    let selected: Vec<&ReviewFile> = match only {
        Some(wanted) => {
            let matching: Vec<&ReviewFile> =
                files.iter().filter(|file| file.path == wanted).collect();
            if matching.len() != 1 {
                return Err("The selected file is not part of this review.".to_owned());
            }
            matching
        }
        None => files.iter().collect(),
    };

    let mut text = String::new();
    let mut included = 0usize;
    let mut binary = 0usize;
    let mut truncated = 0usize;
    let mut skipped = 0usize;
    for file in &selected {
        if file.truncated {
            truncated += 1;
        }
        let Some((part, is_binary)) = file_patch_part(file) else {
            skipped += 1;
            continue;
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&part);
        included += 1;
        if is_binary {
            binary += 1;
        }
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if text.is_empty() {
        return Err(if only.is_some() {
            "The selected file has no patch content to export.".to_owned()
        } else {
            "There are no changes to export as a patch.".to_owned()
        });
    }
    if text.len() > MAX_REVIEW_PATCH_BYTES {
        return Err(format!(
            "The review patch is too large to export ({} MiB limit).",
            MAX_REVIEW_PATCH_BYTES / (1024 * 1024)
        ));
    }
    Ok(ReviewPatch {
        text,
        files: included,
        binary,
        truncated,
        skipped,
    })
}

/// Resolve and validate the user-selected `.patch` export path.
///
/// * absolute path naming a file (no NUL, no trailing separator);
/// * missing extension gets `.patch` appended; `.patch` (any case) is kept;
///   any other extension is rejected;
/// * the final path must not be a directory or other non-file;
/// * the parent directory must already exist.
pub fn resolve_patch_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("Choose a file path for the review patch.".to_owned());
    }
    if raw.contains('\0') {
        return Err("The review patch path is invalid.".to_owned());
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("Choose an absolute path for the review patch.".to_owned());
    }
    if path.file_name().is_none() {
        return Err("Choose a file name for the review patch.".to_owned());
    }
    let resolved = match path.extension() {
        Some(extension) if extension.eq_ignore_ascii_case("patch") => path.to_path_buf(),
        Some(extension) if !extension.is_empty() => {
            return Err(format!(
                "Choose a .patch file for the review patch (got .{}).",
                extension.to_string_lossy()
            ));
        }
        _ => {
            let mut name = path.as_os_str().to_os_string();
            name.push(".patch");
            PathBuf::from(name)
        }
    };
    match fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(format!(
                "Cannot save the review patch to {}: that path is a directory.",
                resolved.display()
            ));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(format!(
                "Cannot save the review patch to {}: that path is not a regular file.",
                resolved.display()
            ));
        }
        Ok(_) | Err(_) => {}
    }
    let parent = resolved.parent().ok_or_else(|| {
        "Choose a file inside an existing folder for the review patch.".to_owned()
    })?;
    match fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "Could not save the review patch: {} is not a folder.",
                parent.display()
            ));
        }
        Err(_) => {
            return Err(format!(
                "Could not save the review patch: the folder {} does not exist.",
                parent.display()
            ));
        }
    }
    Ok(resolved)
}

/// Validate `patch`, then atomically write it to `raw_path` (see
/// [`resolve_patch_path`]). Returns the final path actually written (with
/// `.patch` appended when the selected path had no extension).
///
/// The destination is replaced by renaming a freshly written, fsynced temp
/// file in the same directory, so readers never observe a partial patch and
/// an existing file survives a failed write untouched.
pub fn write_review_patch_file(raw_path: &str, patch: &str) -> Result<PathBuf, String> {
    write_review_patch_guarded(raw_path, patch, || Ok(()))
}

/// Revalidate before creating any output and immediately before publishing.
/// Keep the caller's guard across each operation, never across the slow
/// write and fsync. A cancelled or superseded action leaves no temp file.
pub(crate) fn write_review_patch_guarded<G>(
    raw_path: &str,
    patch: &str,
    current: impl Fn() -> Result<G, String>,
) -> Result<PathBuf, String> {
    if patch.trim().is_empty() {
        return Err("The review patch is empty.".to_owned());
    }
    if patch.len() > MAX_REVIEW_PATCH_BYTES {
        return Err(format!(
            "The review patch is too large to export ({} MiB limit).",
            MAX_REVIEW_PATCH_BYTES / (1024 * 1024)
        ));
    }
    let path = resolve_patch_path(raw_path)?;
    let parent = path.parent().ok_or_else(|| {
        "Choose a file inside an existing folder for the review patch.".to_owned()
    })?;
    let file_name = path
        .file_name()
        .ok_or_else(|| "Choose a file name for the review patch.".to_owned())?;
    let temp_path = parent.join(format!(
        ".{}.{}.tmp",
        file_name.to_string_lossy(),
        Uuid::new_v4()
    ));
    let mut file = {
        let _guard = current()?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| {
                format!(
                    "Could not write the review patch to {}: {error}",
                    parent.display()
                )
            })?
    };
    let written = file
        .write_all(patch.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let result = written
        .map_err(|error| {
            format!(
                "Could not write the review patch to {}: {error}",
                parent.display()
            )
        })
        .and_then(|()| {
            let _guard = current()?;
            fs::rename(&temp_path, &path).map_err(|error| {
                format!(
                    "Could not save the review patch to {}: {error}",
                    path.display()
                )
            })
        });
    if let Err(error) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    use tempfile::TempDir;

    fn text_file(path: &str, diff: &str) -> ReviewFile {
        ReviewFile {
            path: path.to_owned(),
            status: ReviewFileStatus::Modified,
            old_path: None,
            additions: 1,
            deletions: 1,
            diff: diff.to_owned(),
            binary: false,
            truncated: false,
        }
    }

    const APP_DIFF: &str = "diff --git a/src/app.ts b/src/app.ts\nindex 1111111..2222222 100644\n--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n";
    const GONE_DIFF: &str = "diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";

    #[test]
    fn assemble_keeps_host_diffs_exact_and_newline_separated() {
        let mut added = text_file(
            "new.txt",
            "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+fresh\n",
        );
        added.status = ReviewFileStatus::Added;
        let gone = ReviewFile {
            status: ReviewFileStatus::Deleted,
            ..text_file("old.txt", GONE_DIFF)
        };
        let app = text_file("src/app.ts", APP_DIFF);
        let patch = assemble_review_patch(&[app.clone(), added.clone(), gone.clone()], None)
            .expect("assemble");
        let expected = format!("{APP_DIFF}{}{GONE_DIFF}", added.diff);
        assert_eq!(patch.text, expected);
        assert_eq!(patch.files, 3);
        assert_eq!(patch.binary, 0);
        assert_eq!(patch.truncated, 0);
        assert_eq!(patch.skipped, 0);
        // Exact file content survives: every diff appears verbatim, once.
        assert_eq!(patch.text.matches(APP_DIFF).count(), 1);
        assert!(patch.text.ends_with('\n'));
        // No fabricated content: concatenation is the whole patch.
        assert!(patch.text.contains("--- /dev/null"));
        assert!(patch.text.contains("+++ /dev/null"));
        assert!(!patch.text.contains("index 0000000"));
    }

    #[test]
    fn headerless_diff_gets_a_derived_git_header_without_touching_hunks() {
        let headerless = "--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1 +1 @@\n-old\n+new\n";
        let file = text_file("src/app.ts", headerless);
        let patch = assemble_review_patch(&[file], None).expect("assemble");
        assert_eq!(
            patch.text,
            format!("diff --git a/src/app.ts b/src/app.ts\n{headerless}")
        );

        let renamed = ReviewFile {
            path: "src/new-name.ts".to_owned(),
            status: ReviewFileStatus::Renamed,
            old_path: Some("src/old-name.ts".to_owned()),
            ..text_file("src/new-name.ts", headerless)
        };
        let patch = assemble_review_patch(&[renamed], None).expect("assemble renamed");
        assert!(patch
            .text
            .starts_with("diff --git a/src/old-name.ts b/src/new-name.ts\n--- a/src/app.ts\n"));
        // A diff that already has a git header is never re-headered.
        let real = text_file("src/app.ts", APP_DIFF);
        let patch = assemble_review_patch(&[real], None).expect("assemble real");
        assert_eq!(patch.text.matches("diff --git").count(), 1);
    }

    #[test]
    fn binary_files_get_honest_markers_and_are_never_faked_as_patches() {
        let binary = |path: &str, status: ReviewFileStatus, old_path: Option<&str>| ReviewFile {
            path: path.to_owned(),
            status,
            old_path: old_path.map(str::to_owned),
            additions: 0,
            deletions: 0,
            diff: String::new(),
            binary: true,
            truncated: false,
        };
        let added = binary("assets/logo.png", ReviewFileStatus::Added, None);
        let deleted = binary("assets/old.png", ReviewFileStatus::Deleted, None);
        let renamed = binary(
            "assets/new.bin",
            ReviewFileStatus::Renamed,
            Some("assets/old.bin"),
        );
        // Copies are reported as `added` with `old_path` set (not /dev/null).
        let copied = binary(
            "assets/copy.bin",
            ReviewFileStatus::Added,
            Some("assets/source.bin"),
        );
        let patch =
            assemble_review_patch(&[added, deleted, renamed, copied], None).expect("assemble");
        assert_eq!(patch.files, 4);
        assert_eq!(patch.binary, 4);
        assert_eq!(patch.skipped, 0);
        assert_eq!(
            patch.text,
            [
                "diff --git a/assets/logo.png b/assets/logo.png",
                "Binary files /dev/null and b/assets/logo.png differ",
                "diff --git a/assets/old.png b/assets/old.png",
                "Binary files a/assets/old.png and /dev/null differ",
                "diff --git a/assets/old.bin b/assets/new.bin",
                "rename from assets/old.bin",
                "rename to assets/new.bin",
                "Binary files a/assets/old.bin and b/assets/new.bin differ",
                "diff --git a/assets/source.bin b/assets/copy.bin",
                "copy from assets/source.bin",
                "copy to assets/copy.bin",
                "Binary files a/assets/source.bin and b/assets/copy.bin differ",
                "",
            ]
            .join("\n")
        );
        // No fabricated hunk or binary payload.
        assert!(!patch.text.contains("GIT binary patch"));
        assert!(!patch.text.contains("@@"));
    }

    #[test]
    fn exact_file_scope_never_trims_or_selects_ambiguous_siblings() {
        let sibling = text_file("app.ts", APP_DIFF);
        let chosen = text_file(" app.ts", "diff --git a/ app.ts b/ app.ts\n+chosen\n");
        let files = [sibling, chosen.clone()];
        let patch = assemble_review_patch(&files, Some(" app.ts")).expect("exact path");
        assert_eq!(patch.files, 1);
        assert_eq!(patch.text, chosen.diff);
        assert!(assemble_review_patch(&files, Some("app.ts ")).is_err());
        assert!(assemble_review_patch(&[chosen.clone(), chosen], Some(" app.ts")).is_err());
    }

    #[test]
    fn refusal_before_any_output_or_after_sync_keeps_the_old_file_untouched() {
        let output = tempfile::tempdir().expect("output");
        let path = output.path().join("review.patch");
        fs::write(&path, "original").expect("existing patch");
        for deny in 1..=2 {
            let calls = std::cell::Cell::new(0);
            let saved = write_review_patch_guarded(&path.to_string_lossy(), APP_DIFF, || {
                let next = calls.get() + 1;
                calls.set(next);
                assert_eq!(fs::read_dir(output.path()).expect("files").count(), next);
                if next == deny {
                    Err("stale".to_owned())
                } else {
                    Ok(())
                }
            });
            assert_eq!(saved.expect_err("stale"), "stale");
            assert_eq!(calls.get(), deny);
            assert_eq!(fs::read_to_string(&path).expect("file"), "original");
            assert_eq!(fs::read_dir(output.path()).expect("files").count(), 1);
        }
    }

    #[test]
    fn only_file_filters_counts_truncation_and_rejects_unknown_or_empty() {
        let mut first = text_file("src/app.ts", APP_DIFF);
        let mut second = text_file(
            "src/big.ts",
            "diff --git a/src/big.ts b/src/big.ts\n--- a/src/big.ts\n+++ b/src/big.ts\n@@ -1 +1 @@\n-a\n+b\n",
        );
        second.truncated = true;
        first.truncated = false;
        let binary = ReviewFile {
            path: "img.png".to_owned(),
            status: ReviewFileStatus::Added,
            old_path: None,
            additions: 0,
            deletions: 0,
            diff: String::new(),
            binary: true,
            truncated: false,
        };
        let empty = text_file("empty.txt", "");
        let files = [first, second, binary, empty];

        let all = assemble_review_patch(&files, None).expect("all");
        assert_eq!(all.files, 3);
        assert_eq!(all.binary, 1);
        assert_eq!(all.truncated, 1);
        assert_eq!(all.skipped, 1);
        assert_eq!(all.text.matches("diff --git").count(), 3);
        assert!(!all.text.contains("empty.txt"));

        let one = assemble_review_patch(&files, Some("src/app.ts")).expect("one");
        assert_eq!(one.text, APP_DIFF);
        assert_eq!(
            (one.files, one.binary, one.truncated, one.skipped),
            (1, 0, 0, 0)
        );

        let one_binary = assemble_review_patch(&files, Some("img.png")).expect("binary");
        assert_eq!(one_binary.binary, 1);
        assert!(one_binary
            .text
            .contains("Binary files /dev/null and b/img.png differ"));

        let unknown = assemble_review_patch(&files, Some("nope.ts")).expect_err("unknown file");
        assert_eq!(unknown, "The selected file is not part of this review.");
        let no_content = assemble_review_patch(&files, Some("empty.txt")).expect_err("empty file");
        assert_eq!(
            no_content,
            "The selected file has no patch content to export."
        );
        let empty_review = assemble_review_patch(&[], None).expect_err("empty review");
        assert_eq!(empty_review, "There are no changes to export as a patch.");
        let only_empty =
            assemble_review_patch(&[text_file("empty.txt", "")], None).expect_err("all empty");
        assert_eq!(only_empty, "There are no changes to export as a patch.");
    }

    #[test]
    fn patch_over_the_8_mib_cap_is_rejected_before_any_write() {
        let oversized = format!(
            "diff --git a/huge.txt b/huge.txt\n--- a/huge.txt\n+++ b/huge.txt\n@@ -1 +1 @@\n-{}\n+{}\n",
            "a".repeat(MAX_REVIEW_PATCH_BYTES),
            "b".repeat(MAX_REVIEW_PATCH_BYTES),
        );
        let error = assemble_review_patch(&[text_file("huge.txt", &oversized)], None)
            .expect_err("oversized patch");
        assert!(error.contains("too large to export"), "{error}");
        assert!(error.contains("8 MiB"), "{error}");
    }

    #[test]
    fn paths_with_quotes_controls_and_spaces_are_quoted_only_when_needed() {
        assert_eq!(quote_git_path("a/", "src/app.ts"), "a/src/app.ts");
        assert_eq!(quote_git_path("a/", "docs/my file.md"), "a/docs/my file.md");
        assert_eq!(
            quote_git_path("a/", "weird\"name\\tab\t.txt"),
            "\"a/weird\\\"name\\\\tab\\t.txt\""
        );
        let control = quote_git_path("a/", "bad\nname");
        assert_eq!(control, "\"a/bad\\nname\"");
    }

    #[test]
    fn resolve_patch_path_validates_absolute_extension_and_parent() {
        let root = TempDir::new().expect("temp dir");
        let base = root.path();
        let plain = base.join("review");
        assert_eq!(
            resolve_patch_path(&plain.to_string_lossy()).expect("append ext"),
            base.join("review.patch")
        );
        let upper = base.join("REVIEW.PATCH");
        assert_eq!(
            resolve_patch_path(&upper.to_string_lossy()).expect("upper ext"),
            upper
        );
        let existing = base.join("existing.patch");
        fs::write(&existing, "old contents").expect("write existing");
        assert_eq!(
            resolve_patch_path(&existing.to_string_lossy()).expect("existing file"),
            existing
        );
        let dir_target = base.join("folder.patch");
        fs::create_dir(&dir_target).expect("create directory target");
        for (raw, needle) in [
            ("".to_owned(), "Choose a file path"),
            ("   ".to_owned(), "Choose a file path"),
            ("relative.patch".to_owned(), "absolute path"),
            ("/tmp/bad\u{0}.patch".to_owned(), "invalid"),
            (dir_target.to_string_lossy().into_owned(), "is a directory"),
            (
                base.join("notes.txt").to_string_lossy().into_owned(),
                "Choose a .patch file",
            ),
            (
                base.join("missing-dir")
                    .join("review.patch")
                    .to_string_lossy()
                    .into_owned(),
                "does not exist",
            ),
        ] {
            let error = resolve_patch_path(&raw).expect_err(&format!("should reject {raw:?}"));
            assert!(error.contains(needle), "{raw:?} -> {error}");
        }
    }

    #[test]
    fn writer_is_atomic_replaces_existing_files_and_cleans_up_temp_files() {
        let root = TempDir::new().expect("temp dir");
        let target = root.path().join("review.patch");
        fs::write(&target, "previous export").expect("seed existing");

        let saved = write_review_patch_file(&target.to_string_lossy(), APP_DIFF).expect("write");
        assert_eq!(saved, target);
        assert_eq!(fs::read_to_string(&target).expect("read saved"), APP_DIFF);
        let leftovers: Vec<String> = fs::read_dir(root.path())
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        // The chosen path without an extension resolves to `<name>.patch`.
        let no_ext = root.path().join("review");
        let saved = write_review_patch_file(&no_ext.to_string_lossy(), GONE_DIFF).expect("no ext");
        assert_eq!(saved, no_ext.with_extension("patch"));
        assert_eq!(
            fs::read_to_string(&saved).expect("read no-ext patch"),
            GONE_DIFF
        );
    }

    #[test]
    fn writer_rejects_empty_oversized_and_bad_paths_without_touching_existing_files() {
        let root = TempDir::new().expect("temp dir");
        let target = root.path().join("review.patch");
        fs::write(&target, "keep me").expect("seed existing");

        let empty = write_review_patch_file(&target.to_string_lossy(), "   ").expect_err("empty");
        assert!(empty.contains("empty"), "{empty}");
        let oversized = write_review_patch_file(
            &target.to_string_lossy(),
            &"x".repeat(MAX_REVIEW_PATCH_BYTES + 1),
        )
        .expect_err("oversized");
        assert!(oversized.contains("too large"), "{oversized}");
        let wrong_ext = root.path().join("review.txt");
        let error =
            write_review_patch_file(&wrong_ext.to_string_lossy(), APP_DIFF).expect_err("wrong ext");
        assert!(error.contains(".patch"), "{error}");
        // Existing target is untouched after every rejected write, and no temp
        // file remains.
        assert_eq!(
            fs::read_to_string(&target).expect("still exists"),
            "keep me"
        );
        let leftovers: Vec<String> = fs::read_dir(root.path())
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    fn git(cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Review Test")
            .env("GIT_AUTHOR_EMAIL", "review@example.test")
            .env("GIT_COMMITTER_NAME", "Review Test")
            .env("GIT_COMMITTER_EMAIL", "review@example.test")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// T92: a patch built from real `git diff` output applies cleanly to a
    /// clean checkout at the baseline commit (`git apply --check` + `git apply`).
    #[test]
    fn assembled_patch_from_real_git_diffs_applies_to_a_clean_checkout() {
        let root = TempDir::new().expect("temp dir");
        let repo = root.path().join("repo");
        fs::create_dir_all(repo.join("src")).expect("create repo");
        git(&repo, &["init", "-q"]);
        fs::write(
            repo.join("src/app.ts"),
            "const mode = 'old';\nexport default mode;\n",
        )
        .expect("write app");
        fs::write(repo.join("old.txt"), "gone soon\n").expect("write old");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "baseline"]);

        // Real working-tree changes: modify, add, delete.
        fs::write(
            repo.join("src/app.ts"),
            "const mode = 'new';\nexport default mode;\n",
        )
        .expect("modify app");
        fs::write(repo.join("src/added.ts"), "export const added = true;\n").expect("add file");
        fs::remove_file(repo.join("old.txt")).expect("delete old");
        git(&repo, &["add", "-A"]);

        let app_diff = git(
            &repo,
            &[
                "diff",
                "--cached",
                "--no-color",
                "--unified=3",
                "--",
                "src/app.ts",
            ],
        );
        let added_diff = git(
            &repo,
            &[
                "diff",
                "--cached",
                "--no-color",
                "--unified=3",
                "--",
                "src/added.ts",
            ],
        );
        let old_diff = git(
            &repo,
            &[
                "diff",
                "--cached",
                "--no-color",
                "--unified=3",
                "--",
                "old.txt",
            ],
        );
        let files = vec![
            text_file("src/app.ts", &app_diff),
            ReviewFile {
                path: "src/added.ts".to_owned(),
                status: ReviewFileStatus::Added,
                old_path: None,
                additions: 1,
                deletions: 0,
                diff: added_diff,
                binary: false,
                truncated: false,
            },
            ReviewFile {
                status: ReviewFileStatus::Deleted,
                ..text_file("old.txt", &old_diff)
            },
        ];
        let patch = assemble_review_patch(&files, None).expect("assemble real patch");
        assert_eq!(patch.files, 3);

        // Reset to the baseline commit and prove `git apply` accepts the patch.
        git(&repo, &["reset", "-q", "--hard", "HEAD"]);
        git(&repo, &["clean", "-q", "-fd"]);
        let patch_path = root.path().join("review.patch");
        write_review_patch_file(&patch_path.to_string_lossy(), &patch.text).expect("write patch");
        let check = Command::new("git")
            .args(["apply", "--check", patch_path.to_string_lossy().as_ref()])
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("git apply --check");
        assert!(
            check.status.success(),
            "git apply --check rejected patch: {}\n{}",
            String::from_utf8_lossy(&check.stderr),
            patch.text
        );
        git(&repo, &["apply", patch_path.to_string_lossy().as_ref()]);
        assert_eq!(
            fs::read_to_string(repo.join("src/app.ts")).expect("app after apply"),
            "const mode = 'new';\nexport default mode;\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("src/added.ts")).expect("added after apply"),
            "export const added = true;\n"
        );
        assert!(!repo.join("old.txt").exists(), "deleted file stays deleted");

        // A single-file patch applies on its own too.
        let single = assemble_review_patch(&files, Some("src/added.ts")).expect("single");
        assert_eq!(single.files, 1);
        git(&repo, &["reset", "-q", "--hard", "HEAD"]);
        git(&repo, &["clean", "-q", "-fd"]);
        let single_path = root.path().join("single.patch");
        write_review_patch_file(&single_path.to_string_lossy(), &single.text)
            .expect("write single");
        git(&repo, &["apply", single_path.to_string_lossy().as_ref()]);
        assert!(repo.join("src/added.ts").exists());
        assert_eq!(
            fs::read_to_string(repo.join("src/app.ts")).expect("app untouched"),
            "const mode = 'old';\nexport default mode;\n"
        );
    }
}
