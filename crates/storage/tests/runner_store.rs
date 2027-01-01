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

fn title_request(f: &Fixture) -> Message {
    let prompt = Message::text(f.row.id, Role::User, "PRIVATE_FIRST_PROMPT", 1);
    f.store.save_message(&prompt).unwrap();
    f.store.save_message(&answer(f.row.id)).unwrap();
    assert_eq!(
        f.store.session_title(f.row.id).unwrap().as_deref(),
        Some("")
    );
    prompt
}

fn title_charge(id: Uuid) -> AuxiliaryUsage {
    AuxiliaryUsage {
        id: Uuid::new_v4(),
        session_id: id,
        kind: AuxiliaryKind::Title,
        model_id: "title-model".to_owned(),
        usage: TokenUsage::default(),
        cost_usd: 0.1,
        created_at: 3,
    }
}

#[test]
fn title_review_is_lazy_and_read_only_connections_still_see_blank_and_named_chats() {
    let f = Fixture::new();
    let id = f.row.id;
    let reader = SqliteRepository::from_connection(
        Connection::open_with_flags(
            f.dir.path().join("history.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap(),
    )
    .unwrap()
    .runner_store(&f.row, HERE);
    assert_eq!(reader.session_title(id).unwrap().as_deref(), Some(""));
    f.other.update_session_title(id, "Named").unwrap();
    assert_eq!(f.store.session_title(id).unwrap().as_deref(), Some("Named"));
    assert!(!f.sql.table_exists(None, "runner_title_reviews").unwrap());
    f.other.update_session_title(id, "").unwrap();
    let prompt = title_request(&f);
    assert_eq!(reader.session_title(id).unwrap().as_deref(), Some(""));
    let (session, owner, revision, seq): (String, String, String, i64) = f
        .sql
        .query_row("SELECT * FROM runner_title_reviews", [], |r| {
            assert_eq!(r.as_ref().column_count(), 4);
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(session, id.to_string());
    assert!(Uuid::parse_str(&owner).is_ok());
    assert!(Uuid::parse_str(&revision).is_ok());
    assert_eq!(
        seq,
        f.sql
            .query_row(
                "SELECT seq FROM messages WHERE id=?1",
                [prompt.id.to_string()],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
    );
    assert!(f
        .store
        .set_generated_title_if_blank(id, "Accepted")
        .unwrap()
        .is_some());
    assert_eq!(
        reader.session_title(id).unwrap().as_deref(),
        Some("Accepted")
    );
}

#[test]
fn title_source_rewind_edit_rename_and_archive_veto_only_the_suggestion() {
    for operation in [
        "rewind",
        "rewind-replace",
        "rewind-restore",
        "part-restore",
        "rename-clear",
        "archive-restore",
    ] {
        let f = Fixture::new();
        let id = f.row.id;
        let prompt = title_request(&f);
        match operation {
            "rewind" | "rewind-replace" | "rewind-restore" => {
                let plan = f.other.plan_rewind_to_message(id, prompt.id).unwrap();
                f.other.apply_rewind(&plan).unwrap();
                if operation == "rewind-replace" {
                    f.other
                        .save_message(&Message::text(id, Role::User, "different", 9))
                        .unwrap();
                } else if operation == "rewind-restore" {
                    f.other.save_message(&prompt).unwrap();
                }
            }
            "part-restore" => {
                f.sql.execute_batch(
                    "CREATE TEMP TABLE original AS SELECT * FROM message_parts;
                     UPDATE message_parts SET payload_json=json_set(payload_json,'$.text','Changed')
                        WHERE message_id IN (SELECT id FROM messages WHERE role='user');
                     UPDATE message_parts SET payload_json=(SELECT payload_json FROM original o WHERE o.id=message_parts.id);"
                ).unwrap();
                assert_eq!(f.other.load_messages(id).unwrap()[0], prompt);
            }
            "rename-clear" => {
                f.other.update_session_title(id, "Chosen").unwrap();
                f.other.update_session_title(id, "").unwrap();
            }
            "archive-restore" => {
                f.other.set_session_archived(id, true).unwrap();
                f.other.set_session_archived(id, false).unwrap();
            }
            _ => unreachable!(),
        }
        let before = f.other.get_session(id).unwrap().unwrap();
        let charge = title_charge(id);
        f.store.record_auxiliary_usage(&charge).unwrap();
        f.store.record_auxiliary_usage(&charge).unwrap();
        assert_eq!(f.charges(), 1);
        assert_eq!(f.store.session_title(id).unwrap().as_deref(), Some(""));
        assert_eq!(
            f.store
                .set_generated_title_if_blank(id, "Old title")
                .unwrap(),
            None,
            "{operation}"
        );
        assert_eq!(f.other.get_session(id).unwrap().unwrap(), before);
    }
}

#[test]
fn identical_chat_replacement_cannot_inherit_a_title_or_its_charge() {
    for op in ["replace", "delete-insert"] {
        let f = Fixture::new();
        let id = f.row.id;
        title_request(&f);
        let before = f.other.get_session(id).unwrap().unwrap();
        let history = f.other.load_messages(id).unwrap();
        // Simulate an independent writer, even one without foreign keys or
        // recursive delete triggers. Every stored identity is reused exactly.
        f.sql
            .execute_batch(
                "PRAGMA foreign_keys=OFF; PRAGMA recursive_triggers=OFF;
                             CREATE TEMP TABLE original AS SELECT * FROM sessions;",
            )
            .unwrap();
        if op == "replace" {
            f.sql
                .execute_batch("INSERT OR REPLACE INTO sessions SELECT * FROM original;")
                .unwrap();
        } else {
            f.sql.execute_batch("BEGIN IMMEDIATE; DELETE FROM sessions; INSERT INTO sessions SELECT * FROM original; COMMIT;").unwrap();
        }
        assert_eq!(f.other.get_session(id).unwrap().unwrap(), before);
        assert_eq!(f.other.load_messages(id).unwrap(), history);
        let fresh = f.other.runner_store(&before, HERE);
        assert_eq!(fresh.session_title(id).unwrap().as_deref(), Some(""));
        check_changed(f.store.record_auxiliary_usage(&title_charge(id)));
        assert_eq!(f.charges(), 0);
        assert_eq!(
            f.store
                .set_generated_title_if_blank(id, "Wrong owner")
                .unwrap(),
            None
        );
        fresh.record_auxiliary_usage(&title_charge(id)).unwrap();
        assert_eq!(f.charges(), 1);
        assert!(fresh
            .set_generated_title_if_blank(id, "New owner")
            .unwrap()
            .is_some());
        assert_eq!(f.other.get_session(id).unwrap().unwrap().title, "New owner");
    }
}

#[test]
fn concurrent_title_requests_share_a_source_until_it_changes() {
    let f = Fixture::new();
    let id = f.row.id;
    let mut prompt = title_request(&f);
    let peer = f.other.runner_store(&f.row, HERE);
    assert_eq!(peer.session_title(id).unwrap().as_deref(), Some(""));
    assert_eq!(
        f.sql
            .query_row("SELECT count(*) FROM runner_title_reviews", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    prompt.parts = vec![opencode_core::MessagePart::text("Updated first request")];
    f.other.save_message(&prompt).unwrap();
    let fresh = f.other.runner_store(&f.row, HERE);
    assert_eq!(fresh.session_title(id).unwrap().as_deref(), Some(""));
    for old in [peer, f.store.clone()] {
        assert_eq!(old.set_generated_title_if_blank(id, "Stale").unwrap(), None);
        old.record_auxiliary_usage(&title_charge(id)).unwrap();
    }
    assert_eq!(f.charges(), 2);
    assert!(fresh
        .set_generated_title_if_blank(id, "Current")
        .unwrap()
        .is_some());
}

#[test]
fn later_edits_and_rewinds_do_not_veto_concurrent_titles_for_the_unchanged_source() {
    let f = Fixture::new();
    let id = f.row.id;
    title_request(&f);
    let peer = f.other.runner_store(&f.row, HERE);
    assert_eq!(peer.session_title(id).unwrap().as_deref(), Some(""));
    f.other.update_session_model(id, "new-model").unwrap();
    peer.update_session_mode(id, AgentMode::Plan).unwrap();
    let mut later = Message::text(id, Role::User, "Later", 6);
    f.other.save_message(&later).unwrap();
    later.parts = vec![opencode_core::MessagePart::text("Changed later")];
    f.other.save_message(&later).unwrap();
    let plan = f.other.plan_rewind_to_message(id, later.id).unwrap();
    f.other.apply_rewind(&plan).unwrap();
    assert_eq!(f.other.load_messages(id).unwrap().len(), 2);
    assert!(f
        .store
        .set_generated_title_if_blank(id, "First request")
        .unwrap()
        .is_some());
    assert_eq!(
        peer.set_generated_title_if_blank(id, "Second answer")
            .unwrap(),
        None
    );
    assert_eq!(
        f.other.get_session(id).unwrap().unwrap().title,
        "First request"
    );
}

#[test]
fn title_source_skips_blank_text_and_covers_attachment_only_requests() {
    for first in [true, false] {
        let f = Fixture::new();
        let id = f.row.id;
        let blank = Message::text(id, Role::User, " \u{2003}\n", 1);
        f.store.save_message(&blank).unwrap();
        let mut image = Message::text(id, Role::User, "", 2);
        image.parts = vec![opencode_core::MessagePart::image("image/png", "AA==", None)];
        f.store.save_message(&image).unwrap();
        f.store
            .save_message(&Message::text(id, Role::User, "Next request", 3))
            .unwrap();
        assert_eq!(f.store.session_title(id).unwrap().as_deref(), Some(""));
        let target = if first { blank.id } else { image.id };
        f.sql
            .execute(
                "UPDATE message_parts SET kind='text',payload_json=?1 WHERE message_id=?2",
                params![
                    json!({"type":"text","text":"Changed"}).to_string(),
                    target.to_string()
                ],
            )
            .unwrap();
        assert_eq!(
            f.store
                .set_generated_title_if_blank(id, "Stale image title")
                .unwrap(),
            None
        );
    }
}

fn bind_turn(store: &Arc<dyn MessageStore>, prompt: &Message) -> Arc<dyn MessageStore> {
    store.bind_submitted_turn(prompt).unwrap().unwrap()
}

fn active_turns(f: &Fixture) -> i64 {
    f.sql
        .query_row("SELECT count(*) FROM runner_turn_reviews", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn bound_turn_requires_the_actual_committed_user_prompt_and_releases_its_receipt() {
    let f = Fixture::new();
    let id = f.row.id;
    let mut prompt = Message::text(id, Role::User, "PRIVATE_REQUEST", 9);
    prompt
        .parts
        .push(opencode_core::MessagePart::image("image/png", "AA==", None));
    check_changed(f.store.bind_submitted_turn(&prompt));
    f.other.save_message(&prompt).unwrap();
    check_changed(f.store.bind_submitted_turn(&answer(id)));
    let mut changed = prompt.clone();
    changed.parts.pop();
    check_changed(f.store.bind_submitted_turn(&changed));
    changed = prompt.clone();
    changed.parts.swap(0, 1);
    check_changed(f.store.bind_submitted_turn(&changed));
    changed = prompt.clone();
    changed.created_at += 1;
    check_changed(f.store.bind_submitted_turn(&changed));
    assert!(!f.sql.table_exists(None, "runner_turn_reviews").unwrap());

    let turn = bind_turn(&f.store, &prompt);
    turn.check_submitted_turn().unwrap();
    f.sql
        .query_row("SELECT * FROM runner_turn_reviews", [], |r| {
            assert_eq!(r.as_ref().column_count(), 3);
            assert!(Uuid::parse_str(&r.get::<_, String>(0)?).is_ok());
            assert_eq!(r.get::<_, String>(1)?, id.to_string());
            assert_eq!(r.get::<_, String>(2)?, prompt.id.to_string());
            Ok(())
        })
        .unwrap();
    let other = bind_turn(&f.store, &prompt);
    assert_eq!(active_turns(&f), 2);
    drop(turn);
    assert_eq!(active_turns(&f), 1);
    other.check_submitted_turn().unwrap();
    drop(other);
    assert_eq!(active_turns(&f), 0);
    assert_eq!(f.first.load_messages(id).unwrap(), [prompt]);
}

#[test]
fn withdrawn_turn_refuses_late_assistant_tool_steer_and_interrupted_writes_after_exact_restore() {
    let f = Fixture::new();
    let id = f.row.id;
    let prompt = Message::text(id, Role::User, "first", 1);
    f.store.save_message(&prompt).unwrap();
    let turn = bind_turn(&f.store, &prompt);
    let guarded = f
        .first
        .runner_store_with_changes(&f.row, HERE, (1, 2), || Some(Box::new(|_, _| true)));
    let preview = bind_turn(&guarded, &prompt);
    f.sql
        .execute_batch(
            "PRAGMA foreign_keys=ON;
         CREATE TEMP TABLE original AS SELECT * FROM messages;
         CREATE TEMP TABLE parts AS SELECT * FROM message_parts;
         BEGIN IMMEDIATE;
         DELETE FROM messages;
         INSERT INTO messages SELECT * FROM original;
         INSERT INTO message_parts SELECT * FROM parts;
         COMMIT;",
        )
        .unwrap();
    assert_eq!(
        f.other.load_messages(id).unwrap(),
        std::slice::from_ref(&prompt)
    );
    check_changed(turn.check_submitted_turn());
    check_changed(turn.session_title(id));
    check_changed(turn.set_generated_title_if_blank(id, "wrong"));
    check_changed(turn.record_auxiliary_usage(&title_charge(id)));
    check_changed(turn.save_message(&answer(id)));
    check_changed(turn.save_message(&Message::text(id, Role::User, "steer", 8)));
    let tool = Message::new(
        id,
        Role::Tool,
        vec![opencode_core::MessagePart::tool_result(
            "call", "read", "answer", false, false,
        )],
        10,
    );
    check_changed(turn.save_message(&tool));
    check_changed(turn.save_tool_message(&answer(id), &tool, &[]));
    check_changed(preview.save_tool_message(&answer(id), &tool, &[]));
    assert_eq!(f.charges(), 0);
    assert_eq!(
        f.other.load_messages(id).unwrap(),
        std::slice::from_ref(&prompt)
    );
    let fresh = bind_turn(&f.store, &prompt);
    fresh.save_message(&answer(id)).unwrap();
    check_changed(turn.save_message(&answer(id)));
    assert_eq!(f.other.load_messages(id).unwrap().len(), 2);
}

#[test]
fn later_rewind_preserves_the_older_turn_but_a_restored_part_edit_keeps_it_revoked() {
    let f = Fixture::new();
    let id = f.row.id;
    let first = Message::text(id, Role::User, "first", 1);
    let next = Message::text(id, Role::User, "next", 2);
    f.store.save_message(&first).unwrap();
    let a = bind_turn(&f.store, &first);
    f.other.update_session_title(id, "Name").unwrap();
    f.other.update_session_model(id, "new-model").unwrap();
    f.other.save_message(&next).unwrap();
    let b = bind_turn(&f.other.runner_store(&f.row, HERE), &next);
    a.check_submitted_turn().unwrap();
    b.check_submitted_turn().unwrap();
    let plan = f.other.plan_rewind_to_message(id, next.id).unwrap();
    f.other.apply_rewind(&plan).unwrap();
    a.save_message(&answer(id)).unwrap();
    check_changed(b.save_message(&answer(id)));
    f.sql
        .execute_batch(
            "BEGIN IMMEDIATE;
       UPDATE message_parts SET payload_json=json_set(payload_json,'$.text','edited')
          WHERE message_id IN (SELECT id FROM messages WHERE role='user');
       UPDATE message_parts SET payload_json=json_set(payload_json,'$.text','first')
          WHERE message_id IN (SELECT id FROM messages WHERE role='user');
       COMMIT;",
        )
        .unwrap();
    assert_eq!(f.other.load_messages(id).unwrap()[0], first);
    check_changed(a.check_submitted_turn());
    assert_eq!(active_turns(&f), 0);
    f.store.check_submitted_turn().unwrap();
}

#[test]
fn bound_turn_supports_compaction_and_keeps_a_dispatched_title_charge_after_rewind() {
    use opencode_core::agent::CompactionWrite;
    let f = Fixture::new();
    let id = f.row.id;
    let first = Message::text(id, Role::User, "first", 1);
    f.other.save_message(&first).unwrap();
    let turn = bind_turn(&f.store, &first);
    assert!(turn.supports_native_compaction());
    let reply = answer(id);
    turn.save_message(&reply).unwrap();
    let checkpoint = NativeCheckpoint {
        boundary: NativeBoundary {
            id: Uuid::new_v4(),
            session_id: id,
            cutoff: first.id,
            tail: reply.id,
            created_at: 5,
        },
        state: ProviderReplay {
            provider: "mock".into(),
            data: json!(["native"]),
        },
    };
    let commit = turn.begin_compaction(id).unwrap().unwrap();
    commit(CompactionWrite::Native(&checkpoint)).unwrap();
    assert!(turn.native_checkpoint(id).unwrap().is_some());
    let summary = Message::new(
        id,
        Role::User,
        vec![opencode_core::MessagePart::compaction("Summary", first.id)],
        6,
    );
    let commit = turn.begin_compaction(id).unwrap().unwrap();
    commit(CompactionWrite::Summary(&summary)).unwrap();
    turn.check_submitted_turn().unwrap();
    assert_eq!(turn.session_title(id).unwrap().as_deref(), Some(""));
    let commit = turn.begin_compaction(id).unwrap().unwrap();
    let plan = f.other.plan_rewind_to_message(id, first.id).unwrap();
    f.other.apply_rewind(&plan).unwrap();
    check_changed(commit(CompactionWrite::Summary(&summary)));
    check_changed(turn.save_native_checkpoint(&checkpoint));
    check_changed(turn.check_submitted_turn());
    turn.record_auxiliary_usage(&title_charge(id)).unwrap();
    assert_eq!(
        turn.set_generated_title_if_blank(id, "stale").unwrap(),
        None
    );
    assert_eq!(f.charges(), 1);
    assert!(f.other.load_messages(id).unwrap().is_empty());
}

#[test]
fn turn_writer_rechecks_after_the_sqlite_writer_slot_is_released() {
    let f = Fixture::new();
    let id = f.row.id;
    let first = Message::text(id, Role::User, "original", 1);
    f.other.save_message(&first).unwrap();
    let turn = bind_turn(&f.store, &first);
    let removed = f.sql.unchecked_transaction().unwrap();
    removed
        .execute("DELETE FROM messages WHERE id=?1", [first.id.to_string()])
        .unwrap();
    turn.check_submitted_turn().unwrap();
    let gate = Arc::new(std::sync::Barrier::new(2));
    let waiter = gate.clone();
    let pending = std::thread::spawn(move || {
        waiter.wait();
        turn.save_message(&answer(id))
    });
    gate.wait();
    removed.commit().unwrap();
    check_changed(pending.join().unwrap());
    assert!(f.other.load_messages(id).unwrap().is_empty());
}

#[test]
fn a_turn_guards_each_steer_and_notice_but_leaves_peers_and_summaries_independent() {
    for resumed in [false, true] {
        let f = Fixture::new();
        let id = f.row.id;
        let prompt = Message::text(id, Role::User, "start", 1);
        f.store.save_message(&prompt).unwrap();
        let turn = if resumed {
            let view = f.store.bind_background_turn(id).unwrap().unwrap();
            view.check_submitted_turn().unwrap();
            assert!(!f.sql.table_exists(None, "runner_turn_reviews").unwrap());
            view
        } else {
            bind_turn(&f.store, &prompt)
        };
        let first = Message::text(id, Role::User, "first notice", 2);
        let second = Message::text(id, Role::User, "additional question", 3);
        turn.save_message(&first).unwrap();
        turn.save_message(&second).unwrap();
        let summary = Message::new(
            id,
            Role::User,
            vec![opencode_core::MessagePart::compaction("summary", prompt.id)],
            4,
        );
        turn.save_message(&summary).unwrap();
        f.other.save_message(&summary).unwrap();
        assert_eq!(active_turns(&f), if resumed { 2 } else { 3 });

        let other = f.store.bind_background_turn(id).unwrap().unwrap();
        let peer = Message::text(id, Role::User, "another window", 5);
        other.save_message(&peer).unwrap();
        let plan = f.other.plan_rewind_to_message(id, peer.id).unwrap();
        f.other.apply_rewind(&plan).unwrap();
        f.other.append_message(&peer).unwrap();
        check_changed(other.check_submitted_turn());
        turn.save_message(&answer(id)).unwrap();
        let before = f.other.load_messages(id).unwrap();
        // Rewriting even the earlier input to the same text revokes it.
        f.other.save_message(&first).unwrap();
        check_changed(turn.check_submitted_turn());
        check_changed(turn.save_message(&answer(id)));
        check_changed(turn.save_message(&Message::text(id, Role::User, "lost", 6)));
        assert_eq!(f.other.load_messages(id).unwrap(), before);
        let fresh = bind_turn(&f.store, &peer);
        fresh.check_submitted_turn().unwrap();
        drop((fresh, turn, other));
        assert_eq!(active_turns(&f), 0);
    }
}

#[test]
fn a_failed_notice_receipt_rolls_back_its_message_and_a_pruned_input_stops_the_whole_turn() {
    let f = Fixture::new();
    let id = f.row.id;
    let prompt = Message::text(id, Role::User, "initial prompt", 1);
    f.store.save_message(&prompt).unwrap();
    let turn = bind_turn(&f.store, &prompt);
    let notice = Message::text(id, Role::User, "completion", 2);
    f.sql
        .execute_batch(
            "CREATE TRIGGER reject_receipt BEFORE INSERT ON runner_turn_reviews
       BEGIN SELECT RAISE(ABORT,'blocked receipt'); END;",
        )
        .unwrap();
    assert!(turn.save_message(&notice).is_err());
    assert_eq!(f.other.load_messages(id).unwrap(), [prompt]);
    assert_eq!(active_turns(&f), 1);
    f.sql.execute_batch("DROP TRIGGER reject_receipt").unwrap();
    turn.save_message(&notice).unwrap();
    turn.check_submitted_turn().unwrap();
    assert_eq!(active_turns(&f), 2);

    // Fill the bounded tail with abandoned receipts. Losing just the oldest
    // token when a new input is claimed must not grant a new turn identity.
    let tx = f.sql.unchecked_transaction().unwrap();
    {
        let mut fill = tx
            .prepare(
                "INSERT INTO runner_turn_reviews(token,session_id,message_id) VALUES (?1,?2,?3)",
            )
            .unwrap();
        for _ in 2..4096 {
            fill.execute(params![
                Uuid::new_v4().to_string(),
                id.to_string(),
                notice.id.to_string()
            ])
            .unwrap();
        }
    }
    tx.commit().unwrap();
    let before = f.first.load_messages(id).unwrap();
    check_changed(turn.save_message(&Message::text(id, Role::User, "late steer", 3)));
    assert_eq!(f.first.load_messages(id).unwrap(), before);
    let fresh = bind_turn(&f.store, &notice);
    assert_eq!(active_turns(&f), 4096);
    check_changed(turn.save_message(&answer(id)));
    fresh.check_submitted_turn().unwrap();
}

fn worker_turn(parent: &Arc<dyn MessageStore>, id: Uuid) -> (Message, Arc<dyn MessageStore>) {
    let worker = parent.create_session(&child_spec(id)).unwrap().id;
    let prompt = Message::text(worker, Role::User, "worker assignment", 2);
    parent.save_message(&prompt).unwrap();
    let turn = bind_turn(parent, &prompt);
    (prompt, turn)
}

#[test]
fn a_nested_worker_keeps_every_parent_receipt_alive_until_the_last_handle_drops() {
    for revoke_root in [true, false] {
        let f = Fixture::new();
        let root = f.row.id;
        let prompt = Message::text(root, Role::User, "parent", 1);
        f.store.save_message(&prompt).unwrap();
        let parent = bind_turn(&f.store, &prompt);
        let (assignment, child) = worker_turn(&parent, root);
        let (lookup, leaf) = worker_turn(&child, assignment.session_id);
        let (parallel, sibling) = worker_turn(&parent, root);
        // A registered sibling, another root turn or a skipped generation
        // may never be rebound through an unrelated live chain.
        check_changed(child.load_messages(parallel.session_id));
        check_changed(child.save_message(&answer(parallel.session_id)));
        check_changed(child.save_message(&answer(root)));
        check_changed(parent.load_messages(lookup.session_id));
        check_changed(parent.save_message(&answer(lookup.session_id)));
        check_changed(parent.create_session(&child_spec(assignment.session_id)));
        assert!(child.supports_native_compaction());
        assert!(leaf.supports_native_compaction());
        check_changed(child.bind_submitted_turn(&parallel));
        check_changed(parent.bind_submitted_turn(&lookup));
        check_changed(parent.bind_background_turn(root));
        check_changed(leaf.create_session(&child_spec(lookup.session_id)));
        leaf.update_session_title(lookup.session_id, "").unwrap();
        assert_eq!(
            leaf.session_title(lookup.session_id).unwrap().as_deref(),
            Some("")
        );
        let extra = Message::text(root, Role::User, "steer after launch", 3);
        parent.save_message(&extra).unwrap();
        drop((parent, child));
        assert_eq!(active_turns(&f), 5);
        leaf.check_submitted_turn().unwrap();
        sibling.check_submitted_turn().unwrap();

        f.other
            .save_message(if revoke_root { &extra } else { &assignment })
            .unwrap();
        check_changed(leaf.check_submitted_turn());
        check_changed(leaf.save_message(&answer(lookup.session_id)));
        check_changed(leaf.record_auxiliary_usage(&title_charge(lookup.session_id)));
        check_changed(leaf.set_generated_title_if_blank(lookup.session_id, "stale title"));
        assert_eq!(f.charges(), 0);
        assert_eq!(f.other.load_messages(lookup.session_id).unwrap(), [lookup]);
        if revoke_root {
            check_changed(sibling.save_message(&answer(parallel.session_id)));
        } else {
            sibling.save_message(&answer(parallel.session_id)).unwrap();
        }
        drop((leaf, sibling));
        assert_eq!(active_turns(&f), 0);
    }
}

#[test]
fn a_resumed_worker_checks_its_new_parent_under_the_writer_lock() {
    let f = Fixture::new();
    let root = f.row.id;
    let original = Message::text(root, Role::User, "previous request", 1);
    f.store.save_message(&original).unwrap();
    let first = bind_turn(&f.store, &original);
    let (assignment, child) = worker_turn(&first, root);
    let worker = assignment.session_id;
    child.save_message(&answer(worker)).unwrap();
    drop((first, child));
    assert_eq!(active_turns(&f), 0);

    let fresh = f.first.runner_store(&f.row, HERE);
    let parent = fresh.bind_background_turn(root).unwrap().unwrap();
    let notice = Message::text(root, Role::User, "job notice", 5);
    parent.save_message(&notice).unwrap();
    assert_eq!(parent.load_messages(worker).unwrap().len(), 2);
    let next = Message::text(worker, Role::User, "follow up", 6);
    parent.save_message(&next).unwrap();
    let resumed = bind_turn(&parent, &next);
    f.other.save_message(&original).unwrap();
    resumed.check_submitted_turn().unwrap();

    let before = f.other.load_messages(worker).unwrap();
    let tx = f.sql.unchecked_transaction().unwrap();
    assert_eq!(
        tx.execute(
            "UPDATE message_parts SET payload_json=payload_json WHERE message_id=?1",
            [notice.id.to_string()]
        )
        .unwrap(),
        1
    );
    resumed.check_submitted_turn().unwrap();
    let gate = Arc::new(std::sync::Barrier::new(2));
    let waiter = gate.clone();
    let pending = std::thread::spawn(move || {
        waiter.wait();
        resumed.save_message(&answer(worker))
    });
    gate.wait();
    tx.commit().unwrap();
    check_changed(pending.join().unwrap());
    check_changed(parent.create_session(&child_spec(root)));
    check_changed(parent.bind_submitted_turn(&next));
    assert_eq!(f.other.load_messages(worker).unwrap(), before);
    assert_eq!(active_turns(&f), 0);
}

#[test]
fn a_child_claim_that_expires_its_parent_rolls_back_the_whole_claim() {
    let f = Fixture::new();
    let root = f.row.id;
    let prompt = Message::text(root, Role::User, "parent", 1);
    f.store.save_message(&prompt).unwrap();
    let parent = bind_turn(&f.store, &prompt);
    let child = parent.create_session(&child_spec(root)).unwrap().id;
    let assignment = Message::text(child, Role::User, "investigate", 2);
    parent.save_message(&assignment).unwrap();
    f.sql
        .execute_batch(
            "CREATE TRIGGER prune_parent AFTER INSERT ON runner_turn_reviews
         BEGIN DELETE FROM runner_turn_reviews WHERE session_id<>NEW.session_id; END;",
        )
        .unwrap();
    check_changed(parent.bind_submitted_turn(&assignment));
    parent.check_submitted_turn().unwrap();
    assert_eq!(active_turns(&f), 1);
    f.sql.execute_batch("DROP TRIGGER prune_parent").unwrap();
    let current = bind_turn(&parent, &assignment);
    current.save_message(&answer(child)).unwrap();
}

fn saved_summary(session: Uuid, cutoff: Uuid) -> Message {
    Message::new(
        session,
        Role::User,
        vec![opencode_core::MessagePart::compaction("summary", cutoff)],
        9,
    )
}

#[test]
fn generation_history_skips_large_covered_bodies_and_retains_exact_active_rows() {
    use opencode_core::MessagePart;
    let f = Fixture::new();
    let id = f.row.id;
    let blank = Message::text(id, Role::User, "  \u{2003} ", 1);
    let source = Message::new(
        id,
        Role::User,
        vec![MessagePart::image(
            "image/png",
            "AA==",
            Some("logo.png".into()),
        )],
        2,
    );
    let old = Message::new(
        id,
        Role::User,
        vec![
            MessagePart::text("already summarized"),
            MessagePart::image("image/png", "x".repeat(1024 * 1024), None),
        ],
        3,
    );
    let body = Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "read",
            "read",
            "y".repeat(1024 * 1024),
            false,
            false,
        )],
        4,
    );
    let kept = Message::text(id, Role::User, "keep this user turn", 5);
    let reply = answer(id);
    let summary = saved_summary(id, body.id);
    let latest = Message::text(id, Role::User, "new prompt", 10);
    for m in [
        &blank, &source, &old, &body, &kept, &reply, &summary, &latest,
    ] {
        f.store.save_message(m).unwrap();
    }
    let all = f.store.load_messages(id).unwrap();
    let window = f.store.load_generation_history(id).unwrap();
    assert_eq!(all.len(), window.len());
    for (a, b) in all.iter().zip(&window) {
        assert_eq!(
            (a.id, a.role, a.session_id, a.created_at),
            (b.id, b.role, b.session_id, b.created_at)
        );
    }
    assert_eq!(window[1], source);
    assert_eq!(window[4..], [kept.clone(), reply, summary, latest]);
    assert!(window[2].parts.is_empty() && window[3].parts.is_empty());
    assert!(serde_json::to_vec(&window).unwrap().len() < 4096);
    assert_eq!(f.store.load_messages(id).unwrap(), all);
    // A covered attachment must never be decoded, even transiently.
    let break_part = |message: &Message| {
        f.sql.execute(
        "UPDATE message_parts SET payload_json='not-json PRIVATE_TEST_VALUE' WHERE message_id=?1 AND seq=(SELECT max(seq) FROM message_parts WHERE message_id=?1)",
        [message.id.to_string()]).unwrap()
    };
    assert_eq!(break_part(&old), 1);
    assert!(f.store.load_messages(id).is_err());
    assert_eq!(f.store.load_generation_history(id).unwrap(), window);
    assert_eq!(break_part(&kept), 1);
    let error = f.store.load_generation_history(id).unwrap_err();
    assert!(matches!(error, AgentError::Storage(ref s) if !s.contains("PRIVATE_TEST_VALUE")));
}

#[test]
fn generation_history_keeps_task_pairing_without_assuming_dense_sequence_numbers() {
    use opencode_core::{agent::latest_todo_arguments, MessagePart};
    let f = Fixture::new();
    let id = f.row.id;
    let task = |key: &str, value: &str| {
        Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::tool_call(key, "todowrite", json!({"value":value})),
                MessagePart::tool_call("other", "read", json!({"path":"test"})),
            ],
            3,
        )
    };
    let result = |key: &str| {
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result(
                key,
                "todowrite",
                "saved",
                false,
                false,
            )],
            4,
        )
    };
    let start = Message::text(id, Role::User, "original title", 1);
    let success = task("first", "stable");
    let receipt = result("first");
    let duplicate = task("other", "ambiguous");
    let failed = result("other");
    let unmatched = task("last", "must not pair");
    let gap = answer(id);
    let unpaired = result("last");
    let summary = saved_summary(id, unpaired.id);
    for row in [
        &start, &success, &receipt, &duplicate, &failed, &unmatched, &gap, &unpaired, &summary,
    ] {
        f.store.save_message(row).unwrap();
    }
    f.sql.execute("UPDATE messages SET seq=seq+100 WHERE session_id=?1 AND seq>=(SELECT seq FROM messages WHERE id=?2)",params![id.to_string(),receipt.id.to_string()]).unwrap();
    let all = f.store.load_messages(id).unwrap();
    let window = f.store.load_generation_history(id).unwrap();
    assert_eq!(window[0], start);
    assert_eq!(&window[1..=4], &all[1..=4]);
    assert!(window[6].parts.is_empty());
    assert_eq!(
        latest_todo_arguments(&window, id),
        Some(&json!({"value":"stable"}))
    );
    assert_eq!(
        latest_todo_arguments(&window, id),
        latest_todo_arguments(&all, id)
    );
}

#[test]
fn generation_history_requires_a_complete_local_checkpoint_and_live_owner() {
    use opencode_core::MessagePart;
    let f = Fixture::new();
    let id = f.row.id;
    let source = Message::text(id, Role::User, "original", 1);
    let body = answer(id);
    for m in [&source, &body] {
        f.store.save_message(m).unwrap();
    }
    let exact = || {
        assert_eq!(
            f.store.load_generation_history(id).unwrap(),
            f.store.load_messages(id).unwrap()
        )
    };
    exact();
    let child = f.child(id);
    let other = answer(child);
    f.store.save_message(&other).unwrap();
    let mut marker = saved_summary(id, other.id);
    f.store.save_message(&marker).unwrap();
    exact();
    marker.parts = vec![
        MessagePart::compaction("summary", body.id),
        MessagePart::text("extra"),
    ];
    f.store.save_message(&marker).unwrap();
    exact();
    let future = answer(id);
    marker.parts = vec![MessagePart::compaction("summary", future.id)];
    f.store.save_message(&marker).unwrap();
    f.store.save_message(&future).unwrap();
    exact();
    marker.parts = vec![MessagePart::compaction("summary", body.id)];
    f.store.save_message(&marker).unwrap();
    assert!(f.store.load_generation_history(id).unwrap()[1]
        .parts
        .is_empty());
    let newer = saved_summary(id, Uuid::new_v4());
    f.store.save_message(&newer).unwrap();
    exact();
    f.sql
        .execute(
            "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
            params![THERE, id.to_string()],
        )
        .unwrap();
    check_changed(f.store.load_generation_history(id));
}

#[test]
fn generation_history_does_not_use_an_earlier_summary_under_a_newer_wrong_role() {
    let f = Fixture::new();
    let id = f.row.id;
    let first = Message::text(id, Role::User, "first", 1);
    let answer = answer(id);
    let earlier = saved_summary(id, answer.id);
    for row in [&first, &answer, &earlier] {
        f.store.save_message(row).unwrap();
    }
    assert!(f.store.load_generation_history(id).unwrap()[1]
        .parts
        .is_empty());
    let mut later = saved_summary(id, Uuid::new_v4());
    later.role = Role::Assistant;
    f.store.save_message(&later).unwrap();
    let all = f.store.load_messages(id).unwrap();
    assert_eq!(f.store.load_generation_history(id).unwrap(), all);
    let valid = saved_summary(id, answer.id);
    f.store.save_message(&valid).unwrap();
    let scoped = f.store.load_generation_history(id).unwrap();
    assert!(scoped[1].parts.is_empty());
    assert_eq!(scoped[2..], [earlier, later, valid]);
}

#[test]
fn title_preview_reads_the_complete_first_source_including_attachment_order() {
    use opencode_core::MessagePart;
    for part in [
        MessagePart::text("first"),
        MessagePart::image("image/png", "AA==", Some("image.png".into())),
        MessagePart::document("application/pdf", "AQ==", Some("paper.pdf".into())),
        MessagePart::recording("audio/wav", "Ag==", Some("private.wav".into())),
    ] {
        let f = Fixture::new();
        let id = f.row.id;
        assert!(f.store.load_title_history(id).unwrap().is_empty());
        let blank = Message::text(id, Role::User, " \n\u{2003}", 13);
        let system = Message::text(id, Role::System, "not a user", 12);
        let assistant = answer(id);
        let summary = saved_summary(id, assistant.id);
        for row in [&system, &blank, &assistant, &summary] {
            f.store.save_message(row).unwrap();
        }
        assert_eq!(
            f.store.load_title_history(id).unwrap(),
            [blank.clone(), summary.clone()]
        );
        let mut source = Message::text(id, Role::User, "", 2);
        source.parts.extend([part, MessagePart::text("\n")]);
        let later = Message::text(id, Role::User, "later", 1);
        let large = Message::text(id, Role::Tool, "x".repeat(512 * 1024), 0);
        for row in [&source, &large, &later] {
            f.store.save_message(row).unwrap();
        }
        let expected = [blank, summary, source];
        assert_eq!(f.store.load_title_history(id).unwrap(), expected);
        assert_eq!(f.store.load_messages(id).unwrap().len(), 7);
        f.sql
            .execute(
                "UPDATE message_parts SET payload_json='unread tail' WHERE message_id=?1",
                [later.id.to_string()],
            )
            .unwrap();
        assert_eq!(f.store.load_title_history(id).unwrap(), expected);
        assert!(f.store.load_messages(id).is_err());
    }
}

#[test]
fn title_preview_never_skips_an_earlier_invalid_or_mixed_prompt() {
    use opencode_core::MessagePart;
    let f = Fixture::new();
    let id = f.row.id;
    let mut first = Message::text(id, Role::User, "check me", 1);
    first
        .parts
        .push(MessagePart::compaction("hidden", Uuid::new_v4()));
    f.store.save_message(&first).unwrap();
    f.store
        .save_message(&Message::text(id, Role::User, "later private prompt", 2))
        .unwrap();
    assert_eq!(
        f.store.load_title_history(id).unwrap().as_slice(),
        std::slice::from_ref(&first)
    );
    // Force the kind-only source search to point at the second message.
    // A full decode of the prefix still detects the inconsistent first row.
    f.sql
        .execute(
            "UPDATE message_parts SET kind='compaction' WHERE message_id=?1 AND kind='text'",
            [first.id.to_string()],
        )
        .unwrap();
    assert!(
        matches!(f.store.load_title_history(id),Err(AgentError::Storage(reason)) if reason=="Cannot read local chat history. Check the database and its SQLite files.")
    );
}

#[test]
fn title_preview_follows_saved_rewrites_and_rejects_a_moved_chat() {
    let f = Fixture::new();
    let id = f.row.id;
    let mut first = Message::text(id, Role::User, "  ", 2);
    let second = Message::text(id, Role::User, "second", 1);
    f.store.save_message(&first).unwrap();
    f.store.save_message(&second).unwrap();
    assert_eq!(
        f.store.load_title_history(id).unwrap(),
        [first.clone(), second]
    );
    first.parts = vec![opencode_core::MessagePart::text("new first")];
    f.store.save_message(&first).unwrap();
    assert_eq!(f.store.load_title_history(id).unwrap(), [first]);
    f.sql
        .execute(
            "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
            params![THERE, id.to_string()],
        )
        .unwrap();
    check_changed(f.store.load_title_history(id));
}

#[test]
fn auxiliary_totals_count_only_fresh_commits_from_this_run_and_its_bound_workers() {
    use opencode_core::agent::AuxiliaryTotals;
    let f = Fixture::new();
    let id = f.row.id;
    let peer = f.other.runner_store(&f.row, HERE);
    let child = f.child(id);
    let prompt = title_request(&f);
    let bound = bind_turn(&f.store, &prompt);
    let worker = bound.bind_background_turn(child).unwrap().unwrap();
    let mut title = title_charge(id);
    title.cost_usd = 0.25;
    title.usage = TokenUsage {
        input_tokens: u32::MAX,
        output_tokens: 3,
        cache_read_tokens: 2,
        cache_write_tokens: 1,
    };
    f.store.record_auxiliary_usage(&title).unwrap();
    bound.record_auxiliary_usage(&title).unwrap();
    peer.record_auxiliary_usage(&title).unwrap();
    assert_eq!(peer.auxiliary_totals(), AuxiliaryTotals::default());
    let mut other = title_charge(id);
    other.cost_usd = 5.0;
    peer.record_auxiliary_usage(&other).unwrap();
    assert_eq!(peer.auxiliary_totals().cost_usd, 5.0);
    let mut charge = title_charge(child);
    charge.kind = AuxiliaryKind::Compaction;
    charge.usage = title.usage;
    charge.cost_usd = 0.5;
    worker.record_auxiliary_usage(&charge).unwrap();
    let expected = AuxiliaryTotals {
        titles: 1,
        summaries: 1,
        input_tokens: u64::from(u32::MAX) * 2,
        output_tokens: 6,
        cache_read_tokens: 4,
        cache_write_tokens: 2,
        cost_usd: 0.75,
        workers: true,
        ..Default::default()
    };
    for view in [&f.store, &bound, &worker] {
        assert_eq!(view.auxiliary_totals(), expected);
    }
    assert_eq!(f.charges(), 3);
    assert_eq!(
        f.first.runner_store(&f.row, HERE).auxiliary_totals(),
        AuxiliaryTotals::default()
    );
}

#[test]
fn auxiliary_totals_keep_missing_pricing_and_stale_owner_errors_separate() {
    let f = Fixture::new();
    let id = f.row.id;
    let mut question = title_charge(id);
    question.kind = AuxiliaryKind::Aside;
    question.cost_usd = 0.5;
    f.store.record_auxiliary_usage(&question).unwrap();
    let mut check = title_charge(id);
    check.kind = AuxiliaryKind::Goal;
    check.usage.output_tokens = 50;
    check.cost_usd = 0.;
    f.store.record_auxiliary_usage(&check).unwrap();
    let totals = f.store.auxiliary_totals();
    assert_eq!((totals.asides, totals.goal_checks), (1, 1));
    assert_eq!(totals.cost_usd, 0.5);
    assert_eq!(totals.output_tokens, 50);
    assert!(totals.missing_tokens && totals.unpriced);
    assert!(!totals.incomplete);
    assert!(!totals.workers);
    f.sql
        .execute(
            "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
            params![THERE, id.to_string()],
        )
        .unwrap();
    check_changed(f.store.record_auxiliary_usage(&title_charge(id)));
    let after = f.store.auxiliary_totals();
    assert_eq!(
        after,
        opencode_core::agent::AuxiliaryTotals {
            incomplete: true,
            ..totals
        }
    );
    assert_eq!(f.charges(), 2);
}
