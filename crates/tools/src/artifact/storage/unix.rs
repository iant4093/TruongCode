//! Session archive access, replacement and private scratch cleanup.
use super::Access;
use crate::file_io::{component, identity, Directory};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

impl Directory {
    pub(super) fn file(&self, name: &str, access: Access) -> io::Result<File> {
        let flags = match access {
            Access::Read => libc::O_RDONLY,
            Access::Lock => libc::O_RDWR | libc::O_CREAT,
            Access::New => libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        };
        let file = self.open_at(&component(name.as_ref())?, flags, true)?;
        identity(&file)?;
        Ok(file)
    }

    pub(super) fn replace(&self, temporary: &str, target: &str) -> io::Result<()> {
        let from = component(temporary.as_ref())?;
        let to = component(target.as_ref())?;
        let fd = self.descriptor().as_raw_fd();
        // SAFETY: both names and the parent directory remain live.
        if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = self.descriptor().sync_all();
        Ok(())
    }

    pub(super) fn discard(&self, temporary: &str) {
        if let Ok(name) = component(temporary.as_ref()) {
            // SAFETY: only the newly created temporary file name is passed.
            unsafe { libc::unlinkat(self.descriptor().as_raw_fd(), name.as_ptr(), 0) };
        }
    }
}
