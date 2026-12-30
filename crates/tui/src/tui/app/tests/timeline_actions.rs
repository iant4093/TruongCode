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
async fn navigation_overflow_removes_timeline_preview_and_cannot_rearm_by_paste_or_resize() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, row) = source(&provider, "ORIGINAL 東京").await;
        host.state.mini_replay = mini.then_some(8);
        host.state.composer.set_text("never submit");
        // The host captures the current permission marker on first open,
        // including when a typed "/timeline QUERY" is rejected immediately.
        seek(&mut host, &"東".repeat(257));
        assert!(host.state.timeline_menu().is_some());
        assert!(
            matches!(&host.state.overlay,Overlay::Navigation{matches,..} if matches.is_empty())
        );
        assert!(draw(&mut host, 72, 19).contains("Filter rejected"));
        physical(&mut host, KeyCode::Tab).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(
            host.state.pending_jump.is_none() && host.state.visible_timeline_review().is_none()
        );
        physical(&mut host, KeyCode::Esc).await;
        for fail in [
            "x".repeat(257),
            "x".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
            "\u{202e}".to_owned(),
            " \n".to_owned(),
        ] {
            seek(&mut host, "original");
            assert!(draw(&mut host, 82, 17).contains("Tab Preview"));
            host.handle_terminal_event(Event::Paste(fail)).await;
            physical(&mut host, KeyCode::Tab).await;
            assert!(host.state.visible_timeline_review().is_none());
            assert!(host.state.timeline_menu().unwrap().painted.is_none());
            assert_eq!(gesture(&mut host, confirm()).await, None);
            host.handle_terminal_event(Event::Resize(60, 13)).await;
            let blocked = draw(&mut host, 60, 13);
            assert!(
                blocked.contains("Filter rejected") && !blocked.contains("Tab Preview"),
                "{blocked}"
            );
            for code in [KeyCode::Tab, KeyCode::PageDown, KeyCode::Enter] {
                physical(&mut host, code).await;
            }
            assert!(host.state.visible_timeline_review().is_none());
            assert!(host.state.pending_jump.is_none());
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL,
            )))
            .await;
            host.handle_terminal_event(Event::Paste("東京".into()))
                .await;
            physical(&mut host, KeyCode::Tab).await;
            physical(&mut host, KeyCode::Enter).await;
            assert!(host.state.visible_timeline_review().is_none());
            assert!(host.state.pending_jump.is_none());
            preview(&mut host).await;
            physical(&mut host, KeyCode::Esc).await;
            assert!(draw(&mut host, 96, 21).contains("Tab Preview"));
            physical(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), "never submit");
        }
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            vec![row]
        );
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn find_match_keys_require_the_painted_workspace_before_opt_in_tab_jumps() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for stale in [false, true] {
            let (f, mut host, row) = source(&provider, "hit hit").await;
            host.state.mini_replay = mini.then_some(8);
            host.state.keymap = serde_json::from_str(r#"{"session.find.next":"enter"}"#).unwrap();
            host.state.composer.set_text("keep these words");
            host.state.open_navigation(false, "hit");
            assert!(draw(&mut host, 96, 20).contains("1/2"));
            physical(&mut host, KeyCode::Enter).await;
            physical(&mut host, KeyCode::Tab).await;
            assert!(host.state.pending_jump.is_none());
            assert!(draw(&mut host, 96, 20).contains("2/2"));
            if stale {
                host.state.workspace_root = f.workspace.join("other");
            }
            physical(&mut host, KeyCode::Tab).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.pending_jump, (!stale).then_some(0));
            assert_eq!(host.state.find_focus.is_some(), !stale);
            assert!(host.state.picker_barrier);
            physical(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), "keep these words");
            assert_eq!(
                host.runtime
                    .repository
                    .load_messages(host.session_id)
                    .unwrap(),
                vec![row]
            );
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn restore_one_fully_read_prompt_into_the_current_empty_composer_without_sending() {
    let provider = MockAnthropic::start().await;
    let prompt = "ORIGINAL 東京 e\u{301}  content";
    for mini in [false, true] {
        let (_fixture, mut host, row) = source(&provider, prompt).await;
        host.state.mini_replay = mini.then_some(8);
        let session = host.session_id;
        actions(&mut host).await;
        for _ in 0..5 {
            physical(&mut host, KeyCode::Down).await;
        }
        // No selection until this exact lower action has been painted.
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        let menu = draw(&mut host, 44, 8);
        assert!(
            menu.contains("› Restore as draft") && menu.contains("Esc Back"),
            "{menu}"
        );
        assert!(!menu.contains("ORIGINAL"));
        let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert!(host.state.composer.is_empty());
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), prompt);
        assert_eq!(host.state.composer.cursor(), prompt.chars().count());
        assert!(host.state.overlay.is_none() && !host.state.composer.plain_queue_input());
        physical(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host, 96, 24).contains("Restored prompt"));
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert_eq!(host.state.composer.text(), prompt);
        assert!(host.state.composer.history().is_empty());
        assert_eq!(host.session_id, session);
        assert_eq!(
            host.runtime.repository.load_messages(session).unwrap(),
            vec![row]
        );
        assert!(host.active_job.is_none() && host.state.pending_jump.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn draft_restore_rechecks_the_exact_saved_text_and_leaves_newer_work_alone() {
    let provider = MockAnthropic::start().await;
    for change in [
        "owner",
        "archive",
        "timestamp",
        "missing",
        "text",
        "rotation",
        "revision",
        "rules",
        "worker",
        "draft",
        "undo",
        "queue",
        "files",
        "resize",
        "unread",
        "focus",
        "paste",
        "permission",
    ] {
        let (f, mut host, row) = source(&provider, "ORIGINAL saved").await;
        let owner = host.session_id;
        actions(&mut host).await;
        filter(&mut host, "draft").await;
        if change != "unread" {
            assert!(
                draw(&mut host, 44, 8).contains("› Restore as draft"),
                "{change}"
            );
        }
        match change {
            "owner" => host.state.workspace_root = f.workspace.join("other"),
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(owner, true)
                    .unwrap();
            }
            "timestamp" => host.state.prompt_times.get_mut(&row.id).unwrap().1 += 1,
            "missing" => {
                host.state.prompt_times.remove(&row.id);
            }
            "text" => {
                host.state.transcript[0] = TranscriptEntry::User {
                    text: "Other text".into(),
                }
            }
            "rotation" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "TEST_API_KEY",
                        "ORIGINAL saved",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "revision" => {
                host.runtime.repository.save_message(&row).unwrap();
            }
            "rules" => f.write_global_config("[permissions]\nread='deny'\n"),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "draft" => host.state.composer.set_text("unsent newer text"),
            "undo" => {
                host.state.composer.insert_char('x');
                host.state.composer.backspace();
                assert!(host.state.composer.has_draft_edits());
            }
            "queue" => {
                // Queueing through an open modal is already forbidden.
                // Install an earlier paused queue after the review instead.
                let mut prior = AppState::new(".");
                prior.session_id = Some(owner);
                prior.followups.begin(owner, 1, false);
                prior.composer.set_text("keep queued");
                prior.queue_draft(owner, 1);
                prior.followups.pause();
                host.state.followups = prior.followups;
                assert_eq!(host.state.queued().unwrap()[0], "keep queued");
                assert!(host.state.composer.is_empty());
            }
            "files" => {
                f.write_workspace_file("input.pdf", "%PDF-1.7\nlocal\n%%EOF");
                host.state
                    .pending_files
                    .append(&f.workspace.join("input.pdf"))
                    .unwrap();
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(40, 7)).await;
            }
            "unread" => {}
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("draft\r".into()))
                    .await;
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: owner,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            }),
            _ => unreachable!(),
        }
        let before = host.state.composer.text();
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), before, "{change}");
        assert!(host.state.composer.restored_steer.is_none(), "{change}");
        assert!(host.active_job.is_none(), "{change}");
        assert_eq!(host.session_id, owner);
        if change == "undo" {
            assert!(host.state.composer.has_draft_edits());
        }
        if change == "queue" {
            assert_eq!(host.state.queued().unwrap()[0], "keep queued");
        }
        if change == "files" {
            assert!(host.state.has_files());
        }
        if change == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn restore_is_absent_for_unverified_or_active_text_and_cannot_replace_an_existing_editor() {
    let provider = MockAnthropic::start().await;
    for text in [
        "ORIGINAL @general",
        "ORIGINAL $skill",
        "[Forwarded from chat two] ORIGINAL",
        "ORIGINAL\n! run",
        "ORIGINAL\n/plan",
        "ORIGINAL <background-result status>",
        "ORIGINAL api_key=private",
        "ORIGINAL \u{202e}unsafe",
        "ORIGINAL editor",
        "ORIGINAL missing",
        "ORIGINAL clock",
    ] {
        let (_f, mut host, row) = source(&provider, text).await;
        if text == "ORIGINAL editor" {
            host.state.composer.set_text("newer editor");
        }
        if text == "ORIGINAL missing" {
            host.state.prompt_times.remove(&row.id);
        }
        if text == "ORIGINAL clock" {
            host.state.prompt_times.get_mut(&row.id).unwrap().1 += 1;
        }
        seek(&mut host, "original");
        draw(&mut host, 96, 24);
        physical(&mut host, KeyCode::Tab).await;
        draw(&mut host, 96, 24);
        physical(&mut host, KeyCode::Char('/')).await;
        let screen = draw(&mut host, 96, 24);
        if text == "ORIGINAL clock" {
            // The stale local timestamp must fail an independent database check.
            filter(&mut host, "draft").await;
            assert!(draw(&mut host, 96, 24).contains("› Restore as draft"));
            physical(&mut host, KeyCode::Enter).await;
        } else {
            assert!(!screen.contains("Restore as draft"), "{text}: {screen}");
        }
        assert_eq!(
            host.state.composer.text(),
            if text == "ORIGINAL editor" {
                "newer editor"
            } else {
                ""
            }
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn message_actions_wheel_preserves_the_last_read_page_and_needs_a_fresh_choice() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, row) =
            source(&provider, "ORIGINAL\nline two\nline three\nlast line").await;
        host.state.mini_replay = mini.then_some(12);
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("intact draft");
        seek(&mut host, "original");
        preview(&mut host).await;
        assert!(draw(&mut host, 44, 8).contains("PgDn to review more"));
        physical(&mut host, KeyCode::PageDown).await;
        let last = draw(&mut host, 44, 8);
        assert!(
            last.contains("Rows 3–4 of 4") && last.contains("/ Actions"),
            "{last}"
        );
        let read = host.state.visible_timeline_review().unwrap().page.clone();
        physical(&mut host, KeyCode::Char('/')).await;
        assert!(draw(&mut host, 44, 8).contains("› Jump to prompt"));
        physical(&mut host, KeyCode::Down).await;
        assert!(draw(&mut host, 44, 8).contains("› Review prompt for copying"));
        for (kind, expected) in [
            (MouseEventKind::ScrollUp, "› Jump to prompt"),
            (MouseEventKind::ScrollDown, "› Review prompt for copying"),
        ] {
            host.handle_terminal_event(Event::Mouse(MouseEvent {
                kind,
                column: 12,
                row: 2,
                modifiers: KeyModifiers::NONE,
            }))
            .await;
            let review = host.state.visible_timeline_review().unwrap();
            assert!(
                review.page == read && review.page.complete(),
                "wheel moved the hidden prompt"
            );
            assert!(!review.visible && host.awaiting_confirmation_frame());
            physical(&mut host, KeyCode::Enter).await;
            assert_eq!(gesture(&mut host, confirm()).await, None);
            assert!(host.state.pending_jump.is_none());
            let screen = draw(&mut host, 44, 8);
            assert!(
                screen.contains(expected)
                    && !screen.contains("Enlarge")
                    && !screen.contains("last line"),
                "{screen}"
            );
        }
        physical(&mut host, KeyCode::Esc).await;
        assert_eq!(draw(&mut host, 44, 8), last);
        assert_eq!(host.state.composer.text(), "intact draft");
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

#[tokio::test]
async fn message_actions_revert_search_only_finds_reversible_choices_and_keeps_review_guards() {
    use crate::tui::find::timeline::actions::{Action, Route};
    fn choice(host: &Host) -> Action {
        let mut snapshot = host.state.visible_timeline_review().unwrap().clone();
        match snapshot.filter_key(KeyEvent::from(KeyCode::Enter), None) {
            Route::Choose(action) => action,
            _ => panic!("expected a painted choice"),
        }
    }
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, row) = source(&provider, "ORIGINAL prompt").await;
        host.state.mini_replay = mini.then_some(12);
        actions(&mut host).await;
        filter(&mut host, "ReVeRt").await;
        let active = draw(&mut host, 44, 8);
        assert!(
            active.contains("› Review turn undo")
                && active.contains("Undo messages (keep files)")
                && !active.contains("permanent rewind"),
            "{active}"
        );
        assert!(matches!(choice(&host), Action::Undo));
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::End,
                KeyModifiers::NONE,
                kind,
            )))
            .await;
            assert!(matches!(choice(&host), Action::Undo));
        }
        physical(&mut host, KeyCode::End).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host, 44, 8).contains("› Undo messages (keep files)"));
        assert!(matches!(choice(&host), Action::KeepFiles));
        physical(&mut host, KeyCode::Home).await;
        assert!(draw(&mut host, 44, 8).contains("› Review turn undo"));
        assert!(matches!(choice(&host), Action::Undo));
        filter(&mut host, " (keep files)").await;
        let matched = draw(&mut host, 44, 8);
        assert!(
            matched.contains("› Undo messages (keep files)")
                && !matched.contains("Review turn undo")
                && !matched.contains("permanent rewind")
        );
        assert!(matches!(choice(&host), Action::KeepFiles));
        filter(&mut host, "x").await;
        assert!(draw(&mut host, 44, 8).contains("No matching actions"));
        physical(&mut host, KeyCode::Backspace).await;
        assert!(draw(&mut host, 44, 8).contains("› Undo messages (keep files)"));
        if mini {
            host.handle_terminal_event(Event::FocusLost).await;
        } else {
            host.runtime.repository.save_message(&row).unwrap();
        }
        physical(&mut host, KeyCode::Enter).await;
        assert!(host
            .state
            .visible_timeline_review()
            .is_none_or(|review| review.rewind.is_none()));
        assert_eq!(gesture(&mut host, confirm()).await, None);
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            vec![row]
        );
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn action_query_matches_complete_labels_and_never_a_truncated_prefix() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, row) = source(&provider, "ORIGINAL prompt").await;
        host.state.mini_replay = mini.then_some(8);
        actions(&mut host).await;
        for phrase in ["Review permanent rewind", "Review prompt for copying"] {
            filter(&mut host, phrase).await;
            let matched = draw(&mut host, 44, 8);
            assert_eq!(matched.matches(phrase).count(), 2, "{matched}");
            filter(&mut host, "x").await;
            let empty = draw(&mut host, 44, 8);
            assert!(empty.contains(&format!("{phrase}x")), "{empty}");
            assert!(
                empty.contains("No matching actions") && !empty.contains("Enter Open"),
                "{empty}"
            );
            physical(&mut host, KeyCode::Enter).await;
            assert_eq!(gesture(&mut host, confirm()).await, None);
            physical(&mut host, KeyCode::Backspace).await;
            let matched = draw(&mut host, 44, 8);
            assert!(matched.contains(&format!("› {phrase}")), "{matched}");
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL,
            )))
            .await;
            physical(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.pending_jump, None);
            let cleared = draw(&mut host, 44, 8);
            assert!(
                cleared.contains("› Jump to prompt") && cleared.contains("Search actions"),
                "{cleared}"
            );
        }
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            vec![row]
        );
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn action_query_invalid_text_requires_explicit_clear_and_fresh_review() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, row) = source(&provider, "ORIGINAL prompt").await;
        host.state.mini_replay = mini.then_some(8);
        host.state.composer.set_text("unchanged draft");
        actions(&mut host).await;
        let clear = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        for query in ["東京", "forké", &format!("undo{}x", " ".repeat(40))] {
            filter(&mut host, query).await;
            for key in [KeyCode::Enter, KeyCode::Backspace, KeyCode::Down] {
                let rejected = draw(&mut host, 44, 8);
                assert!(
                    rejected.contains("No matching actions") && rejected.contains("Ctrl+U Clear"),
                    "{rejected}"
                );
                assert!(
                    !rejected.contains("Enter Open") && !rejected.contains("› "),
                    "{rejected}"
                );
                physical(&mut host, key).await;
            }
            let mut repeat = clear;
            repeat.kind = KeyEventKind::Repeat;
            host.handle_terminal_event(Event::Key(repeat)).await;
            assert!(draw(&mut host, 44, 8).contains("No matching actions"));
            host.handle_terminal_event(Event::Key(clear)).await;
            physical(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.pending_jump, None);
            assert!(draw(&mut host, 44, 8).contains("› Jump to prompt"));
        }
        filter(&mut host, "fork").await;
        assert!(draw(&mut host, 44, 8).contains("› Fork before prompt"));
        host.runtime.repository.save_message(&row).unwrap();
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unchanged draft");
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
