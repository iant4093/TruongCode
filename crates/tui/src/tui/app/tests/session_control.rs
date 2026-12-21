use super::*;
use serde_json::json;

const ON: &str = "terminal_session_control = true\n";

async fn request(host: &mut Host) {
    let message = tokio::time::timeout(Duration::from_secs(8), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(message, Background::SessionControl(_)),
        "expected an individual chat action"
    );
    host.handle_background(message).await;
}

async fn propose(args: Value) -> (TuiFixture, MockAnthropic, Host) {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("review", "session_control", &args),
        text_sse("done"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ON);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Original".into());
    submit_draft(&mut host, "please do the reviewed action").await;
    request(&mut host).await;
    (fixture, provider, host)
}

fn paint(host: &mut Host, width: u16, height: u16) -> String {
    super::fork_picker::draw(host, width, height)
}

async fn approve(host: &mut Host) {
    super::excerpt::approval(host).await;
    let view = paint(host, 130, 45);
    assert!(
        host.state
            .permission_view
            .is_some_and(|v| v.review_complete),
        "{view}"
    );
    host_key_plain(host, KeyCode::Char('y')).await;
    request(host).await;
}

#[tokio::test]
async fn terminal_chat_tool_is_private_to_explicit_build_hosts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let exposed = |host: &Host| {
        host.runner
            .config()
            .tools
            .iter()
            .any(|t| t.name() == "session_control")
    };
    assert!(!exposed(&test_host(&fixture).await));
    fixture.write_global_config("session_control=true");
    assert!(!exposed(&test_host(&fixture).await));
    fixture.write_global_config(ON);
    let host = test_host(&fixture).await;
    assert!(exposed(&host));
    let child = saved_session(&host, "worker", Some(host.session_id));
    assert!(!host
        .runtime
        .runner_for(&child)
        .config()
        .tools
        .iter()
        .any(|t| t.name() == "session_control"));
    let mut options = fixture.options();
    options.mini_replay = Some(8);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    assert!(runtime.terminal_session_tool.is_none());
    assert!(!runtime
        .live_tools()
        .iter()
        .any(|t| t.name() == "session_control"));
    assert!(!exposed(&Host::new(runtime, options).unwrap()));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_rename_requires_contiguous_painted_pages_and_no_repeat_grant() {
    let (_fixture, provider, mut host) =
        propose(json!({"action":"rename","title":"New reviewed title ".repeat(5).trim()})).await;
    super::excerpt::approval(&mut host).await;
    let before = host.session_id;
    let repo = host.runtime.repository.clone();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    let screen = paint(&mut host, 45, 10);
    assert!(screen.contains("PgDn to review"), "{screen}");
    host_key_plain(&mut host, KeyCode::End).await;
    let end = paint(&mut host, 45, 10);
    assert!(end.contains("Home to review"), "{end}");
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    host_key_plain(&mut host, KeyCode::Home).await;
    let mut all = String::new();
    for _ in 0..48 {
        all.push_str(&paint(&mut host, 45, 10));
        if host.state.permission_view.unwrap().review_complete {
            break;
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
    }
    assert!(
        all.contains("Original") && all.contains("New reviewed"),
        "{all}"
    );
    assert!(host.state.permission_view.unwrap().review_complete);
    let width = host.state.permission_view.unwrap().width;
    paint(&mut host, 36, 10);
    assert!(host.state.permission_view.unwrap().width < width);
    assert!(!host.state.permission_view.unwrap().review_complete);
    paint(&mut host, 130, 42);
    host_key_plain(&mut host, KeyCode::Char('a')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert_eq!(repo.get_session(before).unwrap().unwrap().title, "Original");
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(
        repo.get_session(before).unwrap().unwrap().title,
        "New reviewed title ".repeat(5).trim()
    );
    assert_eq!(host.session_id, before);
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_chat_creation_never_switches_or_starts_a_billed_turn() {
    let (_fixture, provider, mut host) =
        propose(json!({"action":"create","title":"Follow up"})).await;
    let active = host.session_id;
    approve(&mut host).await;
    next_turn(&mut host).await;
    assert_eq!(host.session_id, active);
    let repo = &host.runtime.repository;
    let sessions = repo.list_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    let new = sessions.iter().find(|r| r.id != active).unwrap();
    assert_eq!(new.title, "Follow up");
    assert_eq!(new.mode, AgentMode::Build);
    assert_eq!(new.workspace_path, host.runtime.workspace_key);
    assert!(repo.load_messages(new.id).unwrap().is_empty());
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_chat_denial_hidden_owner_replacement_and_project_veto_never_apply() {
    for change in [
        "deny",
        "new title",
        "archive",
        "project veto",
        "different job",
        "credential",
    ] {
        let (fixture, provider, mut host) =
            propose(json!({"action":"rename","title":"Proposed"})).await;
        let repo = host.runtime.repository.clone();
        let id = host.session_id;
        super::excerpt::approval(&mut host).await;
        let job = host.active_job;
        match change {
            "new title" => {
                repo.update_session_title(id, "Manual update").unwrap();
            }
            "archive" => repo.set_session_archived(id, true).unwrap(),
            "credential" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", "Proposed")
                .unwrap(),
            "project veto" => {
                fixture.write_workspace_file("opencode.toml", "terminal_session_control=false")
            }
            _ => {}
        }
        if change == "deny" {
            host_key_plain(&mut host, KeyCode::Esc).await;
        } else {
            paint(&mut host, 132, 44);
            host_key_plain(&mut host, KeyCode::Char('y')).await;
            if change == "different job" {
                host.active_job = Some(job.unwrap() + 1);
            }
            request(&mut host).await;
            host.active_job = job;
        }
        next_turn(&mut host).await;
        let actual = repo.get_session(id).unwrap().unwrap();
        assert_eq!(
            actual.title,
            if change == "new title" {
                "Manual update"
            } else {
                "Original"
            },
            "{change}"
        );
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_and_deceptive_chat_titles_do_not_reach_approval() {
    for title in [
        "title\nFake action",
        "left\u{202e}right",
        "   ",
        "title with \u{1b}[2J controls",
        "saved tui-test-key credential",
    ] {
        let (_fixture, provider, mut host) =
            propose(json!({"action":"create","title":title})).await;
        next_turn(&mut host).await;
        host.drain_events();
        assert!(host.state.pending_permission.is_none());
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_source_cannot_route_chat_actions_to_a_new_tab() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "other",
            "session_control",
            &json!({"action":"create","title":"Unrequested"}),
        ),
        text_sse("nothing was created"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config(ON);
    let mut host = test_host(&f).await;
    let first = host.session_id;
    submit_draft(&mut host, "propose a chat").await;
    let second = super::live_turns::new_tab(&mut host).await;
    super::live_turns::wait_for_tab(&mut host, first, false).await;
    assert_eq!(host.session_id, second);
    assert!(host.state.pending_permission.is_none());
    let rows = host.runtime.repository.list_sessions().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(!rows.iter().any(|r| r.title == "Unrequested"));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

async fn peer_action(text: Option<&str>) -> (TuiFixture, MockAnthropic, Host, Uuid) {
    let provider = MockAnthropic::start().await;
    provider.queue(tool_use_sse("left-wait", "question", &question_args_one()));
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&format!("{ON}[permissions]\nsubagent=\"allow\"\n"));
    let mut host = test_host(&fixture).await;
    let left = host.session_id;
    host.rename_session(left, "Waiting peer".into());
    submit_draft(&mut host, "original turn").await;
    host.state.composer.set_text("private peer draft");
    let right = super::live_turns::new_tab(&mut host).await;
    super::live_turns::wait_for_tab(&mut host, left, true).await;
    host.rename_session(right, "Asking here".into());
    let args = match text {
        Some(text) => json!({"action":"prompt","session_id":left,"text":text}),
        None => json!({"action":"interrupt","session_id":left}),
    };
    provider.queue(tool_use_sse("handoff", "session_control", &args));
    provider.queue(text_sse("source done"));
    provider.queue(text_sse("target done"));
    submit_draft(&mut host, "ask for handoff").await;
    host.state.composer.set_text("private source draft");
    (fixture, provider, host, left)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_steer_reaches_the_waiting_chat_verbatim_without_submitting_its_draft() {
    let payload = "!echo forwarded\n/new";
    let (_fixture, provider, mut host, left) = peer_action(Some(payload)).await;
    let right = host.session_id;
    request(&mut host).await;
    let peer = host.live_tabs[&left].turn_runner.clone().unwrap();
    super::excerpt::approval(&mut host).await;
    let view = paint(&mut host, 130, 48);
    for detail in [
        "Steer the running turn",
        "Waiting peer",
        "model charges",
        "!echo forwarded\\n/new",
        &left.to_string(),
        &right.to_string(),
    ] {
        assert!(view.contains(detail), "{detail} missing: {view}");
    }
    assert_eq!(peer.pending_steers(), 0);
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(host.session_id, right);
    assert_eq!(peer.pending_steers(), 1);
    assert_eq!(host.state.composer.text(), "private source draft");
    assert!(host.live_tabs[&left].state.pending_question.is_some());
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, left);
    assert_eq!(host.state.composer.text(), "private peer draft");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let turns = provider.turn_requests();
    assert_eq!(turns.len(), 4);
    assert!(turns[2].contains("accepted the message"));
    assert_eq!(
        turns[3]
            .matches(&format!("Forwarded from chat {right}"))
            .count(),
        1
    );
    assert!(turns[3].contains("!echo forwarded\\n/new"));
    assert!(!turns[3].contains("ask for handoff"));
    assert!(!turns
        .iter()
        .any(|s| s.contains("private peer draft") || s.contains("private source draft")));
    provider.shutdown();
}

fn live_command(host: &Host, id: Uuid) -> Arc<ShellEntry> {
    let entry = Arc::new(ShellEntry::new(
        id,
        host.runtime.workspace_root.clone(),
        "private command",
        None,
    ));
    BackgroundShells::global()
        .register(Arc::clone(&entry))
        .unwrap();
    entry
}

fn finish_commands(entries: &[Arc<ShellEntry>]) {
    for entry in entries {
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
        BackgroundShells::global().remove_finished(entry.session_id());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_interrupt_cancels_only_the_peer_and_its_reviewed_commands() {
    let (_fixture, provider, mut host, left) = peer_action(None).await;
    let right = host.session_id;
    let runner = host.live_tabs[&left].turn_runner.clone().unwrap();
    let local = live_command(&host, right);
    let remote = live_command(&host, left);
    request(&mut host).await;
    super::excerpt::approval(&mut host).await;
    let view = paint(&mut host, 130, 48);
    assert!(
        view.contains("Interrupt this turn") && view.contains("commands to stop: 1"),
        "{view}"
    );
    assert!(view.contains(remote.id()));
    assert!(!view.contains(local.id()) && !view.contains("private command"));
    assert!(!runner.is_cancelled());
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    assert!(runner.is_cancelled());
    assert!(host.live_tabs[&left].state.pending_question.is_none());
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    super::live_turns::wait_for_tab(&mut host, left, false).await;
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.composer.text(), "private source draft");
    assert!(local.kill_reason().is_none());
    assert!(host.state.tab_has_draft(left));
    assert!(provider.turn_requests()[2].contains("Requested interruption"));
    assert_eq!(
        remote.kill_reason(),
        Some(opencode_core::background_shells::KillReason::Killed)
    );
    finish_commands(&[local, remote]);
    provider.shutdown();
}

#[tokio::test]
async fn changed_work_or_consent_discards_the_review_without_killing_an_unseen_command() {
    for change in ["job", "shell", "policy", "title", "credential"] {
        let (fixture, provider, mut host, left) =
            peer_action((change == "credential").then_some("private forwarded phrase")).await;
        request(&mut host).await;
        let peer = host.live_tabs[&left].turn_runner.clone().unwrap();
        super::excerpt::approval(&mut host).await;
        let mut commands = vec![];
        match change {
            "shell" => commands.push(live_command(&host, left)),
            "job" => {
                let peer = host.live_tabs.get_mut(&left).unwrap();
                peer.active_job = Some(peer.active_job.unwrap() + 1);
                peer.state.live_tab_job = peer.active_job;
            }
            "policy" => fixture.write_global_config("terminal_session_control=false"),
            "title" => {
                host.runtime
                    .repository
                    .update_session_title(left, "Changed")
                    .unwrap();
            }
            _ => {
                fixture
                    .paths
                    .auth_store()
                    .save_api_key("anthropic", "private forwarded phrase")
                    .unwrap();
            }
        };
        let _ = paint(&mut host, 130, 48);
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        request(&mut host).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert_eq!(peer.pending_steers(), 0, "{change}");
        assert!(!peer.is_cancelled(), "{change}");
        assert!(commands.iter().all(|c| c.kill_reason().is_none()));
        assert!(host.live_tabs[&left].state.pending_question.is_some());
        assert!(!provider.turn_requests()[2].contains("Requested interruption"));
        finish_commands(&commands);
        host.cancel_live_tabs();
        provider.shutdown();
    }
}

#[tokio::test]
async fn control_sequences_and_encoded_payloads_never_enter_chat_review() {
    for payload in [
        "abc\u{1b}]8;;url",
        "data:text/plain;base64,YWJj",
        "a\u{202e}b",
        "   ",
    ] {
        let (_fixture, provider, mut host, left) = peer_action(Some(payload)).await;
        request(&mut host).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert!(host.state.pending_permission.is_none());
        assert_eq!(
            host.live_tabs[&left]
                .turn_runner
                .as_ref()
                .unwrap()
                .pending_steers(),
            0
        );
        host.cancel_live_tabs();
        provider.shutdown();
    }
}
