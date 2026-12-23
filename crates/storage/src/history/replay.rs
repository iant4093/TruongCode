//! Rewind must still validate every message, including off-screen files and
//! compacted rows, even for a terminal showing only a short tail.
use super::{
    digest_dirs, starts_turn, HistoryError, Message, RewindWindow, SessionRecord, SqliteRepository,
};
use crate::repository::{decode_message_rows, select_session, visit_messages_on};
use rusqlite::{params, Connection, Transaction};
use uuid::Uuid;

pub(super) struct Boundary {
    pub id: Uuid,
    pub starts: bool,
}

impl From<&Message> for Boundary {
    fn from(message: &Message) -> Self {
        Self {
            id: message.id,
            starts: starts_turn(message),
        }
    }
}

pub(super) struct Scan {
    pub history: blake3::Hash,
    pub index: Vec<Boundary>,
    pub visible: Vec<Message>,
}

pub(super) fn scan(db: &Connection, id: Uuid, retain: usize) -> Result<Scan, HistoryError> {
    let start = if retain == 0 {
        usize::MAX
    } else {
        let total: i64 = db.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )?;
        usize::try_from(total)
            .ok()
            .and_then(|total| total.checked_sub(retain))
            .ok_or(HistoryError::StalePlan)?
    };
    let mut visible = Vec::new();
    let mut index = Vec::new();
    // Preserve the exact JSON array encoding used by history_revision. Do not
    // preallocate based on a caller-provided count, or keep a second transcript.
    let mut digest = blake3::Hasher::new();
    digest.update(b"[");
    visit_messages_on(db, id, |message| {
        if !index.is_empty() {
            digest.update(b",");
        }
        serde_json::to_writer(&mut digest, &message)?;
        index.push(Boundary::from(&message));
        if index.len() > start {
            visible.push(message);
        }
        Ok(())
    })?;
    if visible.len() != retain {
        return Err(HistoryError::StalePlan);
    }
    digest.update(b"]");
    let history = digest_dirs(db, id, digest)?;
    Ok(Scan {
        history,
        index,
        visible,
    })
}

pub(super) fn archived(db: &Connection, id: Uuid) -> Result<bool, HistoryError> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
        [id.to_string()],
        |row| row.get(0),
    )?)
}

impl SqliteRepository {
    /// Reload exactly the previously displayed suffix after a successful Redo.
    /// This is a display check, separate from the full history check performed
    /// during restoration. All roles count, even if the window ends on a tool.
    pub fn replay_reviewed_window(
        &self,
        expected: &SessionRecord,
        window: &RewindWindow,
    ) -> Result<Vec<Message>, HistoryError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        if expected.parent_id.is_some()
            || select_session(&tx, expected.id)?.as_ref() != Some(expected)
            || archived(&tx, expected.id)?
        {
            return Err(HistoryError::StalePlan);
        }
        let messages = suffix(&tx, expected.id, window.count)?;
        if !window.matches(&messages) {
            return Err(HistoryError::StalePlan);
        }
        tx.commit()?;
        Ok(messages)
    }
}

fn suffix(tx: &Transaction<'_>, id: Uuid, count: usize) -> Result<Vec<Message>, HistoryError> {
    // Resolve the first visible sequence through the (session_id, seq) index
    // before joining parts. Sequence numbers need not be contiguous.
    let offset = count
        .checked_sub(1)
        .and_then(|n| i64::try_from(n).ok())
        .ok_or(HistoryError::StalePlan)?;
    let mut statement = tx.prepare(
        "SELECT m.id, m.role, m.created_at, p.kind, p.payload_json
           FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id
          WHERE m.session_id=?1 AND m.seq >= (
              SELECT seq FROM messages WHERE session_id=?1 ORDER BY seq DESC LIMIT 1 OFFSET ?2
          )
          ORDER BY m.seq ASC, p.seq ASC",
    )?;
    Ok(decode_message_rows(
        id,
        &mut statement,
        params![id.to_string(), offset],
    )?)
}

#[cfg(test)]
mod tests;
