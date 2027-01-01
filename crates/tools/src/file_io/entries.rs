//! Keep a directory handle alive from before enumeration until disclosure.
//! Windows pins the ancestor chain against replacement. On macOS and Linux,
//! read from the open descriptor itself, even if a parent gets renamed.
use super::Directory;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;

pub(crate) struct Listing<'a> {
    handle: Directory,
    path: &'a Path,
    before: fs::Metadata,
}

impl<'a> Listing<'a> {
    pub(crate) fn open(path: &'a Path) -> io::Result<Self> {
        let handle = Directory::open(path)?;
        #[cfg(unix)]
        let before = handle.descriptor().metadata()?;
        #[cfg(windows)]
        let before = fs::symlink_metadata(handle.path())?;
        if !before.is_dir() || super::linked(&before) {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(Self {
            handle,
            path,
            before,
        })
    }

    /// Remember a reviewed folder across prompts without keeping a
    /// directory handle open while another application rebuilds it.
    pub(crate) fn copy_identity(&self) -> io::Result<(u64, u64)> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok((self.before.dev(), self.before.ino()))
        }
        #[cfg(windows)]
        super::metadata_identity(self.handle.path())
    }

    pub(crate) fn current(&self) -> bool {
        // Windows has held every path component without delete sharing
        // throughout this read. Unix must also rule out a replacement.
        let Ok(now) = Self::open(self.path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if self.before.dev() != now.before.dev()
                || self.before.ino() != now.before.ino()
                || self.before.ctime() != now.before.ctime()
                || self.before.ctime_nsec() != now.before.ctime_nsec()
            {
                return false;
            }
        }
        self.before
            .modified()
            .is_ok_and(|before| now.before.modified().is_ok_and(|after| before == after))
    }

    pub(crate) fn entries(
        &self,
    ) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + '_> {
        self.enumerate(false)
    }

    /// A replacement snapshot must not silently drop a link or special
    /// file. Keep ordinary directory browsing on its existing filtered view.
    pub(crate) fn entries_for_copy(
        &self,
    ) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + '_> {
        self.enumerate(true)
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    fn enumerate(
        &self,
        strict: bool,
    ) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + '_> {
        descriptor::entries(self.handle.descriptor(), strict)
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    fn enumerate(
        &self,
        strict: bool,
    ) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + '_> {
        #[cfg(windows)]
        let path = self.handle.path();
        #[cfg(unix)]
        let path = self.path;
        Ok(fs::read_dir(path)?.filter_map(move |item| {
            let entry = match item {
                Ok(entry) => entry,
                Err(e) => return Some(Err(e)),
            };
            // DirEntry::metadata never follows a link. Reject all Windows
            // reparse points, including junctions reported as directories.
            let info = match entry.metadata() {
                Ok(info) => info,
                Err(e) => return Some(Err(e)),
            };
            if super::linked(&info) || (!info.is_dir() && !info.is_file()) {
                return strict.then(|| Err(io::ErrorKind::InvalidData.into()));
            }
            Some(Ok((entry.file_name(), info.is_dir())))
        }))
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
mod descriptor {
    use std::ffi::OsStr;
    use std::ffi::{CStr, OsString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, IntoRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::ptr::NonNull;

    struct Stream(NonNull<libc::DIR>);
    impl Drop for Stream {
        fn drop(&mut self) {
            // SAFETY: this stream owns the pointer returned by fdopendir
            // and is the only place that closes it and its descriptor.
            unsafe {
                libc::closedir(self.0.as_ptr());
            }
        }
    }

    pub(super) fn entries(
        dir: &File,
        strict: bool,
    ) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + '_> {
        let duplicate = dir.try_clone()?;
        // SAFETY: duplicate owns a live directory descriptor. On success
        // ownership passes to the stream, on failure File closes it.
        let opened = unsafe { libc::fdopendir(duplicate.as_raw_fd()) };
        let stream = Stream(NonNull::new(opened).ok_or_else(io::Error::last_os_error)?);
        let _ = duplicate.into_raw_fd();
        let mut finished = false;
        Ok(std::iter::from_fn(move || {
            if finished {
                return None;
            }
            let next = stream.next_entry(strict).transpose();
            finished = !matches!(next, Some(Ok(_)));
            next
        }))
    }

    impl Stream {
        fn next_entry(&self, strict: bool) -> io::Result<Option<(OsString, bool)>> {
            loop {
                // SAFETY: readdir is only called by this local, single-reader
                // iterator. Reset thread-local errno to distinguish EOF from
                // an I/O error. No reference to a returned entry escapes.
                let entry = unsafe {
                    #[cfg(target_vendor = "apple")]
                    let errno = libc::__error();
                    #[cfg(target_os = "linux")]
                    let errno = libc::__errno_location();
                    *errno = 0;
                    let record = libc::readdir(self.0.as_ptr());
                    if record.is_null() {
                        return if *errno == 0 {
                            Ok(None)
                        } else {
                            Err(io::Error::from_raw_os_error(*errno))
                        };
                    }
                    record
                };
                // SAFETY: POSIX supplies a NUL-terminated d_name valid
                // until the next call. Use its address, as the record
                // may be shorter than the platform dirent definition.
                let name = unsafe { CStr::from_ptr(std::ptr::addr_of!((*entry).d_name).cast()) };
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                // SAFETY: both the stream and its entry remain live.
                let kind = unsafe { (*entry).d_type };
                let is_dir = match kind {
                    libc::DT_REG => false,
                    libc::DT_DIR => true,
                    libc::DT_UNKNOWN => {
                        let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
                        // SAFETY: use the same open directory for filesystems
                        // without d_type. fstatat writes info only on success.
                        let result = unsafe {
                            libc::fstatat(
                                libc::dirfd(self.0.as_ptr()),
                                name.as_ptr(),
                                info.as_mut_ptr(),
                                libc::AT_SYMLINK_NOFOLLOW,
                            )
                        };
                        if result < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        // SAFETY: fstatat initialized the complete stat.
                        match unsafe { info.assume_init() }.st_mode & libc::S_IFMT {
                            libc::S_IFREG => false,
                            libc::S_IFDIR => true,
                            _ if strict => return Err(io::ErrorKind::InvalidData.into()),
                            _ => continue,
                        }
                    }
                    _ if strict => return Err(io::ErrorKind::InvalidData.into()),
                    _ => continue,
                };
                return Ok(Some((
                    OsStr::from_bytes(name.to_bytes()).to_owned(),
                    is_dir,
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    #[test]
    fn directory_stream_reads_only_the_open_handle_after_an_ancestor_swap() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("inside");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("safe"), "").unwrap();
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("not-in-the-workspace"), "").unwrap();
        let canonical = fs::canonicalize(&directory).unwrap();
        let listing = Listing::open(&canonical).unwrap();
        fs::rename(&directory, root.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(other.path(), &directory).unwrap();
        let rows = listing
            .entries()
            .unwrap()
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows, vec![(OsString::from("safe"), false)]);
        assert!(!listing.current());
        assert!(Listing::open(&canonical).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn directory_listing_pins_parents_until_the_page_is_released() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("parent");
        let path = root.join("child");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("file"), "text").unwrap();
        let canonical = fs::canonicalize(&path).unwrap();
        let listing = Listing::open(&canonical).unwrap();
        let moved = temp.path().join("moved");
        assert!(fs::rename(&root, &moved).is_err());
        let rows = listing
            .entries()
            .unwrap()
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows, vec![(OsString::from("file"), false)]);
        assert!(listing.current());
        drop(listing);
        fs::rename(&root, &moved).unwrap();
    }
}
