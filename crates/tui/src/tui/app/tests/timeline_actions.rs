use super::*;
use crossterm::event::KeyEventKind;

async fn actions(host: &mut Host) {
    seek(host, "original");
    preview(host).await;
    assert!(draw(host, 44, 8).contains("/ Actions"));
    physical(host, KeyCode::Char('/')).await;
    let menu = draw(host, 44, 8);
    for item in [
        "Search actions",
        "› Jump to prompt",
        "Fork before",
        "Review turn undo",
        "Review permanent rewind",
        "Review prompt for copying",
        "Esc Back",
    ] {
        assert!(menu.contains(item), "{item} missing from {menu}");
    }
    assert!(!menu.contains("ORIGINAL"));
}

async fn filter(host: &mut Host, phrase: &str) {
    for ch in phrase.chars() {
        assert!(host
            .state
            .visible_timeline_review()
            .unwrap()
            .actions
            .is_some());
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
        )))
        .await;
    }
}

#[tokio::test]
async fn filtered_message_actions_own_text_and_leave_the_original_draft_and_query_intact() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, _) = source(&provider, "ORIGINAL prompt").await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("existing draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        actions(&mut host).await;
        filter(&mut host, "fOrk").await;
        physical(&mut host, KeyCode::Enter).await;
        let filtered = draw(&mut host, 44, 8);
        assert!(
            filtered.contains("Search actions · fOrk") && filtered.contains("› Fork before prompt"),
            "{filtered}"
        );
        for hidden in [
            "rewind",
            "undo",
            "Jump",
            "copying",
            "existing draft",
            "ORIGINAL",
        ] {
            assert!(!filtered.contains(hidden), "{filtered}");
        }
        filter(&mut host, "x").await;
        assert!(draw(&mut host, 44, 8).contains("No matching actions"));
        physical(&mut host, KeyCode::Enter).await;
        physical(&mut host, KeyCode::Backspace).await;
        assert!(draw(&mut host, 44, 8).contains("› Fork before prompt"));
        physical(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host, 44, 8).contains("ORIGINAL prompt"));
        physical(&mut host, KeyCode::Esc).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Navigation{query,selected:0,..} if query=="original")
        );
        actions(&mut host).await;
        physical(&mut host, KeyCode::Down).await;
        assert!(draw(&mut host, 44, 8).contains("› Review prompt for copying"));
        physical(&mut host, KeyCode::Up).await;
        assert!(draw(&mut host, 44, 8).contains("› Jump to prompt"));
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.pending_jump, Some(0));
        assert_eq!(host.state.composer.text(), "existing draft");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn message_action_copy_and_fork_open_separate_reviews_before_any_confirmation() {
    let provider = MockAnthropic::start().await;
    for (query, expected) in [("copy", "Ctrl+Y Copy"), ("fork", "Ctrl+Y Fork")] {
        let (_fixture, mut host, _) = source(&provider, "ORIGINAL prompt").await;
        let owner = host.session_id;
        actions(&mut host).await;
        filter(&mut host, query).await;
        assert!(draw(&mut host, 44, 8).contains("Search actions"));
        assert_eq!(gesture(&mut host, confirm()).await, None);
        assert!(draw(&mut host, 44, 8).contains("Search actions"));
        let mut enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        enter.kind = KeyEventKind::Repeat;
        assert_eq!(gesture(&mut host, enter).await, None);
        assert!(draw(&mut host, 44, 8).contains("Search actions"));
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(gesture(&mut host, confirm()).await, None);
        assert_eq!(host.session_id, owner);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        let page = draw(&mut host, 44, 8);
        assert!(
            page.contains(expected) && page.contains("ORIGINAL prompt"),
            "{page}"
        );
        if query == "copy" {
            assert_eq!(
                gesture(&mut host, confirm()).await.as_deref(),
                Some("ORIGINAL prompt")
            );
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn rewind_and_undo_search_results_stop_at_a_separate_preview() {
    let provider = MockAnthropic::start().await;
    for (query, undo) in [("rewind", false), ("undo", true)] {
        let (_fixture, mut host, row) = source(&provider, "ORIGINAL prompt").await;
        actions(&mut host).await;
        filter(&mut host, query).await;
        let menu = draw(&mut host, 44, 8);
        assert!(
            menu.contains("Search actions") && menu.contains("› Review"),
            "{menu}"
        );
        physical(&mut host, KeyCode::Enter).await;
        let review = host.state.visible_timeline_review().unwrap();
        assert!(review.rewind.is_some() && review.actions.is_none());
        assert_eq!(review.reuse, undo.then_some(false));
        assert!(!review.visible);
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            vec![row]
        );
        physical(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_resize_paste_and_unread_prompt_cannot_select_a_message_action() {
    let provider = MockAnthropic::start().await;
    for change in ["resize", "paste", "stale", "unread", "permission", "focus"] {
        let prompt = if change == "unread" {
            "ORIGINAL\npage two\npage three\npage four"
        } else {
            "ORIGINAL prompt"
        };
        let (fixture, mut host, row) = source(&provider, prompt).await;
        if change == "unread" {
            seek(&mut host, "original");
            preview(&mut host).await;
            assert!(!draw(&mut host, 44, 8).contains("/ Actions"));
            physical(&mut host, KeyCode::Char('/')).await;
            assert!(!draw(&mut host, 44, 8).contains("Search actions"));
        } else {
            actions(&mut host).await;
            match change {
                "resize" => {
                    host.handle_terminal_event(Event::Resize(39, 7)).await;
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste("fork\r\u{19}".into()))
                        .await;
                }
                "stale" => {
                    host.runtime.repository.save_message(&row).unwrap();
                }
                "permission" => {
                    fixture.write_global_config("[permissions]\nread='deny'\n");
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                _ => unreachable!(),
            }
        }
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.pending_jump, None, "{change}");
        assert_eq!(gesture(&mut host, confirm()).await, None, "{change}");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            vec![row]
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
