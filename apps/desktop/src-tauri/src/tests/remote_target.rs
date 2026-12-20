use super::*;
use crate::app::{EffortTarget, PAIRED_PROMPT_CHANGED};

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
    assert_eq!(app.list_sessions().await.unwrap().len(), 1);
    assert_eq!(
        app.send_paired_prompt("stale draft".into(), target(&draft), draft.mode)
            .await
            .unwrap_err(),
        PAIRED_PROMPT_CHANGED
    );
    let next = app
        .send_paired_prompt("second message".into(), target(&view), view.mode)
        .await
        .unwrap();
    assert_eq!(next.session_id, accepted.session_id);
    assert_eq!(next.created_workspace, None);
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("first message"));
    assert!(requests[1].contains("second message"));
    assert!(requests.iter().all(|body| !body.contains("stale draft")));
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
