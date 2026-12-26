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
        let current = open_target(self.path)?;
        #[cfg(windows)]
        if let Some(launch) = self.interactive {
            launch.compare(&current)?;
        }
        same_file(&self.original, &current)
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
        #[cfg(windows)]
        let proof =
            opencode_integrations::config::StagedConfigFile::new(staged.as_file(), &[bytes])?;
        let staged = staged.into_temp_path();
        #[cfg(windows)]
        {
            // A launching process or a scanner may temporarily hold the
            // image without delete sharing. Keep the installation lock
            // across retirement, commit and (if necessary) rollback.
            let retired = windows::replace(&self, staged, &proof)?;
            let interactive = self.interactive;
            drop(self);
            Ok(match interactive {
                Some(launch) => launch.retain(retired),
                None => windows::cleanup(retired),
            })
        }
        #[cfg(not(windows))]
        {
            self.validate()?;
            staged.persist(self.path).map_err(|error| error.error)?;
            Ok(None)
        }
    }

    pub(super) fn remove(self) -> Result<Option<PathBuf>, CliError> {
        #[cfg(windows)]
        {
            let retired = windows::retire(&self)?;
            drop(self);
            Ok(windows::cleanup(retired))
        }
        #[cfg(not(windows))]
        {
            self.validate()?;
            fs::remove_file(self.path)?;
            Ok(None)
        }
    }
}

/// Retry only Windows ERROR_SHARING_VIOLATION from the actual move.
/// Each new attempt must pass the same ownership checks as the first.
/// The source may be a TempPath returned by persist_noclobber.
#[cfg(any(windows, test))]
fn checked_move<S>(
    mut source: S,
    mut validate: impl FnMut(&mut S) -> Result<(), CliError>,
    mut move_once: impl FnMut(S) -> Result<(), (S, std::io::Error)>,
    mut wait: impl FnMut(&std::io::Error) -> bool,
) -> Result<(), CliError> {
    loop {
        validate(&mut source)?;
        match move_once(source) {
            Ok(()) => return Ok(()),
            Err((returned, error)) if error.raw_os_error() == Some(32) && wait(&error) => {
                source = returned;
            }
            Err((_, error)) => return Err(error.into()),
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

    pub(super) fn move_checked(
        from: &Path,
        to: &Path,
        mut validate: impl FnMut() -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        let start = std::time::Instant::now();
        checked_move(
            (),
            |_| validate(),
            |()| rename_new(from, to).map_err(|err| ((), err)),
            |err| opencode_integrations::config::wait_for_busy_rename(start, err),
        )
    }

    pub(super) fn retire(installed: &Installed<'_>) -> Result<PathBuf, CliError> {
        let backup = installed
            .path
            .with_file_name(format!(".opencode-rs-{}.old", uuid::Uuid::new_v4()));
        move_checked(installed.path, &backup, || installed.validate())?;
        Ok(backup)
    }

    pub(super) fn replace(
        installed: &Installed<'_>,
        mut staged: tempfile::TempPath,
        proof: &opencode_integrations::config::StagedConfigFile,
    ) -> Result<PathBuf, CliError> {
        // Cleanup may only unlink our own staging name. A substituted
        // object must survive even when retirement or validation fails.
        let name = staged.to_path_buf();
        staged.disable_cleanup(true);
        let result = install_verified(installed, staged, proof);
        if result.is_err() && proof.owns(&name) {
            let _ = fs::remove_file(name);
        }
        result
    }

    fn install_verified(
        installed: &Installed<'_>,
        staged: tempfile::TempPath,
        proof: &opencode_integrations::config::StagedConfigFile,
    ) -> Result<PathBuf, CliError> {
        let retired = retire(installed)?;
        let verify_backup = || {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            // Match the old handle without asking other readers to give
            // up write/delete sharing while the destination is absent.
            let held = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&retired)?;
            same_file(&installed.original, &held)?;
            if let Some(launch) = installed.interactive {
                launch.compare(&held)?;
            }
            Ok(())
        };
        let start = std::time::Instant::now();
        let result = checked_move(
            staged,
            |temp| {
                verify_backup()?;
                proof.verify(temp)?;
                Ok(())
            },
            |temp| {
                temp.persist_noclobber(installed.path)
                    .map_err(|err| (err.path, err.error))
            },
            |err| opencode_integrations::config::wait_for_busy_rename(start, err),
        );
        if let Err(error) = result {
            // Never publish an unrelated backup or overwrite a new owner.
            move_checked(&retired, installed.path, verify_backup).map_err(|_| {
                CliError::Message(format!(
                    "Could not restore the CLI. Check the previous image at {}.",
                    retired.display()
                ))
            })?;
            return Err(error);
        }
        Ok(retired)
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
            // CreateProcess returns before the loader has necessarily
            // closed its startup handles. Test an initialized, live image.
            std::io::stderr().write_all(b"ready").unwrap();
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
        let mut ready = [0; 5];
        child
            .stderr
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"ready");
        assert!(child.try_wait().unwrap().is_none());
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

    #[test]
    fn sharing_retry_rechecks_the_original_and_stops_before_a_new_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        fs::write(&path, b"first").unwrap();
        let held = Installed::lock(&path).unwrap();
        let mut attempts = 0;
        let mut waits = 0;
        let result = checked_move(
            (),
            |_| held.validate(),
            |()| {
                attempts += 1;
                Err(((), std::io::Error::from_raw_os_error(32)))
            },
            |_| {
                waits += 1;
                fs::rename(&path, tmp.path().join("was")).unwrap();
                fs::write(&path, b"other").unwrap();
                true
            },
        );
        assert!(matches!(result, Err(CliError::Message(_))));
        assert_eq!((attempts, waits), (1, 1));
        assert_eq!(fs::read(&path).unwrap(), b"other");
        // The exclusive lock follows the original file across the rename.
        // Check identity under the lock. Windows requires releasing it before
        // a separate handle (including fs::read in this process) reads bytes.
        same_file(&held.original, &File::open(tmp.path().join("was")).unwrap()).unwrap();
        drop(held);
        assert_eq!(fs::read(tmp.path().join("was")).unwrap(), b"first");
    }

    #[test]
    fn only_a_sharing_violation_during_publication_can_retry_and_only_within_budget() {
        for (code, limit, expected) in [(32, 2, 3), (5, 2, 1), (80, 2, 1), (33, 2, 1)] {
            let mut attempts = 0;
            let mut checks = 0;
            let mut waits = 0;
            let result = checked_move(
                String::from("same source"),
                |source| {
                    assert_eq!(source, "same source");
                    checks += 1;
                    Ok(())
                },
                |source| {
                    attempts += 1;
                    Err((source, std::io::Error::from_raw_os_error(code)))
                },
                |_| {
                    waits += 1;
                    waits <= limit
                },
            );
            assert!(matches!(result,Err(CliError::Io(e)) if e.raw_os_error()==Some(code)));
            assert_eq!((attempts, checks), (expected, expected));
            assert_eq!(waits, if code == 32 { 3 } else { 0 });
        }
        let result = checked_move(
            (),
            |_| Err(std::io::Error::from_raw_os_error(32).into()),
            |_| panic!("a failed ownership check cannot move a file"),
            |_| panic!("validation failures are final"),
        );
        assert!(result.is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_live_reader_denying_delete_is_rechecked_before_a_non_clobbering_move() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let tmp = tempfile::tempdir().unwrap();
        let path = executable(tmp.path());
        let next = tmp.path().join("previous");
        fs::write(&path, b"original").unwrap();
        let held = Installed::lock(&path).unwrap();
        let mut reader = Some(
            OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&path)
                .unwrap(),
        );
        let mut checks = 0;
        windows::move_checked(&path, &next, || {
            checks += 1;
            if checks == 2 {
                drop(reader.take());
            }
            held.validate()
        })
        .unwrap();
        assert!(checks >= 2 && reader.is_none());
        assert!(!path.exists());
        drop(held);
        assert_eq!(fs::read(next).unwrap(), b"original");
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_changed_staging_and_restores_the_original_without_clobbering_a_substitute() {
        use opencode_integrations::config::StagedConfigFile;
        for substitute in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let path = executable(tmp.path());
            fs::write(&path, b"original").unwrap();
            let held = Installed::lock(&path).unwrap();
            let mut stage = NamedTempFile::new_in(tmp.path()).unwrap();
            stage.write_all(b"expected").unwrap();
            let proof = StagedConfigFile::new(stage.as_file(), &[b"expected"]).unwrap();
            let stage = stage.into_temp_path();
            let target = stage.to_path_buf();
            if substitute {
                fs::rename(&target, tmp.path().join("other")).unwrap();
            }
            fs::write(&target, b"modified").unwrap();
            assert!(windows::replace(&held, stage, &proof).is_err());
            held.validate().unwrap();
            drop(held);
            assert_eq!(fs::read(path).unwrap(), b"original");
            if substitute {
                assert_eq!(fs::read(target).unwrap(), b"modified");
            } else {
                assert!(!target.exists());
            }
        }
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
