//! Optional first-run global default. Preserve the original TOML bytes,
//! including comments and permissions policy, without writing a project file.
use std::{
    fs,
    path::{Path, PathBuf},
};

use opencode_integrations::config::{load_config, ConfigPaths, LoadedConfig};
use zeroize::Zeroizing;

use crate::tui::{
    global_settings::{GlobalWrite, WriteError},
    preference_store,
};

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
            &loaded.paths,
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
