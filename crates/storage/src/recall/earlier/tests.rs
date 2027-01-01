use super::*;
use crate::repository::NewSession;
use opencode_core::{
    agent::{NativeBoundary, NativeCheckpoint},
    Message, MessagePart, ProviderReplay, Role,
};

fn project(db: &SqliteRepository) -> Uuid {
    db.create_session(&NewSession::new("w", "m")).unwrap().id
}

fn marker(id: Uuid, cutoff: Uuid) -> Message {
    Message::new(
        id,
        Role::User,
        vec![MessagePart::compaction("private summary", cutoff)],
        4,
    )
}

#[test]
fn earlier_text_stops_at_the_cutoff_not_the_position_of_the_summary() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let id = project(&db);
    let other = project(&db);
    let first = Message::text(id, Role::User, "earliest", 1);
    let cutoff = Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private reasoning", None),
            MessagePart::tool_call("id", "read", serde_json::json!({"private":"argument"})),
            MessagePart::tool_result("id", "read", "private result", false, false),
            MessagePart::text("exact 🦋 end"),
        ],
        2,
    );
    let retained = Message::text(id, Role::User, "retained", 3);
    let summary = marker(id, cutoff.id);
    for m in [&first, &cutoff, &retained] {
        db.save_message(m).unwrap();
    }
    assert!(db.earlier_history("w", id).is_err());
    db.save_message(&summary).unwrap();
    assert!(db.earlier_history("elsewhere", id).is_err());
    let proof = db.earlier_history("w", id).unwrap();
    let view = RecallView::Text(20);
    db.save_message(&Message::text(id, Role::User, "new tail", 5))
        .unwrap();
    let earlier = db.earlier_view(&proof, RecallStart::Oldest, view).unwrap();
    let entries = &earlier.newer.entries;
    assert_eq!(
        entries.iter().map(|v| v.text.as_str()).collect::<Vec<_>>(),
        ["earliest", "exact 🦋 end"]
    );
    assert!(!earlier.newer.more);
    let last = entries[1].anchor;
    assert_eq!(
        db.earlier_view(&proof, RecallStart::Around(last), view)
            .unwrap()
            .focus
            .unwrap()
            .text,
        "exact 🦋 end"
    );
    assert!(db
        .earlier_view(&proof, RecallStart::After(last), view)
        .unwrap()
        .newer
        .entries
        .is_empty());
    assert!(db
        .earlier_view(&proof, RecallStart::Oldest, RecallView::WithCalls(20))
        .is_err());
    // An ordinary UUID read still cannot address the caller.
    assert!(db
        .recall_window("w", id, id, RecallStart::Around(last), 1)
        .is_err());
    let all = db
        .recall_view(
            "w",
            other,
            id,
            RecallStart::Oldest,
            RecallView::WithCalls(20),
            false,
        )
        .unwrap();
    for private in all
        .newer
        .entries
        .iter()
        .filter(|e| !entries.iter().any(|v| v.anchor == e.anchor))
    {
        assert!(db
            .earlier_view(&proof, RecallStart::Around(private.anchor), view)
            .is_err());
    }
    let mut revised = first.clone();
    revised.parts = vec![MessagePart::text("replaced under the same ID")];
    db.save_message(&revised).unwrap();
    assert!(db.earlier_view(&proof, RecallStart::Oldest, view).is_err());
    let approved = db.earlier_history("w", id).unwrap();
    db.save_message(&marker(id, retained.id)).unwrap();
    assert!(db
        .earlier_view(&approved, RecallStart::Oldest, view)
        .is_err());
}

#[test]
fn earlier_history_rejects_invalid_newest_markers_children_and_moves() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let root = project(&db);
    let child = db
        .create_session(&NewSession::new("w", "m").with_parent_id(root))
        .unwrap()
        .id;
    let row = Message::text(root, Role::User, "current", 1);
    let foreign = Message::text(child, Role::User, "worker", 2);
    for m in [
        &row,
        &foreign,
        &marker(root, row.id),
        &marker(child, foreign.id),
    ] {
        db.save_message(m).unwrap();
    }
    assert!(db.earlier_history("w", child).is_err());
    let proof = db.earlier_history("w", root).unwrap();
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET workspace_path='elsewhere' WHERE id=?1",
            [root.to_string()],
        )
        .unwrap();
    assert!(db
        .earlier_view(&proof, RecallStart::Oldest, RecallView::Text(5))
        .is_err());
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET workspace_path='w' WHERE id=?1",
            [root.to_string()],
        )
        .unwrap();
    for bad in [foreign.id, Uuid::new_v4()] {
        db.save_message(&marker(root, bad)).unwrap();
        assert!(db.earlier_history("w", root).is_err());
    }
    let future = Message::text(root, Role::User, "future", 9);
    db.save_message(&marker(root, future.id)).unwrap();
    db.save_message(&future).unwrap();
    assert!(db.earlier_history("w", root).is_err());
}

#[test]
fn native_boundary_uses_visible_text_and_loses_authority_on_rewind_or_newer_summary() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let id = project(&db);
    let first = Message::text(id, Role::User, "earliest", 1);
    let retained = Message::text(id, Role::Assistant, "retained", 2);
    for m in [&first, &retained] {
        db.save_message(m).unwrap();
    }
    let native = NativeCheckpoint {
        boundary: NativeBoundary {
            id: Uuid::new_v4(),
            session_id: id,
            cutoff: first.id,
            tail: retained.id,
            created_at: 3,
        },
        state: ProviderReplay {
            provider: "mock".into(),
            data: serde_json::json!(["private replay"]),
        },
    };
    crate::native_compaction::save(&db, &native).unwrap();
    let proof = db.earlier_history("w", id).unwrap();
    let read = |proof| db.earlier_view(proof, RecallStart::Oldest, RecallView::Search);
    let rows = read(&proof).unwrap().newer.entries;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "earliest");
    db.save_message(&marker(id, retained.id)).unwrap();
    assert!(read(&proof).is_err());
    let newer = db.earlier_history("w", id).unwrap();
    assert_eq!(read(&newer).unwrap().newer.entries.len(), 2);
    db.lock()
        .unwrap()
        .execute(
            "DELETE FROM messages WHERE session_id=?1 AND seq>0",
            [id.to_string()],
        )
        .unwrap();
    assert!(read(&newer).is_err());
    assert!(read(&proof).is_err());
    assert!(db.earlier_history("w", id).is_err());
}
