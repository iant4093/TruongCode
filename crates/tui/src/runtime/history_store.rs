//! One conversation store per selection, one approval authority per user.
use super::{
    canonicalize_workspace, database_path, history_open_error, ConfigError, ConfigPaths,
    GitSnapshotManager, RuntimeError, SqliteRepository, StorageError,
};
use crate::worktrees::checked_user_directory;
use std::path::{Path, PathBuf};

fn changed() -> RuntimeError {
    StorageError::Io(std::io::Error::other(
        "The selected history or its approval store changed. Reopen the workspace.",
    ))
    .into()
}

fn invalid_location() -> ConfigError {
    ConfigError::Environment(
        "Choose a workspace outside the local history directory. The workspace must not contain that directory.".into(),
    )
}

// An injected selection can outlive a workspace switch, a directory rename,
// or a host relocation. Recheck without creating any store or parent.
pub(crate) fn validate_history(paths: &ConfigPaths) -> Result<(), ConfigError> {
    if paths.history_profile.is_none() {
        return Ok(());
    }
    let selected = database_path(paths);
    paths.clone().with_history_database(selected.as_os_str())?;
    let directory = checked_user_directory(selected.parent().ok_or_else(invalid_location)?)
        .map_err(|_| invalid_location())?;
    let root = canonicalize_workspace(&paths.workspace_root).map_err(|_| invalid_location())?;
    if directory.starts_with(&root) || root.starts_with(&directory) {
        return Err(invalid_location());
    }
    Ok(())
}

pub(super) fn manager(
    workspace_root: &Path,
    state_root: Option<&Path>,
    db_path: &Path,
) -> Result<GitSnapshotManager, RuntimeError> {
    Ok(match state_root {
        Some(state_root) => GitSnapshotManager::new(
            workspace_root.to_owned(),
            state_root.to_owned(),
            db_path.to_owned(),
        )?,
        None => GitSnapshotManager::with_default_state_dir(
            workspace_root.to_owned(),
            db_path.to_owned(),
        )?,
    })
}

pub(super) fn open(
    paths: &ConfigPaths,
    root: &Path,
    state: Option<&Path>,
    injected: Option<SqliteRepository>,
    snapshots: Option<GitSnapshotManager>,
) -> Result<(PathBuf, SqliteRepository, GitSnapshotManager), RuntimeError> {
    validate_history(paths)?;
    let named = paths.history_profile.is_some();
    let db = database_path(paths);
    if named && canonicalize_workspace(&paths.workspace_root)? != root {
        return Err(changed());
    }
    let repository = match injected {
        Some(repository) => repository,
        None => SqliteRepository::open_history(&db).map_err(history_open_error)?,
    };
    if !named {
        if !repository.uses_own_approvals() {
            return Err(changed());
        }
        let snapshots = match snapshots {
            Some(manager) => manager,
            None => manager(root, state, &db)?,
        };
        return Ok((db, repository, snapshots));
    }

    // Do not accept a repository and snapshot manager from another profile,
    // even when that pair is internally consistent and both use this account.
    let expected = manager(root, state, &db)?;
    if !expected.history_matches(&repository) {
        return Err(changed());
    }
    let actual = snapshots.unwrap_or_else(|| expected.clone());
    if actual.canonical_workspace_root() != expected.canonical_workspace_root()
        || actual.git_dir() != expected.git_dir()
        || !actual.history_matches(&repository)
    {
        return Err(changed());
    }

    let approvals = paths.approval_database_path();
    let repository = if repository.history_authority_matches(&db, &approvals) {
        repository
    } else {
        // A previously bound pair cannot be redirected. Fresh CLI handles
        // (including --continue) must be bound before any clone is made.
        repository
            .with_approval_authority(&approvals)
            .map_err(history_open_error)?
    };
    if !repository.history_authority_matches(&db, &approvals)
        || !actual.history_matches(&repository)
    {
        return Err(changed());
    }
    // No output subsystem may choose the ordinary paths as a fallback
    // when a private directory is unavailable or its owner was replaced.
    if actual.named_state_directory().is_none() {
        return Err(changed());
    }
    actual.prepare_history_state()?;
    Ok((db, repository, actual))
}
