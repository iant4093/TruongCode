//! Select a local name, never a caller-supplied SQLite filename or URI.
//! Storage is responsible for checking the database again at every open.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use super::{ConfigError, ConfigPaths, APP_DIR};
use crate::config::fs_util::{
    definition::{instruction_identity, FileId},
    DirectoryPin,
};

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
    let Presence::Found(data_id) = present(home, &root, APP_DIR, true)? else {
        return root.matches(home).then_some(());
    };
    let owner = same_directory(data, data_id)?;
    if let Presence::Found(folder_id) = present(data, &owner, DIRECTORY, true)? {
        let folder = data.join(DIRECTORY);
        let pin = same_directory(&folder, folder_id)?;
        present(&folder, &pin, file, false)?;
        pin.matches(&folder).then_some(())?;
    }
    (owner.matches(data) && root.matches(home)).then_some(())
}

#[derive(Debug, PartialEq, Eq)]
enum Presence {
    Missing,
    Found(FileId),
}

fn same_directory(path: &Path, expected: FileId) -> Option<DirectoryPin> {
    let pin = DirectoryPin::open(path).ok()?;
    (pin.id().ok()? == expected).then_some(pin)
}

fn identity(path: &Path, directory: bool) -> io::Result<FileId> {
    if directory {
        DirectoryPin::open(path)?.id()
    } else {
        // The shared metadata probe rejects links without opening the
        // database for content or disturbing process-wide SQLite locks.
        instruction_identity(path).map(|(_, id)| id)
    }
}

// A case-insensitive lookup alone cannot distinguish the selected spelling
// from a different local file. Check only the three managed names and never
// read file contents, even for a pre-existing history.
fn listed(parent: &Path, name: &str) -> Option<bool> {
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
    Some(found)
}

fn present(parent: &Path, pin: &DirectoryPin, name: &str, directory: bool) -> Option<Presence> {
    let found = listed(parent, name)?;
    after_listing(parent, pin, name, directory, found)
}

fn after_listing(
    parent: &Path,
    pin: &DirectoryPin,
    name: &str,
    directory: bool,
    found: bool,
) -> Option<Presence> {
    let path = parent.join(name);
    let id = match identity(&path, directory) {
        Ok(id) => id,
        Err(error) if !found && error.kind() == ErrorKind::NotFound => {
            return Some(Presence::Missing)
        }
        Err(_) => return None,
    };
    if !found {
        // A peer may have published this entry since read_dir. Repeat the
        // exact spelling check once under the original parent, keeping the
        // first observed ID. A different or missing entry is never retried.
        confirm_publication(parent, pin, name, directory, id)?;
    }
    Some(Presence::Found(id))
}

fn confirm_publication(
    parent: &Path,
    pin: &DirectoryPin,
    name: &str,
    directory: bool,
    original: FileId,
) -> Option<()> {
    (pin.matches(parent)
        && listed(parent, name)?
        && identity(&parent.join(name), directory).ok()? == original
        && pin.matches(parent))
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_listing_can_precede_publication_of_each_managed_name() {
        let root = tempfile::tempdir().unwrap();
        let mut parent = root.path().canonicalize().unwrap();
        for (name, directory) in [(APP_DIR, true), (DIRECTORY, true), ("alpha.db", false)] {
            let pin = DirectoryPin::open(&parent).unwrap();
            let found = listed(&parent, name).unwrap();
            assert!(!found);
            assert_eq!(
                present(&parent, &pin, name, directory),
                Some(Presence::Missing)
            );
            let child = parent.join(name);
            if directory {
                fs::create_dir(&child).unwrap();
            } else {
                let staging = parent.join("pending");
                fs::write(&staging, b"opaque").unwrap();
                fs::rename(staging, &child).unwrap();
            }
            let first = identity(&child, directory).unwrap();
            assert_eq!(
                after_listing(&parent, &pin, name, directory, found),
                Some(Presence::Found(first))
            );
            assert_eq!(
                present(&parent, &pin, name, directory),
                Some(Presence::Found(first))
            );
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
            parent = child;
        }
    }

    #[test]
    fn publication_cannot_adopt_a_missing_or_replaced_entry() {
        for directory in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let parent = root.path().canonicalize().unwrap();
            let pin = DirectoryPin::open(&parent).unwrap();
            let name = if directory { DIRECTORY } else { "alpha.db" };
            let child = parent.join(name);
            let publish = || {
                if directory {
                    fs::create_dir(&child).unwrap();
                } else {
                    fs::write(&child, b"same bytes").unwrap();
                }
            };
            publish();
            let first = identity(&child, directory).unwrap();
            let found = listed(&parent, name).unwrap();
            fs::rename(&child, parent.join("original")).unwrap();
            assert_eq!(after_listing(&parent, &pin, name, directory, found), None);
            assert!(confirm_publication(&parent, &pin, name, directory, first).is_none());
            assert!(!child.exists());
            publish();
            assert_ne!(identity(&child, directory).unwrap(), first);
            assert!(confirm_publication(&parent, &pin, name, directory, first).is_none());
            if directory {
                assert!(same_directory(&child, first).is_none());
            }
        }
    }

    #[test]
    fn revalidation_does_not_accept_an_alias_or_a_different_file_type() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().canonicalize().unwrap();
        let pin = DirectoryPin::open(&parent).unwrap();
        let name = "alpha.db";
        let found = listed(&parent, name).unwrap();
        assert!(!found);
        let child = parent.join(name);
        fs::create_dir(&child).unwrap();
        assert_eq!(after_listing(&parent, &pin, name, false, found), None);
        fs::remove_dir(&child).unwrap();
        fs::write(&child, b"original").unwrap();
        assert_eq!(after_listing(&parent, &pin, name, true, found), None);
        let id = identity(&child, false).unwrap();
        let alias = parent.join("ALPHA.DB");
        if alias.exists() {
            let temp = parent.join("temp");
            fs::rename(&child, &temp).unwrap();
            fs::rename(temp, &alias).unwrap();
        } else {
            fs::write(&alias, b"case alias").unwrap();
        }
        assert_eq!(listed(&parent, name), None);
        assert!(confirm_publication(&parent, &pin, name, false, id).is_none());
        assert_eq!(after_listing(&parent, &pin, name, false, found), None);
    }

    #[cfg(unix)]
    #[test]
    fn publication_never_follows_a_link_or_the_same_child_in_a_replaced_parent() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        let parent = dir.join(DIRECTORY);
        fs::create_dir(&parent).unwrap();
        let pin = DirectoryPin::open(&parent).unwrap();
        let name = "alpha.db";
        let found = listed(&parent, name).unwrap();
        let child = parent.join(name);
        let original = dir.join("original");
        fs::write(&original, b"private").unwrap();
        symlink(&original, &child).unwrap();
        assert_eq!(after_listing(&parent, &pin, name, false, found), None);
        fs::remove_file(&child).unwrap();
        fs::hard_link(&original, &child).unwrap();
        assert_eq!(after_listing(&parent, &pin, name, false, found), None);
        fs::remove_file(&child).unwrap();
        fs::rename(&original, &child).unwrap();
        let id = identity(&child, false).unwrap();
        let old = dir.join("old");
        fs::rename(&parent, &old).unwrap();
        fs::create_dir(&parent).unwrap();
        fs::rename(old.join(name), &child).unwrap();
        assert_eq!(identity(&child, false).unwrap(), id);
        assert_eq!(after_listing(&parent, &pin, name, false, found), None);
        assert!(confirm_publication(&parent, &pin, name, false, id).is_none());
        assert_eq!(fs::read(&child).unwrap(), b"private");
    }
}
