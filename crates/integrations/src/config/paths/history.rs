//! Select a local name, never a caller-supplied SQLite filename or URI.
//! Storage is responsible for checking the database again at every open.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{ConfigError, ConfigPaths, APP_DIR};
use crate::config::fs_util::{linked, DirectoryPin};

const DIRECTORY: &str = "history";

/// A validated portable history name. Only the name is retained, so moving
/// an injected data root cannot leave a path back to the previous store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryProfile(String);

impl HistoryProfile {
    /// The exact selected name without a directory or filename extension.
    pub fn name(&self) -> &str {
        &self.0
    }

    fn select(data: &Path, raw: &OsStr) -> Option<Self> {
        let data = clean(data)?;
        if !data.is_absolute() || data.file_name()? != APP_DIR || !raw.to_str()?.ends_with(".db") {
            return None;
        }
        let requested = clean(Path::new(raw))?;
        let relative = if requested.is_absolute() {
            requested.strip_prefix(&data).ok()?
        } else {
            &requested
        };
        if relative.parent()? != Path::new(DIRECTORY) {
            return None;
        }
        let file = relative.file_name()?.to_str()?;
        let name = file.strip_suffix(".db")?;
        if name.len() > 48
            || !name.as_bytes().first()?.is_ascii_alphanumeric()
            || !name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
            || device(name)
        {
            return None;
        }
        inspect(&data, file)?;
        Some(Self(name.to_owned()))
    }
}

impl ConfigPaths {
    /// Select `history/<name>.db` or its absolute equivalent below the
    /// trusted data directory. Reapply this check to an injected selection
    /// after changing roots. This never creates or opens a database.
    pub fn with_history_database(mut self, raw: &OsStr) -> Result<Self, ConfigError> {
        let profile = HistoryProfile::select(&self.data_dir, raw).ok_or_else(|| {
            ConfigError::Environment(
                "OPENCODE_RS_DB must select history/<name>.db under the local TruongCode data directory. Use 1–48 lowercase letters, digits, hyphens or underscores, starting with a letter or digit. Choose a non-reserved name without links.".into(),
            )
        })?;
        self.history_profile = Some(profile);
        Ok(self)
    }

    /// Conversation history for this configuration, never a SQLite URI.
    pub fn history_database_path(&self) -> PathBuf {
        match &self.history_profile {
            Some(profile) => self
                .data_dir
                .join(DIRECTORY)
                .join(format!("{}.db", profile.name())),
            None => self.approval_database_path(),
        }
    }

    /// The single local approval authority, independent of conversation history.
    pub fn approval_database_path(&self) -> PathBuf {
        self.data_dir.join("opencode.db")
    }
}

fn device(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || name
            .strip_prefix("com")
            .or_else(|| name.strip_prefix("lpt"))
            .is_some_and(|suffix| {
                matches!(suffix, "¹" | "²" | "³")
                    || suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit()
            })
}

fn clean(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    if text.starts_with("//") || text.chars().any(char::is_control) {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => return None,
            Component::CurDir => continue,
            Component::Prefix(prefix) => {
                if !path.is_absolute() || !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
                    return None;
                }
            }
            Component::Normal(name) => {
                let s = name.to_str()?;
                if s.contains([':', '\\']) {
                    return None;
                }
                #[cfg(windows)]
                if s.ends_with([' ', '.'])
                    || s.contains(['<', '>', '"', '|', '?', '*'])
                    || device(&s.split('.').next()?.trim_end().to_ascii_lowercase())
                {
                    return None;
                }
            }
            Component::RootDir => {}
        }
        out.push(component);
    }
    // macOS provides /tmp and /var as system aliases. Resolve only these
    // two fixed prefixes, never the user's choice or another ancestor.
    #[cfg(target_os = "macos")]
    for (alias, actual) in [("/tmp", "/private/tmp"), ("/var", "/private/var")] {
        if let Ok(rest) = out.strip_prefix(alias) {
            return (fs::canonicalize(alias).ok()? == Path::new(actual))
                .then(|| Path::new(actual).join(rest));
        }
    }
    Some(out)
}

// Reject mapped shares and drive aliases before inspecting local metadata.
#[cfg(windows)]
fn local_drive(path: &Path) -> Option<()> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, QueryDosDeviceW};
    let letter = u16::from(*path.to_str()?.as_bytes().first()?);
    let drive = [letter, u16::from(b':'), 0];
    let root = [letter, u16::from(b':'), u16::from(b'\\'), 0];
    let mut target = [0u16; 1024];
    // SAFETY: the drive and root are terminated ASCII names and the output
    // buffer contains exactly the advertised number of UTF-16 code units.
    let found =
        unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    if found == 0 {
        return None;
    }
    let end = target.iter().position(|&c| c == 0)?;
    let volume = String::from_utf16(&target[..end]).ok()?;
    let id = volume.strip_prefix(r"\Device\HarddiskVolume")?;
    if id.is_empty() || !id.bytes().all(|n| n.is_ascii_digit()) {
        return None;
    }
    // SAFETY: root is a live, NUL-terminated drive root.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3).then_some(())
}

fn inspect(data: &Path, file: &str) -> Option<()> {
    #[cfg(windows)]
    local_drive(data)?;
    // A missing data root is valid on first use. Walk every existing
    // ancestor through the same non-following guard as trusted settings.
    let home = data.parent()?;
    let root = match DirectoryPin::open(home) {
        Ok(pin) => pin,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    if !present(home, APP_DIR, true)? {
        return root.matches(home).then_some(());
    }
    let owner = DirectoryPin::open(data).ok()?;
    if present(data, DIRECTORY, true)? {
        let folder = data.join(DIRECTORY);
        let pin = DirectoryPin::open(&folder).ok()?;
        present(&folder, file, false)?;
        pin.matches(&folder).then_some(())?;
    }
    (owner.matches(data) && root.matches(home)).then_some(())
}

// A case-insensitive lookup alone cannot distinguish the selected spelling
// from a different local file. Check only the three managed names and never
// read file contents, even for a pre-existing history.
fn present(parent: &Path, name: &str, directory: bool) -> Option<bool> {
    let mut found = false;
    for entry in fs::read_dir(parent).ok()? {
        let actual = entry.ok()?.file_name();
        if actual.eq_ignore_ascii_case(OsStr::new(name)) {
            if actual != name {
                return None;
            }
            found = true;
        }
    }
    let meta = match fs::symlink_metadata(parent.join(name)) {
        Ok(meta) if found && !linked(&meta) => meta,
        Err(error) if !found && error.kind() == ErrorKind::NotFound => return Some(false),
        _ => return None,
    };
    if directory {
        meta.is_dir().then_some(true)
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return None;
            }
        }
        meta.is_file().then_some(true)
    }
}
