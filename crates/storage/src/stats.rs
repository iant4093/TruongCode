//! Read-only local usage. Query message metadata, step accounting and tool
//! names only. No transcript rehydration, attachment decoding or migrations.
use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};
use serde::Serialize;

use crate::repository::StorageError;

/// Durable per-step counters. Keep cache accounting separate: some providers
/// include cached reads in their reported input while others exclude them.
#[derive(Default, Debug, Serialize)]
pub struct Usage {
    pub steps: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Serialize)]
pub struct ModelUsage {
    pub model_id: String,
    #[serde(flatten)]
    pub usage: Usage,
}

#[derive(Debug, Serialize)]
pub struct ToolUsage {
    pub name: String,
    pub calls: u64,
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub sessions: u64,
    pub subagents: u64,
    pub user_messages: u64,
    pub assistant_messages: u64,
    pub active_days: u64,
    pub usage: Usage,
    pub tool_calls: u64,
    pub models: Vec<ModelUsage>,
    pub tools: Vec<ToolUsage>,
}

// Imported IDs can be arbitrary user data. Keep terminal escape sequences,
// URLs, whitespace and long strings out of every stats surface.
fn identifier(raw: String) -> String {
    if raw.is_empty()
        || raw.len() > 256
        || raw.contains("://")
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/~:+".contains(&b))
    {
        return "[other]".into();
    }
    raw
}

fn count(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let n: i64 = row.get(index)?;
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
}

/// Report messages in the half-open UTC millisecond window. A missing database
/// is an empty account. None selects every workspace, including child sessions.
pub fn read_stats(
    path: &Path,
    workspace: Option<&str>,
    from: i64,
    to: i64,
) -> Result<Stats, StorageError> {
    if !path.try_exists()? {
        return Ok(Stats::default());
    }
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let tx = db.transaction()?;
    let window = params![workspace, from, to];
    let mut stats = tx.query_row(
        "SELECT count(DISTINCT CASE WHEN s.parent_id IS NULL THEN s.id END),
                count(DISTINCT CASE WHEN s.parent_id IS NOT NULL THEN s.id END),
                count(CASE WHEN m.role='user' THEN 1 END),
                count(CASE WHEN m.role='assistant' THEN 1 END),
                count(DISTINCT m.created_at / 86400000)
         FROM sessions s JOIN messages m ON s.id=m.session_id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role IN ('user','assistant')",
        window,
        |row| {
            Ok(Stats {
                sessions: count(row, 0)?,
                subagents: count(row, 1)?,
                user_messages: count(row, 2)?,
                assistant_messages: count(row, 3)?,
                active_days: count(row, 4)?,
                ..Stats::default()
            })
        },
    )?;

    // Only step_meta can include model usage. Tool results may carry
    // multi-megabyte images, so count assistant calls, never scan results.
    let mut query = tx.prepare(
        "SELECT json_extract(p.payload_json,'$.model_id') AS model,count(*),
                sum(coalesce(json_extract(p.payload_json,'$.input_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.output_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.cache_read_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.cache_write_tokens'),0)),
                total(json_extract(p.payload_json,'$.cost_usd'))
         FROM sessions s JOIN messages m ON s.id=m.session_id JOIN message_parts p ON p.message_id=m.id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role='assistant' AND p.kind='step_meta'
         GROUP BY model ORDER BY count(*) DESC,model")?;
    let rows = query.query_map(window, |row| {
        Ok(ModelUsage {
            model_id: identifier(row.get(0)?),
            usage: Usage {
                steps: count(row, 1)?,
                input_tokens: count(row, 2)?,
                output_tokens: count(row, 3)?,
                cache_read_tokens: count(row, 4)?,
                cache_write_tokens: count(row, 5)?,
                cost_usd: row.get(6)?,
            },
        })
    })?;
    for row in rows {
        let model = row?;
        let usage = &mut stats.usage;
        usage.steps += model.usage.steps;
        usage.input_tokens += model.usage.input_tokens;
        usage.output_tokens += model.usage.output_tokens;
        usage.cache_read_tokens += model.usage.cache_read_tokens;
        usage.cache_write_tokens += model.usage.cache_write_tokens;
        usage.cost_usd += model.usage.cost_usd;
        stats.models.push(model);
    }

    let mut query = tx.prepare(
        "SELECT json_extract(p.payload_json,'$.name') AS tool,count(*)
         FROM sessions s JOIN messages m ON s.id=m.session_id JOIN message_parts p ON p.message_id=m.id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role='assistant' AND p.kind='tool_call'
         GROUP BY tool ORDER BY count(*) DESC,tool")?;
    let rows = query.query_map(window, |row| {
        Ok(ToolUsage {
            name: identifier(row.get(0)?),
            calls: count(row, 1)?,
        })
    })?;
    for row in rows {
        let tool = row?;
        stats.tool_calls += tool.calls;
        stats.tools.push(tool);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{NewSession, SqliteRepository};
    use opencode_core::{Message, MessagePart, Role};

    #[test]
    fn stats_ignore_opaque_parts_untrusted_roles_and_unsafe_display_labels() {
        let lab = tempfile::tempdir().unwrap();
        let path = lab.path().join("stats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let session = db
            .create_session(&NewSession::new("/scope", "base"))
            .unwrap();
        db.append_message(&Message::new(
            session.id,
            Role::User,
            vec![
                MessagePart::text("irrelevant"),
                MessagePart::step_meta("forged", 42, 42, 42, 42, 99.0),
                MessagePart::tool_call("call", "forged", serde_json::json!({})),
            ],
            10,
        ))
        .unwrap();
        db.append_message(&Message::new(
            session.id,
            Role::Assistant,
            vec![
                MessagePart::step_meta("malicious\nmodel", 1, 2, 3, 4, 0.25),
                MessagePart::tool_call("call", "\u{1b}[2J", serde_json::json!({})),
            ],
            11,
        ))
        .unwrap();
        let version = {
            let connection = db.lock().unwrap();
            // Corrupt only an unrelated text part. A transcript loader or
            // unfiltered JSON expression would fail before reaching the usage.
            connection
                .execute(
                    "UPDATE message_parts SET payload_json='not json' WHERE kind='text'",
                    [],
                )
                .unwrap();
            connection
                .query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let report = read_stats(&path, Some("/scope"), 10, 12).unwrap();
        assert_eq!(report.usage.steps, 1);
        assert_eq!(report.tool_calls, 1);
        assert_eq!(report.usage.cost_usd, 0.25);
        assert_eq!(report.models[0].model_id, "[other]");
        assert_eq!(report.tools[0].name, "[other]");
        assert_eq!(
            read_stats(&path, Some("/scope"), 10, 11)
                .unwrap()
                .usage
                .steps,
            0
        );
        assert_eq!(
            db.lock()
                .unwrap()
                .query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            version
        );
    }
}
