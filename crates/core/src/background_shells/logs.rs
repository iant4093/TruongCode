//! Synchronize creation with removal of the last log in a session. A file
//! placed at the same path later is not owned by the old shell.
use super::{shell_log_path, RetainedLog, ShellEntry};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

#[derive(Debug)]
pub(super) struct Location {
    path: PathBuf,
    identity: Option<(u64, u64)>,
}

// Fixed stripes avoid a permanent directory table. Hold a lock only
// through opening or unlinking, never while reading or writing output.
fn guard(entry: &ShellEntry) -> MutexGuard<'static, ()> {
    static DIRS: [Mutex<()>; 32] = [const { Mutex::new(()) }; 32];
    let slot = entry.session_id().as_u128() as usize % DIRS.len();
    DIRS[slot].lock().unwrap_or_else(|p| p.into_inner())
}

fn ordinary(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && ordinary(&m))
}

fn prepare(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    if !directory(path) {
        return Err(io::Error::other(
            "Expected a private shell output directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: info is writable and the borrowed file handle remains valid.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(not(any(unix, windows)))]
fn identity(_: &File) -> io::Result<(u64, u64)> {
    Err(io::Error::other("Log identity unavailable"))
}

fn current(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || !ordinary(&meta) {
        return None;
    }
    identity(&File::open(path).ok()?).ok()
}

impl ShellEntry {
    /// Record an existing log for this shell (first call wins). A display
    /// path alone never authorizes deletion of a file that appears later.
    pub fn set_log_path(&self, path: PathBuf) {
        let _dir = guard(self);
        self.log_path.get_or_init(|| Location {
            identity: current(&path),
            path,
        });
    }

    /// The original display path remains available after eviction.
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.get().map(|l| l.path.as_path())
    }

    /// Create and register an exclusive private log. Callers may supply
    /// extra OS-specific open flags. A late handoff after shutdown cannot
    /// create a log for a job whose output has already been retired.
    pub fn create_log(&self, root: &Path, mut options: OpenOptions) -> io::Result<File> {
        let path = shell_log_path(root, self.session_id(), self.id())
            .ok_or_else(|| io::Error::other("Invalid shell id"))?;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing session directory"))?;
        let _dir = guard(self);
        if self.log_path.get().is_some()
            || !matches!(
                *self.retained_log.lock().unwrap_or_else(|p| p.into_inner()),
                RetainedLog::Pending
            )
        {
            return Err(io::Error::other("Shell output already opened or closed"));
        }
        prepare(root)?;
        prepare(dir)?;
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let opened = options.open(&path);
        let file = match opened {
            Ok(file) => file,
            Err(error) => {
                let _ = fs::remove_dir(dir);
                return Err(error);
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        let id = identity(&file).ok();
        let _ = self.log_path.set(Location { path, identity: id });
        Ok(file)
    }

    /// Close the retained handle and remove only this shell's private
    /// file and its now-empty directory. Safe for registration failures.
    pub fn discard_log(&self) {
        let _dir = guard(self);
        let retained = {
            let mut slot = self.retained_log.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::replace(&mut *slot, RetainedLog::Closed)
        };
        if matches!(retained, RetainedLog::Closed) {
            return;
        }
        let Some(location) = self.log_path.get() else {
            return;
        };
        let path = &location.path;
        let Some(dir) = path.parent() else { return };
        let Some(root) = dir.parent() else { return };
        if !directory(root)
            || !directory(dir)
            || shell_log_path(root, self.session_id(), self.id()).as_ref() != Some(path)
            || location.identity.is_none()
            || current(path) != location.identity
        {
            return;
        }
        drop(retained);
        if fs::remove_file(path).is_ok() {
            let _ = fs::remove_dir(dir);
        }
    }
}
