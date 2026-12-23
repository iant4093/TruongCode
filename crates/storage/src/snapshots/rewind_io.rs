//! File operations for a rewind. Hold the parent in place through the
//! operation and never replace an unexpected destination.
use std::{fs::File, io, path::Path};

pub(super) use platform::Directory;

// A fresh directory at an old path must not inherit the previous checkout's
// rewind. The same identity also distinguishes a replaced target with the
// same size and timestamp during compensation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity(u64, u64);
impl Identity {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            Ok(Self(m.dev(), m.ino()))
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
            };
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: a live file and a writable output structure of the expected size.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(
                info.dwVolumeSerialNumber.into(),
                u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
            ))
        }
        #[cfg(not(any(windows, unix)))]
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        ffi::{CString, OsStr},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        },
    };

    pub(in crate::snapshots) struct Directory(File);
    const FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

    fn component(name: &OsStr) -> io::Result<CString> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(CString::new(bytes)?)
    }

    impl Directory {
        pub(in crate::snapshots) fn at(path: &Path) -> io::Result<Self> {
            let mut here = Self(
                File::options()
                    .read(true)
                    .custom_flags(FLAGS | libc::O_DIRECTORY)
                    .open("/")?,
            );
            let relative = path
                .strip_prefix("/")
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            for name in relative {
                here = Self(here.open(name, libc::O_DIRECTORY | libc::O_RDONLY)?);
            }
            Ok(here)
        }

        pub(in crate::snapshots) fn identity(&self) -> io::Result<Identity> {
            Identity::of(&self.0)
        }
        /// Identify the link itself relative to the pinned parent. No open
        /// of the referent is needed, including for dangling links.
        pub(in crate::snapshots) fn link_identity(&self, name: &str) -> io::Result<Identity> {
            let name = component(name.as_ref())?;
            let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: the parent, component and writable stat buffer are live.
            if unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    info.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fstatat succeeded and initialized the buffer.
            let info = unsafe { info.assume_init() };
            if info.st_mode & libc::S_IFMT != libc::S_IFLNK {
                return Err(io::ErrorKind::InvalidData.into());
            }
            fn identity(
                device: impl TryInto<u64>,
                inode: impl TryInto<u64>,
            ) -> io::Result<Identity> {
                Ok(Identity(
                    device.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
                    inode.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
                ))
            }
            identity(info.st_dev, info.st_ino)
        }
        fn open(&self, name: &OsStr, flags: i32) -> io::Result<File> {
            let name = component(name)?;
            // SAFETY: the parent descriptor and the single NUL-terminated
            // component are live. The mode applies only for O_CREAT.
            let fd = unsafe {
                libc::openat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    FLAGS | flags,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: openat returned a fresh descriptor owned by this call.
            Ok(unsafe { File::from_raw_fd(fd) })
        }

        pub(in crate::snapshots) fn file(&self, name: &str, create: bool) -> io::Result<File> {
            self.open(
                name.as_ref(),
                if create {
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL
                } else {
                    libc::O_RDONLY
                },
            )
        }

        pub(in crate::snapshots) fn mkdir(&self, name: &str) -> io::Result<()> {
            let name = component(name.as_ref())?;
            // SAFETY: a single checked component and its live directory descriptor.
            if unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(in crate::snapshots) fn remove(&self, name: &str, dir: bool) -> io::Result<()> {
            let name = component(name.as_ref())?;
            let flags = if dir { libc::AT_REMOVEDIR } else { 0 };
            // SAFETY: unlinkat uses the live parent descriptor and never follows the leaf.
            if unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), flags) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(in crate::snapshots) fn move_new(
            &self,
            from: &str,
            dest: &Self,
            to: &str,
        ) -> io::Result<()> {
            let source = self.0.as_raw_fd();
            let target = dest.0.as_raw_fd();
            let old = component(from.as_ref())?;
            let new = component(to.as_ref())?;
            // SAFETY: all names are single components relative to the held
            // directory descriptors. The move may never replace a raced file.
            #[cfg(target_os = "macos")]
            let status = unsafe {
                libc::renameatx_np(
                    source,
                    old.as_ptr(),
                    target,
                    new.as_ptr(),
                    libc::RENAME_EXCL,
                )
            };
            #[cfg(target_os = "linux")]
            let status = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    source,
                    old.as_ptr(),
                    target,
                    new.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let status = unsafe { libc::linkat(source, old.as_ptr(), target, new.as_ptr(), 0) };
            if status != 0 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            if let Err(error) = self.remove(from, false) {
                let _ = dest.remove(to, false);
                return Err(error);
            }
            Ok(())
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use super::*;
    use std::{fs, path::PathBuf};

    pub(in crate::snapshots) struct Directory {
        path: PathBuf,
        #[cfg(windows)]
        _pins: Vec<File>,
    }

    impl Directory {
        pub(in crate::snapshots) fn identity(&self) -> io::Result<Identity> {
            #[cfg(windows)]
            return Identity::of(self._pins.last().ok_or(io::ErrorKind::PermissionDenied)?);
            #[cfg(not(windows))]
            Err(io::ErrorKind::Unsupported.into())
        }
        #[cfg(windows)]
        pub(in crate::snapshots) fn at(path: &Path) -> io::Result<Self> {
            // Deny delete sharing all the way down from a local drive root.
            let root = path.ancestors().last().ok_or(io::ErrorKind::InvalidInput)?;
            let pins = crate::guarded_file::pin_local_parent(
                root,
                path.strip_prefix(root)
                    .map_err(|_| io::ErrorKind::InvalidInput)?
                    .join("leaf")
                    .as_path(),
            )
            .ok_or(io::ErrorKind::PermissionDenied)?;
            Ok(Self {
                path: path.to_owned(),
                _pins: pins,
            })
        }
        #[cfg(not(windows))]
        pub(in crate::snapshots) fn at(_: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }

        #[cfg(windows)]
        pub(in crate::snapshots) fn link_identity(&self, name: &str) -> io::Result<Identity> {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            };
            let link = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            let meta = link.metadata()?;
            if !meta.file_type().is_symlink()
                || meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Identity::of(&link)
        }
        #[cfg(not(windows))]
        pub(in crate::snapshots) fn link_identity(&self, _name: &str) -> io::Result<Identity> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub(in crate::snapshots) fn file(&self, name: &str, create: bool) -> io::Result<File> {
            let mut options = File::options();
            #[cfg(windows)]
            {
                use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
                };
                options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
                let file = options
                    .read(!create)
                    .write(create)
                    .create_new(create)
                    .open(self.path.join(name))?;
                if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(file)
            }
            #[cfg(not(windows))]
            options
                .read(!create)
                .write(create)
                .create_new(create)
                .open(self.path.join(name))
        }

        pub(in crate::snapshots) fn mkdir(&self, name: &str) -> io::Result<()> {
            fs::create_dir(self.path.join(name))
        }
        pub(in crate::snapshots) fn remove(&self, name: &str, dir: bool) -> io::Result<()> {
            if dir {
                fs::remove_dir(self.path.join(name))
            } else {
                fs::remove_file(self.path.join(name))
            }
        }
        pub(in crate::snapshots) fn move_new(
            &self,
            from: &str,
            dest: &Self,
            to: &str,
        ) -> io::Result<()> {
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
                let wide = |path: PathBuf| {
                    path.as_os_str()
                        .encode_wide()
                        .chain([0])
                        .collect::<Vec<u16>>()
                };
                let old = wide(self.path.join(from));
                let new = wide(dest.path.join(to));
                // SAFETY: both buffers describe live, NUL-terminated paths.
                // Zero flags prohibit replacement and cross-volume copying.
                if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            }
            #[cfg(not(windows))]
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}
