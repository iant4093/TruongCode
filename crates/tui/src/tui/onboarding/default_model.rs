//! Optional first-run global default. Preserve the original TOML bytes,
//! including comments and permissions policy, without writing a project file.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use opencode_integrations::config::{load_config, Config, ConfigPaths, LoadedConfig};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::tui::preference_store::{self, StoreLock};

const CHANGED: &str = "Global settings changed. Restart to review the default model again.";
const SAVE: &str = "Cannot save the global default. Try again with “This chat only”.";

pub(super) struct Offer {
    pub enabled: bool,
    path: PathBuf,
    original: Option<Zeroizing<Vec<u8>>>,
}

impl Offer {
    pub(super) fn review(paths: &ConfigPaths) -> Option<Self> {
        if paths.global_config != paths.global_config_dir.join("config.toml") {
            return None;
        }
        let path = super::user_destination(&paths.global_config).ok()?;
        if path.starts_with(fs::canonicalize(&paths.workspace_root).ok()?) {
            return None;
        }
        let original = preference_store::read(&path, 1024 * 1024)
            .ok()?
            .map(Zeroizing::new);
        if let Some(bytes) = &original {
            let table: toml::Table = toml::from_str(std::str::from_utf8(bytes).ok()?).ok()?;
            if table.contains_key("default_model") {
                return None;
            }
        }
        Some(Self {
            enabled: false,
            path,
            original,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn current(&self, loaded: &LoadedConfig) -> bool {
        Self::review(&loaded.paths)
            .is_some_and(|now| now.path == self.path && now.original == self.original)
            && load_config(&loaded.paths).is_ok_and(|config| config == loaded.config)
    }

    pub(super) fn stage<'a>(
        &'a self,
        loaded: &'a LoadedConfig,
        model: &str,
    ) -> Result<Pending<'a>, &'static str> {
        let raw = self
            .original
            .as_ref()
            .map(|bytes| bytes.as_slice())
            .unwrap_or_default();
        let (bom, old) = raw.split_at(if raw.starts_with(b"\xef\xbb\xbf") {
            3
        } else {
            0
        });
        let newline = if old.windows(2).any(|pair| pair == b"\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let setting = format!(
            "default_model = {}{newline}",
            toml::Value::String(model.to_owned())
        );
        let mut expected = loaded.config.clone();
        expected.default_model = Some(model.to_owned());
        let staged = GlobalWrite::stage(
            &self.path,
            loaded,
            &expected,
            &[bom, setting.as_bytes(), old],
            || self.current(loaded),
        )
        .map_err(|error| match error {
            WriteError::Save => SAVE,
            WriteError::Changed => CHANGED,
        })?;
        Ok(Pending {
            offer: self,
            loaded,
            staged,
        })
    }
}

/// Both terminal writers use the same user-config lock and validate the
/// merged configuration before atomically installing the proposed bytes.
pub(in crate::tui) struct GlobalWrite {
    temp: NamedTempFile,
    _lock: StoreLock,
}

pub(in crate::tui) enum WriteError {
    Save,
    Changed,
}

impl GlobalWrite {
    pub(in crate::tui) fn stage(
        path: &Path,
        loaded: &LoadedConfig,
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
        let mut proposed = loaded.paths.clone();
        proposed.global_config = temp.path().to_owned();
        if !current() || !load_config(&proposed).is_ok_and(|value| &value == expected) {
            return Err(WriteError::Changed);
        }
        Ok(Self { temp, _lock: lock })
    }

    pub(in crate::tui) fn install(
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

pub(super) struct Pending<'a> {
    offer: &'a Offer,
    loaded: &'a LoadedConfig,
    staged: GlobalWrite,
}

impl Pending<'_> {
    pub(super) fn commit(self, saved_key: bool) -> Result<(), &'static str> {
        let failure = if saved_key {
            "The key was saved locally, but the global default could not be saved. Restart to choose a model."
        } else {
            SAVE
        };
        self.staged
            .install(self.offer.path(), self.offer.original.is_none(), || {
                self.offer.current(self.loaded)
            })
            .map_err(|_| failure)
    }
}
