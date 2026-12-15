//! Performance/scalability regression tests for `SqliteRepository` (T4.6).
//!
//! Covers the JOIN-based `load_messages`, the SQL workspace-filtered session
//! list with its runtime index, and the WAL/synchronous configuration with its
//! read-only fallback. Every test uses a private `TempDir` or in-memory DB.

use opencode_core::{Message, MessagePart, Role};
use opencode_storage::migrations::LATEST_SCHEMA_VERSION;
use opencode_storage::repository::{NewSession, SqliteRepository};
use rusqlite::{Connection, OpenFlags};
use tempfile::TempDir;
use uuid::Uuid;

fn open_temp_repository() -> (TempDir, std::path::PathBuf, SqliteRepository) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("state").join("opencode.db");
    let repository = SqliteRepository::open(&db_path).expect("open repository");
    (dir, db_path, repository)
}

#[test]
fn load_messages_single_join_preserves_order_parts_and_zero_part_messages() {
    let (_dir, _db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create session");
    let other = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create other session");

    let user = Message::new(
        session.id,
        Role::User,
        vec![MessagePart::text("hello")],
        1_700_000_000_000,
    );
    let assistant = Message {
        id: Uuid::new_v4(),
        session_id: session.id,
        role: Role::Assistant,
        parts: vec![
            MessagePart::text("thinking"),
            MessagePart::reasoning("let me reason", Some("sig".into())),
            MessagePart::tool_call("call-1", "read", serde_json::json!({"path": "a.rs"})),
            MessagePart::tool_result("call-1", "read", "body", false, false),
            MessagePart::step_meta("model-a", 100, 20, 5, 0, 0.001),
        ],
        created_at: 1_700_000_000_001,
    };
    // A persisted message with no parts at all: the LEFT JOIN yields one row
    // with NULL part columns and must still produce the message.
    let empty = Message::new(session.id, Role::Assistant, Vec::new(), 1_700_000_000_002);
    let tool = Message::new(
        session.id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "call-1", "read", "body", false, false,
        )],
        1_700_000_000_003,
    );
    let compacted = Message::new(
        session.id,
        Role::User,
        vec![
            MessagePart::text("next prompt"),
            MessagePart::compaction("earlier summary", user.id),
        ],
        1_700_000_000_004,
    );
    let isolated = Message::text(other.id, Role::User, "other session", 1_700_000_000_005);

    for (expected_seq, message) in [&user, &assistant, &empty, &tool, &compacted]
        .iter()
        .enumerate()
    {
        assert_eq!(
            repository.append_message(message).expect("append message"),
            expected_seq as i64
        );
    }
    repository
        .append_message(&isolated)
        .expect("append isolated message");

    let loaded = repository.load_messages(session.id).expect("load messages");
    assert_eq!(
        loaded,
        vec![
            user.clone(),
            assistant.clone(),
            empty.clone(),
            tool.clone(),
            compacted.clone()
        ],
        "JOIN rows must regroup into the original message/part order"
    );

    // Updating an existing message (save_message replaces its parts in place)
    // must not disturb the message ordering or the parts of its neighbours.
    let mut updated = empty.clone();
    updated.parts = vec![
        MessagePart::text("now has parts"),
        MessagePart::step_meta("model-a", 1, 2, 3, 4, 0.5),
    ];
    repository
        .save_message(&updated)
        .expect("save updated message");
    let loaded = repository
        .load_messages(session.id)
        .expect("reload messages");
    assert_eq!(
        loaded,
        vec![
            user.clone(),
            assistant.clone(),
            updated,
            tool.clone(),
            compacted.clone()
        ]
    );
    assert_eq!(
        repository.load_messages(other.id).expect("load other"),
        vec![isolated]
    );
    assert!(repository
        .load_messages(Uuid::new_v4())
        .expect("unknown session")
        .is_empty());
}

#[test]
fn load_messages_join_groups_many_messages_with_varied_part_counts() {
    let (_dir, _db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/many", "model-a"))
        .expect("create session");
    let mut expected: Vec<Message> = Vec::new();
    for index in 0..300u32 {
        let parts: Vec<MessagePart> = match index % 4 {
            0 => Vec::new(),
            1 => vec![MessagePart::text(format!("message {index}"))],
            2 => vec![
                MessagePart::text(format!("assistant {index}")),
                MessagePart::tool_call(
                    format!("call-{index}"),
                    "read",
                    serde_json::json!({"path": format!("f{index}.rs")}),
                ),
            ],
            _ => vec![
                MessagePart::text(format!("assistant {index}")),
                MessagePart::tool_result(format!("call-{index}"), "read", "ok", false, false),
                MessagePart::step_meta("model-a", 10, 5, 0, 0, 0.0),
            ],
        };
        let role = if index % 2 == 0 {
            Role::User
        } else {
            Role::Assistant
        };
        let message = Message::new(
            session.id,
            role,
            parts,
            1_700_000_000_000 + i64::from(index),
        );
        repository.append_message(&message).expect("append");
        expected.push(message);
    }
    assert_eq!(
        repository.load_messages(session.id).expect("load all"),
        expected,
        "300 messages with 0-3 parts each must round-trip in order"
    );
}

#[test]
fn list_sessions_for_workspace_filters_orders_and_limits_in_sql() {
    let (_dir, _db_path, repository) = open_temp_repository();
    assert!(repository
        .list_sessions_for_workspace("/tmp/ws-a", None)
        .expect("empty")
        .is_empty());

    let mut a_ids = Vec::new();
    for index in 0..5 {
        let session = repository
            .create_session(
                &NewSession::new("/tmp/ws-a", "model-a").with_title(format!("a-{index}")),
            )
            .expect("create a session");
        a_ids.push(session.id);
    }
    for index in 0..3 {
        repository
            .create_session(
                &NewSession::new("/tmp/ws-b", "model-a").with_title(format!("b-{index}")),
            )
            .expect("create b session");
    }
    // Bump updated_at strictly in a known order (a0 oldest ... a4 newest).
    for id in &a_ids {
        repository
            .update_session_title(*id, "touched")
            .expect("bump updated_at");
    }

    let all_a = repository
        .list_sessions_for_workspace("/tmp/ws-a", None)
        .expect("list ws-a");
    assert_eq!(all_a.len(), 5);
    assert!(all_a
        .iter()
        .all(|session| session.workspace_path == "/tmp/ws-a"));
    let expected_order: Vec<Uuid> = a_ids.iter().rev().copied().collect();
    assert_eq!(
        all_a.iter().map(|session| session.id).collect::<Vec<_>>(),
        expected_order,
        "newest updated_at first, matching list_sessions ordering"
    );

    // Unfiltered list_sessions filtered in Rust yields the same order/rows.
    let rust_filtered: Vec<_> = repository
        .list_sessions()
        .expect("list all")
        .into_iter()
        .filter(|session| session.workspace_path == "/tmp/ws-a")
        .collect();
    assert_eq!(all_a, rust_filtered);

    let limited = repository
        .list_sessions_for_workspace("/tmp/ws-a", Some(2))
        .expect("limited");
    assert_eq!(limited, all_a[..2].to_vec());
    assert!(repository
        .list_sessions_for_workspace("/tmp/ws-a", Some(0))
        .expect("zero limit")
        .is_empty());
    assert!(repository
        .list_sessions_for_workspace("/tmp/ws-missing", None)
        .expect("unknown workspace")
        .is_empty());
    let all_b = repository
        .list_sessions_for_workspace("/tmp/ws-b", None)
        .expect("list ws-b");
    assert_eq!(all_b.len(), 3);
    assert!(all_b
        .iter()
        .all(|session| session.workspace_path == "/tmp/ws-b"));
}

#[test]
fn open_creates_workspace_index_and_enables_wal() {
    let (_dir, db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/ws-a", "model-a"))
        .expect("create session");

    let raw = Connection::open(&db_path).expect("open raw connection");
    let index: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'index' AND name = 'idx_sessions_workspace_updated'",
            [],
            |row| row.get(0),
        )
        .expect("query sqlite_master");
    assert_eq!(index, 1, "runtime workspace index must exist after open");

    let journal_mode: String = raw
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal_mode");
    assert_eq!(
        journal_mode.to_ascii_lowercase(),
        "wal",
        "repository connection must enable WAL for file databases"
    );

    // The query plan for the workspace-filtered list uses the new index.
    let plan: Vec<String> = raw
        .prepare(
            "EXPLAIN QUERY PLAN SELECT id, parent_id, title, workspace_path, mode, model_id, \
             created_at, updated_at FROM sessions WHERE workspace_path = ?1 \
             ORDER BY updated_at DESC, rowid DESC LIMIT ?2",
        )
        .expect("prepare explain")
        .query_map(rusqlite::params!["/tmp/ws-a", 200_i64], |row| {
            row.get::<_, String>(3)
        })
        .expect("explain rows")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect plan");
    let plan_text = plan.join(" | ");
    assert!(
        plan_text.contains("idx_sessions_workspace_updated"),
        "workspace session query should use the runtime index, plan: {plan_text}"
    );
    assert_eq!(
        repository.schema_version().expect("schema version"),
        LATEST_SCHEMA_VERSION,
        "runtime index must not bump the frozen schema version"
    );
    drop(raw);

    // Reopening an existing database is idempotent and keeps rows.
    drop(repository);
    let reopened = SqliteRepository::open(&db_path).expect("reopen");
    assert_eq!(
        reopened
            .list_sessions_for_workspace("/tmp/ws-a", None)
            .expect("list after reopen")
            .len(),
        1
    );
    assert_eq!(
        reopened.get_session(session.id).expect("get").map(|s| s.id),
        Some(session.id)
    );
}

#[test]
fn read_only_database_opens_without_wal_or_index_failure() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db_path = dir.path().join("opencode.db");
    let session_id = {
        let repository = SqliteRepository::open(&db_path).expect("open repository");
        let session = repository
            .create_session(&NewSession::new("/tmp/ws-ro", "model-a"))
            .expect("create session");
        let message = Message::text(session.id, Role::User, "persisted", 1);
        repository.append_message(&message).expect("append");
        session.id
    };
    // Force the rollback journal so the read-only open has to fall back from
    // setting WAL (a read-only connection cannot switch journal modes).
    {
        let raw = Connection::open(&db_path).expect("raw connection");
        let _: String = raw
            .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
            .expect("switch back to rollback journal");
    }
    let read_only = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open read-only connection");
    let repository =
        SqliteRepository::from_connection(read_only).expect("read-only repository must open");
    let sessions = repository
        .list_sessions_for_workspace("/tmp/ws-ro", None)
        .expect("list sessions read-only");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, session_id);
    let messages = repository
        .load_messages(session_id)
        .expect("load read-only");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].parts, vec![MessagePart::text("persisted")]);
}

#[test]
fn in_memory_repository_still_opens_and_round_trips() {
    // WAL is unavailable for in-memory databases; the pragmas are best-effort
    // and must not make `open_in_memory` fail.
    let repository = SqliteRepository::open_in_memory().expect("open in-memory");
    let session = repository
        .create_session(&NewSession::new("/tmp/memory", "model-m"))
        .expect("create session");
    let message = Message::text(session.id, Role::User, "in memory", 1);
    repository.append_message(&message).expect("append");
    assert_eq!(
        repository.load_messages(session.id).expect("load"),
        vec![message]
    );
    assert_eq!(
        repository
            .list_sessions_for_workspace("/tmp/memory", None)
            .expect("list")
            .len(),
        1
    );
}
