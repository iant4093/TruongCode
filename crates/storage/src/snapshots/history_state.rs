//! Keep rollback metadata, Git indexes and private output apart even if two
//! different app data roots share a state directory and a profile name.
use super::{canonicalize_with_missing_tail, strip_verbatim_prefix, SnapshotError};
use crate::repository::{approvals::readonly::parent_id, history_profile};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) fn unavailable() -> SnapshotError {
    SnapshotError::Storage("The selected local history state is unavailable or changed.".into())
}

struct Directory {
    path: PathBuf,
    id: OnceLock<(u64, u64)>,
}
impl Directory {
    fn new(path: PathBuf, workspace: &Path) -> Result<Self, SnapshotError> {
        let physical = canonicalize_with_missing_tail(&path).map_err(|_| unavailable())?;
        if physical.starts_with(workspace) || workspace.starts_with(&physical) {
            return Err(unavailable());
        }
        let dir = Self {
            path,
            id: OnceLock::new(),
        };
        dir.check()?;
        Ok(dir)
    }
    fn check(&self) -> Result<(), SnapshotError> {
        let parent = self.path.parent().ok_or_else(unavailable)?;
        if parent_id(parent).map_err(|_| unavailable())?.is_some() {
            history_profile::directory(parent).map_err(|_| unavailable())?;
        }
        let actual = parent_id(&self.path).map_err(|_| unavailable())?;
        if let Some(id) = actual {
            history_profile::directory(&self.path).map_err(|_| unavailable())?;
            if *self.id.get_or_init(|| id) != id {
                return Err(unavailable());
            }
        } else if self.id.get().is_some() {
            return Err(unavailable());
        }
        Ok(())
    }
    fn prepare(&self) -> Result<(), SnapshotError> {
        self.check()?;
        history_profile::prepare_directory(&self.path).map_err(|_| unavailable())?;
        self.check()
    }
}

// Expand only the platform's well-known aliases. All remaining ancestors
// must be physical local directories, including a still-missing suffix.
fn checked(path: &Path) -> Result<PathBuf, SnapshotError> {
    #[cfg(not(target_os = "macos"))]
    let candidate = path.to_owned();
    #[cfg(target_os = "macos")]
    let candidate = {
        let mut candidate = path.to_owned();
        for (alias, real) in [("/tmp", "/private/tmp"), ("/var", "/private/var")] {
            if let Ok(rest) = path.strip_prefix(alias) {
                if std::fs::canonicalize(alias).map_err(|_| unavailable())? != Path::new(real) {
                    return Err(unavailable());
                }
                candidate = Path::new(real).join(rest);
                break;
            }
        }
        candidate
    };
    parent_id(&candidate).map_err(|_| unavailable())?;
    let physical = canonicalize_with_missing_tail(&candidate).map_err(|_| unavailable())?;
    Ok(strip_verbatim_prefix(&physical))
}

pub(super) struct Profile {
    data: Directory,
    state: Directory,
}
impl Profile {
    pub(super) fn resolve(
        db: &Path,
        app_state: &Path,
        workspace: &Path,
    ) -> Result<Option<Self>, SnapshotError> {
        let Some(name) = history_profile::name(db).map_err(|_| unavailable())? else {
            return Ok(None);
        };
        let root = checked(db.parent().and_then(Path::parent).ok_or_else(unavailable)?)?;
        let state = checked(app_state)?;
        let mut hasher = blake3::Hasher::new_derive_key("TruongCode local snapshot history v1");
        hasher.update(
            root.join("history")
                .join(name)
                .as_os_str()
                .as_encoded_bytes(),
        );
        let key = hasher.finalize().to_hex();
        Ok(Some(Self {
            data: Directory::new(root.join("history-state").join(name), workspace)?,
            state: Directory::new(
                state
                    .join("history-state")
                    .join(format!(".s-{}", &key[..24])),
                workspace,
            )?,
        }))
    }

    pub(super) fn state(&self) -> &Path {
        &self.state.path
    }

    pub(super) fn check(&self, git: &Path) -> Result<(), SnapshotError> {
        self.state.check()?;
        self.data.check()?;
        for dir in [git, &self.state.path.join("cli-history")] {
            parent_id(dir).map_err(|_| unavailable())?;
        }
        Ok(())
    }

    pub(super) fn prepare(&self) -> Result<(), SnapshotError> {
        self.data.prepare()?;
        self.state.prepare()
    }
}
