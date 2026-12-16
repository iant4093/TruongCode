//! T65: per-session custom primary-agent selection (`session_agents` sidecar).
//!
//! Exercises the additive `CREATE TABLE IF NOT EXISTS` sidecar: default Build
//! (no row), set/get, Build clears, reopen persistence, session deletion
//! cascade and the invariant that `sessions.model_id` / `updated_at` are never
//! touched by an agent switch.

use opencode_storage::repository::{NewSession, SqliteRepository};
use tempfile::TempDir;
use uuid::Uuid;

fn open_temp() -> (TempDir, std::path::PathBuf, SqliteRepository) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("opencode.db");
    let repository = SqliteRepository::open(&path).expect("open repository");
    (dir, path, repository)
}

#[test]
fn default_is_build_and_agent_switches_persist_without_touching_the_session_row() {
    let (_dir, path, repository) = open_temp();
    let session = repository
        .create_session(&NewSession::new("/workspace", "chat-model"))
        .expect("create session");
    assert_eq!(
        repository.get_session_agent(session.id).expect("get agent"),
        None,
        "a new session defaults to Build (no sidecar row)"
    );

    // Select a custom primary agent: stored, session row unchanged.
    assert_eq!(
        repository
            .set_session_agent(session.id, Some("coach"))
            .expect("set agent"),
        Some("coach".to_owned())
    );
    assert_eq!(
        repository.get_session_agent(session.id).expect("get agent"),
        Some("coach".to_owned())
    );
    let stored = repository
        .get_session(session.id)
        .expect("get")
        .expect("session");
    assert_eq!(
        stored.model_id, "chat-model",
        "agent override never writes model_id"
    );
    assert_eq!(
        stored.updated_at, session.updated_at,
        "agent switch is not a transcript mutation"
    );

    // Re-selecting the same agent is an idempotent upsert.
    repository
        .set_session_agent(session.id, Some("coach"))
        .expect("upsert same");
    assert_eq!(
        repository.get_session_agent(session.id).expect("get agent"),
        Some("coach".to_owned())
    );

    // Switch to another custom agent.
    repository
        .set_session_agent(session.id, Some("reviewer"))
        .expect("switch");
    assert_eq!(
        repository.get_session_agent(session.id).expect("get agent"),
        Some("reviewer".to_owned())
    );

    // Reopen the database: the selection survives an app restart.
    drop(repository);
    let reopened = SqliteRepository::open(&path).expect("reopen");
    assert_eq!(
        reopened
            .get_session_agent(session.id)
            .expect("get after reopen"),
        Some("reviewer".to_owned())
    );
    let after_reopen = reopened
        .get_session(session.id)
        .expect("get")
        .expect("session");
    assert_eq!(after_reopen.model_id, "chat-model");
}

#[test]
fn build_clears_the_row_and_sessions_are_isolated() {
    let (_dir, _path, repository) = open_temp();
    let a = repository
        .create_session(&NewSession::new("/workspace", "chat-model"))
        .expect("session a");
    let b = repository
        .create_session(&NewSession::new("/workspace", "chat-model"))
        .expect("session b");

    repository
        .set_session_agent(a.id, Some("coach"))
        .expect("set a");
    repository
        .set_session_agent(b.id, Some("reviewer"))
        .expect("set b");
    assert_eq!(
        repository.get_session_agent(a.id).expect("get a"),
        Some("coach".to_owned())
    );
    assert_eq!(
        repository.get_session_agent(b.id).expect("get b"),
        Some("reviewer".to_owned())
    );

    // Build clears only A's row; B keeps its selection.
    assert_eq!(
        repository.set_session_agent(a.id, None).expect("clear a"),
        None
    );
    assert_eq!(repository.get_session_agent(a.id).expect("get a"), None);
    assert_eq!(
        repository.get_session_agent(b.id).expect("get b"),
        Some("reviewer".to_owned())
    );

    // Clearing an already-default session is a quiet no-op.
    assert_eq!(
        repository
            .set_session_agent(a.id, None)
            .expect("clear again"),
        None
    );
}

#[test]
fn deleting_a_session_cascades_to_its_agent_row_and_unknown_sessions_error() {
    let (_dir, _path, repository) = open_temp();
    let session = repository
        .create_session(&NewSession::new("/workspace", "chat-model"))
        .expect("create");
    repository
        .set_session_agent(session.id, Some("coach"))
        .expect("set agent");
    assert!(repository.delete_session(session.id).expect("delete"));
    assert_eq!(
        repository
            .get_session_agent(session.id)
            .expect("get after delete"),
        None,
        "ON DELETE CASCADE removes the sidecar row"
    );

    // Setting an agent for an unknown session is a clean typed error and
    // writes nothing.
    let unknown = Uuid::new_v4();
    match repository.set_session_agent(unknown, Some("coach")) {
        Err(opencode_storage::repository::StorageError::SessionNotFound(id)) => {
            assert_eq!(id, unknown);
        }
        other => panic!("expected SessionNotFound, got {other:?}"),
    }
    assert_eq!(
        repository.get_session_agent(unknown).expect("get unknown"),
        None
    );
}

#[test]
fn sidecar_table_is_created_for_databases_that_predate_t65() {
    let (dir, path, repository) = open_temp();
    let session = repository
        .create_session(&NewSession::new("/workspace", "chat-model"))
        .expect("create");
    // Simulate an older database by dropping the additive table, then reopen:
    // `from_connection` recreates it with CREATE TABLE IF NOT EXISTS without a
    // schema-version migration and existing sessions keep working.
    {
        let connection = rusqlite::Connection::open(&path).expect("raw open");
        connection
            .execute_batch("DROP TABLE session_agents;")
            .expect("drop sidecar");
    }
    let reopened = SqliteRepository::open(&path).expect("reopen");
    assert_eq!(reopened.get_session_agent(session.id).expect("get"), None);
    reopened
        .set_session_agent(session.id, Some("coach"))
        .expect("set after recreate");
    assert_eq!(
        reopened.get_session_agent(session.id).expect("get"),
        Some("coach".to_owned())
    );
    drop(dir);
}
