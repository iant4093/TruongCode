//! Resolve each component against an open directory. Neither a symlink
//! substitution nor a parent rename can redirect a later write.

use super::{Access, Identity};
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

pub(crate) struct Directory(File);

pub(crate) fn component(value: &OsStr) -> io::Result<CString> {
    if value.is_empty() || value == "." || value == ".." || value.as_bytes().contains(&b'/') {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    CString::new(value.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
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

    pub(crate) fn open_at(
        &self,
        name: &CString,
        flags: libc::c_int,
        private: bool,
    ) -> io::Result<File> {
        // SAFETY: the parent descriptor and NUL-terminated component stay
        // live for the call. The returned descriptor is uniquely owned.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                (if private { 0o600 } else { 0o666 }) as libc::c_int,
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

    pub(crate) fn child(self, name: &OsStr, create: bool, private: bool) -> io::Result<Self> {
        let name = component(name)?;
        if create {
            // SAFETY: valid directory descriptor and a single live component.
            if unsafe {
                libc::mkdirat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    if private { 0o700 } else { 0o777 },
                )
            } != 0
            {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
        self.open_at(&name, libc::O_RDONLY | libc::O_DIRECTORY, private)
            .map(Self)
    }

    pub(crate) fn descriptor(&self) -> &File {
        &self.0
    }

    pub(super) fn workspace_file(&self, name: &OsStr, access: Access) -> io::Result<File> {
        let flags = match access {
            Access::Read | Access::Remove => libc::O_RDONLY,
            Access::Edit => libc::O_RDWR,
            Access::Create { .. } => libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
        };
        // A move destination or a recreated original is initially private.
        // Do not require user ownership for existing workspace files.
        self.open_at(
            &component(name)?,
            flags,
            matches!(access, Access::Create { private: true }),
        )
    }

    pub(super) fn remove(&self, name: &OsStr, opened: &File) -> io::Result<()> {
        // The verified source is pinned. Recheck the directory entry just
        // before unlinkat, which never follows a substituted symlink.
        let current = self.workspace_file(name, Access::Read)?;
        if identity(&current)? != identity(opened)? {
            return Err(super::changed());
        }

        let name = component(name)?;
        // SAFETY: directory and NUL-terminated single component remain live.
        if unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(crate) fn identity(file: &File) -> io::Result<Identity> {
    regular_identity(file, true)
}

pub(super) fn regular_identity(file: &File, single_link: bool) -> io::Result<Identity> {
    let meta = file.metadata()?;
    if !meta.is_file() || (single_link && meta.nlink() != 1) {
        return Err(super::invalid_target());
    }
    Ok(Identity {
        volume: meta.dev(),
        index: meta.ino(),
        mode: meta.mode(),
    })
}
