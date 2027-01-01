//! Shared guard and atomic commit for terminal settings changes.
use crate::{
    runtime::strip_verbatim_prefix,
    tui::{
        credentials::catalog::user_destination,
        preference_store::{self, StoreLock},
    },
    worktrees::WorkspaceDirectory,
};
use opencode_integrations::config::{
    load_config, wait_for_busy_rename, Config, ConfigPaths, StagedConfigFile, APP_DIR,
};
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
pub(crate) fn destination(
    paths: &ConfigPaths,
) -> Result<(PathBuf, WorkspaceDirectory), &'static str> {
    if paths.global_config_dir.file_name() != Some(APP_DIR.as_ref())
        || paths.global_config != paths.global_config_dir.join("config.toml")
        || paths.project_config != paths.workspace_root.join("opencode.toml")
    {
        return Err(INVALID);
    }
    let (path, directory) = user_file(&paths.global_config)?;
    if path.starts_with(
        crate::runtime::canonicalize_workspace(&paths.workspace_root).map_err(|_| INVALID)?,
    ) {
        return Err(INVALID);
    }
    Ok((path, directory))
}

fn user_file(requested: &Path) -> Result<(PathBuf, WorkspaceDirectory), &'static str> {
    // A normal Windows TEMP/profile path can use 8.3 names and casing
    // different from the filesystem. Expand each directory independently,
    // rejecting reparse points *before* checking the resolved destination.
    // The filename remains the fixed application filename.
    #[cfg(windows)]
    let configured = crate::worktrees::checked_user_directory(requested.parent().ok_or(INVALID)?)
        .map_err(|_| INVALID)?
        .join(requested.file_name().ok_or(INVALID)?);
    #[cfg(not(windows))]
    let configured = strip_verbatim_prefix(requested.to_owned());
    // macOS user temp roots can have the system /var and /tmp aliases.
    #[cfg(target_os = "macos")]
    let configured = if configured.starts_with("/var") || configured.starts_with("/tmp") {
        Path::new("/private").join(configured.strip_prefix("/").map_err(|_| INVALID)?)
    } else {
        configured
    };
    let path = strip_verbatim_prefix(user_destination(requested).map_err(|_| INVALID)?);
    if path != configured {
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

/// Commit an already reviewed user preference or model catalog, or revert
/// it on startup failure. Both directions require the expected file bytes.
/// Terminal writers and desktop callers share the same private lock.
pub fn commit_preference_change(
    requested: &Path,
    previous: Option<&str>,
    next: Option<&str>,
) -> Result<(), &'static str> {
    if !matches!(
        requested.file_name().and_then(|s| s.to_str()),
        Some("config.toml" | "models.toml")
    ) {
        return Err(INVALID);
    }
    let (path, owner) = user_file(requested)?;
    let current = || {
        if !owner.is_current() || !user_file(requested).is_ok_and(|(now, _)| now == path) {
            return false;
        }
        let limit = previous.map_or(0, |text| text.len() as u64);
        preference_store::read(&path, limit).is_ok_and(|value| {
            let bytes = value.map(Zeroizing::new);
            bytes.as_ref().map(|v| v.as_slice()) == previous.map(str::as_bytes)
        })
    };
    let changed = "The global settings changed or are busy. Review them again.";
    let error = |err| match err {
        WriteError::Changed => changed,
        WriteError::Save => INVALID,
    };
    if !current() {
        return Err(changed);
    }
    if previous == next {
        return Ok(());
    }
    if let Some(text) = next {
        GlobalWrite::prepare(&path, &[text.as_bytes()], current)
            .and_then(|write| write.install(&path, previous.is_none(), current))
            .map_err(error)
    } else {
        let dir = path.parent().ok_or(INVALID)?;
        let _lock = settings_lock(dir).map_err(error)?;
        if !current() {
            return Err(changed);
        }
        fs::remove_file(&path).map_err(|_| INVALID)
    }
}

fn settings_lock(directory: &Path) -> Result<StoreLock, WriteError> {
    StoreLock::acquire(&directory.join(".tui-default-model.lock")).map_err(|_| WriteError::Save)
}

/// Terminal writers additionally validate the merged configuration
/// before atomically installing the proposed bytes.
enum LockAt {
    Preparation,
    Installation,
}

pub(crate) struct GlobalWrite {
    temp: Option<NamedTempFile>,
    proof: StagedConfigFile,
    lock: Option<StoreLock>,
    directory: WorkspaceDirectory,
}

impl Drop for GlobalWrite {
    fn drop(&mut self) {
        // A failed publish gives the file back to us. Never let its
        // destructor remove another entry substituted under the same name.
        if let Some(temp) = &mut self.temp {
            if !self.directory.is_current() || !self.proof.owns(temp.path()) {
                temp.disable_cleanup(true);
            }
        }
    }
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
        let stage = Self::prepare(path, parts, &current)?;
        let mut proposed = paths.clone();
        proposed.global_config = stage
            .temp
            .as_ref()
            .ok_or(WriteError::Save)?
            .path()
            .to_owned();
        if !current() || !load_config(&proposed).is_ok_and(|value| &value == expected) {
            return Err(WriteError::Changed);
        }
        Ok(stage)
    }

    fn prepare(
        path: &Path,
        parts: &[&[u8]],
        current: impl Fn() -> bool,
    ) -> Result<Self, WriteError> {
        Self::write_private(path, parts, current, LockAt::Preparation)
    }

    // The desktop finishes preparing the staged file before reacquiring
    // the active chat. Never hold the global settings lock while waiting
    // for the owner. install() locks and rechecks the review under the lock.
    pub(crate) fn stage_reference(
        path: &Path,
        bytes: &[u8],
        current: impl Fn() -> bool,
    ) -> Result<Self, WriteError> {
        Self::write_private(path, &[bytes], current, LockAt::Installation)
    }

    fn write_private(
        path: &Path,
        parts: &[&[u8]],
        current: impl Fn() -> bool,
        lock_at: LockAt,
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
        let pin = WorkspaceDirectory::open(&strip_verbatim_prefix(directory.to_owned()))
            .map_err(|_| WriteError::Save)?;
        let lock = match lock_at {
            LockAt::Preparation => Some(settings_lock(directory)?),
            LockAt::Installation => None,
        };
        let temp = NamedTempFile::new_in(directory).map_err(|_| WriteError::Save)?;
        let proof = StagedConfigFile::new(temp.as_file(), parts).map_err(|_| WriteError::Save)?;
        let mut stage = Self {
            temp: Some(temp),
            proof,
            lock,
            directory: pin,
        };
        let temp = stage.temp.as_mut().ok_or(WriteError::Save)?;
        if !current() {
            return Err(WriteError::Changed);
        }
        for part in parts {
            temp.write_all(part).map_err(|_| WriteError::Save)?;
        }
        temp.as_file().sync_all().map_err(|_| WriteError::Save)?;
        stage
            .proof
            .verify(temp.path())
            .map_err(|_| WriteError::Changed)?;
        Ok(stage)
    }

    pub(crate) fn install(
        mut self,
        path: &Path,
        absent: bool,
        current: impl Fn() -> bool,
    ) -> Result<(), WriteError> {
        let start = std::time::Instant::now();
        loop {
            if !current() || !self.directory.is_current() {
                return Err(WriteError::Changed);
            }
            let temp = self.temp.as_ref().ok_or(WriteError::Save)?;
            if path.parent() != temp.path().parent() || self.proof.verify(temp.path()).is_err() {
                return Err(WriteError::Changed);
            }
            if self.lock.is_none() {
                self.lock = Some(settings_lock(path.parent().ok_or(WriteError::Save)?)?);
                // A writer may have completed after the first check.
                continue;
            }
            let temp = self.temp.take().ok_or(WriteError::Save)?;
            let result = if absent {
                temp.persist_noclobber(path)
            } else {
                temp.persist(path)
            };
            let Err(error) = result else { return Ok(()) };
            self.temp = Some(error.file);
            if !wait_for_busy_rename(start, &error.error) {
                return Err(WriteError::Save);
            }
        }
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
        Self::read(path, directory, LIMIT)
    }

    pub(crate) fn open_models(paths: &ConfigPaths) -> Result<Self, &'static str> {
        if paths.model_catalog.is_some() {
            return Err(INVALID);
        }
        let (config, _) = destination(paths)?;
        let (path, directory) = user_file(&paths.user_model_catalog())?;
        if path != config.with_file_name("models.toml") {
            return Err(INVALID);
        }
        Self::read(path, directory, crate::gateway_models::MAX_CATALOG_BYTES)
    }

    pub(crate) fn catalog_text(&self) -> Result<Option<&str>, &'static str> {
        self.bytes.as_ref().map(|_| self.text()).transpose()
    }

    pub(crate) fn catalog_matches(&self, paths: &ConfigPaths, expected: Option<&str>) -> bool {
        self.directory.is_current()
            && Self::open_models(paths).is_ok_and(|next| {
                self.path == next.path && next.catalog_text().is_ok_and(|text| text == expected)
            })
    }

    fn read(
        path: PathBuf,
        directory: WorkspaceDirectory,
        limit: u64,
    ) -> Result<Self, &'static str> {
        let bytes = preference_store::read(&path, limit)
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
        confirm: impl Fn() -> bool,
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

#[cfg(test)]
mod tests;
