//! User-authored objectives belong to a primary chat in a single workspace.
//! Running a turn is a live user decision, never a persisted property.

use std::fmt;

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use uuid::Uuid;

use super::{SessionRecord, SqliteRepository, StorageError};

/// Local goal and progress. A revision identifies exactly one saved version.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionGoal {
    /// Caller-generated, fresh, non-nil identifier on every write.
    pub revision: Uuid,
    /// Nonblank objective of up to 4,000 Unicode scalar values.
    pub objective: String,
    /// Rounds already taken, at most 50.
    pub rounds: u32,
    /// Consecutive stalled rounds, at most three.
    pub stalls: u32,
    /// Whether the objective has been completed.
    pub complete: bool,
    /// Optional progress or stop explanation, at most 512 Unicode scalar values.
    pub reason: String,
}

impl fmt::Debug for SessionGoal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionGoal")
            .field("revision", &self.revision)
            .field("objective", &"<redacted>")
            .field("rounds", &self.rounds)
            .field("stalls", &self.stalls)
            .field("complete", &self.complete)
            .field("reason", &"<redacted>")
            .finish()
    }
}

pub(super) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        // Older clients can move sessions too. Invalidate the goal in the
        // same statement, including when a move later rolls back.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_goals (
                 session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                 revision TEXT NOT NULL,
                 objective TEXT NOT NULL,
                 rounds INTEGER NOT NULL CHECK(rounds BETWEEN 0 AND 50),
                 stalls INTEGER NOT NULL CHECK(stalls BETWEEN 0 AND 3),
                 complete INTEGER NOT NULL CHECK(complete IN (0, 1)),
                 reason TEXT NOT NULL
             ) WITHOUT ROWID;
             CREATE TRIGGER IF NOT EXISTS forget_session_goal_on_change
             AFTER UPDATE OF workspace_path, created_at, parent_id ON sessions
             WHEN OLD.workspace_path IS NOT NEW.workspace_path
               OR OLD.created_at IS NOT NEW.created_at
               OR OLD.parent_id IS NOT NEW.parent_id
             BEGIN
                 DELETE FROM session_goals WHERE session_id = OLD.id;
                 SELECT RAISE(ABORT, 'session goal reset failed')
                 WHERE EXISTS (SELECT 1 FROM session_goals WHERE session_id = OLD.id);
             END;",
        )?;
    }
    Ok(())
}

fn invalid() -> StorageError {
    StorageError::InvalidData {
        column: "session_goals",
        value: "<redacted>".into(),
    }
}

fn valid_text(text: &str, limit: usize) -> bool {
    text.len() <= 4 * limit
        && text.chars().count() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
}

impl SessionGoal {
    fn validate(&self) -> Result<(), StorageError> {
        if self.revision.is_nil()
            || self.rounds > 50
            || self.stalls > 3
            || !valid_text(&self.objective, 4000)
            || self.objective.trim().is_empty()
            || !valid_text(&self.reason, 512)
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn read(row: &Row<'_>) -> Result<Self, StorageError> {
        let goal = Self {
            revision: Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|_| invalid())?,
            objective: row.get(1)?,
            rounds: row.get(2)?,
            stalls: row.get(3)?,
            complete: match row.get::<_, i64>(4)? {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            },
            reason: row.get(5)?,
        };
        goal.validate()?;
        Ok(goal)
    }
}

fn primary(owner: &SessionRecord) -> bool {
    owner.parent_id.is_none() && !owner.workspace_path.trim().is_empty()
}

impl SqliteRepository {
    /// Read a goal for the exact local primary chat. A model or mode
    /// change leaves the goal visible. An obsolete owner sees no goal.
    pub fn session_goal(&self, owner: &SessionRecord) -> Result<Option<SessionGoal>, StorageError> {
        if !primary(owner) {
            return Ok(None);
        }
        let db = self.lock()?;
        Self::lookup_goal(&db, owner)
    }

    /// Read a primary chat and its goal in one SQLite snapshot. An absent
    /// or child chat is distinct from an existing chat without a goal. A
    /// detached title write must not split the two reads across versions.
    pub fn session_goal_snapshot(
        &self,
        id: Uuid,
    ) -> Result<Option<(SessionRecord, Option<SessionGoal>)>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let Some(owner) = super::select_session(&tx, id)?.filter(primary) else {
            return Ok(None);
        };
        let goal = Self::lookup_goal(&tx, &owner)?;
        tx.commit()?;
        Ok(Some((owner, goal)))
    }

    fn lookup_goal(
        db: &Connection,
        owner: &SessionRecord,
    ) -> Result<Option<SessionGoal>, StorageError> {
        // A writer can upgrade a legacy database while a read-only
        // connection is open. Query the live schema instead of its cache.
        if db.is_readonly(rusqlite::MAIN_DB)?
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master
                               WHERE type='table' AND name='session_goals')",
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        let mut query = db.prepare_cached(
            "SELECT g.revision, g.objective, g.rounds, g.stalls, g.complete, g.reason
             FROM sessions s JOIN session_goals g ON g.session_id=s.id
             WHERE s.id=?1 AND s.parent_id IS NULL AND s.created_at=?2 AND s.workspace_path=?3",
        )?;
        let mut rows = query.query(params![
            owner.id.to_string(),
            owner.created_at,
            owner.workspace_path
        ])?;
        rows.next()?.map(SessionGoal::read).transpose()
    }

    /// Save or remove a goal only if the primary chat still has the given
    /// identity, mode, model and goal revision. A missing expected revision
    /// requires absence. Every replacement must supply a fresh revision.
    /// Returns false for stale requests, including calls on a worker chat.
    pub fn compare_exchange_goal(
        &self,
        owner: &SessionRecord,
        expected: Option<Uuid>,
        next: Option<&SessionGoal>,
    ) -> Result<bool, StorageError> {
        if !primary(owner) {
            return Ok(false);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !exchange(&tx, owner, expected, next)? {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }
}

// The caller reserves the writer lock before checking the current version.
// A reviewed prompt can participate in this same transaction.
pub(super) fn exchange(
    tx: &Transaction<'_>,
    owner: &SessionRecord,
    expected: Option<Uuid>,
    next: Option<&SessionGoal>,
) -> Result<bool, StorageError> {
    if !primary(owner) {
        return Ok(false);
    }
    let id = owner.id.to_string();
    // The outer option is the owning chat. The inner option is the
    // current goal. A vanished chat can never satisfy an absent goal.
    let current: Option<Option<String>> = tx
        .query_row(
            "SELECT g.revision FROM sessions s LEFT JOIN session_goals g ON g.session_id=s.id
             WHERE s.id=?1 AND s.parent_id IS NULL AND s.created_at=?2 AND s.workspace_path=?3
               AND s.mode=?4 AND s.model_id=?5",
            params![
                id,
                owner.created_at,
                owner.workspace_path,
                owner.mode.as_str(),
                owner.model_id
            ],
            |row| row.get(0),
        )
        .optional()?;
    if current != Some(expected.map(|revision| revision.to_string())) {
        return Ok(false);
    }
    let written = if let Some(next) = next {
        next.validate()?;
        if Some(next.revision) == expected {
            return Err(invalid());
        }
        tx.execute(
            "INSERT INTO session_goals (session_id, revision, objective, rounds, stalls, complete, reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(session_id) DO UPDATE SET
                 revision=excluded.revision, objective=excluded.objective, rounds=excluded.rounds,
                 stalls=excluded.stalls, complete=excluded.complete, reason=excluded.reason",
            params![
                id,
                next.revision.to_string(),
                next.objective,
                next.rounds,
                next.stalls,
                next.complete,
                next.reason
            ],
        )?
    } else {
        tx.execute("DELETE FROM session_goals WHERE session_id=?1", [id])?
    };
    if written != usize::from(next.is_some() || expected.is_some()) {
        return Err(invalid());
    }
    Ok(true)
}
