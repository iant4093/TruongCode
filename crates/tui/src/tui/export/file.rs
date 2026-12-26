//! Only three fixed roots are eligible. A chat or pasted string cannot
//! choose a folder or overwrite an existing file. Folder and file identities
//! are checked again for the final write and for copying the resulting path.
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    local_context::file as identity,
    runtime::canonicalize_workspace,
    tui::{app::workspace_host::directory_id, workspace::DirectoryId},
};

use super::{unsafe_character, valid_name, Location, STALE};

const FOLDER: &str = "The export folder is unavailable or contains a link.";
const WRITE: &str = "Could not save in the exports folder. Check free space and permissions.";
const EXISTS: &str = "That file already exists. Choose a new name or press Ctrl+U.";

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Destination {
    data: PathBuf,
    pub(in crate::tui) location: Location,
    identity: DirectoryId,
    folder_id: Option<DirectoryId>,
}

// Retain only the identity of the successful write and its live handle,
// so replacing a path cannot reuse the original file identifier.
#[derive(Clone)]
pub(in crate::tui) struct Saved {
    path: PathBuf,
    file: Arc<fs::File>,
    stamp: identity::Stamp,
}

impl PartialEq for Saved {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.stamp == other.stamp && Arc::ptr_eq(&self.file, &other.file)
    }
}

impl Eq for Saved {}

impl Saved {
    pub(in crate::tui) fn current(
        &self,
        configured: &Path,
        destination: &Destination,
        shown: &Path,
    ) -> bool {
        shown == self.path
            && Destination::capture_in(configured, destination.location).as_ref() == Ok(destination)
            && identity::verify(shown, &self.file, self.stamp).is_ok()
    }
}

fn check_directory(path: &Path) -> Result<(), &'static str> {
    let meta = path.symlink_metadata().map_err(|_| FOLDER)?;
    if !meta.is_dir() {
        return Err(FOLDER);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(FOLDER);
        }
    }
    Ok(())
}

fn conflict(error: ErrorKind) -> &'static str {
    if error == ErrorKind::AlreadyExists {
        EXISTS
    } else {
        WRITE
    }
}

impl Destination {
    pub(in crate::tui) fn capture(configured: &Path) -> Result<Self, &'static str> {
        Self::capture_in(configured, Location::App)
    }

    pub(in crate::tui) fn capture_in(
        configured: &Path,
        location: Location,
    ) -> Result<Self, &'static str> {
        check_directory(configured)?;
        let data = canonicalize_workspace(configured).map_err(|_| FOLDER)?;
        if data
            .to_str()
            .is_none_or(|raw| raw.len() > 1024 || raw.chars().any(unsafe_character))
        {
            return Err(FOLDER);
        }
        let identity = directory_id(&data).map_err(|_| FOLDER)?;
        let folder = data.join(location.folder());
        let folder_id = match folder.symlink_metadata() {
            Ok(_) => {
                check_directory(&folder)?;
                Some(directory_id(&folder).map_err(|_| FOLDER)?)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(_) => return Err(FOLDER),
        };
        Ok(Self {
            data,
            location,
            identity,
            folder_id,
        })
    }

    pub(in crate::tui) fn folder(&self) -> PathBuf {
        self.data.join(self.location.folder())
    }

    pub(in crate::tui) fn unclaimed(&self) -> bool {
        self.folder_id.is_none()
    }

    pub(in crate::tui) fn check(
        &self,
        configured: &Path,
        name: &str,
    ) -> Result<PathBuf, &'static str> {
        let Some((stem, extension)) = name.rsplit_once('.') else {
            return Err(STALE);
        };
        if !matches!(extension, "md" | "txt" | "json")
            || !valid_name(stem)
            || *self != Self::capture_in(configured, self.location)?
        {
            return Err(STALE);
        }
        let path = self.folder().join(name);
        match path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(path),
            Err(_) => Err(WRITE),
            Ok(_) => Err(EXISTS),
        }
    }

    pub(in crate::tui) fn write(
        &mut self,
        configured: &Path,
        name: &str,
        text: &str,
    ) -> Result<Option<Saved>, &'static str> {
        self.check(configured, name)?;
        let folder = self.folder();
        if self.folder_id.is_none() {
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&folder)
            };
            #[cfg(not(unix))]
            let created = fs::create_dir(&folder);
            created.map_err(|_| WRITE)?;
            self.folder_id = Some(directory_id(&folder).map_err(|_| FOLDER)?);
        }
        let target = self.check(configured, name)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".transcript-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o600));
        }
        let mut file = builder.tempfile_in(&folder).map_err(|_| WRITE)?;
        self.check(configured, name)?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| WRITE)?;
        self.check(configured, name)?;
        // Unlike the explicit CLI overwrite command, this must fail even
        // when another writer wins the race after the final metadata check.
        let file = file
            .persist_noclobber(&target)
            .map_err(|e| conflict(e.error.kind()))?;
        // The file is already saved. A failed identity check can withhold
        // the copy shortcut but must never suggest the write failed.
        let stamp = identity::stamp(&target, false).ok().filter(|stamp| {
            stamp.length == text.len() as u64 && identity::verify(&target, &file, *stamp).is_ok()
        });
        Ok(stamp.map(|stamp| Saved {
            path: target,
            file: Arc::new(file),
            stamp,
        }))
    }
}
