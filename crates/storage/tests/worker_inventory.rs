use opencode_core::{Message, MessagePart, Role};
use opencode_storage::repository::{NewSession, SqliteRepository};
use uuid::Uuid;

fn chat(db: &SqliteRepository, workspace: &str, parent: Option<Uuid>) -> Uuid {
    let mut new = NewSession::new(workspace, "fixture").with_title("never show this title");
    if let Some(id) = parent {
        new = new.with_parent_id(id);
    }
    db.create_session(&new).unwrap().id
}
fn step(cost: f64) -> MessagePart {
    MessagePart::step_meta("fixture", 3, 5, 0, 0, cost)
}

#[test]
fn workers_are_metadata_only_and_follow_only_local_unarchived_edges() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let root = chat(&db, "/one", None);
    let other = chat(&db, "/one", None);
    let direct = chat(&db, "/one", Some(root));
    let nested = chat(&db, "/one", Some(direct));
    chat(&db, "/one", Some(other));
    let foreign = chat(&db, "/two", Some(root));
    chat(&db, "/one", Some(foreign));
    assert!(db.worker_inventory(root, "/two").unwrap().is_none());
    assert!(db.worker_inventory(direct, "/one").unwrap().is_none());
    let view = db.worker_inventory(root, "/one").unwrap().unwrap();
    assert_eq!(
        view.rows
            .iter()
            .map(|r| (r.id, r.parent_id))
            .collect::<Vec<_>>(),
        vec![(direct, root), (nested, direct)]
    );
    assert!(!view.truncated && !format!("{view:?}").contains("never show"));
    db.set_session_archived(root, true).unwrap();
    assert!(db.worker_inventory(root, "/one").unwrap().is_none());
}

#[test]
fn worker_cost_rejects_copies_wrong_roles_duplicates_missing_prices_and_oversized_history() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("storage.db");
    let db = SqliteRepository::open(&path).unwrap();
    let root = chat(&db, "/one", None);
    let child = chat(&db, "/one", Some(root));
    let add = |role, parts| {
        let m = Message::new(child, role, parts, 1);
        db.append_message(&m).unwrap();
        m.id
    };
    let total = || db.worker_inventory(root, "/one").unwrap().unwrap().rows[0].recorded_usd;
    add(Role::User, vec![step(80.0)]);
    assert_eq!(total(), None);
    let copy = add(Role::Assistant, vec![step(20.0)]);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO session_fork_copies(message_id) VALUES(?1)",
        [copy.to_string()],
    )
    .unwrap();
    add(
        Role::Assistant,
        vec![
            MessagePart::text("private payload".repeat(10_000)),
            step(0.25),
        ],
    );
    add(Role::Assistant, vec![step(0.125)]);
    assert_eq!(total(), Some(0.375));
    let id = add(Role::Assistant, vec![step(1.0), step(1.0)]);
    assert_eq!(total(), None);
    let replace = |parts| {
        let mut m = Message::new(child, Role::Assistant, parts, 2);
        m.id = id;
        db.save_message(&m).unwrap();
    };
    for invalid in [
        vec![step(-1.0)],
        vec![step(0.0)],
        vec![MessagePart::text("no step")],
    ] {
        replace(invalid);
        assert_eq!(total(), None);
    }
    replace(vec![step(1.0)]);
    assert_eq!(total(), Some(1.375));
    for _ in 0..256 {
        add(Role::User, vec![step(50.0)]);
    }
    assert_eq!(total(), None);
}

#[test]
fn worker_inventory_is_bounded_across_wide_and_deep_families() {
    let db = SqliteRepository::open_in_memory().unwrap();
    for deep in [true, false] {
        let root = chat(&db, "/one", None);
        let mut parent = root;
        for _ in 0..130 {
            let child = chat(&db, "/one", Some(parent));
            if deep {
                parent = child;
            }
        }
        let view = db.worker_inventory(root, "/one").unwrap().unwrap();
        assert_eq!(view.rows.len(), 128);
        assert!(view.truncated);
    }
}
