//! Destructive session changes are scoped to the reviewed set of parent
//! links. A late child is affected by the foreign-key cascade even when it
//! isn't in the current workspace's session picker.

use std::collections::HashSet;

use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use super::{
    insert_session_row, now_millis, select_session, session_record, NewSession, SessionMoveReview,
    SessionRecord, SqliteRepository, StorageError,
};

/// Snapshot of the selected chat, all its descendants and the chain that
/// owns it. Only the first two groups are candidates for deletion.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionDeleteReview {
    family: SessionMoveReview,
    ancestors: Vec<SessionRecord>,
}

/// When a terminal must always have a session, validate the staged fallback
/// or create a blank one atomically with deletion.
pub enum DeleteReplacement<'a> {
    /// A staged transcript for an existing, unrelated primary.
    Existing(&'a SessionRecord),
    /// The terminal would otherwise have no session.
    New(&'a NewSession),
}

impl SessionDeleteReview {
    /// Session explicitly selected for deletion.
    pub fn root(&self) -> &SessionRecord {
        self.family.root()
    }

    /// Only these sessions would be removed.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionRecord> {
        self.family.sessions()
    }

    /// Immediate parent through top-level owner. These sessions survive.
    pub fn ancestors(&self) -> &[SessionRecord] {
        &self.ancestors
    }

    pub(super) fn read(db: &Connection, id: Uuid, workspace: &str) -> Result<Self, StorageError> {
        let changed = || StorageError::SessionDeleteChanged(id);
        let root = select_session(db, id)?.ok_or(StorageError::SessionNotFound(id))?;
        if workspace.trim().is_empty() || root.workspace_path != workspace {
            return Err(changed());
        }
        let mut seen = HashSet::from([id]);
        let mut ancestors = Vec::new();
        let mut owner = root.parent_id;
        while let Some(parent) = owner {
            let row = select_session(db, parent)?.ok_or_else(changed)?;
            if !seen.insert(parent) || row.workspace_path != workspace {
                return Err(changed());
            }
            owner = row.parent_id;
            ancestors.push(row);
        }
        // A move follows the full local tree and records message and part
        // identities, checkpoints and related session state. Unlike moves,
        // deletion may include archived chats or start from a child, but
        // must reject any foreign edge that SQLite would cascade through.
        let family = SessionMoveReview::read(db, root)?;
        let review = Self { family, ancestors };
        let mut foreign = db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE parent_id=?1 AND workspace_path<>?2)",
        )?;
        // Another client can own a live named worker. A sibling lease
        // doesn't block an independent child, but never orphan a worker or
        // remove a reservation waiting for the child to be created.
        let cutoff = now_millis().saturating_sub(crate::child_threads::LEASE_MS);
        let mut running = db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM child_threads
             WHERE lease IS NOT NULL AND updated_at > ?1 AND (parent = ?2 OR child = ?2))",
        )?;
        for row in review.sessions() {
            let key = row.id.to_string();
            if foreign.query_row((&key, workspace), |row| row.get::<_, bool>(0))? {
                return Err(changed());
            }
            if running.query_row((cutoff, key), |row| row.get::<_, bool>(0))? {
                return Err(StorageError::SessionDeleteBusy(id));
            }
        }
        Ok(review)
    }
}

impl SqliteRepository {
    /// Read the complete affected family under a consistent snapshot.
    pub fn review_session_delete(
        &self,
        id: Uuid,
        workspace: &str,
    ) -> Result<SessionDeleteReview, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let review = SessionDeleteReview::read(&tx, id, workspace)?;
        tx.commit()?;
        Ok(review)
    }

    /// Acquire the writer before repeating the review. An independent
    /// connection cannot grow, move, or reparent this subtree between the
    /// final comparison and SQLite's cascade. Shut down jobs only on success.
    pub fn delete_session_if_current(
        &self,
        review: &SessionDeleteReview,
        replacement: Option<DeleteReplacement<'_>>,
    ) -> Result<Option<SessionRecord>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = review.root().id;
        let workspace = &review.root().workspace_path;
        let changed = || StorageError::SessionDeleteChanged(id);
        if SessionDeleteReview::read(&tx, id, workspace)? != *review {
            return Err(changed());
        }
        let next = match replacement {
            Some(DeleteReplacement::Existing(row)) => {
                if row.parent_id.is_some()
                    || row.workspace_path != *workspace
                    || row.id == id
                    || select_session(&tx, row.id)?.as_ref() != Some(row)
                {
                    return Err(changed());
                }
                Some(row.clone())
            }
            Some(DeleteReplacement::New(new)) => {
                if new.parent_id.is_some() || new.workspace_path != *workspace {
                    return Err(changed());
                }
                let row = session_record(new);
                insert_session_row(&tx, &row)?;
                Some(row)
            }
            None => None,
        };
        if tx.execute(
            "DELETE FROM sessions WHERE id=?1 AND workspace_path=?2",
            (id.to_string(), workspace),
        )? != 1
        {
            return Err(changed());
        }
        tx.commit()?;
        Ok(next)
    }
}
