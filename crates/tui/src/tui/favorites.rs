//! User-owned TUI favorites. Only provider/model keys are persisted. The
//! workspace catalog can hide a key but cannot change it or choose the path.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use opencode_core::model::ModelSpec;
use serde::{Deserialize, Serialize};

const FILE: &str = "tui-model-favorites.json";
const LOCK: &str = ".tui-model-favorites.lock";
const MAX_BYTES: u64 = 64 * 1024;

struct FavoritesLock(File);

impl FavoritesLock {
    fn acquire(directory: &Path) -> io::Result<Self> {
        let file = open(&directory.join(LOCK), true)?;
        file.try_lock()
            .map_err(|_| io::Error::other("Model favorites are busy"))?;
        Ok(Self(file))
    }
}

impl Drop for FavoritesLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly hold a duplicate file description
        // until exec. Release the lock even while that copy is still open.
        let _ = self.0.unlock();
    }
}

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

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_file()
}

fn open(path: &Path, lock: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !regular(&meta) => return Err(invalid()),
        Err(error) if !lock || error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !regular(&file.metadata()?) {
        return Err(invalid());
    }
    Ok(file)
}

impl Favorites {
    fn read(directory: &Path) -> io::Result<Self> {
        let file = match open(&directory.join(FILE), false) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid());
        }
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
        let _lock = FavoritesLock::acquire(directory)?;
        let mut latest = Self::read(directory)?;
        latest.favorites.retain(|old| *old != key);
        if enabled {
            latest.favorites.insert(0, key);
        }
        let bytes = serde_json::to_vec(&latest).map_err(|_| invalid())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid());
        }
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(FILE))?;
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
    use super::*;

    fn model(id: &str) -> ModelSpec {
        ModelSpec {
            id: id.to_owned(),
            provider: "fixture".into(),
            context_window: 8192,
            max_output: 1024,
            supports_thinking: false,
            reasoning_efforts: None,
            retired_replacement: None,
            input_media: None,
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
        let lock = FavoritesLock::acquire(dir.path()).unwrap();
        let duplicate = lock.0.try_clone().unwrap();
        assert!(FavoritesLock::acquire(dir.path()).is_err());
        drop(lock);
        let new_lock = FavoritesLock::acquire(dir.path()).unwrap();
        drop(duplicate);
        assert!(FavoritesLock::acquire(dir.path()).is_err());
        drop(new_lock);
        assert!(FavoritesLock::acquire(dir.path()).is_ok());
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
