use super::*;
use crate::history::{history_revision, locate_turn, redo::Recovery};
use crate::repository::NewSession;
use opencode_core::{MessagePart, Role};

fn fixture() -> (SqliteRepository, SessionRecord, Vec<Message>) {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let id = repo
        .create_session(&NewSession::new("/work", "model"))
        .unwrap()
        .id;
    let mut hidden = Message::text(id, Role::User, "", 2);
    hidden.parts.push(MessagePart::Image {
        name: Some("長い名前.png".into()),
        media_type: "image/png".into(),
        data: "YWJj".repeat(16_384),
    });
    let mut empty = Message::text(id, Role::Assistant, "", 3);
    empty.parts.clear();
    let rows = vec![
        Message::text(id, Role::System, "owner", 1),
        hidden,
        empty,
        Message::text(id, Role::Tool, "retained tool", 4),
        Message::text(id, Role::User, "second\n\"quoted\" 💾", 5),
        Message::text(id, Role::Tool, "removed tool", 6),
        Message::text(id, Role::System, "removed meta", 7),
    ];
    for row in &rows {
        repo.append_message(row).unwrap();
    }
    repo.lock()
        .unwrap()
        .execute("UPDATE messages SET seq=100+seq*7", [])
        .unwrap();
    let session = repo.get_session(id).unwrap().unwrap();
    (repo, session, rows)
}

fn window(rows: &[Message]) -> RewindWindow {
    let mut result = RewindWindow::default();
    result.include(rows);
    result
}

#[test]
fn ordered_stream_matches_array_digest_and_real_turns_including_empty_rows_and_directories() {
    let (repo, owner, rows) = fixture();
    let id = owner.id;
    let before = scan(&repo.lock().unwrap(), id, 0).unwrap().history;
    assert!(repo
        .set_session_directory(id, rows[2].id, "/work", "nested")
        .unwrap());
    assert!(repo.set_manual_directory(id, "/work", "picked").unwrap());
    let db = repo.lock().unwrap();
    let (hash, full) = history_revision(&db, id).unwrap();
    assert_ne!(before, hash);
    assert_eq!(full, rows);
    for count in 0..=rows.len() {
        let loaded = scan(&db, id, count).unwrap();
        assert_eq!(loaded.history, hash);
        assert_eq!(loaded.visible, rows[rows.len() - count..]);
        assert_eq!(loaded.index.len(), rows.len());
        for (message, boundary) in rows.iter().zip(&loaded.index) {
            assert_eq!(boundary.id, message.id);
            assert_eq!(boundary.starts, starts_turn(message));
            assert_eq!(
                super::super::locate_range(&loaded.index, message.id, |m| m.id, |m| m.starts),
                locate_turn(&rows, message.id)
            );
        }
    }
    assert!(matches!(
        scan(&db, id, usize::MAX),
        Err(HistoryError::StalePlan)
    ));
}

#[test]
fn review_and_redo_bind_full_history_but_only_return_the_exact_visible_suffix() {
    let (repo, owner, rows) = fixture();
    let visible = window(&rows[3..]);
    let (review, kept) = repo
        .review_prompt_rewind(&owner, rows[4].id, "second\n\"quoted\" 💾", &visible)
        .unwrap();
    assert_eq!(kept, rows[3..4]);
    assert_eq!(review.removed_messages(), 3);
    assert_eq!(visible.message_count(), 4);
    let redo = {
        let mut db = repo.lock().unwrap();
        let tx = db.transaction().unwrap();
        let (_, recovery) = Recovery::stage(&tx, &review).unwrap();
        tx.commit().unwrap();
        recovery
    };
    assert_eq!(repo.load_messages(owner.id).unwrap(), rows[..4]);
    let restored = {
        let mut db = repo.lock().unwrap();
        let tx = db.transaction().unwrap();
        let restored = redo.restore(&tx).unwrap();
        tx.commit().unwrap();
        restored
    };
    let loaded = repo.replay_reviewed_window(&restored, &visible).unwrap();
    assert_eq!(loaded, rows[3..]);
    assert_eq!(
        repo.replay_reviewed_window(&restored, &window(&rows[6..]))
            .unwrap(),
        rows[6..]
    );
    assert!(matches!(
        repo.replay_reviewed_window(&owner, &visible),
        Err(HistoryError::StalePlan)
    ));
    assert!(matches!(
        repo.replay_reviewed_window(&restored, &window(&rows[2..6])),
        Err(HistoryError::StalePlan)
    ));
    assert!(matches!(
        repo.review_prompt_rewind(
            &restored,
            rows[4].id,
            "second\n\"quoted\" 💾",
            &window(&rows[5..])
        ),
        Err(HistoryError::StalePlan)
    ));
}

#[test]
fn hidden_decoding_errors_block_review_and_commit_but_never_expand_display_reads() {
    let (repo, owner, rows) = fixture();
    let visible = window(&rows[3..]);
    let review = repo.review_rewind(&owner, rows[4].id).unwrap();
    {
        let mut db = repo.lock().unwrap();
        assert_eq!(db.execute("UPDATE message_parts SET payload_json='broken' WHERE message_id=?1 AND kind='image'",[rows[1].id.to_string()]).unwrap(),1);
        let tx = db.transaction().unwrap();
        assert!(matches!(review.stage(&tx), Err(HistoryError::Storage(_))));
    }
    assert!(matches!(
        repo.review_rewind(&owner, rows[4].id),
        Err(HistoryError::Storage(_))
    ));
    assert_eq!(
        repo.replay_reviewed_window(&owner, &visible).unwrap(),
        rows[3..]
    );
    assert!(matches!(
        repo.replay_reviewed_window(&owner, &window(&rows)),
        Err(HistoryError::Storage(_))
    ));
}

#[test]
fn stale_owner_child_archive_or_changed_visible_parts_never_replay() {
    let (repo, owner, rows) = fixture();
    let visible = window(&rows[3..]);
    let mut wrong = owner.clone();
    wrong.workspace_path.push_str("-moved");
    assert!(matches!(
        repo.replay_reviewed_window(&wrong, &visible),
        Err(HistoryError::StalePlan)
    ));
    let child = repo
        .create_session(&NewSession::new("/work", "model").with_parent_id(owner.id))
        .unwrap();
    let child_row = Message::text(child.id, Role::User, "child", 8);
    repo.append_message(&child_row).unwrap();
    let child = repo.get_session(child.id).unwrap().unwrap();
    assert!(matches!(
        repo.replay_reviewed_window(&child, &window(&[child_row])),
        Err(HistoryError::StalePlan)
    ));
    repo.set_session_archived(owner.id, true).unwrap();
    let archived = repo.get_session(owner.id).unwrap().unwrap();
    assert!(matches!(
        repo.replay_reviewed_window(&archived, &visible),
        Err(HistoryError::StalePlan)
    ));
    repo.set_session_archived(owner.id, false).unwrap();
    let owner = repo.get_session(owner.id).unwrap().unwrap();
    assert!(matches!(
        repo.replay_reviewed_window(&owner, &RewindWindow::default()),
        Err(HistoryError::StalePlan)
    ));
    assert_eq!(
        repo.replay_reviewed_window(&owner, &visible).unwrap(),
        rows[3..]
    );
    let review = repo.review_rewind(&owner, rows[4].id).unwrap();
    {
        let mut db = repo.lock().unwrap();
        db.execute("UPDATE message_parts SET payload_json=replace(payload_json,'retained tool','different') WHERE message_id=?1",[rows[3].id.to_string()]).unwrap();
        let tx = db.transaction().unwrap();
        assert!(matches!(
            Recovery::stage(&tx, &review),
            Err(HistoryError::StalePlan)
        ));
    }
    assert!(matches!(
        repo.replay_reviewed_window(&owner, &visible),
        Err(HistoryError::StalePlan)
    ));
    assert_eq!(repo.load_messages(owner.id).unwrap()[4..], rows[4..]);
    repo.lock()
        .unwrap()
        .execute(
            "DELETE FROM messages WHERE session_id=?1 AND seq<=121",
            [owner.id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        repo.replay_reviewed_window(&owner, &visible),
        Err(HistoryError::StalePlan)
    ));
}

#[test]
fn serialized_blobs_never_impersonate_valid_part_text() {
    let (repo, owner, rows) = fixture();
    assert_eq!(repo.lock().unwrap().execute(
        "UPDATE message_parts SET payload_json=CAST(payload_json AS BLOB) WHERE message_id=?1",
        [rows[6].id.to_string()]).unwrap(),1);
    assert!(repo.load_messages(owner.id).is_err());
    assert!(repo.review_rewind(&owner, rows[4].id).is_err());
    assert!(repo
        .replay_reviewed_window(&owner, &window(&rows[6..]))
        .is_err());
}
