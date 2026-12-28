//! Explicit text and directory attachments. The file picker and headless
//! flags are user actions. Agent tools must keep their ordinary workspace
//! guards and permissions and must never resolve a path through this API.
pub(crate) mod file;

use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

use opencode_core::image::{image_mime_for_bytes, sanitize_image_name};

/// Combined raw text budget for one prompt, including directory listings.
pub const MAX_CONTEXT_BYTES: usize = 1024 * 1024;
/// Larger folders must be narrowed explicitly, never silently truncated.
pub const MAX_LISTED_ENTRIES: usize = 1000;
pub(crate) const MAX_SCANNED: usize = 8192;
const EMPTY: &str = "(no visible entries)";

/// A user-selected text file. No HTML or markup processing is needed.
pub const FILE_TYPE: &str = "text/plain";
/// An immediate directory listing, containing names only.
pub const DIRECTORY_TYPE: &str = "text/x-directory-list";

/// Validated immutable contents. No path or debugging representation.
#[derive(Clone)]
pub struct LocalContext {
    directory: bool,
    name: String,
    body: String,
}

fn non_text(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\n' | '\r')
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(crate) fn validate_user_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(invalid("missing attachment path"));
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if path.components().any(|part| {
            matches!(part,Component::Prefix(prefix)
            if !matches!(prefix.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        }) {
            return Err(invalid("select a local file or directory"));
        }
        opencode_tools::path_guard::validate_windows_input(path, path)
            .map_err(|_| invalid("unsupported Windows attachment path"))?;
    }
    Ok(())
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn hidden_format(c: char) -> bool {
    matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
}

fn safe_name(name: &str, directory: bool) -> String {
    let cleaned = name
        .chars()
        .filter(|&c| !hidden_format(c))
        .collect::<String>();
    sanitize_image_name(Some(&cleaned))
        .filter(|base| base != "." && base != "..")
        .unwrap_or_else(|| if directory { "folder" } else { "context.txt" }.to_owned())
}

fn entry_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\'])
        || name.chars().any(|c| c.is_control() || hidden_format(c))
    {
        return Err(invalid("unsupported name in folder listing"));
    }
    Ok(())
}

impl LocalContext {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn text(&self) -> &str {
        &self.body
    }
    pub fn media_type(&self) -> &'static str {
        if self.directory {
            DIRECTORY_TYPE
        } else {
            FILE_TYPE
        }
    }

    /// Validate already-authorized UTF-8. Keep the source's whitespace.
    pub fn file(name: &str, text: String) -> io::Result<Self> {
        if text.len() > MAX_CONTEXT_BYTES {
            return Err(invalid("file too large (up to 1 MiB)"));
        }
        if text.starts_with("%PDF-") || image_mime_for_bytes(text.as_bytes()).is_some() {
            return Err(invalid("use a media attachment for images and PDFs"));
        }
        if text.chars().any(non_text) {
            return Err(invalid("binary data or unsupported control characters"));
        }
        if text.trim().is_empty() {
            return Err(invalid("expected nonempty text"));
        }
        Ok(Self {
            directory: false,
            name: safe_name(name, false),
            body: text,
        })
    }

    /// Accept exactly one canonical #N, #N-M or #N- suffix without the
    /// leading hash. The line count cannot exceed the source byte cap.
    pub fn valid_review_lines(spec: &str) -> bool {
        spec.len() <= 24
            && spec.split('-').all(|part| {
                part.is_empty() || part.parse::<usize>().is_ok_and(|v| v <= MAX_CONTEXT_BYTES)
            })
            && crate::reference::lines::Lines::parse(spec)
                .is_some_and(|range| range.label().strip_prefix('#') == Some(spec))
    }

    /// Build a preview after the caller has checked the workspace, file
    /// identity, read permission and size. No path is resolved here.
    pub fn reviewed_text(
        name: &str,
        text: String,
        lines: Option<&str>,
        guard: &crate::runtime::aside::Guard,
    ) -> Result<Self, &'static str> {
        use crate::reference::lines::{Lines, SNIPPET_LIMIT};
        const PRIVATE: &str = "This selection contains protected or unsupported text.";
        const RANGE: &str = "Choose up to 200 lines and 16 KiB from a file up to 1 MiB.";
        if text.len() > MAX_CONTEXT_BYTES {
            return Err(RANGE);
        }
        if lines.is_none() && text.len() > 64 * 1024 {
            return Err("Choose a file up to 64 KiB or specify a line range.");
        }
        let file = Self::file(name, text).map_err(|_| PRIVATE)?;
        if !guard.allows_attachment(&file.body) || !guard.safe(&file.name) {
            return Err(PRIVATE);
        }
        let Some(spec) = lines else { return Ok(file) };
        if !Self::valid_review_lines(spec) {
            return Err(RANGE);
        }
        let selected = Lines::parse(spec)
            .ok_or(RANGE)?
            .select(&file.body, PRIVATE, RANGE)?;
        if selected.body.len() > SNIPPET_LIMIT {
            return Err(RANGE);
        }
        if selected.plain.trim().is_empty() || !guard.allows_attachment(&selected.body) {
            return Err(PRIVATE);
        }
        Self::file(&format!("{name}#{spec}"), selected.body).map_err(|_| PRIVATE)
    }

    /// A flat list of bare names. The bool indicates a subfolder. Callers
    /// are responsible for authorization before supplying any entries.
    pub fn directory(
        name: &str,
        entries: impl IntoIterator<Item = (String, bool)>,
    ) -> io::Result<Self> {
        let mut lines = Vec::new();
        let mut remaining = MAX_CONTEXT_BYTES + 1;
        for (index, (mut entry, folder)) in entries.into_iter().enumerate() {
            if index >= MAX_SCANNED {
                return Err(invalid("too many directory entries"));
            }
            if entry.starts_with('.') {
                continue;
            }
            entry_name(&entry)?;
            if lines.len() >= MAX_LISTED_ENTRIES {
                return Err(invalid("more than 1000 visible entries in folder"));
            }
            if folder {
                entry.push('/');
            }
            remaining = remaining
                .checked_sub(entry.len() + 1)
                .ok_or_else(|| invalid("folder listing too large"))?;
            lines.push(entry);
        }
        lines.sort_unstable();
        let body = if lines.is_empty() {
            EMPTY.to_owned()
        } else {
            lines.join("\n")
        };
        Ok(Self {
            directory: true,
            name: safe_name(name, true),
            body,
        })
    }

    /// Revalidate wire content without resolving any provided name as a path.
    pub fn from_payload(media_type: &str, name: &str, body: String) -> io::Result<Self> {
        if body.len() > MAX_CONTEXT_BYTES || name.len() > 1024 {
            return Err(invalid("text attachment too large"));
        }
        match media_type {
            FILE_TYPE => Self::file(name, body),
            DIRECTORY_TYPE => {
                if body.is_empty() {
                    return Err(invalid("empty folder listing"));
                }
                let mut previous = None;
                for (index, line) in body.split('\n').enumerate() {
                    if index >= MAX_LISTED_ENTRIES || previous.is_some_and(|p| p >= line) {
                        return Err(invalid("invalid folder listing"));
                    }
                    entry_name(line.strip_suffix('/').unwrap_or(line))?;
                    previous = Some(line);
                }
                Ok(Self {
                    directory: true,
                    name: safe_name(name, true),
                    body,
                })
            }
            _ => Err(invalid("unsupported text attachment type")),
        }
    }

    /// Read a path chosen by a native user picker. A changed file kind
    /// cannot convert a text-file selection into a directory grant.
    pub fn read_for_user(path: &Path, directory: bool) -> io::Result<Self> {
        Self::read(path, Some(directory), MAX_CONTEXT_BYTES, false)
    }

    pub(crate) fn read_for_cli(
        path: &Path,
        file_only: bool,
        budget: usize,
        binary: bool,
    ) -> io::Result<Self> {
        Self::read(path, file_only.then_some(false), budget, binary)
    }

    fn read(path: &Path, directory: Option<bool>, budget: usize, binary: bool) -> io::Result<Self> {
        validate_user_path(path)?;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let selected = fs::symlink_metadata(path)?;
        if selected.is_dir() && directory != Some(false) && !is_link(&selected) {
            let folder = Self::list_folder(path, name)?;
            if folder.body.len() > budget {
                return Err(invalid("folder listing too large"));
            }
            return Ok(folder);
        }
        if directory == Some(true) {
            return Err(invalid("expected a regular directory"));
        }
        let bytes = crate::cli::attachments::read_bounded(path, budget)?;
        if image_mime_for_bytes(&bytes).is_some() || bytes.starts_with(b"%PDF-") {
            return Err(invalid(if directory == Some(false) {
                "use --file for images and PDFs"
            } else {
                "image or PDF data requires a matching file extension"
            }));
        }
        // Make the decision using the very same bounded open. A second
        // read would let the selected file change after media inspection.
        if binary && !std::str::from_utf8(&bytes).is_ok_and(|text| !text.chars().any(non_text)) {
            const PREFIX: &str = "data:application/octet-stream;base64,";
            if bytes.len() > 16 * 1024 {
                return Err(invalid("binary file too large (up to 16 KiB)"));
            }
            if PREFIX.len() + bytes.len().div_ceil(3) * 4 > budget {
                return Err(invalid(
                    "encoded binary file exceeds the text context budget",
                ));
            }
            if opencode_core::document::is_pdf_bytes(&bytes)
                || ["wav", "mp3", "m4a", "ogg", "flac", "webm", "mp4", "mov"]
                    .into_iter()
                    .any(|extension| {
                        opencode_core::recording::recording_mime_for_file(extension, &bytes).is_ok()
                    })
            {
                return Err(invalid("media data requires a matching file extension"));
            }
            let body = format!("{PREFIX}{}", opencode_core::encode_base64(&bytes));
            return Self::file(name, body);
        }
        let text = String::from_utf8(bytes).map_err(|_| invalid("expected UTF-8 text"))?;
        Self::file(name, text)
    }

    fn list_folder(path: &Path, name: &str) -> io::Result<Self> {
        let identity = || {
            crate::runtime::canonicalize_workspace(path)
                .map_err(|_| invalid("folder changed while reading"))
        };
        let root = identity()?;
        let pin = crate::worktrees::WorkspaceDirectory::open(&root)
            .map_err(|_| invalid("cannot open selected folder"))?;
        let mut entries = Vec::new();
        for (index, entry) in fs::read_dir(&root)?.enumerate() {
            if index >= MAX_SCANNED {
                return Err(invalid("too many directory entries"));
            }
            let entry = entry?;
            let child = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("expected UTF-8 file names"))?;
            if child.starts_with('.') {
                continue;
            }
            // DirEntry metadata does not follow links. No child file is opened.
            let info = entry.metadata()?;
            if is_link(&info) || !(info.is_file() || info.is_dir()) {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
                if info.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
                    continue;
                }
            }
            entries.push((child, info.is_dir()));
            if entries.len() > MAX_LISTED_ENTRIES {
                return Err(invalid("more than 1000 visible entries in folder"));
            }
        }
        let after = fs::symlink_metadata(path)?;
        if is_link(&after) || !after.is_dir() || !pin.is_current() || identity()? != root {
            return Err(invalid("folder changed while reading"));
        }
        Self::directory(name, entries)
    }

    /// Explicitly mark source data, never interpolate raw paths. A fence
    /// longer than any source run keeps embedded Markdown examples inert.
    pub fn formatted(&self) -> String {
        let mut prompt = String::new();
        self.append_to(&mut prompt);
        prompt
    }

    pub fn append_to(&self, prompt: &mut String) {
        opencode_core::agent::append_local_context(
            prompt,
            self.name(),
            self.text(),
            self.directory,
        );
    }
}
