//! User-owned TUI favorites. Only provider/model keys are persisted. The
//! workspace catalog can hide a key but cannot change it or choose the path.
use super::preference_store::{self, StoreLock};
use std::{io, path::Path};

use opencode_core::model::ModelSpec;
use serde::{Deserialize, Serialize};

pub(super) mod recent;

const FILE: &str = "tui-model-favorites.json";
const LOCK: &str = ".tui-model-favorites.lock";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Key {
    provider: String,
    model: String,
}

impl Key {
    fn matches(&self, model: &ModelSpec) -> bool {
        self.provider == model.provider && self.model == model.id
    }

    fn valid(&self) -> bool {
        [&self.provider, &self.model].into_iter().all(|s| {
            !s.is_empty() && s.trim() == s && s.len() <= 512 && !s.chars().any(char::is_control)
        })
    }
}

#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Favorites {
    favorites: Vec<Key>,
}

fn invalid() -> io::Error {
    io::Error::other("Invalid model favorites file")
}

impl Favorites {
    fn read(directory: &Path) -> io::Result<Self> {
        let Some(bytes) = preference_store::read(&directory.join(FILE), MAX_BYTES)? else {
            return Ok(Self::default());
        };
        let mut preferences: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if !preferences.favorites.iter().all(Key::valid) {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        preferences
            .favorites
            .retain(|key| seen.insert((key.provider.clone(), key.model.clone())));
        Ok(preferences)
    }

    pub(super) fn retain_catalog(&mut self, catalog: &[ModelSpec]) {
        self.favorites.retain(|key| {
            catalog
                .iter()
                .any(|model| model.retired_replacement.is_none() && key.matches(model))
        });
    }

    fn selectable(mut self, catalog: &[ModelSpec]) -> Self {
        self.retain_catalog(catalog);
        self
    }

    pub(super) fn load(directory: &Path, catalog: &[ModelSpec]) -> io::Result<Self> {
        Self::read(directory).map(|favorites| favorites.selectable(catalog))
    }

    /// Update the latest file under a nonblocking interprocess lock. Use an
    /// explicit add/remove intent so a second terminal cannot invert it. Keep
    /// keys for other configurations on disk, never in this workspace's list.
    pub(super) fn set(
        directory: &Path,
        catalog: &[ModelSpec],
        model: &ModelSpec,
        enabled: bool,
    ) -> io::Result<Self> {
        let key = Key {
            provider: model.provider.clone(),
            model: model.id.clone(),
        };
        if !key.valid() || model.retired_replacement.is_some() || !catalog.contains(model) {
            return Err(invalid());
        }
        let _lock = StoreLock::acquire(&directory.join(LOCK))?;
        let mut latest = Self::read(directory)?;
        latest.favorites.retain(|old| *old != key);
        if enabled {
            latest.favorites.insert(0, key);
        }
        let bytes = serde_json::to_vec(&latest).map_err(|_| invalid())?;
        preference_store::replace(directory, FILE, &bytes, MAX_BYTES)?;
        Ok(latest.selectable(catalog))
    }

    pub(super) fn position(&self, model: &ModelSpec) -> Option<usize> {
        self.favorites.iter().position(|key| key.matches(model))
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.favorites.iter().map(|key| key.model.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::preference_store::open;
    use super::*;
    use std::fs;

    fn model(id: &str) -> ModelSpec {
        ModelSpec {
            id: id.to_owned(),
            provider: "fixture".into(),
            context_window: 8192,
            max_input: None,
            max_output: 1024,
            supports_thinking: false,
            reasoning_efforts: None,
            retired_replacement: None,
            input_media: None,
            supports_tools: None,
            release: None,
            edit_tools: None,
            supports_caching: false,
            input_cost_per_mtok: 0.0,
            output_cost_per_mtok: 0.0,
        }
    }

    #[test]
    fn favorites_keep_other_catalogs_preserve_order_and_never_substitute_models() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path();
        let one = model("one");
        let two = model("two");
        let catalog = [one.clone(), two.clone()];
        assert_eq!(
            Favorites::load(directory, &catalog).unwrap(),
            Favorites::default()
        );
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
        Favorites::set(directory, &catalog, &one, true).unwrap();
        Favorites::set(directory, std::slice::from_ref(&two), &two, true).unwrap();
        assert_eq!(
            Favorites::load(directory, &catalog)
                .unwrap()
                .ids()
                .collect::<Vec<_>>(),
            ["two", "one"]
        );
        let other = ModelSpec {
            provider: "different".into(),
            ..one.clone()
        };
        let retired = ModelSpec {
            retired_replacement: Some("one".into()),
            ..two.clone()
        };
        assert_eq!(
            Favorites::load(directory, &[other, retired]).unwrap(),
            Favorites::default()
        );
        let file = fs::read_to_string(directory.join(FILE)).unwrap();
        assert_eq!(
            file,
            r#"{"favorites":[{"provider":"fixture","model":"two"},{"provider":"fixture","model":"one"}]}"#
        );
        Favorites::set(directory, &catalog, &one, false).unwrap();
        assert_eq!(
            Favorites::load(directory, &catalog)
                .unwrap()
                .ids()
                .collect::<Vec<_>>(),
            ["two"]
        );
    }

    #[test]
    fn corrupt_oversized_and_busy_files_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path();
        let catalog = [model("one")];
        let path = directory.join(FILE);
        let save = || Favorites::set(directory, &catalog, &catalog[0], true);
        for invalid in [
            "not JSON".to_owned(),
            "{}".into(),
            "x".repeat(MAX_BYTES as usize + 1),
        ] {
            fs::write(&path, &invalid).unwrap();
            assert!(save().is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
        fs::remove_file(&path).unwrap();
        let lock = open(&directory.join(LOCK), true).unwrap();
        lock.try_lock().unwrap();
        assert!(save().is_err() && !path.exists());
        lock.unlock().unwrap();
        drop(lock);
        assert!(save().is_ok());
    }

    #[test]
    fn releasing_favorites_does_not_depend_on_the_last_file_handle() {
        let dir = tempfile::tempdir().unwrap();
        let lock = StoreLock::acquire(&dir.path().join(LOCK)).unwrap();
        let duplicate = lock.0.try_clone().unwrap();
        assert!(StoreLock::acquire(&dir.path().join(LOCK)).is_err());
        drop(lock);
        let new_lock = StoreLock::acquire(&dir.path().join(LOCK)).unwrap();
        drop(duplicate);
        assert!(StoreLock::acquire(&dir.path().join(LOCK)).is_err());
        drop(new_lock);
        assert!(StoreLock::acquire(&dir.path().join(LOCK)).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn favorites_refuse_symlinked_files_and_locks() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path();
        let catalog = [model("one")];
        let target = directory.join("other");
        let original = r#"{"favorites":[]}"#;
        fs::write(&target, original).unwrap();
        for name in [LOCK, FILE] {
            let path = directory.join(name);
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(Favorites::set(directory, &catalog, &catalog[0], true).is_err());
            if name == FILE {
                assert!(Favorites::load(directory, &catalog).is_err());
            }
            assert!(path.is_symlink());
            assert_eq!(fs::read_to_string(&target).unwrap(), original);
            fs::remove_file(path).unwrap();
        }
    }
}
