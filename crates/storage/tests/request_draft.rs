use opencode_core::{Message, MessagePart, Role};
use opencode_storage::repository::{NewSession, ReviewedRequest, SessionRecord, SqliteRepository};

fn read(
    db: &SqliteRepository,
    owner: &SessionRecord,
    message: &Message,
) -> Option<ReviewedRequest> {
    db.read_user_request(
        &owner.workspace_path,
        owner.id,
        owner.created_at,
        message.id,
        message.created_at,
    )
    .expect("read just the selected row")
}

#[test]
fn request_bound_to_exact_visible_parent_workspace_and_creation() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let row = db
        .create_session(&NewSession::new("/test", "model"))
        .unwrap();
    let child = db
        .create_session(&NewSession::new("/test", "model").with_parent_id(row.id))
        .unwrap();
    let item = Message::new(
        row.id,
        Role::User,
        vec![
            MessagePart::text("Text"),
            MessagePart::document("application/pdf", "data", Some("notes.pdf".to_owned())),
            MessagePart::image("image/png", "more", None),
        ],
        100,
    );
    db.append_message(&item).unwrap();
    let private = Message::text(child.id, Role::User, "Child", 200);
    db.append_message(&private).unwrap();

    let reviewed = read(&db, &row, &item).unwrap();
    assert_eq!(reviewed.message(), &item);
    assert!(reviewed.is_current(&db).unwrap());
    assert!(read(&db, &child, &private).is_none());
    assert!(read(&db, &row, &private).is_none());
    let mut other = row.clone();
    other.workspace_path.push_str("/other");
    assert!(read(&db, &other, &item).is_none());
    other = row.clone();
    other.created_at += 1;
    assert!(read(&db, &other, &item).is_none());
    let mut different = item.clone();
    different.created_at += 1;
    assert!(read(&db, &row, &different).is_none());

    db.set_session_archived(row.id, true).unwrap();
    assert!(!reviewed.is_current(&db).unwrap());
    assert!(read(&db, &row, &item).is_none());
    db.set_session_archived(row.id, false).unwrap();
    let mut rewritten = item.clone();
    rewritten.parts[1] =
        MessagePart::document("application/pdf", "else", Some("notes.pdf".to_owned()));
    db.save_message(&rewritten).unwrap();
    assert!(!reviewed.is_current(&db).unwrap());
    let next = read(&db, &row, &rewritten).unwrap();
    assert_eq!(next.message(), &rewritten);
    db.delete_session(row.id).unwrap();
    assert!(!next.is_current(&db).unwrap());
}

#[test]
fn request_refuses_generated_mixed_and_excess_parts_without_partial_results() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let row = db
        .create_session(&NewSession::new("/test", "model"))
        .unwrap();
    for role in [Role::Assistant, Role::System, Role::Tool] {
        let item = Message::text(row.id, role, "proposal", 10);
        db.append_message(&item).unwrap();
        assert!(read(&db, &row, &item).is_none());
    }
    let image = MessagePart::image("image/png", "sample", None);
    for parts in [
        Vec::new(),
        vec![MessagePart::text("first"), MessagePart::text("second")],
        vec![image.clone(), MessagePart::text("later")],
        vec![
            MessagePart::text("visible"),
            MessagePart::Compaction {
                summary: "hidden".to_owned(),
                compacted_up_to_message_id: row.id,
            },
        ],
        vec![image.clone(); 9],
        vec![MessagePart::text("x".repeat(4 * 1024 * 1024))],
    ] {
        let item = Message::new(row.id, Role::User, parts, 10);
        db.append_message(&item).unwrap();
        assert!(read(&db, &row, &item).is_none());
    }
    let mut parts = vec![MessagePart::text("full")];
    parts.extend(vec![image; 8]);
    let item = Message::new(row.id, Role::User, parts, 10);
    db.append_message(&item).unwrap();
    assert_eq!(read(&db, &row, &item).unwrap().message(), &item);
}

#[test]
fn request_read_never_decodes_unrelated_history_or_an_incomplete_sequence() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("requests.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = db
        .create_session(&NewSession::new("/test", "model"))
        .unwrap();
    let old = Message::text(row.id, Role::User, "not selected", 1);
    let item = Message::text(row.id, Role::User, "selected", 2);
    db.append_message(&old).unwrap();
    db.append_message(&item).unwrap();
    let other = rusqlite::Connection::open(path).unwrap();
    other
        .execute(
            "UPDATE message_parts SET payload_json='{' WHERE message_id=?1",
            [old.id.to_string()],
        )
        .unwrap();
    let reviewed = read(&db, &row, &item).unwrap();
    assert_eq!(reviewed.message(), &item);
    assert!(reviewed.is_current(&db).unwrap());
    other.execute("UPDATE message_parts SET payload_json=replace(payload_json,'selected','replaced') WHERE message_id=?1", [item.id.to_string()]).unwrap();
    assert!(!reviewed.is_current(&db).unwrap());
    let reviewed = read(&db, &row, &item).unwrap();
    assert_ne!(reviewed.message(), &item);
    other
        .execute(
            "UPDATE message_parts SET seq=8 WHERE message_id=?1",
            [item.id.to_string()],
        )
        .unwrap();
    assert!(read(&db, &row, &item).is_none());
    assert!(!reviewed.is_current(&db).unwrap());
}
