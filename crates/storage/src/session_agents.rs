//! Per-session primary-agent selection (T65).
//!
//! Custom primary agents (`.opencode/agents/*.md` with `mode: primary` or
//! `mode: all`) are selected **per chat**. The selection is a small additive
//! sidecar table, created with `CREATE TABLE IF NOT EXISTS` so the frozen
//! Phase 0 migration files stay untouched and existing databases upgrade in
//! place:
//!
//! ```sql
//! CREATE TABLE IF NOT EXISTS session_agents (
//!     session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
//!     agent_id   TEXT NOT NULL,
//!     updated_at INTEGER NOT NULL
//! );
//! ```
//!
//! Rows exist only for non-default agents: the default **Build** agent is
//! represented by the absence of a row, so `set_session_agent(id, None)`
//! clears it. The `sessions` table (and `sessions.model_id`) is never
//! modified: a custom agent's model override is effective at runtime only and
//! switching back to Build restores the session's own model. Deleting a
//! session cascades to its row (foreign keys are enabled on every connection).
//!
//! Timestamps follow the repository convention: Unix epoch **milliseconds**
//! (`opencode_core::now_millis()`).

use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::repository::StorageError;

/// Create the additive `session_agents` sidecar table when missing.
///
/// Called from [`crate::repository::SqliteRepository::from_connection`] on
/// every open, so old databases (and in-memory test databases) always have the
/// table without a schema-version migration.
pub fn ensure_table(connection: &Connection) -> Result<(), StorageError> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_agents (\
             session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,\
             agent_id TEXT NOT NULL,\
             updated_at INTEGER NOT NULL\
         );",
    )?;
    Ok(())
}

/// Stored agent id for `session_id`, or `None` when the session uses the
/// default Build agent (or has no row).
pub(crate) fn get_agent(
    connection: &Connection,
    session_id: Uuid,
) -> Result<Option<String>, StorageError> {
    ensure_table(connection)?;
    let row = connection
        .query_row(
            "SELECT agent_id FROM session_agents WHERE session_id = ?1",
            params![session_id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(row)
}

/// Persist `agent_id` for `session_id`, or clear the row when `None` (Build).
///
/// Returns the stored value (`None` for Build). The session must exist; a
/// missing session is [`StorageError::SessionNotFound`]. Re-selecting the
/// same agent is an idempotent upsert that does not touch `sessions.updated_at`
/// (agent switches are not transcript mutations).
pub(crate) fn set_agent(
    connection: &mut Connection,
    session_id: Uuid,
    agent_id: Option<&str>,
) -> Result<Option<String>, StorageError> {
    ensure_table(connection)?;
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let exists = transaction
        .query_row(
            "SELECT 1 FROM sessions WHERE id = ?1",
            params![session_id.to_string()],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        return Err(StorageError::SessionNotFound(session_id));
    }
    let stored = set_on(&transaction, session_id, agent_id)?;
    transaction.commit()?;
    Ok(stored)
}

pub(crate) fn set_on(
    transaction: &rusqlite::Transaction<'_>,
    session_id: Uuid,
    agent_id: Option<&str>,
) -> Result<Option<String>, StorageError> {
    let stored = match agent_id {
        Some(agent_id) => {
            transaction.execute(
                "INSERT INTO session_agents (session_id, agent_id, updated_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(session_id) DO UPDATE SET \
                     agent_id = excluded.agent_id, updated_at = excluded.updated_at",
                params![
                    session_id.to_string(),
                    agent_id,
                    opencode_core::now_millis()
                ],
            )?;
            Some(agent_id.to_owned())
        }
        None => {
            transaction.execute(
                "DELETE FROM session_agents WHERE session_id = ?1",
                params![session_id.to_string()],
            )?;
            None
        }
    };
    // A trigger may ignore a statement while returning success. Never
    // tell the host that it can change runners unless the choice is visible.
    if get_agent(transaction, session_id)? != stored {
        return Err(StorageError::InvalidData {
            column: "session_agents.agent_id",
            value: "could not save the selected primary".into(),
        });
    }
    Ok(stored)
}
