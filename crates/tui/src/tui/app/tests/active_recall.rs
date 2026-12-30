use super::*;

async fn press(host: &mut Host, key: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(key, modifiers)))
        .await;
}

async fn reopened(fixture: &TuiFixture, session: Uuid, limit: Option<usize>) -> Host {
    let mut options = fixture.options();
    options.mini_replay = limit;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let owner = runtime.repository.get_session(session).unwrap().unwrap();
    Host::open(runtime, options, Some(owner), None).unwrap()
}

fn record(host: &Host, text: &str) -> Message {
    let repo = &host.runtime.repository;
    let owner = repo.get_session(host.session_id).unwrap().unwrap();
    let stamp = repo.review_submission(&owner, None).unwrap().unwrap();
    let request = Message::text(owner.id, Role::User, text, opencode_core::now_millis());
    assert!(repo
        .append_reviewed_interactive_prompt(&owner, stamp, &request)
        .unwrap());
    request
}

#[tokio::test]
async fn direct_enter_is_recalled_on_reopen_but_external_arguments_and_marks_are_not() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.submit_initial("external input").await;
    next_turn(&mut host).await;
    for (draft, file) in [
        ("  local question  ", None),
        ("mention file.rs", Some("file.rs")),
        ("hidden tui-test-key", None),
        ("ask @general", None),
    ] {
        host.state.composer.set_text(draft);
        if let Some(name) = file {
            host.state.composer.note_file(8, name, false);
        }
        press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        next_turn(&mut host).await;
    }
    let db = &host.runtime.repository;
    let row = db.get_session(session).unwrap().unwrap();
    let messages = db.load_messages(session).unwrap();
    let typed = messages
        .iter()
        .filter(|m| m.role == Role::User)
        .collect::<Vec<_>>();
    assert_eq!(typed.len(), 5);
    let refs = db.interactive_prompt_refs(&row).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].0, typed[1].id);
    drop(host);
    let mut host = reopened(&fixture, session, None).await;
    assert!(host.state.composer.history().is_empty());
    assert!(!host.state.composer.history_prev());
    host.state.composer.set_text("draft");
    for _ in 0..2 {
        press(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "local question");
    }
    press(&mut host, KeyCode::Down, KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "draft");
    assert_eq!(provider.turn_requests().len(), 5);
    provider.shutdown();
}

#[tokio::test]
async fn reopened_history_stops_at_visible_rows_and_preserves_the_original_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let seeded = test_host(&fixture).await;
    let id = seeded.session_id;
    for text in ["first", "second", "third"] {
        record(&seeded, text);
        seeded
            .runtime
            .repository
            .append_message(&Message::text(id, Role::Assistant, "reply", 11))
            .unwrap();
    }
    seeded
        .runtime
        .repository
        .append_message(&Message::text(id, Role::User, "unverified row", 12))
        .unwrap();
    drop(seeded);
    for limit in [Some(0), Some(2), Some(3), Some(6), None] {
        let mut host = reopened(&fixture, id, limit).await;
        host.state.composer.set_text("draft");
        if matches!(limit, Some(0 | 2)) {
            press(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
            assert_eq!(host.state.composer.text(), "draft");
            continue;
        }
        let prior = if limit == Some(3) { "third" } else { "second" };
        let down = if limit == Some(3) { "draft" } else { "third" };
        for (key, expected, cursor) in [
            (KeyCode::Up, "draft", 0),
            (KeyCode::Up, "third", 0),
            (KeyCode::Up, prior, 0),
            (KeyCode::Down, prior, prior.len()),
            (KeyCode::Down, down, down.len()),
            (KeyCode::Down, "draft", 5),
        ] {
            press(&mut host, key, KeyModifiers::NONE).await;
            assert_eq!(host.state.composer.text(), expected, "{limit:?} {key:?}");
            assert_eq!(host.state.composer.cursor(), cursor, "{limit:?} {key:?}");
        }
        assert!(host.state.overlay.is_none() && !host.state.busy);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reopened_history_checks_the_live_owner_part_and_protection_on_each_key() {
    let provider = MockAnthropic::start().await;
    for change in [
        "part",
        "created",
        "archive",
        "agent",
        "mode",
        "project",
        "protection",
        "display",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let seeded = test_host(&fixture).await;
        let id = seeded.session_id;
        let request = record(&seeded, "old candidate");
        record(&seeded, "current candidate");
        drop(seeded);
        let mut host = reopened(&fixture, id, None).await;
        host.state.composer.set_text("keep this");
        host.state.composer.move_left();
        press(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "current candidate");
        let other = opencode_storage::repository::SqliteRepository::open(
            crate::runtime::database_path(&fixture.paths),
        )
        .unwrap();
        match change {
            "part" => {
                other.save_message(&request).unwrap();
            }
            "created" => {
                let conn =
                    rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths))
                        .unwrap();
                conn.execute(
                    "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                    [id.to_string()],
                )
                .unwrap();
            }
            "archive" => other.set_session_archived(id, true).unwrap(),
            "agent" => {
                other.set_session_agent(id, Some("changed")).unwrap();
            }
            "mode" => {
                other.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "project" => {
                std::fs::rename(&fixture.workspace, fixture.workspace.with_extension("old"))
                    .unwrap();
                std::fs::create_dir(&fixture.workspace).unwrap();
            }
            "protection" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "HIDDEN",
                        "old candidate",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "display" => {
                host.state.prompt_times.remove(&request.id);
            }
            _ => unreachable!(),
        }
        press(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "current candidate", "{change}");
        press(&mut host, KeyCode::Down, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "keep this", "{change}");
        assert_eq!(host.state.composer.cursor(), 8, "{change}");
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mapped_recall_reopens_verified_rows_and_keeps_staged_files_private() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let seeded = test_host(&fixture).await;
    let id = seeded.session_id;
    record(&seeded, "reopened via binding");
    drop(seeded);
    let mut host = reopened(&fixture, id, Some(10)).await;
    host.state.keymap =
        serde_json::from_str(r#"{"prompt.history.previous":"f5","prompt.history.next":"f6"}"#)
            .unwrap();
    fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nPRIVATE_DRAFT\n%%EOF");
    let path = fixture.workspace.join("draft.pdf");
    host.state.pending_files.append(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let batch = host.state.pending_files.batch_id();
    press(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
    assert_eq!(host.state.composer.text(), "reopened via binding");
    assert!(host.state.picker_barrier);
    assert_eq!(host.state.pending_files.batch_id(), batch);
    for _ in 0..2 {
        fork_picker::draw(&mut host, 98, 24);
        host.state.picker_barrier = false;
        press(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
    }
    assert!(host.state.composer.is_empty());
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert!(host.state.picker_barrier);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_return_skips_intervening_history_and_keeps_selection_files_and_undo() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(18)] {
        let fixture = TuiFixture::new(&provider.base_url);
        let seeded = test_host(&fixture).await;
        let id = seeded.session_id;
        record(&seeded, "earlier user prompt");
        record(&seeded, "newer user prompt");
        let stored = seeded.runtime.repository.load_messages(id).unwrap();
        drop(seeded);
        let mut host = reopened(&fixture, id, mini).await;
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "prompt.history.next":false,
            "session.list":"ctrl+down",
            "command.palette.show":"f6"
        }}"#,
        )
        .unwrap();
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nPRIVATE_DRAFT\n%%EOF");
        let path = fixture.workspace.join("draft.pdf");
        host.state.pending_files.append(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let batch = host.state.pending_files.batch_id();
        let text = "local 雪 and cafe\u{301}";
        host.state.composer.set_text(text);
        press(&mut host, KeyCode::Char('!'), KeyModifiers::NONE).await;
        host.state.composer.select_drag(2..7, false);
        let cursor = host.state.composer.cursor();
        assert_eq!(host.state.composer.selection(), Some(2..7));
        for prompt in ["newer user prompt", "earlier user prompt"] {
            press(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
            assert_eq!(host.state.composer.text(), prompt);
            assert!(host.state.picker_barrier);
            fork_picker::draw(&mut host, 110, 29);
            host.state.picker_barrier = false;
        }
        press(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        for c in "Return to draft".chars() {
            press(&mut host, KeyCode::Char(c), KeyModifiers::NONE).await;
        }
        assert!(
            host.state.selected_prompt_history() == Some(crate::tui::palette::PromptHistory::Draft)
        );
        assert!(host.state.history_review().is_none());
        press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(host.state.composer.text(), "earlier user prompt");
        let frame = fork_picker::draw(&mut host, 110, 29);
        assert!(frame.contains("restore your original draft"));
        assert!(!frame.contains("PRIVATE_DRAFT") && !frame.contains("local 雪"));
        assert!(host
            .state
            .history_review()
            .is_some_and(|(_, choice)| choice == crate::tui::palette::PromptHistory::Draft));
        press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), format!("{text}!"));
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), Some(2..7));
        assert!(host.state.has_files());
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
        press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.active_job.is_none());
        assert_eq!(host.state.composer.text(), format!("{text}!"));
        fork_picker::draw(&mut host, 110, 29);
        host.state.picker_barrier = false;
        host.state.history_barrier = false;
        press(&mut host, KeyCode::Char('_'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), text);
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_history_steps_validate_reopened_rows_and_keep_the_original_draft() {
    use crate::tui::palette::PromptHistory::{Next, Previous};
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(18)] {
        let fixture = TuiFixture::new(&provider.base_url);
        let seeded = test_host(&fixture).await;
        let id = seeded.session_id;
        record(&seeded, "earlier user prompt");
        record(&seeded, "newer user prompt");
        seeded
            .runtime
            .repository
            .save_message(&Message::text(
                id,
                Role::User,
                "external row",
                opencode_core::now_millis(),
            ))
            .unwrap();
        let original = seeded.runtime.repository.load_messages(id).unwrap();
        drop(seeded);
        let mut host = reopened(&fixture, id, mini).await;
        host.state.view.mouse_capture = false;
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
                "prompt.history.previous":false,
                "prompt.history.next":false,
                "model.list":"ctrl+up",
                "session.list":"ctrl+down"
            }}"#,
        )
        .unwrap();
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nPRIVATE_DRAFT\n%%EOF");
        let path = fixture.workspace.join("draft.pdf");
        host.state.pending_files.append(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let batch = host.state.pending_files.batch_id();
        let text = "local 雪 and cafe\u{301}";
        host.state.composer.set_text(text);
        host.state.composer.select_drag(2..7, false);
        let cursor = host.state.composer.cursor();
        for (query, step, target) in [
            ("prompt.history.previous", Previous, "newer user prompt"),
            ("prompt_history_previous", Previous, "earlier user prompt"),
            ("prompt.history.next", Next, "newer user prompt"),
            ("prompt_history_next", Next, text),
        ] {
            palette::search_transcript(&mut host, query).await;
            assert_eq!(host.state.selected_prompt_history(), Some(step));
            assert!(host.state.history_review().is_none());
            let shown = fork_picker::draw(&mut host, 110, 29);
            assert!(!shown.contains("PRIVATE_DRAFT"));
            assert!(host
                .state
                .history_review()
                .is_some_and(|(_, choice)| choice == step));
            for _ in 0..2 {
                press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                assert!(host.state.overlay.is_none());
                assert!(host.state.picker_barrier && host.state.history_barrier);
                assert_eq!(host.state.composer.text(), target);
                assert_eq!(host.state.pending_files.batch_id(), batch);
                assert!(host.active_job.is_none());
            }
            fork_picker::draw(&mut host, 110, 29);
            host.state.picker_barrier = false;
            host.state.history_barrier = false;
        }
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), Some(2..7));
        assert!(!host.state.composer.recalling_prompt());
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), original);
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_history_rechecks_the_shared_receipt_and_protection_on_press() {
    let provider = MockAnthropic::start().await;
    for cause in ["receipt", "protection", "archive", "local"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let seeded = test_host(&fixture).await;
        let id = seeded.session_id;
        let message = record(&seeded, "protected candidate");
        drop(seeded);
        let mut host = reopened(&fixture, id, None).await;
        host.state.composer.set_text("kept draft");
        if cause == "local" {
            host.state.composer.record_prompt("private local candidate");
            host.state.composer.record_prompt("/new");
            host.state.composer.record_prompt("!echo skipped");
            host.state.composer.inherit_prompt("external row");
        }
        palette::search_transcript(&mut host, "prompt.history.previous").await;
        fork_picker::draw(&mut host, 110, 29);
        assert!(host.state.history_review().is_some());
        let other = opencode_storage::repository::SqliteRepository::open(
            crate::runtime::database_path(&fixture.paths),
        )
        .unwrap();
        match cause {
            "receipt" => {
                other.save_message(&message).unwrap();
            }
            "archive" => other.set_session_archived(id, true).unwrap(),
            "protection" | "local" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "HIDDEN",
                        "candidate",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        for _ in 0..2 {
            press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(host.state.overlay.is_none(), "{cause}");
            assert_eq!(host.state.composer.text(), "kept draft", "{cause}");
            assert!(host.state.picker_barrier && host.state.history_barrier);
            assert!(host.active_job.is_none());
        }
        assert!(!host.state.composer.recalling_prompt());
        assert!(
            matches!(host.state.transcript.last(),Some(TranscriptEntry::Notice {text,..})
            if text.contains("No earlier prompt") && !text.contains("candidate"))
        );
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
