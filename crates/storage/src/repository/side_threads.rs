//! Explicitly saved /btw exchanges. These belong to the parent chat, but
//! are neither messages nor child sessions. No prompt, export, fork, title
//! search or recency query should encounter this text by following a chat.

use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{now_millis, SessionRecord, SqliteRepository, StorageError};
use StorageError::SideThreadUnavailable as Unavailable;

/// A save retains at most the same six complete exchanges as a live dialog.
pub const MAX_EXCHANGES: usize = 6;
/// No silent replacement or eviction when the chat is full.
pub const MAX_THREADS: usize = 20;
/// UTF-8 budget per saved user question.
pub const MAX_QUESTION: usize = 2048;
/// UTF-8 budget per saved answer.
pub const MAX_ANSWER: usize = 32768;

/// The exact local copy selected for an operation. Each explicit save
/// invalidates existing selections, even if it contains identical text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SideThreadKey {
    /// Stable local thread ID.
    pub id: Uuid,
    /// Single-use version for replacing or removing the saved copy.
    pub revision: Uuid,
}

/// Untrusted local text. The host must recheck the current privacy policy
/// before showing even the first question. Intentionally lacks Debug.
pub struct SideThreadSummary {
    /// Read, update and delete require this exact version.
    pub key: SideThreadKey,
    /// Unix milliseconds of the most recent explicit save.
    pub updated_at: i64,
    /// Number of saved pairs.
    pub count: usize,
    /// Absent for a damaged label. Such a row is still removable.
    pub first_question: Option<Zeroizing<String>>,
}

/// Question followed by its complete answer. No prompt excerpts, attachments
/// or intermediate activity are included.
pub type SideExchange = (Zeroizing<String>, Zeroizing<String>);

pub(super) fn ensure_tables(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_side_threads (
                id TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                revision TEXT NOT NULL, updated_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_session_side_threads_parent
               ON session_side_threads(session_id, updated_at DESC);
             CREATE TABLE IF NOT EXISTS session_side_exchanges (
                thread_id TEXT NOT NULL REFERENCES session_side_threads(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL CHECK(seq BETWEEN 0 AND 5),
                question TEXT NOT NULL, answer TEXT NOT NULL,
                PRIMARY KEY(thread_id,seq)
             );",
        )?;
    }
    Ok(())
}

fn owner(db: &Connection, expected: &SessionRecord) -> Result<(), StorageError> {
    if expected.workspace_path.trim().is_empty() || expected.parent_id.is_some() {
        return Err(Unavailable);
    }
    // Titles, recency and parent messages can legitimately advance while
    // a question is open. Never admit a moved, archived or replaced chat.
    let exists: bool = db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM sessions s
         WHERE s.id=?1 AND s.parent_id IS NULL AND s.workspace_path=?2
          AND s.created_at=?3 AND s.model_id=?4 AND s.mode=?5 {})",
            crate::archive::unarchived_filter(db)?
        ),
        params![
            expected.id.to_string(),
            expected.workspace_path,
            expected.created_at,
            expected.model_id,
            expected.mode.as_str()
        ],
        |r| r.get(0),
    )?;
    exists.then_some(()).ok_or(Unavailable)
}

fn valid(s: &str, max: usize) -> bool {
    s.len()<=max && !s.trim().is_empty() && !s.chars().any(|c|
        (c.is_control() && !matches!(c,'\t'|'\n')) ||
        matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
    )
}

fn text(row: &rusqlite::Row<'_>, col: usize, max: usize) -> Option<Zeroizing<String>> {
    let value = row.get_ref(col).ok()?.as_str().ok()?;
    valid(value, max).then(|| Zeroizing::new(value.to_owned()))
}

fn uuid(row: &rusqlite::Row<'_>, col: usize) -> Result<Uuid, StorageError> {
    let value = row.get_ref(col)?.as_str().map_err(|_| Unavailable)?;
    let id = Uuid::parse_str(value).map_err(|_| Unavailable)?;
    (id.to_string() == value).then_some(id).ok_or(Unavailable)
}

impl SqliteRepository {
    /// List only this active parent's saved questions, newest first. Do not
    /// read answers when presenting the list. Legacy read-only stores are empty.
    pub fn side_threads(
        &self,
        parent: &SessionRecord,
    ) -> Result<Vec<SideThreadSummary>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        owner(&tx, parent)?;
        if !tx.table_exists(None, "session_side_threads")? {
            return Ok(Vec::new());
        }
        let mut stmt = tx.prepare(
            "SELECT t.id,t.revision,t.updated_at,
                (SELECT count(*) FROM session_side_exchanges WHERE thread_id=t.id),
                e.question
             FROM session_side_threads t LEFT JOIN session_side_exchanges e
               ON e.thread_id=t.id AND e.seq=0
             WHERE t.session_id=?1 ORDER BY t.updated_at DESC,t.rowid DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![parent.id.to_string(), MAX_THREADS as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(SideThreadSummary {
                key: SideThreadKey {
                    id: uuid(row, 0)?,
                    revision: uuid(row, 1)?,
                },
                updated_at: row.get(2)?,
                count: usize::from(row.get::<_, u8>(3)?),
                first_question: text(row, 4, MAX_QUESTION),
            });
        }
        Ok(out)
    }

    /// Open exactly the displayed revision in one snapshot. Revalidate the
    /// content locally before rendering it or using it in a new review.
    pub fn open_side_thread(
        &self,
        parent: &SessionRecord,
        key: SideThreadKey,
    ) -> Result<Vec<SideExchange>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        owner(&tx, parent)?;
        if !tx.table_exists(None, "session_side_threads")? {
            return Err(Unavailable);
        }
        let mut stmt = tx.prepare(
            "SELECT e.seq,e.question,e.answer FROM session_side_threads t
               JOIN session_side_exchanges e ON t.id=e.thread_id
             WHERE t.session_id=?1 AND t.id=?2 AND t.revision=?3
             ORDER BY e.seq LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![
            parent.id.to_string(),
            key.id.to_string(),
            key.revision.to_string(),
            MAX_EXCHANGES as i64 + 1
        ])?;
        let mut pairs = Vec::new();
        while let Some(row) = rows.next()? {
            if pairs.len() == MAX_EXCHANGES || usize::from(row.get::<_, u8>(0)?) != pairs.len() {
                return Err(Unavailable);
            }
            pairs.push((
                text(row, 1, MAX_QUESTION).ok_or(Unavailable)?,
                text(row, 2, MAX_ANSWER).ok_or(Unavailable)?,
            ));
        }
        if pairs.is_empty() {
            return Err(Unavailable);
        }
        Ok(pairs)
    }

    /// Explicitly keep the reviewed pairs. A full chat accepts an update but
    /// never evicts a previous conversation. A stale update never creates a copy.
    pub fn save_side_thread(
        &self,
        parent: &SessionRecord,
        previous: Option<SideThreadKey>,
        pairs: &[(&str, &str)],
    ) -> Result<SideThreadKey, StorageError> {
        if pairs.is_empty()
            || pairs.len() > MAX_EXCHANGES
            || pairs
                .iter()
                .any(|(q, a)| !valid(q, MAX_QUESTION) || !valid(a, MAX_ANSWER))
        {
            return Err(Unavailable);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        owner(&tx, parent)?;
        let session = parent.id.to_string();
        let key = SideThreadKey {
            id: previous.map_or_else(Uuid::new_v4, |k| k.id),
            revision: Uuid::new_v4(),
        };
        let id = key.id.to_string();
        if let Some(old) = previous {
            let changed = tx.execute(
                "UPDATE session_side_threads SET revision=?1,updated_at=?2
                 WHERE session_id=?3 AND id=?4 AND revision=?5",
                params![
                    key.revision.to_string(),
                    now_millis(),
                    session,
                    id,
                    old.revision.to_string()
                ],
            )?;
            if changed != 1 {
                return Err(Unavailable);
            }
            tx.execute(
                "DELETE FROM session_side_exchanges WHERE thread_id=?1",
                [&id],
            )?;
        } else {
            let count = tx.query_row(
                "SELECT count(*) FROM session_side_threads WHERE session_id=?1",
                [&session],
                |row| row.get::<_, i64>(0),
            )?;
            if count >= MAX_THREADS as i64 {
                return Err(StorageError::SideThreadLimit);
            }
            tx.execute("INSERT INTO session_side_threads(id,session_id,revision,updated_at) VALUES(?1,?2,?3,?4)",params![id,session,key.revision.to_string(),now_millis()])?;
        }
        {
            let mut add=tx.prepare("INSERT INTO session_side_exchanges(thread_id,seq,question,answer) VALUES(?1,?2,?3,?4)")?;
            for (i, (question, answer)) in pairs.iter().enumerate() {
                add.execute(params![id, i as i64, question, answer])?;
            }
        }
        tx.commit()?;
        Ok(key)
    }

    /// Remove one selected version and its exchanges without changing the parent.
    pub fn delete_side_thread(
        &self,
        parent: &SessionRecord,
        key: SideThreadKey,
    ) -> Result<(), StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        owner(&tx, parent)?;
        if tx.execute(
            "DELETE FROM session_side_threads WHERE session_id=?1 AND id=?2 AND revision=?3",
            params![
                parent.id.to_string(),
                key.id.to_string(),
                key.revision.to_string()
            ],
        )? != 1
        {
            return Err(Unavailable);
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
