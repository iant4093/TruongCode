use super::super::slash_pointer::{click, paint};
use super::*;

fn photo(fixture: &TuiFixture) -> PathBuf {
    let path = fixture.workspace.join("photo.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([120, 75, 55, 255]))
        .save(&path)
        .unwrap();
    path
}

#[tokio::test]
async fn worker_mention_preserves_the_skill_picker_and_a_more_specific_query() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_workspace_file(
        ".opencode/skills/general/SKILL.md",
        "---\ndescription: local skill\ndisable-model-invocation: true\n---\nPRIVATE_SKILL_BODY",
    );
    for index in 0..15 {
        fixture.write_project_agent(
            &format!("review-{index:02}"),
            "---\ndescription: PRIVATE_LABEL\nmode: subagent\n---\nPRIVATE_WORKER_BODY",
        );
    }
    let mut host = test_host(&fixture).await;
    query(&mut host, "ask @review");
    finish(&mut host).await;
    assert_eq!(
        host.state.file_menu.workers.names().len(),
        MAX_COMPLETION_ITEMS
    );
    assert!(!host
        .state
        .file_menu
        .workers
        .names()
        .iter()
        .any(|name| name == "review-14"));
    type_query(&mut host, "-14").await;
    finish(&mut host).await;
    assert_eq!(host.state.file_menu.workers.names(), ["review-14"]);
    assert!(draw(&mut host, 98, 22).contains("worker  @review-14"));
    let mut old = press_key(&mut host.state, KeyCode::Tab);
    assert_eq!(old.len(), 1);
    query(&mut host, "ask @gen");
    finish(&mut host).await;
    let screen = draw(&mut host, 100, 26);
    assert!(screen.contains("worker  @general") && screen.contains("F5 skills"));
    host.execute_effect(old.pop().unwrap()).await;
    assert_eq!(host.state.composer.text(), "ask @gen");
    key(&mut host, KeyCode::F(5)).await;
    let skills = draw(&mut host, 100, 26);
    assert!(matches!(&host.state.overlay, Overlay::Skills{query,..} if query == "gen"));
    assert!(skills.contains("@general") && !skills.contains("PRIVATE_"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "ask @general ");
    assert!(host
        .state
        .composer
        .take_submission()
        .unwrap()
        .occupied
        .is_empty());
    assert!(host.active_job.is_none());
}

#[tokio::test]
async fn worker_mentions_protect_only_selected_skill_collisions_on_direct_and_queued_turns() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for id in ["general", "manual"] {
        fixture.write_workspace_file(
            &format!(".opencode/skills/{id}/SKILL.md"),
            "---\ndescription: Check formatting\ndisable-model-invocation: true\n---\nPRIVATE_SKILL_BODY"
        );
    }
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "worker collisions".into());
    for queued in [false, true] {
        if queued {
            prepare_queue_job(&mut host);
        }
        query(&mut host, "東京 🦊 @gen");
        finish(&mut host).await;
        assert!(draw(&mut host, 98, 24).contains("▸ worker  @general"));
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "東京 🦊 @general ");
        host.state.composer.backspace();
        host.state.composer.insert_str(", check @manual.");
        if queued {
            host_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
            assert_eq!(
                host.state.queued().unwrap().front().unwrap(),
                "東京 🦊 @general, check @manual."
            );
            assert_eq!(provider.turn_requests().len(), 1);
            let done = synthetic_turn(&host, TurnStopReason::Completed);
            host.handle_background(done).await;
        } else {
            key(&mut host, KeyCode::Enter).await;
        }
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    }
    // Recalling the selected token keeps its origin. A new occurrence,
    // even in this same draft, is regular typed text.
    assert!(host.state.composer.history_prev());
    host.state.composer.insert_str(" ask @general!");
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let exact = "東京 🦊 @general, check @manual.";
    host.state.composer.set_text(exact);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 4);
    for (body, picked) in requests.iter().zip([true, true, true, false]) {
        let request = request_json(body);
        let tool = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "subagent")
            .unwrap();
        assert_eq!(
            tool["description"]
                .as_str()
                .unwrap()
                .contains("Worker references in the initial prompt: @general."),
            picked
        );
    }
    for (body, ids) in
        requests
            .iter()
            .zip(["manual", "manual", "manual, general", "general, manual"])
    {
        assert!(!body.contains("PRIVATE_SKILL_BODY"));
        let request = request_json(body);
        let description = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "skill")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(
            description.ends_with(&format!("\nThe current user message mentions {ids}.")),
            "{description}"
        );
    }
    let users = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .into_iter()
        .filter(|m| m.role == Role::User)
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 4);
    for (user, expected) in users.iter().zip([
        exact,
        exact,
        "東京 🦊 @general, check @manual. ask @general!",
        exact,
    ]) {
        assert_eq!(user.parts, [MessagePart::text(expected)]);
    }
    assert!(host.runner.active_worker_launches().is_empty());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn worker_mention_refuses_an_unmarked_overflow_and_allows_recovery() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    for _ in 0..64 {
        let start = host.state.composer.cursor();
        host.state.composer.insert_str("@f");
        host.state.insert_workspace_file("f", 0, start, "@file");
    }
    type_query(&mut host, "@gen").await;
    finish(&mut host).await;
    let before = host.state.composer.text();
    assert!(draw(&mut host, 112, 32).contains("worker  @general"));
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), before);
    let submission = host.state.composer.clone().take_submission().unwrap();
    assert_eq!(submission.occupied.len(), 64);
    assert!(submission.text.ends_with("@file @gen"));
    host.state.composer.replace_token(0, 6, "");
    host.state.composer.end();
    host.state.refresh_completion_overlay();
    host.sync_file_search();
    finish(&mut host).await;
    assert!(draw(&mut host, 112, 32).contains("worker  @general"));
    key(&mut host, KeyCode::Enter).await;
    let submission = host.state.composer.take_submission().unwrap();
    assert_eq!(submission.occupied.len(), 64);
    assert_eq!(
        &submission.text[submission.occupied[63].clone()],
        "@general"
    );
    assert!(host.active_job.is_none());
}

#[tokio::test]
async fn worker_mentions_keep_a_staged_photo_and_do_not_impersonate_paths_or_skills() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for file in ["general", "worker  @general"] {
        fixture.write_workspace_file(file, "PRIVATE_FILE_PAYLOAD");
    }
    let path = photo(&fixture);
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.view.file_context = true;
        host.state.mini_replay = mini.then_some(8);
        host.state.pending_files.append(&path).unwrap();
        let original = host.state.pending_files.batch_id();
        type_query(&mut host, "ask @gen").await;
        finish(&mut host).await;
        assert_eq!(selected_path(&host), "general");
        let frame = paint(&mut host, 100, 30);
        let rows = (0..frame.area.height)
            .map(|y| {
                (0..frame.area.width)
                    .map(|x| frame[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        assert!(rows.iter().any(|row| row.contains("▸ file    general")));
        assert!(rows
            .iter()
            .any(|row| row.contains("file    worker  @general")));
        assert!(rows.iter().all(|row| !row.contains("PRIVATE_FILE_PAYLOAD")));
        let y = rows
            .iter()
            .position(|row| row.contains("worker  @general") && !row.contains("file    "))
            .unwrap();
        let x = rows[y].find("@general").unwrap();
        click(&mut host, (x as u16, y as u16)).await;
        assert_eq!(host.state.selected_worker(), Some((2, "general")));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "ask @gen");
        paint(&mut host, 100, 30);
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "ask @general ");
        assert!(host.state.context_hint().is_none());
        assert_eq!(host.state.pending_files.batch_id(), original);
        assert_eq!(host.state.pending_files.iter().len(), 1);
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
        type_query(&mut host, "and @gen").await;
        finish(&mut host).await;
        paint(&mut host, 100, 30);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "ask @general and general ");
        assert!(host
            .state
            .context_hint()
            .is_some_and(|s| s.contains("Path only · general")));
        assert_eq!(host.state.pending_files.batch_id(), original);
        let submitted = host.state.composer.clone().take_submission().unwrap();
        assert_eq!(submitted.workers.len(), 1);
        assert_eq!(submitted.workers[0], 4..12);
        assert_eq!(&submitted.text[submitted.workers[0].clone()], "@general");
    }
}

#[tokio::test]
async fn worker_mention_stale_target_clipped_name_and_unreviewed_keys_cannot_replace_the_draft() {
    let fixture = roster();
    let photo = photo(&fixture);
    let mut host = test_host(&fixture).await;
    // At the minimum popup width @general just fits. A longer
    // configured name must be reviewed on a wider screen.
    query(&mut host, "ask @staff-ch");
    finish(&mut host).await;
    let narrow = draw(&mut host, 24, 21);
    assert!(
        narrow.contains("worker  widen")
            && !narrow.contains("@general")
            && !narrow.contains("@staff-check"),
        "{narrow}"
    );
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "ask @staff-ch");
    assert!(draw(&mut host, 90, 23).contains("worker  @staff-check"));
    query(&mut host, "ask @gen");
    finish(&mut host).await;
    assert!(draw(&mut host, 24, 21).contains("▸ worker  @general"));
    assert_eq!(host.state.composer.text(), "ask @gen");
    assert!(draw(&mut host, 90, 23).contains("worker  @general"));
    for (mods, kind) in [
        (KeyModifiers::CONTROL, KeyEventKind::Press),
        (KeyModifiers::NONE, KeyEventKind::Repeat),
    ] {
        let event = KeyEvent::new_with_kind(KeyCode::Tab, mods, kind);
        host.handle_terminal_event(Event::Key(event)).await;
        assert_eq!(host.state.composer.text(), "ask @gen");
    }
    for mutation in [
        "new-draft",
        "resize",
        "blur",
        "cursor",
        "photo",
        "mode",
        "model",
        "job",
        "agent",
        "role",
        "permission",
        "session",
        "archived",
    ] {
        let mut host = test_host(&fixture).await;
        query(&mut host, "ask @gen");
        finish(&mut host).await;
        assert!(draw(&mut host, 90, 23).contains("worker  @general"));
        let mut effects = press_key(&mut host.state, KeyCode::Enter);
        assert!(
            matches!(effects.as_slice(), [Effect::ChooseWorkspaceFile(_)]),
            "{mutation}"
        );
        match mutation {
            "new-draft" => host.state.composer.set_text("ask @gen"),
            "resize" => {
                host.handle_terminal_event(Event::Resize(24, 21)).await;
            }
            "cursor" => host.state.composer.move_left(),
            "photo" => {
                host.state.pending_files.append(&photo).unwrap();
            }
            "mode" => host.runner.set_mode(AgentMode::Plan),
            "model" => {
                host.runtime
                    .repository
                    .update_session_model(host.session_id, "test-cheap")
                    .unwrap();
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "job" => host.state.busy = true,
            "agent" => host.active_agent = Some("unknown".into()),
            "role" => {
                // An agent tool allowlist can change without a model change.
                let owner = host
                    .runtime
                    .repository
                    .get_session(host.session_id)
                    .unwrap()
                    .unwrap();
                host.runner = host.runtime.runner_for_agent(&owner, Some("staff-main"));
                assert_eq!(host.runner.config().model.id, host.state.displayed_model());
                assert!(!host.runner.can_mention_worker("general"));
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "readme".into(),
                description: None,
            }),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "archived" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
            }
            _ => unreachable!(),
        }
        host.execute_effect(effects.pop().unwrap()).await;
        assert_eq!(host.state.composer.text(), "ask @gen", "{mutation}");
        assert!(host.state.composer.history().is_empty() && host.active_job.is_none());
    }
}

fn roster() -> TuiFixture {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_global_config("[permissions]\nsubagent = { \"staff-blocked:*\" = \"deny\" }\n");
    for (name, options) in [
        ("staff-all", "mode: all\ntools: read"),
        ("staff-blocked", "mode: subagent\ntools: read"),
        ("staff-write", "mode: subagent\ntools: edit"),
        ("staff-check", "mode: subagent\ntools: read"),
        ("staff-hidden", "mode: subagent\nhidden: true"),
        ("staff-main", "mode: primary\ntools: read"),
    ] {
        fixture.write_project_agent(
            name,
            &format!("---\ndescription: PRIVATE_LABEL\n{options}\n---\nPRIVATE_WORKER_PROMPT"),
        );
    }
    fixture
}

#[tokio::test]
async fn worker_mentions_require_the_actual_registered_role_and_active_primary_policy() {
    let fixture = roster();
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        let mut host = test_host(&fixture).await;
        host.state.mode = mode;
        host.execute_effect(Effect::SetMode(mode)).await;
        query(&mut host, "ask @staff");
        finish(&mut host).await;
        let screen = draw(&mut host, 112, 32);
        for name in ["staff-main", "staff-hidden", "staff-blocked", "PRIVATE_"] {
            assert!(!screen.contains(name), "{name}\n{screen}");
        }
        for name in ["staff-all", "staff-check"] {
            assert_eq!(
                screen.contains(&format!("worker  @{name}")),
                mode != AgentMode::Explore,
                "{screen}"
            );
        }
        assert_eq!(
            screen.contains("worker  @staff-write"),
            mode == AgentMode::Build,
            "{screen}"
        );
        for (prefix, role, eligible) in [
            ("@gen", "general", mode == AgentMode::Build),
            ("@exp", "explore", mode != AgentMode::Explore),
        ] {
            query(&mut host, prefix);
            finish(&mut host).await;
            let screen = draw(&mut host, 98, 27);
            assert_eq!(
                screen.contains(&format!("worker  @{role}")),
                eligible,
                "{screen}"
            );
        }
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    }
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/agent staff-main").await;
    assert_eq!(host.active_agent.as_deref(), Some("staff-main"));
    assert!(!host.runner.config().custom_subagents.is_empty());
    query(&mut host, "ask @staff");
    finish(&mut host).await;
    assert!(host.state.file_menu.workers.names().is_empty());
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
}

#[tokio::test]
async fn worker_mentions_never_promote_commands_paste_or_unmarked_input() {
    let fixture = roster();
    let mut host = test_host(&fixture).await;
    for text in [
        "/context file @gen",
        "/context dir @gen",
        "/cd @gen",
        "! echo @gen",
        "@gen#3",
    ] {
        host.state.composer.set_text(text);
        host.state.refresh_completion_overlay();
        host.sync_file_search();
        finish(&mut host).await;
        assert!(host.state.file_menu.workers.names().is_empty(), "{text}");
    }
    for pasted in [true, false] {
        host.state.close_overlay();
        host.state.composer.clear();
        if pasted {
            host.handle_terminal_event(Event::Paste("ask @general".to_owned()))
                .await;
            finish(&mut host).await;
            assert!(host.state.file_menu.workers.names().is_empty());
        } else {
            type_query(&mut host, "ask @general").await;
            finish(&mut host).await;
            assert!(draw(&mut host, 90, 22).contains("worker  @general"));
        }
        host.state.close_overlay();
        assert_eq!(host.state.composer.text(), "ask @general");
        assert!(host
            .state
            .composer
            .clone()
            .take_submission()
            .unwrap()
            .occupied
            .is_empty());
        host.state.composer.backspace();
        assert_eq!(host.state.composer.text(), "ask @genera");
    }
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
}

#[tokio::test]
async fn worker_mention_selects_a_visible_name_and_preserves_the_original_text_in_both_layouts() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        type_query(&mut host, "ask @gen").await;
        finish(&mut host).await;
        assert!(paths(&host).is_empty());
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "ask @gen");
        let screen = draw(&mut host, 60, 20);
        assert!(
            screen.contains("@general") && screen.contains("worker"),
            "{screen}"
        );
        key(&mut host, if mini { KeyCode::Enter } else { KeyCode::Tab }).await;
        assert_eq!(host.state.composer.text(), "ask @general ");
        assert!(host.state.overlay.is_none());
        assert!(host.state.composer.history().is_empty());
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        key(&mut host, KeyCode::Left).await;
        assert!(host.state.overlay.is_none() && host.file_index.active().is_none());
        key(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.composer.cursor(), 4);
        key(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.composer.text(), "ask  ");
        host.state.composer.undo_edit(false);
        let restored = host.state.composer.clone().take_submission().unwrap();
        assert_eq!(restored.text, "ask @general");
        assert_eq!(restored.occupied.len(), 1);
        assert_eq!(restored.occupied[0], 4..12);
        host.state.composer.undo_edit(true);
        assert_eq!(host.state.composer.text(), "ask  ");
    }
}
