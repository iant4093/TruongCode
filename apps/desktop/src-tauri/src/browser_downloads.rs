//! T95 — managed in-app browser downloads.
//!
//! The Browser child webview's `on_download` hook (Tauri 2.13) feeds every
//! download attempt into a [`DownloadStore`] owned by the [`crate::browser::BrowserManager`].
//! Pages are untrusted: a download URL, its suggested filename and any redirect
//! are page/server-controlled data. This module therefore **never** lets the
//! page pick a destination:
//!
//! * **Managed directory** — files are written only under
//!   `<user Downloads>/TruongCode/` (resolved with `directories::UserDirs`, with
//!   `${XDG_DATA_HOME:-~/.local/share}/opencode-rs/downloads` as the fallback
//!   when the OS has no Downloads folder). The directory is created on the
//!   first download with owner-only (`0700`) permissions on Unix and rejected
//!   if it is itself a symbolic link.
//! * **Safe filenames** — the suggested name from the platform (which covers
//!   `Content-Disposition` and the `download` attribute) is sanitized, or the
//!   last URL path segment is percent-decoded and sanitized. Path separators,
//!   traversal (`..`), control/bidi/zero-width format characters and
//!   Windows-forbidden characters are removed or replaced, Windows reserved
//!   device names are prefixed with `_`, leading/trailing dots and spaces are
//!   stripped, the extension is kept and the name is capped at
//!   [`MAX_FILENAME_CHARS`] characters. Empty names fall back to `download`.
//!   Existing files *and* names already tracked by this manager get a
//!   `name (2).ext`-style suffix so two downloads never share a destination.
//! * **Containment** — every destination is `managed_dir.join(sanitized_name)`
//!   with the managed directory canonicalized first; a destination that is not
//!   a direct child is refused. `Open` / `Reveal` only resolve an entry id, only
//!   for a completed download, and re-verify that the file is a regular file
//!   (not a symlink) whose canonical parent is the managed directory.
//! * **Honest lifecycle** — `on_download` only reports `Requested` and
//!   `Finished` (there is no progress/bytes callback and no cancel hook), so
//!   entries go `downloading` → `completed` / `failed`. Native completion is
//!   scoped to the original tab, full request identity and, when supplied,
//!   the assigned destination. A pathless callback cannot select between
//!   concurrent identical requests. Mixed outcomes are never guessed.
//!   The native callback carries no file handle. A successful callback pins
//!   the file identity for subsequent Open and Reveal, but cannot prove
//!   provenance before that first check. Failed native downloads may leave
//!   a partial file. Unverified files are never opened or removed.
//! * **Bounded history** — at most [`MAX_DOWNLOAD_HISTORY`] entries are kept in
//!   memory (oldest finished entries are evicted first; in-flight entries are
//!   never evicted, and when every slot is in-flight a new request is denied
//!   cleanly). History is manager-level (persists across tab switches/tab
//!   close, not across app restarts) and does not own files. Clear history
//!   removes finished entries only, never files, and leaves in-flight downloads
//!   running (they cannot be cancelled).
//! * **Redacted display URL** — entries store the existing diagnostics URL
//!   sanitizer output ([`crate::browser_diag::sanitize_url`]): userinfo
//!   stripped, sensitive query values replaced with `REDACTED`, fragment
//!   dropped and `data:` URLs replaced by `data:[omitted]`. The raw URL is
//!   never persisted or emitted.
//! * **Launching** — `Open` uses the OS default handler and `Reveal` selects the
//!   file in the system file manager. Windows selects the native shell item
//!   directly and restricts Open to documents and media. Other launches use argv (no
//!   shell, null stdio, detached reaper) for a path that passed the containment
//!   guard. Downloaded files are untrusted data: nothing is auto-opened or
//!   executed, and the UI labels them as untrusted.
//!
//! Platform coverage caveat: the macOS WKWebView path (HTTP `Content-Disposition`
//! attachments, `<a download>`, navigation to an attachment and same-origin
//! `blob:` anchors) is the live-tested one; Windows WebView2 and Linux
//! WebKitGTK use the same Tauri hook but were not live-tested. `on_download`
//! only fires for downloads WebKit/Tauri hand to the host; a page script that
//! writes files any other way is outside this module's control (the child
//! webview is still sandboxed/incognito with all permission requests denied).

mod ownership;
#[cfg(test)]
mod tests_ownership;

use ownership::{Outcome, Ownership};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use tauri::Url;
use uuid::Uuid;

use crate::browser_diag::sanitize_url;
use crate::file_identity::stamp;
use opencode_core::now_millis;

/// Tauri event carrying one [`BrowserDownload`] entry (requested or finished).
/// Emitted only to the `main` app webview — never to a child browser page.
pub const BROWSER_DOWNLOAD_EVENT: &str = "browser-download";

/// Maximum number of download entries kept in memory (newest first).
pub const MAX_DOWNLOAD_HISTORY: usize = 100;

/// Maximum length of a managed download filename in Unicode scalar values.
pub const MAX_FILENAME_CHARS: usize = 120;

/// Name of the managed directory inside the user's Downloads folder.
pub const DOWNLOAD_DIR_NAME: &str = "TruongCode";

/// Fallback filename when neither the platform suggestion nor the URL path
/// yields a usable name (e.g. `data:` URLs, bare hosts, traversal-only names).
pub const FALLBACK_FILENAME: &str = "download";

/// Fallback data directory names (used only when no Downloads folder exists).
const FALLBACK_DATA_DIR: &str = "opencode-rs";
const FALLBACK_DOWNLOAD_DIR: &str = "downloads";

/// Extensions (including the dot) longer than this are not treated as an
/// extension for the length cap: the whole name is truncated instead, so a
/// hostile "name.aaaa…" cannot crowd out the stem.
const MAX_EXTENSION_CHARS: usize = 21;

/// Upper bound on collision attempts before giving up cleanly.
const MAX_FILENAME_ATTEMPTS: u32 = 10_000;

/// Clean, generic failure text stored on a failed entry (no platform error
/// internals, paths or URLs are ever copied in).
pub const DOWNLOAD_FAILED_ERROR: &str = "The download failed.";

/// "Success" reported by the platform but no file exists at the destination.
pub const DOWNLOAD_MISSING_ERROR: &str = "The download ended without writing a file.";

/// The destination is not a regular file we created (e.g. replaced by a
/// symlink or a directory) — never opened and never trusted.
pub const DOWNLOAD_UNSAFE_ERROR: &str = "The downloaded file could not be verified.";

/// Clean error for an entry id that is not in the current history.
pub const UNKNOWN_DOWNLOAD_ERROR: &str = "Unknown download. It may have been cleared from history.";

/// Clean error when the entry is still in flight.
pub const DOWNLOAD_IN_PROGRESS_ERROR: &str = "The download has not finished yet.";

/// Clean error when the entry failed (so there is no file to open/reveal).
pub const DOWNLOAD_FAILED_OPEN_ERROR: &str =
    "This download failed, so there is no file to open or reveal.";

/// Clean error for a missing managed directory at request time.
pub const NO_DOWNLOADS_DIR_ERROR: &str = "No Downloads folder is available for this account.";

/// Lifecycle of one managed download. `on_download` exposes no progress or
/// byte callback, so there is no intermediate progress state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    Downloading,
    Completed,
    Failed,
}

/// One managed download entry, as emitted over `browser-download` and listed by
/// `browser_downloads`. The URL is already sanitized/redacted; filenames are
/// sanitized; paths are absolute paths inside the managed directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownload {
    /// Stable id `dl_<uuid>` (accepted by `open_browser_download` /
    /// `reveal_browser_download`).
    pub id: String,
    /// Stable sort key across out-of-order request and finish delivery.
    #[serde(default)]
    pub requested_sequence: u64,
    /// Store revision when this entry last changed, independent of wall time.
    #[serde(default)]
    pub sequence: u64,
    /// UI hint only. The launcher must always recheck type and file identity.
    #[serde(default)]
    pub open_allowed: bool,
    /// Browser tab id at request time (`None` when unknown).
    pub tab_id: Option<String>,
    /// Display label of the tab that requested the download (e.g. `Tab 2`).
    pub tab_label: Option<String>,
    /// Redacted display URL (sanitizer output; never the raw URL).
    pub url: String,
    /// Sanitized final filename inside the managed directory.
    pub filename: String,
    /// Absolute destination path inside the managed directory.
    pub path: String,
    pub status: DownloadStatus,
    /// Unix epoch milliseconds when the download was requested.
    pub requested_at: i64,
    /// Unix epoch milliseconds when the download finished (completed or failed).
    pub finished_at: Option<i64>,
    /// Final file size when the file was verified after completion.
    pub size_bytes: Option<u64>,
    /// Clean generic error for a failed download; `None` otherwise.
    pub error: Option<String>,
}

/// `browser_downloads` / `clear_browser_downloads` result: newest-first entries
/// plus the history cap (so the UI can trim live-event updates identically).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownloads {
    /// Full snapshots subsume every event through this store revision.
    #[serde(default)]
    pub sequence: u64,
    pub entries: Vec<BrowserDownload>,
    pub max_entries: usize,
}

impl BrowserDownloads {
    /// Empty snapshot (useful for tests / wire assertions).
    pub fn empty() -> Self {
        Self {
            sequence: 0,
            entries: Vec::new(),
            max_entries: MAX_DOWNLOAD_HISTORY,
        }
    }
}

/// Is `c` a Unicode format/bidi/zero-width control that should never appear in
/// a filename (it could visually spoof an extension)? Removed, not replaced.
fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Characters that are path separators or forbidden on Windows/macOS.
fn is_forbidden_filename_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
}

/// Windows reserved device names (case-insensitive, including a trailing
/// extension such as `CON.txt` or `nul.tar.gz`).
fn is_windows_reserved(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).trim_end();
    let upper = base.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
        .is_some_and(|port| {
            matches!(
                port,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// Split a sanitized name into stem + extension (including the dot). Only a
/// trailing dot group of at most [`MAX_EXTENSION_CHARS`] characters after a
/// non-leading dot is treated as an extension.
fn split_extension(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.') else {
        return (name, "");
    };
    if dot == 0 {
        return (name, "");
    }
    let ext = &name[dot..];
    if ext.chars().count() > MAX_EXTENSION_CHARS || ext == "." {
        return (name, "");
    }
    (&name[..dot], ext)
}

/// Sanitize an untrusted filename candidate. Returns `None` when nothing usable
/// remains (empty, only separators, traversal, dots/spaces, control chars).
///
/// The candidate is *not* percent-decoded here: suggestions from the platform
/// are already decoded names, and decoding a second time would corrupt a
/// literal `%20` the user meant to keep. URL path segments are decoded by
/// `last_url_segment` before reaching this function.
pub fn sanitize_download_candidate(raw: &str) -> Option<String> {
    // Keep only the last non-empty segment of any path-like value.
    let segment = raw
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or("");
    if segment.is_empty() {
        return None;
    }
    let mut cleaned = String::with_capacity(segment.len());
    for c in segment.chars() {
        if c.is_control() || is_format_char(c) {
            continue;
        }
        if is_forbidden_filename_char(c) {
            cleaned.push('_');
        } else {
            cleaned.push(c);
        }
    }
    // Trim surrounding whitespace and surrounding dots/spaces (hidden files,
    // `.`/`..`, trailing Windows dots).
    let trimmed = cleaned.trim().trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        return None;
    }
    // Collapse runs of dots so no `..` sequence survives inside a managed name
    // (e.g. WebKit's sanitized suggestion `.._.._evil-report.txt` →
    // `_._evil-report.txt`; `a...b` → `a.b`). Never a path component either way.
    let mut collapsed = trimmed.to_owned();
    while collapsed.contains("..") {
        collapsed = collapsed.replace("..", ".");
    }
    let cleaned = collapsed.trim().trim_matches(['.', ' ']);
    if cleaned.is_empty() {
        return None;
    }

    let (raw_stem, ext) = split_extension(cleaned);
    let reserved = is_windows_reserved(raw_stem);
    let prefix = if reserved { "_" } else { "" };
    let max_stem = MAX_FILENAME_CHARS.saturating_sub(ext.chars().count() + prefix.len());
    let mut stem: String = raw_stem.chars().take(max_stem).collect();
    stem = stem.trim_end_matches([' ', '.']).to_owned();
    if stem.is_empty() {
        stem = FALLBACK_FILENAME.to_owned();
        // The fallback itself must fit the stem budget (it always does for the
        // caps above, but keep the invariant total <= MAX_FILENAME_CHARS).
        if stem.chars().count() > max_stem {
            stem = stem.chars().take(max_stem).collect();
        }
    }
    let mut name = format!("{prefix}{stem}{ext}");
    if name.chars().count() > MAX_FILENAME_CHARS {
        name = name.chars().take(MAX_FILENAME_CHARS).collect();
    }
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(name)
}

/// Sanitize a filename candidate, falling back to [`FALLBACK_FILENAME`].
pub fn sanitize_download_filename(raw: &str) -> String {
    sanitize_download_candidate(raw).unwrap_or_else(|| FALLBACK_FILENAME.to_owned())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Best-effort percent-decoding of a URL path segment: valid `%XX` escapes are
/// decoded to bytes, invalid sequences stay literal and the result is converted
/// to UTF-8 lossily (never panics, never unbounded — input is a URL segment).
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Filename suggestion derived from a download URL (no network, no headers):
/// the last non-empty path segment, percent-decoded. `data:` URLs and bare
/// hosts yield `None`; a `blob:` URL falls back to the last segment of its
/// embedded URL (WKWebView usually supplies the `download` attribute name via
/// the platform suggestion, which takes precedence).
fn last_url_segment(url: &Url) -> Option<String> {
    // Only web URLs carry a meaningful filename path. `data:`, `about:blank`,
    // `javascript:` and friends never do (and must not leak their payload).
    if !matches!(url.scheme(), "http" | "https" | "blob") {
        return None;
    }
    let path = url.path();
    let segment = path.rsplit('/').find(|part| !part.is_empty())?;
    let decoded = percent_decode(segment);
    if decoded.trim().is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Decide the managed filename for a download request: the platform suggestion
/// (from `destination`'s file name — covers `Content-Disposition` and the HTML
/// `download` attribute) when usable, else the URL path segment, else
/// [`FALLBACK_FILENAME`]. Always returns a sanitized single-component name.
pub fn derive_download_filename(url: &Url, suggested: Option<&str>) -> String {
    if let Some(name) = suggested.and_then(sanitize_download_candidate) {
        return name;
    }
    if let Some(segment) = last_url_segment(url) {
        if let Some(name) = sanitize_download_candidate(&segment) {
            return name;
        }
    }
    FALLBACK_FILENAME.to_owned()
}

/// `name` for collision `index` (1 = original, 2 = `stem (2)ext`, …), keeping
/// the extension and the [`MAX_FILENAME_CHARS`] cap (stem truncated if needed).
fn collision_filename(stem: &str, ext: &str, index: u32) -> String {
    if index <= 1 {
        return format!("{stem}{ext}");
    }
    let suffix = format!(" ({index})");
    let max_stem = MAX_FILENAME_CHARS.saturating_sub(ext.chars().count() + suffix.chars().count());
    let mut base: String = stem.chars().take(max_stem).collect();
    base = base.trim_end_matches([' ', '.']).to_owned();
    if base.is_empty() {
        base = FALLBACK_FILENAME.to_owned();
        if base.chars().count() > max_stem {
            base = base.chars().take(max_stem).collect();
        }
    }
    format!("{base}{suffix}{ext}")
}

/// Is `filename` a single safe normal path component (no separators,
/// traversal, control chars or surrounding dots)?
fn is_safe_filename(filename: &str) -> bool {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.ends_with(['.', ' '])
        || is_windows_reserved(filename)
        || filename.chars().count() > MAX_FILENAME_CHARS
    {
        return false;
    }
    if filename
        .chars()
        .any(|c| is_forbidden_filename_char(c) || is_format_char(c) || c.is_control())
    {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// True when `path` is an absolute direct child of `dir` (one normal component
/// below it) — used to refuse anything outside the managed directory.
fn is_direct_child(dir: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path.parent() == Some(dir)
        && matches!(path.components().next_back(), Some(Component::Normal(_)))
}

/// Pure resolution of the managed download directory from injected OS values:
/// prefer `<user Downloads>/TruongCode`, else
/// `${XDG_DATA_HOME:-<home>/.local/share}/opencode-rs/downloads`. Non-absolute
/// inputs are ignored; `None` when nothing usable exists.
pub fn resolve_downloads_dir(
    user_downloads: Option<&Path>,
    xdg_data_home: Option<&Path>,
    home_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(downloads) = user_downloads.filter(|path| path.is_absolute()) {
        if !downloads.as_os_str().is_empty() {
            return Some(downloads.join(DOWNLOAD_DIR_NAME));
        }
    }
    if let Some(xdg) = xdg_data_home.filter(|path| path.is_absolute()) {
        return Some(xdg.join(FALLBACK_DATA_DIR).join(FALLBACK_DOWNLOAD_DIR));
    }
    if let Some(home) = home_dir.filter(|path| path.is_absolute()) {
        return Some(
            home.join(".local")
                .join("share")
                .join(FALLBACK_DATA_DIR)
                .join(FALLBACK_DOWNLOAD_DIR),
        );
    }
    None
}

/// Resolve the managed download directory from the real environment.
fn runtime_downloads_dir() -> Result<PathBuf, String> {
    let user_downloads =
        directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_path_buf));
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    resolve_downloads_dir(user_downloads.as_deref(), xdg.as_deref(), home.as_deref())
        .ok_or_else(|| NO_DOWNLOADS_DIR_ERROR.to_owned())
}

/// Validate/create the managed download directory and return its canonical
/// path. Refuses a symlinked or non-directory target, a relative path and
/// paths containing `..`; creates missing directories and tightens the final
/// directory to owner-only (`0700`) on Unix.
pub fn prepare_downloads_dir(base: &Path) -> Result<PathBuf, String> {
    if !base.is_absolute() {
        return Err("The downloads folder must be an absolute path.".to_owned());
    }
    if base
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("The downloads folder path is not allowed.".to_owned());
    }
    match fs::symlink_metadata(base) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(
                    "The downloads folder is a symbolic link; refusing to download into it."
                        .to_owned(),
                );
            }
            if !meta.file_type().is_dir() {
                return Err("The downloads folder path is not a directory.".to_owned());
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(base).map_err(|_| {
                "Could not create the downloads folder. Check your Downloads folder permissions."
                    .to_owned()
            })?;
        }
        Err(_) => return Err("Could not inspect the downloads folder.".to_owned()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Owner-only: downloads are private to this user account.
        let _ = fs::set_permissions(base, fs::Permissions::from_mode(0o700));
    }
    let canonical =
        fs::canonicalize(base).map_err(|_| "The downloads folder is not accessible.".to_owned())?;
    let meta = fs::symlink_metadata(&canonical)
        .map_err(|_| "The downloads folder is not accessible.".to_owned())?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err("The downloads folder is not a real directory.".to_owned());
    }
    Ok(canonical)
}

/// Remove a partial file after a failed download — only when it is a direct
/// child of the canonical managed directory, and only for a regular file or
/// symbolic link (never a directory, never anything outside the managed dir).
fn cleanup_partial(dir: &Path, path: &Path) {
    if !is_direct_child(dir, path) {
        return;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() || meta.file_type().is_symlink() => {
            let _ = fs::remove_file(path);
        }
        _ => {}
    }
}

/// Verify a completed download file for `Open` / `Reveal`: single safe
/// filename, direct child of the canonical managed directory, regular file
/// (never a symlink), canonical parent still the managed directory.
fn verified_download_file(dir: &Path, filename: &str) -> Result<PathBuf, String> {
    if !is_safe_filename(filename) {
        return Err("The download path is not allowed.".to_owned());
    }
    let candidate = dir.join(filename);
    if !is_direct_child(dir, &candidate) {
        return Err("The download path is outside the downloads folder.".to_owned());
    }
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|_| "The downloaded file is no longer there.".to_owned())?;
    if meta.file_type().is_symlink() {
        return Err("The downloaded file is not safe to open.".to_owned());
    }
    if !meta.file_type().is_file() {
        return Err("The downloaded file is no longer there.".to_owned());
    }
    let canonical = fs::canonicalize(&candidate)
        .map_err(|_| "The downloaded file is no longer there.".to_owned())?;
    if canonical.parent() != Some(dir)
        || canonical.file_name() != Some(std::ffi::OsStr::new(filename))
    {
        return Err("The downloaded file is outside the downloads folder.".to_owned());
    }
    Ok(canonical)
}

/// Manager-level download store: bounded in-memory history plus the managed
/// destination. All methods are synchronous and cheap (no network, at most a
/// few metadata calls); the BrowserManager holds it behind a mutex.
///
/// `explicit_dir` is used by unit tests and the native QA harness; in the app it
/// is `None`, so the directory is resolved lazily from the OS user Downloads
/// folder on every request/finish (respecting an isolated `HOME` in QA).
#[derive(Debug, Default)]
pub struct DownloadStore {
    sequence: u64,
    explicit_dir: Option<PathBuf>,
    entries: Vec<BrowserDownload>,
    ownership: Ownership,
}

impl DownloadStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store that writes only into `dir` (tests / native QA). The directory is
    /// still validated and created by [`prepare_downloads_dir`].
    pub fn with_dir(dir: PathBuf) -> Self {
        Self {
            explicit_dir: Some(dir),
            ..Self::default()
        }
    }

    fn base_dir(&self) -> Result<PathBuf, String> {
        self.explicit_dir
            .clone()
            .map_or_else(runtime_downloads_dir, Ok)
    }

    /// Finish and Open must never create, chmod or follow a replacement
    /// directory. Check the original root before touching a child path.
    fn existing_dir(&self, entry: &BrowserDownload) -> Option<PathBuf> {
        let base = self.base_dir().ok()?;
        let expected = self.ownership.directories.get(&entry.id)?;
        if &stamp(&base, true, true)? != expected {
            return None;
        }
        let root = fs::canonicalize(base).ok()?;
        (&stamp(&root, true, true)? == expected && is_direct_child(&root, Path::new(&entry.path)))
            .then_some(root)
    }

    /// Newest-first entries.
    pub fn entries(&self) -> Vec<BrowserDownload> {
        self.entries.iter().rev().cloned().collect()
    }

    /// `browser_downloads` snapshot.
    pub fn snapshot(&self) -> BrowserDownloads {
        BrowserDownloads {
            sequence: self.sequence,
            entries: self.entries(),
            max_entries: MAX_DOWNLOAD_HISTORY,
        }
    }

    /// The entry with `id`, if still in history.
    pub fn entry(&self, id: &str) -> Option<&BrowserDownload> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Record a `Requested` download: choose a safe unused filename in the
    /// managed directory, reserve it against concurrent in-flight requests,
    /// append a `downloading` entry and return it with the absolute destination
    /// the host must assign to `DownloadEvent::Requested.destination`.
    ///
    /// Denies (returns clean `Err`) when the directory cannot be prepared or
    /// when every history slot is occupied by an in-flight download.
    pub fn request(
        &mut self,
        tab_id: Option<&str>,
        tab_label: Option<&str>,
        url: &Url,
        suggested: Option<&str>,
    ) -> Result<(BrowserDownload, PathBuf), String> {
        let result = self.reserve(tab_id, tab_label, url, suggested);
        if result.is_err() && tab_id.is_some() {
            self.ownership.declined(tab_id, url);
        }
        result
    }

    fn reserve(
        &mut self,
        tab_id: Option<&str>,
        tab_label: Option<&str>,
        url: &Url,
        suggested: Option<&str>,
    ) -> Result<(BrowserDownload, PathBuf), String> {
        let base = self.base_dir()?;
        let dir = prepare_downloads_dir(&base)?;
        let directory = stamp(&dir, true, true)
            .filter(|identity| stamp(&base, true, true).as_ref() == Some(identity))
            .ok_or_else(|| "The downloads folder could not be verified.".to_owned())?;
        let filename = derive_download_filename(url, suggested);
        let reserved: std::collections::HashSet<_> = self
            .entries
            .iter()
            .map(|entry| entry.filename.to_uppercase())
            .collect();
        let (stem, ext) = split_extension(&filename);
        let mut chosen: Option<(String, PathBuf)> = None;
        for index in 1..=MAX_FILENAME_ATTEMPTS {
            let candidate = collision_filename(stem, ext, index);
            let path = dir.join(&candidate);
            if !is_direct_child(&dir, &path) {
                return Err("Could not choose a safe download filename.".to_owned());
            }
            // Reserve names already tracked (in-flight or finished history) so
            // two downloads never share a destination, even before either has
            // created its file.
            if reserved.contains(&candidate.to_uppercase()) {
                continue;
            }
            match fs::symlink_metadata(&path) {
                Ok(_) => continue, // existing file, directory or symlink
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    chosen = Some((candidate, path));
                    break;
                }
                Err(_) => return Err("Could not inspect the downloads folder.".to_owned()),
            }
        }
        let Some((filename, path)) = chosen else {
            return Err("Could not find an available filename in the downloads folder.".to_owned());
        };

        // Keep the history bounded: evict the oldest finished entry first. An
        // in-flight download is never dropped, and if every slot is in flight
        // the request is denied instead of growing the list.
        if self.entries.len() >= MAX_DOWNLOAD_HISTORY {
            match self
                .entries
                .iter()
                .position(|entry| entry.status != DownloadStatus::Downloading)
            {
                Some(index) => {
                    self.ownership.forget(&self.entries.remove(index).id);
                }
                None => {
                    return Err("Too many downloads are already in progress.".to_owned());
                }
            }
        }

        self.sequence += 1;
        let entry = BrowserDownload {
            requested_sequence: self.sequence,
            sequence: self.sequence,
            open_allowed: false,
            id: format!("dl_{}", Uuid::new_v4()),
            tab_id: tab_id.map(str::to_owned),
            tab_label: tab_label.map(str::to_owned),
            url: sanitize_url(url.as_str()),
            filename,
            path: path.to_string_lossy().into_owned(),
            status: DownloadStatus::Downloading,
            requested_at: now_millis(),
            finished_at: None,
            size_bytes: None,
            error: None,
        };
        self.ownership
            .reserve(tab_id, url, &entry.id, &path, directory);
        self.entries.push(entry.clone());
        Ok((entry, path))
    }

    /// Ordered completion for callers that requested without a tab. This
    /// cannot resolve any tab-bound download. Native callers use finish_in.
    pub fn finish(
        &mut self,
        url: &Url,
        reported_path: Option<&Path>,
        success: bool,
    ) -> Option<BrowserDownload> {
        let (id, outcome) = self
            .ownership
            .resolve(None, url, reported_path, success)
            .pop()?;
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        // A direct caller may supply the final filename of its own successful
        // download. It cannot adopt any other reserved or completed path.
        if let (true, Some(reported), Some(dir)) = (
            success,
            reported_path,
            self.existing_dir(&self.entries[index]),
        ) {
            if let Some(name) = reported.file_name().and_then(|name| name.to_str()) {
                if is_direct_child(&dir, reported)
                    && is_safe_filename(name)
                    && !self
                        .entries
                        .iter()
                        .any(|entry| entry.filename.to_uppercase() == name.to_uppercase())
                {
                    self.entries[index].filename = name.to_owned();
                    self.entries[index].path = reported.to_string_lossy().into_owned();
                }
            }
        }
        self.complete(&id, outcome)
    }

    /// Deliver only to this native tab. A completion can reconcile several
    /// previously ambiguous results. Emit their updates after releasing the lock.
    pub fn finish_in(
        &mut self,
        tab: &str,
        url: &Url,
        reported_path: Option<&Path>,
        success: bool,
    ) -> Vec<BrowserDownload> {
        self.ownership
            .resolve(Some(tab), url, reported_path, success)
            .into_iter()
            .filter_map(|(id, outcome)| self.complete(&id, outcome))
            .collect()
    }

    fn complete(&mut self, id: &str, outcome: Outcome) -> Option<BrowserDownload> {
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        let entry = &self.entries[index];
        let dir = self.existing_dir(entry);
        let file = dir.as_ref().map(|root| root.join(&entry.filename));
        let result = match (outcome, dir.as_deref(), file.as_deref()) {
            (Outcome::Completed, Some(root), Some(path)) => match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_file() => verified_download_file(root, &entry.filename)
                    .ok()
                    .and_then(|path| stamp(&path, false, true))
                    .map(|identity| (identity, meta.len()))
                    .ok_or(DOWNLOAD_UNSAFE_ERROR),
                Ok(_) => Err(DOWNLOAD_UNSAFE_ERROR),
                Err(_) => Err(DOWNLOAD_MISSING_ERROR),
            },
            (Outcome::Failed, _, _) => Err(DOWNLOAD_FAILED_ERROR),
            _ => Err(DOWNLOAD_UNSAFE_ERROR),
        };

        self.sequence += 1;
        let entry = &mut self.entries[index];
        entry.sequence = self.sequence;
        entry.finished_at = Some(now_millis());
        match result {
            Ok((identity, bytes)) => {
                self.ownership.files.insert(id.into(), identity);
                entry.status = DownloadStatus::Completed;
                entry.size_bytes = Some(bytes);
                entry.open_allowed =
                    !cfg!(windows) || windows_previewable_download(Path::new(&entry.filename));
            }
            Err(message) => {
                // Only ordered direct writers can attest which partial file
                // they wrote. Native callbacks never authorize deletion.
                if entry.tab_id.is_none() {
                    if let (Some(dir), Some(file)) = (dir, file) {
                        cleanup_partial(&dir, &file);
                    }
                }
                entry.status = DownloadStatus::Failed;
                entry.error = Some(message.into());
                self.ownership.forget(id);
            }
        }
        Some(entry.clone())
    }

    /// Clear finished history only (completed + failed entries). Files are
    /// never deleted, in-flight downloads keep running and stay listed.
    pub fn clear_finished(&mut self) -> BrowserDownloads {
        // A successful removal advances the barrier for delayed notifications.
        // Clearing an already-empty list is idempotent.
        let before = self.entries.len();
        self.entries.retain(|entry| {
            let keep = entry.status == DownloadStatus::Downloading;
            if !keep {
                self.ownership.forget(&entry.id);
            }
            keep
        });
        if self.entries.len() != before {
            self.sequence += 1;
        }
        self.snapshot()
    }

    /// Resolve the file to `Open` / `Reveal` for entry `id`, applying every
    /// containment check. Only a completed download with its regular file still
    /// directly inside the canonical managed directory is returned.
    pub fn openable_path(&self, id: &str) -> Result<PathBuf, String> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| UNKNOWN_DOWNLOAD_ERROR.to_owned())?;
        match entry.status {
            DownloadStatus::Downloading => {
                return Err(DOWNLOAD_IN_PROGRESS_ERROR.to_owned());
            }
            DownloadStatus::Failed => {
                return Err(DOWNLOAD_FAILED_OPEN_ERROR.to_owned());
            }
            DownloadStatus::Completed => {}
        }
        if !is_safe_filename(&entry.filename) {
            return Err("The download path is not allowed.".to_owned());
        }
        let dir = self
            .existing_dir(entry)
            .ok_or_else(|| "The downloads folder is no longer available.".to_owned())?;
        let path = verified_download_file(&dir, &entry.filename)?;
        if Path::new(&entry.path) != path
            || stamp(&path, false, true)
                .is_none_or(|current| self.ownership.files.get(id) != Some(&current))
        {
            return Err("The downloaded file has changed. Download it again.".to_owned());
        }
        Ok(path)
    }
}

/// Platform opener argv for `Open` (default handler) — no shell, target is the
/// final argv element. Pure so all three platforms' argv are unit-testable.
pub fn download_open_plan(path: &Path, linux: bool, windows: bool) -> (String, Vec<OsString>) {
    let target = path.as_os_str().to_os_string();
    if windows {
        ("explorer".to_owned(), vec![target])
    } else if linux {
        ("xdg-open".to_owned(), vec![target])
    } else {
        ("open".to_owned(), vec![target])
    }
}

/// Platform opener argv for `Reveal` (select in Finder / Explorer / open the
/// containing folder on Linux). No shell.
pub fn download_reveal_plan(path: &Path, linux: bool, windows: bool) -> (String, Vec<OsString>) {
    let target = path.as_os_str().to_os_string();
    if windows {
        (
            "explorer".to_owned(),
            vec![OsString::from(format!(
                "/select,{}",
                path.to_string_lossy()
            ))],
        )
    } else if linux {
        let folder = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
        ("xdg-open".to_owned(), vec![folder.into_os_string()])
    } else {
        ("open".to_owned(), vec![OsString::from("-R"), target])
    }
}

/// Spawn one launcher argv with null stdio and a detached reaper thread; never
/// through a shell. `context` is the clean user-facing error prefix.
#[cfg(not(windows))]
fn spawn_launcher(program: &str, args: &[OsString], context: &str) -> Result<(), String> {
    let mut command = Command::new(program);
    opencode_integrations::config::scrub_history_env(&mut command);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("{context}: {error}"))?;
    let _ = std::thread::Builder::new()
        .name("tc-browser-download-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Explorer can execute the target itself or follow a shortcut. Limit
/// user-initiated opens to ordinary document and media formats.
fn windows_previewable_download(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    is_safe_filename(name)
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "txt"
                | "md"
                | "json"
                | "pdf"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "bmp"
                | "wav"
                | "mp3"
                | "m4a"
                | "mp4"
                | "mov"
                | "webm"
                | "ogg"
                | "flac"
        )
}

#[cfg(windows)]
fn open_windows_download(path: &Path) -> Result<(), String> {
    let path = crate::open_in::verified_windows_path(path)?;
    let dir = path
        .parent()
        .ok_or_else(|| "Invalid download folder.".to_owned())?;
    if !windows_previewable_download(&path) {
        return Err("Use Reveal to inspect this file type in File Explorer.".to_owned());
    }
    crate::open_in::open_windows_item(dir, &path)
}

/// Open a verified download with the OS default handler (user click only).
pub fn open_download_path(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        open_windows_download(path)
    }
    #[cfg(not(windows))]
    {
        let (program, args) = download_open_plan(path, cfg!(target_os = "linux"), false);
        spawn_launcher(&program, &args, "Could not open the download")
    }
}

/// Reveal a verified download in the system file manager (user click only).
pub fn reveal_download_path(path: &Path) -> Result<Option<crate::open_in::LaunchNotice>, String> {
    #[cfg(windows)]
    {
        let path = crate::open_in::verified_windows_path(path)?;
        let dir = path
            .parent()
            .ok_or_else(|| "Invalid download folder.".to_owned())?;
        crate::open_in::select_windows_item(dir, &path)
    }
    #[cfg(not(windows))]
    {
        let (program, args) = download_reveal_plan(path, cfg!(target_os = "linux"), false);
        spawn_launcher(&program, &args, "Could not reveal the download").map(|()| None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("test URL")
    }

    fn temp_root() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn managed(root: &Path) -> PathBuf {
        root.join("Downloads").join(DOWNLOAD_DIR_NAME)
    }

    fn store_for(root: &Path) -> (DownloadStore, PathBuf) {
        let dir = managed(root);
        (DownloadStore::with_dir(dir.clone()), dir)
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write test file");
    }

    fn complete(store: &mut DownloadStore, url: &Url, bytes: &[u8]) -> BrowserDownload {
        let (_entry, path) = store
            .request(Some("tab_1"), Some("Tab 1"), url, None)
            .expect("request");
        write_file(&path, bytes);
        store
            .finish_in("tab_1", url, None, true)
            .pop()
            .expect("finish")
    }

    // ---- filename sanitization -------------------------------------------------

    #[test]
    fn filename_sanitizer_keeps_plain_and_unicode_names() {
        assert_eq!(sanitize_download_filename("report.pdf"), "report.pdf");
        assert_eq!(
            sanitize_download_filename("my file (2).tar.gz"),
            "my file (2).tar.gz"
        );
        assert_eq!(sanitize_download_filename("你好 世界.pdf"), "你好 世界.pdf");
        assert_eq!(sanitize_download_filename("emoji-😀.txt"), "emoji-😀.txt");
        assert_eq!(
            sanitize_download_filename("Café menu.html"),
            "Café menu.html"
        );
        assert_eq!(sanitize_download_filename("a+b&c=d.txt"), "a+b&c=d.txt");
    }

    #[test]
    fn filename_sanitizer_strips_paths_traversal_and_forbidden_characters() {
        assert_eq!(sanitize_download_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_download_filename("C:\\Windows\\System32\\evil.exe"),
            "evil.exe"
        );
        assert_eq!(sanitize_download_filename("a/b/c.txt"), "c.txt");
        assert_eq!(sanitize_download_filename("..\\..\\secret"), "secret");
        assert_eq!(sanitize_download_filename(".."), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename("."), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename("foo/.."), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename("a/b/"), "b");
        assert_eq!(
            sanitize_download_filename("a:b*c?d\"e<f>g|h.txt"),
            "a_b_c_d_e_f_g_h.txt"
        );
        assert_eq!(
            sanitize_download_filename("nul\u{0000}byte.txt"),
            "nulbyte.txt"
        );
        assert_eq!(sanitize_download_filename("tab\there.txt"), "tabhere.txt");
        assert_eq!(sanitize_download_filename("new\nline.txt"), "newline.txt");
        // Dot runs are collapsed: no `..` sequence survives in a managed name.
        assert_eq!(
            sanitize_download_filename("evil..name.txt"),
            "evil.name.txt"
        );
        assert_eq!(sanitize_download_filename("a...b"), "a.b");
        assert_eq!(
            sanitize_download_filename(".._.._evil-report.txt"),
            "_._evil-report.txt"
        );
        assert_eq!(sanitize_download_filename("...."), FALLBACK_FILENAME);
    }

    #[test]
    fn filename_sanitizer_prefixes_windows_reserved_names() {
        assert_eq!(sanitize_download_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_download_filename("nul"), "_nul");
        assert_eq!(sanitize_download_filename("COM9.log"), "_COM9.log");
        assert_eq!(sanitize_download_filename("lpt1.tar.gz"), "_lpt1.tar.gz");
        assert_eq!(sanitize_download_filename("COM0.txt"), "COM0.txt");
        assert_eq!(sanitize_download_filename("console.txt"), "console.txt");
        assert_eq!(sanitize_download_filename("printer.log"), "printer.log");
    }

    #[test]
    fn filename_sanitizer_strips_leading_and_trailing_dots_and_spaces() {
        assert_eq!(sanitize_download_filename(".env"), "env");
        assert_eq!(sanitize_download_filename("..hidden.."), "hidden");
        assert_eq!(
            sanitize_download_filename("  spaced name.txt  "),
            "spaced name.txt"
        );
        assert_eq!(
            sanitize_download_filename("trailing.txt..."),
            "trailing.txt"
        );
        assert_eq!(sanitize_download_filename("   "), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename(""), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename("///"), FALLBACK_FILENAME);
        assert_eq!(sanitize_download_filename(".../..."), FALLBACK_FILENAME);
    }

    #[test]
    fn filename_sanitizer_strips_bidi_and_zero_width_format_characters() {
        assert_eq!(
            sanitize_download_filename("evil\u{202E}txt.exe"),
            "eviltxt.exe"
        );
        assert_eq!(
            sanitize_download_filename("re\u{200B}port.pdf"),
            "report.pdf"
        );
        assert_eq!(
            sanitize_download_filename("\u{2066}invoice\u{2069}.pdf"),
            "invoice.pdf"
        );
        assert_eq!(
            sanitize_download_filename("\u{FEFF}hidden.txt"),
            "hidden.txt"
        );
    }

    #[test]
    fn filename_sanitizer_caps_length_and_keeps_extension() {
        let long = format!("{}.pdf", "a".repeat(300));
        let sanitized = sanitize_download_filename(&long);
        assert_eq!(sanitized.chars().count(), MAX_FILENAME_CHARS);
        assert!(sanitized.ends_with(".pdf"), "{sanitized}");
        assert!(sanitized.starts_with("aaaa"), "{sanitized}");

        let unicode = format!("{}.txt", "你".repeat(200));
        let sanitized = sanitize_download_filename(&unicode);
        assert_eq!(sanitized.chars().count(), MAX_FILENAME_CHARS);
        assert!(sanitized.ends_with(".txt"), "{sanitized}");

        // An absurdly long "extension" is not kept as an extension: the whole
        // name is truncated and stays within the cap.
        let hostile = format!("short.{}", "x".repeat(200));
        let sanitized = sanitize_download_filename(&hostile);
        assert_eq!(sanitized.chars().count(), MAX_FILENAME_CHARS);
        assert!(sanitized.starts_with("short."), "{sanitized}");
        assert!(!sanitized.contains("..."), "{sanitized}");

        // Stem is trimmed of trailing dots/spaces exposed by truncation.
        let dotted = format!("{}.txt", "a".repeat(119));
        assert_eq!(
            sanitize_download_filename(&dotted).chars().count(),
            MAX_FILENAME_CHARS
        );
    }

    #[test]
    fn percent_decode_handles_valid_invalid_and_utf8_escapes() {
        assert_eq!(percent_decode("My%20Report%20%232.pdf"), "My Report #2.pdf");
        assert_eq!(percent_decode("%E4%BD%A0%E5%A5%BD.txt"), "你好.txt");
        assert_eq!(percent_decode("100%25.txt"), "100%.txt");
        assert_eq!(percent_decode("%ZZ%2"), "%ZZ%2");
        assert_eq!(percent_decode("lone%"), "lone%");
        assert_eq!(percent_decode("a%2Fb"), "a/b");
        assert_eq!(percent_decode("%FF.txt"), "\u{FFFD}.txt");
    }

    #[test]
    fn url_filename_derivation_decodes_last_segment_and_ignores_query() {
        assert_eq!(
            derive_download_filename(
                &url("https://example.com/files/My%20Report%20%232.pdf?token=secret#part"),
                None
            ),
            "My Report #2.pdf"
        );
        assert_eq!(
            derive_download_filename(&url("https://example.com/a/b/notes.txt"), None),
            "notes.txt"
        );
        // An encoded slash cannot escape: the sanitizer keeps only the last part.
        assert_eq!(
            derive_download_filename(&url("https://example.com/a%2F..%2F..%2Fevil.txt"), None),
            "evil.txt"
        );
        // Query-only / trailing-slash URLs have no filename segment.
        assert_eq!(
            derive_download_filename(&url("https://example.com/?file=report.pdf"), None),
            FALLBACK_FILENAME
        );
        assert_eq!(
            derive_download_filename(&url("https://example.com/path/"), None),
            "path"
        );
        assert_eq!(
            derive_download_filename(&url("https://example.com"), None),
            FALLBACK_FILENAME
        );
        // Control characters smuggled through percent-encoding are removed.
        assert_eq!(
            derive_download_filename(&url("https://example.com/a%0Ab%0D.txt"), None),
            "ab.txt"
        );
    }

    #[test]
    fn url_filename_derivation_handles_blob_data_and_about() {
        assert_eq!(
            derive_download_filename(
                &url("blob:https://example.com/1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed"),
                None
            ),
            "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed"
        );
        assert_eq!(
            derive_download_filename(&url("data:text/plain;base64,aGVsbG8="), None),
            FALLBACK_FILENAME
        );
        assert_eq!(
            derive_download_filename(&url("about:blank"), None),
            FALLBACK_FILENAME
        );
    }

    #[test]
    fn suggested_name_wins_over_url_and_bad_suggestions_fall_back_to_url() {
        let blob = url("blob:https://example.com/9f3a");
        assert_eq!(
            derive_download_filename(&blob, Some("Quarterly Report (Final).pdf")),
            "Quarterly Report (Final).pdf"
        );
        assert_eq!(
            derive_download_filename(&blob, Some("../../outside/evil.sh")),
            "evil.sh"
        );
        assert_eq!(derive_download_filename(&blob, Some("..")), "9f3a");
        assert_eq!(derive_download_filename(&blob, Some("   ")), "9f3a");
        assert_eq!(
            derive_download_filename(&url("https://example.com/fallback.txt"), Some("CON")),
            "_CON"
        );
        assert_eq!(derive_download_filename(&blob, Some("")), "9f3a");
        assert_eq!(
            derive_download_filename(&url("data:text/plain,hi"), Some("note.txt")),
            "note.txt"
        );
    }

    #[test]
    fn collision_names_use_numbered_suffix_keep_extension_and_cap_length() {
        assert_eq!(collision_filename("report", ".txt", 1), "report.txt");
        assert_eq!(collision_filename("report", ".txt", 2), "report (2).txt");
        assert_eq!(collision_filename("report", ".txt", 12), "report (12).txt");
        assert_eq!(
            collision_filename("archive.tar", ".gz", 2),
            "archive.tar (2).gz"
        );

        let long_stem = "a".repeat(MAX_FILENAME_CHARS);
        let second = collision_filename(&long_stem, ".pdf", 2);
        assert_eq!(second.chars().count(), MAX_FILENAME_CHARS);
        assert!(second.ends_with(" (2).pdf"), "{second}");

        let huge_index = collision_filename(&long_stem, ".pdf", 12345);
        assert_eq!(huge_index.chars().count(), MAX_FILENAME_CHARS);
        assert!(huge_index.ends_with(" (12345).pdf"), "{huge_index}");
    }

    // ---- directory resolution / containment -----------------------------------

    #[test]
    fn downloads_dir_resolution_prefers_user_downloads_then_fallback() {
        let root = temp_root();
        let home = &root.path().join("alice");
        let downloads = &home.join("Downloads");
        let xdg = &root.path().join("data/xdg");
        assert_eq!(
            resolve_downloads_dir(Some(downloads), Some(xdg), Some(home)),
            Some(downloads.join("TruongCode"))
        );
        assert_eq!(
            resolve_downloads_dir(None, Some(xdg), Some(home)),
            Some(xdg.join("opencode-rs/downloads"))
        );
        assert_eq!(
            resolve_downloads_dir(None, None, Some(home)),
            Some(home.join(".local/share/opencode-rs/downloads"))
        );
        // Relative inputs are ignored rather than resolved against the cwd.
        assert_eq!(
            resolve_downloads_dir(Some(Path::new("relative/Downloads")), None, Some(home)),
            Some(home.join(".local/share/opencode-rs/downloads"))
        );
        assert_eq!(resolve_downloads_dir(None, None, None), None);
    }

    #[test]
    fn prepare_downloads_dir_creates_owner_only_directory_and_is_idempotent() {
        let root = temp_root();
        let dir = managed(root.path());
        assert!(!dir.exists());
        let prepared = prepare_downloads_dir(&dir).expect("prepare");
        assert!(prepared.is_absolute());
        assert_eq!(
            prepared,
            fs::canonicalize(&dir).expect("canonical managed dir")
        );
        assert!(prepared.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&prepared)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "managed dir must be owner-only");
        }
        // Already existing directory: idempotent, no error, still canonical.
        assert_eq!(
            prepare_downloads_dir(&dir).expect("prepare twice"),
            prepared
        );
    }

    #[test]
    fn prepare_downloads_dir_rejects_symlinks_files_relative_and_parent_paths() {
        let root = temp_root();
        let real = root.path().join("real");
        fs::create_dir_all(&real).expect("real");
        #[cfg(unix)]
        {
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&real, &link).expect("symlink");
            let error = prepare_downloads_dir(&link).expect_err("symlink rejected");
            assert!(error.contains("symbolic link"), "{error}");
        }
        let file = root.path().join("not-a-dir");
        fs::write(&file, b"x").expect("file");
        let error = prepare_downloads_dir(&file).expect_err("file rejected");
        assert!(error.contains("not a directory"), "{error}");
        let error = prepare_downloads_dir(Path::new("relative/Downloads")).expect_err("relative");
        assert!(error.contains("absolute"), "{error}");
        let with_parent = root.path().join("a").join("..").join("Downloads");
        let error = prepare_downloads_dir(&with_parent).expect_err("parent traversal");
        assert!(error.contains("not allowed"), "{error}");
    }

    #[test]
    fn is_direct_child_refuses_escapes_and_nested_paths() {
        let root = temp_root();
        let dir = &root.path().join("TruongCode");
        assert!(is_direct_child(dir, &dir.join("file.txt")));
        assert!(!is_direct_child(dir, &dir.join("sub/file.txt")));
        assert!(!is_direct_child(dir, &root.path().join("other.txt")));
        assert!(!is_direct_child(dir, dir));
        assert!(!is_direct_child(dir, Path::new("file.txt")));
        assert!(!is_direct_child(dir, &dir.join("../other.txt")));
    }

    #[test]
    fn safe_filename_rejects_separators_traversal_and_overlong_names() {
        assert!(is_safe_filename("report.pdf"));
        assert!(is_safe_filename("你好.txt"));
        assert!(!is_safe_filename(""));
        assert!(!is_safe_filename("."));
        assert!(!is_safe_filename(".."));
        assert!(!is_safe_filename("../escape.txt"));
        assert!(!is_safe_filename("sub/file.txt"));
        assert!(!is_safe_filename("sub\\file.txt"));
        assert!(!is_safe_filename("bad\nname.txt"));
        assert!(!is_safe_filename(&"a".repeat(MAX_FILENAME_CHARS + 1)));
    }

    // ---- request / finish lifecycle -------------------------------------------

    #[test]
    fn request_writes_only_inside_managed_dir_and_redacts_url() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let raw = "https://user:pass@example.com/files/Report%20Q4.pdf?api_key=SEKRET&page=2#frag";
        let (entry, destination) = store
            .request(
                Some("tab_abc"),
                Some("Tab 2"),
                &url(raw),
                Some("Report Q4.pdf"),
            )
            .expect("request");
        let canonical_dir = fs::canonicalize(&dir).expect("canonical dir");

        assert_eq!(entry.status, DownloadStatus::Downloading);
        assert!(entry.id.starts_with("dl_"));
        assert_eq!(entry.tab_id.as_deref(), Some("tab_abc"));
        assert_eq!(entry.tab_label.as_deref(), Some("Tab 2"));
        assert_eq!(entry.filename, "Report Q4.pdf");
        assert_eq!(destination, canonical_dir.join("Report Q4.pdf"));
        assert_eq!(destination.parent(), Some(canonical_dir.as_path()));
        assert_eq!(entry.path, destination.to_string_lossy());
        assert!(Path::new(&entry.path).is_absolute());
        assert!(entry.requested_at > 0);
        assert_eq!(entry.finished_at, None);
        assert_eq!(entry.size_bytes, None);
        assert_eq!(entry.error, None);

        // The URL is redacted: no credentials, token value or fragment.
        assert!(entry.url.contains("api_key=REDACTED"), "{}", entry.url);
        assert!(entry.url.contains("page=2"), "{}", entry.url);
        assert!(!entry.url.contains("SEKRET"), "{}", entry.url);
        assert!(!entry.url.contains("pass"), "{}", entry.url);
        assert!(!entry.url.contains("frag"), "{}", entry.url);

        // Nothing was written outside the managed directory (it was created).
        assert!(canonical_dir.is_dir());
        assert_eq!(
            fs::read_dir(&canonical_dir).expect("read dir").count(),
            0,
            "request itself must not create the file"
        );
        let managed_root = managed(root.path());
        let sibling = managed_root.parent().expect("Downloads parent");
        assert!(!sibling.join("Report Q4.pdf").exists());
    }

    #[test]
    fn request_sanitizes_untrusted_suggestions_and_never_escapes_the_dir() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/file");
        let cases = [
            ("../../outside/evil.sh", "evil.sh"),
            ("..", "file"), // invalid suggestion → URL path segment `file`
            (".env", "env"),
            ("CON.txt", "_CON.txt"),
            ("a:b*c?.txt", "a_b_c_.txt"),
            ("", "file"),
        ];
        for (suggested, expected) in cases {
            let (entry, destination) = store
                .request(None, None, &target, Some(suggested))
                .expect("request");
            // Sanitized (possibly collision-suffixed if the same name repeats).
            let canonical_dir = fs::canonicalize(&dir).expect("canonical dir");
            assert_eq!(destination.parent(), Some(canonical_dir.as_path()));
            assert_eq!(entry.path, destination.to_string_lossy());
            assert!(
                entry.filename.starts_with(expected),
                "{} vs {expected}",
                entry.filename
            );
            assert!(!entry.filename.contains('/'));
            assert!(!entry.filename.contains('\\'));
            assert!(!entry.filename.contains(".."));
        }
        // Nothing was ever written outside the managed directory.
        assert!(!root.path().join("evil.sh").exists());
        assert!(!root.path().join("outside").exists());
    }

    #[test]
    fn request_collisions_choose_next_available_name_for_files_and_inflight() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/report.txt");
        let canonical_dir = prepare_downloads_dir(&dir).expect("prepare managed dir");
        write_file(&canonical_dir.join("report.txt"), b"already here");

        let (first, first_path) = store
            .request(None, None, &target, Some("report.txt"))
            .expect("request 1");
        // Existing file takes "report.txt": first managed download is "(2)".
        assert_eq!(first.filename, "report (2).txt");
        assert_eq!(first_path, canonical_dir.join("report (2).txt"));

        // A second in-flight request with the same suggestion gets "(3)" even
        // though neither managed file exists on disk yet.
        let (second, second_path) = store
            .request(None, None, &target, Some("report.txt"))
            .expect("request 2");
        assert_eq!(second.filename, "report (3).txt");
        assert_eq!(second_path, canonical_dir.join("report (3).txt"));

        // Existing symlink counts as taken too.
        #[cfg(unix)]
        {
            let outside = root.path().join("outside.txt");
            write_file(&outside, b"outside");
            std::os::unix::fs::symlink(&outside, canonical_dir.join("report (4).txt"))
                .expect("symlink");
            let (third, third_path) = store
                .request(None, None, &target, Some("report.txt"))
                .expect("request 3");
            assert_eq!(third.filename, "report (5).txt");
            assert_eq!(third_path, canonical_dir.join("report (5).txt"));
        }

        // The pre-existing user file is untouched.
        assert_eq!(
            fs::read(canonical_dir.join("report.txt")).expect("pre-existing"),
            b"already here"
        );
        assert!(!canonical_dir.join("report (2).txt").exists());
        assert!(!canonical_dir.join("report (3).txt").exists());
    }

    #[test]
    fn collision_falls_back_to_url_segment_and_strips_traversal() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let (entry, destination) = store
            .request(
                None,
                None,
                &url("https://example.com/a%2F..%2F..%2Fevil.txt"),
                Some("../"),
            )
            .expect("request");
        assert_eq!(entry.filename, "evil.txt");
        assert!(destination.ends_with("evil.txt"));
    }

    #[test]
    fn finish_success_marks_completed_with_size_and_falls_back_to_tracked_path() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/file.txt");
        let (requested, destination) = store
            .request(Some("tab_1"), Some("Tab 1"), &target, Some("file.txt"))
            .expect("request");
        write_file(&destination, b"hello world");

        // macOS always reports path: None — the tracked destination is used.
        let completed = store
            .finish_in("tab_1", &target, None, true)
            .pop()
            .expect("finish");
        assert_eq!(completed.id, requested.id);
        assert_eq!(completed.status, DownloadStatus::Completed);
        assert_eq!(completed.size_bytes, Some(11));
        assert!(completed.finished_at.is_some());
        assert_eq!(completed.error, None);
        assert_eq!(completed.filename, "file.txt");
        assert_eq!(completed.path, requested.path);
        assert_eq!(completed.url, requested.url);
        assert_eq!(completed.tab_label.as_deref(), Some("Tab 1"));

        // Duplicate finish: ignored, no second event, state unchanged.
        assert!(store.finish_in("tab_1", &target, None, true).is_empty());
        assert!(store.finish_in("tab_1", &target, None, false).is_empty());
        let entry = store.entry(&requested.id).expect("entry");
        assert_eq!(entry.status, DownloadStatus::Completed);
        assert_eq!(entry.size_bytes, Some(11));

        // The entry is in the newest-first snapshot exactly once.
        let snapshot = store.snapshot();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].id, requested.id);
        assert_eq!(snapshot.max_entries, MAX_DOWNLOAD_HISTORY);

        // Open guard resolves the canonical file inside the managed dir.
        let canonical = fs::canonicalize(&dir).expect("canonical dir");
        assert_eq!(
            store.openable_path(&requested.id).expect("openable"),
            canonical.join("file.txt")
        );
    }

    #[test]
    fn finish_failure_marks_failed_removes_partial_file_and_is_idempotent() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/broken.bin");
        let (requested, destination) = store
            .request(None, None, &target, Some("broken.bin"))
            .expect("request");
        write_file(&destination, b"partial-bytes");
        assert!(destination.exists());

        let failed = store.finish(&target, None, false).expect("finish");
        assert_eq!(failed.status, DownloadStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some(DOWNLOAD_FAILED_ERROR));
        assert_eq!(failed.size_bytes, None);
        assert!(failed.finished_at.is_some());
        assert!(!destination.exists(), "partial file must be removed");
        assert!(fs::canonicalize(&dir).expect("dir").is_dir());

        // Duplicate failure does not emit again or change the entry.
        assert!(store.finish(&target, None, false).is_none());
        assert!(store.finish(&target, None, true).is_none());
        let entry = store.entry(&requested.id).expect("entry");
        assert_eq!(entry.status, DownloadStatus::Failed);

        // Failed entries cannot be opened or revealed.
        let error = store.openable_path(&requested.id).expect_err("failed");
        assert_eq!(error, DOWNLOAD_FAILED_OPEN_ERROR);
    }

    #[test]
    fn finish_failure_does_not_delete_files_outside_the_managed_dir() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/x.txt");
        let (requested, destination) = store
            .request(None, None, &target, Some("x.txt"))
            .expect("request");
        assert!(is_direct_child(
            &fs::canonicalize(&dir).expect("canonical dir"),
            &destination
        ));
        // Replace the reserved destination with a symlink to an outside file.
        let outside = root.path().join("keep-me.txt");
        write_file(&outside, b"important");
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&destination);
            let canonical_dir = fs::canonicalize(&dir).expect("canonical dir");
            std::os::unix::fs::symlink(&outside, canonical_dir.join("x.txt")).expect("symlink");
        }
        let failed = store.finish(&target, None, false).expect("finish");
        assert_eq!(failed.status, DownloadStatus::Failed);
        // Only the symlink itself is unlinked; its target is untouched.
        assert!(outside.exists(), "outside file must never be deleted");
        assert_eq!(fs::read(&outside).expect("outside"), b"important");
        let _ = requested;
    }

    #[test]
    fn finish_success_with_missing_symlinked_or_directory_destination_fails_safely() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let canonical_dir = prepare_downloads_dir(&dir).expect("prepare managed dir");

        // 1. "Success" but no file at the destination.
        let missing = url("http://127.0.0.1:4188/missing.txt");
        let (missing_entry, _dest) = store
            .request(None, None, &missing, Some("missing.txt"))
            .expect("request missing");
        let failed = store.finish(&missing, None, true).expect("finish");
        assert_eq!(failed.status, DownloadStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some(DOWNLOAD_MISSING_ERROR));
        assert_eq!(failed.size_bytes, None);
        assert_eq!(
            store.entry(&missing_entry.id).expect("entry").status,
            DownloadStatus::Failed
        );

        // 2. Destination replaced by a symlink to an outside file (Unix only:
        // the symlink primitive is cfg(unix)).
        #[cfg(unix)]
        {
            let outside = root.path().join("outside.txt");
            write_file(&outside, b"outside");
            let linked = url("http://127.0.0.1:4188/linked.txt");
            let (linked_entry, linked_dest) = store
                .request(None, None, &linked, Some("linked.txt"))
                .expect("request linked");
            std::os::unix::fs::symlink(&outside, &linked_dest).expect("symlink");
            let failed = store.finish(&linked, None, true).expect("finish linked");
            assert_eq!(failed.status, DownloadStatus::Failed);
            assert_eq!(failed.error.as_deref(), Some(DOWNLOAD_UNSAFE_ERROR));
            // The symlink is removed (unlinked) and the outside target is untouched.
            assert!(!linked_dest.exists());
            assert_eq!(fs::read(&outside).expect("outside"), b"outside");
            assert_eq!(
                store
                    .openable_path(&linked_entry.id)
                    .expect_err("failed entry"),
                DOWNLOAD_FAILED_OPEN_ERROR
            );
        }

        // 3. Destination replaced by a directory: fail, but never delete a dir.
        let dir_target = url("http://127.0.0.1:4188/dir.txt");
        let (_dir_entry, dir_dest) = store
            .request(None, None, &dir_target, Some("dir.txt"))
            .expect("request dir");
        fs::create_dir(&dir_dest).expect("dir at destination");
        let failed = store.finish(&dir_target, None, true).expect("finish dir");
        assert_eq!(failed.status, DownloadStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some(DOWNLOAD_UNSAFE_ERROR));
        assert!(dir_dest.is_dir(), "directories are never removed");
        assert!(canonical_dir.is_dir());
    }

    #[test]
    fn finish_ignores_unmatched_url_and_never_trusts_reported_outside_path() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let canonical_dir = prepare_downloads_dir(&dir).expect("prepare managed dir");

        // No request for this URL: ignored entirely.
        assert!(store
            .finish(
                &url("http://127.0.0.1:4188/never-requested.txt"),
                None,
                true
            )
            .is_none());
        assert!(store.entries().is_empty());

        // Reported path outside the managed dir is ignored: the tracked path wins.
        let target = url("http://127.0.0.1:4188/tracked.txt");
        let (requested, destination) = store
            .request(None, None, &target, Some("tracked.txt"))
            .expect("request");
        write_file(&destination, b"tracked");
        let outside = root.path().join("outside.txt");
        write_file(&outside, b"outside");
        let completed = store.finish(&target, Some(&outside), true).expect("finish");
        assert_eq!(completed.status, DownloadStatus::Completed);
        assert_eq!(completed.path, requested.path);
        assert_eq!(completed.filename, "tracked.txt");
        assert_eq!(completed.size_bytes, Some(7));
        assert_eq!(
            store.openable_path(&requested.id).expect("openable"),
            canonical_dir.join("tracked.txt")
        );
    }

    #[test]
    fn finish_matches_oldest_in_flight_download_for_the_same_url() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/same.bin");
        let (first, first_path) = store
            .request(None, None, &target, Some("same.bin"))
            .expect("request 1");
        let (second, second_path) = store
            .request(None, None, &target, Some("same.bin"))
            .expect("request 2");
        assert_eq!(first.filename, "same.bin");
        assert_eq!(second.filename, "same (2).bin");
        assert_ne!(first_path, second_path);
        write_file(&first_path, b"one");
        write_file(&second_path, b"two-two");

        let completed_first = store.finish(&target, None, true).expect("finish 1");
        assert_eq!(completed_first.id, first.id);
        assert_eq!(completed_first.size_bytes, Some(3));
        assert_eq!(
            store.entry(&second.id).expect("second").status,
            DownloadStatus::Downloading
        );

        let completed_second = store.finish(&target, None, true).expect("finish 2");
        assert_eq!(completed_second.id, second.id);
        assert_eq!(completed_second.size_bytes, Some(7));
        assert!(store.entry(&first.id).expect("first").status == DownloadStatus::Completed);
        let _ = dir;
    }

    #[test]
    fn finish_reported_direct_child_path_inside_dir_is_adopted() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/adopt.bin");
        let (requested, _destination) = store
            .request(None, None, &target, Some("adopt.bin"))
            .expect("request");
        let canonical_dir = fs::canonicalize(&dir).expect("canonical dir");
        // Simulate a platform that reports an actual final name in the managed dir.
        let actual = canonical_dir.join("adopt-final.bin");
        write_file(&actual, b"final");
        let completed = store.finish(&target, Some(&actual), true).expect("finish");
        assert_eq!(completed.status, DownloadStatus::Completed);
        assert_eq!(completed.filename, "adopt-final.bin");
        assert_eq!(completed.path, actual.to_string_lossy());
        assert_eq!(completed.size_bytes, Some(5));
        assert_eq!(completed.id, requested.id);
        assert_eq!(
            store.openable_path(&requested.id).expect("openable"),
            actual
        );
    }

    #[test]
    fn history_is_capped_evicts_oldest_finished_and_protects_in_flight() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/history.bin");

        // Fill the history with completed entries.
        let mut ids = Vec::new();
        for _ in 0..MAX_DOWNLOAD_HISTORY {
            let entry = complete(&mut store, &target, b"x");
            ids.push(entry.id);
        }
        assert_eq!(store.entries().len(), MAX_DOWNLOAD_HISTORY);
        let oldest = ids.first().expect("oldest").clone();

        // One more request evicts exactly the oldest finished entry.
        let (newest, _path) = store
            .request(None, None, &target, Some("history.bin"))
            .expect("request beyond cap");
        assert_eq!(store.entries().len(), MAX_DOWNLOAD_HISTORY);
        assert!(store.entry(&oldest).is_none(), "oldest entry evicted");
        assert!(store.entry(&newest.id).is_some());
        let snapshot = store.snapshot();
        assert_eq!(snapshot.entries.len(), MAX_DOWNLOAD_HISTORY);
        assert_eq!(snapshot.entries[0].id, newest.id, "newest first");
        assert_eq!(snapshot.entries[MAX_DOWNLOAD_HISTORY - 1].id, ids[1]);
        // Files are not deleted when their history entry is evicted.
        assert_eq!(
            fs::read_dir(fs::canonicalize(managed(root.path())).expect("canonical dir"))
                .expect("read dir")
                .count(),
            MAX_DOWNLOAD_HISTORY,
            "eviction must not delete files"
        );
    }

    #[test]
    fn history_cap_denies_a_new_request_when_every_slot_is_in_flight() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/inflight.bin");
        for _ in 0..MAX_DOWNLOAD_HISTORY {
            store
                .request(None, None, &target, Some("inflight.bin"))
                .expect("in-flight request");
        }
        assert_eq!(store.entries().len(), MAX_DOWNLOAD_HISTORY);
        let error = store
            .request(None, None, &target, Some("inflight.bin"))
            .expect_err("all slots in flight");
        assert!(error.contains("Too many downloads"), "{error}");
        assert_eq!(store.entries().len(), MAX_DOWNLOAD_HISTORY);
    }

    #[test]
    fn clear_finished_keeps_in_flight_entries_and_never_deletes_files() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let done = url("http://127.0.0.1:4188/done.txt");
        let active = url("http://127.0.0.1:4188/active.txt");
        let completed = complete(&mut store, &done, b"done");
        let (pending, _pending_path) = store
            .request(None, None, &active, Some("active.txt"))
            .expect("in-flight request");
        let file = PathBuf::from(&completed.path);
        assert!(file.exists());

        let snapshot = store.clear_finished();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].id, pending.id);
        assert_eq!(snapshot.entries[0].status, DownloadStatus::Downloading);
        assert!(store.entry(&completed.id).is_none());
        assert!(file.exists(), "clear history must never delete files");
        assert_eq!(fs::read(&file).expect("file"), b"done");

        // Clearing again with only in-flight entries is a no-op.
        let again = store.clear_finished();
        assert_eq!(again.entries.len(), 1);
        assert_eq!(again.max_entries, MAX_DOWNLOAD_HISTORY);
    }

    // ---- open / reveal guards --------------------------------------------------

    #[test]
    fn openable_path_guards_unknown_status_containment_and_deleted_files() {
        let root = temp_root();
        let (mut store, dir) = store_for(root.path());
        let canonical_dir = prepare_downloads_dir(&dir).expect("prepare managed dir");
        assert_eq!(
            store.openable_path("dl_missing").expect_err("unknown"),
            UNKNOWN_DOWNLOAD_ERROR
        );

        // In-flight entry.
        let target = url("http://127.0.0.1:4188/guard.txt");
        let (pending, pending_path) = store
            .request(None, None, &target, Some("guard.txt"))
            .expect("request");
        assert_eq!(
            store.openable_path(&pending.id).expect_err("in-flight"),
            DOWNLOAD_IN_PROGRESS_ERROR
        );

        // Completed entry: opens the canonical managed file.
        write_file(&pending_path, b"guarded");
        let completed = store.finish(&target, None, true).expect("finish");
        assert_eq!(
            store.openable_path(&completed.id).expect("openable"),
            canonical_dir.join("guard.txt")
        );

        // Replaced by a symlink to an outside file: refused, even though the
        // symlink target exists and is a regular file.
        let outside = root.path().join("outside.txt");
        write_file(&outside, b"outside");
        fs::remove_file(&pending_path).expect("remove");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &pending_path).expect("symlink");
            let error = store
                .openable_path(&completed.id)
                .expect_err("symlink refused");
            assert!(error.contains("not safe to open"), "{error}");
            // Also refuse a symlink whose target is inside the managed dir.
            let inside = canonical_dir.join("inside.txt");
            write_file(&inside, b"inside");
            fs::remove_file(&pending_path).expect("remove symlink");
            std::os::unix::fs::symlink(&inside, &pending_path).expect("symlink inside");
            let error = store
                .openable_path(&completed.id)
                .expect_err("inner symlink refused");
            assert!(error.contains("not safe to open"), "{error}");
            fs::remove_file(&pending_path).expect("remove inner symlink");
        }

        // Deleted file: clean error.
        let error = store.openable_path(&completed.id).expect_err("deleted");
        assert!(error.contains("no longer there"), "{error}");

        // Tampered entry filename pointing outside the managed dir: refused by
        // the containment guard even though the path exists.
        write_file(&outside, b"outside");
        let tampered_id = completed.id.clone();
        if let Some(entry) = store
            .entries
            .iter_mut()
            .find(|entry| entry.id == tampered_id)
        {
            entry.filename = "../outside.txt".to_owned();
            entry.path = outside.to_string_lossy().into_owned();
        }
        let error = store
            .openable_path(&completed.id)
            .expect_err("tampered filename");
        assert!(error.contains("not allowed"), "{error}");
    }

    #[test]
    fn windows_download_open_restricts_types_without_affecting_reveal() {
        for name in [
            "résumé, final.PDF",
            "notes.txt",
            "my-photo.JpG",
            "demo.webm",
        ] {
            assert!(windows_previewable_download(Path::new(name)), "{name}");
        }
        for name in [
            "app.exe",
            "clip.mp4.cmd",
            "target.lnk",
            "redir.url",
            "config.reg",
            "test.ps1",
            "index.hta",
            "unknown",
            "report.pdf.",
            "aux.txt",
            "COM².txt",
            "conout$.txt",
            "tool.exe:readme.txt",
        ] {
            assert!(!windows_previewable_download(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn open_and_reveal_plans_are_shell_free_on_all_platforms() {
        let path = Path::new("/Users/alice/Downloads/TruongCode/report.pdf");
        let os = |value: &str| OsString::from(value);

        let (program, args) = download_open_plan(path, false, false);
        assert_eq!(program, "open");
        assert_eq!(args, vec![os(path.to_str().expect("utf8 path"))]);

        let (program, args) = download_reveal_plan(path, false, false);
        assert_eq!(program, "open");
        assert_eq!(args, vec![os("-R"), os(path.to_str().expect("utf8 path"))]);

        let (program, args) = download_open_plan(path, true, false);
        assert_eq!(program, "xdg-open");
        assert_eq!(args, vec![os(path.to_str().expect("utf8 path"))]);

        let (program, args) = download_reveal_plan(path, true, false);
        assert_eq!(program, "xdg-open");
        assert_eq!(
            args,
            vec![os("/Users/alice/Downloads/TruongCode")],
            "Linux opens the containing folder"
        );

        let (program, args) = download_open_plan(path, false, true);
        assert_eq!(program, "explorer");
        assert_eq!(args, vec![os(path.to_str().expect("utf8 path"))]);

        let (program, args) = download_reveal_plan(path, false, true);
        assert_eq!(program, "explorer");
        assert_eq!(
            args,
            vec![os("/select,/Users/alice/Downloads/TruongCode/report.pdf")]
        );
        // No plan ever introduces a shell interpreter.
        for (program, args) in [
            download_open_plan(path, false, false),
            download_reveal_plan(path, false, false),
            download_open_plan(path, true, false),
            download_reveal_plan(path, true, false),
            download_open_plan(path, false, true),
            download_reveal_plan(path, false, true),
        ] {
            assert!(!matches!(
                program.as_str(),
                "sh" | "bash" | "zsh" | "cmd" | "powershell"
            ));
            assert!(args.iter().all(|arg| arg != "-c" && arg != "/C"));
        }
    }

    // ---- snapshot / serialization / event name --------------------------------

    #[test]
    fn snapshot_lists_newest_first_and_event_name_is_stable() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let a = url("http://127.0.0.1:4188/a.txt");
        let b = url("http://127.0.0.1:4188/b.txt");
        let (first, _) = store.request(None, None, &a, Some("a.txt")).expect("a");
        let (second, _) = store.request(None, None, &b, Some("b.txt")).expect("b");
        let snapshot = store.snapshot();
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].id, second.id);
        assert_eq!(snapshot.entries[1].id, first.id);
        assert_eq!(snapshot.max_entries, MAX_DOWNLOAD_HISTORY);
        assert_eq!(BROWSER_DOWNLOAD_EVENT, "browser-download");
        assert_eq!(BrowserDownloads::empty().max_entries, MAX_DOWNLOAD_HISTORY);
    }

    #[test]
    fn revisions_order_requests_and_results_across_a_history_clear() {
        let root = temp_root();
        let (mut store, _) = store_for(root.path());
        let doc = url("https://example.org/read.pdf");
        let script = url("https://example.org/run.cmd");
        assert_eq!(store.snapshot(), BrowserDownloads::empty());
        let (first, first_path) = store.request(None, None, &doc, None).expect("doc");
        let (second, _) = store.request(None, None, &script, None).expect("script");
        assert_eq!((first.sequence, first.requested_sequence), (1, 1));
        assert_eq!((second.sequence, second.requested_sequence), (2, 2));
        assert!(!first.open_allowed && !second.open_allowed);
        let failed = store.finish(&script, None, false).expect("failure");
        assert_eq!((failed.sequence, failed.requested_sequence), (3, 2));
        assert!(!failed.open_allowed);
        let barrier = store.clear_finished();
        assert_eq!(barrier.sequence, 4);
        assert_eq!(barrier.entries, [first]);
        write_file(&first_path, b"test");
        let complete = store.finish(&doc, Some(&first_path), true).expect("doc");
        assert_eq!((complete.sequence, complete.requested_sequence), (5, 1));
        assert!(complete.open_allowed);
        let before = store.snapshot();
        assert_eq!(before.sequence, complete.sequence);
        assert_eq!(before.entries, [complete]);
        assert_eq!(store.snapshot(), before);
        let cleared = store.clear_finished();
        assert_eq!(cleared.sequence, 6);
        assert_eq!(store.clear_finished(), cleared);
    }

    #[test]
    fn download_open_hint_reflects_host_type_policy_and_never_grants_access() {
        let root = temp_root();
        let (mut store, _) = store_for(root.path());
        let script = complete(&mut store, &url("https://example.org/run.cmd"), b"test");
        assert_eq!(script.open_allowed, !cfg!(windows));
        assert!(store.openable_path(&script.id).is_ok()); // Can still Reveal.
        let mut json = serde_json::to_value(store.snapshot()).expect("snapshot");
        assert_eq!(json["sequence"], 2);
        let row = &mut json["entries"][0];
        assert_eq!(row["sequence"], 2);
        assert_eq!(row["requested_sequence"], 1);
        assert_eq!(row["open_allowed"], !cfg!(windows));
        row.as_object_mut().expect("row").remove("open_allowed");
        let old: BrowserDownload = serde_json::from_value(row.clone()).expect("legacy");
        assert!(!old.open_allowed);

        let doc = complete(&mut store, &url("https://example.org/read.pdf"), b"test");
        assert!(doc.open_allowed);
        fs::remove_file(&doc.path).expect("remove test file");
        assert!(store.openable_path(&doc.id).is_err());
        store.clear_finished();
        assert!(store.openable_path(&script.id).is_err());
    }

    #[test]
    fn download_entry_serializes_with_documented_snake_case_payload() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let target = url("https://example.com/demo.txt?token=SEKRET");
        let (_, path) = store
            .request(Some("tab_1"), Some("Tab 1"), &target, Some("demo.txt"))
            .expect("request");
        write_file(&path, b"12345");
        let entry = store
            .finish_in("tab_1", &target, None, true)
            .pop()
            .expect("finish");
        let json = serde_json::to_value(&entry).expect("serialize entry");
        assert_eq!(json["status"], "completed");
        assert_eq!(json["filename"], "demo.txt");
        assert_eq!(json["size_bytes"], 5);
        assert_eq!(json["tab_id"], "tab_1");
        assert_eq!(json["tab_label"], "Tab 1");
        assert_eq!(json["url"], "https://example.com/demo.txt?token=REDACTED");
        assert!(json["requested_at"].as_i64().is_some());
        assert!(json["finished_at"].as_i64().is_some());
        assert!(json.get("error").is_some(), "error key always present");
        assert!(json["error"].is_null());
        assert!(!json.to_string().contains("SEKRET"));

        let snapshot = serde_json::to_value(store.snapshot()).expect("serialize snapshot");
        assert_eq!(snapshot["max_entries"], MAX_DOWNLOAD_HISTORY);
        assert_eq!(snapshot["entries"][0]["id"], json["id"]);

        // Round-trip.
        let parsed: BrowserDownloads = serde_json::from_value(snapshot).expect("round trip");
        assert_eq!(parsed.entries[0], entry);
    }

    #[test]
    fn statuses_serialize_snake_case_and_failed_entry_exposes_generic_error() {
        assert_eq!(
            serde_json::to_value(DownloadStatus::Downloading).expect("downloading"),
            "downloading"
        );
        assert_eq!(
            serde_json::to_value(DownloadStatus::Completed).expect("completed"),
            "completed"
        );
        assert_eq!(
            serde_json::to_value(DownloadStatus::Failed).expect("failed"),
            "failed"
        );
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/fail.txt");
        store
            .request(None, None, &target, Some("fail.txt"))
            .expect("request");
        let failed = store.finish(&target, None, false).expect("finish");
        let json = serde_json::to_value(&failed).expect("serialize failed");
        assert_eq!(json["status"], "failed");
        assert_eq!(json["error"], DOWNLOAD_FAILED_ERROR);
        assert!(json["size_bytes"].is_null());
    }

    #[test]
    fn concurrent_requests_from_different_tabs_keep_tab_attribution() {
        let root = temp_root();
        let (mut store, _dir) = store_for(root.path());
        let target = url("http://127.0.0.1:4188/shared.txt");
        let (a, _) = store
            .request(Some("tab_a"), Some("Tab 1"), &target, Some("shared.txt"))
            .expect("a");
        let (b, _) = store
            .request(Some("tab_b"), Some("Tab 3"), &target, Some("shared.txt"))
            .expect("b");
        assert_eq!(a.tab_id.as_deref(), Some("tab_a"));
        assert_eq!(a.tab_label.as_deref(), Some("Tab 1"));
        assert_eq!(b.tab_id.as_deref(), Some("tab_b"));
        assert_eq!(b.tab_label.as_deref(), Some("Tab 3"));
        assert_ne!(a.id, b.id);
        assert_ne!(a.filename, b.filename);
        // Unique ids under concurrency (UUID-backed).
        let unique: std::collections::HashSet<_> =
            store.entries().iter().map(|e| e.id.clone()).collect();
        assert_eq!(unique.len(), 2);
    }
}
