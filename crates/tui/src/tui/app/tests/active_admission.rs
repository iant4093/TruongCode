use super::{
    active_compaction::{reserve_redo, seed},
    *,
};

const DRAFT: &str = "unsent body for the selected chat";

async fn enter(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
}

async fn finish(host: &mut Host) {
    let event = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, Background::Turn { .. }));
    host.handle_background(event).await;
    assert!(host.active_job.is_none() && !host.state.busy && host.submitted.is_none());
}

fn stage(host: &mut Host, fixture: &TuiFixture) -> Uuid {
    let path = fixture.workspace.join("draft.pdf");
    fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nPRIVATE_DRAFT\n%%EOF");
    host.state.pending_files.append(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    host.state.handle_paste(DRAFT);
    fork_picker::draw(host, 108, 28);
    host.state.pending_files.batch_id()
}

fn change(host: &Host, fixture: &TuiFixture, cause: &str) {
    let db = &host.runtime.repository;
    let id = host.session_id;
    match cause {
        "mode" => {
            db.update_session_mode(id, AgentMode::Plan).unwrap();
        }
        "model" => {
            db.update_session_model(id, "test-cheap").unwrap();
        }
        "agent" => {
            db.set_session_agent(id, Some("other")).unwrap();
        }
        "archive" => db.set_session_archived(id, true).unwrap(),
        "replacement" => {
            let c =
                rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths)).unwrap();
            c.execute(
                "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                [id.to_string()],
            )
            .unwrap();
        }
        "policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
        "catalog" => {
            let path = fixture.paths.model_catalog.as_ref().unwrap();
            let source = std::fs::read_to_string(path).unwrap();
            std::fs::write(
                path,
                source.replace("max_output = 16384", "max_output = 7000"),
            )
            .unwrap();
        }
        "hidden" => {
            let history = db.load_messages(id).unwrap();
            let c =
                rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths)).unwrap();
            assert_eq!(
                c.execute(
                    "UPDATE messages SET created_at=created_at+1 WHERE id=?1",
                    [history[0].id.to_string()]
                )
                .unwrap(),
                1
            );
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn enter_keeps_the_original_draft_and_files_before_a_stale_or_cancelled_refresh() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "mode",
        "model",
        "agent",
        "archive",
        "replacement",
        "policy",
        "catalog",
    ] {
        for refresh in ["ordinary", "cancelled", "mcp"] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            seed(&mut host);
            let id = host.session_id;
            let batch = stage(&mut host, &fixture);
            let revision = host.state.composer.projection_revision();
            match refresh {
                "cancelled" => host.runner.cancel(),
                "mcp" => host.runner_mcp_generation = host.runner_mcp_generation.wrapping_add(1),
                _ => {}
            }
            change(&host, &fixture, cause);
            let db = host.runtime.repository.clone();
            let before = db.get_session(id).unwrap().unwrap();
            enter(&mut host).await;
            assert!(
                host.active_job.is_none() && !host.state.busy,
                "{cause}/{refresh}"
            );
            assert_eq!(host.state.pending_files.batch_id(), batch);
            assert!(revision.ptr_eq(&host.state.composer.projection_revision()));
            assert_eq!(host.state.composer.text(), DRAFT);
            assert!(host.state.composer.history().is_empty());
            assert_eq!(db.get_session(id).unwrap().as_ref(), Some(&before));
            assert_eq!(db.load_messages(id).unwrap().len(), 4);
        }
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn a_concurrent_edit_before_dispatch_preserves_undo_and_the_original_attachment_batch() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "mode",
        "model",
        "agent",
        "archive",
        "replacement",
        "policy",
        "catalog",
        "hidden",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let receipt = reserve_redo(&mut host).await;
        let id = host.session_id;
        let batch = stage(&mut host, &fixture);
        let revision = host.state.composer.projection_revision();
        let start = host.state.transcript.len();
        enter(&mut host).await;
        assert!(
            host.active_job.is_some() && host.submitted.is_some(),
            "{cause} {:?}",
            host.state.transcript.last()
        );
        assert!(host.state.media_history.contains(start + 1));
        assert!(host.turn_redo.is_none() && host.state.turn_redo.is_none());
        change(&host, &fixture, cause);
        let db = host.runtime.repository.clone();
        let row = db.get_session(id).unwrap().unwrap();
        let stored = db.load_messages(id).unwrap();
        finish(&mut host).await;
        assert_eq!(db.get_session(id).unwrap().as_ref(), Some(&row));
        assert_eq!(db.load_messages(id).unwrap(), stored);
        assert!(host.turn_redo.is_some());
        assert_eq!(host.state.turn_redo, Some(receipt));
        assert_eq!(host.state.pending_files.batch_id(), batch, "{cause}");
        assert!(revision.ptr_eq(&host.state.composer.projection_revision()));
        assert_eq!(host.state.composer.text(), DRAFT);
        assert!(host.state.composer.history().is_empty());
        assert!(
            !host.state.media_history.contains(start + 1)
                && !host.state.partial_prompts.contains(&start)
        );
        assert!(!host.state.transcript[start..]
            .iter()
            .any(|row| matches!(row, TranscriptEntry::User { .. })));
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn cancelled_runner_recovery_and_skills_never_write_the_displayed_mode_back_to_a_changed_chat(
) {
    let provider = MockAnthropic::start().await;
    for cause in ["cancelled", "mcp", "stopping"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        if cause == "stopping" {
            type_into(&mut host.state, DRAFT);
            enter(&mut host).await;
            assert!(host.active_job.is_some());
            change(&host, &fixture, "mode");
            host.execute_effect(Effect::CancelTurn).await;
            finish(&mut host).await;
        } else {
            if cause == "cancelled" {
                host.runner.cancel();
            } else {
                host.runner_mcp_generation = host.runner_mcp_generation.wrapping_add(1);
            }
            change(&host, &fixture, "mode");
            submit_draft(&mut host, "/skills").await;
        }
        assert_eq!(
            host.runtime
                .repository
                .get_session(host.session_id)
                .unwrap()
                .unwrap()
                .mode,
            AgentMode::Plan
        );
        assert!(host.runner.is_cancelled());
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn valid_refresh_explicit_models_and_warned_fallback_routes_send_to_the_selected_provider() {
    for route in [
        "plain",
        "unrelated",
        "title",
        "cancelled",
        "mcp",
        "model",
        "missing",
        "custom",
        "automatic",
        "orphan",
        "plan",
        "files",
    ] {
        let provider = MockAnthropic::start_scripted(vec![text_sse("received")]).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let model = match route {
            "automatic" => "missing",
            "orphan" => {
                let path = fixture.paths.model_catalog.as_ref().unwrap();
                let source = std::fs::read_to_string(path).unwrap();
                let extra = source
                    .rsplit_once("[[models]]")
                    .unwrap()
                    .1
                    .replace("test-cheap", "orphan")
                    .replace("anthropic", "gone");
                std::fs::write(path, format!("{source}[[models]]{extra}")).unwrap();
                "orphan"
            }
            _ => "test-cheap",
        };
        fixture.write_project_agent(
            "coach",
            &format!("---\nmode: primary\nmodel: {model}\ntools: read\n---\nFocus."),
        );
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        match route {
            "cancelled" => host.runner.cancel(),
            "mcp" => host.runner_mcp_generation = host.runner_mcp_generation.wrapping_add(1),
            "model" => host.switch_model("test-cheap".into(), true).await,
            "unrelated" => {
                let path = fixture.paths.model_catalog.as_ref().unwrap();
                let source = std::fs::read_to_string(path).unwrap();
                assert!(source.contains("max_output = 8192"));
                std::fs::write(
                    path,
                    source.replace("max_output = 8192", "max_output = 7000"),
                )
                .unwrap();
            }
            "missing" => {
                db.update_session_model(id, "missing").unwrap();
                host.load_session(id).await;
                assert!(rendered_screen(&host.state).contains("Saved model unavailable"));
                host.runner.cancel();
            }
            "custom" | "automatic" | "orphan" => {
                submit_draft(&mut host, "/agent coach").await;
                assert_eq!(host.active_agent.as_deref(), Some("coach"));
                host.runner.cancel();
            }
            "plan" => host_key_plain(&mut host, KeyCode::Tab).await,
            "files" => {
                stage(&mut host, &fixture);
                host.state.composer.clear();
            }
            _ => {}
        }
        if route != "files" {
            type_into(&mut host.state, DRAFT);
        }
        enter(&mut host).await;
        assert!(
            host.active_job.is_some(),
            "{route} {:?}",
            host.state.transcript.last()
        );
        // A delayed title from the previous turn must not invalidate the
        // primary identity or cause the next submission to be dropped.
        if route == "title" {
            db.update_session_title(id, "New local title").unwrap();
        }
        finish(&mut host).await;
        if route == "title" {
            assert_eq!(
                db.get_session(id).unwrap().unwrap().title,
                "New local title"
            );
        }
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            1,
            "{route} {:?}",
            host.state.transcript.last()
        );
        let sent = request_json(&requests[0]);
        assert_eq!(
            request_model(&sent),
            if matches!(route, "model" | "custom") {
                "test-cheap"
            } else {
                "test-model"
            }
        );
        assert_eq!(
            tool_names(&sent).iter().any(|n| n == "write"),
            !matches!(route, "plan" | "custom" | "automatic" | "orphan")
        );
        let history = db.load_messages(id).unwrap();
        assert_eq!(history.len(), 6);
        if route == "files" {
            assert!(matches!(
                history[4].parts.as_slice(),
                [MessagePart::Document { .. }]
            ));
        }
        if route == "missing" {
            assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "missing");
        }
        provider.shutdown();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_late_refusal_never_overwrites_a_newer_edit_or_retries_the_previous_prompt() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let original = stage(&mut host, &fixture);
    enter(&mut host).await;
    assert!(host.active_job.is_some());
    change(&host, &fixture, "archive");
    type_into(&mut host.state, "a newer draft");
    finish(&mut host).await;
    assert_eq!(host.state.composer.text(), "a newer draft");
    assert!(!host.state.has_files());
    assert_eq!(host.state.stash_len(), 1);
    assert_ne!(host.state.pending_files.batch_id(), original);
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_submission_can_be_retried_with_one_fresh_enter_and_no_file_reopen() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("received")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let db = host.runtime.repository.clone();
    let original = stage(&mut host, &fixture);
    enter(&mut host).await;
    assert!(host.active_job.is_some());
    change(&host, &fixture, "mode");
    finish(&mut host).await;
    assert_eq!(host.state.pending_files.batch_id(), original);
    assert!(provider.requests.lock().unwrap().is_empty());
    db.update_session_mode(host.session_id, AgentMode::Build)
        .unwrap();
    fork_picker::draw(&mut host, 108, 28);
    enter(&mut host).await;
    assert!(host.active_job.is_some());
    finish(&mut host).await;
    assert_eq!(provider.turn_requests().len(), 1);
    let history = db.load_messages(host.session_id).unwrap();
    assert_eq!(history.len(), 6);
    assert!(
        matches!(history[4].parts.as_slice(), [MessagePart::Text {text}, MessagePart::Document { .. }] if text == DRAFT)
    );
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn the_opened_directory_must_be_the_same_owner_before_and_after_a_turn_is_scheduled() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("received")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let owner = host.pin_workspace_directory().unwrap().identity();
    let batch = stage(&mut host, &fixture);
    enter(&mut host).await;
    assert!(host.active_job.is_some());

    let directory = host.runtime.workspace_root.clone();
    let root = &directory;
    let saved = root.with_file_name("original-project");
    std::fs::rename(root, &saved).unwrap();
    std::fs::create_dir(root).unwrap();
    std::fs::copy(saved.join("opencode.toml"), root.join("opencode.toml")).unwrap();
    let replacement = crate::worktrees::WorkspaceDirectory::open(root).unwrap();
    assert_ne!(owner, replacement.identity());
    assert!(replacement.is_current());
    assert!(host.pin_workspace_directory().is_none());
    drop(replacement);
    finish(&mut host).await;
    enter(&mut host).await;
    assert!(host.active_job.is_none());
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert_eq!(host.state.composer.text(), DRAFT);
    assert!(provider.requests.lock().unwrap().is_empty());

    std::fs::rename(root, root.with_file_name("other-project")).unwrap();
    std::fs::rename(saved, root).unwrap();
    assert_eq!(host.pin_workspace_directory().unwrap().identity(), owner);
    enter(&mut host).await;
    finish(&mut host).await;
    assert_eq!(provider.turn_requests().len(), 1);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    provider.shutdown();
}

#[tokio::test]
async fn an_unregistered_adapter_cannot_receive_the_pending_prompt_even_with_the_same_model() {
    let provider = MockAnthropic::start().await;
    let other = TuiFixture::new(&provider.base_url);
    let replacement = test_host(&other).await;
    for custom in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent("helper", "---\nmode: primary\ntools: read\n---\nReview.");
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        if custom {
            submit_draft(&mut host, "/agent helper").await;
            assert_eq!(host.active_agent.as_deref(), Some("helper"));
        }
        let files = stage(&mut host, &fixture);
        let mut config = host.runner.config().clone();
        assert_eq!(config.model, replacement.runtime.model);
        assert!(!Arc::ptr_eq(
            &config.provider,
            &replacement.runtime.provider
        ));
        config.provider = Arc::clone(&replacement.runtime.provider);
        host.runner = AgentRunner::new(config);
        enter(&mut host).await;
        assert!(host.active_job.is_none() && !host.state.busy);
        assert_eq!(host.state.pending_files.batch_id(), files);
        assert_eq!(host.state.composer.text(), DRAFT);
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap()
                .len(),
            4
        );
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

async fn set_mode(host: &mut Host, mode: AgentMode) {
    let effects = host.state.set_mode(mode);
    assert_eq!(effects, vec![Effect::SetMode(mode)]);
    for effect in effects {
        host.execute_effect(effect).await;
    }
}

async fn select_helper(host: &mut Host) {
    let effects = host.state.switch_agent("helper");
    assert_eq!(effects, vec![Effect::SetAgent(Some("helper".into()))]);
    for effect in effects {
        host.execute_effect(effect).await;
    }
}

fn helper_fixture(provider: &MockAnthropic) -> TuiFixture {
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_project_agent(
        "helper",
        "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nReview.",
    );
    fixture
}

#[tokio::test]
async fn stale_owner_changes_never_repair_a_mode_or_replace_another_agent() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "model",
        "agent",
        "mode",
        "archive",
        "replacement",
        "policy",
        "catalog",
    ] {
        for switching_agent in [true, false] {
            let fixture = helper_fixture(&provider);
            let mut host = test_host(&fixture).await;
            seed(&mut host);
            let files = stage(&mut host, &fixture);
            let db = host.runtime.repository.clone();
            let id = host.session_id;
            change(&host, &fixture, cause);
            let before = db.get_session(id).unwrap().unwrap();
            let previous = db.get_session_agent(id).unwrap();
            if switching_agent {
                select_helper(&mut host).await;
                assert_eq!(host.runner.mode(), AgentMode::Build, "{cause}");
                assert_eq!(host.state.mode, AgentMode::Build);
                assert_eq!(host.runner.config().model.id, "test-model");
            } else {
                set_mode(&mut host, AgentMode::Plan).await;
                assert_eq!(host.runner.mode(), AgentMode::Plan, "{cause}");
                assert_eq!(host.state.mode, AgentMode::Plan);
                assert!(host.runner.is_cancelled(), "{cause}");
            }
            assert_eq!(host.active_agent, None);
            assert_eq!(host.state.active_agent, None);
            assert_eq!(host.state.pending_files.batch_id(), files);
            assert_eq!(host.state.composer.text(), DRAFT);
            assert_eq!(db.get_session(id).unwrap().unwrap(), before);
            assert_eq!(db.get_session_agent(id).unwrap(), previous);
            assert_eq!(db.load_messages(id).unwrap().len(), 4);
        }
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_failed_promotion_keeps_the_live_chat_read_only_and_blocks_the_command() {
    let provider = MockAnthropic::start().await;
    let fixture = helper_fixture(&provider);
    let mut host = test_host(&fixture).await;
    set_mode(&mut host, AgentMode::Plan).await;
    let db = host.runtime.repository.clone();
    let id = host.session_id;
    let before = db.get_session(id).unwrap().unwrap();
    assert_eq!(before.mode, AgentMode::Plan);
    let command = host
        .runtime
        .runner_for_command(&before, Some("helper"), None)
        .unwrap();
    host.turn_runner = Some(command.clone());
    host.active_job = Some(7);
    host.state.busy = true;
    change(&host, &fixture, "agent");
    set_mode(&mut host, AgentMode::Build).await;
    assert_eq!(host.state.mode, AgentMode::Plan);
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(command.mode(), AgentMode::Plan);
    assert!(host.runner.is_cancelled() && command.is_cancelled());
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("other"));
    assert_eq!(db.get_session(id).unwrap().unwrap(), before);
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_committed_mode_change_updates_each_live_runner_but_writes_only_once() {
    let provider = MockAnthropic::start().await;
    let fixture = helper_fixture(&provider);
    let mut host = test_host(&fixture).await;
    let db = host.runtime.repository.clone();
    let before = db.get_session(host.session_id).unwrap().unwrap();
    let command = host
        .runtime
        .runner_for_command(&before, Some("helper"), None)
        .unwrap();
    assert_eq!(command.config().model.id, "test-cheap");
    host.turn_runner = Some(command.clone());
    host.active_job = Some(1);
    host.state.busy = true;
    let conn = rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths)).unwrap();
    conn.execute_batch(
        "CREATE TABLE mode_events(mode TEXT NOT NULL);
         CREATE TRIGGER mode_changes AFTER UPDATE OF mode ON sessions BEGIN
            INSERT INTO mode_events VALUES(NEW.mode);
         END;",
    )
    .unwrap();
    let writes = || {
        conn.query_row("SELECT COUNT(*) FROM mode_events", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    set_mode(&mut host, AgentMode::Plan).await;
    assert_eq!(writes(), 1);
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(command.mode(), AgentMode::Plan);
    assert_eq!(
        db.get_session(before.id).unwrap().unwrap().mode,
        AgentMode::Plan
    );
    set_mode(&mut host, AgentMode::Build).await;
    assert_eq!(writes(), 2);
    assert_eq!(host.runner.mode(), AgentMode::Build);
    assert_eq!(command.mode(), AgentMode::Plan);
    assert!(!command.is_cancelled());
    let after = db.get_session(before.id).unwrap().unwrap();
    assert_eq!(after.model_id, before.model_id);
    assert_eq!(after.mode, AgentMode::Build);
    assert!(db.get_session_agent(before.id).unwrap().is_none());
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_concurrent_owner_change_during_selection_rolls_back_and_retains_redo() {
    let provider = MockAnthropic::start().await;
    for switching_agent in [true, false] {
        let fixture = helper_fixture(&provider);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let redo = reserve_redo(&mut host).await;
        let files = stage(&mut host, &fixture);
        let db = host.runtime.repository.clone();
        let before = db.get_session(host.session_id).unwrap().unwrap();
        let conn =
            rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths)).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER changed_mode AFTER UPDATE OF mode ON sessions BEGIN
                UPDATE sessions SET created_at=created_at+1 WHERE id=NEW.id;
             END;
             CREATE TRIGGER changed_agent AFTER INSERT ON session_agents BEGIN
                UPDATE sessions SET created_at=created_at+1 WHERE id=NEW.session_id;
             END;",
        )
        .unwrap();
        if switching_agent {
            select_helper(&mut host).await;
            assert_eq!(host.active_agent, None);
            assert_eq!(host.state.active_agent, None);
        } else {
            set_mode(&mut host, AgentMode::Plan).await;
            assert!(host.runner.is_cancelled());
            assert_eq!(host.runner.mode(), AgentMode::Plan);
        }
        assert_eq!(db.get_session(before.id).unwrap().unwrap(), before);
        assert!(db.get_session_agent(before.id).unwrap().is_none());
        assert!(host.turn_redo.is_some());
        assert_eq!(host.state.turn_redo, Some(redo));
        assert_eq!(host.state.pending_files.batch_id(), files);
        assert_eq!(host.state.composer.text(), DRAFT);
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_and_mode_changes_preserve_the_saved_model_across_warned_fallback() {
    let provider = MockAnthropic::start().await;
    let fixture = helper_fixture(&provider);
    let mut host = test_host(&fixture).await;
    let db = host.runtime.repository.clone();
    let id = host.session_id;
    db.update_session_model(id, "missing").unwrap();
    host.load_session(id).await;
    let files = stage(&mut host, &fixture);
    select_helper(&mut host).await;
    assert_eq!(host.active_agent.as_deref(), Some("helper"));
    assert_eq!(host.runner.config().model.id, "test-cheap");
    set_mode(&mut host, AgentMode::Plan).await;
    assert!(!host.runner.is_cancelled());
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("helper"));
    let saved = db.get_session(id).unwrap().unwrap();
    assert_eq!(saved.model_id, "missing");
    assert_eq!(saved.mode, AgentMode::Plan);
    host.switch_agent(None);
    assert_eq!(host.runner.config().model.id, "test-model");
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "missing");
    assert!(db.get_session_agent(id).unwrap().is_none());
    assert_eq!(host.state.pending_files.batch_id(), files);
    assert_eq!(host.state.composer.text(), DRAFT);
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn missing_agent_cleanup_only_clears_the_exact_prepared_selection() {
    let provider = MockAnthropic::start().await;
    for cause in [
        "unchanged",
        "replacement",
        "archive",
        "model",
        "agent",
        "mode",
    ] {
        let fixture = helper_fixture(&provider);
        let mut host = test_host(&fixture).await;
        let db = host.runtime.repository.clone();
        let id = host.session_id;
        db.set_session_agent(id, Some("missing")).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        if cause != "unchanged" {
            change(&host, &fixture, cause);
        }
        let current = db.get_session(id).unwrap().unwrap();
        host.activate_prepared_session(row, &[], SessionModel::Current(Some("missing".into())))
            .await;
        assert_eq!(db.get_session(id).unwrap().unwrap(), current);
        let expected = match cause {
            "unchanged" => None,
            "agent" => Some("other"),
            _ => Some("missing"),
        };
        assert_eq!(
            db.get_session_agent(id).unwrap().as_deref(),
            expected,
            "{cause}"
        );
    }
    assert!(provider.requests.lock().unwrap().is_empty());
    provider.shutdown();
}

const QUEUED_FILE: &str = "  Ω @pair-alpha ";

async fn queue_file(host: &mut Host) {
    host.state.composer.set_text("  Ω @pair");
    host.state
        .insert_workspace_file("pair", 0, 4, "@pair-alpha");
    host_key_plain(host, KeyCode::F(8)).await;
    assert_eq!(host.state.queued().unwrap().front().unwrap(), QUEUED_FILE);
    assert!(!host.state.followups.mergeable(host.session_id, 0));
}

fn check_origin(host: &mut Host) {
    let session = host.session_id;
    assert!(!host.state.followups.running(session));
    assert!(!host.state.followups.mergeable(session, 0));
    let (text, origin) = host.state.followups.take_draft(session, 0).unwrap();
    assert_eq!(text, QUEUED_FILE);
    let mut editor = host.state.composer.clone();
    // The queue keeps indentation. An explicit Enter after restoring
    // the line trims the leading spaces and adjusts the byte range.
    let queued = editor.record_queued(text.clone(), origin.clone());
    assert_eq!(queued.text, QUEUED_FILE);
    assert_eq!(queued.occupied.len(), 1);
    assert_eq!(queued.occupied[0], 5..16);
    editor.restore_queued(&text, origin);
    let submitted = editor.take_submission().unwrap();
    assert_eq!(submitted.text, QUEUED_FILE.trim());
    assert_eq!(submitted.occupied.len(), 1);
    assert_eq!(submitted.occupied[0], 3..14);
    assert_eq!(
        &submitted.text[submitted.occupied[0].clone()],
        "@pair-alpha"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn refused_followup_returns_to_the_front_with_its_own_marks_and_later_rows_intact() {
    let provider = MockAnthropic::start().await;
    for cause in ["hidden", "policy", "cancelled", "write"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        seed(&mut host);
        let id = host.session_id;
        submit_draft(&mut host, "parent").await;
        queue_file(&mut host).await;
        queue_text(&mut host, QUEUED_FILE).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let job = host.active_job.unwrap();
        assert_eq!(host.state.queue_occupancy(), 2);
        assert_eq!(host.state.queued().unwrap().len(), 1);
        assert!(host.state.followups.mergeable(id, 0));
        for text in ["later one", "later two", "later three"] {
            host.state.composer.set_text(text);
            host.state.queue_draft(id, job);
        }
        assert_eq!(host.state.queue_occupancy(), 5);
        assert!(host.state.queue_limit("another").is_some());
        host.state.composer.set_text(DRAFT);
        match cause {
            "cancelled" => host.cancel_turn(),
            "write" => {
                let conn =
                    rusqlite::Connection::open(crate::runtime::database_path(&fixture.paths))
                        .unwrap();
                conn.execute_batch(
                    "CREATE TRIGGER refuse_queued BEFORE INSERT ON messages WHEN NEW.role='user'
                     BEGIN SELECT RAISE(ABORT, 'refused'); END;",
                )
                .unwrap();
            }
            _ => change(&host, &fixture, cause),
        }
        let db = host.runtime.repository.clone();
        let row = db.get_session(id).unwrap().unwrap();
        let history = db.load_messages(id).unwrap();
        finish(&mut host).await;
        assert_eq!(db.get_session(id).unwrap().unwrap(), row);
        assert_eq!(db.load_messages(id).unwrap(), history);
        assert_eq!(host.state.composer.text(), DRAFT);
        assert_eq!(host.state.queue_occupancy(), 5);
        assert_eq!(
            host.state
                .queued()
                .unwrap()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                QUEUED_FILE,
                QUEUED_FILE,
                "later one",
                "later two",
                "later three"
            ],
            "{cause}"
        );
        check_origin(&mut host);
        assert!(host.state.followups.mergeable(id, 0));
        assert!(host.state.queue_limit("now there is room").is_none());
        assert_eq!(host.state.composer.text(), DRAFT);
        assert!(!host.state.followups.running(id));
    }
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 4);
    assert!(requests
        .iter()
        .all(|request| !request.contains("pair-alpha") && !request.contains(DRAFT)));
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_refused_followup_stays_paused_on_the_original_tab_only() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    let first = host.session_id;
    let second = live_turns::new_tab(&mut host).await;
    host.state.composer.set_text("second private draft");
    workspace_shortcut(&mut host, '1').await;
    submit_draft(&mut host, "parent").await;
    queue_file(&mut host).await;
    host.state.composer.set_text("first private draft");
    workspace_shortcut(&mut host, '2').await;
    let peer = host.live_tabs.get_mut(&first).unwrap();
    assert_eq!(next_turn(peer).await.reason, TurnStopReason::Completed);
    assert!(peer.active_job.is_some() && peer.state.queued().is_none());
    assert_eq!(peer.state.queue_occupancy(), 1);
    change(peer, &fixture, "hidden");
    host.poll_live_tabs().await;
    assert_eq!(host.state.tabs.running[&first].queued, 1);
    live_turns::wait_for_tab(&mut host, first, false).await;
    assert_eq!(host.session_id, second);
    assert!(host.state.queued().is_none());
    assert_eq!(host.state.composer.text(), "second private draft");
    assert_eq!(
        host.state.followups.list(first).unwrap().front().unwrap(),
        QUEUED_FILE
    );
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "first private draft");
    assert!(host.active_job.is_none());
    check_origin(&mut host);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn a_saved_queue_head_releases_capacity_before_the_host_observes_completion() {
    use crate::tui::tabs::{Activity, RunState};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    submit_draft(&mut host, "parent").await;
    queue_file(&mut host).await;
    host.state.composer.set_text(DRAFT);
    next_turn(&mut host).await;
    assert!(host.state.queued().is_none());
    assert_eq!(host.state.queue_occupancy(), 1);
    for queued in [5, 5, 5, 4] {
        host.state.tabs.running.insert(
            Uuid::new_v4(),
            Activity {
                state: RunState::Running,
                queued,
            },
        );
    }
    assert!(host.state.queue_limit("new").is_some());
    let event = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(host.active_job.is_some() && host.submitted.is_some());
    assert_eq!(host.state.queue_occupancy(), 0);
    assert!(host.state.queue_limit("new").is_none());
    host.state.tabs.running.clear();
    host.handle_background(event).await;
    assert!(host.state.queued().is_none() && host.active_job.is_none());
    assert_eq!(host.state.composer.text(), DRAFT);
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains(QUEUED_FILE));
    assert!(!requests[1].contains(DRAFT));
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn an_uncommitted_head_does_not_follow_a_replacement_with_the_same_id() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    submit_draft(&mut host, "parent").await;
    queue_file(&mut host).await;
    next_turn(&mut host).await;
    assert_eq!(host.state.queue_occupancy(), 1);
    change(&host, &fixture, "replacement");
    finish(&mut host).await;
    assert!(host.state.queued().is_none());
    assert_eq!(host.state.queue_occupancy(), 0);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn provider_failure_after_queue_commit_never_restores_or_retries_the_saved_head() {
    let provider = MockAnthropic::start_scripted(vec![
        text_sse("accepted"),
        sse(
            "error",
            json!({"type":"error","error":{"type":"invalid_request_error","message":"refused"}}),
        ),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(&mut host);
    submit_draft(&mut host, "parent").await;
    queue_file(&mut host).await;
    queue_text(&mut host, "only this later prompt").await;
    next_turn(&mut host).await;
    assert_eq!(host.state.queue_occupancy(), 2);
    finish(&mut host).await;
    assert_eq!(host.state.last_exit_code, EXIT_ERROR);
    assert_eq!(host.state.queue_occupancy(), 1);
    assert_eq!(host.state.queued().unwrap()[0], "only this later prompt");
    assert!(!host.state.followups.running(host.session_id));
    let history = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    assert_eq!(
        history.iter().filter(|message| message.role == Role::User
            && matches!(message.parts.as_slice(), [MessagePart::Text { text }] if text == QUEUED_FILE)).count(),
        1
    );
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains(QUEUED_FILE));
    assert!(requests
        .iter()
        .all(|request| !request.contains("only this later prompt")));
    provider.shutdown();
}
