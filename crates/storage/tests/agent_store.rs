//! Integration tests for the `SqliteRepository as MessageStore` adapter (T1.D1).
//!
//! The adapter is the only storage-specific code the agent runtime touches: it
//! delegates to the existing repository methods and maps `StorageError` into
//! `AgentError::Storage`. These tests round-trip messages through the trait
//! (including every `MessagePart` kind), check upsert ordering, session
//! scoping and the error mapping. Every test uses a private temp database or an
//! in-memory database; nothing touches the network or a shared file.

use std::sync::Arc;

use opencode_core::agent::{AgentError, InMemoryMessageStore, MessageStore, SessionSpec};
use opencode_core::{now_millis, AgentMode, Message, MessagePart, Role};
use opencode_storage::repository::{NewSession, SqliteRepository};
use tempfile::TempDir;
use uuid::Uuid;

fn open_temp_repository() -> (TempDir, SqliteRepository) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db_path = dir.path().join("state").join("opencode.db");
    let repository = SqliteRepository::open(&db_path).expect("open repository");
    (dir, repository)
}

fn create_session(repository: &SqliteRepository, title: &str) -> Uuid {
    repository
        .create_session(&NewSession::new("/tmp/work", "test-model").with_title(title))
        .expect("create session")
        .id
}

#[test]
fn messages_round_trip_through_the_message_store_trait() {
    let (_dir, repository) = open_temp_repository();
    let session_id = create_session(&repository, "round trip");

    // Use the adapter through `Arc<dyn MessageStore>`, the way `AgentRunner` does.
    let store: Arc<dyn MessageStore> = Arc::new(repository);
    assert!(
        store
            .load_messages(session_id)
            .expect("load empty")
            .is_empty(),
        "a fresh session has no messages"
    );

    let user = Message::new(
        session_id,
        Role::User,
        vec![MessagePart::text("read the file please")],
        now_millis(),
    );
    let call_id = "call-round-trip";
    let assistant = Message::new(
        session_id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("thinking...", Some("sig-verbatim".to_owned())),
            MessagePart::text("Let me read it."),
            MessagePart::tool_call(call_id, "read", serde_json::json!({ "path": "a.txt" })),
            MessagePart::step_meta("test-model", 10, 5, 2, 1, 0.000_015),
        ],
        now_millis(),
    );
    let tool = Message::new(
        session_id,
        Role::Tool,
        vec![MessagePart::tool_result(
            call_id, "read", "1: hello", false, false,
        )],
        now_millis(),
    );

    for message in [&user, &assistant, &tool] {
        store.save_message(message).expect("save message");
    }

    let loaded = store.load_messages(session_id).expect("load messages");
    assert_eq!(loaded, vec![user, assistant, tool]);
    assert!(loaded[0]
        .parts
        .contains(&MessagePart::text("read the file please")));
    assert!(matches!(
        &loaded[1].parts[0],
        MessagePart::Reasoning { text, signature }
            if text == "thinking..." && signature.as_deref() == Some("sig-verbatim")
    ));
    assert_eq!(loaded[2].role, Role::Tool);
}

#[test]
fn saving_an_existing_message_rewrites_it_in_place() {
    let (_dir, repository) = open_temp_repository();
    let session_id = create_session(&repository, "upsert");
    let store: Arc<dyn MessageStore> = Arc::new(repository);

    let user = Message::text(session_id, Role::User, "start", now_millis());
    let mut assistant = Message::new(
        session_id,
        Role::Assistant,
        vec![MessagePart::text("partial")],
        now_millis(),
    );
    let tool = Message::new(
        session_id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "call-1", "read", "ok", false, false,
        )],
        now_millis(),
    );
    store.save_message(&user).expect("save user");
    store.save_message(&assistant).expect("save assistant");
    store.save_message(&tool).expect("save tool");

    // Rewrite the assistant message in place with the finished content.
    assistant.parts = vec![
        MessagePart::text("partial and complete"),
        MessagePart::step_meta("test-model", 3, 4, 0, 0, 0.0),
    ];
    store.save_message(&assistant).expect("rewrite assistant");

    let loaded = store.load_messages(session_id).expect("load messages");
    assert_eq!(loaded.len(), 3, "upsert must not append a duplicate");
    assert_eq!(loaded[0], user);
    assert_eq!(loaded[1], assistant);
    assert_eq!(loaded[2], tool, "rewriting must not reorder later messages");
    assert_eq!(
        loaded[1].parts[0],
        MessagePart::text("partial and complete")
    );
}

#[test]
fn messages_are_scoped_to_their_session() {
    let (_dir, repository) = open_temp_repository();
    let first_session = create_session(&repository, "first");
    let second_session = create_session(&repository, "second");
    let store: Arc<dyn MessageStore> = Arc::new(repository);

    let first = Message::text(first_session, Role::User, "one", now_millis());
    let second = Message::text(second_session, Role::User, "two", now_millis());
    let third = Message::text(first_session, Role::User, "three", now_millis());
    store.save_message(&first).expect("save first");
    store.save_message(&second).expect("save second");
    store.save_message(&third).expect("save third");

    assert_eq!(
        store.load_messages(first_session).expect("load first"),
        vec![first, third]
    );
    assert_eq!(
        store.load_messages(second_session).expect("load second"),
        vec![second]
    );
}

#[test]
fn storage_errors_surface_as_typed_agent_storage_errors() {
    let (_dir, repository) = open_temp_repository();
    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());
    let unknown_session = Uuid::new_v4();

    // Loading an unknown session is an empty history, matching the repository.
    assert!(store
        .load_messages(unknown_session)
        .expect("load unknown session")
        .is_empty());

    // Saving into an unknown session is a typed error, never a panic.
    let orphan = Message::text(unknown_session, Role::User, "hello", now_millis());
    match store.save_message(&orphan) {
        Err(AgentError::Storage(message)) => {
            assert!(
                message.contains("session not found"),
                "expected the session-not-found diagnostic, got: {message}"
            );
            assert!(
                message.contains(&unknown_session.to_string()),
                "expected the missing session id in the diagnostic, got: {message}"
            );
        }
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }

    // The failed save leaves the store untouched and usable.
    let session_id = create_session(&repository, "after failure");
    assert!(store.load_messages(session_id).expect("load").is_empty());
    let valid = Message::text(session_id, Role::User, "hello", now_millis());
    store.save_message(&valid).expect("save after failure");
    assert_eq!(store.load_messages(session_id).expect("load"), vec![valid]);
}

#[test]
fn update_session_title_delegates_to_the_repository_and_maps_errors() {
    let (_dir, repository) = open_temp_repository();
    let session_id = create_session(&repository, "before");
    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());

    store
        .update_session_title(session_id, "after")
        .expect("update session title through the trait");
    let session = repository
        .get_session(session_id)
        .expect("get session")
        .expect("session exists");
    assert_eq!(session.title, "after");

    let unknown = Uuid::new_v4();
    match store.update_session_title(unknown, "nope") {
        Err(AgentError::Storage(message)) => {
            assert!(
                message.contains("session not found"),
                "expected the session-not-found diagnostic, got: {message}"
            );
        }
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }
}

#[test]
fn in_memory_store_matches_the_trait_contract() {
    // Core exports `InMemoryMessageStore`; verify it is usable as `dyn MessageStore`
    // and follows the same upsert/order/session rules as the SQLite adapter.
    let store: Arc<dyn MessageStore> = Arc::new(InMemoryMessageStore::new());
    let session_id = Uuid::new_v4();
    let other_session = Uuid::new_v4();
    let first = Message::text(session_id, Role::User, "first", now_millis());
    let foreign = Message::text(other_session, Role::User, "foreign", now_millis());
    let mut second = Message::new(
        session_id,
        Role::Assistant,
        vec![MessagePart::text("draft")],
        now_millis(),
    );
    store.save_message(&first).expect("save first");
    store.save_message(&foreign).expect("save foreign");
    store.save_message(&second).expect("save second");
    second.parts = vec![MessagePart::text("final")];
    store.save_message(&second).expect("rewrite second");

    assert_eq!(
        store.load_messages(session_id).expect("load first session"),
        vec![first, second]
    );
    assert_eq!(
        store
            .load_messages(other_session)
            .expect("load other session"),
        vec![foreign]
    );
}

#[test]
fn create_session_delegates_to_the_repository_and_returns_session_info() {
    let (_dir, repository) = open_temp_repository();
    let parent = create_session(&repository, "parent");
    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());

    let spec = SessionSpec::new("/tmp/work", "cheap-model")
        .with_parent_id(parent)
        .with_mode(AgentMode::Explore);
    let info = store
        .create_session(&spec)
        .expect("create child session through the trait");
    assert_eq!(info.parent_id, Some(parent));
    assert_eq!(info.mode, AgentMode::Explore);
    assert_eq!(info.model_id, "cheap-model");
    assert_eq!(info.workspace_path, "/tmp/work");
    assert_eq!(info.title, "");
    assert!(info.created_at > 0);
    assert!(info.updated_at >= info.created_at);

    let row = repository
        .get_session(info.id)
        .expect("get child session")
        .expect("child session row exists");
    assert_eq!(row.parent_id, Some(parent));
    assert_eq!(row.mode, AgentMode::Explore);
    assert_eq!(row.model_id, "cheap-model");
    assert_eq!(row.workspace_path, "/tmp/work");
    assert_eq!(row.title, "");

    // A root session (no parent, default Build mode) works through the same path.
    let root = store
        .create_session(&SessionSpec::new("/tmp/root", "model"))
        .expect("create root session");
    let row = repository
        .get_session(root.id)
        .expect("get root session")
        .expect("root session row exists");
    assert_eq!(row.parent_id, None);
    assert_eq!(row.mode, AgentMode::Build);

    // A missing parent is a typed storage error, never a panic.
    let orphan = SessionSpec::new("/tmp/work", "cheap-model").with_parent_id(Uuid::new_v4());
    match store.create_session(&orphan) {
        Err(AgentError::Storage(message)) => assert!(
            message.contains("session not found"),
            "expected the session-not-found diagnostic, got: {message}"
        ),
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }
}

#[test]
fn session_title_reads_the_repository_and_reports_unknown_sessions_as_none() {
    let (_dir, repository) = open_temp_repository();
    let session_id = repository
        .create_session(&NewSession::new("/tmp/work", "test-model"))
        .expect("create session")
        .id;
    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());

    assert_eq!(
        store.session_title(session_id).expect("read empty title"),
        Some(String::new()),
        "an untitled session reports an empty title (not None)"
    );
    store
        .update_session_title(session_id, "Named")
        .expect("update title");
    assert_eq!(
        store.session_title(session_id).expect("read updated title"),
        Some("Named".to_owned())
    );
    assert_eq!(
        store
            .session_title(Uuid::new_v4())
            .expect("unknown session is not an error"),
        None
    );
}

#[test]
fn update_session_mode_delegates_to_the_repository_and_maps_errors() {
    let (_dir, repository) = open_temp_repository();
    let session_id = create_session(&repository, "modes");
    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());

    store
        .update_session_mode(session_id, AgentMode::Plan)
        .expect("switch to plan");
    assert_eq!(
        repository
            .get_session(session_id)
            .expect("get session")
            .expect("session exists")
            .mode,
        AgentMode::Plan
    );
    store
        .update_session_mode(session_id, AgentMode::Explore)
        .expect("switch to explore");
    assert_eq!(
        repository
            .get_session(session_id)
            .expect("get session")
            .expect("session exists")
            .mode,
        AgentMode::Explore
    );

    match store.update_session_mode(Uuid::new_v4(), AgentMode::Build) {
        Err(AgentError::Storage(message)) => assert!(
            message.contains("session not found"),
            "expected the session-not-found diagnostic, got: {message}"
        ),
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }
}

#[test]
fn default_metadata_methods_keep_message_only_stores_working() {
    let store: Arc<dyn MessageStore> = Arc::new(InMemoryMessageStore::new());
    let session_id = Uuid::new_v4();

    assert_eq!(
        store
            .session_title(session_id)
            .expect("default session_title"),
        None,
        "a message-only store reports no title metadata so titling is skipped"
    );
    store
        .update_session_title(session_id, "ignored")
        .expect("default update_session_title is a no-op");
    store
        .update_session_mode(session_id, AgentMode::Plan)
        .expect("default update_session_mode is a no-op");
    match store.create_session(&SessionSpec::new("/tmp/work", "model")) {
        Err(AgentError::Unsupported(message)) => assert!(
            message.contains("does not support creating sessions"),
            "unexpected unsupported diagnostic: {message}"
        ),
        other => panic!("expected AgentError::Unsupported, got {other:?}"),
    }
}
