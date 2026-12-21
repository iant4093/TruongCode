//! File identity used at download and worktree ownership boundaries.
use std::path::Path;

/// Checkouts always require a birth time. On Linux a download may use
/// device and inode alone when the filesystem lacks birth times.
/// Never substitute mtime, which changes during ordinary use.
pub(crate) fn stamp(path: &Path, directory: bool, linux_birth_fallback: bool) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if meta.file_type().is_symlink() || !(meta.is_dir() || !directory && meta.is_file()) {
        return None;
    }
    let created = match meta.created() {
        Ok(time) => time.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos(),
        Err(_) if linux_birth_fallback && cfg!(target_os = "linux") => 0,
        Err(_) => return None,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}:{created}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES,
        };
        // A new directory can inherit its predecessor's timestamp on NTFS.
        // Include the volume and file index, and never follow a reparse point.
        let handle = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: this call borrows a live handle and writable output storage.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return None;
        }
        // SAFETY: the successful call initialized the record.
        let info = unsafe { info.assume_init() };
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        if index == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != meta.is_dir()
        {
            return None;
        }
        Some(format!("{}:{index}:{created}", info.dwVolumeSerialNumber))
    }
    #[cfg(not(any(windows, unix)))]
    {
        Some(created.to_string())
    }
}
