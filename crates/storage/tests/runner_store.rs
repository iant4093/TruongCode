//! Exercise stale handles through the same MessageStore that the runner uses.

use opencode_core::{
    agent::{
        AgentError, AuxiliaryKind, AuxiliaryUsage, MessageStore, NativeBoundary, NativeCheckpoint,
        SessionSpec,
    },
    AgentMode, Message, ProviderReplay, Role, TokenUsage,
};
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use rusqlite::{params, Connection};
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

const HERE: &str = "/work/initial";
const THERE: &str = "/work/other";

struct Fixture {
    first: SqliteRepository,
    other: SqliteRepository,
    sql: Connection,
    row: SessionRecord,
    store: Arc<dyn MessageStore>,
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("history.db");
        let first = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let sql = Connection::open(path).unwrap();
        let row = first
            .create_session(&NewSession::new(HERE, "model"))
            .unwrap();
        let store = first.runner_store(&row, HERE);
        Self {
            first,
            other,
            sql,
            row,
            store,
            dir,
        }
    }

    fn child(&self, parent: Uuid) -> Uuid {
        self.store.create_session(&child_spec(parent)).unwrap().id
    }

    fn charges(&self) -> i64 {
        self.sql
            .query_row("SELECT count(*) FROM session_auxiliary_usage", [], |r| {
                r.get(0)
            })
            .unwrap()
    }
}

fn child_spec(parent: Uuid) -> SessionSpec {
    SessionSpec::new(HERE, "worker")
        .with_parent_id(parent)
        .with_mode(AgentMode::Explore)
        .with_title("Check")
}

fn check_changed<T>(result: Result<T, AgentError>) {
    assert!(
        matches!(result,Err(AgentError::Storage(error)) if error=="The chat changed. Open it again.")
    );
}

fn answer(id: Uuid) -> Message {
    Message::text(id, Role::Assistant, "delayed", 4)
}

#[test]
fn moved_chat_refuses_late_stream_updates_private_state_and_accounting() {
    let f = Fixture::new();
    let id = f.row.id;
    let owner = &f.store;
    let first = Message::text(id, Role::User, "start", 1);
    let mut part = answer(id);
    owner.save_message(&first).unwrap();
    owner.save_message(&part).unwrap();
    part.parts = vec![opencode_core::MessagePart::text("partial")];
    owner.save_message(&part).unwrap();
    let checkpoint = NativeCheckpoint {
        boundary: NativeBoundary {
            id: Uuid::new_v4(),
            session_id: id,
            cutoff: first.id,
            tail: part.id,
            created_at: 2,
        },
        state: ProviderReplay {
            provider: "mock".into(),
            data: json!(["private-provider-state"]),
        },
    };
    let mut usage = AuxiliaryUsage {
        id: Uuid::new_v4(),
        session_id: id,
        kind: AuxiliaryKind::Compaction,
        model_id: "model".to_owned(),
        usage: TokenUsage::default(),
        cost_usd: 0.1,
        created_at: 3,
    };
    owner.record_auxiliary_usage(&usage).unwrap();
    owner.record_auxiliary_usage(&usage).unwrap();
    assert_eq!(f.charges(), 1);
    assert!(owner.supports_native_compaction());
    owner.save_native_checkpoint(&checkpoint).unwrap();
    assert!(owner.native_checkpoint(id).unwrap().is_some());
    owner
        .discard_native_checkpoint(id, checkpoint.boundary.id)
        .unwrap();
    assert!(owner.native_checkpoint(id).unwrap().is_none());
    owner.save_native_checkpoint(&checkpoint).unwrap();

    let review = f.other.review_session_move(id).unwrap();
    let moved = f.other.move_session_if_current(&review, THERE).unwrap();
    assert!(moved.changed);
    let fresh = f.other.runner_store(&moved.session, THERE);
    assert_eq!(fresh.load_messages(id).unwrap(), vec![first, part.clone()]);
    fresh.update_session_title(id, "owner's title").unwrap();
    // Set up private state from the new workspace. It must be unaffected
    // even if a failed retry in the old workspace has the generation ID.
    fresh.save_native_checkpoint(&checkpoint).unwrap();
    part.parts = vec![opencode_core::MessagePart::text("late delta")];
    check_changed(owner.load_messages(id));
    check_changed(owner.save_message(&part));
    check_changed(owner.save_message(&answer(id)));
    check_changed(owner.session_title(id));
    check_changed(owner.update_session_mode(id, AgentMode::Plan));
    check_changed(owner.update_session_title(id, "old"));
    check_changed(owner.set_generated_title_if_blank(id, "old"));
    check_changed(owner.create_session(&child_spec(id)));
    assert!(!owner.supports_native_compaction());
    check_changed(owner.native_checkpoint(id));
    check_changed(owner.save_native_checkpoint(&checkpoint));
    check_changed(owner.discard_native_checkpoint(id, checkpoint.boundary.id));
    usage.id = Uuid::new_v4();
    check_changed(owner.record_auxiliary_usage(&usage));
    assert_eq!(f.charges(), 1);
    assert!(fresh.native_checkpoint(id).unwrap().is_some());
    let row = f.other.get_session(id).unwrap().unwrap();
    assert_eq!(row.title, "owner's title");
    assert_eq!(row.mode, AgentMode::Build);
    let messages = fresh.load_messages(id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[1].parts,
        vec![opencode_core::MessagePart::text("partial")]
    );
    // The caller must have selected the workspace independently.
    check_changed(f.first.runner_store(&row, HERE).load_messages(id));
    check_changed(f.first.runner_store(&f.row, THERE).load_messages(id));
}

#[test]
fn deleting_then_reusing_a_uuid_cannot_adopt_an_old_runner() {
    let f = Fixture::new();
    let id = f.row.id;
    assert!(f.other.delete_session(id).unwrap());
    check_changed(f.store.save_message(&answer(id)));
    check_changed(f.store.load_messages(id));
    assert!(f.other.get_session(id).unwrap().is_none());
    f.sql.execute(
        "INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at) VALUES (?1,?2,'new',?3,?3)",
        params![id.to_string(),HERE,f.row.created_at+1],
    ).unwrap();
    let new = Message::text(id, Role::User, "another private conversation", 9);
    f.other.save_message(&new).unwrap();
    check_changed(f.store.load_messages(id));
    check_changed(f.store.save_message(&answer(id)));
    check_changed(f.store.set_generated_title_if_blank(id, "old"));
    assert_eq!(f.other.load_messages(id).unwrap(), vec![new]);
    assert_eq!(f.other.get_session(id).unwrap().unwrap().title, "");
}

#[test]
fn delegated_workers_cannot_address_peers_or_follow_reparented_conversations() {
    let f = Fixture::new();
    let id = f.row.id;
    let unrelated = f
        .other
        .create_session(&NewSession::new(HERE, "model"))
        .unwrap();
    let foreign = f
        .other
        .create_session(&NewSession::new(THERE, "model").with_parent_id(id))
        .unwrap();
    let child = f.child(id);
    let nested = f.child(child);
    let peer = f.child(id);
    f.store.save_message(&answer(child)).unwrap();
    f.store.save_message(&answer(nested)).unwrap();
    let spec = SessionSpec::new(HERE, "worker");
    check_changed(f.store.create_session(&spec));
    check_changed(f.store.create_session(&spec.with_parent_id(nested)));
    check_changed(
        f.store
            .create_session(&SessionSpec::new(THERE, "worker").with_parent_id(id)),
    );
    check_changed(f.store.create_session(&child_spec(unrelated.id)));
    check_changed(f.store.load_messages(unrelated.id));
    check_changed(f.store.load_messages(foreign.id));

    let resume = f.other.runner_store(&f.row, HERE);
    check_changed(resume.save_message(&answer(child)));
    check_changed(resume.load_messages(nested));
    assert_eq!(resume.load_messages(child).unwrap().len(), 1);
    assert_eq!(resume.load_messages(nested).unwrap().len(), 1);
    resume.save_message(&answer(nested)).unwrap();
    let worker = f
        .first
        .runner_store(&f.first.get_session(child).unwrap().unwrap(), HERE);
    check_changed(worker.load_messages(id));
    check_changed(worker.load_messages(peer));
    check_changed(worker.update_session_mode(id, AgentMode::Plan));
    assert_eq!(worker.load_messages(nested).unwrap().len(), 2);
    f.sql
        .execute(
            "UPDATE sessions SET parent_id=?1 WHERE id=?2",
            params![peer.to_string(), nested.to_string()],
        )
        .unwrap();
    check_changed(f.store.load_messages(nested));
    check_changed(resume.save_message(&answer(nested)));
    check_changed(worker.load_messages(nested));
    f.sql
        .execute(
            "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
            [id.to_string()],
        )
        .unwrap();
    check_changed(worker.load_messages(child));
    check_changed(f.store.save_message(&answer(peer)));
    check_changed(f.store.create_session(&child_spec(child)));
    assert_eq!(f.other.load_messages(nested).unwrap().len(), 2);
}

#[test]
fn legitimate_owner_updates_preserve_manual_titles_and_archive_choices() {
    let f = Fixture::new();
    let id = f.row.id;
    assert_eq!(
        f.store.set_generated_title_if_blank(id, "   ").unwrap(),
        None
    );
    f.other.set_session_archived(id, true).unwrap();
    assert_eq!(
        f.store.set_generated_title_if_blank(id, "late").unwrap(),
        None
    );
    f.other.set_session_archived(id, false).unwrap();
    let stamp = f
        .store
        .set_generated_title_if_blank(id, "generated")
        .unwrap()
        .unwrap();
    assert!(stamp > f.row.updated_at);
    assert_eq!(f.other.get_session(id).unwrap().unwrap().updated_at, stamp);
    f.other.update_session_title(id, "edited").unwrap();
    f.other.update_session_model(id, "updated-model").unwrap();
    assert_eq!(
        f.store.set_generated_title_if_blank(id, "late").unwrap(),
        None
    );
    assert_eq!(
        f.store.session_title(id).unwrap().as_deref(),
        Some("edited")
    );
    f.store.update_session_mode(id, AgentMode::Explore).unwrap();
    f.store.save_message(&answer(id)).unwrap();
    let row = f.other.get_session(id).unwrap().unwrap();
    assert_eq!(row.mode, AgentMode::Explore);
    assert_eq!(row.title, "edited");
    assert_eq!(row.model_id, "updated-model");
    assert_eq!(f.store.load_messages(id).unwrap().len(), 1);
}

#[test]
fn concurrent_move_wins_before_waiting_stream_and_title_writers() {
    let f = Fixture::new();
    let id = f.row.id;
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let review = f.other.review_session_move(id).unwrap();
    let writer = f.store.clone();
    let title = SqliteRepository::open(f.dir.path().join("history.db"))
        .unwrap()
        .runner_store(&f.row, HERE);
    let start = barrier.clone();
    let title_start = barrier.clone();
    let update = std::thread::spawn(move || {
        start.wait();
        writer.save_message(&answer(id))
    });
    // Use an independent connection: the move holds the SQLite writer slot.
    let late = std::thread::spawn(move || {
        title_start.wait();
        title.set_generated_title_if_blank(id, "stale")
    });
    let moved = f
        .other
        .move_session_if_current_and(&review, THERE, || {
            barrier.wait();
            true
        })
        .unwrap();
    assert!(moved.changed);
    check_changed(update.join().unwrap());
    check_changed(late.join().unwrap());
    assert!(f.other.load_messages(id).unwrap().is_empty());
    assert_eq!(f.other.get_session(id).unwrap().unwrap().title, "");
}

#[test]
fn losing_a_parent_does_not_promote_an_existing_worker_store() {
    let f = Fixture::new();
    let child = f.child(f.row.id);
    let record = f.first.get_session(child).unwrap().unwrap();
    let worker = f.first.runner_store(&record, HERE);
    worker.save_message(&answer(child)).unwrap();
    f.sql
        .execute(
            "UPDATE sessions SET parent_id=NULL WHERE id=?1",
            [child.to_string()],
        )
        .unwrap();
    for stale in [worker, f.first.runner_store(&record, HERE), f.store] {
        check_changed(stale.load_messages(child));
        check_changed(stale.save_message(&answer(child)));
        check_changed(stale.create_session(&child_spec(child)));
    }
    assert_eq!(f.other.load_messages(child).unwrap().len(), 1);
}
