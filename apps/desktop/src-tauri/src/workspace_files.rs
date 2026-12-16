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
//!
//! No writes, no shell, no arbitrary absolute paths, no network.

use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use opencode_tui::tui::completions::{list_workspace_files, search_workspace_files};

/// Maximum rows returned by a Quick Open query (backend clamp).
pub const MAX_QUICK_OPEN_RESULTS: usize = 50;
/// Maximum bytes returned by the read-only viewer; files are truncated beyond this.
pub const MAX_READ_BYTES: usize = 512 * 1024;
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

/// Read a workspace file for the read-only viewer.
///
/// Strict containment: relative paths only, no `..`/root/prefix components;
/// canonicalization must stay under the canonical workspace root (symlink
/// escape rejected); missing paths and directories are clean errors; content is
/// capped at [`MAX_READ_BYTES`] with `truncated: true`; binary data returns
/// `binary: true` with empty content.
pub fn read_file(root: &Path, raw: &str) -> Result<WorkspaceFileContent, String> {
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
    let metadata =
        fs::metadata(&canonical).map_err(|error| format!("Could not read `{raw}`: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("`{raw}` is a folder, not a file."));
    }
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
    let path = opencode_core::normalize_path(relative);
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
}
