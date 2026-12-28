use super::*;
use crate::repository::NewSession;
use opencode_core::MessagePart;

fn fixture() -> (SqliteRepository, SessionRecord, Message) {
    let db = SqliteRepository::open_in_memory().unwrap();
    let chat = db
        .create_session(&NewSession::new("/work", "test"))
        .unwrap();
    let msg = Message::text(chat.id, Role::User, "the original question", 100);
    db.append_message(&msg).unwrap();
    (db, chat, msg)
}

fn exists(db: &SqliteRepository) -> bool {
    db.lock()
        .unwrap()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='prompt_failures')",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn prompt_failure_records_only_the_category_and_preserves_unchanged_history() {
    let (db, chat, mut msg) = fixture();
    assert!(db
        .prompt_failures(&chat, std::slice::from_ref(&msg))
        .unwrap()
        .is_empty());
    assert!(!exists(&db));
    let store = db.runner_store(&chat, "/work");
    let mut expected = HashMap::new();
    for (index, kind) in [
        PromptFailure::RateLimited,
        PromptFailure::Rejected,
        PromptFailure::AccessDenied,
        PromptFailure::Connection,
        PromptFailure::Failed,
    ]
    .into_iter()
    .enumerate()
    {
        if index != 0 {
            msg = Message::new(
                chat.id,
                Role::User,
                vec![
                    MessagePart::text("another question"),
                    MessagePart::image("image/png", "YQ==", Some("a.png".into())),
                ],
                105,
            );
            store.save_message(&msg).unwrap();
        }
        let before = db.get_session(chat.id).unwrap();
        let history = db.load_messages(chat.id).unwrap();
        store.record_prompt_failure(&msg, kind);
        store.record_prompt_failure(&msg, PromptFailure::Failed);
        expected.insert(msg.id, kind);
        assert_eq!(db.prompt_failures(&chat, &history).unwrap(), expected);
        assert_eq!(
            db.prompt_failures(&chat, std::slice::from_ref(&msg))
                .unwrap(),
            HashMap::from([(msg.id, kind)])
        );
        assert_eq!(db.get_session(chat.id).unwrap(), before);
        assert_eq!(db.load_messages(chat.id).unwrap(), history);
    }
    assert!(exists(&db));
    assert!(db.delete_session(chat.id).unwrap());
    let count: i64 = db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM prompt_failures", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn prompt_failure_skips_stale_messages_superseded_writes_and_moved_owners() {
    let (db, chat, mut msg) = fixture();
    let store = db.runner_store(&chat, "/work");
    let original = msg.clone();
    msg.parts = vec![MessagePart::text("new contents")];
    db.save_message(&msg).unwrap();
    store.record_prompt_failure(&original, PromptFailure::AccessDenied);
    let latest = Message::text(chat.id, Role::User, "newer", 200);
    db.append_message(&latest).unwrap();
    store.record_prompt_failure(&msg, PromptFailure::AccessDenied);
    assert!(!exists(&db));
    db.move_session_to_workspace(chat.id, "/other").unwrap();
    store.record_prompt_failure(&latest, PromptFailure::Rejected);
    assert!(!exists(&db));
    let moved = db.get_session(chat.id).unwrap().unwrap();
    let owner = db.runner_store(&moved, "/other");
    owner.record_prompt_failure(&latest, PromptFailure::Connection);
    let history = db.load_messages(chat.id).unwrap();
    assert!(db.prompt_failures(&chat, &history).unwrap().is_empty());
    assert_eq!(
        db.prompt_failures(&moved, &history).unwrap(),
        HashMap::from([(latest.id, PromptFailure::Connection)])
    );
    let mut replaced = moved.clone();
    replaced.created_at += 1;
    assert!(db.prompt_failures(&replaced, &history).unwrap().is_empty());
    db.save_message(&latest).unwrap();
    assert!(db.prompt_failures(&moved, &history).unwrap().is_empty());
}

#[test]
fn prompt_failure_rejects_nonusers_children_and_foreign_attachments() {
    let (db, chat, msg) = fixture();
    let child = db
        .create_session(&NewSession::new("/work", "test").with_parent_id(chat.id))
        .unwrap();
    let worker = Message::text(child.id, Role::User, "child prompt", 100);
    db.append_message(&worker).unwrap();
    let store = db.runner_store(&chat, "/work");
    store.record_prompt_failure(&worker, PromptFailure::Failed);
    db.runner_store(&child, "/work")
        .record_prompt_failure(&worker, PromptFailure::Failed);
    let mut extra = msg.clone();
    extra.parts.push(MessagePart::text("unexpected"));
    store.record_prompt_failure(&extra, PromptFailure::Failed);
    let answer = Message::text(chat.id, Role::Assistant, "done", 101);
    db.append_message(&answer).unwrap();
    store.record_prompt_failure(&answer, PromptFailure::Failed);
    assert!(!exists(&db));
    assert!(db
        .prompt_failures(&chat, &[msg, worker])
        .unwrap()
        .is_empty());
}

#[test]
fn prompt_failure_optional_store_failure_never_changes_the_chat_or_blocks_subsequent_saves() {
    let (db, chat, msg) = fixture();
    let store = db.runner_store(&chat, "/work");
    db.lock()
        .unwrap()
        .execute_batch("CREATE TABLE prompt_failures (unsupported INTEGER);")
        .unwrap();
    store.record_prompt_failure(&msg, PromptFailure::RateLimited);
    assert!(db
        .prompt_failures(&chat, std::slice::from_ref(&msg))
        .is_err());
    assert_eq!(store.load_messages(chat.id).unwrap(), vec![msg]);
    let retry = Message::text(chat.id, Role::User, "retry", 199);
    store.save_message(&retry).unwrap();
    assert_eq!(db.load_messages(chat.id).unwrap().last(), Some(&retry));
}
