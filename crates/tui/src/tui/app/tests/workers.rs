use super::*;
use crate::tui::state::workers::Menu;
use opencode_core::{
    agent::{AgentRunnerConfig, SubagentConfig},
    CompletionRequest, Provider, ProviderError, ProviderStream,
};
use tokio::sync::Notify;

fn panel(host: &Host) -> &Menu {
    let Overlay::Workers(menu) = &host.state.overlay else {
        panic!("expected worker picker, got {:?}", host.state.overlay);
    };
    menu
}
fn screen(host: &mut Host) -> String {
    fork_picker::draw(host, 104, 26)
}
async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}
async fn ctrl(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
    )))
    .await;
}
async fn palette(host: &mut Host) {
    ctrl(host, 'p').await;
    host.handle_terminal_event(Event::Paste("workers".into()))
        .await;
    key(host, KeyCode::Enter).await;
}

#[tokio::test]
async fn worker_home_and_end_jump_between_visible_bounds_without_stealing_draft_or_leader_keys() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(2)] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut options = fixture.options();
        options.mini_replay = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let root = host.session_id;
        let child = saved_session(&host, "review", Some(root));
        for index in 0..30 {
            host.runtime
                .repository
                .append_message(&Message::text(
                    child.id,
                    Role::User,
                    format!("worker message {index:02}"),
                    1000 + index,
                ))
                .unwrap();
        }
        ctrl(&mut host, 'x').await;
        key(&mut host, KeyCode::Down).await;
        assert_eq!(host.session_id, child.id);
        let latest = screen(&mut host);
        assert!(
            latest.contains("worker message 29") && !latest.contains("worker message 00"),
            "{latest}"
        );

        ctrl(&mut host, 'x').await;
        key(&mut host, KeyCode::Home).await;
        assert!(screen(&mut host).contains("worker message 29"));
        key(&mut host, KeyCode::Home).await;
        let first = screen(&mut host);
        assert!(
            first.contains("worker message 00") && !first.contains("worker message 29"),
            "{first}"
        );
        assert!(!host.state.follow_latest);

        key(&mut host, KeyCode::F(1)).await;
        key(&mut host, KeyCode::End).await;
        assert!(host.state.overlay.is_modal());
        key(&mut host, KeyCode::Esc).await;
        assert!(screen(&mut host).contains("worker message 00"));
        type_into(&mut host.state, "draft");
        key(&mut host, KeyCode::Home).await;
        assert_eq!(host.state.composer.cursor(), 0);
        key(&mut host, KeyCode::End).await;
        assert_eq!(host.state.composer.cursor(), 5);
        assert_eq!(host.state.composer.text(), "draft");
        assert!(screen(&mut host).contains("worker message 00"));
        host.state.composer.set_text("");
        key(&mut host, KeyCode::End).await;
        let last = screen(&mut host);
        assert!(
            last.contains("worker message 29") && !last.contains("worker message 00"),
            "{last}"
        );
        assert!(host.state.follow_latest);
        assert_eq!(host.session_id, child.id);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_enlargement_hint_does_not_authorize_opening_a_worker() {
    use crate::tui::terminal_pane::Panel;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let child = saved_session(&host, "private title", Some(root));
    submit_draft(&mut host, "/workers").await;
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let clipped = fork_picker::draw(&mut host, 112, 14);
    assert!(clipped.contains("Enlarge") && !panel(&host).visible);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.session_id, root);
    assert!(fork_picker::draw(&mut host, 144, 16).contains("Workers"));
    assert!(panel(&host).visible);
    assert_eq!(panel(&host).row().unwrap().id, child.id);
    assert!(host.state.terminals.shutdown().await);
    assert_eq!(host.session_id, root);
}

#[tokio::test]
async fn workers_open_exact_nested_history_only_on_enter_and_keep_family_navigation() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let one = saved_session(&host, "private title", Some(root));
    let two = saved_session(&host, "private title", Some(root));
    let nested = saved_session(&host, "private title", Some(one.id));
    let unrelated = saved_session(&host, "other", None);
    saved_session(&host, "other worker", Some(unrelated.id));
    let repo = &host.runtime.repository;
    repo.create_session(&NewSession::new("/another", "m").with_parent_id(root))
        .unwrap();
    repo.append_message(&Message::new(
        nested.id,
        Role::Assistant,
        vec![
            MessagePart::text("only open explicitly"),
            MessagePart::step_meta("test-model", 12, 4, 0, 0, 0.1234),
        ],
        1234,
    ))
    .unwrap();
    submit_draft(&mut host, "/workers").await;
    let before = screen(&mut host);
    assert!(
        before.contains("Inactive (3)") && before.contains("$0.1234"),
        "{before}"
    );
    assert!(!before.contains("private title") && !before.contains("only open explicitly"));
    assert_eq!(panel(&host).row().unwrap().id, two.id);
    ctrl(&mut host, 'a').await;
    assert!(screen(&mut host).contains("No active workers"));
    ctrl(&mut host, 'a').await;
    key(&mut host, KeyCode::PageDown).await;
    assert!(screen(&mut host).contains(&nested.id.to_string()));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, nested.id);
    assert_eq!(host.state.worker_parent, Some(one.id));
    assert!(screen(&mut host).contains("only open explicitly"));
    submit_draft(&mut host, "/parent").await;
    assert_eq!(host.session_id, one.id);
    submit_draft(&mut host, "/child next").await;
    assert_eq!(host.session_id, two.id);
    submit_draft(&mut host, "/parent").await;
    assert_eq!(host.session_id, root);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workers_palette_preserves_caret_files_and_pending_reviews_without_implicit_open() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("data.pdf", "%PDF-1.7");
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let child = saved_session(&host, "untrusted\u{1b}payload", Some(root));
    submit_draft(&mut host, "/attach data.pdf").await;
    assert!(host.state.has_files());
    type_into(&mut host.state, "draft");
    key(&mut host, KeyCode::Left).await;
    let caret = host.state.composer.cursor();
    palette(&mut host).await;
    assert!(screen(&mut host).contains(&child.id.to_string()));
    key(&mut host, KeyCode::Enter).await;
    assert!(screen(&mut host).contains("Finish your draft"));
    host.state.present_secret_request(PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id: root,
        call_id: "env".into(),
        created_at: 1,
        name: "WORKER_TEST".into(),
        reason: None,
        scope: EnvSecretScope::Project,
    });
    host.sync_workers();
    assert!(host.worker_review.is_none() && host.state.overlay.is_none());
    host.state.clear_secret_requests();
    assert_eq!(host.session_id, root);
    assert_eq!(host.state.composer.text(), "draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert!(host.state.has_files());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workers_removed_selected_row_never_opens_its_replacement_or_resends_a_command() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let first = saved_session(&host, "worker", Some(root));
    submit_draft(&mut host, "/workers").await;
    assert!(screen(&mut host).contains(&first.id.to_string()));
    host.runtime.repository.delete_session(first.id).unwrap();
    let next = saved_session(&host, "worker", Some(root));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, root);
    assert!(screen(&mut host).contains("Worker changed."));
    key(&mut host, KeyCode::F(5)).await;
    assert!(screen(&mut host).contains(&next.id.to_string()));
    fork_picker::draw(&mut host, 36, 10);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, root);
    key(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/workers stop").await;
    assert_eq!(host.state.composer.text(), "/workers stop");
    assert!(host.active_job.is_none() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[derive(Default)]
struct Blocked(Notify);

#[async_trait::async_trait]
impl Provider for Blocked {
    fn name(&self) -> &str {
        "fixture"
    }
    async fn stream(&self, _: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.0.notify_one();
        Ok(Box::pin(futures::stream::pending()))
    }
}

#[tokio::test]
async fn workers_request_stops_only_a_visible_background_child_and_parent_collects_result() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "launch",
            "subagent",
            &json!({"thread":"private-thread","prompt":"secret-task","background":true}),
        ),
        tool_use_sse(
            "wait",
            "subagent",
            &json!({"thread":"private-thread","action":"wait"}),
        ),
        text_sse("parent survived"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nsubagent=\"allow\"\n");
    let mut host = test_host(&fixture).await;
    let parent = host.session_id;
    let cfg = host.runner.config();
    let blocked = Arc::new(Blocked::default());
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            parent,
            cfg.provider.clone(),
            cfg.model.clone(),
            "",
            cfg.store.clone(),
        )
        .with_workspace(cfg.workspace_root.clone(), cfg.working_dir.clone())
        .with_events(cfg.events.clone())
        .with_permission_requester(cfg.permission_requester.clone())
        .with_subagent(SubagentConfig::new(blocked.clone(), cfg.model.clone())),
    );
    host.runner = runner.clone();
    submit_draft(&mut host, "start child").await;
    tokio::time::timeout(Duration::from_secs(5), blocked.0.notified())
        .await
        .unwrap();
    host.drain_events();
    palette(&mut host).await;
    let id = panel(&host).row().unwrap().id;
    assert!(panel(&host).row().unwrap().active && panel(&host).row().unwrap().cancel);
    assert!(screen(&mut host).contains(&id.to_string()));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, parent);
    let details = screen(&mut host);
    assert!(details.contains("Worker details") && details.contains("Review stop"));
    assert!(details.contains(&parent.to_string()) && details.contains(&id.to_string()));
    assert!(!details.contains("private-thread") && !details.contains("secret-task"));
    assert_eq!(panel(&host).details.as_ref().unwrap().id, id);
    let initial = host.state.keymap.clone();
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{
        "composer.subagent.interrupt":"f7","composer.subagent.select":"f6"
    }}"#,
    )
    .unwrap();
    key(&mut host, KeyCode::Esc).await;
    assert!(screen(&mut host).contains("F6/Tab"));
    key(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).details.is_none());
    screen(&mut host);
    key(&mut host, KeyCode::F(6)).await;
    assert_eq!(panel(&host).details.as_ref().unwrap().id, id);
    assert!(screen(&mut host).contains("F7  Review stop"));
    ctrl(&mut host, 'd').await;
    assert!(panel(&host).confirm.is_none());
    key(&mut host, KeyCode::F(7)).await;
    assert_eq!(panel(&host).confirm, Some(id));
    assert!(screen(&mut host).contains("Ctrl+Y"));
    key(&mut host, KeyCode::F(7)).await;
    ctrl(&mut host, 'y').await;
    assert!(runner.background_worker_cancel(id).is_some() && panel(&host).confirm.is_none());
    host.state.keymap = initial;
    for mode in 0..4 {
        screen(&mut host);
        ctrl(&mut host, 'd').await;
        assert_eq!(panel(&host).confirm, Some(id));
        match mode {
            0 => {}
            1 => {
                fork_picker::draw(&mut host, 58, 10);
            }
            2 => {
                screen(&mut host);
                host.handle_terminal_event(Event::Paste("y".into())).await;
            }
            _ => {
                screen(&mut host);
                key(&mut host, KeyCode::Esc).await;
            }
        }
        ctrl(&mut host, 'y').await;
        assert!(runner.background_worker_cancel(id).is_some());
    }
    screen(&mut host);
    ctrl(&mut host, 'd').await;
    let review = screen(&mut host);
    assert!(review.contains("Stop this background worker?") && review.contains(&id.to_string()));
    assert_eq!(panel(&host).row().unwrap().mode, AgentMode::Explore);
    assert!(!review.contains("helpers this worker runs"), "{review}");
    let stale = host.state.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        Instant::now(),
    );
    assert_eq!(stale.len(), 1);
    host.state
        .present_permission(opencode_core::PermissionRequest {
            id: Uuid::new_v4(),
            session_id: id,
            action: opencode_core::PermissionAction::Read,
            target: "approved.txt".into(),
            description: None,
        });
    host.execute_effect(stale[0].clone()).await;
    host.sync_workers();
    assert!(host.worker_review.is_none() && runner.background_worker_cancel(id).is_some());
    host.state.pending_permission = None;
    submit_draft(&mut host, "/workers").await;
    assert!(screen(&mut host).contains(&id.to_string()));
    ctrl(&mut host, 'd').await;
    assert!(screen(&mut host).contains("Stop this background worker?"));
    host.execute_effect(stale[0].clone()).await;
    assert!(runner.background_worker_cancel(id).is_some());
    ctrl(&mut host, 'y').await;
    assert!(screen(&mut host).contains("Stop requested."));
    assert!(!runner.is_cancelled() && runner.background_worker_cancel(id).is_none());
    let outcome = next_turn(&mut host).await;
    assert_eq!(outcome.final_text.as_deref(), Some("parent survived"));
    assert!(!host.state.busy);
    host.sync_workers();
    assert!(host.worker_review.is_none());
    assert_eq!(host.session_id, parent);
    assert_eq!(provider.turn_requests().len(), 3);
    provider.shutdown();
}

// Hold a real nested Explore request so that both the root's direct
// Build worker and the helper are active during the stop review.
struct Delegate;

#[async_trait::async_trait]
impl Provider for Delegate {
    fn name(&self) -> &str {
        "fixture"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        use opencode_core::StreamChunk;
        assert!(request.tools.iter().any(|tool| tool.name == "subagent"));
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::ToolCallStart {
                call_id: "nested".into(),
                name: "subagent".into(),
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "nested".into(),
                delta: r#"{"agent":"explore","prompt":"private nested work"}"#.into(),
            }),
            Ok(StreamChunk::Done {
                stop_reason: "tool_use".into(),
            }),
        ])))
    }
}

#[tokio::test]
async fn stopping_a_folded_build_worker_warns_about_the_running_helper_in_both_layouts() {
    for mini in [false, true] {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "launch",
                "subagent",
                &json!({
                    "agent": "general",
                    "thread": "private-branch",
                    "prompt": "private direct work",
                    "background": true,
                    "allow_writes": true,
                }),
            ),
            tool_use_sse(
                "wait",
                "subagent",
                &json!({"thread":"private-branch","action":"wait"}),
            ),
            text_sse("parent still running"),
        ])
        .await;
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("[permissions]\nsubagent=\"allow\"\n");
        let mut options = f.options();
        options.mini_replay = mini.then_some(3);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let root = host.session_id;
        let cfg = host.runner.config();
        let helper = Arc::new(Blocked::default());
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                root,
                cfg.provider.clone(),
                cfg.model.clone(),
                "",
                cfg.store.clone(),
            )
            .with_workspace(cfg.workspace_root.clone(), cfg.working_dir.clone())
            .with_events(cfg.events.clone())
            .with_permission_requester(cfg.permission_requester.clone())
            .with_general_subagent(SubagentConfig::new(Arc::new(Delegate), cfg.model.clone()))
            .with_subagent(SubagentConfig::new(helper.clone(), cfg.model.clone())),
        )
        .with_subagent_depth(2);
        host.runner = runner.clone();
        submit_draft(&mut host, "work on the plan").await;
        tokio::time::timeout(Duration::from_secs(5), async {
            helper.0.notified().await;
            while provider.turn_requests().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        host.drain_events();
        palette(&mut host).await;
        let top = panel(&host).row().unwrap();
        assert_eq!(top.mode, AgentMode::Build);
        assert!(top.active && top.cancel);
        let id = top.id;
        let nested = panel(&host)
            .rows
            .iter()
            .find(|r| r.parent == Some(id))
            .unwrap();
        assert!(nested.active && !nested.cancel);
        let leaf = nested.id;
        let small = |host: &mut Host| fork_picker::draw(host, 64, 14);
        assert!(small(&mut host).contains("Space Fold 1"));
        key(&mut host, KeyCode::Char(' ')).await;
        assert!(small(&mut host).contains("1 hidden"));
        ctrl(&mut host, 'd').await;
        assert_eq!(panel(&host).confirm, Some(id));
        let frame = small(&mut host);
        for expected in [
            "Stop this background worker?",
            &id.to_string(),
            "Unfinished work may be lost. The parent continues.",
            "Any helpers this worker runs also stop, even if folded.",
            "Ctrl+Y  Request stop",
            "Esc  Back",
        ] {
            assert!(frame.contains(expected), "{expected}: {frame}");
        }
        for hidden in [
            &leaf.to_string(),
            "private direct work",
            "private nested work",
            "private-branch",
        ] {
            assert!(!frame.contains(hidden), "{hidden}: {frame}");
        }
        key(&mut host, KeyCode::Esc).await;
        assert!(panel(&host).confirm.is_none());
        assert!(runner.is_active_child(id) && runner.is_active_child(leaf));
        assert!(small(&mut host).contains("1 hidden"));
        ctrl(&mut host, 'd').await;
        ctrl(&mut host, 'y').await;
        assert!(runner.is_active_child(leaf));
        small(&mut host);
        ctrl(&mut host, 'd').await;
        assert!(screen(&mut host).contains("Any helpers this worker runs"));
        ctrl(&mut host, 'y').await;
        assert!(!runner.is_cancelled());
        assert_eq!(
            next_turn(&mut host).await.final_text.as_deref(),
            Some("parent still running")
        );
        assert!(!runner.is_active_child(id) && !runner.is_active_child(leaf));
        assert_eq!(host.session_id, root);
        assert_eq!(provider.turn_requests().len(), 3);
        provider.shutdown();
    }
}

#[tokio::test]
async fn workers_never_cancel_a_foreground_command_or_reopen_it_while_running() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let parent = host.session_id;
    let child = saved_session(&host, "foreground", Some(parent));
    host.state.busy = true;
    host.active_job = Some(32);
    host.subtask = Some(ActiveSubtask {
        child_session_id: child.id,
    });
    submit_draft(&mut host, "/workers").await;
    let view = screen(&mut host);
    assert!(view.contains(&child.id.to_string()) && view.contains("running"));
    assert!(!view.contains("Ctrl+D"));
    ctrl(&mut host, 'd').await;
    assert!(panel(&host).confirm.is_none());
    ctrl(&mut host, 'y').await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, parent);
    assert_eq!(host.active_job, Some(32));
    assert!(!host.runner.is_cancelled() && !host.state.cancelling);
    host.active_job = None;
    host.subtask = None;
    host.state.busy = false;
    host.sync_workers();
    assert!(screen(&mut host).contains("Worker changed."));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, parent);
    key(&mut host, KeyCode::F(5)).await;
    assert!(screen(&mut host).contains("Inactive (1)"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, child.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[path = "workers_detail.rs"]
mod workers_detail;

#[tokio::test]
async fn configured_worker_activity_switch_preserves_drafts_and_keeps_filter_and_details_independent(
) {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let parent = host.session_id;
        let child = saved_session(&host, "private title", Some(parent));
        host.state.mini_replay = mini.then_some(30);
        host.state.keymap =
            serde_json::from_str(r#"{"composer.subagent.toggle-activity":"f6"}"#).unwrap();
        host.state.composer.set_text("still drafting");
        palette(&mut host).await;
        let initial = screen(&mut host);
        assert!(
            initial.contains("F6  Show active") && !initial.contains("private title"),
            "{initial}"
        );
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::F(6),
                KeyModifiers::NONE,
                kind,
            )))
            .await;
            assert!(!panel(&host).active);
        }
        key(&mut host, KeyCode::F(6)).await;
        assert!(panel(&host).active);
        assert!(screen(&mut host).contains("No active workers"));
        ctrl(&mut host, 'a').await;
        assert!(screen(&mut host).contains(&child.id.to_string()));
        key(&mut host, KeyCode::Tab).await;
        assert!(screen(&mut host).contains("Worker details"));
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, child.id);
        assert!(!panel(&host).active);
        key(&mut host, KeyCode::Esc).await;
        screen(&mut host);
        key(&mut host, KeyCode::Char('/')).await;
        screen(&mut host);
        key(&mut host, KeyCode::F(6)).await;
        assert!(panel(&host).filtering() && !panel(&host).active);
        assert_eq!(host.session_id, parent);
        assert_eq!(host.state.composer.text(), "still drafting");
        assert!(panel(&host).confirm.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
