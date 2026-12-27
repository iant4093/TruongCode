//! An explicit variant is local to one primary agent in one chat. An
//! absent choice inherits the runtime preference. A stored NULL requests
//! the provider default even when the runtime has a non-default preference.

use opencode_core::{now_millis, ReasoningEffort};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::repository::{select_session, SessionRecord, SqliteRepository, StorageError};

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_efforts (
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 agent_id TEXT NOT NULL,
                 effective_model TEXT NOT NULL,
                 effort TEXT,
                 PRIMARY KEY(session_id, agent_id)
             ) WITHOUT ROWID;
             CREATE TRIGGER IF NOT EXISTS forget_session_efforts_on_change
             AFTER UPDATE OF model_id, workspace_path, parent_id ON sessions
             WHEN OLD.model_id IS NOT NEW.model_id
               OR OLD.workspace_path IS NOT NEW.workspace_path
               OR OLD.parent_id IS NOT NEW.parent_id
             BEGIN
                 DELETE FROM session_efforts WHERE session_id = OLD.id;
                 SELECT RAISE(ABORT, 'session effort reset failed')
                 WHERE EXISTS (SELECT 1 FROM session_efforts WHERE session_id = OLD.id);
             END;",
        )?;
    }
    Ok(())
}

// A read-only client can stay open while another process upgrades the
// database. Check the live schema so its first new choice becomes visible.
fn available(db: &Connection) -> Result<bool, StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(true);
    }
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master
                        WHERE type = 'table' AND name = 'session_efforts')",
        [],
        |row| row.get(0),
    )?)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.chars().any(char::is_control)
}

// Re-read the persisted scope under the same transaction. A title, mode or
// transcript change is independent of the selection and must survive it.
fn primary(
    db: &Connection,
    session: &SessionRecord,
) -> Result<Option<SessionRecord>, StorageError> {
    if session.parent_id.is_some() || session.workspace_path.trim().is_empty() {
        return Ok(None);
    }
    Ok(select_session(db, session.id)?.filter(|live| {
        live.parent_id.is_none()
            && live.created_at == session.created_at
            && live.workspace_path == session.workspace_path
            && live.model_id == session.model_id
    }))
}

fn selected_agent(db: &Connection, id: Uuid, expected: &str) -> Result<bool, StorageError> {
    Ok(valid_id(expected)
        && crate::session_agents::get_agent(db, id)?
            .as_deref()
            .unwrap_or("build")
            == expected)
}

fn current(
    db: &Connection,
    session: &SessionRecord,
    agent: &str,
    effective_model: &str,
) -> Result<bool, StorageError> {
    Ok(valid_id(effective_model)
        && (agent != "build" || effective_model == session.model_id)
        && primary(db, session)?.is_some()
        && selected_agent(db, session.id, agent)?)
}

fn store(
    db: &Transaction<'_>,
    session: Uuid,
    agent: &str,
    effective_model: &str,
    effort: Option<ReasoningEffort>,
) -> Result<(), StorageError> {
    let changed = db.execute(
        "INSERT INTO session_efforts (session_id, agent_id, effective_model, effort)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(session_id, agent_id) DO UPDATE SET
             effective_model = excluded.effective_model, effort = excluded.effort",
        params![
            session.to_string(),
            agent,
            effective_model,
            effort.map(ReasoningEffort::as_str)
        ],
    )?;
    if changed != 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed).into());
    }
    Ok(())
}

pub(crate) fn set_on(
    tx: &Transaction<'_>,
    session: &SessionRecord,
    agent: &str,
    effective_model: &str,
    effort: Option<ReasoningEffort>,
) -> Result<(), StorageError> {
    if !current(tx, session, agent, effective_model)? {
        return Err(StorageError::SessionNotFound(session.id));
    }
    store(tx, session.id, agent, effective_model, effort)
}

impl SqliteRepository {
    /// Return the selected primary's exact-model effort. Outer None means
    /// inherit the configured preference, Some(None) means provider default.
    /// A stale or out-of-scope session has no applicable selection.
    pub fn session_effort(
        &self,
        session: &SessionRecord,
        agent: &str,
        effective_model: &str,
    ) -> Result<Option<Option<ReasoningEffort>>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if !available(&tx)? || !current(&tx, session, agent, effective_model)? {
            return Ok(None);
        }
        let choice = tx
            .query_row(
                "SELECT effort FROM session_efforts
                 WHERE session_id = ?1 AND agent_id = ?2 AND effective_model = ?3",
                params![session.id.to_string(), agent, effective_model],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        tx.commit()?;
        match choice {
            None => Ok(None),
            Some(None) => Ok(Some(None)),
            Some(Some(raw)) => {
                let effort =
                    ReasoningEffort::parse(&raw).ok_or_else(|| StorageError::InvalidData {
                        column: "session_efforts.effort",
                        value: "unknown effort".into(),
                    })?;
                Ok(Some(Some(effort)))
            }
        }
    }

    /// Remember a selection for the active primary without changing the
    /// transcript timestamp. The caller resolves and validates any custom
    /// model override against the live catalog before writing it.
    pub fn set_session_effort(
        &self,
        session: &SessionRecord,
        agent: &str,
        effective_model: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        set_on(&tx, session, agent, effective_model, effort)?;
        tx.commit()?;
        Ok(())
    }

    /// Switch the displayed primary only if the chat still belongs to
    /// the workspace, model and primary seen when opening the picker.
    pub fn select_session_agent(
        &self,
        session: &SessionRecord,
        expected_agent: &str,
        next_agent: Option<&str>,
    ) -> Result<(), StorageError> {
        if next_agent.is_some_and(|value| !valid_id(value) || value == "build") {
            return Err(StorageError::InvalidData {
                column: "session_agents.agent_id",
                value: "invalid primary selection".into(),
            });
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if primary(&tx, session)?.is_none() || !selected_agent(&tx, session.id, expected_agent)? {
            return Err(StorageError::SessionNotFound(session.id));
        }
        crate::session_agents::set_on(&tx, session.id, next_agent)?;
        tx.commit()?;
        Ok(())
    }

    /// Change the chat's model while keeping the selected primary. Callers
    /// must resolve that primary against the new route before committing.
    /// The model and an optional explicit effort share one transaction.
    /// None makes no effort selection (a model change resets old choices),
    /// Some(None) requests the provider default. Setting effort alone does
    /// not update recency or clear another primary's choice.
    pub fn change_primary_model(
        &self,
        expected: &SessionRecord,
        agent: &str,
        model_id: &str,
        effort: Option<Option<ReasoningEffort>>,
    ) -> Result<SessionRecord, StorageError> {
        if !valid_id(model_id) {
            return Err(StorageError::InvalidData {
                column: "sessions.model_id",
                value: "invalid model id".into(),
            });
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut live = primary(&tx, expected)?.ok_or(StorageError::SessionNotFound(expected.id))?;
        if !selected_agent(&tx, live.id, agent)? {
            return Err(StorageError::SessionNotFound(live.id));
        }
        if live.model_id != model_id {
            live.model_id = model_id.to_owned();
            live.updated_at = now_millis().max(live.updated_at.saturating_add(1));
            Self::write_session_fields(&tx, &live)?;
        }
        if let Some(choice) = effort {
            store(&tx, live.id, agent, model_id, choice)?;
        }
        if !current(&tx, &live, agent, model_id)? {
            return Err(StorageError::SessionNotFound(live.id));
        }
        tx.commit()?;
        Ok(live)
    }

    /// Select a chat model and return to the Build primary in one commit.
    /// The chat's read-only mode, if any, is preserved. Choosing a preset
    /// on the current model also clears previous primary-agent choices.
    pub fn select_session_model(
        &self,
        session: &SessionRecord,
        model_id: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<SessionRecord, StorageError> {
        self.select_session_model_for(session, model_id, effort, None)
    }

    /// Also check the original primary for a picker or remote request.
    /// Callers that are not tied to a displayed agent can omit this check.
    pub fn select_session_model_for(
        &self,
        session: &SessionRecord,
        model_id: &str,
        effort: Option<ReasoningEffort>,
        expected_agent: Option<&str>,
    ) -> Result<SessionRecord, StorageError> {
        if !valid_id(model_id) {
            return Err(StorageError::InvalidData {
                column: "sessions.model_id",
                value: "invalid model id".into(),
            });
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut live = primary(&tx, session)?.ok_or(StorageError::SessionNotFound(session.id))?;
        if let Some(agent) = expected_agent {
            if !selected_agent(&tx, session.id, agent)? {
                return Err(StorageError::SessionNotFound(session.id));
            }
        }
        live.model_id = model_id.to_owned();
        live.updated_at = now_millis().max(live.updated_at.saturating_add(1));
        Self::write_session_fields(&tx, &live)?;
        let id = live.id.to_string();
        tx.execute("DELETE FROM session_agents WHERE session_id = ?1", [&id])?;
        tx.execute("DELETE FROM session_efforts WHERE session_id = ?1", [&id])?;
        // A trigger can silently ignore a delete while reporting success.
        let cleared = tx.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM session_agents WHERE session_id = ?1)
                AND NOT EXISTS (SELECT 1 FROM session_efforts WHERE session_id = ?1)",
            [&id],
            |row| row.get::<_, bool>(0),
        )?;
        if !cleared {
            return Err(StorageError::InvalidData {
                column: "session_efforts.session_id",
                value: "could not clear the previous selection".into(),
            });
        }
        store(&tx, live.id, "build", model_id, effort)?;
        tx.commit()?;
        Ok(live)
    }
}

// Only native same-workspace, same-model primary forks reach this helper.
// Imported messages never create preferences.
pub(crate) fn copy(tx: &Transaction<'_>, source: Uuid, fork: Uuid) -> Result<(), StorageError> {
    let source = source.to_string();
    let expected: i64 = tx.query_row(
        "SELECT COUNT(*) FROM session_efforts WHERE session_id = ?1",
        [&source],
        |row| row.get(0),
    )?;
    let changed = tx.execute(
        "INSERT INTO session_efforts (session_id, agent_id, effective_model, effort)
         SELECT ?2, agent_id, effective_model, effort FROM session_efforts
         WHERE session_id = ?1",
        params![source, fork.to_string()],
    )?;
    if usize::try_from(expected) != Ok(changed) {
        return Err(rusqlite::Error::StatementChangedRows(changed).into());
    }
    Ok(())
}
