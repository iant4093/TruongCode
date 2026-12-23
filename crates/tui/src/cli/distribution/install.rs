//! Replace only the running standalone release. Never walk PATH, uninstall
//! package managers, change shell profiles, or remove directories.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use super::CliError;

pub(super) fn require_release() -> Result<(), CliError> {
    if option_env!("TRUONGCODE_CLI_VERSION").is_none() {
        return Err(CliError::Message("This CLI was built from source. Update or remove it using the original installation method.".into()));
    }
    Ok(())
}

fn invalid_target() -> CliError {
    CliError::Message(
        "The CLI path has changed or is not a regular standalone opencode-rs executable.".into(),
    )
}

fn open_target(path: &Path) -> Result<File, CliError> {
    if path.file_name().and_then(|name| name.to_str())
        != Some(if cfg!(windows) {
            "opencode-rs.exe"
        } else {
            "opencode-rs"
        })
        || !path.is_absolute()
        || !fs::symlink_metadata(path)?.is_file()
    {
        return Err(invalid_target());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid_target());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 || metadata.mode() & 0o6000 != 0 {
            return Err(invalid_target());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid_target());
        }
    }
    Ok(file)
}

fn same_file(original: &File, current: &File) -> Result<(), CliError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (before, after) = (original.metadata()?, current.metadata()?);
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(invalid_target());
        }
    }
    #[cfg(windows)]
    if windows::identity(original)? != windows::identity(current)? {
        return Err(invalid_target());
    }
    Ok(())
}

/// Hold the identity of the executable for the interactive process. A
/// different terminal may already have upgraded this installation. Do
/// not acquire a maintenance lock until this user confirms installation.
pub(super) struct Launch {
    path: PathBuf,
    original: File,
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(windows)]
    retired: std::sync::Mutex<Option<(PathBuf, File)>>,
}

impl Launch {
    pub(super) fn capture(path: PathBuf) -> Result<Self, CliError> {
        let original = open_target(&path)?;
        let meta = original.metadata()?;
        Ok(Self {
            path,
            original,
            size: meta.len(),
            modified: meta.modified()?,
            #[cfg(windows)]
            retired: std::sync::Mutex::new(None),
        })
    }

    fn compare(&self, file: &File) -> Result<(), CliError> {
        same_file(&self.original, file)?;
        let meta = file.metadata()?;
        if meta.len() != self.size || meta.modified()? != self.modified {
            return Err(invalid_target());
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), CliError> {
        self.compare(&open_target(&self.path)?)
    }

    pub(super) fn lock(&self) -> Result<Installed<'_>, CliError> {
        let selected = Installed::lock(&self.path)?;
        self.compare(&selected.original)?;
        #[cfg(windows)]
        let selected = Installed {
            interactive: Some(self),
            ..selected
        };
        Ok(selected)
    }

    // The Windows helper retries for 30 seconds. An interactive CLI may
    // stay open for hours after an upgrade. Retain this particular image
    // until orderly shutdown so cleanup begins only when it can succeed.
    #[cfg(windows)]
    fn retain(&self, path: PathBuf) -> Option<PathBuf> {
        let Ok(pin) = windows::pin_retired(&path) else {
            return Some(path);
        };
        if self.compare(&pin).is_err() {
            return Some(path);
        }
        let Ok(mut slot) = self.retired.lock() else {
            return Some(path);
        };
        if slot.is_some() {
            return Some(path);
        }
        *slot = Some((path, pin));
        None
    }

    #[cfg(windows)]
    pub(super) fn finish(&self) {
        let Some((path, pin)) = self.retired.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        // A directory could have moved. Never remove an unrelated file at
        // the old name. Keep the original handle until validation is done.
        if self.compare(&pin).is_err()
            || !windows::pin_retired(&path).is_ok_and(|file| self.compare(&file).is_ok())
        {
            return;
        }
        drop(pin);
        if windows::cleanup(path).is_some() {
            tracing::warn!("Could not retire the previous CLI image at shutdown");
        }
    }
}

/// Keep the original file handle across download. Concurrent self-updates
/// cannot race to replace a binary that's already changed underneath them.
pub(super) struct Installed<'a> {
    path: &'a Path,
    original: File,
    #[cfg(windows)]
    interactive: Option<&'a Launch>,
}

impl<'a> Installed<'a> {
    pub(super) fn lock(path: &'a Path) -> Result<Self, CliError> {
        let original = open_target(path)?;
        original.try_lock().map_err(|_| {
            CliError::Message("Another process is updating or removing this CLI.".into())
        })?;
        Ok(Self {
            path,
            original,
            #[cfg(windows)]
            interactive: None,
        })
    }

    fn validate(&self) -> Result<(), CliError> {
        same_file(&self.original, &open_target(self.path)?)
    }

    pub(super) fn replace(self, bytes: &[u8]) -> Result<Option<PathBuf>, CliError> {
        let dir = self.path.parent().ok_or_else(invalid_target)?;
        let mut staged = NamedTempFile::new_in(dir)?;
        staged.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = self.original.metadata()?.mode() & 0o755 | 0o500;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
        staged.as_file().sync_all()?;
        let staged = staged.into_temp_path();
        self.validate()?;
        #[cfg(windows)]
        {
            // Windows locks the running image. Rename it out of the way
            // first. Neither installation nor rollback clobbers a new file.
            let retired = windows::retire(self.path)?;
            if let Err(error) = staged.persist_noclobber(self.path) {
                windows::restore(&retired, self.path)?;
                return Err(error.error.into());
            }
            let interactive = self.interactive;
            drop(self);
            Ok(match interactive {
                Some(launch) => launch.retain(retired),
                None => windows::cleanup(retired),
            })
        }
        #[cfg(not(windows))]
        {
            staged.persist(self.path).map_err(|error| error.error)?;
            Ok(None)
        }
    }

    pub(super) fn remove(self) -> Result<Option<PathBuf>, CliError> {
        self.validate()?;
        #[cfg(windows)]
        {
            let retired = windows::retire(self.path)?;
            drop(self);
            Ok(windows::cleanup(retired))
        }
        #[cfg(not(windows))]
        {
            fs::remove_file(self.path)?;
            Ok(None)
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};

    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, MoveFileW, BY_HANDLE_FILE_INFORMATION,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    use super::*;

    pub(super) fn identity(file: &File) -> Result<(u32, u32, u32), CliError> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the borrowed handle lives for this call and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if info.nNumberOfLinks != 1 {
            return Err(invalid_target());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<u16>>()
        };
        let (source, destination) = (wide(from), wide(to));
        // SAFETY: both path buffers are live, NUL-terminated OS paths.
        // MoveFileW fails if the destination exists.
        if unsafe { MoveFileW(source.as_ptr(), destination.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn pin_retired(path: &Path) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    pub(super) fn retire(path: &Path) -> Result<PathBuf, CliError> {
        let backup = path.with_file_name(format!(".opencode-rs-{}.old", uuid::Uuid::new_v4()));
        rename_new(path, &backup)?;
        Ok(backup)
    }

    pub(super) fn restore(backup: &Path, path: &Path) -> Result<(), CliError> {
        rename_new(backup, path).map_err(|_| {
            CliError::Message(format!(
                "Could not restore the CLI. The original executable is safe at {}.",
                backup.display()
            ))
        })
    }

    // A running image can remain locked until this process exits. Start the
    // OS-provided shell without profiles or inherited credentials. The command
    // is constant and receives only the randomly named retired file as data.
    pub(super) fn cleanup(retired: PathBuf) -> Option<PathBuf> {
        if fs::remove_file(&retired).is_ok() {
            return None;
        }
        let mut buffer = [0u16; 32768];
        // SAFETY: the output buffer has exactly the capacity supplied.
        let count =
            unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if count == 0 || count >= buffer.len() {
            return Some(retired);
        }
        let directory = PathBuf::from(OsString::from_wide(&buffer[..count]));
        let Some(root) = directory.parent() else {
            return Some(retired);
        };
        let command = r#"for($i=0;$i -lt 120;$i++) {
          try { [IO.File]::Delete($env:TRUONGCODE_RETIRED_CLI); exit 0 }
          catch { [Threading.Thread]::Sleep(250) }
        }
        exit 1"#;
        let result = Command::new(directory.join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .env_clear()
            .env("SystemRoot", root)
            .env("TRUONGCODE_RETIRED_CLI", &retired)
            .current_dir(&directory)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                command,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        result.err().map(|_| retired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn executable(dir: &Path) -> PathBuf {
        dir.join(if cfg!(windows) {
            "opencode-rs.exe"
        } else {
            "opencode-rs"
        })
    }

    #[test]
    fn replace_and_remove_change_only_the_selected_standalone_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        let keep = tmp.path().join("session.db");
        fs::write(&path, "before").unwrap();
        fs::write(&keep, "leave alone").unwrap();
        let pending = Installed::lock(&path).unwrap();
        assert!(Installed::lock(&path).is_err());
        assert!(pending.replace(b"after").unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), b"after");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&path).unwrap().permissions().mode() & 0o100, 0);
        }
        assert!(Installed::lock(&path).unwrap().remove().unwrap().is_none());
        assert!(!path.exists());
        assert_eq!(fs::read(&keep).unwrap(), b"leave alone");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn replacement_during_download_does_not_overwrite_the_new_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        let old = tmp.path().join("saved");
        fs::write(&path, "original").unwrap();
        let pending = Installed::lock(&path).unwrap();
        fs::rename(&path, &old).unwrap();
        fs::write(&path, "different").unwrap();
        assert!(pending.replace(b"should not be installed").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"different");
        assert_eq!(fs::read(&old).unwrap(), b"original");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }

    #[test]
    fn interactive_snapshot_leaves_the_lock_free_and_rejects_a_changed_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        fs::write(&path, b"original").unwrap();
        let launch = Launch::capture(path.clone()).unwrap();
        launch.validate().unwrap();
        let concurrent = Installed::lock(&path).unwrap();
        assert!(launch.lock().is_err());
        drop(concurrent);
        assert!(launch.lock().is_ok());
        // Same length and timestamp, different object at the same path.
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        fs::rename(&path, tmp.path().join("retired")).unwrap();
        fs::write(&path, b"replaced").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert!(launch.validate().is_err());
        assert!(launch.lock().is_err());
        let second = Launch::capture(path.clone()).unwrap();
        fs::write(&path, b"changed in place").unwrap();
        assert!(second.lock().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"changed in place");
    }

    #[cfg(windows)]
    #[test]
    fn interactive_install_pins_a_running_windows_image_until_shutdown() {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let image = std::env::current_exe().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        // The child is a copy of this test binary. It only holds the
        // image open until the parent explicitly finishes the scenario.
        if image.file_name() == path.file_name() {
            let mut release = [0u8; 1];
            std::io::stdin().read_exact(&mut release).unwrap();
            assert_eq!(release, [1]);
            return;
        }
        fs::copy(&image, &path).unwrap();
        let test="cli::distribution::install::tests::interactive_install_pins_a_running_windows_image_until_shutdown";
        let mut child = Command::new(&path)
            .env_clear()
            .env("SystemRoot", std::env::var_os("SystemRoot").unwrap())
            .env("TEMP", tmp.path())
            .env("TMP", tmp.path())
            .current_dir(tmp.path())
            .args(["--exact", test, "--nocapture"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let launch = Launch::capture(path.clone()).unwrap();
        assert!(launch
            .lock()
            .unwrap()
            .replace(b"replacement")
            .unwrap()
            .is_none());
        assert!(child.try_wait().unwrap().is_none());
        let previous = launch.retired.lock().unwrap().as_ref().unwrap().0.clone();
        assert!(previous
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".opencode-rs-"));
        assert_eq!(
            previous.metadata().unwrap().len(),
            image.metadata().unwrap().len()
        );
        assert!(fs::rename(&previous, tmp.path().join("moved")).is_err());
        assert!(launch.lock().is_err());
        child.stdin.take().unwrap().write_all(&[1]).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        assert!(previous.is_file());
        launch.finish();
        launch.finish();
        drop(launch);
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        assert!(!previous.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_same_size_unrelated_retired_file_is_never_scheduled_or_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        let other = tmp.path().join(".opencode-rs-unrelated.old");
        fs::write(&path, b"before").unwrap();
        fs::write(&other, b"before").unwrap();
        let launch = Launch::capture(path).unwrap();
        assert_eq!(launch.retain(other.clone()), Some(other.clone()));
        launch.finish();
        assert_eq!(fs::read(other).unwrap(), b"before");
    }

    #[test]
    fn reject_non_cli_paths_directories_and_hard_links() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("other");
        let path = executable(tmp.path());
        fs::write(&other, "untouched").unwrap();
        assert!(Installed::lock(&other).is_err());
        fs::create_dir(&path).unwrap();
        assert!(Installed::lock(&path).is_err());
        fs::remove_dir(&path).unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(Installed::lock(&path).and_then(Installed::remove).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"untouched");
        assert!(path.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed_by_the_installer() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("other");
        fs::write(&other, "untouched").unwrap();
        let path = executable(tmp.path());
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(Installed::lock(&path).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"untouched");
    }
}
