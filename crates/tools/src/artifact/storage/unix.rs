//! Resolve each component against an open directory. Neither a symlink
//! substitution nor a parent rename can redirect a later write.

use super::Access;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

pub(super) struct Directory(File);

fn component(value: &OsStr) -> io::Result<CString> {
    if value.is_empty() || value == "." || value == ".." || value.as_bytes().contains(&b'/') {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    CString::new(value.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        // These system aliases are the only links accepted by locate().
        // Open their physical paths directly without ever following a link.
        #[cfg(target_os = "macos")]
        let path = if ["/tmp", "/var", "/etc"]
            .iter()
            .any(|root| path.starts_with(root))
        {
            Path::new("/private").join(path.strip_prefix("/").map_err(io::Error::other)?)
        } else {
            path.to_owned()
        };
        let mut directory = Self(File::open("/")?);
        for part in path.components() {
            if let Component::Normal(name) = part {
                directory = directory.child(name, false, false)?;
            }
        }
        Ok(directory)
    }

    fn open_at(&self, name: &CString, flags: libc::c_int, private: bool) -> io::Result<File> {
        // SAFETY: the parent descriptor and NUL-terminated component stay
        // live for the call. The returned descriptor is uniquely owned.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat succeeded and ownership is transferred only once.
        let file = unsafe { File::from_raw_fd(fd) };
        if private {
            let info = file.metadata()?;
            // SAFETY: geteuid takes no pointers and has no preconditions.
            if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
        Ok(file)
    }

    pub(super) fn child(self, name: &OsStr, create: bool, private: bool) -> io::Result<Self> {
        let name = component(name)?;
        if create {
            // SAFETY: valid directory descriptor and a single live component.
            if unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
        self.open_at(&name, libc::O_RDONLY | libc::O_DIRECTORY, private)
            .map(Self)
    }

    pub(super) fn file(&self, name: &str, access: Access) -> io::Result<File> {
        let flags = match access {
            Access::Read => libc::O_RDONLY,
            Access::Lock => libc::O_RDWR | libc::O_CREAT,
            Access::New => libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        };
        let file = self.open_at(&component(name.as_ref())?, flags, true)?;
        let info = file.metadata()?;
        if !info.is_file() || info.nlink() != 1 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(file)
    }

    pub(super) fn replace(&self, temporary: &str, target: &str) -> io::Result<()> {
        let from = component(temporary.as_ref())?;
        let to = component(target.as_ref())?;
        let fd = self.0.as_raw_fd();
        // SAFETY: both names and the parent directory remain live.
        if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = self.0.sync_all();
        Ok(())
    }

    pub(super) fn discard(&self, temporary: &str) {
        if let Ok(name) = component(temporary.as_ref()) {
            // SAFETY: only the newly created temporary file name is passed.
            unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) };
        }
    }
}
