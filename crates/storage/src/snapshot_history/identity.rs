//! Bind a live undo to its requested chat, effective owner and reviewed branch.
//! Never look up a different snapshot by id after choosing the file set.

use crate::repository::{load_snapshots_oldest_first_on, select_session, SqliteRepository};
use crate::snapshots::{GitSnapshotManager, Install};
use crate::worker_edits;
use opencode_core::{SnapshotError, SnapshotRecord};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

pub(super) fn changed() -> SnapshotError {
    SnapshotError::Storage("The local history changed. Reopen the chat in its workspace.".into())
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Owner {
    id: Uuid,
    parent: Option<Uuid>,
    created: i64,
    workspace: String,
}

fn owner(db: &Connection, manager: &GitSnapshotManager, id: Uuid) -> Result<Owner, SnapshotError> {
    let row = select_session(db, id)
        .map_err(|_| changed())?
        .filter(|row| row.id == id && manager.owns_history(&row.workspace_path))
        .ok_or_else(changed)?;
    Ok(Owner {
        id,
        parent: row.parent_id,
        created: row.created_at,
        workspace: row.workspace_path,
    })
}

#[derive(PartialEq)]
pub(super) struct Review {
    requested: Owner,
    pub(super) owner: Owner,
    pub(super) records: Vec<SnapshotRecord>,
}

impl Review {
    pub(super) fn open(
        repo: &SqliteRepository,
        manager: &GitSnapshotManager,
        requested: Uuid,
        session: Uuid,
    ) -> Result<Self, SnapshotError> {
        let mut db = repo.lock().map_err(|_| changed())?;
        if !manager.history_attached(&db) {
            return Err(changed());
        }
        let tx = db.transaction().map_err(|_| changed())?;
        Self::read(&tx, manager, requested, session)
    }

    fn read(
        db: &Connection,
        manager: &GitSnapshotManager,
        requested: Uuid,
        session: Uuid,
    ) -> Result<Self, SnapshotError> {
        let current = owner(db, manager, session)?;
        let requested = if requested == session {
            current.clone()
        } else {
            let child = owner(db, manager, requested)?;
            if child.parent != Some(session) || child.workspace != current.workspace {
                return Err(changed());
            }
            child
        };
        // Older workers may own their own snapshots. An absent or foreign
        // parent still cannot authorize a restore into this workspace.
        if let Some(parent) = current.parent {
            if owner(db, manager, parent)?.workspace != current.workspace {
                return Err(changed());
            }
        }
        let records = load_snapshots_oldest_first_on(db, session).map_err(|_| changed())?;
        Ok(Self {
            requested,
            owner: current,
            records,
        })
    }

    pub(super) async fn restore(
        self,
        repo: &SqliteRepository,
        manager: &GitSnapshotManager,
        original: &SnapshotRecord,
        inverse: Option<&SnapshotRecord>,
    ) -> Result<(), SnapshotError> {
        if !self.records.contains(original) {
            return Err(changed());
        }
        if let Some(point) = inverse {
            if point.session_id != original.session_id
                || point.message_id != original.message_id
                || point.files != original.files
                || !manager.holds_point(point)
            {
                return Err(changed());
            }
        }
        let target = inverse.unwrap_or(original);
        let original_id = original.id;
        let point = inverse.cloned();
        let repo = repo.clone();
        let active = manager.clone();
        manager
            .restore_record_checked(target, move |install| {
                self.install(&repo, &active, original_id, point.as_ref(), install)
            })
            .await
    }

    // Called under the manager's Git lock, after all blob reads. Reserve
    // the existing connection only across the final checks and file swaps.
    fn install(
        &self,
        repo: &SqliteRepository,
        manager: &GitSnapshotManager,
        original: Uuid,
        inverse: Option<&SnapshotRecord>,
        install: &mut Install<'_>,
    ) -> Result<(), SnapshotError> {
        let mut db = repo.lock().map_err(|_| changed())?;
        if !manager.history_attached(&db) {
            return Err(changed());
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| changed())?;
        let scope = worker_edits::scope_on(&tx, self.requested.id).map_err(|_| changed())?;
        if scope.owner != self.owner.id
            || !scope.allows(original)
            || Self::read(&tx, manager, self.requested.id, scope.owner)? != *self
        {
            return Err(changed());
        }
        if let Some(point) = inverse {
            let persisted: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM snapshots WHERE id=?1)",
                    [point.id.to_string()],
                    |row| row.get(0),
                )
                .map_err(|_| changed())?;
            if persisted || !manager.holds_point(point) {
                return Err(changed());
            }
        }
        if !manager.history_attached(&tx) {
            return Err(changed());
        }
        install()?;
        if !manager.history_attached(&tx) {
            return Err(changed());
        }
        tx.rollback().map_err(|_| changed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::snapshot::SnapshotManager;
    use std::fs;

    #[tokio::test]
    async fn staged_restore_rechecks_moves_worker_scope_and_source_rows_before_installation() {
        for change in [
            "move",
            "unlink worker",
            "change files",
            "after swap",
            "unrelated",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("root");
            fs::create_dir(&root).unwrap();
            let path = dir.path().join("state.db");
            let repository = SqliteRepository::open(&path).unwrap();
            let other = SqliteRepository::open(&path).unwrap();
            let manager =
                GitSnapshotManager::new(root.clone(), dir.path().join("state"), path).unwrap();
            let new = || NewSession::new(root.to_string_lossy(), "model");
            let session = repository.create_session(&new()).unwrap();
            let child = repository
                .create_session(&new().with_parent_id(session.id))
                .unwrap();
            let file = root.join("note.txt");
            fs::write(&file, "old").unwrap();
            let record = manager
                .snapshot(session.id, Uuid::new_v4(), std::slice::from_ref(&file))
                .await
                .unwrap();
            worker_edits::link(&repository.lock().unwrap(), &record, child.id).unwrap();
            fs::write(&file, "live").unwrap();
            let scope = worker_edits::scope(&repository, child.id).unwrap();
            assert_eq!(scope.owner, session.id);
            assert!(scope.allows(record.id));
            let view = Review::open(&repository, &manager, child.id, scope.owner).unwrap();
            let active = manager.clone();
            let db = repository.clone();
            let id = record.id;
            let target = file.clone();
            let result = manager
                .restore_record_checked(&record, move |install| {
                    // All Git blobs are staged at this point. An independent
                    // writer can still change ownership before the short swap.
                    assert_eq!(fs::read_to_string(&target).unwrap(), "live");
                    match change {
                        "move" => {
                            other
                                .move_session_to_workspace(session.id, "elsewhere")
                                .unwrap();
                        }
                        "unlink worker" => {
                            assert_eq!(
                                other
                                    .lock()
                                    .unwrap()
                                    .execute("DELETE FROM worker_edits", [])
                                    .unwrap(),
                                1
                            );
                        }
                        "change files" => {
                            assert_eq!(
                                other
                                    .lock()
                                    .unwrap()
                                    .execute("UPDATE snapshots SET files_json='[]'", [])
                                    .unwrap(),
                                1
                            );
                        }
                        "after swap" => {
                            install()?;
                            assert_eq!(fs::read_to_string(&target).unwrap(), "old");
                            return Err(changed());
                        }
                        "unrelated" => {
                            other
                                .create_session(&NewSession::new("elsewhere", "model"))
                                .unwrap();
                        }
                        _ => unreachable!(),
                    }
                    view.install(&db, &active, id, None, install)
                })
                .await;
            assert_eq!(
                result.is_ok(),
                change == "unrelated",
                "{change}: {result:?}"
            );
            assert_eq!(
                fs::read_to_string(file).unwrap(),
                if change == "unrelated" { "old" } else { "live" }
            );
            assert_eq!(fs::read_dir(root).unwrap().count(), 1, "{change}");
            assert_eq!(manager.ephemeral_count(), 0);
        }
    }
}
