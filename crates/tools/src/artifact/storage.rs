//! App-owned storage only. Every revision is a file map inside a single
//! checksummed session archive. No user-supplied name is a disk component.

use super::{
    check_names,
    content::{Archive, Change, Revision, MAX_SESSION_BYTES},
    invalid, ArtifactInfo, ArtifactStore,
};
use opencode_core::{secret_redaction::Redactor, PermissionAction, ToolContext, ToolError};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::Directory;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Directory;

enum Access {
    Read,
    Lock,
    New,
}

fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn storage_error(error: io::Error) -> ToolError {
    // A private host path, temporary name or payload must not reach the model.
    ToolError::Io(format!(
        "local artifact storage unavailable ({})",
        error.kind()
    ))
}

pub(super) fn workspace(root: &Path) -> Result<PathBuf, ToolError> {
    if !root.is_absolute() {
        return Err(invalid("an absolute artifact workspace is required"));
    }
    let path = fs::canonicalize(root).map_err(storage_error)?;
    if !path.is_dir() {
        return Err(invalid("artifact workspace must be a directory"));
    }
    Ok(path)
}

/// Find an existing physical anchor without following any untrusted links.
/// Missing descendants are created only after authorization for a write.
fn locate(data: &Path, workspace: &Path) -> Result<(PathBuf, PathBuf), ToolError> {
    if !data.is_absolute() || data.components().any(|part| part == Component::ParentDir) {
        return Err(invalid("an absolute app data directory is required"));
    }
    let mut existing = None;
    for parent in data.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(parent) {
            Ok(metadata) => {
                // macOS exposes the system temporary roots via /private.
                #[cfg(target_os = "macos")]
                if matches!(parent.to_str(), Some("/tmp" | "/var" | "/etc")) && parent != data {
                    existing = Some(parent);
                    continue;
                }
                if linked(&metadata) || !metadata.is_dir() {
                    return Err(invalid("refusing a linked or invalid app data directory"));
                }
                existing = Some(parent);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(storage_error(error)),
        }
    }
    let existing = existing.ok_or_else(|| invalid("app data directory has no existing root"))?;
    let suffix = data
        .strip_prefix(existing)
        .map_err(|_| invalid("invalid app data directory"))?;
    let physical = fs::canonicalize(existing)
        .map_err(storage_error)?
        .join(suffix);
    if physical.starts_with(workspace) || workspace.starts_with(&physical) {
        return Err(invalid(
            "artifact storage must be separate from the workspace",
        ));
    }
    // Open the original spelling with no-follow semantics. A link planted
    // during validation must not become a trusted physical destination.
    Ok((existing.to_owned(), suffix.to_owned()))
}

struct Session {
    directory: Directory,
    workspace: String,
    id: Uuid,
}

impl Session {
    fn open(store: &ArtifactStore, id: Uuid, create: bool) -> Result<Option<Self>, ToolError> {
        if id.is_nil() {
            return Err(invalid("a session is required for artifact storage"));
        }
        let workspace = store.workspace.as_ref().map_err(Clone::clone)?;
        let (anchor, suffix) = locate(&store.data_dir, workspace)?;
        if !create && !suffix.as_os_str().is_empty() {
            return Ok(None);
        }
        let workspace = blake3::hash(workspace.as_os_str().as_encoded_bytes())
            .to_hex()
            .to_string();
        let mut directory = Directory::open(&anchor).map_err(storage_error)?;
        for part in suffix
            .iter()
            .chain([std::ffi::OsStr::new("artifacts"), workspace.as_ref()])
        {
            directory = match directory.child(part, create, true) {
                Ok(child) => child,
                Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
                    return Ok(None)
                }
                Err(error) => return Err(storage_error(error)),
            };
        }
        Ok(Some(Self {
            directory,
            workspace,
            id,
        }))
    }

    fn archive(&self) -> Result<Archive, ToolError> {
        let file = match self
            .directory
            .file(&format!("{}.json", self.id), Access::Read)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Archive::new(&self.workspace, self.id))
            }
            Err(error) => return Err(storage_error(error)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_SESSION_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(storage_error)?;
        if bytes.len() > MAX_SESSION_BYTES {
            return Err(invalid("artifact archive exceeds 8 MiB"));
        }
        Archive::decode(&bytes, &self.workspace, self.id)
    }

    fn lock(&self, cancel: &CancellationToken) -> Result<File, ToolError> {
        let lock = self
            .directory
            .file(&format!("{}.lock", self.id), Access::Lock)
            .map_err(storage_error)?;
        let start = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(TryLockError::Error(error)) => return Err(storage_error(error)),
                Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(3) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(ToolError::Timeout("artifact storage is busy".into()))
                }
            }
        }
    }

    fn commit(&self, bytes: &[u8], cancel: &CancellationToken) -> Result<(), ToolError> {
        let temporary = format!(".{}.tmp", Uuid::new_v4());
        let mut file = self
            .directory
            .file(&temporary, Access::New)
            .map_err(storage_error)?;
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written.map_err(storage_error).and_then(|()| {
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            self.directory
                .replace(&temporary, &format!("{}.json", self.id))
                .map_err(storage_error)
        });
        if result.is_err() {
            self.directory.discard(&temporary);
        }
        result
    }
}

pub(super) fn load(store: &ArtifactStore, session_id: Uuid) -> Result<Option<Archive>, ToolError> {
    Session::open(store, session_id, false)?
        .map(|session| session.archive())
        .transpose()
}

pub(super) fn save(
    store: &ArtifactStore,
    ctx: &ToolContext,
    target: &str,
    change: Revision,
    redactor: &Redactor,
) -> Result<ArtifactInfo, ToolError> {
    let cancel = &ctx.cancel;
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let session = Session::open(
        store,
        ctx.session_id,
        matches!(change.change, Change::Create),
    )?
    .ok_or_else(|| ToolError::NotFound("artifact".into()))?;
    let _guard = session.lock(cancel)?;
    let mut archive = session.archive()?;
    if matches!(change.change, Change::Update { .. }) {
        let previous = archive.read(&change.id, None, redactor)?;
        // Replacing a file map may remove paths absent from the new version.
        for action in [PermissionAction::Read, PermissionAction::Edit] {
            check_names(ctx, target, previous.files.keys(), action)?;
        }
    }
    let info = archive.append(change, redactor)?;
    let data = archive.encode()?;
    session.commit(&data, cancel)?;
    Ok(info)
}
