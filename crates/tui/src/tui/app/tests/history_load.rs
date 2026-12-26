use super::*;
use rusqlite::{params, Connection};

async fn select(host: &mut Host, target: Uuid) {
    host.open_sessions();
    host.state.handle_paste("Recovery chat");
    assert_eq!(
        host.state.selected_session_record().map(|row| row.id),
        Some(target)
    );
    let shown = rendered_screen(&host.state);
    assert!(shown.contains("Recovery chat"), "{shown}");
    host_key_plain(host, KeyCode::Enter).await;
}

fn last_error(host: &Host) -> &str {
    let Some(TranscriptEntry::Notice {
        kind: NoticeKind::Error,
        text,
    }) = host.state.transcript.last()
    else {
        panic!("missing a visible history failure");
    };
    text
}

#[tokio::test]
async fn damaged_history_cannot_replace_the_active_draft_and_a_repaired_chat_can_reopen() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if mini {
            host.options.mini_replay = Some(10);
            host.state.mini_replay = Some(10);
        }
        let current = host.session_id;
        let target = saved_session(&host, "Recovery chat", None);
        let repo = host.runtime.repository.clone();
        let user = Message::text(target.id, Role::User, "UNREAD_REQUEST", target.created_at);
        let answer = Message::text(
            target.id,
            Role::Assistant,
            "RECOVERED_ANSWER",
            target.created_at + 1,
        );
        repo.append_message(&user).unwrap();
        repo.append_message(&answer).unwrap();
        let path = crate::runtime::database_path(&fixture.paths);
        assert!(path.is_file());
        let db = Connection::open(&path).unwrap();
        let id = answer.id.to_string();
        let original: String = db
            .query_row(
                "SELECT payload_json FROM message_parts WHERE message_id=?1",
                [&id],
                |row| row.get(0),
            )
            .unwrap();
        let replace = |payload: &str| {
            assert_eq!(
                db.execute(
                    "UPDATE message_parts SET payload_json=?1 WHERE message_id=?2",
                    params![payload, &id]
                )
                .unwrap(),
                1
            );
        };
        replace(r#"{"type":"PRIVATE_INVALID_HISTORY"}"#);
        assert!(repo.load_messages(target.id).is_err());
        host.state.composer.set_text("A draft with an active caret");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let before = host.state.transcript.len();
        select(&mut host, target.id).await;
        assert_eq!(host.session_id, current);
        assert_eq!(host.runner.session_id(), current);
        assert_eq!(host.state.session_id, Some(current));
        assert_eq!(host.state.composer.text(), "A draft with an active caret");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.transcript.len(), before + 1);
        let note = last_error(&host);
        assert!(
            note.contains("Could not read chat history") && note.contains("/sessions"),
            "{note}"
        );
        for private in [
            "UNREAD_REQUEST",
            "PRIVATE_INVALID_HISTORY",
            "RECOVERED_ANSWER",
        ] {
            assert!(!note.contains(private));
            assert!(!rendered_screen(&host.state).contains(private));
        }
        assert!(repo.load_messages(current).unwrap().is_empty());
        assert!(repo.load_messages(target.id).is_err());
        replace(&original);
        assert_eq!(repo.load_messages(target.id).unwrap(), vec![user, answer]);
        select(&mut host, target.id).await;
        assert_eq!(host.session_id, target.id);
        assert_eq!(host.runner.session_id(), target.id);
        assert!(rendered_screen(&host.state).contains("RECOVERED_ANSWER"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn removed_session_and_replaced_project_cannot_displace_the_open_transcript() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    let older = saved_session(&host, "Older", None);
    let gone = saved_session(&host, "Removed", None);
    let root = host.runtime.workspace_root.clone();
    host.state.composer.set_text("keep my draft");
    host.runtime.repository.delete_session(gone.id).unwrap();
    host.load_session(gone.id).await;
    assert!(last_error(&host).contains("/sessions"));
    assert!(!last_error(&host).contains(&gone.id.to_string()));
    assert_eq!(host.session_id, current);
    let displaced = root.with_file_name("original-project");
    std::fs::rename(&root, &displaced).unwrap();
    std::fs::create_dir(&root).unwrap();
    host.load_session(older.id).await;
    assert!(last_error(&host).contains("active project"));
    assert_eq!(host.session_id, current);
    assert_eq!(host.state.composer.text(), "keep my draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
