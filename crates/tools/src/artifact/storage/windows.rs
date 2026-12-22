//! Session archive access, replacement and private scratch cleanup.
use super::Access;
use crate::file_io::{identity, Directory};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

impl Directory {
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
        let file = options.open(self.path().join(name))?;
        identity(&file)?;
        Ok(file)
    }

    pub(super) fn replace(&self, temporary: &str, target: &str) -> io::Result<()> {
        fs::rename(self.path().join(temporary), self.path().join(target))
    }

    pub(super) fn discard(&self, temporary: &str) {
        let _ = fs::remove_file(self.path().join(temporary));
    }
}
