//! The PTY owns the launch folder. A shell may report a different local
//! directory for a printed line. This is untrusted output, checked only on
//! explicit file navigation and never used for process startup or a chdir.

use super::TerminalManager;
use crate::workspace_files::{read_file, WorkspaceFileContent};
use opencode_core::normalize_path;
use opencode_tui::runtime::{canonicalize_workspace, Runtime};
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};

const STALE: &str = "This terminal is no longer available in the active project.";
const INVALID: &str = "Choose a local file inside the terminal's project.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalFileLink {
    id: String,
    workspace: String,
    #[serde(default, deserialize_with = "directory_hint")]
    directory_hint: Option<String>,
}

// An omitted report uses the launch folder. An explicitly malformed report
// must never fall back to a different file with the same relative name.
fn directory_hint<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

pub(super) struct LinkScope {
    project: Weak<Runtime>,
    directory: PathBuf,
}

impl TerminalManager {
    pub(super) fn bind_links(&self, id: &str, project: &Arc<Runtime>, directory: &Path) {
        let mut state = self.shared.lock_state();
        if let Some(session) = state.sessions.iter_mut().find(|s| s.info.id == id) {
            session.link_scope = Some(LinkScope {
                project: Arc::downgrade(project),
                directory: directory.to_owned(),
            });
        }
    }

    fn link_directory(&self, project: &Arc<Runtime>, id: &str) -> Result<PathBuf, String> {
        let state = self.shared.lock_state();
        state
            .sessions
            .iter()
            .find(|session| session.info.id == id && session.pending.is_none())
            .and_then(|session| session.link_scope.as_ref())
            .filter(|scope| scope.project.ptr_eq(&Arc::downgrade(project)))
            .map(|scope| scope.directory.clone())
            .ok_or_else(|| STALE.to_owned())
    }

    pub(crate) fn verify_web_link(&self, project: &Arc<Runtime>, id: &str) -> Result<(), String> {
        self.link_directory(project, id).map(|_| ())
    }

    pub(crate) fn read_link(
        &self,
        project: &Arc<Runtime>,
        root: &Path,
        link: &TerminalFileLink,
        raw: &str,
    ) -> Result<WorkspaceFileContent, String> {
        if root != project.workspace_root || link.workspace != normalize_path(root) {
            return Err(STALE.into());
        }
        let cwd = self.link_directory(project, &link.id)?;
        // Check the original shell even if a report supplied a new base.
        if !cwd.starts_with(root)
            || canonicalize_workspace(root).map_err(|_| STALE)? != root
            || canonicalize_workspace(&cwd).map_err(|_| STALE)? != cwd
            || !cwd.is_dir()
        {
            return Err(STALE.into());
        }
        let path = if let Some(hint) = &link.directory_hint {
            if raw.starts_with(['/', '\\']) || Path::new(raw).is_absolute() {
                return Err(INVALID.into());
            }
            let directory = report_path(hint, cfg!(windows)).ok_or(INVALID)?;
            let directory = Path::new(&directory);
            if !directory.starts_with(root) {
                return Err(INVALID.into());
            }
            // No filesystem probe of a reported directory until its spelling
            // and exact workspace prefix have been verified.
            let path = relative_file(root, directory, raw)?;
            verify_reported_file(root, &path)?;
            path
        } else {
            relative_file(root, &cwd, raw)?
        };
        let file = read_file(root, &path)?;
        if self.link_directory(project, &link.id)? != cwd
            || canonicalize_workspace(root).map_err(|_| STALE)? != root
        {
            return Err(STALE.into());
        }
        if link.directory_hint.is_some() {
            if file.path != path {
                return Err(INVALID.into());
            }
            verify_reported_file(root, &path)?;
        }
        Ok(file)
    }
}

#[cfg(unix)]
fn machine_name() -> Option<String> {
    let mut bytes = [0_u8; 256];
    // SAFETY: The initialized array is writable for the entire supplied size.
    if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        return None;
    }
    std::ffi::CStr::from_bytes_until_nul(&bytes)
        .ok()?
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[cfg(windows)]
fn machine_name() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut name = [0_u16; 256];
    let mut len = name.len() as u32;
    // SAFETY: The buffer holds len UTF-16 code units. The function writes
    // the returned length through a separate valid pointer.
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    String::from_utf16(name.get(..len as usize)?).ok()
}

fn local_authority(host: &str) -> bool {
    if matches!(host, "" | "127.0.0.1" | "[::1]" | "::1") || host.eq_ignore_ascii_case("localhost")
    {
        return true;
    }
    if host.len() > 253
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return false;
    }
    // Compare locally. Never ask a resolver about untrusted shell text.
    machine_name().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        let host = host.to_ascii_lowercase();
        !name.is_empty()
            && name.strip_suffix(".local").unwrap_or(&name)
                == host.strip_suffix(".local").unwrap_or(&host)
    })
}

fn short_alias(part: &str) -> bool {
    part.split('.')
        .next()
        .and_then(|stem| stem.rsplit_once('~'))
        .is_some_and(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

// Decode exactly once. URL normalization would hide parent segments, and
// encoded slashes could turn an apparently local path into a UNC name.
fn report_path(report: &str, windows: bool) -> Option<String> {
    if report.len() > 4096 || !report.get(..7)?.eq_ignore_ascii_case("file://") {
        return None;
    }
    let (host, path) = report[7..].split_once('/')?;
    if !local_authority(host) || path.starts_with('/') || path.contains("//") {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(mut byte) = bytes.next() {
        if byte == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            byte = (hi * 16 + lo) as u8;
            if matches!(byte, b'/' | b'\\' | b':' | b'%') {
                return None;
            }
        }
        decoded.push(byte);
    }
    let decoded = String::from_utf8(decoded).ok()?;
    if decoded.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '\\' | '?' | '#' | '*' | '|' | '<' | '>' | '"' | '\u{061c}'
                    | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
            )
    }) {
        return None;
    }
    let (prefix, path) = if windows {
        // Native drive notation, Git Bash /c/... and WSL /mnt/c/...
        let path = decoded.strip_prefix("mnt/").unwrap_or(&decoded);
        let (drive, path) = path.split_once('/')?;
        let letter = match drive.as_bytes() {
            [letter] | [letter, b':'] if letter.is_ascii_alphabetic() => {
                letter.to_ascii_uppercase()
            }
            _ => return None,
        };
        (format!("{}:/", char::from(letter)), path)
    } else {
        ("/".into(), decoded.as_str())
    };
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.contains(':')
        || path.split('/').any(|part| {
            matches!(part, "." | "..")
                || part.trim() != part
                || (windows && (short_alias(part) || part.ends_with('.')))
        })
    {
        return None;
    }
    Some(prefix + path)
}

// Use the ordinary guarded viewer for the actual open. A hinted path must
// also be spelled exactly, without symlink parents, junctions or DOS aliases.
fn verify_reported_file(root: &Path, path: &str) -> Result<(), String> {
    let relative = Path::new(path);
    #[cfg(windows)]
    opencode_tools::path_guard::validate_windows_input(relative, root).map_err(|_| INVALID)?;
    let mut current = root.to_path_buf();
    let mut parts = relative.components().enumerate().peekable();
    while let Some((index, part)) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(INVALID.into());
        };
        if index >= 128 || (cfg!(windows) && short_alias(&name.to_string_lossy())) {
            return Err(INVALID.into());
        }
        current.push(name);
        let meta = std::fs::symlink_metadata(&current).map_err(|_| INVALID)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(INVALID.into());
            }
        }
        if meta.is_symlink()
            || if parts.peek().is_some() {
                !meta.is_dir()
            } else {
                !meta.is_file()
            }
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

fn relative_file(root: &Path, cwd: &Path, raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > 4096 || raw.trim() != raw || raw.starts_with('\\')
        || raw.chars().any(|ch| ch.is_control() ||
           matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err(INVALID.into());
    }
    let plain = raw.replace('\\', "/");
    // Reject every URI scheme, UNC/device prefix and alternate data stream.
    // Local drive-absolute references are only meaningful on Windows.
    let drive = cfg!(windows)
        && plain.as_bytes()[0].is_ascii_alphabetic()
        && plain.as_bytes().get(1..3) == Some(b":/");
    let rest = if drive { &plain[3..] } else { &plain };
    if rest.contains(':') || plain.contains("//") || plain.ends_with('/') {
        return Err(INVALID.into());
    }
    let input = Path::new(&plain);
    if input.components().any(|p| p == Component::ParentDir) {
        return Err(INVALID.into());
    }
    let full = cwd.join(input);
    let relative = full.strip_prefix(root).map_err(|_| INVALID)?;
    if relative
        .components()
        .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(INVALID.into());
    }
    let path = normalize_path(&relative.components().collect::<PathBuf>());
    if path.trim() != path || path.is_empty() || path.len() > 4096 {
        return Err(INVALID.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_reports_decode_unicode_and_native_git_bash_and_wsl_drives() {
        for host in ["", "LocalHost", "127.0.0.1", "[::1]"] {
            let raw = format!("file://{host}/work/hello%20%E6%96%87/");
            assert_eq!(report_path(&raw, false).as_deref(), Some("/work/hello 文"));
        }
        for raw in [
            "file:///C:/work/sub",
            "FILE://localhost/c:/work/sub",
            "file:///c/work/sub/",
            "file:///mnt/c/work/sub",
        ] {
            assert_eq!(report_path(raw, true).as_deref(), Some("C:/work/sub"));
        }
        assert_eq!(report_path("file:///d:/", true).as_deref(), Some("D:/"));
        assert_eq!(report_path("file:///", false).as_deref(), Some("/"));
    }

    #[test]
    fn remote_traversing_malformed_and_ambiguous_reports_are_never_local() {
        for raw in [
            "https://localhost/work",
            "/work",
            "file://",
            "file://host.invalid/work",
            "file://localhost:443/work",
            "file://user@localhost/work",
            "file://%2f/work",
            "file://127.0.0.1.evil.invalid/work",
            "file://localhost//server/share",
            "file:////server/share",
            "file:///work//sub",
            "file:///work/../other",
            "file:///work/./sub",
            "file:///work/%2E%2E/sub",
            "file:///work/%252e%252e",
            "file:///work/%2Fsub",
            "file:///work/%5Csub",
            "file:///work/%00",
            "file:///work/%E2%80%AE",
            "file:///work/%",
            "file:///work/%ff",
            "file:///work/%80",
            "file:///work/%zz",
            "file:///work/secret?query",
            "file:///work/secret#frag",
            "file:///work/sub%20",
            "file://localhost/work\\remote",
            "file:///work/%3A",
            "file:///work/\u{200b}",
            "file:///work/\u{fffd}",
        ] {
            assert!(report_path(raw, false).is_none(), "{raw}");
        }
        assert!(report_path(&format!("file:///{}", "x".repeat(4096)), false).is_none());
        for raw in [
            "file:///C:relative",
            "file:///C:",
            "file:///C:/work/dir.",
            "file:///C:/work/dir:stream",
            "file:///C:/PROGRA~1/test",
            "file:///mnt/c/ABC~123.ext",
            "file:///home/user",
            "file:///1/work",
            "file:///%5c%5c?%5cc:/x",
            "file:///C%3A/work",
            "file:///mnt/c/../other",
        ] {
            assert!(report_path(raw, true).is_none(), "{raw}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn reported_paths_reject_junctions_even_to_an_existing_file_in_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::fs::write(root.join("folder/file.txt"), "local").unwrap();
        let made = std::process::Command::new("cmd.exe")
            .current_dir(root)
            .args(["/d", "/c", "mklink", "/J", "alias", "folder"])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(root.join("alias/file.txt").is_file());
        assert!(verify_reported_file(root, "alias/file.txt").is_err());
        assert!(verify_reported_file(root, "folder/file.txt").is_ok());
    }

    #[test]
    fn diagnostic_paths_reject_remote_schemes_devices_and_traversal() {
        let root = if cfg!(windows) {
            Path::new("C:/demo")
        } else {
            Path::new("/demo")
        };
        let cwd = root.join("active");
        for bad in [
            "",
            " ",
            "\\\\server\\share\\x",
            "//server/x",
            "src/../../escape.rs",
            "http://example.com/x.rs",
            "file:///etc/passwd",
            "javascript:x",
            "C:boot.ini",
            "src\\..\\x",
            "\\\\?\\C:\\demo\\x",
            "x.rs:secret",
            "x.rs\u{202e}",
            "src/\0bad",
            "src//x.rs",
            "/outside/x.rs",
            "example.rs ",
        ] {
            assert!(relative_file(root, &cwd, bad).is_err(), "{bad}");
        }
        for raw in ["src/x.rs", "src\\x.rs", "./src/x.rs"] {
            assert_eq!(relative_file(root, &cwd, raw).unwrap(), "active/src/x.rs");
        }
        assert_eq!(
            relative_file(root, &cwd, root.join("one file.rs").to_str().unwrap()).unwrap(),
            "one file.rs"
        );
    }
}
