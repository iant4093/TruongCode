//! No-follow directory traversal shared by app storage and workspace tools.
//! Only canonical tool paths that have already passed path_guard and edit
//! or read permission checks enter the workspace interface.

use crate::path_guard::{guard_workspace_path, GuardedPath};
use crate::write::display_path;
use opencode_core::{ToolContext, ToolError};
use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::io::{self, Read};
use std::path::{Component, Path};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::regular_identity;
#[cfg(unix)]
pub(crate) use unix::{component, identity, Directory};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::regular_identity;
#[cfg(windows)]
pub(crate) use windows::{identity, instruction_stamp, metadata_identity, Directory};

pub(crate) fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

mod entries;
pub(crate) use entries::Listing;
mod transaction;
pub(crate) use transaction::{check_file_size, check_size, commit, Change};

pub(crate) const FILE_LIMIT: usize = 16 * 1024 * 1024;
pub(crate) const PATCH_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Access {
    Read,
    Edit,
    Remove,
    Create {
        #[cfg(unix)]
        private: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    volume: u64,
    index: u64,
    mode: u32,
}

fn invalid_target() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "expected a regular file with a single link",
    )
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "target changed during the operation",
    )
}

/// Re-open the canonical root without following any symlink and walk only
/// normal components. Creating a child must never recreate a missing root.
struct Entry<'a> {
    parent: Directory,
    name: &'a OsStr,
}

impl<'a> Entry<'a> {
    fn resolve(root: &Path, path: &'a Path, create: bool) -> io::Result<Self> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let tail = path.strip_prefix(root).map_err(|_| invalid())?;
        let mut parts = tail.components();
        let Some(Component::Normal(name)) = parts.next_back() else {
            return Err(invalid());
        };
        // Check the whole suffix before opening (or creating) its first
        // directory. A bad component must never leave a partial tree.
        if !parts
            .clone()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        // On verbatim Windows paths a forward slash can be embedded in a
        // Normal component and acquire separator semantics on a later push.
        #[cfg(windows)]
        crate::path_guard::validate_windows_input(path, root).map_err(|_| invalid())?;
        let mut parent = Directory::open(root)?;
        for part in parts {
            let Component::Normal(child) = part else {
                return Err(invalid());
            };
            parent = parent.child(child, create, false)?;
        }
        Ok(Self { parent, name })
    }

    fn file(&self, access: Access) -> io::Result<(File, Identity)> {
        let file = self.parent.workspace_file(self.name, access)?;
        let id = identity(&file)?;
        Ok((file, id))
    }
}

/// File identity before a content read. Hard-linked sources are readable
/// just like ordinary files. Edits still require a single link and a hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceVersion {
    id: Identity,
    pub(crate) len: u64,
    modified: Option<std::time::SystemTime>,
}

/// Open an already approved canonical target through no-follow directories.
/// Never fall back to a path open, including for a substituted special file.
pub(crate) fn open_source(root: &Path, canonical: &Path) -> io::Result<(File, SourceVersion)> {
    if !root.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let entry = Entry::resolve(root, canonical, false)?;
    let meta = fs::symlink_metadata(canonical)?;
    if !meta.is_file() || linked(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular source file",
        ));
    }
    let file = entry.parent.workspace_file(entry.name, Access::Read)?;
    let id = regular_identity(&file, false)?;
    let metadata = file.metadata()?;
    let version = SourceVersion {
        id,
        len: metadata.len(),
        modified: metadata.modified().ok(),
    };
    Ok((file, version))
}

/// Metadata can disqualify a cached edit hint. It can never authorize a
/// read, replacement or snapshot. Approved edits always compare the hash.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HintVersion {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl HintVersion {
    pub(crate) fn from_metadata(meta: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if linked(meta) || !meta.is_file() {
            return None;
        }
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
        })
    }

    pub(crate) fn matches_hint_metadata(self, canonical: &Path) -> bool {
        fs::symlink_metadata(canonical)
            .ok()
            .and_then(|meta| Self::from_metadata(&meta))
            == Some(self)
    }
}

impl SourceVersion {
    pub(crate) fn hint_version(self) -> Option<HintVersion> {
        Some(HintVersion {
            len: self.len,
            modified: self.modified?,
            #[cfg(unix)]
            identity: (self.id.volume, self.id.index),
        })
    }

    /// Discard output from a file that disappeared, changed or was replaced.
    pub(crate) fn current(self, root: &Path, canonical: &Path) -> bool {
        open_source(root, canonical).is_ok_and(|(_, now)| now == self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version {
    id: Identity,
    len: u64,
    hash: blake3::Hash,
}

impl Version {
    fn new(id: Identity, bytes: &[u8]) -> Self {
        Self {
            id,
            len: bytes.len() as u64,
            hash: blake3::hash(bytes),
        }
    }

    fn check(self, file: &mut File, id: Identity) -> io::Result<()> {
        if self.id != id || file.metadata()?.len() != self.len {
            return Err(changed());
        }
        let hash = blake3::Hasher::new()
            .update_reader(Read::by_ref(file).take(self.len + 1))?
            .finalize();
        if self.hash != hash || identity(file)? != self.id {
            return Err(changed());
        }
        Ok(())
    }
}

pub(crate) struct Original {
    pub(crate) bytes: Vec<u8>,
    version: Version,
    pub(crate) permissions: Permissions,
}

impl std::ops::Deref for Original {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        &self.bytes
    }
}

fn checked_root(ctx: &ToolContext, target: &GuardedPath) -> Result<std::path::PathBuf, ToolError> {
    let path = target
        .logical
        .to_str()
        .ok_or_else(|| ToolError::InvalidInput("invalid file path".into()))?;
    if guard_workspace_path(ctx, path)? != *target {
        return Err(ToolError::StaleFile(format!("file target changed: {path}")));
    }
    fs::canonicalize(&ctx.workspace_root).map_err(|e| ToolError::Io(e.to_string()))
}

fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn load(root: &Path, path: &Path, limit: usize) -> io::Result<Option<Original>> {
    // Avoid opening known devices or sockets even with non-blocking flags.
    // A later replacement is also checked through the actual open handle.
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() || linked(&meta) {
            return Err(invalid_target());
        }
    }
    let opened = Entry::resolve(root, path, false).and_then(|entry| entry.file(Access::Read));
    let (mut file, id) = match opened {
        Ok(value) => value,
        Err(e) if absent(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    let too_big = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds the remaining {limit} byte edit limit"),
        )
    };
    if meta.len() > limit as u64 {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_big());
    }
    if identity(&file)? != id || bytes.len() as u64 != meta.len() {
        return Err(changed());
    }
    let version = Version::new(id, &bytes);
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        Permissions::from_mode(meta.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let permissions = meta.permissions();
    Ok(Some(Original {
        bytes,
        version,
        permissions,
    }))
}

pub(crate) async fn read(
    ctx: &ToolContext,
    target: &GuardedPath,
    budget: usize,
) -> Result<Option<Original>, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let ctx = ctx.clone();
    let target = target.clone();
    tokio::task::spawn_blocking(move || {
        let root = checked_root(&ctx, &target)?;
        let display = display_path(&ctx, &target.logical);
        load(&root, &target.canonical, budget.min(FILE_LIMIT))
            .map_err(|e| ToolError::Io(format!("failed to read {display}: {e}")))
    })
    .await
    .map_err(|e| ToolError::Other(format!("file read task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_handles_distinguish_readable_hard_links_from_mutation_targets() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().canonicalize().unwrap();
        let first = root.join("source");
        let second = root.join("link");
        fs::write(&first, b"first").unwrap();
        fs::hard_link(&first, &second).unwrap();
        let (mut input, version) = open_source(&root, &second).unwrap();
        let mut text = String::new();
        input.read_to_string(&mut text).unwrap();
        assert_eq!(text, "first");
        assert!(version.current(&root, &second));
        assert!(identity(&input).is_err());
        assert!(load(&root, &first, 40).is_err());
        drop(input);
        fs::remove_file(&second).unwrap();
        fs::write(&second, b"other").unwrap();
        assert!(!version.current(&root, &second));
        // Appending a relative path to a verbatim Windows root with
        // PathBuf::join removes ".." before the guard sees the input.
        let mut traversal = root.join("legit");
        for component in ["..", "source"] {
            traversal
                .as_mut_os_string()
                .push(std::path::MAIN_SEPARATOR_STR);
            traversal.as_mut_os_string().push(component);
        }
        assert!(traversal
            .components()
            .any(|part| part == Component::ParentDir));
        assert!(open_source(&root, &traversal).is_err());
        for create in [false, true] {
            assert!(matches!(
                Entry::resolve(&root, &traversal, create),
                Err(error) if error.kind() == io::ErrorKind::InvalidInput
            ));
            assert!(!root.join("legit").exists());
        }
        fs::create_dir(root.join("legit")).unwrap();
        assert!(matches!(open_source(&root, &traversal),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput));
        assert!(open_source(&root, &first).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_child_names_cannot_be_reparsed_on_join() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().canonicalize().unwrap();
        fs::write(root.join("source"), b"ordinary").unwrap();
        for suffix in [
            r"\legit/../source",
            r"\source:other",
            r"\child\aux.txt",
            r"\legit/..\source",
        ] {
            let mut raw = root.clone();
            raw.as_mut_os_string().push(suffix);
            for create in [false, true] {
                assert!(
                    matches!(Entry::resolve(&root, &raw, create),
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput),
                    "{suffix}"
                );
            }
        }
        assert!(!root.join("child").exists());
        assert!(open_source(&root, &root.join("source")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn source_handles_reject_changed_parents_and_special_files() {
        use std::os::unix::fs::symlink;
        let data = tempfile::tempdir().unwrap();
        let root = data.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = root.join("folder");
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("source"), b"inside").unwrap();
        fs::write(outside.path().join("source"), b"hidden").unwrap();
        let (mut input, version) = open_source(&root, &parent.join("source")).unwrap();
        fs::rename(&parent, root.join("before")).unwrap();
        symlink(outside.path(), &parent).unwrap();
        let mut text = String::new();
        input.read_to_string(&mut text).unwrap();
        assert_eq!(text, "inside");
        assert!(!version.current(&root, &parent.join("source")));
        assert!(open_source(&root, &parent.join("source")).is_err());
        symlink(outside.path().join("source"), root.join("leaf")).unwrap();
        assert!(open_source(&root, &root.join("leaf")).is_err());
        let pipe = root.join("pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        assert!(open_source(&root, &pipe).is_err());
    }

    #[test]
    fn regular_file_ancestor_is_absent_for_preview_but_cannot_be_created_under() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let parent = root.join("blocked");
        let target = parent.join("child");
        fs::write(&parent, b"ordinary file").unwrap();

        let Err(error) = Entry::resolve(&root, &target, false) else {
            panic!("a regular file is not a directory");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
        assert!(load(&root, &target, FILE_LIMIT).unwrap().is_none());
        assert!(Entry::resolve(&root, &target, true).is_err());
        assert_eq!(fs::read(&parent).unwrap(), b"ordinary file");
        assert!(!target.exists());
    }

    #[test]
    fn unsafe_leaf_is_never_mistaken_for_an_absent_file() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let leaf = root.join("directory");
        fs::create_dir(&leaf).unwrap();
        let Err(error) = load(&root, &leaf, FILE_LIMIT) else {
            panic!("an existing directory cannot be an absent file");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!absent(&error));
    }
}
