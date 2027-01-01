//! Read the exact session family under one snapshot, then verify the same
//! family again after user confirmation or staging the destination runtime.
use std::collections::{HashSet, VecDeque};

use rusqlite::{params, types::ValueRef, Connection, Row, TransactionBehavior};
use uuid::Uuid;

use super::{
    now_millis, raw_session, select_session, SessionMoveOutcome, SessionRecord, SqliteRepository,
    StorageError,
};

/// The same-workspace sessions and checkpoints that a move would affect.
/// Fields stay private so callers cannot accidentally drop part of the review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMoveReview {
    root: SessionRecord,
    descendants: Vec<SessionRecord>,
    snapshots: usize,
    independent: bool,
    revision: blake3::Hash,
}

impl SessionMoveReview {
    /// Session explicitly selected for moving.
    pub fn root(&self) -> &SessionRecord {
        &self.root
    }

    /// The selected row followed by its affected descendants in breadth-first order.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionRecord> {
        std::iter::once(&self.root).chain(&self.descendants)
    }

    /// Number of old-workspace undo points that would no longer belong to these chats.
    pub fn snapshot_count(&self) -> usize {
        self.snapshots
    }

    /// Whether the entire family is local, unarchived and free of named
    /// worker leases. The caller must also check live and pending activity.
    pub fn is_independent(&self) -> bool {
        self.independent
    }

    pub(super) fn read(db: &Connection, root: SessionRecord) -> Result<Self, StorageError> {
        let (descendants, mut independent) = descendants(db, &root)?;
        let mut revision = blake3::Hasher::new();
        let mut snapshots = 0usize;
        // Appending a message need not change the session timestamp. A
        // rewrite replaces its part IDs. Stream only these small identities
        // and their ordering, never prompts, attachment bytes or tool output.
        let mut messages = db.prepare_cached(
            "SELECT m.id, m.seq, m.role, m.created_at, p.id
             FROM messages m LEFT JOIN message_parts p ON p.message_id = m.id
             WHERE m.session_id = ?1 ORDER BY m.seq, p.seq",
        )?;
        let mut checkpoints = db.prepare_cached(
            "SELECT id, git_tree_oid, message_id, files_json, created_at
             FROM snapshots WHERE session_id = ?1 ORDER BY created_at, id",
        )?;
        // A move resets sidecar records through triggers even when the
        // session timestamp is unchanged. Bind every affected row to the
        // same review. Older read-only databases may lack these tables.
        let mut related = Vec::new();
        for (table, query) in [
            ("session_archives", "SELECT archived FROM session_archives WHERE session_id=?1"),
            ("session_side_threads", "SELECT id, revision FROM session_side_threads WHERE session_id=?1 ORDER BY id"),
            ("session_goals", "SELECT revision FROM session_goals WHERE session_id=?1"),
            ("session_efforts", "SELECT agent_id, effective_model, effort FROM session_efforts
                WHERE session_id=?1 ORDER BY agent_id"),
            ("session_cwd", "SELECT caller, workspace, directory FROM session_cwd
                WHERE session_id=?1 ORDER BY caller"),
            ("session_manual_cwd", "SELECT workspace, directory FROM session_manual_cwd
                WHERE session_id=?1"),
            ("child_threads", "SELECT lease, parent, label, agent, model, route_key, workspace, caller, child,
                answer, updated_at FROM child_threads WHERE parent=?1 OR child=?1 ORDER BY parent, label"),
            ("worker_edits", "SELECT e.snapshot_id, e.child FROM worker_edits e
                JOIN snapshots s ON s.id=e.snapshot_id WHERE s.session_id=?1 ORDER BY e.snapshot_id"),
        ] {
            if db.table_exists(None, table)? {
                related.push((table, db.prepare_cached(query)?));
            }
        }
        for row in std::iter::once(&root).chain(&descendants) {
            let id = row.id.to_string();
            revision.update(row.id.as_bytes());
            let agent = crate::session_agents::get_agent(db, row.id)?;
            field(&mut revision, agent.as_deref().unwrap_or_default());
            let mut items = messages.query([&id])?;
            while let Some(item) = items.next()? {
                revision.update(b"M");
                field(&mut revision, &item.get::<_, String>(0)?);
                revision.update(&item.get::<_, i64>(1)?.to_le_bytes());
                field(&mut revision, &item.get::<_, String>(2)?);
                revision.update(&item.get::<_, i64>(3)?.to_le_bytes());
                field(
                    &mut revision,
                    &item.get::<_, Option<String>>(4)?.unwrap_or_default(),
                );
            }
            let mut trees = checkpoints.query([&id])?;
            while let Some(tree) = trees.next()? {
                revision.update(b"S");
                hash_row(&mut revision, tree, root.id)?;
                snapshots = snapshots.saturating_add(1);
            }
            for (table, statement) in &mut related {
                let mut items = statement.query([&id])?;
                while let Some(item) = items.next()? {
                    if (*table == "child_threads" && item.get_ref(0)? != ValueRef::Null)
                        || (*table == "session_archives" && item.get::<_, bool>(0)?)
                    {
                        independent = false;
                    }
                    revision.update(b"R");
                    field(&mut revision, table);
                    hash_row(&mut revision, item, root.id)?;
                }
            }
        }
        Ok(Self {
            root,
            descendants,
            snapshots,
            independent,
            revision: revision.finalize(),
        })
    }
}

// Bind typed, length-prefixed columns. In particular, a NULL effort is a
// deliberate default and differs from an absent choice or an empty string.
fn hash_row(revision: &mut blake3::Hasher, row: &Row<'_>, id: Uuid) -> Result<(), StorageError> {
    for column in 0..row.as_ref().column_count() {
        match row.get_ref(column)? {
            ValueRef::Null => {
                revision.update(b"N");
            }
            ValueRef::Integer(value) => {
                revision.update(b"I");
                revision.update(&value.to_le_bytes());
            }
            ValueRef::Text(value) => {
                revision.update(b"T");
                revision.update(&(value.len() as u64).to_le_bytes());
                revision.update(value);
            }
            _ => return Err(StorageError::SessionMoveChanged(id)),
        }
    }
    Ok(())
}

fn field(revision: &mut blake3::Hasher, value: &str) {
    revision.update(&(value.len() as u64).to_le_bytes());
    revision.update(value.as_bytes());
}

/// Walk the indexed parent edges once per reachable row. Visit foreign
/// parents to reach any of their children still in the source workspace.
fn descendants(
    db: &Connection,
    root: &SessionRecord,
) -> Result<(Vec<SessionRecord>, bool), StorageError> {
    let mut children = db.prepare_cached(
        "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at
         FROM sessions WHERE parent_id = ?1 ORDER BY id",
    )?;
    let mut queue = VecDeque::from([root.id]);
    let mut seen = HashSet::from([root.id]);
    let mut independent = root.parent_id.is_none();
    let mut moved = Vec::new();
    while let Some(parent) = queue.pop_front() {
        for item in children.query_map([parent.to_string()], raw_session)? {
            let row = item?.into_record()?;
            if !seen.insert(row.id) {
                continue;
            }
            queue.push_back(row.id);
            if row.workspace_path == root.workspace_path {
                moved.push(row);
            } else {
                independent = false;
            }
        }
    }
    Ok((moved, independent))
}

impl SqliteRepository {
    /// Capture the affected subtree without holding a database lock during review.
    pub fn review_session_move(&self, id: Uuid) -> Result<SessionMoveReview, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let root = select_session(&tx, id)?.ok_or(StorageError::SessionNotFound(id))?;
        let review = SessionMoveReview::read(&tx, root)?;
        tx.commit()?;
        Ok(review)
    }

    /// Apply a reviewed move or leave the entire tree and its snapshots untouched.
    /// The caller is responsible for checking the destination and active jobs.
    pub fn move_session_if_current(
        &self,
        review: &SessionMoveReview,
        workspace_path: impl Into<String>,
    ) -> Result<SessionMoveOutcome, StorageError> {
        self.move_session_if_current_and(review, workspace_path, || true)
    }

    /// Apply a user-reviewed move only while the selected directory still
    /// matches its open handle. The callback runs under the write lock just
    /// before commit. It must not re-enter the repository.
    pub fn move_session_if_current_and(
        &self,
        review: &SessionMoveReview,
        workspace_path: impl Into<String>,
        destination_current: impl FnOnce() -> bool,
    ) -> Result<SessionMoveOutcome, StorageError> {
        self.guarded_move(
            review.root.id,
            workspace_path.into(),
            Some(review),
            None,
            destination_current,
        )
    }

    /// A move on behalf of another primary must start from a Build chat
    /// still in the same workspace. Recheck its identity and the target
    /// family in one writer transaction. The final guard runs under the
    /// write lock and must not make nested database calls or await input.
    pub fn move_session_if_allowed(
        &self,
        requester: Uuid,
        review: &SessionMoveReview,
        workspace_path: impl Into<String>,
        still_allowed: impl FnOnce() -> bool,
    ) -> Result<SessionMoveOutcome, StorageError> {
        if requester == review.root.id || !review.is_independent() {
            return Err(StorageError::SessionMoveChanged(review.root.id));
        }
        self.guarded_move(
            review.root.id,
            workspace_path.into(),
            Some(review),
            Some(requester),
            still_allowed,
        )
    }

    pub(super) fn commit_move(
        &self,
        id: Uuid,
        workspace_path: String,
        expected: Option<&SessionMoveReview>,
    ) -> Result<SessionMoveOutcome, StorageError> {
        self.guarded_move(id, workspace_path, expected, None, || true)
    }

    fn guarded_move(
        &self,
        id: Uuid,
        workspace_path: String,
        expected: Option<&SessionMoveReview>,
        requester: Option<Uuid>,
        still_allowed: impl FnOnce() -> bool,
    ) -> Result<SessionMoveOutcome, StorageError> {
        if workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut root = select_session(&tx, id)?.ok_or(StorageError::SessionNotFound(id))?;
        let previous_workspace_path = root.workspace_path.clone();
        if let Some(source) = requester {
            let allowed: bool = tx.query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM sessions s LEFT JOIN session_archives a ON a.session_id=s.id
                     WHERE s.id=?1 AND s.workspace_path=?2 AND s.parent_id IS NULL
                       AND s.mode='build' AND COALESCE(a.archived,0)=0)",
                params![source.to_string(), previous_workspace_path],
                |row| row.get(0),
            )?;
            if !allowed || workspace_path == previous_workspace_path {
                return Err(StorageError::SessionMoveChanged(id));
            }
        }
        let checked = if let Some(review) = expected {
            if review.root != root || &SessionMoveReview::read(&tx, root.clone())? != review {
                return Err(StorageError::SessionMoveChanged(id));
            }
            Some(&review.descendants)
        } else {
            None
        };
        if workspace_path == previous_workspace_path {
            tx.commit()?;
            return Ok(SessionMoveOutcome {
                session: root,
                previous_workspace_path,
                moved_session_ids: Vec::new(),
                detached_snapshots: 0,
                changed: false,
            });
        }
        let discovered;
        let affected = match checked {
            Some(rows) => rows,
            None => {
                discovered = descendants(&tx, &root)?.0;
                &discovered
            }
        };
        let now = now_millis();
        let mut moved_session_ids = Vec::with_capacity(affected.len() + 1);
        let mut detached_snapshots = 0usize;
        {
            let mut update = tx.prepare_cached(
                "UPDATE sessions SET workspace_path = ?1, updated_at = ?2 WHERE id = ?3",
            )?;
            let mut detach = tx.prepare_cached("DELETE FROM snapshots WHERE session_id = ?1")?;
            for row in std::iter::once(&root).chain(affected) {
                let stamp = now.max(row.updated_at.saturating_add(1));
                let key = row.id.to_string();
                if update.execute(params![workspace_path, stamp, key])? != 1 {
                    return Err(StorageError::SessionNotFound(row.id));
                }
                detached_snapshots = detached_snapshots.saturating_add(detach.execute([key])?);
                moved_session_ids.push(row.id);
            }
        }
        if !still_allowed() {
            return Err(StorageError::SessionMoveChanged(id));
        }
        tx.commit()?;
        root.workspace_path = workspace_path;
        root.updated_at = now.max(root.updated_at.saturating_add(1));
        Ok(SessionMoveOutcome {
            session: root,
            previous_workspace_path,
            moved_session_ids,
            detached_snapshots,
            changed: true,
        })
    }
}
