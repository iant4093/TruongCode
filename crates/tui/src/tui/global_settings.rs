//! Shared guard and atomic commit for terminal settings changes.
use crate::{
    runtime::strip_verbatim_prefix,
    tui::{
        credentials::catalog::user_destination,
        preference_store::{self, StoreLock},
    },
    worktrees::WorkspaceDirectory,
};
use opencode_integrations::config::{load_config, Config, ConfigPaths, APP_DIR};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const INVALID: &str = "Cannot safely use this global settings file.";
const LIMIT: u64 = 1024 * 1024;

fn trusted(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no arguments and reads the process identity.
        if meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o022 != 0
            || (meta.is_file() && meta.nlink() != 1)
        {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

// Use the nearest existing user directory when setup hasn't created the
// application directory yet. No file, lock or directory is created on open.
pub(super) fn destination(
    paths: &ConfigPaths,
) -> Result<(PathBuf, WorkspaceDirectory), &'static str> {
    if paths.global_config_dir.file_name() != Some(APP_DIR.as_ref())
        || paths.global_config != paths.global_config_dir.join("config.toml")
        || paths.project_config != paths.workspace_root.join("opencode.toml")
    {
        return Err(INVALID);
    }
    // A normal Windows TEMP/profile path can use 8.3 names and casing
    // different from the filesystem. Expand each directory independently,
    // rejecting reparse points *before* checking the resolved destination.
    // The filename remains the fixed application filename.
    #[cfg(windows)]
    let configured = crate::worktrees::checked_user_directory(&paths.global_config_dir)
        .map_err(|_| INVALID)?
        .join("config.toml");
    #[cfg(not(windows))]
    let configured = strip_verbatim_prefix(paths.global_config.clone());
    // macOS user temp roots can have the system /var and /tmp aliases.
    #[cfg(target_os = "macos")]
    let configured = if configured.starts_with("/var") || configured.starts_with("/tmp") {
        Path::new("/private").join(configured.strip_prefix("/").map_err(|_| INVALID)?)
    } else {
        configured
    };
    let path = strip_verbatim_prefix(user_destination(&paths.global_config).map_err(|_| INVALID)?);
    if path != configured
        || path.starts_with(
            crate::runtime::canonicalize_workspace(&paths.workspace_root).map_err(|_| INVALID)?,
        )
    {
        return Err(INVALID);
    }
    for candidate in path.ancestors() {
        match fs::symlink_metadata(candidate) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Ok(meta) if trusted(&meta) && meta.is_dir() => {
                let directory = WorkspaceDirectory::open(candidate).map_err(|_| INVALID)?;
                return Ok((path, directory));
            }
            Ok(meta) if candidate == path && trusted(&meta) && meta.is_file() => {
                #[cfg(windows)]
                preference_store::check_private(
                    &preference_store::open(&path, false).map_err(|_| INVALID)?,
                )
                .map_err(|_| INVALID)?;
            }
            _ => return Err(INVALID),
        }
    }
    Err(INVALID)
}

/// Terminal writers use the same user-config lock and validate the
/// merged configuration before atomically installing the proposed bytes.
pub(crate) struct GlobalWrite {
    temp: NamedTempFile,
    _lock: StoreLock,
}

pub(crate) enum WriteError {
    Save,
    Changed,
}

impl GlobalWrite {
    pub(crate) fn stage(
        path: &Path,
        paths: &ConfigPaths,
        expected: &Config,
        parts: &[&[u8]],
        current: impl Fn() -> bool,
    ) -> Result<Self, WriteError> {
        if !current() {
            return Err(WriteError::Changed);
        }
        let directory = path.parent().ok_or(WriteError::Save)?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory).map_err(|_| WriteError::Save)?;
        if !current() {
            return Err(WriteError::Changed);
        }
        let lock = StoreLock::acquire(&directory.join(".tui-default-model.lock"))
            .map_err(|_| WriteError::Save)?;
        let mut temp = NamedTempFile::new_in(directory).map_err(|_| WriteError::Save)?;
        if !current() {
            return Err(WriteError::Changed);
        }
        for part in parts {
            temp.write_all(part).map_err(|_| WriteError::Save)?;
        }
        temp.as_file().sync_all().map_err(|_| WriteError::Save)?;
        let mut proposed = paths.clone();
        proposed.global_config = temp.path().to_owned();
        if !current() || !load_config(&proposed).is_ok_and(|value| &value == expected) {
            return Err(WriteError::Changed);
        }
        Ok(Self { temp, _lock: lock })
    }

    pub(crate) fn install(
        self,
        path: &Path,
        absent: bool,
        current: impl FnOnce() -> bool,
    ) -> Result<(), WriteError> {
        if !current() {
            return Err(WriteError::Changed);
        }
        if absent {
            self.temp
                .persist_noclobber(path)
                .map_err(|_| WriteError::Save)?;
        } else {
            self.temp.persist(path).map_err(|_| WriteError::Save)?;
        }
        Ok(())
    }
}

/// Pin the user's destination before reviewing an explicit file. The bytes
/// may contain credentials and must stay out of errors and serialized views.
pub(crate) struct GlobalFile {
    path: PathBuf,
    directory: WorkspaceDirectory,
    bytes: Option<Zeroizing<Vec<u8>>>,
}

impl GlobalFile {
    pub(crate) fn open(paths: &ConfigPaths) -> Result<Self, &'static str> {
        let (path, directory) = destination(paths)?;
        let bytes = preference_store::read(&path, LIMIT)
            .map_err(|_| INVALID)?
            .map(Zeroizing::new);
        if !directory.is_current() {
            return Err(INVALID);
        }
        Ok(Self {
            path,
            directory,
            bytes,
        })
    }
    pub(crate) fn text(&self) -> Result<&str, &'static str> {
        std::str::from_utf8(self.bytes.as_deref().map_or(&[], Vec::as_slice)).map_err(|_| INVALID)
    }
    pub(crate) fn save(
        &self,
        paths: &ConfigPaths,
        next: &str,
        expected: &Config,
        confirm: impl FnOnce() -> bool,
    ) -> Result<(), WriteError> {
        if next.len() as u64 > LIMIT {
            return Err(WriteError::Save);
        }
        let current = || {
            self.directory.is_current()
                && Self::open(paths)
                    .is_ok_and(|now| now.path == self.path && now.bytes == self.bytes)
        };
        GlobalWrite::stage(&self.path, paths, expected, &[next.as_bytes()], current)?.install(
            &self.path,
            self.bytes.is_none(),
            || confirm() && current(),
        )
    }
}
