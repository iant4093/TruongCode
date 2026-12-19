//! Hold directory handles without delete sharing while using child paths.
//! Reject every reparse point, including junctions, and hard-linked files.

use super::{linked, Access};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(super) struct Directory {
    path: PathBuf,
    handles: Vec<File>,
}

fn pin(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || linked(&metadata) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(handle)
}

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let mut handles = Vec::new();
        let parents: Vec<_> = path.ancestors().collect();
        for parent in parents
            .into_iter()
            .rev()
            .filter(|path| path.file_name().is_some())
        {
            handles.push(pin(parent)?);
        }
        Ok(Self {
            path: path.to_owned(),
            handles,
        })
    }

    pub(super) fn child(mut self, name: &OsStr, create: bool, _private: bool) -> io::Result<Self> {
        self.path.push(name);
        if create {
            match fs::create_dir(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        self.handles.push(pin(&self.path)?);
        Ok(self)
    }

    pub(super) fn file(&self, name: &str, access: Access) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        match access {
            Access::Read => options.read(true),
            Access::Lock => options
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
            Access::New => options.write(true).create_new(true).share_mode(0),
        };
        let file = options.open(self.path.join(name))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || linked(&metadata) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: file owns a valid handle and info is writable for the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call initialized the complete record.
        if unsafe { info.assume_init() }.nNumberOfLinks != 1 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(file)
    }

    pub(super) fn replace(&self, temporary: &str, target: &str) -> io::Result<()> {
        fs::rename(self.path.join(temporary), self.path.join(target))
    }

    pub(super) fn discard(&self, temporary: &str) {
        let _ = fs::remove_file(self.path.join(temporary));
    }
}
