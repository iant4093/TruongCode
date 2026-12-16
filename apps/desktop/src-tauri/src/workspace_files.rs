//! T17 workspace files for Quick Open (⌘P) and the read-only file viewer.
//!
//! * [`search_files`] reuses the TUI's bounded, `.gitignore`-aware workspace
//!   index (`list_workspace_files` / `search_workspace_files` — hidden files and
//!   `.gitignore` rules honoured, walk bounded by candidates/time, symlinks not
//!   followed) and returns friendly `{path, name, dir}` rows.
//! * [`read_file`] is strictly workspace-contained: only workspace-relative
//!   paths are accepted, `..`/absolute paths are rejected up front, the target
//!   is canonicalized and must stay under the canonical workspace root (so a
//!   symlink pointing outside is rejected too), directories/missing paths are
//!   clean errors, and content is capped at 512 KiB with a `truncated` flag.
//!   NUL bytes or invalid UTF-8 (non-truncated data) are reported as
//!   `binary: true` with no content instead of raw bytes.
//! * [`read_media`] (T59) serves allowlisted images to the viewer's Preview
//!   mode through a separate, strictly 8 MiB-capped command. It reuses the
//!   exact same workspace containment, validates the extension allowlist and
//!   sniffs the magic bytes (PNG/JPEG/GIF/WebP/BMP/SVG) before returning
//!   standard padded base64. Over-cap files are rejected, never truncated.
//!
//! No writes, no shell, no arbitrary absolute paths, no network.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use opencode_tui::tui::completions::{list_workspace_files, search_workspace_files};

use crate::attachments::encode_base64;

/// Maximum rows returned by a Quick Open query (backend clamp).
pub const MAX_QUICK_OPEN_RESULTS: usize = 50;
/// Maximum bytes returned by the read-only viewer; files are truncated beyond this.
pub const MAX_READ_BYTES: usize = 512 * 1024;
/// Maximum bytes returned by the media preview read: 8 MiB (rejected above it).
pub const MAX_MEDIA_BYTES: usize = 8 * 1024 * 1024;
/// Clean error for an image over the media preview cap.
pub const ERR_MEDIA_TOO_LARGE: &str = "File is too large to preview (max 8 MiB).";
/// Maximum files returned by the T32 workspace Files tree listing.
pub const MAX_TREE_FILES: usize = 2000;

/// One Quick Open result row. `path` is workspace-relative with `/` separators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileMatch {
    pub path: String,
    pub name: String,
    pub dir: String,
}

/// T32 workspace Files tree payload: a bounded, sorted, `.gitignore`-aware file
/// list (directories are derived from the paths on the frontend).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTreeListing {
    /// Sorted workspace-relative files (`/` separators), each with `{path, name, dir}`.
    pub files: Vec<WorkspaceFileMatch>,
    /// The effective cap that was applied (1..=2000).
    pub limit: usize,
    /// True when the walk/limit was hit, so the tree may omit some files.
    pub truncated: bool,
}

/// Read-only file viewer payload. `content` is empty when `binary` is true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    pub path: String,
    pub name: String,
    pub dir: String,
    pub extension: Option<String>,
    pub language: Option<String>,
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
    pub content: String,
}

/// T59 image preview payload returned by `read_workspace_media`.
///
/// `base64` is standard padded base64 of the whole file (no `data:` prefix);
/// `bytes` is the decoded byte count. `mime` is always one of the allowlisted
/// image types (`image/png`, `image/jpeg`, `image/gif`, `image/webp`,
/// `image/bmp`, `image/svg+xml`) and matches both the extension and the
/// sniffed magic bytes. Over-cap files are rejected, so there is no
/// truncated media state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMedia {
    pub path: String,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    pub base64: String,
}

fn split_path(path: &str) -> (String, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir.to_owned(), name.to_owned()),
        None => (String::new(), path.to_owned()),
    }
}

/// Search the workspace for Quick Open (`limit` clamped to 1..=50, default 50).
///
/// An empty/blank query returns the bounded workspace index (sorted, directory
/// diverse). A non-empty query uses the same fuzzy path search as `@file`
/// completion, so typing `App`, `app.tsx` or `src/ma` finds the expected file.
/// Ignored/hidden files never appear; a missing workspace simply returns none.
pub fn search_files(root: &Path, query: &str, limit: Option<usize>) -> Vec<WorkspaceFileMatch> {
    let limit = limit
        .unwrap_or(MAX_QUICK_OPEN_RESULTS)
        .clamp(1, MAX_QUICK_OPEN_RESULTS);
    let query = query.trim();
    let paths: Vec<String> = if query.is_empty() {
        let mut listed = list_workspace_files(root, limit);
        listed.sort();
        listed
    } else {
        search_workspace_files(root, query, limit)
            .into_iter()
            .map(|hit| hit.path)
            .collect()
    };
    paths
        .into_iter()
        .take(limit)
        .map(|path| {
            let (dir, name) = split_path(&path);
            WorkspaceFileMatch { path, name, dir }
        })
        .collect()
}

/// Bounded workspace file listing for the T32 Files tree.
///
/// Reuses the same `.gitignore`/hidden-aware workspace walk as Quick Open but
/// asks for the flat search index (which has no directory bucket quota) so a
/// large folder is not truncated to a handful of entries. `limit` defaults to
/// [`MAX_TREE_FILES`] and is clamped to `1..=MAX_TREE_FILES`; the result is
/// sorted by path and reports `truncated` when the cap was reached.
pub fn list_tree_files(root: &Path, limit: Option<usize>) -> WorkspaceTreeListing {
    let limit = limit.unwrap_or(MAX_TREE_FILES).clamp(1, MAX_TREE_FILES);
    let hits = search_workspace_files(root, "", limit);
    let truncated = hits.len() >= limit;
    let mut paths: Vec<String> = hits.into_iter().map(|hit| hit.path).collect();
    paths.sort();
    paths.dedup();
    let files = paths
        .into_iter()
        .map(|path| {
            let (dir, name) = split_path(&path);
            WorkspaceFileMatch { path, name, dir }
        })
        .collect();
    WorkspaceTreeListing {
        files,
        limit,
        truncated,
    }
}

fn language_for_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "rs" => Some("Rust"),
        "ts" | "tsx" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "json" => Some("JSON"),
        "md" | "mdx" => Some("Markdown"),
        "toml" => Some("TOML"),
        "css" => Some("CSS"),
        "html" | "htm" => Some("HTML"),
        "py" => Some("Python"),
        "sh" | "bash" | "zsh" => Some("Shell"),
        "yml" | "yaml" => Some("YAML"),
        "sql" => Some("SQL"),
        "go" => Some("Go"),
        "c" | "h" => Some("C"),
        "cpp" | "cc" | "cxx" | "hpp" => Some("C++"),
        "xml" => Some("XML"),
        "txt" => Some("Text"),
        _ => None,
    }
}

/// Decode bytes as UTF-8 text. Returns `None` for binary data: NUL bytes are
/// treated as binary outright; invalid UTF-8 is binary unless the buffer was
/// truncated at the size cap, where up to three trailing bytes may be trimmed
/// so a multi-byte character cut at the boundary does not look binary.
fn decode_text(mut bytes: Vec<u8>, truncated: bool) -> Option<String> {
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return None;
    }
    let mut attempts = 0;
    loop {
        match String::from_utf8(bytes) {
            Ok(text) => return Some(text),
            Err(error) => {
                attempts += 1;
                if !truncated || attempts > 3 {
                    return None;
                }
                bytes = error.into_bytes();
                let next_len = bytes.len().saturating_sub(1);
                if next_len == bytes.len() {
                    return None;
                }
                bytes.truncate(next_len);
            }
        }
    }
}

fn outside_error(raw: &str) -> String {
    format!("`{raw}` is outside the workspace; only workspace-relative files can be opened.")
}

/// Shared strict containment guard for the read-only file viewer and the T59
/// media preview.
///
/// Relative paths only; no `..`/root/prefix components up front; the candidate
/// is canonicalized and must stay under the canonical workspace root (so a
/// symlink pointing outside is rejected); missing paths, the workspace root
/// itself and directories are clean errors. Returns the canonical target, the
/// normalized workspace-relative path and the target metadata.
fn resolve_workspace_file(
    root: &Path,
    raw: &str,
) -> Result<(PathBuf, String, fs::Metadata), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Choose a file to open.".to_owned());
    }
    let input = Path::new(raw);
    if input.is_absolute()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || input.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(outside_error(raw));
    }
    let root = fs::canonicalize(root).map_err(|_| {
        "The workspace folder is not available, so files cannot be opened.".to_owned()
    })?;
    let candidate = root.join(input);
    let canonical = fs::canonicalize(&candidate)
        .map_err(|_| format!("`{raw}` was not found in the workspace."))?;
    if !canonical.starts_with(&root) {
        return Err(outside_error(raw));
    }
    let relative = canonical
        .strip_prefix(&root)
        .map_err(|_| outside_error(raw))?;
    if relative.as_os_str().is_empty() {
        return Err(
            "Choose a file inside the workspace, not the workspace folder itself.".to_owned(),
        );
    }
    let path = opencode_core::normalize_path(relative);
    let metadata =
        fs::metadata(&canonical).map_err(|error| format!("Could not read `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("`{raw}` is a folder, not a file."));
    }
    Ok((canonical, path, metadata))
}

/// Read a workspace file for the read-only viewer.
///
/// Strict containment: relative paths only, no `..`/root/prefix components;
/// canonicalization must stay under the canonical workspace root (symlink
/// escape rejected); missing paths and directories are clean errors; content is
/// capped at [`MAX_READ_BYTES`] with `truncated: true`; binary data returns
/// `binary: true` with empty content.
pub fn read_file(root: &Path, raw: &str) -> Result<WorkspaceFileContent, String> {
    let raw = raw.trim();
    let (canonical, path, metadata) = resolve_workspace_file(root, raw)?;
    let size = metadata.len();
    let mut file =
        fs::File::open(&canonical).map_err(|error| format!("Could not open `{raw}`: {error}"))?;
    let mut bytes: Vec<u8> = Vec::new();
    file.by_ref()
        .take((MAX_READ_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read `{raw}`: {error}"))?;
    let truncated = bytes.len() > MAX_READ_BYTES;
    if truncated {
        bytes.truncate(MAX_READ_BYTES);
    }
    let decoded = decode_text(bytes, truncated);
    let binary = decoded.is_none();
    let (dir, name) = split_path(&path);
    let extension = Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_owned);
    let language = extension
        .as_deref()
        .and_then(language_for_extension)
        .map(str::to_owned);
    Ok(WorkspaceFileContent {
        path,
        name,
        dir,
        extension,
        language,
        size,
        truncated: truncated && !binary,
        binary,
        content: decoded.unwrap_or_default(),
    })
}

/// Map an allowlisted image extension to its MIME type.
fn media_mime_for_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

/// True when the bytes look like an SVG document after optional BOM,
/// whitespace, XML declaration, comments and a doctype. The root element must
/// be `<svg>` — an HTML page that merely embeds an `<svg>` tag does not match.
fn looks_like_svg(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let prefix = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(prefix);
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?xml") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = after[end + 2..].trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = after[end + 3..].trim_start();
        } else if rest
            .get(..9)
            .is_some_and(|head| head.eq_ignore_ascii_case("<!DOCTYPE"))
        {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    let lower = rest.to_ascii_lowercase();
    let Some(after_tag) = lower.strip_prefix("<svg") else {
        return false;
    };
    match after_tag.chars().next() {
        None => true,
        Some('>') | Some('/') => true,
        Some(character) => character.is_whitespace(),
    }
}

/// MIME type implied by the first bytes of an allowlisted image, if any.
fn sniff_media_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if looks_like_svg(bytes) {
        return Some("image/svg+xml");
    }
    None
}

/// Read an allowlisted image for the T59 FileViewer Preview mode.
///
/// Same strict workspace containment as [`read_file`] (symlink escapes,
/// absolute/`..` paths, missing files and directories are rejected). Only
/// PNG/JPEG/GIF/WebP/BMP/SVG files are served; the file must be a regular
/// file no larger than [`MAX_MEDIA_BYTES`] (over-cap files are rejected with
/// [`ERR_MEDIA_TOO_LARGE`], never truncated) and its bytes must match the
/// extension's MIME type. Returns standard padded base64; nothing is logged.
pub fn read_media(root: &Path, raw: &str) -> Result<WorkspaceMedia, String> {
    let raw = raw.trim();
    let (canonical, path, metadata) = resolve_workspace_file(root, raw)?;
    if !metadata.is_file() {
        return Err(format!("`{raw}` is not a regular file."));
    }
    let (_, name) = split_path(&path);
    let extension = Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let Some(mime) = media_mime_for_extension(&extension) else {
        return Err(format!(
            "`{raw}` isn't a supported image type. Only PNG, JPEG, GIF, WebP, BMP and SVG images can be previewed."
        ));
    };
    if metadata.len() > MAX_MEDIA_BYTES as u64 {
        return Err(ERR_MEDIA_TOO_LARGE.to_owned());
    }
    let mut file =
        fs::File::open(&canonical).map_err(|error| format!("Could not open `{raw}`: {error}"))?;
    let mut bytes: Vec<u8> =
        Vec::with_capacity(metadata.len().min(MAX_MEDIA_BYTES as u64) as usize);
    file.by_ref()
        .take((MAX_MEDIA_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read `{raw}`: {error}"))?;
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(ERR_MEDIA_TOO_LARGE.to_owned());
    }
    if bytes.is_empty() {
        return Err(format!("`{raw}` is empty."));
    }
    if sniff_media_mime(&bytes) != Some(mime) {
        return Err(format!("`{raw}` does not match its image file type."));
    }
    Ok(WorkspaceMedia {
        path,
        name,
        mime: mime.to_owned(),
        bytes: bytes.len() as u64,
        base64: encode_base64(&bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temp root");
        let root_path = root.path();
        fs::create_dir_all(root_path.join("src")).expect("src");
        fs::create_dir_all(root_path.join("docs")).expect("docs");
        fs::create_dir_all(root_path.join("ignored-dir")).expect("ignored dir");
        fs::write(root_path.join("README.md"), "# Demo\n\nHello T17.\n").expect("readme");
        fs::write(
            root_path.join("src/App.tsx"),
            "export function App() {\n  return <div>Hello</div>;\n}\n",
        )
        .expect("app");
        fs::write(
            root_path.join("src/main.tsx"),
            "import { App } from './App';\n",
        )
        .expect("main");
        fs::write(root_path.join("docs/notes.md"), "notes\n").expect("notes");
        fs::write(root_path.join("ignored.txt"), "secret ignored\n").expect("ignored");
        fs::write(root_path.join(".env"), "TOKEN=hidden\n").expect("hidden");
        fs::write(root_path.join("ignored-dir/skip.rs"), "fn skip() {}\n").expect("skip");
        fs::write(root_path.join(".gitignore"), "ignored.txt\nignored-dir/\n").expect("gitignore");
        root
    }

    #[test]
    fn search_returns_friendly_rows_filters_ignored_and_honours_limit() {
        let root = fixture();
        let hits = search_files(root.path(), "App", Some(10));
        assert_eq!(hits.len(), 1, "hits: {hits:?}");
        assert_eq!(hits[0].path, "src/App.tsx");
        assert_eq!(hits[0].name, "App.tsx");
        assert_eq!(hits[0].dir, "src");

        let notes = search_files(root.path(), "notes", None);
        assert_eq!(notes[0].path, "docs/notes.md");
        assert_eq!(notes[0].dir, "docs");

        // Empty query → bounded index (no hidden/.gitignored files), sorted.
        let all = search_files(root.path(), "  ", None);
        let paths: Vec<&str> = all.iter().map(|hit| hit.path.as_str()).collect();
        assert!(paths.contains(&"src/App.tsx"));
        assert!(paths.contains(&"README.md"));
        assert!(
            !paths.iter().any(|path| path.contains("ignored")),
            "ignored/hidden leaked: {paths:?}"
        );
        assert!(!paths.contains(&".env"));
        assert!(
            paths.windows(2).all(|pair| pair[0] <= pair[1]),
            "sorted: {paths:?}"
        );

        // Limit is clamped (0 → at least 1 row; huge → max 50) and honoured.
        let limited = search_files(root.path(), "", Some(2));
        assert_eq!(limited.len(), 2);
        assert_eq!(search_files(root.path(), "", Some(0)).len(), 1);
        assert!(search_files(root.path(), "", Some(9999)).len() <= MAX_QUICK_OPEN_RESULTS);

        // Ignored files never surface through a search either.
        assert!(search_files(root.path(), "ignored", None).is_empty());
    }

    #[test]
    fn read_returns_content_size_language_and_relative_path() {
        let root = fixture();
        let file = read_file(root.path(), "src/App.tsx").expect("read app");
        assert_eq!(file.path, "src/App.tsx");
        assert_eq!(file.name, "App.tsx");
        assert_eq!(file.dir, "src");
        assert_eq!(file.extension.as_deref(), Some("tsx"));
        assert_eq!(file.language.as_deref(), Some("TypeScript"));
        assert_eq!(
            file.content,
            "export function App() {\n  return <div>Hello</div>;\n}\n"
        );
        assert_eq!(file.size, file.content.len() as u64);
        assert!(!file.truncated && !file.binary);

        let readme = read_file(root.path(), "README.md").expect("read readme");
        assert_eq!(readme.language.as_deref(), Some("Markdown"));
        let unknown = read_file(root.path(), "ignored.txt").expect("read txt");
        assert_eq!(unknown.language.as_deref(), Some("Text"));
    }

    #[test]
    fn read_truncates_files_over_the_512kib_cap() {
        let root = tempfile::tempdir().expect("root");
        let mut big = "a".repeat(MAX_READ_BYTES);
        big.push_str("TAIL");
        fs::write(root.path().join("big.txt"), &big).expect("big");
        let file = read_file(root.path(), "big.txt").expect("read big");
        assert!(file.truncated, "truncated flag");
        assert!(!file.binary);
        assert_eq!(file.content.len(), MAX_READ_BYTES);
        assert_eq!(file.size, big.len() as u64);
        assert!(!file.content.contains("TAIL"));
    }

    #[test]
    fn read_flags_nul_and_invalid_utf8_as_binary_without_content() {
        let root = tempfile::tempdir().expect("root");
        fs::write(root.path().join("image.bin"), [0u8, 1, 2, 3, 4, 5]).expect("nul");
        let bin = read_file(root.path(), "image.bin").expect("binary result ok");
        assert!(bin.binary);
        assert_eq!(bin.content, "");
        assert_eq!(bin.size, 6);
        assert!(!bin.truncated);

        fs::write(root.path().join("bad.dat"), [0xff, 0xfe, 0xfd, 0x80]).expect("bad utf8");
        let bad = read_file(root.path(), "bad.dat").expect("invalid utf8 ok");
        assert!(bad.binary);
        assert_eq!(bad.content, "");
    }

    #[test]
    fn read_rejects_outside_missing_directory_and_traversal_paths() {
        let root = fixture();
        let outside = tempfile::tempdir().expect("outside");
        fs::write(outside.path().join("secret.txt"), "secret").expect("secret");

        for bad in [
            "/etc/passwd",
            outside.path().join("secret.txt").to_str().expect("path"),
            "../outside/secret.txt",
            "src/../../outside.txt",
        ] {
            let error = read_file(root.path(), bad).expect_err("outside rejected");
            assert!(
                error.contains("outside the workspace"),
                "bad {bad:?} → {error}"
            );
        }
        let missing = read_file(root.path(), "src/nope.ts").expect_err("missing rejected");
        assert!(missing.contains("was not found"), "{missing}");
        let dir = read_file(root.path(), "src").expect_err("directory rejected");
        assert!(dir.contains("folder, not a file"), "{dir}");
        let empty = read_file(root.path(), "   ").expect_err("empty rejected");
        assert_eq!(empty, "Choose a file to open.");
        let root_itself = read_file(root.path(), ".").expect_err("root rejected");
        assert!(
            root_itself.contains("workspace folder itself") || root_itself.contains("folder"),
            "{root_itself}"
        );
    }

    #[test]
    fn tree_listing_is_sorted_ignored_aware_and_bounded() {
        let root = fixture();
        let listing = list_tree_files(root.path(), None);
        let paths: Vec<&str> = listing
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert!(paths.contains(&"README.md"), "{paths:?}");
        assert!(paths.contains(&"src/App.tsx"), "{paths:?}");
        assert!(paths.contains(&"src/main.tsx"), "{paths:?}");
        assert!(paths.contains(&"docs/notes.md"), "{paths:?}");
        assert!(
            !paths.iter().any(|path| path.contains("ignored")),
            "{paths:?}"
        );
        assert!(!paths.iter().any(|path| path == &".env"), "{paths:?}");
        assert!(
            paths.windows(2).all(|pair| pair[0] <= pair[1]),
            "sorted: {paths:?}"
        );
        assert_eq!(listing.limit, MAX_TREE_FILES);
        assert!(!listing.truncated);
        let app = listing
            .files
            .iter()
            .find(|file| file.path == "src/App.tsx")
            .expect("app row");
        assert_eq!(app.name, "App.tsx");
        assert_eq!(app.dir, "src");

        // Explicit limit clamps to 1..=MAX_TREE_FILES and reports truncation.
        let capped = list_tree_files(root.path(), Some(2));
        assert_eq!(capped.files.len(), 2);
        assert_eq!(capped.limit, 2);
        assert!(capped.truncated);
        let zero = list_tree_files(root.path(), Some(0));
        assert_eq!(zero.files.len(), 1);
        assert_eq!(zero.limit, 1);
        assert!(zero.truncated);
        let huge = list_tree_files(root.path(), Some(99_999));
        assert_eq!(huge.limit, MAX_TREE_FILES);
        assert!(!huge.truncated);
    }

    #[test]
    fn tree_listing_handles_a_missing_workspace_without_error() {
        let missing = tempfile::tempdir().expect("temp");
        let listing = list_tree_files(&missing.path().join("gone"), None);
        assert!(listing.files.is_empty());
        assert!(!listing.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn read_rejects_symlinks_escaping_the_workspace() {
        use std::os::unix::fs::symlink;
        let root = fixture();
        let outside = tempfile::tempdir().expect("outside");
        let secret: PathBuf = outside.path().join("secret.txt");
        fs::write(&secret, "top secret").expect("secret");
        symlink(&secret, root.path().join("src/escape.txt")).expect("symlink");

        let error =
            read_file(root.path(), "src/escape.txt").expect_err("escaping symlink rejected");
        assert!(error.contains("outside the workspace"), "{error}");
        // The symlink also must not be served through a search hit.
        assert!(search_files(root.path(), "escape", None).is_empty());
    }

    // -----------------------------------------------------------------------
    // T59 — workspace media read for the FileViewer image preview
    // -----------------------------------------------------------------------

    const PNG_BYTES: [u8; 16] = [
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];

    fn media_fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("root");
        fs::write(root.path().join("pixel.png"), PNG_BYTES).expect("png");
        fs::write(
            root.path().join("photo.jpg"),
            [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'],
        )
        .expect("jpeg");
        fs::write(root.path().join("anim.gif"), b"GIF89a\x01\x00\x01\x00").expect("gif");
        fs::write(
            root.path().join("pic.webp"),
            b"RIFF\x24\x00\x00\x00WEBPVP8 ",
        )
        .expect("webp");
        fs::write(
            root.path().join("bitmap.bmp"),
            b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00",
        )
        .expect("bmp");
        fs::write(
            root.path().join("icon.svg"),
            "<?xml version=\"1.0\"?>\n<!-- icon -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 4\"><rect width=\"4\" height=\"4\"/></svg>\n",
        )
        .expect("svg");
        fs::write(root.path().join("notes.txt"), "plain text").expect("txt");
        root
    }

    #[test]
    fn media_returns_mime_base64_and_bytes_for_allowlisted_images() {
        let root = media_fixture();
        let cases: [(&str, &str, &[u8]); 6] = [
            ("pixel.png", "image/png", &PNG_BYTES),
            (
                "photo.jpg",
                "image/jpeg",
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'],
            ),
            ("anim.gif", "image/gif", b"GIF89a\x01\x00\x01\x00"),
            ("pic.webp", "image/webp", b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            (
                "bitmap.bmp",
                "image/bmp",
                b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00",
            ),
            (
                "icon.svg",
                "image/svg+xml",
                b"<?xml version=\"1.0\"?>\n<!-- icon -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 4\"><rect width=\"4\" height=\"4\"/></svg>\n",
            ),
        ];
        for (name, mime, raw) in cases {
            let media = read_media(root.path(), name).expect(name);
            assert_eq!(media.path, name);
            assert_eq!(media.name, name);
            assert_eq!(media.mime, mime);
            assert_eq!(media.bytes, raw.len() as u64);
            assert_eq!(media.base64, crate::attachments::encode_base64(raw));
            assert_eq!(
                crate::attachments::decode_base64(&media.base64).expect("valid base64"),
                raw
            );
        }
        // Uppercase extensions are accepted (the resolved extension is lowercased).
        fs::write(root.path().join("UPPER.PNG"), PNG_BYTES).expect("upper png");
        assert_eq!(
            read_media(root.path(), "UPPER.PNG")
                .expect("upper png")
                .mime,
            "image/png"
        );
    }

    #[test]
    fn media_rejects_unsupported_types_mismatched_content_and_empty_files() {
        let root = media_fixture();
        let unsupported = read_media(root.path(), "notes.txt").expect_err("txt rejected");
        assert!(
            unsupported.contains("isn't a supported image type"),
            "{unsupported}"
        );
        assert!(
            unsupported.contains("PNG, JPEG, GIF, WebP, BMP and SVG"),
            "{unsupported}"
        );
        let extensionless = read_media(root.path(), "notes").expect_err("missing rejected");
        assert!(extensionless.contains("was not found"), "{extensionless}");

        fs::write(
            root.path().join("fake.png"),
            "<html><script>alert(1)</script></html>",
        )
        .expect("fake png");
        let mismatch = read_media(root.path(), "fake.png").expect_err("mismatch rejected");
        assert!(
            mismatch.contains("does not match its image file type"),
            "{mismatch}"
        );

        // A real PNG renamed .jpg must not be served under the wrong MIME.
        fs::write(root.path().join("renamed.jpg"), PNG_BYTES).expect("renamed");
        let renamed = read_media(root.path(), "renamed.jpg").expect_err("renamed rejected");
        assert!(
            renamed.contains("does not match its image file type"),
            "{renamed}"
        );

        fs::write(root.path().join("empty.png"), []).expect("empty png");
        let empty = read_media(root.path(), "empty.png").expect_err("empty rejected");
        assert!(empty.contains("is empty"), "{empty}");

        // An HTML page that merely embeds an <svg> is not an SVG document.
        fs::write(
            root.path().join("page.svg"),
            "<html><body><svg></svg></body></html>",
        )
        .expect("html as svg");
        let html_svg = read_media(root.path(), "page.svg").expect_err("html as svg rejected");
        assert!(
            html_svg.contains("does not match its image file type"),
            "{html_svg}"
        );
    }

    #[test]
    fn media_svg_sniff_accepts_bom_doctype_comments_and_rejects_embedded_svg() {
        for valid in [
            "<svg></svg>",
            "<svg/>",
            "  \n<svg width=\"4\"></svg>",
            "\u{feff}<?xml version=\"1.0\"?><svg></svg>",
            "<?xml version=\"1.0\"?>\n<!-- note -->\n<svg></svg>",
            "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<svg></svg>",
            "<SVG VIEWBOX=\"0 0 4 4\"></SVG>",
        ] {
            assert!(looks_like_svg(valid.as_bytes()), "should be svg: {valid:?}");
        }
        for invalid in [
            "",
            "hello",
            "<html><svg></svg></html>",
            "<div><svg/></div>",
            "<?xml version=\"1.0\"?><html></html>",
            "<svgx></svgx>",
            "<svg:svg xmlns:svg=\"http://www.w3.org/2000/svg\"></svg:svg>",
        ] {
            assert!(
                !looks_like_svg(invalid.as_bytes()),
                "should not be svg: {invalid:?}"
            );
        }
    }

    #[test]
    fn media_rejects_over_cap_and_accepts_exactly_the_cap() {
        let root = tempfile::tempdir().expect("root");
        let mut oversized = vec![0u8; MAX_MEDIA_BYTES + 1];
        oversized[..PNG_BYTES.len()].copy_from_slice(&PNG_BYTES);
        fs::write(root.path().join("huge.png"), &oversized).expect("huge");
        let error = read_media(root.path(), "huge.png").expect_err("over cap rejected");
        assert_eq!(error, ERR_MEDIA_TOO_LARGE);
        assert_eq!(error, "File is too large to preview (max 8 MiB).");

        // Exactly 8 MiB is still allowed (and returned whole, base64-encoded).
        let mut at_cap = vec![0u8; MAX_MEDIA_BYTES];
        at_cap[..PNG_BYTES.len()].copy_from_slice(&PNG_BYTES);
        fs::write(root.path().join("at-cap.png"), &at_cap).expect("at cap");
        let media = read_media(root.path(), "at-cap.png").expect("at cap allowed");
        assert_eq!(media.bytes, MAX_MEDIA_BYTES as u64);
        assert_eq!(media.mime, "image/png");
        assert_eq!(
            crate::attachments::decode_base64(&media.base64)
                .expect("valid base64")
                .len(),
            MAX_MEDIA_BYTES
        );
    }

    #[test]
    fn media_rejects_outside_missing_directory_and_traversal_paths() {
        let root = media_fixture();
        let outside = tempfile::tempdir().expect("outside");
        let outside_png = outside.path().join("secret.png");
        fs::write(&outside_png, PNG_BYTES).expect("outside png");
        for bad in [
            "/etc/passwd",
            outside_png.to_str().expect("path"),
            "../outside/secret.png",
            "src/../../outside.png",
        ] {
            let error = read_media(root.path(), bad).expect_err("outside rejected");
            assert!(
                error.contains("outside the workspace"),
                "bad {bad:?} → {error}"
            );
        }
        let missing = read_media(root.path(), "missing.png").expect_err("missing rejected");
        assert!(missing.contains("was not found"), "{missing}");
        let dir = read_media(root.path(), ".").expect_err("root rejected");
        assert!(
            dir.contains("workspace folder itself") || dir.contains("folder, not a file"),
            "{dir}"
        );
        fs::create_dir(root.path().join("folder.png")).expect("dir named png");
        let folder = read_media(root.path(), "folder.png").expect_err("directory rejected");
        assert!(folder.contains("folder, not a file"), "{folder}");
        let empty = read_media(root.path(), "   ").expect_err("empty rejected");
        assert_eq!(empty, "Choose a file to open.");
    }

    #[cfg(unix)]
    #[test]
    fn media_rejects_symlinks_escaping_the_workspace() {
        use std::os::unix::fs::symlink;
        let root = media_fixture();
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret.png");
        fs::write(&secret, PNG_BYTES).expect("outside png");
        symlink(&secret, root.path().join("escape.png")).expect("symlink");
        let error = read_media(root.path(), "escape.png").expect_err("escaping symlink rejected");
        assert!(error.contains("outside the workspace"), "{error}");
        // A symlink that stays inside the workspace is still contained and
        // resolves to its canonical workspace-relative target.
        symlink(root.path().join("pixel.png"), root.path().join("alias.png")).expect("alias");
        let alias = read_media(root.path(), "alias.png").expect("inside symlink allowed");
        assert_eq!(alias.path, "pixel.png");
        assert_eq!(alias.mime, "image/png");
    }
}
