use opencode_core::{Message, MessagePart, Role};
use opencode_storage::repository::{NewSession, SqliteRepository, WorkerLine};
use uuid::Uuid;

fn chat(db: &SqliteRepository, parent: Option<Uuid>) -> Uuid {
    let mut new = NewSession::new("/w", "model").with_title("private topic");
    if let Some(owner) = parent {
        new = new.with_parent_id(owner);
    }
    db.create_session(&new).unwrap().id
}

fn append(db: &SqliteRepository, id: Uuid, role: Role, parts: Vec<MessagePart>) -> Uuid {
    let row = Message::new(id, role, parts, 321);
    db.append_message(&row).unwrap();
    row.id
}

#[test]
fn worker_history_projects_only_the_requested_text_and_generic_tool_events_in_sequence() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let root = chat(&db, None);
    let child = chat(&db, Some(root));
    let sibling = chat(&db, Some(root));
    let review = db.worker_inventory(root, "/w").unwrap().unwrap();
    append(&db, root, Role::User, vec![MessagePart::text("parent")]);
    append(
        &db,
        sibling,
        Role::Assistant,
        vec![MessagePart::text("other")],
    );
    append(&db, child, Role::System, vec![MessagePart::text("private")]);
    append(
        &db,
        child,
        Role::User,
        vec![
            MessagePart::text("question"),
            MessagePart::image("image/png", "private payload", Some("file".into())),
        ],
    );
    append(
        &db,
        child,
        Role::Assistant,
        vec![
            MessagePart::reasoning("reason", Some("signature".into())),
            MessagePart::tool_call("id", "private tool", serde_json::json!({"arg":"private"})),
        ],
    );
    append(
        &db,
        child,
        Role::Tool,
        vec![
            MessagePart::text("private output"),
            MessagePart::tool_result("id", "private tool", "private output", false, false),
        ],
    );
    append(
        &db,
        child,
        Role::Assistant,
        vec![
            MessagePart::text("split"),
            MessagePart::text(" reply 界"),
            MessagePart::step_meta("private model", 1, 2, 0, 0, 0.123),
        ],
    );
    let snapshot = db
        .worker_history(root, "/w", &review, child)
        .unwrap()
        .unwrap();
    assert!(!snapshot.limited);
    assert!(
        matches!(&snapshot.lines[..],[WorkerLine::Request(a),WorkerLine::Withheld,WorkerLine::ToolCall,WorkerLine::ToolResult,WorkerLine::Reply(b)] if a=="question" && b=="split reply 界")
    );
}

#[test]
fn worker_history_rechecks_each_reviewed_edge_and_ignores_new_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("review.db");
    let db = SqliteRepository::open(&path).unwrap();
    let root = chat(&db, None);
    let branch = chat(&db, Some(root));
    let leaf = chat(&db, Some(branch));
    let view = db.worker_inventory(root, "/w").unwrap().unwrap();
    let other = chat(&db, None);
    let new = chat(&db, Some(root));
    for (scope, path, target) in [
        (root, "/bad", leaf),
        (other, "/w", leaf),
        (root, "/w", root),
        (branch, "/w", leaf),
        (root, "/w", new),
    ] {
        assert!(db
            .worker_history(scope, path, &view, target)
            .unwrap()
            .is_none());
    }
    let mut moved = view.clone();
    moved.rows[0].created_at -= 1;
    assert!(db
        .worker_history(root, "/w", &moved, leaf)
        .unwrap()
        .is_none());
    let mut replaced = view.clone();
    replaced.root_created_at -= 1;
    assert!(db
        .worker_history(root, "/w", &replaced, leaf)
        .unwrap()
        .is_none());
    let mut redirected = view.clone();
    redirected.rows[1].parent_id = root;
    assert!(db
        .worker_history(root, "/w", &redirected, leaf)
        .unwrap()
        .is_none());
    assert!(db
        .worker_history(root, "/w", &view, leaf)
        .unwrap()
        .unwrap()
        .lines
        .is_empty());
    db.set_session_archived(root, true).unwrap();
    assert!(db
        .worker_history(root, "/w", &view, leaf)
        .unwrap()
        .is_none());
    db.set_session_archived(root, false).unwrap();
    assert!(db
        .worker_history(root, "/w", &view, leaf)
        .unwrap()
        .is_some());
    // Public lifecycle operations cannot archive a child. A preexisting
    // archive flag on an intermediate record must still hide its subtree.
    assert!(db.set_session_archived(branch, true).is_err());
    let raw = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        raw.execute(
            "INSERT INTO session_archives(session_id,archived) VALUES(?1,1)",
            [branch.to_string()]
        )
        .unwrap(),
        1
    );
    drop(raw);
    assert!(db
        .worker_history(root, "/w", &view, leaf)
        .unwrap()
        .is_none());
}

#[test]
fn worker_history_never_exposes_partial_malformed_oversize_or_inherited_messages() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let db = SqliteRepository::open(&path).unwrap();
    let root = chat(&db, None);
    let child = chat(&db, Some(root));
    let view = db.worker_inventory(root, "/w").unwrap().unwrap();
    let copy = append(
        &db,
        child,
        Role::Assistant,
        vec![MessagePart::text("inherited")],
    );
    let bad = append(
        &db,
        child,
        Role::User,
        vec![
            MessagePart::text("first"),
            MessagePart::reasoning("malformed", None),
        ],
    );
    append(
        &db,
        child,
        Role::User,
        vec![
            MessagePart::text("sensitive prefix"),
            MessagePart::text("x".repeat(17 * 1024)),
        ],
    );
    append(&db, child, Role::Assistant, vec![MessagePart::text("last")]);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO session_fork_copies(message_id) VALUES(?1)",
        [copy.to_string()],
    )
    .unwrap();
    conn.execute(
        "UPDATE message_parts SET kind='text' WHERE message_id=?1 AND seq=1",
        [bad.to_string()],
    )
    .unwrap();
    let history = db
        .worker_history(root, "/w", &view, child)
        .unwrap()
        .unwrap();
    assert!(
        matches!(&history.lines[..],[WorkerLine::Withheld,WorkerLine::Withheld,WorkerLine::Reply(text)] if text=="last")
    );
}

#[test]
fn worker_history_caps_messages_parts_and_combined_bytes_without_splitting_a_reply() {
    for case in ["messages", "parts", "total"] {
        let db = SqliteRepository::open_in_memory().unwrap();
        let root = chat(&db, None);
        let child = chat(&db, Some(root));
        let review = db.worker_inventory(root, "/w").unwrap().unwrap();
        let mut expected = 1;
        match case {
            "messages" => {
                for i in 0..55 {
                    append(
                        &db,
                        child,
                        Role::User,
                        vec![MessagePart::text(i.to_string())],
                    );
                }
                expected = 48;
            }
            "parts" => {
                append(
                    &db,
                    child,
                    Role::Assistant,
                    vec![MessagePart::text("x"); 129],
                );
            }
            _ => {
                append(
                    &db,
                    child,
                    Role::Assistant,
                    vec![MessagePart::text("y".repeat(14000)); 5],
                );
            }
        }
        append(
            &db,
            child,
            Role::Assistant,
            vec![MessagePart::text("newest")],
        );
        let history = db
            .worker_history(root, "/w", &review, child)
            .unwrap()
            .unwrap();
        assert!(history.limited, "{case}");
        assert_eq!(history.lines.len(), expected, "{case}");
        assert!(matches!(history.lines.last(),Some(WorkerLine::Reply(s)) if s=="newest"));
    }
}
