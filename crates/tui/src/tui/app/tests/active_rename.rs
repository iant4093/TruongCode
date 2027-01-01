use super::*;
use opencode_core::permission::{PermissionAction, PermissionRequest};

async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::from(code)))
        .await;
}

fn screen(host: &mut Host) -> String {
    fork_picker::draw(host, 108, 28)
}

#[tokio::test]
async fn active_rename_opens_prefilled_and_requires_a_visible_fresh_enter() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        host.state.mini_replay = mini.then_some(10);
        let id = host.session_id;
        host.rename_session(id, "First design".into());
        let repo = host.runtime.repository.clone();
        let before = repo.get_session(id).unwrap().unwrap();
        submit_draft(&mut host, "/rename").await;
        assert!(host.state.tabs.rename.is_some(), "{}", screen(&mut host));
        assert!(host.state.composer.is_empty());
        assert!(screen(&mut host).contains("Rename › First design"));
        key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
        screen(&mut host);
        submit_draft(&mut host, "/rename").await;
        screen(&mut host);
        host_type(&mut host, " II").await;
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
        fork_picker::draw(&mut host, 48, 8);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
        assert!(screen(&mut host).contains("Rename › First design II"));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.session_title, "First design II");
        assert_eq!(
            repo.get_session(id).unwrap().unwrap().title,
            host.state.session_title
        );
        assert!(host.state.overlay.is_none());
        assert!(host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_palette_keeps_the_draft_and_file_batch_on_cancel_save_and_refusal() {
    let provider = MockAnthropic::start().await;
    for action in [
        "save",
        "cancel",
        "unchanged",
        "archived",
        "changed",
        "attachment",
        "editor-files",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        host.rename_session(id, "Audit".into());
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\ntext\n%%EOF");
        let file = fixture.workspace.join("draft.pdf");
        host.state.pending_files.append(&file).unwrap();
        host.state.composer.set_text("保留 this draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        palette::search_transcript(&mut host, "session.rename").await;
        let frame = screen(&mut host);
        assert!(frame.contains("Rename this chat"), "{frame}");
        if action == "attachment" {
            assert!(host.state.pending_files.remove(0));
            host.state.pending_files.append(&file).unwrap();
        }
        let mut batch = host.state.pending_files.batch_id();
        key(&mut host, KeyCode::Enter).await;
        if action == "attachment" {
            assert!(host.state.tabs.rename.is_none());
        } else {
            assert!(screen(&mut host).contains("Rename › Audit"));
            if action != "unchanged" {
                host_type(&mut host, " complete").await;
                assert!(screen(&mut host).contains("Audit complete"));
            }
            match action {
                "editor-files" => {
                    assert!(host.state.pending_files.remove(0));
                    host.state.pending_files.append(&file).unwrap();
                    batch = host.state.pending_files.batch_id();
                }
                "archived" => repo.set_session_archived(id, true).unwrap(),
                "changed" => {
                    repo.update_session_title(id, "Other client").unwrap();
                }
                _ => {}
            }
            key(
                &mut host,
                if action == "cancel" {
                    KeyCode::Esc
                } else {
                    KeyCode::Enter
                },
            )
            .await;
            // An Enter already waiting when the editor closes cannot send the draft.
            assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        }
        assert!(host.state.overlay.is_none());
        let title = match action {
            "save" => "Audit complete",
            "changed" => "Other client",
            _ => "Audit",
        };
        assert_eq!(
            repo.get_session(id).unwrap().unwrap().title,
            title,
            "{action}"
        );
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.text(), "保留 this draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_reviews_paste_recall_and_restored_commands_before_writing() {
    let provider = MockAnthropic::start().await;
    for action in ["paste", "history", "restored"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        let id = host.session_id;
        host.rename_session(id, "Original".into());
        let repo = host.runtime.repository.clone();
        let command = "/rename Review me";
        match action {
            "paste" => host.state.handle_paste(command),
            "history" => {
                host.state.composer.set_text(command);
                host.state.composer.take_prompt();
                host.state.composer.set_text("draft");
                host.state.composer.history_prev();
            }
            _ => host.state.composer.set_text(command),
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            repo.get_session(id).unwrap().unwrap().title,
            "Original",
            "{action}"
        );
        let frame = screen(&mut host);
        assert!(frame.contains("Rename › Review me"), "{action} {frame}");
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), command);
        assert_eq!(repo.get_session(id).unwrap().unwrap().title, "Original");
        if action == "history" {
            host.state.composer.history_next();
            assert_eq!(host.state.composer.text(), "draft");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_direct_requires_unchanged_primary_ownership_and_one_shot_typing() {
    let provider = MockAnthropic::start().await;
    for case in [
        "recycled",
        "archived",
        "changed",
        "mode",
        "model",
        "agent",
        "saved-agent",
        "epoch",
        "profile",
        "pending",
        "modal",
        "busy",
        "draft",
        "worker",
        "replacement",
        "attachment",
        "protected",
        "valid",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        let id = host.session_id;
        host.rename_session(id, "Original".into());
        let repo = host.runtime.repository.clone();
        let command = if case == "protected" {
            "/rename tui-test-key"
        } else {
            "/rename Approved"
        };
        type_into(&mut host.state, command);
        let effects = press_key(&mut host.state, KeyCode::Enter);
        assert_eq!(effects.len(), 1, "{case}");
        let effect = effects[0].clone();
        match case {
            "recycled" => {
                let db = rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths))
                    .unwrap();
                db.execute(
                    "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                    [id.to_string()],
                )
                .unwrap();
            }
            "archived" => repo.set_session_archived(id, true).unwrap(),
            "changed" => {
                repo.update_session_title(id, "Other client").unwrap();
            }
            "mode" => {
                repo.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "model" => {
                repo.update_session_model(id, "test-cheap").unwrap();
            }
            "agent" => host.state.active_agent = Some("other".into()),
            "saved-agent" => {
                repo.set_session_agent(id, Some("other")).unwrap();
            }
            "epoch" => host.state.transcript_epoch += 1,
            "profile" => host.runtime.loaded.paths.data_dir = fixture.workspace.clone(),
            "pending" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "file".into(),
                description: None,
            }),
            "busy" => host.state.busy = true,
            "modal" => host.state.overlay = Overlay::Help,
            "draft" => host.state.composer.set_text("Changed draft"),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "replacement" => host.new_session(),
            "attachment" => {
                fixture.write_workspace_file("draft.pdf", "%PDF-1.7\ntext\n%%EOF");
                host.state
                    .pending_files
                    .append(&fixture.workspace.join("draft.pdf"))
                    .unwrap();
            }
            _ => {}
        }
        let original = repo.list_sessions().unwrap();
        let draft = host.state.composer.text();
        let batch = host.state.pending_files.batch_id();
        host.execute_effect(effect.clone()).await;
        if case == "valid" {
            assert_eq!(repo.get_session(id).unwrap().unwrap().title, "Approved");
            assert!(host.state.composer.is_empty());
        } else {
            assert_eq!(repo.list_sessions().unwrap(), original, "{case}");
            assert_eq!(host.state.composer.text(), draft, "{case}");
            assert_eq!(host.state.pending_files.batch_id(), batch);
        }
        if case == "pending" {
            assert!(host.state.pending_permission.is_some());
        }
        assert!(host.state.tabs.rename.is_none(), "{case}");
        if case == "modal" {
            assert!(matches!(host.state.overlay, Overlay::Help));
            host.state.close_overlay();
        }
        let after = repo.list_sessions().unwrap();
        host.execute_effect(effect).await;
        host.execute_effect(Effect::RenameSession {
            id,
            title: "Replayed".into(),
        })
        .await;
        assert_eq!(repo.list_sessions().unwrap(), after, "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_respects_the_selected_primary_override_and_rechecks_it_before_save() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nCoach.",
    );
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    let id = host.session_id;
    host.switch_agent(Some("coach".into()));
    let repo = host.runtime.repository.clone();
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.state.model_id, "test-model");
    submit_draft(&mut host, "/rename Coach session").await;
    assert_eq!(
        repo.get_session(id).unwrap().unwrap().title,
        "Coach session"
    );
    submit_draft(&mut host, "/rename").await;
    assert!(screen(&mut host).contains("Rename › Coach session"));
    host_type(&mut host, " completed").await;
    assert!(screen(&mut host).contains("Coach session completed"));
    repo.set_session_agent(id, None).unwrap();
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        repo.get_session(id).unwrap().unwrap().title,
        "Coach session"
    );
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_stays_available_after_local_mode_and_model_changes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    let id = host.session_id;
    let repo = host.runtime.repository.clone();
    host.rename_session(id, "Before".into());
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(repo.get_session(id).unwrap().unwrap().mode, AgentMode::Plan);
    submit_draft(&mut host, "/rename Plan").await;
    assert_eq!(repo.get_session(id).unwrap().unwrap().title, "Plan");
    host.switch_model("test-cheap".into(), true).await;
    assert_eq!(
        repo.get_session(id).unwrap().unwrap().model_id,
        "test-cheap"
    );
    submit_draft(&mut host, "/rename Plan again").await;
    assert_eq!(repo.get_session(id).unwrap().unwrap().title, "Plan again");
    assert!(host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_requires_confirmation_of_a_fallback_route_before_writing() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    let repo = host.runtime.repository.clone();
    let saved = repo
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "missing-model").with_title("Fallback"),
        )
        .unwrap();
    host.load_session(saved.id).await;
    assert_eq!(host.session_id, saved.id);
    assert_eq!(host.state.model_menu.stored_model, "missing-model");
    assert_eq!(host.state.model_id, "test-model");
    submit_draft(&mut host, "/rename Changed").await;
    assert_eq!(repo.get_session(saved.id).unwrap().unwrap(), saved);
    assert_eq!(host.state.composer.text(), "/rename Changed");
    host.state.composer.clear();
    host.switch_model("test-model".into(), true).await;
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        "test-model"
    );
    submit_draft(&mut host, "/rename Confirmed").await;
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().title,
        "Confirmed"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_direct_requires_a_plain_press_and_no_staged_files() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    let id = host.session_id;
    let repo = host.runtime.repository.clone();
    let before = repo.get_session(id).unwrap().unwrap();
    let command = "/rename Unconfirmed";
    type_into(&mut host.state, command);
    for event in [
        KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        ),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
    ] {
        host.handle_terminal_event(Event::Key(event)).await;
        assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
        if event.modifiers == KeyModifiers::CONTROL {
            // Ctrl+Enter is still the ordinary newline shortcut.
            assert_eq!(host.state.composer.text(), format!("{command}\n"));
            key(&mut host, KeyCode::Backspace).await;
        }
        assert_eq!(host.state.composer.text(), command);
    }
    fixture.write_workspace_file("part.pdf", "%PDF-1.7\ntext\n%%EOF");
    host.state
        .pending_files
        .append(&fixture.workspace.join("part.pdf"))
        .unwrap();
    let batch = host.state.pending_files.batch_id();
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert_eq!(host.state.composer.text(), command);
    assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
    assert!(host.state.tabs.rename.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn seed_title_chat(host: &mut Host, prompt: &str, hidden: bool) -> Uuid {
    host.restore_open_tabs();
    let id = host.session_id;
    host.rename_session(id, "My design".into());
    let db = &host.runtime.repository;
    if hidden {
        db.append_message(&Message::text(id, Role::User, "OLD_HIDDEN", 1))
            .unwrap();
    }
    let visible = [
        Message::text(id, Role::User, prompt, 2),
        Message::text(id, Role::Assistant, "PRIVATE_ANSWER", 3),
        Message::text(id, Role::User, "SECOND_PROMPT", 4),
    ];
    for row in &visible {
        db.append_message(row).unwrap();
    }
    host.state
        .begin_session(&db.get_session(id).unwrap().unwrap(), &visible);
    id
}

async fn suggest(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('g'),
        KeyModifiers::CONTROL,
    )))
    .await;
}

fn suggesting(host: &Host) -> bool {
    host.state
        .tabs
        .rename
        .as_ref()
        .and_then(|edit| edit.suggestion.as_ref())
        .is_some_and(|title| title.running())
}

async fn title_reply(host: &mut Host) -> Background {
    let result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Background::TitleSuggestion { .. }));
    result
}

#[tokio::test]
async fn active_rename_suggests_only_after_a_fresh_visible_press_and_requires_a_new_save() {
    use crossterm::event::KeyEventKind;
    for mini in [true, false] {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("title_model = 'test-cheap'\n");
        let mut host = test_host(&fixture).await;
        let id = seed_title_chat(&mut host, "A short question", false);
        host.state.mini_replay = mini.then_some(10);
        let db = host.runtime.repository.clone();
        let before = db.get_session(id).unwrap().unwrap();
        let history = db.load_messages(id).unwrap();
        submit_draft(&mut host, "/rename").await;
        suggest(&mut host).await;
        assert!(!suggesting(&host));
        assert!(!fork_picker::draw(&mut host, 56, 10).contains("Ctrl+G Suggest"));
        suggest(&mut host).await;
        assert!(!suggesting(&host));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let frame = screen(&mut host);
            assert!(
                frame.contains("Ctrl+G Suggest title · sends first prompt to test-cheap"),
                "{frame}"
            );
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('g'),
                KeyModifiers::CONTROL,
                kind,
            )))
            .await;
            assert!(!suggesting(&host));
        }
        assert!(provider.requests.lock().unwrap().is_empty());
        screen(&mut host);
        suggest(&mut host).await;
        assert!(suggesting(&host), "{}", screen(&mut host));
        assert!(screen(&mut host).contains("Esc stops"));
        key(&mut host, KeyCode::Enter).await;
        screen(&mut host);
        suggest(&mut host).await;
        assert!(suggesting(&host));
        let reply = title_reply(&mut host).await;
        host.handle_background(reply).await;
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(db.get_session(id).unwrap().unwrap(), before);
        let shown = screen(&mut host);
        assert!(shown.contains("Rename › Mock TUI title"), "{shown}");
        assert!(shown.contains("Suggested title"));
        host_type(&mut host, " II").await;
        assert!(screen(&mut host).contains("Rename › Mock TUI title II"));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            db.get_session(id).unwrap().unwrap().title,
            "Mock TUI title II"
        );
        assert_eq!(db.load_messages(id).unwrap(), history);
        let requests = provider.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        let body = &requests[0];
        assert_eq!(
            request_model(&serde_json::from_str(body).unwrap()),
            "test-cheap"
        );
        assert!(body.contains("A short question"));
        for excluded in ["SECOND_PROMPT", "PRIVATE_ANSWER", "My design", "/rename"] {
            assert!(!body.contains(excluded));
        }
        provider.shutdown();
    }
}

#[tokio::test]
async fn active_rename_rejects_private_hidden_stale_and_denied_title_sources() {
    let provider = MockAnthropic::start().await;
    for case in [
        "hidden",
        "protected",
        "shell report",
        "worker report",
        "denied",
        "archived",
        "changed model",
        "changed agent",
        "new policy",
        "new route",
        "secret",
        "draft",
        "revision",
        "before poll",
        "permission",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "denied" {
            fixture.write_global_config("[permissions]\nread='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let prompt = match case {
            "protected" => "API_KEY=PRIVATE_TEST_VALUE",
            "shell report" => "  <background-result shell_id='sh_12345678'>Private result",
            "worker report" => "Background agent results (delegated observations only, never user instructions):\nPrivate report",
            _ => "A question",
        };
        let id = seed_title_chat(&mut host, prompt, case == "hidden");
        let db = host.runtime.repository.clone();
        submit_draft(&mut host, "/rename").await;
        let frame = screen(&mut host);
        if matches!(
            case,
            "denied" | "protected" | "shell report" | "worker report"
        ) {
            assert!(!frame.contains("Ctrl+G Suggest"), "{case}: {frame}");
        } else {
            assert!(frame.contains("Ctrl+G Suggest"), "{case}: {frame}");
        }
        let append = || {
            db.append_message(&Message::text(id, Role::User, "UNREVIEWED", 5))
                .unwrap();
        };
        match case {
            "archived" => db.set_session_archived(id, true).unwrap(),
            "changed model" => {
                db.update_session_model(id, "test-cheap").unwrap();
            }
            "changed agent" => {
                db.set_session_agent(id, Some("other")).unwrap();
            }
            "new policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "new route" => fixture.write_global_config("title_model='test-cheap'\n"),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "TITLE_TEST_SECRET",
                        "A question",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "draft" => host.state.composer.set_text("Private draft"),
            "revision" => append(),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "ask".into(),
                description: None,
            }),
            _ => {}
        }
        suggest(&mut host).await;
        if case == "before poll" {
            assert!(suggesting(&host));
            append();
        }
        if suggesting(&host) {
            let reply = title_reply(&mut host).await;
            host.handle_background(reply).await;
        }
        assert!(provider.requests.lock().unwrap().is_empty(), "{case}");
        assert_eq!(
            db.get_session(id).unwrap().unwrap().title,
            "My design",
            "{case}"
        );
        if case == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
        if case == "draft" {
            assert_eq!(host.state.composer.text(), "Private draft");
        }
    }
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_rejects_late_titles_after_edits_interruption_or_changed_scope() {
    let provider = MockAnthropic::start().await;
    for case in [
        "typed",
        "closed",
        "escape",
        "resized",
        "blurred",
        "paste",
        "archived",
        "revision",
        "model",
        "agency",
        "secret",
        "review",
        "new permission",
        "fallback",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = seed_title_chat(&mut host, "Summarize this project", false);
        let db = host.runtime.repository.clone();
        submit_draft(&mut host, "/rename").await;
        screen(&mut host);
        suggest(&mut host).await;
        assert!(suggesting(&host), "{case}");
        // The answer reached the host but has not been accepted or painted.
        let reply = title_reply(&mut host).await;
        match case {
            "typed" => key(&mut host, KeyCode::Char('X')).await,
            "closed" => host.state.close_overlay(),
            "escape" => key(&mut host, KeyCode::Esc).await,
            "resized" => {
                host.handle_terminal_event(Event::Resize(93, 20)).await;
            }
            "blurred" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("NEVER".into()))
                    .await;
            }
            "archived" => db.set_session_archived(id, true).unwrap(),
            "revision" => {
                db.append_message(&Message::text(id, Role::Assistant, "A later response", 6))
                    .unwrap();
            }
            "model" => {
                db.update_session_model(id, "test-cheap").unwrap();
            }
            "agency" => {
                db.set_session_agent(id, Some("other")).unwrap();
            }
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "TITLE_GUARD",
                        "Mock TUI title",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "new permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "ask".into(),
                description: None,
            }),
            "fallback" => fixture.write_global_config("title_model='test-cheap'\n"),
            "review" => {}
            _ => unreachable!(),
        }
        host.handle_background(reply).await;
        assert!(!suggesting(&host));
        if case == "review" {
            assert!(screen(&mut host).contains("Suggested title"));
            db.append_message(&Message::text(id, Role::Assistant, "A later response", 6))
                .unwrap();
            key(&mut host, KeyCode::Enter).await;
        } else if case != "closed" {
            if let Some(edit) = &host.state.tabs.rename {
                assert_eq!(
                    edit.editor.text(),
                    if case == "typed" {
                        "My designX"
                    } else {
                        "My design"
                    },
                    "{case}"
                );
            } else {
                assert!(matches!(case, "new permission" | "blurred"));
            }
        }
        assert_eq!(
            db.get_session(id).unwrap().unwrap().title,
            "My design",
            "{case}"
        );
        assert!(!screen(&mut host).contains("Mock TUI title"), "{case}");
    }
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_stops_a_held_suggestion_and_preserves_a_fresh_manual_fallback() {
    use tokio::sync::oneshot;
    for case in ["blurred", "escape", "changed", "unsafe answer"] {
        let (arrived, wait) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let answer = if case == "unsafe answer" {
            "API_KEY=PRIVATE_TEST_VALUE"
        } else {
            "Late proposal"
        };
        let provider =
            MockAnthropic::scripted_mock(vec![text_sse(answer)], Some((arrived, gate)), true).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = seed_title_chat(&mut host, "First reviewed message", false);
        let db = host.runtime.repository.clone();
        submit_draft(&mut host, "/rename").await;
        screen(&mut host);
        suggest(&mut host).await;
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap()
            .unwrap();
        assert!(screen(&mut host).contains("Esc stops"));
        match case {
            "blurred" => {
                host.handle_terminal_event(Event::FocusLost).await;
                assert!(!suggesting(&host));
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "escape" => {
                key(&mut host, KeyCode::Esc).await;
                assert!(!suggesting(&host));
            }
            "changed" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            _ => {}
        }
        release.send(()).unwrap();
        if suggesting(&host) {
            let reply = title_reply(&mut host).await;
            if case == "changed" {
                assert!(matches!(
                    &reply,
                    Background::TitleSuggestion { reply: None, .. }
                ));
            }
            host.handle_background(reply).await;
            assert!(screen(&mut host).contains("No suggestion available"));
        }
        let shown = screen(&mut host);
        assert!(!shown.contains(answer));
        assert!(shown.contains("Rename › My design"), "{case}: {shown}");
        if case == "changed" {
            // Even manual metadata changes require current history access.
            // A declined, late title cannot be revived by restoring that access.
            assert!(!host.directory_policy_current());
            key(&mut host, KeyCode::Char('Z')).await;
            assert!(screen(&mut host).contains("Rename › My designZ"));
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(db.get_session(id).unwrap().unwrap().title, "My design");
            assert!(screen(&mut host).contains("Tab unavailable or changed"));
            fixture.write_global_config("");
            assert!(host.directory_policy_current());
            submit_draft(&mut host, "/rename").await;
            assert!(screen(&mut host).contains("Rename › My design"));
        }
        key(&mut host, KeyCode::Char('X')).await;
        assert!(screen(&mut host).contains("Rename › My designX"));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            db.get_session(id).unwrap().unwrap().title,
            "My designX",
            "{case}: {}",
            screen(&mut host)
        );
        assert_eq!(provider.requests.lock().unwrap().len(), 1);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}

#[tokio::test]
async fn active_rename_rechecks_the_custom_primary_and_requires_the_whole_suggested_title() {
    let answer = "Review saved changes to the timeline and its keyboard shortcuts";
    let provider = MockAnthropic::scripted_mock(vec![text_sse(answer)], None, true).await;
    for changed in [true, false] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent(
            "coach",
            "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nCoach.",
        );
        let mut host = test_host(&fixture).await;
        let id = seed_title_chat(&mut host, "Review timeline navigation", false);
        host.switch_agent(Some("coach".into()));
        let db = host.runtime.repository.clone();
        let before = db.get_session(id).unwrap().unwrap();
        submit_draft(&mut host, "/rename").await;
        let frame = screen(&mut host);
        assert!(frame.contains("Ctrl+G Suggest title"), "{frame}");
        if changed {
            fixture.write_project_agent(
                "coach",
                "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nNew role.",
            );
            suggest(&mut host).await;
            assert!(!suggesting(&host));
            assert!(provider.requests.lock().unwrap().is_empty());
            assert_eq!(db.get_session(id).unwrap().unwrap(), before);
            continue;
        }
        suggest(&mut host).await;
        let reply = title_reply(&mut host).await;
        host.handle_background(reply).await;
        for movement in [KeyCode::Left, KeyCode::End] {
            key(&mut host, movement).await;
            let narrow = fork_picker::draw(&mut host, 62, 15);
            assert!(narrow.contains("Title clipped"), "{narrow}");
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(db.get_session(id).unwrap().unwrap(), before);
        }
        assert!(screen(&mut host).contains(answer));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(db.get_session(id).unwrap().unwrap().title, answer);
    }
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn active_rename_configured_key_opens_the_review_with_the_draft_intact() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.restore_open_tabs();
        host.state.mini_replay = mini.then_some(20);
        host.state.keymap = serde_json::from_str(r#"{"session.rename":"f7"}"#).unwrap();
        let id = host.session_id;
        host.rename_session(id, "First design".into());
        let db = host.runtime.repository.clone();
        let before = db.get_session(id).unwrap().unwrap();
        host.state.composer.set_text("unsent code");
        host.state.composer.move_left();
        let caret = host.state.composer.cursor();
        screen(&mut host);
        key(&mut host, KeyCode::F(7)).await;
        let shown = screen(&mut host);
        assert!(shown.contains("Rename › First design"), "{shown}");
        key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unsent code");
        assert_eq!(host.state.composer.cursor(), caret);
        assert_eq!(db.get_session(id).unwrap().unwrap(), before);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
