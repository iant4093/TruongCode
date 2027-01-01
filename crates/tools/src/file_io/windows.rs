//! Hold directory handles without delete sharing while using child paths.
//! Reject reparse points, including junctions, and never edit a hard link.

use super::{linked, Access, Identity};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    FileBasicInfo, FileDispositionInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_BASIC_INFO,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(crate) struct Directory {
    path: PathBuf,
    handles: Vec<File>,
}

fn pin(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = handle.metadata()?;
    // Like openat(O_DIRECTORY), distinguish a regular file in the
    // ancestor chain from an unsafe target. A child below that file is
    // absent during preview, but creation must still fail and roll back.
    if linked(&metadata) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    if metadata.is_file() {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    if !metadata.is_dir() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(handle)
}

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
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

    pub(crate) fn child(mut self, name: &OsStr, create: bool, _private: bool) -> io::Result<Self> {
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

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn workspace_file(&self, name: &OsStr, access: Access) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        match access {
            Access::Read => options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
            Access::Remove => options
                .access_mode(FILE_GENERIC_READ | DELETE)
                .share_mode(FILE_SHARE_READ),
            Access::Edit => options.write(true).share_mode(FILE_SHARE_READ),
            Access::Create { .. } => options
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ),
        };
        options.open(self.path.join(name))
    }

    pub(super) fn remove(&self, _name: &OsStr, opened: &File) -> io::Result<()> {
        // Delete the same file whose contents and identity were verified.
        // It was opened with DELETE access and without delete sharing.
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: the live handle and initialized structure remain valid
        // for this synchronous request, with the exact byte size supplied.
        if unsafe {
            SetFileInformationByHandle(
                opened.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&disposition).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(crate) fn identity(file: &File) -> io::Result<Identity> {
    regular_identity(file, true)
}

fn handle_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: file owns a valid handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call initialized the complete record.
    Ok(unsafe { info.assume_init() })
}

fn volume_index(info: &BY_HANDLE_FILE_INFORMATION) -> (u64, u64) {
    (
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    )
}

/// Request attributes only. Do not follow the leaf or prevent edits and
/// moves during a queued search or permission prompt.
fn metadata_handle(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if linked(&file.metadata()?) {
        return Err(super::invalid_target());
    }
    Ok(file)
}

pub(crate) fn metadata_identity(path: &Path) -> io::Result<(u64, u64)> {
    let file = metadata_handle(path)?;
    Ok(volume_index(&handle_info(&file)?))
}

/// LastWriteTime can be restored after an edit. Read the change time and
/// file identity from one attributes-only handle.
pub(crate) fn instruction_stamp(path: &Path) -> io::Result<(u64, u64, i64)> {
    let file = metadata_handle(path)?;
    let (volume, index) = volume_index(&handle_info(&file)?);
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the live file owns the handle. FileBasicInfo writes exactly
    // one FILE_BASIC_INFO into this correctly sized and aligned buffer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((volume, index, info.ChangeTime))
}

pub(super) fn regular_identity(file: &File, single_link: bool) -> io::Result<Identity> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || linked(&metadata) {
        return Err(super::invalid_target());
    }
    let info = handle_info(file)?;
    if single_link && info.nNumberOfLinks != 1 {
        return Err(super::invalid_target());
    }
    let (volume, index) = volume_index(&info);
    Ok(Identity {
        volume,
        index,
        mode: u32::from(metadata.permissions().readonly()),
    })
}
