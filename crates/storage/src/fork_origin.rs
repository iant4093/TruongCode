//! Historical pointers for independent local forks. These links are separate
//! from worker ownership. Both ends must still be top-level chats in the
//! requested workspace to appear in a query.
use std::{collections::BTreeMap, path::Path};

use rusqlite::{params, Connection, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::repository::{parse_uuid, SessionName, SessionRecord, SqliteRepository, StorageError};

/// Boundary in the original transcript when the copy was made. Rewinding
/// either conversation later does not change this historical marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ForkBoundary {
    /// The selected user prompt was excluded so it could be edited.
    Before {
        /// First excluded message in the source.
        message_id: Uuid,
    },
    /// The copy includes the source up to and including this message.
    Through {
        /// Last included message in the source, before UUID remapping.
        message_id: Uuid,
    },
    /// A complete copy of an empty chat has no source message.
    Empty,
}

/// Direct source of a fork in this workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkOrigin {
    /// Original session UUID. A fork gets a fresh, independent session UUID.
    pub session_id: Uuid,
    /// Selection at the time of the fork.
    pub boundary: ForkBoundary,
    /// Number of messages originally copied.
    pub copied_messages: u64,
}

/// One direct fork of the requested conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkCopy {
    /// UUID of the independent copy.
    pub session_id: Uuid,
    /// Selection in the requested conversation.
    pub boundary: ForkBoundary,
    /// Number of messages originally copied.
    pub copied_messages: u64,
}

/// Adjacent forks only. Returns IDs, boundaries and counts without titles or transcripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLineage {
    /// Requested top-level conversation.
    pub session_id: Uuid,
    /// Its immediate source, when available in this workspace.
    pub origin: Option<ForkOrigin>,
    /// Its independent copies in this workspace, sorted by UUID.
    pub forks: Vec<ForkCopy>,
}

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        // Keep historical boundaries separate from usage attribution.
        // Rewinds may remove the boundary in either transcript. Copy markers
        // belong only to the destination messages and expire with them.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_fork_origins (
                session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                source_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                boundary TEXT NOT NULL CHECK(boundary IN ('before','through','empty')),
                message_id TEXT,
                copied_messages INTEGER NOT NULL CHECK(copied_messages >= 0),
                CHECK(session_id <> source_session_id),
                CHECK((boundary = 'empty') = (message_id IS NULL)),
                CHECK(boundary <> 'empty' OR copied_messages = 0),
                CHECK(boundary <> 'through' OR copied_messages > 0)
             );
             CREATE INDEX IF NOT EXISTS idx_session_fork_origins_source
             ON session_fork_origins(source_session_id, session_id);
             CREATE TABLE IF NOT EXISTS session_fork_copies (
                 message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE
             ) WITHOUT ROWID;",
        )?;
    }
    Ok(())
}

// A read-only client can outlive another process upgrading an old store.
// Query the live schema instead of relying on cached column metadata.
pub(crate) fn available(db: &Connection) -> Result<bool, StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(true);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_fork_origins')",
        [], |r| r.get(0),
    )?)
}

pub(crate) fn record(
    tx: &Transaction<'_>,
    copy: Uuid,
    source: Uuid,
    boundary: ForkBoundary,
    count: usize,
) -> Result<(), StorageError> {
    let (kind, message) = match boundary {
        ForkBoundary::Before { message_id } => ("before", Some(message_id.to_string())),
        ForkBoundary::Through { message_id } => ("through", Some(message_id.to_string())),
        ForkBoundary::Empty => ("empty", None),
    };
    let count = i64::try_from(count).map_err(|_| StorageError::InvalidData {
        column: "session_fork_origins.copied_messages",
        value: count.to_string(),
    })?;
    let changed = tx.execute(
        "INSERT INTO session_fork_origins
         (session_id, source_session_id, boundary, message_id, copied_messages)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![copy.to_string(), source.to_string(), kind, message, count],
    )?;
    if changed != 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed).into());
    }
    Ok(())
}

/// The fresh destination is still private to the fork transaction, and
/// contains exactly the rows just copied. New turns in that chat are never
/// marked, even after a rewind reuses a sequence number or timestamp.
pub(crate) fn mark_copies(
    tx: &Transaction<'_>,
    copy: Uuid,
    expected: usize,
) -> Result<(), StorageError> {
    let changed = tx.execute(
        "INSERT INTO session_fork_copies(message_id)
         SELECT id FROM messages WHERE session_id=?1",
        [copy.to_string()],
    )?;
    if changed != expected {
        return Err(rusqlite::Error::StatementChangedRows(changed).into());
    }
    Ok(())
}

enum Selection {
    Workspace,
    Origin(Uuid),
    Adjacent(Uuid),
}

fn origins(
    db: &Connection,
    workspace: &str,
    selection: Selection,
) -> Result<BTreeMap<Uuid, ForkOrigin>, StorageError> {
    if workspace.trim().is_empty() {
        return Err(StorageError::InvalidWorkspacePath);
    }
    let mut result = BTreeMap::new();
    if !available(db)? {
        return Ok(result);
    }
    let (filter, id) = match selection {
        Selection::Workspace => ("", None),
        Selection::Origin(id) => ("AND f.session_id=?2", Some(id)),
        Selection::Adjacent(id) => ("AND (f.session_id=?2 OR f.source_session_id=?2)", Some(id)),
    };
    // Match both roots in the same statement. A concurrent move can never
    // expose one workspace's source or original message ID to another.
    let mut stmt = db.prepare(&format!(
        "SELECT f.session_id, f.source_session_id, f.boundary, f.message_id, f.copied_messages
         FROM session_fork_origins f
         JOIN sessions copy ON copy.id=f.session_id
         JOIN sessions source ON source.id=f.source_session_id
         WHERE copy.workspace_path=?1 AND source.workspace_path=?1
           AND copy.parent_id IS NULL AND source.parent_id IS NULL {filter}"
    ))?;
    let mut rows = match id {
        Some(id) => stmt.query(params![workspace, id.to_string()])?,
        None => stmt.query([workspace])?,
    };
    while let Some(row) = rows.next()? {
        let kind: String = row.get(2)?;
        let message = row
            .get::<_, Option<String>>(3)?
            .map(|text| parse_uuid("session_fork_origins.message_id", &text))
            .transpose()?;
        let boundary = match (kind.as_str(), message) {
            ("before", Some(message_id)) => ForkBoundary::Before { message_id },
            ("through", Some(message_id)) => ForkBoundary::Through { message_id },
            ("empty", None) => ForkBoundary::Empty,
            _ => {
                return Err(StorageError::InvalidData {
                    column: "session_fork_origins.boundary",
                    value: "invalid fork boundary".into(),
                })
            }
        };
        let copy = parse_uuid("session_fork_origins.session_id", &row.get::<_, String>(0)?)?;
        let source = parse_uuid(
            "session_fork_origins.source_session_id",
            &row.get::<_, String>(1)?,
        )?;
        let count = row.get::<_, i64>(4)?;
        result.insert(
            copy,
            ForkOrigin {
                session_id: source,
                boundary,
                copied_messages: u64::try_from(count).map_err(|_| StorageError::InvalidData {
                    column: "session_fork_origins.copied_messages",
                    value: count.to_string(),
                })?,
            },
        );
    }
    Ok(result)
}

/// Match the direct parent or fork source. Resolve the owner and its
/// link in one read transaction without looking at prompts or credentials.
/// A detached fork is independent. A worker without its parent is invalid.
pub(crate) fn prompt_group(
    tx: &Transaction<'_>,
    session: Uuid,
    workspace: &str,
) -> Result<Option<Uuid>, StorageError> {
    use rusqlite::OptionalExtension;
    let parent = tx
        .query_row(
            "SELECT child.parent_id FROM sessions child
         WHERE child.id=?1 AND child.workspace_path=?2 AND (
             child.parent_id IS NULL OR EXISTS (
               SELECT 1 FROM sessions parent WHERE parent.id=child.parent_id
                 AND parent.id<>child.id AND parent.workspace_path=?2
             )
         )",
            params![session.to_string(), workspace],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    match parent {
        None => Ok(None),
        Some(Some(raw)) => parse_uuid("sessions.parent_id", &raw).map(Some),
        Some(None) => {
            let source = origins(tx, workspace, Selection::Origin(session))?.remove(&session);
            Ok(Some(source.map_or(session, |origin| origin.session_id)))
        }
    }
}

impl SqliteRepository {
    /// Whether a current root chat starts with inherited context. Forks copy
    /// a prefix and rewinds remove a suffix, so an indexed first-row lookup
    /// suffices even for a large local history. Only consult the destination.
    /// Its source might have moved, been deleted or been a private worker.
    pub fn has_inherited_history(&self, session: &SessionRecord) -> Result<bool, StorageError> {
        if session.parent_id.is_some() || session.workspace_path.trim().is_empty() {
            return Ok(false);
        }
        let db = self.lock()?;
        Ok(db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s
                WHERE s.id=?1 AND s.workspace_path=?2 AND s.created_at=?3 AND s.parent_id IS NULL
                AND EXISTS(
                    SELECT 1 FROM session_fork_copies c WHERE c.message_id=(
                        SELECT id FROM messages WHERE session_id=s.id ORDER BY seq LIMIT 1
                    )
                )
            )",
            params![
                session.id.to_string(),
                session.workspace_path,
                session.created_at
            ],
            |row| row.get(0),
        )?)
    }

    /// Look up one top-level chat's direct fork origin, if it is local.
    pub fn session_fork_origin(
        &self,
        id: Uuid,
        workspace: &str,
    ) -> Result<Option<ForkOrigin>, StorageError> {
        let db = self.lock()?;
        Ok(origins(&db, workspace, Selection::Origin(id))?.remove(&id))
    }

    /// Workspace-local origins indexed by fork UUID for session lists.
    pub fn workspace_fork_origins(
        &self,
        workspace: &str,
    ) -> Result<BTreeMap<Uuid, ForkOrigin>, StorageError> {
        let db = self.lock()?;
        origins(&db, workspace, Selection::Workspace)
    }

    /// Direct source and copies in one snapshot. Missing, foreign and worker
    /// sessions return None. A valid chat without local links has an empty list.
    pub fn session_lineage(
        &self,
        id: Uuid,
        workspace: &str,
    ) -> Result<Option<SessionLineage>, StorageError> {
        let mut db = self.lock()?;
        lineage(&mut db, workspace, |_| Ok(Some(id)))
    }
}

/// Inspect local forks without creating a database, applying migrations or
/// initializing any runtime services.
pub fn read_session_lineage(
    path: &Path,
    id: Uuid,
    workspace: &str,
) -> Result<Option<SessionLineage>, StorageError> {
    read_lineage(path, workspace, |_| Ok(Some(id)))
}

/// Inspect an exact local name and its fork relationships in a single
/// read transaction, without opening the transcript or creating history.
pub fn read_named_session_lineage(
    path: &Path,
    name: &SessionName,
    workspace: &str,
) -> Result<Option<SessionLineage>, StorageError> {
    read_lineage(path, workspace, |db| {
        if !db.table_exists(None, "session_names")? {
            return Ok(None);
        }
        match name.claimed_id(db) {
            Err(StorageError::SessionNameUnavailable) => Ok(None),
            other => other,
        }
    })
}

fn read_lineage(
    path: &Path,
    workspace: &str,
    resolve: impl FnOnce(&Connection) -> Result<Option<Uuid>, StorageError>,
) -> Result<Option<SessionLineage>, StorageError> {
    let Some((snapshot, mut db)) = crate::stats::snapshot::Snapshot::open(path)? else {
        return Ok(None);
    };
    snapshot.verify(&db)?;
    let result = if db.table_exists(None, "sessions")? {
        lineage(&mut db, workspace, resolve)?
    } else {
        None
    };
    snapshot.verify(&db)?;
    Ok(result)
}

fn lineage(
    db: &mut Connection,
    workspace: &str,
    resolve: impl FnOnce(&Connection) -> Result<Option<Uuid>, StorageError>,
) -> Result<Option<SessionLineage>, StorageError> {
    if workspace.trim().is_empty() {
        return Err(StorageError::InvalidWorkspacePath);
    }
    let tx = db.transaction()?;
    let Some(id) = resolve(&tx)? else {
        return Ok(None);
    };
    let local: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND workspace_path=?2 AND parent_id IS NULL)",
        params![id.to_string(), workspace], |row| row.get(0))?;
    if !local {
        return Ok(None);
    }
    let mut links = origins(&tx, workspace, Selection::Adjacent(id))?;
    let origin = links.remove(&id);
    let forks = links
        .into_iter()
        .map(|(session_id, link)| ForkCopy {
            session_id,
            boundary: link.boundary,
            copied_messages: link.copied_messages,
        })
        .collect();
    tx.commit()?;
    Ok(Some(SessionLineage {
        session_id: id,
        origin,
        forks,
    }))
}
