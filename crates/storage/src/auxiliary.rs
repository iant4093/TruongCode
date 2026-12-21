//! Append-only usage of provider requests that do not have a chat step.
//! Identifiers are independent of messages so forks cannot repeat a charge.

use crate::repository::StorageError;
use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage};
use rusqlite::{params, Connection};

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_auxiliary_usage (
             id TEXT PRIMARY KEY,
             session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
             created_at INTEGER NOT NULL,
             kind TEXT NOT NULL CHECK(kind IN ('title','compaction')),
             model_id TEXT NOT NULL,
             input_tokens INTEGER NOT NULL CHECK(input_tokens >= 0),
             output_tokens INTEGER NOT NULL CHECK(output_tokens >= 0),
             cache_read_tokens INTEGER NOT NULL CHECK(cache_read_tokens >= 0),
             cache_write_tokens INTEGER NOT NULL CHECK(cache_write_tokens >= 0),
             cost_usd REAL NOT NULL CHECK(cost_usd >= 0)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS auxiliary_usage_by_session
             ON session_auxiliary_usage(session_id,created_at);
         CREATE INDEX IF NOT EXISTS auxiliary_usage_by_time
             ON session_auxiliary_usage(created_at);",
    )?;
    Ok(())
}

pub(crate) fn record(db: &Connection, row: &AuxiliaryUsage) -> Result<(), StorageError> {
    if !row.cost_usd.is_finite() || row.cost_usd < 0.0 {
        return Err(StorageError::InvalidData {
            column: "cost_usd",
            value: "invalid charge".into(),
        });
    }
    let kind = match row.kind {
        AuxiliaryKind::Title => "title",
        AuxiliaryKind::Compaction => "compaction",
    };
    // A detached request may outlive deletion. Never recreate the session,
    // update its recency, or write orphaned counts.
    db.execute(
        "INSERT INTO session_auxiliary_usage
            (id,session_id,created_at,kind,model_id,input_tokens,output_tokens,
             cache_read_tokens,cache_write_tokens,cost_usd)
         SELECT ?1,id,?3,?4,?5,?6,?7,?8,?9,?10 FROM sessions WHERE id=?2
         ON CONFLICT(id) DO NOTHING",
        params![
            row.id.to_string(),
            row.session_id.to_string(),
            row.created_at,
            kind,
            row.model_id,
            row.usage.input_tokens,
            row.usage.output_tokens,
            row.usage.cache_read_tokens,
            row.usage.cache_write_tokens,
            row.cost_usd
        ],
    )?;
    Ok(())
}
