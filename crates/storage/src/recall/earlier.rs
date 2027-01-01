//! Read exact text omitted by a saved compaction. This capability is never
//! granted by listing the current session or supplying its UUID.
use super::{RecallStart, RecallView, RecallWindow, Scope};
use crate::repository::{SqliteRepository, StorageError};
use opencode_core::MessagePart;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

/// Opaque identity of the earlier text. Capture before asking the user.
/// New live messages are fine. A new compaction, move, rewind or rewrite
/// must not silently change the portion being read.
#[derive(PartialEq)]
pub struct EarlierHistory {
    workspace: String,
    caller: Uuid,
    created_at: i64,
    generation: Uuid,
    cutoff: Uuid,
    through: i64,
    revision: blake3::Hash,
}

impl SqliteRepository {
    /// Identify the compacted text without returning transcript contents.
    pub fn earlier_history(
        &self,
        workspace: &str,
        caller: Uuid,
    ) -> Result<EarlierHistory, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let earlier = identify(&tx, workspace, caller)?;
        tx.commit()?;
        Ok(earlier)
    }

    /// Recheck the reviewed boundary and retrieve both sides of the anchor
    /// from the same snapshot. No tools, summaries or worker history.
    pub fn earlier_view(
        &self,
        earlier: &EarlierHistory,
        start: RecallStart,
        view: RecallView,
    ) -> Result<RecallWindow, StorageError> {
        let (limit, calls, range) = view.settings();
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if calls || identify(&tx, &earlier.workspace, earlier.caller)? != *earlier {
            return Err(StorageError::SessionNotFound(earlier.caller));
        }
        let mut scope = Scope::new(
            &tx,
            &earlier.workspace,
            earlier.caller,
            earlier.caller,
            false,
            false,
            range,
        );
        scope.through = Some(earlier.through);
        let page = scope.window(start, limit)?;
        tx.commit()?;
        Ok(page)
    }
}

fn identify(
    db: &Connection,
    workspace: &str,
    caller: Uuid,
) -> Result<EarlierHistory, StorageError> {
    let unavailable = || StorageError::SessionNotFound(caller);
    let created_at = db.query_row(
        "SELECT created_at FROM sessions WHERE id=?1 AND workspace_path=?2 AND parent_id IS NULL",
        params![caller.to_string(),workspace], |r| r.get(0)
    ).optional()?.ok_or_else(unavailable)?;

    // Match the runner's ordering. A later saved summary supersedes a native
    // checkpoint. Only use the validated boundary, never the provider data.
    let native = crate::native_compaction::load_on(db, caller)
        .map_err(|_| unavailable())?
        .map(|v| v.boundary);
    let seq = |id: Uuid| -> Result<i64, StorageError> {
        db.query_row(
            "SELECT seq FROM messages WHERE id=?1 AND session_id=?2",
            params![id.to_string(), caller.to_string()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(unavailable)
    };
    let tail = native
        .as_ref()
        .map(|b| seq(b.tail))
        .transpose()?
        .unwrap_or(-1);
    let marker = db
        .query_row(
            "SELECT p.id,m.seq,m.role,
           CASE WHEN length(CAST(p.payload_json AS BLOB))<=1048576 THEN p.payload_json END
         FROM messages m JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.seq>?2 AND p.kind='compaction'
         ORDER BY m.seq DESC, p.seq DESC LIMIT 1",
            params![caller.to_string(), tail],
            |r| {
                Ok((
                    super::row_id(r)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let (generation, cutoff, through) = if let Some((id, position, role, payload)) = marker {
        let Some(MessagePart::Compaction {
            compacted_up_to_message_id: cutoff,
            ..
        }) = payload.and_then(|s| serde_json::from_str(&s).ok())
        else {
            return Err(unavailable());
        };
        let through = seq(cutoff)?;
        if role != "user" || through >= position {
            return Err(unavailable());
        }
        (id, cutoff, through)
    } else {
        let b = native.ok_or_else(unavailable)?;
        (b.id, b.cutoff, seq(b.cutoff)?)
    };

    // Message rewrites replace part IDs even when the timestamp and message
    // ID stay the same. Bind those IDs without reading any message text.
    let mut statement = db.prepare_cached(
        "SELECT p.id FROM messages m JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.seq<=?2 AND m.role IN ('user','assistant') AND p.kind='text'
         ORDER BY m.seq,p.seq LIMIT 100001",
    )?;
    let mut rows = statement.query(params![caller.to_string(), through])?;
    let mut digest = blake3::Hasher::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        digest.update(super::row_id(row)?.as_bytes());
        count += 1;
    }
    if !(1..=100_000).contains(&count) {
        return Err(unavailable());
    }
    Ok(EarlierHistory {
        workspace: workspace.to_owned(),
        caller,
        created_at,
        generation,
        cutoff,
        through,
        revision: digest.finalize(),
    })
}

#[cfg(test)]
mod tests;
