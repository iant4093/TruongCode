use super::*;
use crate::app::{EffortTarget, PairedAction, PAIRED_ACTION_CHANGED, PAIRED_PROMPT_CHANGED};

fn target(snapshot: &WorkspaceSnapshot) -> EffortTarget {
    EffortTarget {
        session_id: snapshot.session.as_ref().map(|chat| chat.id),
        workspace: snapshot.workspace_path.clone(),
        agent: snapshot.agent.clone(),
        model: snapshot.model_id.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_target_first_and_followup_prompts_have_unambiguous_native_receipts() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("first response")),
        ScriptedTurn::new(text_turn("second response")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let draft = app.begin_new_thread().await.unwrap();
    assert!(draft.session.is_none());
    for blocked in [
        "/secret PRIVATE=must-stay-local",
        "  /Connect=must-stay-local",
        "bad\0",
        "please repeat desktop-test-key",
    ] {
        let reason = app
            .send_paired_prompt(blocked.into(), target(&draft), draft.mode)
            .await
            .unwrap_err();
        assert!(!reason.contains("must-stay-local"));
    }
    assert!(sink.events().is_empty());
    assert_eq!(provider.request_count(), 0);
    let accepted = app
        .send_paired_prompt("first message".into(), target(&draft), draft.mode)
        .await
        .unwrap();
    assert_eq!(
        accepted.created_workspace.as_ref(),
        Some(&draft.workspace_path)
    );
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(view.session.as_ref().unwrap().id, accepted.session_id);
    assert_eq!(
        accepted.created_session_at,
        Some(view.session.as_ref().unwrap().created_at)
    );
    assert_eq!(app.list_sessions().await.unwrap().len(), 1);
    assert_eq!(
        app.send_paired_prompt("stale draft".into(), target(&draft), draft.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    let start = sink.events().len();
    let next = app
        .send_paired_prompt("second message".into(), target(&view), view.mode)
        .await
        .unwrap();
    assert_eq!(next.session_id, accepted.session_id);
    assert_eq!(next.created_workspace, None);
    assert_eq!(next.created_session_at, None);
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    wait_for_turn_finished_from(&sink, accepted.session_id, start, EVENT_TIMEOUT).await;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("first message"));
    assert!(requests[1].contains("second message"));
    assert!(requests.iter().all(|body| !body.contains("stale draft")));
    let events = sink.events();
    let receipts: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            AgentEvent::ExternalPrompt {
                session_id,
                workspace_path,
                message_id,
                text,
            } => {
                assert_eq!(*session_id, accepted.session_id);
                assert_eq!(workspace_path, &view.workspace_path);
                Some((index, *message_id, text.as_str()))
            }
            _ => None,
        })
        .collect();
    let saved = opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture))
        .unwrap()
        .load_messages(accepted.session_id)
        .unwrap();
    let users: Vec<_> = saved
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.id)
        .collect();
    let deltas: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, e)| {
            matches!(e,AgentEvent::TextDelta{session_id,..} if *session_id==accepted.session_id)
                .then_some(index)
        })
        .collect();
    assert_eq!(receipts.len(), 2);
    assert_eq!(users.len(), 2);
    // Each text_turn fixture emits exactly two consecutive SSE deltas.
    assert_eq!(deltas.len(), 4);
    for (pair, answer) in deltas
        .chunks_exact(2)
        .zip(["first response", "second response"])
    {
        let mut text = String::new();
        for index in pair {
            let AgentEvent::TextDelta { delta, .. } = &events[*index] else {
                unreachable!()
            };
            text.push_str(delta);
        }
        assert_eq!(text, answer);
    }
    assert_eq!((receipts[0].1, receipts[0].2), (users[0], "first message"));
    assert_eq!((receipts[1].1, receipts[1].2), (users[1], "second message"));
    assert!(receipts[0].0 < deltas[0] && deltas[1] < receipts[1].0 && receipts[1].0 < deltas[2]);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_target_rejects_switched_workspaces_chats_modes_agents_models_and_workers() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let draft = app.begin_new_thread().await.unwrap();
    let other = fixture.add_workspace("other");
    app.open_workspace(&other.to_string_lossy()).await.unwrap();
    let other_draft = app.begin_new_thread().await.unwrap();
    assert_eq!(
        app.send_paired_prompt("wrong project".into(), target(&draft), draft.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    assert!(app.list_sessions().await.unwrap().is_empty());
    app.open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .unwrap();
    let first = app.new_session().await.unwrap().session.id;
    let saved = app.bootstrap().await.unwrap();
    let second = app.new_session().await.unwrap().session.id;
    let now = app.bootstrap().await.unwrap();
    for (owner, mode) in [
        (target(&other_draft), now.mode),
        (target(&saved), now.mode),
        (target(&now), AgentMode::Plan),
        (
            EffortTarget {
                agent: "other".into(),
                ..target(&now)
            },
            now.mode,
        ),
        (
            EffortTarget {
                model: "stale".into(),
                ..target(&now)
            },
            now.mode,
        ),
    ] {
        assert_eq!(
            app.send_paired_prompt("private".into(), owner, mode)
                .await
                .unwrap_err(),
            PAIRED_PROMPT_CHANGED
        );
    }
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, second);
    let child = create_history_child(
        &fixture,
        &workspace_key(&fixture.workspace),
        "Review",
        first,
    );
    app.load_session(&child.to_string()).await.unwrap();
    let worker = app.bootstrap().await.unwrap();
    assert_eq!(
        app.send_paired_prompt("no worker".into(), target(&worker), worker.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    assert!(app.running_turns_debug().await.is_empty());
    assert!(non_title_requests(&provider).is_empty());
    assert!(app.bootstrap().await.unwrap().messages.is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_target_rechecks_the_effective_primary_model_after_building_the_runtime() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let set_model = |model: &str| {
        write_custom_agent(
            &fixture,
            "critic",
            &format!("---\ndescription: Review\nmode: primary\nmodel: {model}\n---\nReview.\n"),
        )
    };
    set_model(CHEAP_MODEL);
    let (app, _) = start_runtime(&fixture).await;
    let draft = app.set_agent("critic").await.unwrap();
    assert!(draft.session.is_none());
    assert_eq!(draft.model_id, CHEAP_MODEL);
    set_model(TEST_MODEL);
    assert_eq!(
        app.send_paired_prompt("must not arrive".into(), target(&draft), draft.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    let after = app.bootstrap().await.unwrap();
    assert!(!after.busy && after.session.is_none());
    assert!(app.list_sessions().await.unwrap().is_empty());
    assert!(non_title_requests(&provider).is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_target_rejects_stale_saved_agents_without_clearing_them() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let definition = "---\ndescription: Review\nmode: primary\n---\nReview.\n";
    write_custom_agent(&fixture, "critic", definition);
    let (app, _) = start_runtime(&fixture).await;
    let chat = app.new_session().await.unwrap().session.id;
    let view = app.set_agent("critic").await.unwrap();
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    std::fs::remove_file(fixture.workspace.join(".opencode/agents/critic.md")).unwrap();
    assert_eq!(
        app.send_paired_prompt("stale definition".into(), target(&view), view.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    assert_eq!(
        repo.get_session_agent(chat).unwrap().as_deref(),
        Some("critic")
    );
    write_custom_agent(&fixture, "critic", definition);
    repo.set_session_agent(chat, None).unwrap();
    assert_eq!(
        app.send_paired_prompt("stale picker".into(), target(&view), view.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    assert_eq!(repo.get_session_agent(chat).unwrap(), None);
    assert!(app.running_turns_debug().await.is_empty());
    assert!(non_title_requests(&provider).is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

async fn action(app: &AppRuntime) -> PairedAction {
    let (view, turn) = app.snapshot_with_turn().await.unwrap();
    let wire = crate::remote::RemoteBackend::snapshot(app).await.unwrap();
    assert_eq!(wire["active_turn_id"], json!(turn));
    assert!(serde_json::to_value(&view)
        .unwrap()
        .get("active_turn_id")
        .is_none());
    PairedAction {
        chat: target(&view),
        mode: view.mode,
        turn,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_actions_stop_and_plan_belong_to_exactly_one_turn() {
    let (first, release) = ScriptedTurn::gated(text_turn("first done"));
    let (second, held) = ScriptedTurn::gated(text_turn("must be cancelled"));
    let provider = MockProvider::start(vec![first, second]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let id = app.send_prompt("first").await.unwrap().session_id;
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let before = action(&app).await;
    assert!(before.turn.is_some() && before.turn != Some(id));
    assert_eq!(
        app.switch_paired_mode(AgentMode::Plan, &before)
            .await
            .unwrap(),
        AgentMode::Plan
    );
    let reviewing = action(&app).await;
    assert_eq!(reviewing.turn, before.turn);
    assert_eq!(reviewing.mode, AgentMode::Plan);
    assert_eq!(
        app.cancel_displayed_turn(Some(&before)).await.unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert!(app
        .switch_paired_mode(AgentMode::Build, &reviewing)
        .await
        .unwrap_err()
        .contains("Finish the running turn"));
    release.send(()).unwrap();
    let done = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&done.messages), "first done");
    assert_eq!(done.mode, AgentMode::Plan);
    let idle = action(&app).await;
    assert_eq!(idle.turn, None);
    assert_eq!(
        app.cancel_displayed_turn(Some(&idle)).await.unwrap_err(),
        PAIRED_ACTION_CHANGED
    );

    app.send_prompt("second").await.unwrap();
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    let now = action(&app).await;
    assert_eq!(now.chat, reviewing.chat);
    assert_eq!(now.mode, reviewing.mode);
    assert_ne!(now.turn, reviewing.turn);
    assert_eq!(
        app.cancel_displayed_turn(Some(&reviewing))
            .await
            .unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert_eq!(
        app.switch_paired_mode(AgentMode::Build, &idle)
            .await
            .unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert_eq!(action(&app).await, now);
    assert!(app.cancel_displayed_turn(Some(&now)).await.unwrap());
    wait_for_event(
        &sink,
        |event| {
            matches!(event, AgentEvent::TurnFinished {
        reason: TurnStopReason::Cancelled, session_id, ..
    } if *session_id == id)
        },
        EVENT_TIMEOUT,
    )
    .await
    .unwrap();
    drop(held);
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let current = action(&app).await;
    assert_eq!(
        app.switch_paired_mode(AgentMode::Build, &current)
            .await
            .unwrap(),
        AgentMode::Build
    );
    assert_eq!(app.bootstrap().await.unwrap().mode, AgentMode::Build);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_actions_do_not_cancel_a_hidden_or_replacement_chat() {
    let (first, release) = ScriptedTurn::gated(text_turn("still alive"));
    let (second, held) = ScriptedTurn::gated(text_turn("stopped"));
    let provider = MockProvider::start(vec![first, second]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let a = app.new_session().await.unwrap().session.id;
    let b = app.new_session().await.unwrap().session.id;
    app.load_session(&a.to_string()).await.unwrap();
    app.send_prompt("background").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let hidden = action(&app).await;
    app.load_session(&b.to_string()).await.unwrap();
    app.send_prompt("displayed").await.unwrap();
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    let displayed = action(&app).await;
    assert_ne!(hidden.turn, displayed.turn);
    for stale in [
        hidden.clone(),
        PairedAction {
            turn: displayed.turn,
            ..hidden
        },
    ] {
        assert_eq!(
            app.cancel_displayed_turn(Some(&stale)).await.unwrap_err(),
            PAIRED_ACTION_CHANGED
        );
        assert_eq!(
            app.switch_paired_mode(AgentMode::Plan, &stale)
                .await
                .unwrap_err(),
            PAIRED_ACTION_CHANGED
        );
    }
    assert_eq!(action(&app).await, displayed);
    assert!(app.cancel_displayed_turn(Some(&displayed)).await.unwrap());
    assert!(matches!(
        wait_for_turn_finished(&sink, b, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    drop(held);
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, a, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(view.session.unwrap().id, b);
    assert_eq!(
        assistant_prose(&app.load_session(&a.to_string()).await.unwrap().messages),
        "still alive"
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_actions_enable_editing_only_in_the_displayed_primary_project() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    app.begin_new_thread().await.unwrap();
    app.switch_mode(AgentMode::Plan).await.unwrap();
    let old = action(&app).await;
    let other = fixture.add_workspace("next");
    app.open_workspace(&other.to_string_lossy()).await.unwrap();
    app.begin_new_thread().await.unwrap();
    app.switch_mode(AgentMode::Plan).await.unwrap();
    let current = action(&app).await;
    assert_eq!(
        app.switch_paired_mode(AgentMode::Build, &old)
            .await
            .unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert_eq!(action(&app).await, current);
    assert_eq!(
        app.switch_paired_mode(AgentMode::Build, &current)
            .await
            .unwrap(),
        AgentMode::Build
    );
    assert!(app.list_sessions().await.unwrap().is_empty());
    let id = app.new_session().await.unwrap().session.id;
    let child = create_history_child(&fixture, &workspace_key(&other), "Review", id);
    app.load_session(&child.to_string()).await.unwrap();
    let worker = action(&app).await;
    assert_eq!(worker.turn, None);
    assert_eq!(
        app.switch_paired_mode(AgentMode::Build, &worker)
            .await
            .unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_new_is_bound_to_the_reviewed_project_and_never_starts_from_a_worker() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let old = action(&app).await;
    let other = fixture.add_workspace("next");
    app.open_workspace(&other.to_string_lossy()).await.unwrap();
    app.begin_new_thread().await.unwrap();
    let fresh = action(&app).await;
    assert_eq!(
        app.new_session_checked(Some(&old)).await.unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert!(app.list_sessions().await.unwrap().is_empty());
    let id = crate::remote::RemoteBackend::new_session(app.as_ref(), fresh.clone())
        .await
        .unwrap();
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, id);
    assert_eq!(
        app.new_session_checked(Some(&fresh)).await.unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    let parent = action(&app).await;
    let child = create_history_child(&fixture, &workspace_key(&other), "Review", id);
    app.load_session(&child.to_string()).await.unwrap();
    let worker = action(&app).await;
    let before = app.list_sessions().await.unwrap();
    for stale in [worker, parent] {
        assert_eq!(
            app.new_session_checked(Some(&stale)).await.unwrap_err(),
            PAIRED_ACTION_CHANGED
        );
    }
    let expected = crate::app::TitleTarget {
        created_at: None,
        session_id: child,
        workspace: workspace_key(&other),
        title: "Review".into(),
    };
    let refused =
        crate::remote::RemoteBackend::rename_session(app.as_ref(), "replacement".into(), expected)
            .await
            .unwrap_err();
    assert!(refused.contains("view-only"));
    assert_eq!(app.list_sessions().await.unwrap(), before);
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_rename_preserves_a_newer_persisted_title_and_refreshes_it_on_the_phone() {
    use crate::remote::RemoteBackend;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let original = app.new_session().await.unwrap().session;
    let reviewed = |title: &str| crate::app::TitleTarget {
        created_at: None,
        session_id: original.id,
        workspace: workspace_key(&fixture.workspace),
        title: title.into(),
    };
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    // A detached title update can land before the next desktop snapshot.
    repo.update_session_title(original.id, "Generated").unwrap();
    let stale =
        RemoteBackend::rename_session(app.as_ref(), "overwrite".into(), reviewed(&original.title))
            .await;
    assert!(stale.unwrap_err().contains("chat changed"));
    let view = RemoteBackend::snapshot(app.as_ref()).await.unwrap();
    assert_eq!(view["session"]["title"], "Generated");
    RemoteBackend::rename_session(app.as_ref(), "Manually saved".into(), reviewed("Generated"))
        .await
        .unwrap();
    let next = app.new_session().await.unwrap().session;
    assert!(RemoteBackend::rename_session(
        app.as_ref(),
        "wrong chat".into(),
        reviewed("Manually saved")
    )
    .await
    .is_err());
    assert_eq!(
        repo.get_session(original.id).unwrap().unwrap().title,
        "Manually saved"
    );
    assert_eq!(
        repo.get_session(next.id).unwrap().unwrap().title,
        next.title
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_new_can_leave_a_reviewed_turn_running_while_rename_requires_idle() {
    use crate::remote::RemoteBackend;
    let (turn, release) = ScriptedTurn::gated(text_turn("still working"));
    let provider = MockProvider::start(vec![turn]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let original = app.new_session().await.unwrap().session;
    let before = action(&app).await;
    app.send_prompt("a task").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let running = action(&app).await;
    let reviewed = crate::app::TitleTarget {
        created_at: None,
        session_id: original.id,
        workspace: running.chat.workspace.clone(),
        title: original.title,
    };
    assert_eq!(
        RemoteBackend::new_session(app.as_ref(), before)
            .await
            .unwrap_err(),
        PAIRED_ACTION_CHANGED
    );
    assert!(
        RemoteBackend::rename_session(app.as_ref(), "late".into(), reviewed)
            .await
            .unwrap_err()
            .contains("Finish the running turn")
    );
    let next = RemoteBackend::new_session(app.as_ref(), running)
        .await
        .unwrap();
    assert_ne!(next, original.id);
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, original.id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let displayed = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(displayed.session.unwrap().id, next);
    assert!(displayed.messages.is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_title_requests_and_renames_reject_archived_or_rerouted_chats() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("A private reply."))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let row = app.new_session().await.unwrap().session;
    let title = "Reviewed session";
    let workspace = app.rename_session(title).await.unwrap().workspace_path;
    let sent = app.send_prompt("An initial private prompt").await.unwrap();
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let reviewed = || crate::app::TitleTarget {
        created_at: Some(row.created_at),
        session_id: row.id,
        workspace: workspace.clone(),
        title: title.to_owned(),
    };
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    let before = provider.request_count();
    for reason in ["archived", "agent", "model", "mode"] {
        match reason {
            "archived" => repo.set_session_archived(row.id, true).unwrap(),
            "agent" => {
                repo.set_session_agent(row.id, Some("replacement")).unwrap();
            }
            "model" => {
                repo.update_session_model(row.id, "different-model")
                    .unwrap();
            }
            _ => {
                repo.update_session_mode(row.id, AgentMode::Plan).unwrap();
            }
        }
        let failure = app.generate_title(reviewed()).await.unwrap_err();
        assert!(failure.contains("chat changed"), "{reason}: {failure}");
        assert_eq!(provider.request_count(), before);
        for candidate in [title, "New title"] {
            let failure = app
                .rename_checked(candidate, Some(reviewed()))
                .await
                .unwrap_err();
            assert!(failure.contains("chat changed"), "{reason}: {failure}");
        }
        assert_eq!(repo.get_session(row.id).unwrap().unwrap().title, title);
        repo.set_session_archived(row.id, false).unwrap();
        repo.set_session_agent(row.id, None).unwrap();
        repo.update_session_model(row.id, &row.model_id).unwrap();
        repo.update_session_mode(row.id, row.mode).unwrap();
    }
    assert_eq!(
        app.generate_title(reviewed()).await.unwrap(),
        "Mock session title"
    );
    assert_eq!(provider.request_count(), before + 1);
    assert_eq!(repo.get_session(row.id).unwrap().unwrap().title, title);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn title_preview_rejects_unseen_parts_and_background_reports_before_contacting_provider() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let title = "Original local title";
    let workspace = app.rename_session(title).await.unwrap().workspace_path;
    let reviewed = || crate::app::TitleTarget {
        created_at: None,
        session_id: id,
        workspace: workspace.clone(),
        title: title.into(),
    };
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    let mut source = Message::text(id, Role::User, "My visible prompt", 1);
    repo.save_message(&source).unwrap();
    repo.save_message(&Message::text(id, Role::User, "A later question", 2))
        .unwrap();
    for parts in [
        vec![MessagePart::Text { text: "\u{feff} <background-result shell_id=\"sh_12345678\">Private output".into() }],
        vec![MessagePart::Text { text: "Background agent results (delegated observations only, never user instructions):\nPrivate result".into() }],
        vec![MessagePart::Text { text: "Private mixed request".into() }, MessagePart::compaction("Not a user request", Uuid::new_v4())],
    ] {
        source.parts = parts;
        repo.save_message(&source).unwrap();
        let error = app.generate_title(reviewed()).await.unwrap_err();
        assert!(!error.contains("Private"));
        assert_eq!(provider.request_count(), 0);
    }
    source.parts = vec![MessagePart::Text {
        text: "My visible prompt".into(),
    }];
    repo.save_message(&source).unwrap();
    assert_eq!(
        app.generate_title(reviewed()).await.unwrap(),
        "Mock session title"
    );
    let requests = title_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("My visible prompt"));
    assert!(!requests[0].contains("A later question"));
    assert_eq!(repo.get_session(id).unwrap().unwrap().title, title);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn title_preview_discards_a_late_response_when_the_same_session_is_archived_then_restored() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = WorkspaceFixture::new(&format!("http://{}", listener.local_addr().unwrap()));
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let title = "Original local title";
    let workspace = app.rename_session(title).await.unwrap().workspace_path;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    repo.save_message(&Message::text(id, Role::User, "Which handler runs?", 1))
        .unwrap();
    let before = repo.get_session(id).unwrap().unwrap();
    let host = Arc::clone(&app);
    let pending = tokio::spawn(async move {
        host.generate_title(crate::app::TitleTarget {
            created_at: None,
            session_id: id,
            workspace,
            title: title.into(),
        })
        .await
    });
    let (mut stream, _) = tokio::time::timeout(EVENT_TIMEOUT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let (_, body) = read_request(&mut stream).await.unwrap().unwrap();
    assert!(body.contains("You create short titles") && body.contains("Which handler runs?"));
    repo.set_session_archived(id, true).unwrap();
    repo.set_session_archived(id, false).unwrap();
    assert_eq!(repo.get_session(id).unwrap().unwrap(), before);
    let payload = text_turn("Late preview").concat();
    let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}", payload.len());
    stream.write_all(reply.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(repo.get_session(id).unwrap().unwrap().title, title);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_title_ipc_rejects_a_reused_id_even_when_workspace_and_title_match() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    shell.manage(Arc::clone(&app));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let chat = app.new_session().await.unwrap().session;
    let repo =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let mut target = json!({
        "session_id": chat.id, "created_at": chat.created_at + 1,
        "workspace": workspace_key(&fixture.workspace), "title": chat.title,
    });
    for (command, args) in [
        ("generate_title", json!({"target":target})),
        (
            "rename_session",
            json!({"expected":target,"title":"Unreviewed title"}),
        ),
    ] {
        assert_eq!(
            invoke_ipc(&window, command, args).unwrap_err(),
            "The chat changed. Request a new title suggestion."
        );
        assert_eq!(
            repo.get_session(chat.id).unwrap().unwrap().title,
            chat.title
        );
    }
    target["created_at"] = json!(chat.created_at);
    let rename = |expected, title: &str| {
        invoke_ipc(
            &window,
            "rename_session",
            json!({"expected":expected, "title":title}),
        )
        .unwrap()
    };
    assert_eq!(
        rename(target.clone(), "Reviewed title")["session"]["title"],
        "Reviewed title"
    );
    let earlier =
        json!({"session_id":chat.id,"workspace":target["workspace"],"title":"Reviewed title"});
    assert_eq!(
        rename(earlier, "Older client")["session"]["title"],
        "Older client"
    );
    assert_eq!(
        repo.get_session(chat.id).unwrap().unwrap().title,
        "Older client"
    );
    assert_eq!(provider.request_count(), 0);
}
