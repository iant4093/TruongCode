//! Read-only local usage. Query message metadata, step accounting and tool
//! outcomes only. No transcript rehydration, attachment decoding or migrations.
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

mod outcomes;
pub use outcomes::{ToolCounts, ToolOutcomes};

fn zero(n: &u64) -> bool {
    *n == 0
}

/// Durable per-request counters. Keep cache accounting separate: some providers
/// include cached reads in their reported input while others exclude them.
#[derive(Default, Debug, Serialize)]
pub struct Usage {
    /// Conversation steps only. Tokens and cost include the additional
    /// requests below, even if their generated text was unused.
    pub steps: u64,
    #[serde(skip_serializing_if = "zero")]
    pub titles: u64,
    #[serde(skip_serializing_if = "zero")]
    pub compactions: u64,
    /// Metered standalone side questions, without stored chat content.
    #[serde(skip_serializing_if = "zero")]
    pub asides: u64,
    /// Model requests evaluating progress toward a saved session goal.
    #[serde(skip_serializing_if = "zero")]
    pub goal_checks: u64,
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
    /// User messages in top-level chats, excluding prompts sent to workers.
    pub primary_prompts: u64,
    pub assistant_messages: u64,
    /// UTC days with a user or assistant message, including unanswered prompts.
    pub active_days: u64,
    /// Ordered UTC epoch day and assistant message count for calendar reads.
    #[serde(skip)]
    pub activity: Vec<(i64, u64)>,
    pub usage: Usage,
    pub tool_calls: u64,
    pub models: Vec<ModelUsage>,
    pub tools: Vec<ToolUsage>,
    /// Outcomes of the same calls counted in tools, including later completions.
    pub tool_outcomes: ToolOutcomes,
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
        self.read_with_activity(path, Some(workspace), from, to)
    }

    /// Read daily replies and totals in one snapshot. None combines matching
    /// activity from all workspaces before grouping by UTC day.
    pub fn read_with_activity(
        &self,
        path: &Path,
        workspace: Option<&str>,
        from: i64,
        to: i64,
    ) -> Result<Stats, StorageError> {
        if workspace == Some("") {
            return Err(StorageError::InvalidWorkspacePath);
        }
        read(self, path, workspace, from, to, true)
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
                count(DISTINCT m.created_at / 86400000),
                count(CASE WHEN m.role='user' AND s.parent_id IS NULL THEN 1 END)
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
                primary_prompts: count(row, 5)?,
                ..Stats::default()
            })
        },
    )?;

    if calendar {
        scan.check()?;
        let mut days = tx.prepare(&format!(
            "SELECT m.created_at / 86400000 AS day,count(*)
             FROM sessions s JOIN messages m ON s.id=m.session_id
             WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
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
    // Old stores have no auxiliary table. This is a read-only report,
    // including when invoked before the first normal launch after an upgrade.
    let metered: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table'
         AND name='session_auxiliary_usage')",
        [],
        |row| row.get(0),
    )?;
    let auxiliary = if metered {
        "UNION ALL
         SELECT a.model_id,a.kind,a.input_tokens,a.output_tokens,
                a.cache_read_tokens,a.cache_write_tokens,a.cost_usd
         FROM session_auxiliary_usage a JOIN sessions s ON s.id=a.session_id
         WHERE (?1 IS NULL OR s.workspace_path=?1) AND a.created_at>=?2 AND a.created_at<?3"
    } else {
        ""
    };
    // Only assistant step metadata carries usage inside the transcript.
    // Tool results can contain large attachments and untrusted metadata.
    let mut query = tx.prepare(&format!(
        "WITH requests(model,kind,input,output,reads,writes,cost) AS (
             SELECT json_extract(p.payload_json,'$.model_id'),'step',
                    coalesce(json_extract(p.payload_json,'$.input_tokens'),0),
                    coalesce(json_extract(p.payload_json,'$.output_tokens'),0),
                    coalesce(json_extract(p.payload_json,'$.cache_read_tokens'),0),
                    coalesce(json_extract(p.payload_json,'$.cache_write_tokens'),0),
                    json_extract(p.payload_json,'$.cost_usd')
             FROM sessions s JOIN messages m ON s.id=m.session_id JOIN message_parts p ON p.message_id=m.id
             WHERE (?1 IS NULL OR s.workspace_path=?1) AND m.created_at>=?2 AND m.created_at<?3
             AND m.role='assistant' AND p.kind='step_meta' {original}
             {auxiliary}
         )
         SELECT model,sum(kind='step'),sum(input),sum(output),sum(reads),sum(writes),total(cost),
                sum(CASE WHEN input=0 THEN reads+writes ELSE 0 END),
                sum(kind='title'),sum(kind='compaction'),sum(kind='aside'),sum(kind='goal')
         FROM requests GROUP BY model ORDER BY count(*) DESC,model"))?;
    let rows = query.query_map(window, |row| {
        Ok(ModelUsage {
            model_id: identifier(row.get(0)?),
            cache_only_tokens: count(row, 7)?,
            usage: Usage {
                steps: count(row, 1)?,
                titles: count(row, 8)?,
                compactions: count(row, 9)?,
                asides: count(row, 10)?,
                goal_checks: count(row, 11)?,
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
        usage.titles += model.usage.titles;
        usage.compactions += model.usage.compactions;
        usage.asides += model.usage.asides;
        usage.goal_checks += model.usage.goal_checks;
        usage.input_tokens += model.usage.input_tokens;
        usage.output_tokens += model.usage.output_tokens;
        usage.cache_read_tokens += model.usage.cache_read_tokens;
        usage.cache_write_tokens += model.usage.cache_write_tokens;
        usage.cost_usd += model.usage.cost_usd;
        stats.models.push(model);
    }

    scan.check()?;
    outcomes::read(scan, &tx, window, original, &mut stats)?;
    scan.check()?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{NewSession, SqliteRepository};
    use opencode_core::{Message, MessagePart, Role};

    #[test]
    fn auxiliary_side_questions_count_once_without_a_reply_day_or_step() {
        use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("stats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let session = db
            .create_session(&NewSession::new("/workspace", "main"))
            .unwrap();
        let row = AuxiliaryUsage {
            id: uuid::Uuid::new_v4(),
            session_id: session.id,
            kind: AuxiliaryKind::Aside,
            model_id: "ask".into(),
            usage: opencode_core::TokenUsage {
                input_tokens: 11,
                output_tokens: 9,
                ..Default::default()
            },
            cost_usd: 0.015,
            created_at: 125,
        };
        db.record_auxiliary_usage(&row).unwrap();
        db.record_auxiliary_usage(&row).unwrap();
        let report = StatsScan::default()
            .read_workspace(&path, "/workspace", 100, 200)
            .unwrap();
        assert!(report.activity.is_empty());
        assert_eq!(
            (
                report.user_messages,
                report.assistant_messages,
                report.usage.steps
            ),
            (0, 0, 0)
        );
        assert_eq!(
            (
                report.usage.titles,
                report.usage.compactions,
                report.usage.asides
            ),
            (0, 0, 1)
        );
        assert_eq!(report.usage.cost_usd, 0.015);
        assert_eq!(report.models.len(), 1);
        assert_eq!(report.models[0].usage.asides, 1);
        assert_eq!(report.models[0].usage.input_tokens, 11);
        assert_eq!(report.models[0].usage.output_tokens, 9);
        assert_eq!(read_stats(&path, None, 0, 125).unwrap().usage.asides, 0);
        assert_eq!(
            read_stats(&path, Some("/other"), 100, 200)
                .unwrap()
                .usage
                .asides,
            0
        );
    }

    #[test]
    fn auxiliary_requests_are_local_to_the_original_session_and_time_without_extra_steps() {
        use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore};
        use opencode_core::TokenUsage;
        use uuid::Uuid;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("stats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let a = db
            .create_session(&NewSession::new("/scope", "base"))
            .unwrap();
        let b = db
            .create_session(&NewSession::new("/other", "base"))
            .unwrap();
        let original = Message::new(
            a.id,
            Role::Assistant,
            vec![MessagePart::step_meta("base", 60, 5, 2, 1, 0.1)],
            500,
        );
        db.append_message(&original).unwrap();
        let previous = db.get_session(a.id).unwrap().unwrap().updated_at;
        let mut row = AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: a.id,
            kind: AuxiliaryKind::Compaction,
            model_id: "base".into(),
            usage: TokenUsage {
                input_tokens: 25,
                output_tokens: 10,
                cache_read_tokens: 2,
                cache_write_tokens: 3,
            },
            cost_usd: 0.2,
            created_at: 500,
        };
        db.record_auxiliary_usage(&row).unwrap();
        db.record_auxiliary_usage(&row).unwrap();
        row.id = Uuid::new_v4();
        row.kind = AuxiliaryKind::Title;
        row.model_id = "title-model".into();
        row.usage.input_tokens = 0;
        row.cost_usd = 0.05;
        row.created_at = 599;
        db.record_auxiliary_usage(&row).unwrap();
        row.id = Uuid::new_v4();
        row.created_at = 600;
        db.record_auxiliary_usage(&row).unwrap();
        row.id = Uuid::new_v4();
        row.session_id = b.id;
        row.created_at = 550;
        db.record_auxiliary_usage(&row).unwrap();
        row.id = Uuid::new_v4();
        row.cost_usd = f64::INFINITY;
        assert!(db.record_auxiliary_usage(&row).is_err());
        assert_eq!(db.get_session(a.id).unwrap().unwrap().updated_at, previous);
        assert_eq!(db.load_messages(a.id).unwrap(), vec![original]);
        assert!(db.load_messages(b.id).unwrap().is_empty());
        let report = StatsScan::default()
            .read_workspace(&path, "/scope", 500, 600)
            .unwrap();
        assert_eq!(report.activity, [(0, 1)]);
        assert_eq!(
            (
                report.user_messages,
                report.assistant_messages,
                report.tool_calls
            ),
            (0, 1, 0)
        );
        let usage = report.usage;
        assert_eq!((usage.steps, usage.compactions, usage.titles), (1, 1, 1));
        assert_eq!((usage.input_tokens, usage.output_tokens), (85, 25));
        assert!((usage.cost_usd - 0.35).abs() < 1e-12);
        assert_eq!(report.models.len(), 2);
        assert_eq!(report.models[0].model_id, "base");
        assert_eq!(report.models[0].usage.compactions, 1);
        assert_eq!(report.models[1].usage.steps, 0);
        assert_eq!(report.models[1].cache_only_tokens, 5);
        let all = read_stats(&path, None, 500, 600).unwrap();
        assert_eq!(all.usage.titles, 2);
        let only = read_stats(&path, Some("/scope"), 600, 601).unwrap();
        assert_eq!((only.usage.steps, only.usage.titles), (0, 1));
        assert!(db.delete_session(b.id).unwrap());
        row.cost_usd = 0.1;
        db.record_auxiliary_usage(&row).unwrap();
        let count: i64 = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM session_auxiliary_usage WHERE session_id=?1",
                [b.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn auxiliary_accounting_does_not_require_migrating_old_databases_to_read_stats() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("legacy.db");
        let db = SqliteRepository::open(&path).unwrap();
        let session = db
            .create_session(&NewSession::new("/scope", "base"))
            .unwrap();
        db.append_message(&Message::new(
            session.id,
            Role::Assistant,
            vec![MessagePart::step_meta("base", 30, 4, 0, 0, 0.25)],
            23,
        ))
        .unwrap();
        db.lock()
            .unwrap()
            .execute("DROP TABLE session_auxiliary_usage", [])
            .unwrap();
        drop(db);
        let stats = read_stats(&path, None, 0, 50).unwrap();
        assert_eq!(stats.usage.steps, 1);
        assert_eq!(stats.usage.cost_usd, 0.25);
        let json = serde_json::to_value(stats).unwrap();
        assert!(json["usage"].get("titles").is_none());
        assert!(json["usage"].get("compactions").is_none());
        assert!(json["usage"].get("asides").is_none());
        assert!(json["usage"].get("goal_checks").is_none());
        let connection =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='session_auxiliary_usage'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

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
