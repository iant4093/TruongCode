//! Prevent a parent from being renamed during a scoped operation. Directory
//! reparse points can redirect a child path even when it looks workspace-local.
use super::{invalid, linked};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_WRITE_THROUGH,
};

pub(super) struct Directory {
    path: PathBuf,
    handles: Vec<File>,
}

fn pin(path: &Path) -> io::Result<File> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if linked(&meta) || !meta.is_dir() {
        return Err(invalid());
    }
    Ok(file)
}

#[cfg(test)]
#[test]
fn an_instruction_pin_at_the_drive_root_uses_an_actual_handle() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let root = dir.ancestors().last().unwrap();
    let first = Directory::open(root).unwrap();
    assert!(first.id().is_err());
    let pinned = first.instruction_root().unwrap();
    let current = Directory::open(root).unwrap().instruction_root().unwrap();
    assert_eq!(pinned.id().unwrap(), current.id().unwrap());
    assert!(Directory::open(root).unwrap().id().is_err());
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut text: Vec<_> = path.as_os_str().encode_wide().collect();
    if text.contains(&0) {
        return Err(invalid());
    }
    text.push(0);
    Ok(text)
}

impl Directory {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        let mut handles = Vec::new();
        for part in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if part.file_name().is_some() {
                handles.push(pin(part)?);
            }
        }
        Ok(Self {
            path: root.to_owned(),
            handles,
        })
    }

    fn entry(&self, name: &OsStr) -> io::Result<PathBuf> {
        let raw = name.to_str().ok_or_else(invalid)?;
        if Path::new(name).file_name() != Some(name)
            || raw.contains([':', '/', '\\'])
            || raw.ends_with([' ', '.'])
        {
            return Err(invalid());
        }
        Ok(self.path.join(name))
    }

    pub(super) fn child(mut self, name: &OsStr, create: bool) -> io::Result<Self> {
        self.path = self.entry(name)?;
        if create {
            if let Err(error) = fs::create_dir(&self.path) {
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
        self.handles.push(pin(&self.path)?);
        Ok(self)
    }

    pub(super) fn file(&self, name: &OsStr, create: bool) -> io::Result<File> {
        let file = File::options()
            .read(true)
            .write(create)
            .create_new(create)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.entry(name)?)?;
        if linked(&file.metadata()?) {
            return Err(invalid());
        }
        Ok(file)
    }

    fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the handle throughout the call, and info has the
        // exact platform layout required to hold the synchronous result.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    pub(super) fn single_link(file: &File) -> io::Result<bool> {
        Ok(Self::info(file)?.nNumberOfLinks == 1)
    }

    pub(super) fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
        let info = Self::info(file)?;
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    /// A drive root has no file name. Hold its handle only for the
    /// instruction reader. MCP and history keep their original guards.
    pub(super) fn instruction_root(mut self) -> io::Result<Self> {
        if self.handles.is_empty() && self.path.is_absolute() {
            self.handles.push(pin(&self.path)?);
        }
        Ok(self)
    }

    pub(super) fn id(&self) -> io::Result<(u32, u32, u32)> {
        Self::identity(self.handles.last().ok_or_else(invalid)?)
    }

    pub(super) fn same(&self, other: &Self) -> io::Result<bool> {
        Ok(self.path == other.path && self.id()? == other.id()?)
    }

    pub(super) fn commit(&self, temp: &OsStr, target: &OsStr, replace: bool) -> io::Result<()> {
        let from = self.entry(temp)?;
        let to = self.entry(target)?;
        if replace {
            // A sharing violation must preserve the previous file. Never
            // unlink the destination. The caller can verify both names
            // again before retrying the same atomic operation.
            return fs::rename(from, to);
        }
        let from = wide(&from)?;
        let to = wide(&to)?;
        // SAFETY: the two NUL-terminated paths live through this call. No
        // REPLACE_EXISTING flag, so a concurrent creation wins.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn remove(&self, name: &OsStr, directory: bool) -> io::Result<()> {
        let path = self.entry(name)?;
        if linked(&fs::symlink_metadata(&path)?) {
            return Err(invalid());
        }
        if directory {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }
}
