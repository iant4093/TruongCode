//! Read-only local usage. Query message metadata, step accounting and tool
//! names only. No transcript rehydration, attachment decoding or migrations.
//! A known fork copy belongs to chat history, never to new local activity.
//! History predating explicit copy markers retains the original accounting.
use std::{
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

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
    /// Cache tokens from steps with no reported input total. Gateways can
    /// mix cache-only steps with ordinary inclusive input in the same chat.
    #[serde(skip)]
    pub cache_only_tokens: u64,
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
    /// Ordered UTC epoch day and assistant message count, restricted to workspace scans.
    #[serde(skip)]
    pub activity: Vec<(i64, u64)>,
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

/// One cancellable read. It owns a dedicated read-only connection so a
/// keyboard interrupt never stops writes or another report on the same file.
#[derive(Default)]
pub struct StatsScan {
    cancelled: AtomicBool,
    interrupt: OnceLock<rusqlite::InterruptHandle>,
}

impl StatsScan {
    /// Cancel a queued or running workspace report.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(handle) = self.interrupt.get() {
            handle.interrupt();
        }
    }

    fn check(&self) -> Result<(), StorageError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        Ok(())
    }

    /// Gather daily activity and usage together in the same SQLite snapshot.
    /// A fresh scan is required for each range or refresh.
    pub fn read_workspace(
        &self,
        path: &Path,
        workspace: &str,
        from: i64,
        to: i64,
    ) -> Result<Stats, StorageError> {
        if workspace.is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        read(self, path, Some(workspace), from, to, true)
    }
}

/// Report messages in the half-open UTC millisecond window. A missing database
/// is an empty account. None selects every workspace, including child sessions.
pub fn read_stats(
    path: &Path,
    workspace: Option<&str>,
    from: i64,
    to: i64,
) -> Result<Stats, StorageError> {
    read(&StatsScan::default(), path, workspace, from, to, false)
}

fn read(
    scan: &StatsScan,
    path: &Path,
    workspace: Option<&str>,
    from: i64,
    to: i64,
    calendar: bool,
) -> Result<Stats, StorageError> {
    scan.check()?;
    if !path.try_exists()? {
        return Ok(Stats::default());
    }
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    scan.interrupt.set(db.get_interrupt_handle()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "This report has already started",
        )
    })?;
    scan.check()?;
    let tx = db.transaction()?;
    let window = params![workspace, from, to];
    // Resolve the optional table inside the same read snapshot as all four
    // aggregates. Never guess from dates, sequence numbers or session titles.
    let marked: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master
          WHERE type='table' AND name='session_fork_copies')",
        [],
        |row| row.get(0),
    )?;
    let original = if marked {
        "AND NOT EXISTS(SELECT 1 FROM session_fork_copies c WHERE c.message_id=m.id)"
    } else {
        ""
    };
    scan.check()?;
    let mut stats = tx.query_row(
        &format!(
            "SELECT count(DISTINCT CASE WHEN s.parent_id IS NULL THEN s.id END),
                count(DISTINCT CASE WHEN s.parent_id IS NOT NULL THEN s.id END),
                count(CASE WHEN m.role='user' THEN 1 END),
                count(CASE WHEN m.role='assistant' THEN 1 END),
                count(DISTINCT m.created_at / 86400000)
         FROM sessions s JOIN messages m ON s.id=m.session_id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role IN ('user','assistant') {original}"
        ),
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

    if calendar {
        scan.check()?;
        let mut days = tx.prepare(&format!(
            "SELECT m.created_at / 86400000 AS day,count(*)
             FROM sessions s JOIN messages m ON s.id=m.session_id
             WHERE s.workspace_path=?1 AND m.created_at>=?2 AND m.created_at<?3
             AND m.role='assistant' {original}
             GROUP BY day ORDER BY day"
        ))?;
        let rows = days.query_map(window, |row| Ok((row.get(0)?, count(row, 1)?)))?;
        for day in rows {
            scan.check()?;
            stats.activity.push(day?);
        }
    }

    scan.check()?;
    // Only step_meta can include model usage. Tool results may carry
    // multi-megabyte images, so count assistant calls, never scan results.
    let mut query = tx.prepare(
        &format!("SELECT json_extract(p.payload_json,'$.model_id') AS model,count(*),
                sum(coalesce(json_extract(p.payload_json,'$.input_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.output_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.cache_read_tokens'),0)),
                sum(coalesce(json_extract(p.payload_json,'$.cache_write_tokens'),0)),
                total(json_extract(p.payload_json,'$.cost_usd')),
                sum(CASE WHEN coalesce(json_extract(p.payload_json,'$.input_tokens'),0)=0
                    THEN coalesce(json_extract(p.payload_json,'$.cache_read_tokens'),0)
                       + coalesce(json_extract(p.payload_json,'$.cache_write_tokens'),0)
                    ELSE 0 END)
         FROM sessions s JOIN messages m ON s.id=m.session_id JOIN message_parts p ON p.message_id=m.id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role='assistant' AND p.kind='step_meta' {original}
         GROUP BY model ORDER BY count(*) DESC,model"))?;
    let rows = query.query_map(window, |row| {
        Ok(ModelUsage {
            model_id: identifier(row.get(0)?),
            cache_only_tokens: count(row, 7)?,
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
        scan.check()?;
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

    scan.check()?;
    let mut query = tx.prepare(
        &format!("SELECT json_extract(p.payload_json,'$.name') AS tool,count(*)
         FROM sessions s JOIN messages m ON s.id=m.session_id JOIN message_parts p ON p.message_id=m.id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
         AND m.role='assistant' AND p.kind='tool_call' {original}
         GROUP BY tool ORDER BY count(*) DESC,tool"))?;
    let rows = query.query_map(window, |row| {
        Ok(ToolUsage {
            name: identifier(row.get(0)?),
            calls: count(row, 1)?,
        })
    })?;
    for row in rows {
        scan.check()?;
        let tool = row?;
        stats.tool_calls += tool.calls;
        stats.tools.push(tool);
    }
    scan.check()?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{NewSession, SqliteRepository};
    use opencode_core::{Message, MessagePart, Role};

    #[test]
    fn workspace_calendar_is_scoped_and_cancellation_does_not_touch_other_readers() {
        let lab = tempfile::tempdir().unwrap();
        let path = lab.path().join("stats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let scope = db
            .create_session(&NewSession::new("/scope", "base"))
            .unwrap();
        let other = db
            .create_session(&NewSession::new("/other", "base"))
            .unwrap();
        let day = 86_400_000;
        for (id, time, input) in [
            (scope.id, day - 1, 1),
            (scope.id, day, 0),
            (scope.id, day + 2, 20),
            (scope.id, day * 3, 10),
            (scope.id, day * 4, 5),
            (other.id, day * 2, 1),
        ] {
            db.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![MessagePart::step_meta("base", input, 1, 5, 2, 0.01)],
                time,
            ))
            .unwrap();
        }
        // An unanswered prompt counts toward saved history, without creating
        // a false day of assistant activity in the calendar.
        db.append_message(&Message::text(scope.id, Role::User, "private", day * 2))
            .unwrap();
        let cancelled = StatsScan::default();
        cancelled.cancel();
        assert!(
            matches!(cancelled.read_workspace(&path, "/scope", day, day * 4),
            Err(StorageError::Io(err)) if err.kind() == io::ErrorKind::Interrupted)
        );
        let scan = StatsScan::default();
        assert!(matches!(
            scan.read_workspace(&path, "", day, day * 4),
            Err(StorageError::InvalidWorkspacePath)
        ));
        let report = scan.read_workspace(&path, "/scope", day, day * 4).unwrap();
        assert_eq!(report.activity, vec![(1, 2), (3, 1)]);
        assert_eq!(report.active_days, 3);
        assert_eq!(report.user_messages, 1);
        assert_eq!(report.models[0].cache_only_tokens, 7);
        assert_eq!(report.models[0].usage.cache_read_tokens, 15);
        assert_eq!(report.models[0].usage.cache_write_tokens, 6);
        assert!(scan.read_workspace(&path, "/other", day, day * 4).is_err());
        scan.cancel();
        let cli = read_stats(&path, Some("/scope"), day, day * 4).unwrap();
        assert!(cli.activity.is_empty());
        assert_eq!(
            serde_json::to_value(cli).unwrap(),
            serde_json::to_value(report).unwrap()
        );
    }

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
