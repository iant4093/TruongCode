//! Forks retain exact step metadata for replay but do not repeat activity.
use opencode_core::{Message, MessagePart, Role};
use opencode_storage::{
    repository::{NewSession, SqliteRepository},
    stats::{read_stats, Stats, StatsScan},
};
use rusqlite::Connection;
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

const HERE: &str = "/source";
const THERE: &str = "/other";
const DAY: i64 = 86_400_000;

fn turn(db: &SqliteRepository, id: Uuid, at: i64) -> Uuid {
    let prompt = Message::text(id, Role::User, "private prompt", at);
    db.append_message(&prompt).unwrap();
    db.append_message(&Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::text("private answer"),
            MessagePart::tool_call("call", "read", json!({"file":"private"})),
            MessagePart::step_meta("test", 0, 7, 3, 2, 0.125),
        ],
        at,
    ))
    .unwrap();
    prompt.id
}

fn workspace(path: &Path, scope: &str) -> Stats {
    StatsScan::default()
        .read_workspace(path, scope, 0, i64::MAX)
        .unwrap()
}

fn counts(stats: &Stats, turns: u64) {
    assert_eq!(stats.user_messages, turns);
    assert_eq!(stats.assistant_messages, turns);
    assert_eq!(stats.usage.steps, turns);
    assert_eq!(stats.usage.input_tokens, 0);
    assert_eq!(stats.usage.output_tokens, 7 * turns);
    assert_eq!(stats.usage.cache_read_tokens, 3 * turns);
    assert_eq!(stats.usage.cache_write_tokens, 2 * turns);
    assert_eq!(stats.usage.cost_usd, 0.125 * turns as f64);
    assert_eq!(stats.tool_calls, turns);
    if turns > 0 {
        assert_eq!(stats.tools.len(), 1);
        assert_eq!(stats.models.len(), 1);
        assert_eq!(stats.tools[0].calls, turns);
        assert_eq!(stats.models[0].usage.steps, turns);
        assert_eq!(stats.models[0].cache_only_tokens, 5 * turns);
    } else {
        assert!(stats.models.is_empty() && stats.tools.is_empty());
    }
}

#[test]
fn nested_partial_and_complete_forks_keep_step_history_without_recounting_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let source = db.create_session(&NewSession::new(HERE, "test")).unwrap();
    let first = turn(&db, source.id, DAY);
    let last = turn(&db, source.id, 2 * DAY);
    let source = db.get_session(source.id).unwrap().unwrap();
    let original = db.load_messages(source.id).unwrap();
    let full = db
        .fork_session_for_run(&source, NewSession::new(HERE, "test"), None, None)
        .unwrap();
    let copied = db.load_messages(full.session.id).unwrap();
    assert_eq!(copied.len(), original.len());
    for (copy, prior) in copied.iter().zip(&original) {
        assert_ne!(copy.id, prior.id);
        assert_eq!(copy.created_at, prior.created_at);
        assert_eq!(copy.parts, prior.parts);
    }
    let (review, _) = db.review_fork(&source, None).unwrap();
    let partial = db
        .fork_session_copy_before(&review, Some(last), "partial")
        .unwrap()
        .0;
    let through = db
        .fork_session_from_message(source.id, first, "turn")
        .unwrap();
    assert_eq!(through.message_ids.len(), 2);
    assert_eq!(partial.message_ids.len(), 2);
    let before = workspace(&path, HERE);
    counts(&before, 2);
    assert_eq!(
        (before.sessions, before.subagents, before.active_days),
        (1, 0, 2)
    );
    assert_eq!(before.activity, [(1, 1), (2, 1)]);
    // Identical content, usage, and timestamp are still a new turn.
    turn(&db, partial.session.id, DAY);
    let partial = db.get_session(partial.session.id).unwrap().unwrap();
    let nested = db
        .fork_session_copy(&partial, "nested", None, false)
        .unwrap();
    assert_eq!(nested.message_ids.len(), 4);
    let after = workspace(&path, HERE);
    counts(&after, 3);
    assert_eq!(after.sessions, 2);
    assert_eq!(after.activity, [(1, 2), (2, 1)]);
    counts(&read_stats(&path, None, DAY, DAY * 2).unwrap(), 2);
    counts(&read_stats(&path, Some(HERE), DAY * 2, DAY * 3).unwrap(), 1);
    assert_eq!(db.load_messages(full.session.id).unwrap(), copied);
}

#[test]
fn moving_forks_and_deleting_parent_and_worker_never_assign_usage_to_copies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let source = db.create_session(&NewSession::new(HERE, "test")).unwrap();
    let child = db
        .create_session(&NewSession::new(HERE, "test").with_parent_id(source.id))
        .unwrap();
    let prompt = turn(&db, source.id, DAY);
    let worker_prompt = turn(&db, child.id, DAY);
    let fork = db
        .fork_session_from_message(source.id, prompt, "branch")
        .unwrap();
    let detached = db
        .fork_session_from_message(child.id, worker_prompt, "worker copy")
        .unwrap();
    assert!(db
        .session_fork_origin(detached.session.id, HERE)
        .unwrap()
        .is_none());
    let stats = workspace(&path, HERE);
    counts(&stats, 2);
    assert_eq!((stats.sessions, stats.subagents), (1, 1));
    db.move_session_to_workspace(fork.session.id, THERE)
        .unwrap();
    let other = workspace(&path, THERE);
    counts(&other, 0);
    assert_eq!((other.sessions, other.active_days), (0, 0));
    assert!(other.activity.is_empty());
    assert_eq!(
        db.delete_workspace_session_tree(source.id, HERE).unwrap(),
        Some(2)
    );
    drop(db);
    let db = SqliteRepository::open(&path).unwrap();
    counts(&read_stats(&path, None, 0, i64::MAX).unwrap(), 0);
    for id in [fork.session.id, detached.session.id] {
        assert_eq!(db.load_messages(id).unwrap().len(), 2);
    }
    turn(&db, fork.session.id, 3 * DAY);
    counts(&workspace(&path, HERE), 0);
    let other = workspace(&path, THERE);
    counts(&other, 1);
    assert_eq!(other.activity, [(3, 1)]);
    assert_eq!(other.active_days, 1);
    let raw = Connection::open(&path).unwrap();
    let markers: Vec<String> = raw
        .prepare("SELECT message_id FROM session_fork_copies")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(markers.len(), 4);
    for id in fork.message_ids.iter().chain(&detached.message_ids) {
        assert!(markers.contains(&id.to_string()));
    }
}

#[test]
fn edits_preserve_copy_identity_and_rewinds_free_positions_for_real_activity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let source = db.create_session(&NewSession::new(HERE, "test")).unwrap();
    turn(&db, source.id, DAY);
    let second = turn(&db, source.id, DAY);
    let fork = db
        .fork_session_from_message(source.id, second, "copy")
        .unwrap();
    let id = fork.session.id;
    let mut rows = db.load_messages(id).unwrap();
    rows[0].parts = vec![MessagePart::text("edited")];
    rows[1].parts.push(MessagePart::text("extra detail"));
    db.save_message(&rows[0]).unwrap();
    db.save_message(&rows[1]).unwrap();
    counts(&workspace(&path, HERE), 2);
    let rewind = db.plan_rewind_to_message(id, rows[2].id).unwrap();
    db.apply_rewind(&rewind).unwrap();
    let raw = Connection::open(&path).unwrap();
    let marker_count = || {
        raw.query_row("SELECT count(*) FROM session_fork_copies", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(marker_count(), 2);
    turn(&db, id, DAY);
    let after = db.load_messages(id).unwrap();
    assert_eq!(after.len(), rows.len());
    assert_ne!(rows[2].id, after[2].id);
    assert_eq!(marker_count(), 2);
    let stats = workspace(&path, HERE);
    counts(&stats, 3);
    assert_eq!(stats.activity, [(1, 3)]);
    db.delete_session(id).unwrap();
    assert_eq!(marker_count(), 0);
}

#[test]
fn legacy_forks_without_markers_keep_their_previous_totals_and_reads_never_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let source = db.create_session(&NewSession::new(HERE, "test")).unwrap();
    let prompt = turn(&db, source.id, DAY);
    db.fork_session_from_message(source.id, prompt, "old fork")
        .unwrap();
    drop(db);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch("DROP TABLE session_fork_copies;")
        .unwrap();
    let version = || {
        raw.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    counts(&read_stats(&path, None, 0, i64::MAX).unwrap(), 2);
    let old = workspace(&path, HERE);
    counts(&old, 2);
    assert_eq!(old.activity, [(1, 2)]);
    assert_eq!(version(), before);
    assert!(!raw.table_exists(None, "session_fork_copies").unwrap());
    let db = SqliteRepository::open(&path).unwrap();
    db.fork_session_from_message(source.id, prompt, "new fork")
        .unwrap();
    counts(&workspace(&path, HERE), 2);
}

#[test]
fn missing_copy_markers_abort_the_fork_and_stats_ignore_copied_part_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let source = db.create_session(&NewSession::new(HERE, "test")).unwrap();
    let prompt = turn(&db, source.id, DAY);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER skip_marker BEFORE INSERT ON session_fork_copies
        BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(db
        .fork_session_from_message(source.id, prompt, "rollback")
        .is_err());
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    assert!(db.workspace_fork_origins(HERE).unwrap().is_empty());
    raw.execute_batch("DROP TRIGGER skip_marker;").unwrap();
    db.fork_session_from_message(source.id, prompt, "copy")
        .unwrap();
    // If a query reads a copied tool or cost before filtering, it will fail.
    assert_eq!(
        raw.execute(
            "UPDATE message_parts SET payload_json='invalid JSON'
         WHERE message_id IN (SELECT message_id FROM session_fork_copies)
         AND kind IN ('tool_call','step_meta')",
            []
        )
        .unwrap(),
        2
    );
    counts(&workspace(&path, HERE), 1);
}
