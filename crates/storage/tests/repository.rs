//! Integration tests for the SQLite repository (T1.C1).
//!
//! Every test uses a `tempfile::TempDir` (file-backed database) or a private
//! in-memory database; no test touches the network, the user's home directory,
//! or a shared database file.

use std::path::PathBuf;
use std::time::Duration;

use opencode_core::{
    now_millis, AgentMode, Message, MessagePart, PermissionAction, PermissionEffect,
    PermissionRule, PermissionScope, Role, SnapshotRecord,
};
use opencode_storage::migrations::{LATEST_SCHEMA_VERSION, MIGRATIONS};
use opencode_storage::repository::{NewSession, RunContinuation, SqliteRepository, StorageError};
use rusqlite::Connection;
use tempfile::TempDir;
use uuid::Uuid;

/// Open a file-backed repository in a fresh temp directory, returning the
/// directory guard, the database path (for raw SQL verification) and the
/// repository itself.
fn open_temp_repository() -> (TempDir, PathBuf, SqliteRepository) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("state").join("opencode.db");
    let repository = SqliteRepository::open(&db_path).expect("open repository");
    (dir, db_path, repository)
}

#[test]
fn latest_run_continuation_selects_only_the_winning_local_primary_and_preserves_ties() {
    let (_dir, path, repo) = open_temp_repository();
    let spec = NewSession::new("/local", "test");
    let latest = || repo.latest_run_continuation("/local");
    assert!(repo.latest_run_continuation(" ").is_err());
    repo.create_session(&NewSession::new("/local/other", "test"))
        .unwrap();
    assert_eq!(latest().unwrap(), RunContinuation::Empty);
    let first = repo.create_session(&spec).unwrap();
    let second = repo.create_session(&spec).unwrap();
    let hidden = repo.create_session(&spec).unwrap();
    repo.set_session_archived(hidden.id, true).unwrap();
    repo.set_session_archived(second.id, false).unwrap();
    repo.create_session(&spec.with_parent_id(second.id))
        .unwrap();

    let sql = Connection::open(path).unwrap();
    let ids = [first.id.to_string(), second.id.to_string()];
    sql.execute("UPDATE sessions SET updated_at=20", [])
        .unwrap();
    sql.execute("UPDATE sessions SET updated_at=10 WHERE id IN (?1,?2)", ids)
        .unwrap();
    assert_eq!(
        repo.list_sessions_for_workspace("/local", None)
            .unwrap()
            .last()
            .unwrap()
            .id,
        first.id
    );
    let winner = repo.get_session(second.id).unwrap().unwrap();
    assert_eq!(latest().unwrap(), RunContinuation::Found(winner.clone()));
    // Failed decoding of any other record must not block the selected one.
    sql.execute(
        "UPDATE sessions SET title=X'FF' WHERE id<>?1",
        [second.id.to_string()],
    )
    .unwrap();
    assert_eq!(latest().unwrap(), RunContinuation::Found(winner.clone()));
    let review = repo
        .review_run_selection(&winner, "/local", false)
        .unwrap()
        .unwrap();
    repo.set_session_archived(second.id, true).unwrap();
    assert!(repo
        .apply_run_selection(&review, AgentMode::Plan, "unused", None)
        .unwrap()
        .is_none());
    assert!(latest().is_err(), "the corrupted first row is now selected");
    sql.execute(
        "INSERT INTO session_archives VALUES (?1,1)",
        [first.id.to_string()],
    )
    .unwrap();
    assert_eq!(latest().unwrap(), RunContinuation::Archived);
    assert_eq!(repo.get_session(second.id).unwrap().unwrap(), winner);
}

#[test]
fn latest_run_continuation_rejects_a_noncanonical_winner_even_if_metadata_matches() {
    let (_dir, path, repo) = open_temp_repository();
    let db = Connection::open(path).unwrap();
    let id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    db.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
         VALUES (?1,'here','test',1,2)",
        [id],
    )
    .unwrap();
    let known = repo
        .get_session(Uuid::parse_str(id).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        repo.latest_run_continuation("here").unwrap(),
        RunContinuation::Found(known.clone())
    );
    for other in [
        id.to_ascii_uppercase(),
        id.replace('-', ""),
        Uuid::nil().to_string(),
    ] {
        db.execute(
            "INSERT INTO sessions SELECT ?1,parent_id,title,workspace_path,mode,model_id,created_at,updated_at
             FROM sessions WHERE id=?2",
            [other.as_str(), id],
        ).unwrap();
        let error = repo.latest_run_continuation("here").unwrap_err();
        assert!(!error.to_string().contains(&other));
        assert_eq!(repo.get_session(known.id).unwrap().unwrap(), known);
        db.execute("DELETE FROM sessions WHERE id=?1", [other])
            .unwrap();
    }
}

#[test]
fn inventories_never_normalize_a_stored_key_onto_another_conversation() {
    let (_dir, path, repo) = open_temp_repository();
    let db = Connection::open(path).unwrap();
    let key = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let id = Uuid::parse_str(key).unwrap();
    let primary = || repo.list_sessions_for_workspace("/local", None);
    assert!(primary().unwrap().is_empty());
    db.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
         VALUES (?1,'/local','test',1,3)",
        [key],
    )
    .unwrap();
    let valid = repo.get_session(id).unwrap().unwrap();
    let search = || repo.search_session_rows(Some("/local"), None, &false.into());
    for other in [
        key.to_ascii_uppercase(),
        key.replace('-', ""),
        format!("urn:uuid:{key}"),
        Uuid::nil().to_string(),
        "PRIVATE_CORRUPT_SESSION_KEY".into(),
    ] {
        db.execute(
            "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
             VALUES (?1,'/local','test',1,2)",
            [&other],
        )
        .unwrap();
        for error in [
            primary().unwrap_err(),
            repo.list_sessions().unwrap_err(),
            repo.recent_primary_chats(2).unwrap_err(),
            search().unwrap_err(),
            repo.workspace_empty_session_candidates("/local")
                .unwrap_err(),
        ] {
            assert!(!error.to_string().contains(&other));
            assert!(matches!(
                error,
                StorageError::InvalidData {
                    column: "sessions.id",
                    ..
                }
            ));
        }
        assert_eq!(repo.get_session(id).unwrap().unwrap(), valid);
        assert_eq!(
            repo.latest_run_continuation("/local").unwrap(),
            RunContinuation::Found(valid.clone())
        );
        let window = repo.primary_chat_window(1, "/local", &[]).unwrap();
        assert_eq!(window.recent, std::slice::from_ref(&valid));
        let (older, cursor) = repo.older_primary_chats(&window.after.unwrap()).unwrap();
        assert!(older.is_empty() && cursor.is_none());
        db.execute("DELETE FROM sessions WHERE id=?1", [other])
            .unwrap();
    }
    assert_eq!(primary().unwrap(), std::slice::from_ref(&valid));
    assert_eq!(search().unwrap(), [(valid, None)]);
}

#[test]
fn project_hash_limits_decoding_before_resolving_session_keys_and_ties() {
    let (_dir, path, repo) = open_temp_repository();
    let db = Connection::open(path).unwrap();
    let spec = NewSession::new("/local", "test");
    let first = repo.create_session(&spec).unwrap();
    let second = repo.create_session(&spec).unwrap();
    db.execute("UPDATE sessions SET updated_at=4", []).unwrap();
    db.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
         VALUES (?1,'/elsewhere','test',1,5)",
        [first.id.simple().to_string()],
    )
    .unwrap();
    let list = |path: &str| {
        repo.list_sessions_for_project_hash(&opencode_storage::snapshots::workspace_hash(
            std::path::Path::new(path),
        ))
    };
    let rows = list("/local").unwrap();
    assert_eq!(
        rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [second.id, first.id]
    );
    assert_eq!(
        rows,
        repo.list_sessions_for_workspace("/local", None).unwrap()
    );
    assert!(list("/unknown").unwrap().is_empty());
    assert!(list("/elsewhere").is_err());
    assert!(repo.list_sessions().is_err());
}

#[test]
fn archive_preferences_are_bound_to_exact_keys_in_either_insertion_order() {
    let (_dir, path, repo) = open_temp_repository();
    let db = Connection::open(path).unwrap();
    assert!(repo.session_archives().unwrap().is_empty());
    let chat = repo
        .create_session(&NewSession::new("/local", "test"))
        .unwrap();
    let key = chat.id.to_string();
    let alias = chat.id.simple().to_string();
    db.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
         VALUES (?1,'/other','test',1,2)",
        [&alias],
    )
    .unwrap();
    for archived in [true, false] {
        for alias_first in [true, false] {
            db.execute("DELETE FROM session_archives", []).unwrap();
            for use_alias in [alias_first, !alias_first] {
                let (id, flag) = if use_alias {
                    (&alias, !archived)
                } else {
                    (&key, archived)
                };
                db.execute("INSERT INTO session_archives VALUES(?1,?2)", (id, flag))
                    .unwrap();
            }
            assert_eq!(
                repo.session_archives().unwrap(),
                [(chat.id, archived)].into()
            );
            let expected = if archived {
                RunContinuation::Archived
            } else {
                RunContinuation::Found(chat.clone())
            };
            assert_eq!(repo.latest_run_continuation("/local").unwrap(), expected);
        }
    }
}

#[test]
fn a_child_cannot_name_a_different_primary_by_normalizing_its_parent_key() {
    let (_dir, path, repo) = open_temp_repository();
    let primary = repo
        .create_session(&NewSession::new("/local", "test"))
        .unwrap();
    let child = repo
        .create_session(&NewSession::new("/local", "test").with_parent_id(primary.id))
        .unwrap();
    let db = Connection::open(path).unwrap();
    let alias = primary.id.simple().to_string();
    db.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
         VALUES (?1,'/other','test',1,2)",
        [&alias],
    )
    .unwrap();
    db.execute(
        "UPDATE sessions SET parent_id=?1 WHERE id=?2",
        [&alias, &child.id.to_string()],
    )
    .unwrap();
    assert_eq!(repo.get_session(primary.id).unwrap().unwrap(), primary);
    assert_eq!(
        repo.latest_run_continuation("/local").unwrap(),
        RunContinuation::Found(primary)
    );
    for err in [
        repo.list_sessions_for_workspace("/local", None)
            .unwrap_err(),
        repo.get_session(child.id).unwrap_err(),
    ] {
        assert!(!err.to_string().contains(&alias));
        assert!(matches!(
            err,
            StorageError::InvalidData {
                column: "sessions.parent_id",
                ..
            }
        ));
    }
}

#[test]
fn latest_run_continuation_rejects_damaged_archive_flags_at_lookup_review_and_apply() {
    let (_dir, path, repo) = open_temp_repository();
    let row = repo
        .create_session(&NewSession::new("/local", "test"))
        .unwrap();
    repo.set_session_archived(row.id, false).unwrap();
    let review = repo
        .review_run_selection(&row, "/local", false)
        .unwrap()
        .unwrap();
    // Simulate a damaged file on this isolated fixture connection.
    Connection::open(path)
        .unwrap()
        .execute_batch(
            "PRAGMA ignore_check_constraints=ON;
         UPDATE session_archives SET archived=2;",
        )
        .unwrap();
    assert!(repo.latest_run_continuation("/local").is_err());
    assert!(repo.review_run_selection(&row, "/local", false).is_err());
    assert!(repo
        .apply_run_selection(&review, AgentMode::Plan, "unused", None)
        .is_err());
    assert_eq!(repo.get_session(row.id).unwrap().unwrap(), row);
}

fn table_names(connection: &Connection) -> Vec<String> {
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare table query");
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query tables")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect tables")
}

#[test]
fn open_applies_migrations_once_and_reopen_keeps_data() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("nested").join("state").join("opencode.db");
    assert!(!db_path.exists(), "database must not exist before open");

    let repository = SqliteRepository::open(&db_path).expect("open fresh database");
    assert_eq!(
        repository.schema_version().expect("read schema version"),
        LATEST_SCHEMA_VERSION
    );
    assert_eq!(LATEST_SCHEMA_VERSION, 1);

    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        let version: i64 = raw
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read user_version");
        assert_eq!(version, i64::from(LATEST_SCHEMA_VERSION));
        let tables = table_names(&raw);
        for expected in [
            "message_parts",
            "messages",
            "permission_approvals",
            "sessions",
            "snapshots",
        ] {
            assert!(
                tables.iter().any(|name| name == expected),
                "missing table {expected}"
            );
        }
    }

    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a").with_title("kept"))
        .expect("create session");
    drop(repository);

    // Reopening an already-migrated database succeeds without re-running 001_init
    // and keeps every persisted row.
    let reopened = SqliteRepository::open(&db_path).expect("reopen migrated database");
    assert_eq!(
        reopened.schema_version().expect("read schema version"),
        LATEST_SCHEMA_VERSION
    );
    assert_eq!(
        reopened.get_session(session.id).expect("get session"),
        Some(session)
    );
}

#[test]
fn open_in_memory_applies_migrations_and_clones_share_state() {
    fn assert_repository_traits<T: Clone + Send + Sync + 'static>() {}
    fn assert_error_traits<E: std::error::Error + Send + Sync + 'static>() {}
    assert_repository_traits::<SqliteRepository>();
    assert_error_traits::<StorageError>();

    let repository = SqliteRepository::open_in_memory().expect("open in-memory database");
    assert_eq!(
        repository.schema_version().expect("read schema version"),
        LATEST_SCHEMA_VERSION
    );

    let clone = repository.clone();
    let session = repository
        .create_session(&NewSession::new("/tmp/memory", "model-m"))
        .expect("create session");
    assert_eq!(
        clone
            .get_session(session.id)
            .expect("get session via clone"),
        Some(session.clone())
    );
    assert_eq!(clone.list_sessions().expect("list sessions"), vec![session]);
}

#[test]
fn session_crud_listing_and_title_bump_round_trip() {
    let (_dir, _db_path, repository) = open_temp_repository();
    assert!(repository.list_sessions().expect("list empty").is_empty());

    let before = now_millis();
    let first = repository
        .create_session(&NewSession::new("/tmp/workspace-a", "model-a").with_title("First"))
        .expect("create first session");
    let after = now_millis();

    assert_ne!(first.id, Uuid::nil());
    assert_eq!(first.parent_id, None);
    assert_eq!(first.title, "First");
    assert_eq!(first.workspace_path, "/tmp/workspace-a");
    assert_eq!(first.mode, AgentMode::Build);
    assert_eq!(first.model_id, "model-a");
    assert!(first.created_at >= before && first.created_at <= after);
    assert_eq!(first.updated_at, first.created_at);

    let child = repository
        .create_session(
            &NewSession::new("/tmp/workspace-a", "model-b")
                .with_title("Child")
                .with_parent_id(first.id)
                .with_mode(AgentMode::Explore),
        )
        .expect("create child session");
    assert_eq!(child.parent_id, Some(first.id));
    assert_eq!(child.mode, AgentMode::Explore);
    assert_eq!(child.title, "Child");
    assert_eq!(child.workspace_path, "/tmp/workspace-a");
    assert_eq!(child.model_id, "model-b");
    assert_ne!(child.id, first.id);

    // UUIDs and timestamps round-trip exactly.
    assert_eq!(
        repository.get_session(first.id).expect("get first"),
        Some(first.clone())
    );
    assert_eq!(
        repository.get_session(child.id).expect("get child"),
        Some(child.clone())
    );
    assert_eq!(
        repository.get_session(Uuid::new_v4()).expect("get missing"),
        None
    );

    // Most recently updated first; the child was created after the first session.
    let listed: Vec<Uuid> = repository
        .list_sessions()
        .expect("list sessions")
        .iter()
        .map(|session| session.id)
        .collect();
    assert_eq!(listed, vec![child.id, first.id]);

    // Renaming bumps updated_at, preserves every other field and moves the
    // session to the front of the list.
    std::thread::sleep(Duration::from_millis(5));
    let renamed = repository
        .update_session_title(first.id, "Renamed")
        .expect("rename session");
    assert_eq!(renamed.id, first.id);
    assert_eq!(renamed.title, "Renamed");
    assert!(renamed.updated_at > first.updated_at);
    assert_eq!(renamed.created_at, first.created_at);
    assert_eq!(renamed.parent_id, first.parent_id);
    assert_eq!(renamed.workspace_path, first.workspace_path);
    assert_eq!(renamed.mode, first.mode);
    assert_eq!(renamed.model_id, first.model_id);
    assert_eq!(
        repository.get_session(first.id).expect("get renamed"),
        Some(renamed.clone())
    );
    let listed: Vec<Uuid> = repository
        .list_sessions()
        .expect("list sessions")
        .iter()
        .map(|session| session.id)
        .collect();
    assert_eq!(listed, vec![first.id, child.id]);

    // Mode and model updates also persist and bump updated_at.
    let planned = repository
        .update_session_mode(first.id, AgentMode::Plan)
        .expect("update mode");
    assert_eq!(planned.mode, AgentMode::Plan);
    assert_eq!(planned.title, "Renamed");
    assert!(planned.updated_at > renamed.updated_at);
    let remodelled = repository
        .update_session_model(first.id, "model-z")
        .expect("update model");
    assert_eq!(remodelled.model_id, "model-z");
    assert_eq!(remodelled.mode, AgentMode::Plan);
    assert_eq!(remodelled.title, "Renamed");
    assert!(remodelled.updated_at > planned.updated_at);
    assert_eq!(
        repository.get_session(first.id).expect("get updated"),
        Some(remodelled.clone())
    );

    // Missing rows and missing parents surface as typed not-found errors.
    let missing = Uuid::new_v4();
    assert!(matches!(
        repository.update_session_title(missing, "x"),
        Err(StorageError::SessionNotFound(id)) if id == missing
    ));
    assert!(matches!(
        repository.update_session_mode(missing, AgentMode::Build),
        Err(StorageError::SessionNotFound(id)) if id == missing
    ));
    assert!(matches!(
        repository.update_session_model(missing, "x"),
        Err(StorageError::SessionNotFound(id)) if id == missing
    ));
    assert!(matches!(
        repository.create_session(
            &NewSession::new("/tmp/workspace-a", "model-a").with_parent_id(missing)
        ),
        Err(StorageError::SessionNotFound(id)) if id == missing
    ));

    // Deleting is idempotent and reports whether a row was removed.
    assert!(repository.delete_session(child.id).expect("delete child"));
    assert_eq!(repository.get_session(child.id).expect("get deleted"), None);
    assert!(!repository
        .delete_session(child.id)
        .expect("delete child again"));
    assert!(!repository.delete_session(missing).expect("delete missing"));
    assert_eq!(
        repository.list_sessions().expect("list after delete"),
        vec![remodelled]
    );
}

#[test]
fn message_parts_round_trip_in_order_and_seq_is_dense_per_session() {
    let (_dir, db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create session");
    let other = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create other session");

    let system = Message::new(
        session.id,
        Role::System,
        vec![MessagePart::text("system prompt")],
        1_700_000_000_000,
    );
    let user = Message::new(
        session.id,
        Role::User,
        vec![MessagePart::text("hello")],
        1_700_000_000_001,
    );
    let rich = Message {
        id: Uuid::new_v4(),
        session_id: session.id,
        role: Role::Assistant,
        parts: vec![
            MessagePart::Text {
                text: "thinking out loud".into(),
            },
            MessagePart::Reasoning {
                text: "let me reason".into(),
                signature: Some("sig-abc".into()),
            },
            MessagePart::Reasoning {
                text: "unsigned reasoning".into(),
                signature: None,
            },
            MessagePart::tool_call(
                "call-1",
                "read",
                serde_json::json!({"path": "src/lib.rs", "limit": 10}),
            ),
            MessagePart::tool_result("call-1", "read", "file body", false, false),
            MessagePart::tool_result("call-2", "bash", "permission denied", true, true),
            MessagePart::compaction("summary of earlier turns", Uuid::new_v4()),
            MessagePart::step_meta("model-a", 128, 32, 16, 8, 0.0125),
        ],
        created_at: 1_700_000_000_002,
    };
    let tool = Message::new(
        session.id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "call-3", "glob", "[]", false, false,
        )],
        1_700_000_000_003,
    );
    let other_message = Message::text(other.id, Role::User, "isolated", 1_700_000_000_004);

    // Dense 0-based seq per session, isolated between sessions.
    assert_eq!(
        repository.append_message(&system).expect("append system"),
        0
    );
    assert_eq!(repository.append_message(&user).expect("append user"), 1);
    assert_eq!(repository.append_message(&rich).expect("append rich"), 2);
    assert_eq!(repository.append_message(&tool).expect("append tool"), 3);
    assert_eq!(
        repository
            .append_message(&other_message)
            .expect("append other"),
        0
    );

    let loaded = repository.load_messages(session.id).expect("load session");
    assert_eq!(
        loaded,
        vec![system.clone(), user.clone(), rich.clone(), tool.clone()]
    );
    assert_eq!(
        loaded
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![Role::System, Role::User, Role::Assistant, Role::Tool]
    );
    assert_eq!(
        repository.load_messages(other.id).expect("load other"),
        vec![other_message]
    );

    // Inspect the raw rows: role strings, dense part seq, kinds, fresh part
    // UUIDs and serde payloads.
    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        let message_row: (i64, String, i64) = raw
            .query_row(
                "SELECT seq, role, created_at FROM messages WHERE id = ?1",
                rusqlite::params![rich.id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read stored message row");
        assert_eq!(message_row, (2, "assistant".to_owned(), rich.created_at));

        let mut statement = raw
            .prepare(
                "SELECT id, seq, kind, payload_json FROM message_parts \
                 WHERE message_id = ?1 ORDER BY seq ASC",
            )
            .expect("prepare part query");
        let stored_parts = statement
            .query_map(rusqlite::params![rich.id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .expect("query parts")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect parts");
        assert_eq!(stored_parts.len(), rich.parts.len());
        let mut part_ids = std::collections::HashSet::new();
        for (index, (part_id, seq, kind, payload_json)) in stored_parts.iter().enumerate() {
            let parsed_id = Uuid::parse_str(part_id).expect("parse stored part id");
            assert!(part_ids.insert(parsed_id), "part ids must be unique");
            assert_eq!(*seq, i64::try_from(index).expect("part seq fits i64"));
            assert_eq!(kind.as_str(), rich.parts[index].kind());
            let decoded: MessagePart =
                serde_json::from_str(payload_json).expect("decode payload_json");
            assert_eq!(decoded, rich.parts[index]);
        }
    }

    // Appending stays dense per session after interleaved appends.
    let follow_up = Message::text(session.id, Role::User, "one more", 1_700_000_000_005);
    assert_eq!(
        repository
            .append_message(&follow_up)
            .expect("append follow-up"),
        4
    );
    assert_eq!(
        repository
            .load_messages(session.id)
            .expect("load session")
            .len(),
        5
    );

    // Duplicate ids and unknown sessions are typed errors.
    assert!(matches!(
        repository.append_message(&rich),
        Err(StorageError::MessageAlreadyExists(id)) if id == rich.id
    ));
    let orphan = Message::new(
        Uuid::new_v4(),
        Role::User,
        vec![MessagePart::text("orphan")],
        1,
    );
    assert!(matches!(
        repository.append_message(&orphan),
        Err(StorageError::SessionNotFound(id)) if id == orphan.session_id
    ));
    assert!(repository
        .load_messages(Uuid::new_v4())
        .expect("load unknown session")
        .is_empty());
}

#[test]
fn upsert_message_rewrites_parts_in_place_and_appends_unseen_ids() {
    let (_dir, db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create session");
    let other = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create other session");

    let user = Message::new(session.id, Role::User, vec![MessagePart::text("hello")], 10);
    let assistant = Message::new(
        session.id,
        Role::Assistant,
        vec![MessagePart::text("draft")],
        11,
    );
    let trailing = Message::new(
        session.id,
        Role::Tool,
        vec![MessagePart::text("tool output")],
        12,
    );
    assert_eq!(repository.append_message(&user).expect("append user"), 0);
    assert_eq!(
        repository
            .append_message(&assistant)
            .expect("append assistant"),
        1
    );
    assert_eq!(
        repository
            .append_message(&trailing)
            .expect("append trailing"),
        2
    );

    let rewritten_parts = vec![
        MessagePart::text("final answer"),
        MessagePart::reasoning("checked the code", Some("sig-1".into())),
        MessagePart::tool_call("call-9", "grep", serde_json::json!({"pattern": "fn main"})),
        MessagePart::tool_result("call-9", "grep", "src/main.rs:1: fn main()", false, false),
    ];
    let rewritten = Message {
        id: assistant.id,
        session_id: session.id,
        role: Role::Assistant,
        parts: rewritten_parts.clone(),
        created_at: assistant.created_at,
    };
    assert_eq!(
        repository.save_message(&rewritten).expect("save rewritten"),
        1
    );

    let loaded = repository.load_messages(session.id).expect("load messages");
    assert_eq!(
        loaded,
        vec![user.clone(), rewritten.clone(), trailing.clone()]
    );
    assert_eq!(loaded[1].parts, rewritten_parts);

    // upsert_message behaves identically and re-rewriting keeps the same seq.
    let trimmed = Message {
        id: rewritten.id,
        session_id: rewritten.session_id,
        role: rewritten.role,
        parts: vec![MessagePart::text("final v3")],
        created_at: rewritten.created_at,
    };
    assert_eq!(
        repository.upsert_message(&trimmed).expect("upsert trimmed"),
        1
    );
    let loaded = repository.load_messages(session.id).expect("load messages");
    assert_eq!(
        loaded.iter().map(|message| message.id).collect::<Vec<_>>(),
        vec![user.id, assistant.id, trailing.id]
    );
    assert_eq!(loaded[1], trimmed);

    // Old parts are gone: raw tables hold only the newly written part rows.
    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        let part_count: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM message_parts WHERE message_id = ?1",
                rusqlite::params![assistant.id.to_string()],
                |row| row.get(0),
            )
            .expect("count parts");
        assert_eq!(part_count, 1);
        let message_count: i64 = raw
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
            .expect("count messages");
        assert_eq!(message_count, 3);
        let assistant_seq: i64 = raw
            .query_row(
                "SELECT seq FROM messages WHERE id = ?1",
                rusqlite::params![assistant.id.to_string()],
                |row| row.get(0),
            )
            .expect("read assistant seq");
        assert_eq!(assistant_seq, 1);
    }

    // A brand-new id passed to save_message is appended at the next dense seq.
    let fresh = Message::new(
        session.id,
        Role::User,
        vec![MessagePart::text("follow-up")],
        20,
    );
    assert_eq!(repository.save_message(&fresh).expect("save fresh"), 3);
    let loaded = repository.load_messages(session.id).expect("load messages");
    assert_eq!(loaded.len(), 4);
    assert_eq!(loaded.last().map(|message| message.id), Some(fresh.id));

    // Messages cannot move between sessions.
    let moved = Message {
        id: fresh.id,
        session_id: other.id,
        role: fresh.role,
        parts: fresh.parts.clone(),
        created_at: fresh.created_at,
    };
    assert!(matches!(
        repository.save_message(&moved),
        Err(StorageError::MessageSessionMismatch { id, expected, actual })
            if id == fresh.id && expected == other.id && actual == session.id
    ));
    assert!(repository
        .load_messages(other.id)
        .expect("load other")
        .is_empty());
    assert_eq!(
        repository
            .load_messages(session.id)
            .expect("load session")
            .len(),
        4
    );
}

#[test]
fn deleting_session_cascades_to_messages_parts_snapshots_and_children() {
    let (_dir, db_path, repository) = open_temp_repository();
    let doomed = repository
        .create_session(&NewSession::new("/tmp/doomed", "model-a"))
        .expect("create doomed session");
    let survivor = repository
        .create_session(&NewSession::new("/tmp/survivor", "model-a"))
        .expect("create survivor session");
    let child = repository
        .create_session(&NewSession::new("/tmp/doomed", "model-a").with_parent_id(doomed.id))
        .expect("create child session");

    let doomed_message = Message::new(
        doomed.id,
        Role::Assistant,
        vec![
            MessagePart::text("bye"),
            MessagePart::tool_call("call-1", "read", serde_json::json!({})),
        ],
        1,
    );
    repository
        .append_message(&doomed_message)
        .expect("append doomed message");
    repository
        .append_message(&Message::text(survivor.id, Role::User, "stay", 2))
        .expect("append survivor message");

    let doomed_snapshot = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: doomed.id,
        message_id: doomed_message.id,
        git_tree_oid: "deadbeef".into(),
        files: vec!["a.txt".into()],
        created_at: 3,
    };
    let survivor_snapshot = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: survivor.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "cafebabe".into(),
        files: Vec::new(),
        created_at: 4,
    };
    repository
        .insert_snapshot(&doomed_snapshot)
        .expect("insert doomed snapshot");
    repository
        .insert_snapshot(&survivor_snapshot)
        .expect("insert survivor snapshot");

    assert!(repository
        .delete_session(doomed.id)
        .expect("delete doomed session"));
    assert_eq!(repository.get_session(doomed.id).expect("get doomed"), None);
    assert_eq!(repository.get_session(child.id).expect("get child"), None);
    assert!(repository
        .load_messages(doomed.id)
        .expect("load doomed")
        .is_empty());
    assert!(repository
        .list_snapshots(doomed.id)
        .expect("list doomed snapshots")
        .is_empty());
    assert_eq!(
        repository
            .latest_snapshot(doomed.id)
            .expect("latest doomed"),
        None
    );
    assert_eq!(
        repository
            .get_snapshot(doomed_snapshot.id)
            .expect("get doomed snapshot"),
        None
    );

    // Rows belonging to the surviving session are untouched.
    assert_eq!(
        repository
            .load_messages(survivor.id)
            .expect("load survivor")
            .len(),
        1
    );
    assert_eq!(
        repository
            .list_snapshots(survivor.id)
            .expect("list survivor snapshots"),
        vec![survivor_snapshot]
    );
    assert_eq!(
        repository.get_session(survivor.id).expect("get survivor"),
        Some(survivor)
    );

    let raw = Connection::open(&db_path).expect("open raw connection");
    let message_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
            rusqlite::params![doomed.id.to_string()],
            |row| row.get(0),
        )
        .expect("count doomed messages");
    assert_eq!(message_count, 0);
    let parts_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM message_parts WHERE message_id = ?1",
            rusqlite::params![doomed_message.id.to_string()],
            |row| row.get(0),
        )
        .expect("count doomed message parts");
    assert_eq!(parts_count, 0);
    let snapshot_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE session_id = ?1",
            rusqlite::params![doomed.id.to_string()],
            |row| row.get(0),
        )
        .expect("count doomed snapshots");
    assert_eq!(snapshot_count, 0);
    let child_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = ?1",
            rusqlite::params![child.id.to_string()],
            |row| row.get(0),
        )
        .expect("count child session");
    assert_eq!(child_count, 0);
}

#[test]
fn approvals_upsert_unique_key_and_list_per_workspace() {
    let (_dir, db_path, repository) = open_temp_repository();
    assert!(repository
        .list_approvals("/tmp/project-a")
        .expect("empty approvals")
        .is_empty());

    let before = now_millis();
    let allow = repository
        .upsert_approval(
            "/tmp/project-a",
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Allow,
        )
        .expect("upsert allow");
    let after = now_millis();
    assert_ne!(allow.id, Uuid::nil());
    assert_eq!(allow.workspace_path, "/tmp/project-a");
    assert_eq!(allow.action, PermissionAction::Edit);
    assert_eq!(allow.pattern, "src/**");
    assert_eq!(allow.effect, PermissionEffect::Allow);
    assert!(allow.created_at >= before && allow.created_at <= after);
    assert_eq!(
        allow.to_rule(),
        PermissionRule {
            action: PermissionAction::Edit,
            pattern: "src/**".into(),
            effect: PermissionEffect::Allow,
            scope: PermissionScope::Project,
        }
    );

    // The same unique key updates the effect instead of inserting a second row.
    let denied = repository
        .upsert_approval(
            "/tmp/project-a",
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Deny,
        )
        .expect("upsert deny");
    assert_eq!(denied.id, allow.id);
    assert_eq!(denied.created_at, allow.created_at);
    assert_eq!(denied.effect, PermissionEffect::Deny);
    assert_eq!(
        repository
            .list_approvals("/tmp/project-a")
            .expect("list after conflict"),
        vec![denied.clone()]
    );

    let shell = repository
        .upsert_approval(
            "/tmp/project-a",
            PermissionAction::Shell,
            "cargo *",
            PermissionEffect::Ask,
        )
        .expect("upsert shell");
    let other = repository
        .upsert_approval(
            "/tmp/project-b",
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Allow,
        )
        .expect("upsert other workspace");

    assert_eq!(
        repository
            .list_approvals("/tmp/project-a")
            .expect("list project a"),
        vec![denied.clone(), shell.clone()]
    );
    assert_eq!(
        repository
            .list_approvals("/tmp/project-b")
            .expect("list project b"),
        vec![other.clone()]
    );

    // Raw rows store canonical action/effect keys and never duplicate the key.
    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        let total: i64 = raw
            .query_row("SELECT COUNT(*) FROM permission_approvals", [], |row| {
                row.get(0)
            })
            .expect("count approvals");
        assert_eq!(total, 3, "conflicting upsert must not duplicate the row");
        let mut statement = raw
            .prepare(
                "SELECT action, effect FROM permission_approvals \
                 WHERE workspace_path = '/tmp/project-a' ORDER BY created_at ASC, rowid ASC",
            )
            .expect("prepare approval query");
        let stored = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .expect("query approvals")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect approvals");
        assert_eq!(
            stored,
            vec![
                ("edit".to_owned(), "deny".to_owned()),
                ("shell".to_owned(), "ask".to_owned()),
            ]
        );
    }

    assert!(repository
        .delete_approval("/tmp/project-a", PermissionAction::Edit, "src/**")
        .expect("delete by key"));
    assert!(!repository
        .delete_approval("/tmp/project-a", PermissionAction::Edit, "src/**")
        .expect("delete by key again"));
    assert_eq!(
        repository
            .list_approvals("/tmp/project-a")
            .expect("list after key delete"),
        vec![shell]
    );
    assert!(repository
        .delete_approval_by_id(other.id)
        .expect("delete by id"));
    assert!(!repository
        .delete_approval_by_id(other.id)
        .expect("delete by id again"));
    assert!(repository
        .list_approvals("/tmp/project-b")
        .expect("list project b")
        .is_empty());
}

#[test]
fn snapshots_round_trip_list_latest_and_delete() {
    let (_dir, db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create session");
    let other = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create other session");
    assert_eq!(
        repository
            .latest_snapshot(session.id)
            .expect("empty latest"),
        None
    );
    assert!(repository
        .list_snapshots(session.id)
        .expect("empty list")
        .is_empty());

    let first = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: session.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "1111111".into(),
        files: vec!["src/lib.rs".into(), "README.md".into()],
        created_at: 1_000,
    };
    let second = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: session.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "2222222".into(),
        files: vec!["src/lib.rs".into()],
        created_at: 2_000,
    };
    // Same timestamp as `second`, inserted later: rowid breaks the tie.
    let third = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: session.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "3333333".into(),
        files: Vec::new(),
        created_at: 2_000,
    };
    let other_snapshot = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: other.id,
        message_id: Uuid::new_v4(),
        git_tree_oid: "9999999".into(),
        files: vec!["other.txt".into()],
        created_at: 3_000,
    };
    for snapshot in [&first, &second, &third, &other_snapshot] {
        repository
            .insert_snapshot(snapshot)
            .expect("insert snapshot");
    }

    assert_eq!(
        repository.get_snapshot(first.id).expect("get first"),
        Some(first.clone())
    );
    assert_eq!(
        repository
            .get_snapshot(Uuid::new_v4())
            .expect("get missing"),
        None
    );
    assert_eq!(
        repository.latest_snapshot(session.id).expect("latest"),
        Some(third.clone())
    );
    assert_eq!(
        repository.latest_snapshot(other.id).expect("latest other"),
        Some(other_snapshot.clone())
    );
    assert_eq!(
        repository
            .latest_snapshot(Uuid::new_v4())
            .expect("latest unknown session"),
        None
    );
    assert_eq!(
        repository
            .list_snapshots(session.id)
            .expect("list snapshots"),
        vec![third.clone(), second.clone(), first.clone()]
    );
    assert_eq!(
        repository
            .list_snapshots(other.id)
            .expect("list other snapshots"),
        vec![other_snapshot.clone()]
    );

    // `files_json` is the JSON encoding of `Vec<String>`.
    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        let files_json: String = raw
            .query_row(
                "SELECT files_json FROM snapshots WHERE id = ?1",
                rusqlite::params![first.id.to_string()],
                |row| row.get(0),
            )
            .expect("read files_json");
        let decoded: Vec<String> = serde_json::from_str(&files_json).expect("decode files_json");
        assert_eq!(decoded, first.files);
        assert_eq!(
            serde_json::to_string(&first.files).expect("encode files"),
            files_json
        );
    }

    // Duplicate ids and unknown sessions are typed errors.
    assert!(matches!(
        repository.insert_snapshot(&first),
        Err(StorageError::Sqlite(_))
    ));
    let orphan = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        git_tree_oid: "0000000".into(),
        files: Vec::new(),
        created_at: 5,
    };
    assert!(matches!(
        repository.insert_snapshot(&orphan),
        Err(StorageError::SessionNotFound(id)) if id == orphan.session_id
    ));

    assert!(repository
        .delete_snapshot(second.id)
        .expect("delete second"));
    assert!(!repository
        .delete_snapshot(second.id)
        .expect("delete second again"));
    assert_eq!(
        repository.get_snapshot(second.id).expect("get deleted"),
        None
    );
    assert_eq!(
        repository
            .list_snapshots(session.id)
            .expect("list after delete"),
        vec![third.clone(), first]
    );
    assert_eq!(
        repository
            .latest_snapshot(session.id)
            .expect("latest after delete"),
        Some(third)
    );
}

#[test]
fn open_errors_are_typed_for_io_migration_and_newer_schema() {
    let dir = tempfile::tempdir().expect("create temp dir");

    // I/O error: a regular file cannot be used as a parent directory.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("write blocker file");
    let io_error = SqliteRepository::open(blocker.join("nested").join("opencode.db"))
        .expect_err("opening beneath a file must fail");
    assert!(
        matches!(io_error, StorageError::Io(_)),
        "expected StorageError::Io, got {io_error:?}"
    );

    // A database migrated by a newer build is rejected instead of corrupted.
    let newer_path = dir.path().join("newer.db");
    {
        let raw = Connection::open(&newer_path).expect("open raw connection");
        raw.execute_batch("PRAGMA user_version = 99;")
            .expect("set newer user_version");
    }
    match SqliteRepository::open(&newer_path) {
        Err(StorageError::UnsupportedSchema { found, supported }) => {
            assert_eq!(found, 99);
            assert_eq!(supported, LATEST_SCHEMA_VERSION);
        }
        other => panic!("expected UnsupportedSchema, got {other:?}"),
    }

    // A failing migration reports migration context and rolls back.
    let broken_path = dir.path().join("broken.db");
    {
        let raw = Connection::open(&broken_path).expect("open raw connection");
        raw.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY NOT NULL);")
            .expect("create conflicting table");
    }
    match SqliteRepository::open(&broken_path) {
        Err(StorageError::Migration(message)) => {
            assert!(
                message.contains("001_init"),
                "unexpected migration error: {message}"
            );
        }
        other => panic!("expected Migration, got {other:?}"),
    }
    {
        let raw = Connection::open(&broken_path).expect("open raw connection");
        let version: i64 = raw
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read user_version");
        assert_eq!(version, 0, "failed migration must roll back user_version");
    }
}

#[test]
fn corrupt_rows_surface_typed_storage_errors() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("corrupt.db");
    let valid_session = Uuid::new_v4();
    let bad_mode_session = Uuid::new_v4();
    let bad_role_session = Uuid::new_v4();
    let bad_json_session = Uuid::new_v4();
    let bad_kind_session = Uuid::new_v4();
    let bad_role_message = Uuid::new_v4();
    let bad_json_message = Uuid::new_v4();
    let bad_kind_message = Uuid::new_v4();
    let bad_snapshot = Uuid::new_v4();
    let bad_approval = Uuid::new_v4();
    {
        let raw = Connection::open(&db_path).expect("open raw connection");
        raw.execute_batch(MIGRATIONS[0].sql)
            .expect("apply frozen schema");
        for (session_id, mode) in [
            (&valid_session, "build"),
            (&bad_mode_session, "turbo"),
            (&bad_role_session, "build"),
            (&bad_json_session, "build"),
            (&bad_kind_session, "build"),
        ] {
            raw.execute(
                "INSERT INTO sessions \
                     (id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at) \
                 VALUES (?1, NULL, 'seeded', '/tmp/work', ?2, 'model-a', 1, 1)",
                rusqlite::params![session_id.to_string(), mode],
            )
            .expect("seed session");
        }
        raw.execute(
            "INSERT INTO messages (id, session_id, seq, role, created_at) \
             VALUES (?1, ?2, 0, 'robot', 1)",
            rusqlite::params![bad_role_message.to_string(), bad_role_session.to_string()],
        )
        .expect("seed bad-role message");
        raw.execute(
            "INSERT INTO messages (id, session_id, seq, role, created_at) \
             VALUES (?1, ?2, 0, 'user', 1)",
            rusqlite::params![bad_json_message.to_string(), bad_json_session.to_string()],
        )
        .expect("seed bad-json message");
        raw.execute(
            "INSERT INTO message_parts (id, message_id, seq, kind, payload_json) \
             VALUES (?1, ?2, 0, 'text', '{not json')",
            rusqlite::params![Uuid::new_v4().to_string(), bad_json_message.to_string()],
        )
        .expect("seed bad-json part");
        raw.execute(
            "INSERT INTO messages (id, session_id, seq, role, created_at) \
             VALUES (?1, ?2, 0, 'assistant', 1)",
            rusqlite::params![bad_kind_message.to_string(), bad_kind_session.to_string()],
        )
        .expect("seed bad-kind message");
        raw.execute(
            "INSERT INTO message_parts (id, message_id, seq, kind, payload_json) \
             VALUES (?1, ?2, 0, 'tool_call', '{\"type\":\"text\",\"text\":\"hi\"}')",
            rusqlite::params![Uuid::new_v4().to_string(), bad_kind_message.to_string()],
        )
        .expect("seed bad-kind part");
        raw.execute(
            "INSERT INTO permission_approvals \
                 (id, workspace_path, action, pattern, effect, created_at) \
             VALUES (?1, '/tmp/work', 'read', '*', 'maybe', 1)",
            rusqlite::params![bad_approval.to_string()],
        )
        .expect("seed bad approval");
        raw.execute(
            "INSERT INTO snapshots \
                 (id, session_id, message_id, git_tree_oid, files_json, created_at) \
             VALUES (?1, ?2, ?3, 'abc', 'not-json', 1)",
            rusqlite::params![
                bad_snapshot.to_string(),
                valid_session.to_string(),
                Uuid::new_v4().to_string()
            ],
        )
        .expect("seed bad snapshot");
    }

    let repository = SqliteRepository::open(&db_path).expect("open seeded database");
    assert!(matches!(
        repository.get_session(bad_mode_session),
        Err(StorageError::InvalidData {
            column: "sessions.mode",
            ..
        })
    ));
    assert!(matches!(
        repository.load_messages(bad_role_session),
        Err(StorageError::InvalidData {
            column: "messages.role",
            ..
        })
    ));
    assert!(matches!(
        repository.load_messages(bad_json_session),
        Err(StorageError::Json(_))
    ));
    assert!(matches!(
        repository.load_messages(bad_kind_session),
        Err(StorageError::InvalidData {
            column: "message_parts.kind",
            ..
        })
    ));
    assert!(matches!(
        repository.list_approvals("/tmp/work"),
        Err(StorageError::InvalidData {
            column: "permission_approvals.effect",
            ..
        })
    ));
    assert!(matches!(
        repository.get_snapshot(bad_snapshot),
        Err(StorageError::Json(_))
    ));

    // Healthy rows in the same database still read fine.
    assert!(repository
        .load_messages(valid_session)
        .expect("load valid session")
        .is_empty());
}

// ---------------------------------------------------------------------------
// T75 — tool-result images persist through the existing JSON payload column
// ---------------------------------------------------------------------------

#[test]
fn tool_result_image_parts_round_trip_without_a_migration_change() {
    use opencode_core::message::ToolResultImage;

    let (_dir, db_path, repository) = open_temp_repository();
    let session = repository
        .create_session(&NewSession::new("/tmp/work", "model-a"))
        .expect("create session");
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let assistant = Message::new(
        session.id,
        Role::Assistant,
        vec![MessagePart::tool_call(
            "call-shot",
            "browser_screenshot",
            serde_json::json!({}),
        )],
        1_700_000_000_000,
    );
    let tool = Message::new(
        session.id,
        Role::Tool,
        vec![MessagePart::tool_result_with_images(
            "call-shot",
            "browser_screenshot",
            "Screenshot of Fixture — 800×600, attached as tool-result image.",
            false,
            false,
            vec![ToolResultImage::new(
                "image/png",
                png,
                Some("browser-screenshot.png".to_owned()),
            )],
        )],
        1_700_000_000_001,
    );
    repository
        .append_message(&assistant)
        .expect("append assistant");
    repository.append_message(&tool).expect("append tool");

    let loaded = repository.load_messages(session.id).expect("load messages");
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0], assistant);
    assert_eq!(loaded[1], tool);
    match &loaded[1].parts[0] {
        MessagePart::ToolResult { images, .. } => {
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].media_type, "image/png");
            assert_eq!(images[0].data, png);
            assert_eq!(images[0].name.as_deref(), Some("browser-screenshot.png"));
        }
        other => panic!("expected tool result, got {other:?}"),
    }

    // Stored as JSON in the existing payload_json column: no schema/migration
    // change; payload contains the image and survives reopening the database.
    let raw = Connection::open(&db_path).expect("open raw connection");
    let payload: String = raw
        .query_row(
            "SELECT payload_json FROM message_parts WHERE message_id = ?1 AND seq = 0",
            rusqlite::params![tool.id.to_string()],
            |row| row.get(0),
        )
        .expect("read payload_json");
    let payload: serde_json::Value = serde_json::from_str(&payload).expect("payload json");
    assert_eq!(payload["type"], "tool_result");
    assert_eq!(payload["images"][0]["media_type"], "image/png");
    assert_eq!(payload["images"][0]["data"], png);
    drop(raw);
    drop(repository);

    let reopened = SqliteRepository::open(&db_path).expect("reopen");
    assert_eq!(
        reopened.load_messages(session.id).expect("reload"),
        vec![assistant, tool]
    );
    assert_eq!(
        LATEST_SCHEMA_VERSION,
        MIGRATIONS
            .last()
            .map(|migration| migration.version)
            .unwrap_or(0),
        "no schema migration was added for tool-result images"
    );
}

#[test]
fn simultaneous_turn_runtimes_persist_every_message_in_sequence() {
    let (_dir, path, db) = open_temp_repository();
    let session = db
        .create_session(&NewSession::new("/project", "model"))
        .unwrap();
    let start = std::sync::Arc::new(std::sync::Barrier::new(4));
    let connections: Vec<_> = (0..4)
        .map(|_| SqliteRepository::open(&path).unwrap())
        .collect();
    let writers: Vec<_> = connections
        .into_iter()
        .enumerate()
        .map(|(worker, repo)| {
            let start = start.clone();
            std::thread::spawn(move || -> Result<Vec<(i64, Uuid)>, StorageError> {
                start.wait();
                let mut written = Vec::new();
                for step in 0..16 {
                    let prompt = Message::text(
                        session.id,
                        Role::User,
                        format!("worker {worker} step {step}"),
                        now_millis(),
                    );
                    let seq = repo.append_message(&prompt)?;
                    written.push((seq, prompt.id));
                    let reply = Message::text(session.id, Role::Assistant, "answer", now_millis());
                    let seq = repo.save_message(&reply)?;
                    assert_eq!(repo.save_message(&reply)?, seq);
                    written.push((seq, reply.id));
                    repo.update_session_title(session.id, format!("step {step}"))?;
                }
                Ok(written)
            })
        })
        .collect();
    let results: Vec<_> = writers
        .into_iter()
        .map(|writer| writer.join().unwrap())
        .collect();
    let mut rows: Vec<_> = results
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .into_iter()
        .flatten()
        .collect();
    rows.sort();
    let history = db.load_messages(session.id).unwrap();
    assert_eq!(history.len(), 128);
    assert_eq!(rows.len(), history.len());
    for ((seq, id), (index, message)) in rows.iter().zip(history.iter().enumerate()) {
        assert_eq!(*seq, index as i64);
        assert_eq!(*id, message.id);
    }
}

#[test]
fn current_tool_exchange_requires_exact_owner_adjacency_and_latest_prompt_without_old_media() {
    let (_dir, path, repo) = open_temp_repository();
    let row = repo
        .create_session(&NewSession::new("/project", "model"))
        .unwrap();
    let other = repo
        .create_session(&NewSession::new("/project", "model"))
        .unwrap();
    let message = |role, parts| Message::new(row.id, role, parts, now_millis());
    let old = message(Role::User, vec![MessagePart::text("old attachment")]);
    let user = message(Role::User, vec![MessagePart::text("prompt")]);
    let arg = MessagePart::tool_call("a", "chart", serde_json::json!({"x":2}));
    let answer = MessagePart::tool_result("a", "chart", "result", false, false);
    let call = message(
        Role::Assistant,
        vec![MessagePart::text("extra"), arg.clone()],
    );
    let result = message(Role::Tool, vec![answer.clone()]);
    for m in [&old, &user, &call, &result] {
        repo.append_message(m).unwrap();
    }
    let db = Connection::open(path).unwrap();
    db.execute(
        "UPDATE message_parts SET payload_json='unreadable old data' WHERE message_id=?1",
        [old.id.to_string()],
    )
    .unwrap();
    assert!(repo.load_messages(row.id).is_err());
    let read = |id| {
        repo.current_tool_exchange("/project", row.id, row.created_at, id)
            .unwrap()
    };
    let (a, b) = read(call.id).unwrap();
    assert_eq!((a.id, b.id), (call.id, result.id));
    assert_eq!(a.parts.as_slice(), std::slice::from_ref(&arg));
    assert_eq!(b.parts.as_slice(), std::slice::from_ref(&answer));
    assert!(read(result.id).is_none());
    assert!(repo
        .current_tool_exchange("/project", other.id, row.created_at, call.id)
        .unwrap()
        .is_none());
    assert!(repo
        .current_tool_exchange("/other", row.id, row.created_at, call.id)
        .unwrap()
        .is_none());
    assert!(repo
        .current_tool_exchange("/project", row.id, row.created_at + 1, call.id)
        .unwrap()
        .is_none());
    repo.set_session_archived(row.id, true).unwrap();
    assert!(read(call.id).is_none());
    repo.set_session_archived(row.id, false).unwrap();
    assert!(read(call.id).is_some());
    let next = message(Role::Assistant, vec![arg]);
    repo.append_message(&next).unwrap();
    repo.append_message(&message(Role::System, vec![])).unwrap();
    repo.append_message(&message(Role::Tool, vec![answer]))
        .unwrap();
    assert!(read(next.id).is_none());
    assert!(read(call.id).is_some());
    repo.append_message(&message(Role::User, vec![MessagePart::text("later")]))
        .unwrap();
    assert!(read(call.id).is_none());
}

#[test]
fn reviewed_approvals_only_forget_one_group_and_preserve_other_rules() {
    use PermissionAction::{Shell, Subagent};
    use PermissionEffect::{Allow, Ask, Deny};
    let (_dir, _, repo) = open_temp_repository();
    let workspace = "/repo";
    let one = "classify:google/gemini-decision-1";
    let two = "classify:google/gemini-decision-2";
    let luna = "classify:openai/gpt-6-luna";
    for (action, pattern, effect) in [
        (Shell, "private-command --project=hidden", Allow),
        (Shell, "second", Allow),
        (Shell, "deny-me", Deny),
        (Shell, "ask-me", Ask),
        (Subagent, "worker-title", Allow),
        (Subagent, "classify:google/gemini-decision-3", Allow),
        (Subagent, one, Allow),
        (Subagent, two, Allow),
        (Subagent, luna, Allow),
    ] {
        repo.upsert_approval(workspace, action, pattern, effect)
            .expect("seed");
    }
    repo.upsert_approval("/other", Subagent, two, Allow)
        .expect("other");
    let review = repo.review_approvals(workspace).expect("review");
    assert_eq!(
        review
            .counts()
            .iter()
            .map(|(k, &n)| (k.as_str(), n))
            .collect::<Vec<_>>(),
        [(one, 1), (two, 1), (luna, 1), ("shell", 2), ("subagent", 2)]
    );
    for (path, label) in [
        ("/other", two),
        (workspace, "*"),
        (workspace, "worker-title"),
        (workspace, "read"),
    ] {
        assert_eq!(
            repo.forget_approvals(path, &review, label)
                .expect("invalid"),
            None
        );
    }
    assert_eq!(
        repo.forget_approvals(workspace, &review, two)
            .expect("one model"),
        Some(1)
    );
    assert_eq!(
        repo.forget_approvals(workspace, &review, "shell")
            .expect("stale"),
        None
    );
    let review = repo.review_approvals(workspace).expect("refresh");
    assert_eq!(
        repo.forget_approvals(workspace, &review, "shell")
            .expect("shell"),
        Some(2)
    );
    assert_eq!(repo.list_approvals(workspace).expect("remaining").len(), 6);
    assert_eq!(
        repo.approval_effect(workspace, Shell, "deny-me")
            .expect("deny"),
        Some(Deny)
    );
    assert_eq!(
        repo.approval_effect(workspace, Shell, "ask-me")
            .expect("ask"),
        Some(Ask)
    );
    assert_eq!(
        repo.approval_effect(workspace, Subagent, two)
            .expect("gone"),
        None
    );
    for target in [one, luna, "worker-title"] {
        assert_eq!(
            repo.approval_effect(workspace, Subagent, target)
                .expect("untouched"),
            Some(Allow)
        );
    }
    assert_eq!(
        repo.approval_effect("/other", Subagent, two)
            .expect("other project"),
        Some(Allow)
    );
}

#[test]
fn an_equal_count_replacement_or_partial_delete_never_consumes_a_reviewed_group() {
    use PermissionAction::Edit;
    use PermissionEffect::Allow;
    let (_dir, db, repo) = open_temp_repository();
    for name in ["first", "second"] {
        repo.upsert_approval("/work", Edit, name, Allow)
            .expect("seed");
    }
    let old = repo.review_approvals("/work").expect("review");
    let other = SqliteRepository::open(&db).expect("independent connection");
    assert!(other
        .delete_approval("/work", Edit, "first")
        .expect("replace"));
    other
        .upsert_approval("/work", Edit, "first", Allow)
        .expect("reinsert same target");
    assert_eq!(
        repo.forget_approvals("/work", &old, "edit").expect("stale"),
        None
    );
    let new = repo.review_approvals("/work").expect("refresh");
    let before = repo.list_approvals("/work").expect("before");
    assert_eq!(before.len(), 2);
    assert_eq!(before[1].pattern, "first");
    Connection::open(&db).expect("raw").execute_batch(
        "CREATE TRIGGER fail_second BEFORE DELETE ON permission_approvals WHEN old.pattern='first'
         BEGIN SELECT RAISE(ABORT,'test interruption'); END;"
    ).expect("trigger");
    assert!(repo.forget_approvals("/work", &new, "edit").is_err());
    assert_eq!(other.list_approvals("/work").expect("rollback"), before);
}

#[test]
fn reviewed_approvals_roll_back_all_deletions_when_owner_changed_at_commit() {
    use PermissionAction::Edit;
    use PermissionEffect::Allow;
    let (_dir, path, repo) = open_temp_repository();
    let other = SqliteRepository::open(&path).expect("second connection");
    for pattern in ["first", "second"] {
        repo.upsert_approval("/work", Edit, pattern, Allow)
            .expect("seed");
    }
    let review = repo.review_approvals("/work").expect("review");
    let mut calls = 0;
    let mut refuse = || {
        calls += 1;
        None::<()>
    };
    assert_eq!(
        repo.forget_approvals_if("/work", &review, "edit", &mut refuse)
            .expect("rollback"),
        None
    );
    assert_eq!(calls, 1);
    assert_eq!(other.list_approvals("/work").expect("rollback").len(), 2);
    assert_eq!(
        repo.forget_approvals_if("/work", &review, "edit", || Some(()))
            .expect("commit"),
        Some(2)
    );
    assert!(other.list_approvals("/work").expect("empty").is_empty());
    assert_eq!(
        repo.forget_approvals_if("/work", &review, "edit", || -> Option<()> {
            panic!("stale review requested an owner")
        })
        .expect("stale"),
        None
    );
}

#[test]
fn steer_receipts_require_exact_primary_owner_and_single_persisted_text() {
    let (_dir, path, repo) = open_temp_repository();
    let root = repo
        .create_session(&NewSession::new("same", "model"))
        .unwrap();
    let other = repo
        .create_session(&NewSession::new("same", "model"))
        .unwrap();
    let child = repo
        .create_session(&NewSession::new("same", "model").with_parent_id(root.id))
        .unwrap();
    let text = "keep  spaces\n雪 and \"quotes\"";
    let mut steer = Message::text(root.id, Role::User, text, now_millis());
    let check = |owner: &opencode_storage::repository::SessionRecord, id, body: &str| {
        repo.steer_delivered(owner, id, body).unwrap()
    };
    assert_eq!(check(&root, steer.id, text), Some(false));
    let repeated = Message::text(root.id, Role::User, text, now_millis());
    repo.append_message(&repeated).unwrap();
    assert_eq!(check(&root, steer.id, text), Some(false));
    repo.append_message(&steer).unwrap();
    assert_eq!(check(&root, steer.id, text), Some(true));
    assert_eq!(check(&other, steer.id, text), None);
    assert_eq!(check(&child, steer.id, text), None);
    let worker = Message::text(child.id, Role::User, text, now_millis());
    repo.append_message(&worker).unwrap();
    let mut disguised = child.clone();
    disguised.parent_id = None;
    assert_eq!(check(&disguised, worker.id, text), None);
    let mut stale = root.clone();
    stale.workspace_path = "elsewhere".into();
    assert_eq!(check(&stale, steer.id, text), None);
    stale = root.clone();
    stale.created_at += 1;
    assert_eq!(check(&stale, steer.id, text), None);
    for wrong in [
        "keep spaces\n雪 and \"quotes\"",
        "different",
        "",
        " trailing",
    ] {
        assert_eq!(check(&root, steer.id, wrong), None);
    }
    let answer = Message::text(root.id, Role::Assistant, text, now_millis());
    repo.append_message(&answer).unwrap();
    assert_eq!(check(&root, answer.id, text), None);
    // Corruption or large attachments in unrelated history cannot interfere.
    let raw = Connection::open(path).unwrap();
    raw.execute(
        "UPDATE message_parts SET payload_json = 'broken' WHERE message_id = ?1",
        [answer.id.to_string()],
    )
    .unwrap();
    assert_eq!(check(&root, steer.id, text), Some(true));
    steer.parts.push(MessagePart::text("hidden suffix"));
    repo.save_message(&steer).unwrap();
    assert_eq!(check(&root, steer.id, text), None);
    steer.parts.pop();
    repo.save_message(&steer).unwrap();
    raw.execute(
        "UPDATE message_parts SET kind='tool_result' WHERE message_id=?1",
        [steer.id.to_string()],
    )
    .unwrap();
    assert_eq!(check(&root, steer.id, text), None);
    assert!(repo.delete_session(root.id).unwrap());
    assert_eq!(check(&root, steer.id, text), None);
}

#[test]
fn saved_prompt_checks_timestamp_archive_exact_owner_and_canonical_single_text() {
    let (_dir, path, repo) = open_temp_repository();
    let owner = repo
        .create_session(&NewSession::new("same", "model"))
        .unwrap();
    let other = repo
        .create_session(&NewSession::new("same", "model"))
        .unwrap();
    let child = repo
        .create_session(&NewSession::new("same", "model").with_parent_id(owner.id))
        .unwrap();
    let text = "  keep spaces\n雪 and \"quotes\"  ";
    let mut row = Message::text(owner.id, Role::User, text, now_millis());
    let id = row.id;
    let at = row.created_at;
    let check = |owner: &opencode_storage::repository::SessionRecord, id, at, text: &str| {
        repo.matches_saved_prompt(owner, id, at, text).unwrap()
    };
    assert!(!check(&owner, id, at, text));
    repo.append_message(&row).unwrap();
    assert!(check(&owner, id, at, text));
    assert!(!check(&owner, id, at + 1, text));
    assert!(!check(&owner, id, at, text.trim()));
    assert!(!check(&other, id, at, text));
    let mut stale = owner.clone();
    stale.workspace_path = "other".into();
    assert!(!check(&stale, id, at, text));
    stale = owner.clone();
    stale.created_at += 1;
    assert!(!check(&stale, id, at, text));
    for (session, role) in [(child.id, Role::User), (owner.id, Role::Assistant)] {
        let invalid = Message::text(session, role, text, at);
        repo.append_message(&invalid).unwrap();
        let mut forged = if session == child.id {
            child.clone()
        } else {
            owner.clone()
        };
        forged.parent_id = None;
        assert!(!check(&forged, invalid.id, at, text));
    }
    let steer = Message::text(owner.id, Role::User, "steer", at);
    let absent = Uuid::new_v4();
    repo.append_message(&steer).unwrap();
    repo.set_session_archived(owner.id, true).unwrap();
    assert!(!check(&owner, id, at, text));
    assert_eq!(
        repo.steer_delivered(&owner, steer.id, "steer").unwrap(),
        Some(true)
    );
    assert_eq!(
        repo.steer_delivered(&owner, absent, "steer").unwrap(),
        Some(false)
    );
    assert_eq!(
        repo.steer_delivered(&owner, steer.id, "other").unwrap(),
        None
    );
    repo.set_session_archived(owner.id, false).unwrap();
    assert!(check(&owner, id, at, text));
    row.parts.push(MessagePart::text("second"));
    repo.save_message(&row).unwrap();
    assert!(!check(&owner, id, at, text));
    row.parts.pop();
    repo.save_message(&row).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute(
        "UPDATE message_parts SET payload_json=' ' || payload_json WHERE message_id=?1",
        [id.to_string()],
    )
    .unwrap();
    assert!(!check(&owner, id, at, text));
    // Even a corrupt oversized replacement of the requested part or an
    // unrelated row cannot trigger JSON or media decoding.
    db.execute("UPDATE message_parts SET kind='recording', payload_json=zeroblob(4194304) WHERE message_id=?1",[id.to_string()]).unwrap();
    assert!(!check(&owner, id, at, text));
    assert!(check(&owner, steer.id, at, "steer"));
    db.execute("UPDATE message_parts SET kind='text', payload_json=CAST(payload_json AS TEXT) WHERE message_id=?1",[id.to_string()]).unwrap();
    assert!(!check(&owner, id, at, text));
}

#[test]
fn saved_prompt_limit_is_bytes_and_never_changes_steering_character_limits() {
    let (_dir, _path, repo) = open_temp_repository();
    let owner = repo
        .create_session(&NewSession::new("root", "model"))
        .unwrap();
    let text = "🙂".repeat(16 * 1024);
    for (text, allowed) in [(text.clone(), true), (text + "x", false)] {
        let row = Message::text(owner.id, Role::User, &text, now_millis());
        repo.append_message(&row).unwrap();
        assert_eq!(
            repo.matches_saved_prompt(&owner, row.id, row.created_at, &text)
                .unwrap(),
            allowed
        );
        assert_eq!(
            repo.steer_delivered(&owner, row.id, &text).unwrap(),
            Some(true)
        );
    }
}

#[test]
fn saved_prompt_checks_and_steering_remain_read_only_on_older_databases() {
    let (_dir, path, repo) = open_temp_repository();
    let owner = repo
        .create_session(&NewSession::new("root", "model"))
        .unwrap();
    let message = Message::text(owner.id, Role::User, "approved", now_millis());
    repo.append_message(&message).unwrap();
    drop(repo);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE session_archives;").unwrap();
    drop(db);
    let readonly =
        || Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let repo = SqliteRepository::from_connection(readonly()).unwrap();
    assert_eq!(
        repo.steer_delivered(&owner, message.id, "approved")
            .unwrap(),
        Some(true)
    );
    assert!(repo
        .matches_saved_prompt(&owner, message.id, message.created_at, "approved")
        .unwrap());
    assert!(!readonly().table_exists(None, "session_archives").unwrap());
}
