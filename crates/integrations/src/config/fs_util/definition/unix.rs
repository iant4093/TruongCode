//! Keep all lookups relative to the open parent, including publication and
//! cleanup after errors. No stage needs to follow a replacement symlink.
use super::invalid;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

pub(super) struct Directory(File);

fn component(name: &OsStr) -> io::Result<CString> {
    if Path::new(name).file_name() != Some(name) {
        return Err(invalid());
    }
    CString::new(name.as_bytes()).map_err(|_| invalid())
}

fn checked(status: libc::c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Directory {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        let mut parts = root.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(invalid());
        }
        let mut dir = Self(File::open("/")?);
        for part in parts {
            dir = dir.child(part.as_os_str(), false)?;
        }
        Ok(dir)
    }

    fn open_at(&self, name: &CString, flags: libc::c_int) -> io::Result<File> {
        // SAFETY: one valid C component and one live directory handle. Pass
        // the promoted creation mode even when the operation is read-only.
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
        // SAFETY: openat created a new descriptor. It transfers exactly once.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn child(self, name: &OsStr, create: bool) -> io::Result<Self> {
        let leaf = component(name)?;
        if create {
            // SAFETY: single validated component below a live directory.
            let status = unsafe { libc::mkdirat(self.0.as_raw_fd(), leaf.as_ptr(), 0o700) };
            if let Err(error) = checked(status) {
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
        self.open_at(&leaf, libc::O_RDONLY | libc::O_DIRECTORY)
            .map(Self)
    }

    pub(super) fn file(&self, name: &OsStr, create: bool) -> io::Result<File> {
        let flags = if create {
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY
        };
        self.open_at(&component(name)?, flags)
    }

    pub(super) fn identity(file: &File) -> io::Result<(u64, u64)> {
        let meta = file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    pub(super) fn id(&self) -> io::Result<(u64, u64)> {
        Self::identity(&self.0)
    }

    pub(super) fn same(&self, other: &Self) -> io::Result<bool> {
        Ok(self.id()? == other.id()?)
    }

    pub(super) fn commit(&self, temp: &OsStr, target: &OsStr, replace: bool) -> io::Result<()> {
        let from = component(temp)?;
        let to = component(target)?;
        let dir = self.0.as_raw_fd();
        if replace {
            // SAFETY: both components are valid and live under this descriptor.
            return checked(unsafe { libc::renameat(dir, from.as_ptr(), dir, to.as_ptr()) });
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: same live directory and validated components, no clobber.
            checked(unsafe {
                libc::renameatx_np(dir, from.as_ptr(), dir, to.as_ptr(), libc::RENAME_EXCL)
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            // linkat is exclusive. Never fall back to replacing a new file.
            // SAFETY: both names and the shared directory are live.
            checked(unsafe { libc::linkat(dir, from.as_ptr(), dir, to.as_ptr(), 0) })?;
            // Publication succeeded. A cleanup error must not invite a replay.
            let _ = self.remove(temp, false);
            Ok(())
        }
    }

    pub(super) fn remove(&self, name: &OsStr, directory: bool) -> io::Result<()> {
        let leaf = component(name)?;
        let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
        // SAFETY: the name and descriptor live for this one nonrecursive call.
        checked(unsafe { libc::unlinkat(self.0.as_raw_fd(), leaf.as_ptr(), flags) })
    }
}
