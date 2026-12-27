//! Offline diagnostics must not initialize a profile, install indexes or
//! recover an incomplete WAL. Check the same stable snapshot as usage stats.

use super::{
    invalid_history, raw_session, raw_snapshot, validate_history, SqliteRepository, StorageError,
};
use crate::stats::snapshot::Snapshot;
use std::path::Path;

impl SqliteRepository {
    /// Validate the local session and snapshot rows in one read transaction.
    /// Missing history is distinct from an invalid database. Never include
    /// row contents in a diagnostic or create a missing database or index.
    pub fn diagnostic_history_counts(
        path: impl AsRef<Path>,
    ) -> Result<Option<(usize, usize)>, StorageError> {
        counts(path.as_ref()).map_err(|_| invalid_history())
    }
}

fn counts(path: &Path) -> Result<Option<(usize, usize)>, StorageError> {
    let Some((snapshot, mut db)) = Snapshot::open(path)? else {
        return Ok(None);
    };
    let tx = db.transaction()?;
    validate_history(&tx)?;
    snapshot.verify(&tx)?;
    // Decode rather than counting arbitrary rows. A bad session ID or
    // malformed snapshot should still make doctor fail. Discard each row
    // before the next one and never load a conversation.
    let mut sessions = 0;
    let mut snapshots = 0;
    {
        let mut statement = tx.prepare(
            "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at
             FROM sessions NOT INDEXED",
        )?;
        for row in statement.query_map([], raw_session)? {
            row?.into_record()?;
            sessions += 1;
        }
    }
    {
        let mut statement = tx.prepare(
            "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at
             FROM snapshots NOT INDEXED",
        )?;
        for row in statement.query_map([], raw_snapshot)? {
            row?.into_record()?;
            snapshots += 1;
        }
    }
    if tx
        .prepare("PRAGMA foreign_key_check('snapshots')")?
        .exists([])?
    {
        return Err(invalid_history());
    }
    snapshot.verify(&tx)?;
    tx.commit()?;
    Ok(Some((sessions, snapshots)))
}
