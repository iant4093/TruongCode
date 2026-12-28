//! Worktree admission across the default database and managed siblings.
use super::{
    references_checkout, Duration, HashSet, Instant, Path, SqliteRepository, StorageError,
};
use crate::{
    repository::{
        history_guard::{self, Catalog, Histories},
        history_profile,
    },
    stats::snapshot::Snapshot,
};
use rusqlite::{Connection, TransactionBehavior::Immediate};
use std::path::PathBuf;

type Locations = HashSet<(String, String)>;
const WINDOW: Duration = Duration::from_millis(750);
// Bound the combined materialization, including per-row allocation overhead.
const LOCATION_BYTES: usize = 16 * 1024 * 1024;

fn unavailable() -> StorageError {
    std::io::Error::other("Cannot verify saved worktree locations.").into()
}

struct Review {
    catalog: Catalog,
    stores: Vec<(PathBuf, Snapshot, Locations)>,
}

fn locations(
    db: &Connection,
    start: Instant,
    budget: &mut usize,
) -> Result<Locations, StorageError> {
    // Older databases can legitimately predate one or both directory
    // tables. Do not run migrations just to check their workspaces.
    let mut sql = String::from("SELECT workspace_path, '' FROM sessions");
    for table in ["session_cwd", "session_manual_cwd"] {
        if db.table_exists(None, table)? {
            sql.push_str(" UNION ALL SELECT workspace, directory FROM ");
            sql.push_str(table);
        }
    }
    let mut statement = db.prepare(&sql)?;
    let mut rows = statement.query([])?;
    let mut seen = Locations::new();
    while let Some(row) = rows.next()? {
        let workspace = row.get_ref(0)?.as_str().map_err(|_| unavailable())?;
        let directory = row.get_ref(1)?.as_str().map_err(|_| unavailable())?;
        if start.elapsed() > WINDOW || workspace.len() > 32768 || directory.len() > 32768 {
            return Err(unavailable());
        }
        *budget = budget
            .checked_sub(64 + workspace.len() + directory.len())
            .ok_or_else(unavailable)?;
        seen.insert((workspace.to_owned(), directory.to_owned()));
    }
    Ok(seen)
}

fn review(
    group: &Histories,
    checkout: &Path,
    start: Instant,
) -> Result<Option<Review>, StorageError> {
    let catalog = group.catalog()?;
    let mut stores = Vec::new();
    let mut budget = LOCATION_BYTES;
    for (id, path) in &catalog.files {
        let (snapshot, mut db) = history_guard::inspect(path, *id)?;
        let tx = db.transaction()?;
        let before = locations(&tx, start, &mut budget)?;
        snapshot.verify(&tx)?;
        drop(tx);
        drop(db);
        if references_checkout(&before, checkout)? {
            return Ok(None);
        }
        if start.elapsed() > WINDOW {
            return Err(unavailable());
        }
        stores.push((path.clone(), snapshot, before));
    }
    if catalog != group.catalog()? {
        return Err(unavailable());
    }
    Ok(Some(Review { catalog, stores }))
}

pub(super) fn in_use(group: &Histories, checkout: &Path) -> Result<bool, StorageError> {
    review(group, checkout, Instant::now())
        .map(|available| available.is_none())
        .map_err(|_| unavailable())
}

pub(super) fn if_unused<T>(
    repo: &SqliteRepository,
    group: &Histories,
    checkout: &Path,
    remove: impl FnOnce() -> T,
) -> Result<Option<T>, StorageError> {
    let start = Instant::now();
    let Some(before) = review(group, checkout, start).map_err(|_| unavailable())? else {
        return Ok(None);
    };
    reserve(repo, group, before, start, remove).map_err(|_| unavailable())
}

fn reserve<T>(
    repo: &SqliteRepository,
    group: &Histories,
    before: Review,
    start: Instant,
    remove: impl FnOnce() -> T,
) -> Result<Option<T>, StorageError> {
    // Pause publication before opening the writable handles. Use only
    // existing files, with no CREATE flag or runtime schema maintenance.
    let _lease = group.reserve()?;
    repo.verify_approval_source()?;
    if before.catalog != group.catalog()? {
        return Ok(None);
    }
    let mut writers = Vec::new();
    for (path, snapshot, _) in &before.stores {
        if start.elapsed() > WINDOW {
            return Ok(None);
        }
        writers.push(history_guard::writer(path, snapshot)?);
    }
    let mut held = Vec::new();
    let mut budget = LOCATION_BYTES;
    for ((files, db), (path, _, reviewed)) in writers.iter_mut().zip(&before.stores) {
        let tx = db.transaction_with_behavior(Immediate)?;
        files.verify(&tx)?;
        history_profile::verify(path, &tx)?;
        if locations(&tx, start, &mut budget)? != *reviewed {
            return Ok(None);
        }
        held.push((tx, files));
    }
    // All writers are now reserved. Refuse a changed file or family even
    // if a replacement happens to contain the same location set.
    if before.catalog != group.catalog()? {
        return Ok(None);
    }
    for (tx, files) in &held {
        files.verify(tx)?;
    }
    repo.verify_approval_source()?;
    if start.elapsed() > WINDOW {
        return Ok(None);
    }
    let result = remove();
    drop(held);
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::normalize_path;
    use std::fs;

    #[test]
    fn changed_membership_identity_and_saved_locations_invalidate_worktree_review() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("opencode-rs");
        let checkout = tmp.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        let path = data.join("history/work.db");
        let repo = SqliteRepository::open_history(data.join("opencode.db")).unwrap();
        let group = repo.worktree_histories().unwrap().unwrap();
        let admit = || review(&group, &checkout, Instant::now()).unwrap().unwrap();
        let refused = |before| {
            let result = reserve(&repo, &group, before, Instant::now(), || panic!("changed"));
            assert!(!matches!(result, Ok(Some(_))));
        };
        let before = admit();
        drop(SqliteRepository::open_history(&path).unwrap());
        refused(before);

        let before = admit();
        fs::rename(&path, tmp.path().join("retired")).unwrap();
        let sibling = SqliteRepository::open_history(&path).unwrap();
        refused(before);

        let before = admit();
        sibling
            .create_session(&NewSession::new(normalize_path(&checkout), "model"))
            .unwrap();
        refused(before);
        assert!(repo.worktree_has_sessions(&checkout).unwrap());
    }
}
