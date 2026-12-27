//! One undo stack per parent. A worker can address its own entry only if
//! that entry is next in this same stack. Never skip over another edit.

use crate::repository::{SqliteRepository, StorageError};
use opencode_core::{SnapshotError, SnapshotRecord};
use rusqlite::{params, Connection};
use std::collections::HashSet;
use uuid::Uuid;

pub(crate) fn link(
    tx: &Connection,
    record: &SnapshotRecord,
    child: Uuid,
) -> Result<(), SnapshotError> {
    let storage_error = |e: rusqlite::Error| SnapshotError::Storage(e.to_string());
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS worker_edits (
            snapshot_id TEXT PRIMARY KEY REFERENCES snapshots(id) ON DELETE CASCADE,
            child TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS worker_edits_child ON worker_edits(child);",
    )
    .map_err(storage_error)?;
    let rows = tx
        .execute(
            "INSERT INTO worker_edits(snapshot_id, child)
         SELECT ?1, c.id FROM sessions c JOIN sessions p ON c.parent_id=p.id
         WHERE c.id=?2 AND p.id=?3 AND c.workspace_path=p.workspace_path",
            params![
                record.id.to_string(),
                child.to_string(),
                record.session_id.to_string()
            ],
        )
        .map_err(storage_error)?;
    if rows != 1 {
        return Err(SnapshotError::Storage(
            "Worker no longer belongs to the delegating chat.".into(),
        ));
    }
    Ok(())
}

pub(crate) struct Scope {
    pub(crate) owner: Uuid,
    worker_entries: Option<HashSet<String>>,
}

impl Scope {
    pub(crate) fn allows(&self, snapshot: Uuid) -> bool {
        self.worker_entries
            .as_ref()
            .is_none_or(|ids| ids.contains(&snapshot.to_string()))
    }
}

pub(crate) fn scope(repo: &SqliteRepository, requested: Uuid) -> Result<Scope, StorageError> {
    let db = repo.lock()?;
    scope_on(&db, requested)
}

pub(crate) fn scope_on(db: &Connection, requested: Uuid) -> Result<Scope, StorageError> {
    let direct = Scope {
        owner: requested,
        worker_entries: None,
    };
    let Some(parent) = crate::repository::select_session(db, requested)?.and_then(|s| s.parent_id)
    else {
        return Ok(direct);
    };
    if !db.table_exists(None, "worker_edits")? {
        return Ok(direct);
    }
    let mut q = db.prepare(
        "SELECT e.snapshot_id FROM worker_edits e JOIN snapshots s ON s.id=e.snapshot_id
         JOIN sessions c ON c.id=e.child JOIN sessions p ON p.id=c.parent_id
         WHERE c.id=?1 AND p.id=?2 AND s.session_id=p.id AND p.workspace_path=c.workspace_path",
    )?;
    let entries = q
        .query_map(params![requested.to_string(), parent.to_string()], |r| {
            r.get(0)
        })?
        .collect::<Result<HashSet<String>, _>>()?;
    if entries.is_empty() {
        // Older builds kept independent snapshots under the child.
        return Ok(direct);
    }
    Ok(Scope {
        owner: parent,
        worker_entries: Some(entries),
    })
}
