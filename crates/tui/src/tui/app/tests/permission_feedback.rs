use super::*;
use opencode_core::permission::{PermissionAction, PermissionRequest, PermissionRequester};

pub(super) type Response = tokio::task::JoinHandle<(PermissionDecision, Option<String>)>;

pub(super) async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}
async fn clear(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )))
    .await;
}
async fn paste(host: &mut Host, text: &str) {
    host.handle_terminal_event(Event::Paste(text.into())).await;
}
pub(super) fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 88, 20)
}

pub(super) async fn start(host: &mut Host, tool: bool) -> Response {
    ask(host, tool, PermissionAction::Edit, "draft.rs", None).await
}

async fn ask(
    host: &mut Host,
    tool: bool,
    action: PermissionAction,
    target: &str,
    child: Option<Uuid>,
) -> Response {
    host.active_job = Some(42);
    host.state.busy = true;
    host.state.composer.set_text("unsent draft");
    let request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: child.unwrap_or(host.session_id),
        action,
        target: target.into(),
        description: target
            .starts_with("session://")
            .then(|| "Review stopping another chat once".into()),
    };
    let id = request.id;
    let engine = host.runtime.permission_engine.clone();
    let wait = tokio::spawn(async move {
        if tool {
            let (decision, note) = engine.request_for_tool(request).await.unwrap();
            (decision, note.map(|n| n.as_str().to_owned()))
        } else {
            (engine.request(request).await.unwrap(), None)
        }
    });
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let event = host.events.recv().await.unwrap();
            let ours = matches!(&event,AgentEvent::PermissionRequested{request} if request.id==id);
            host.handle_agent_event(event);
            if ours {
                break;
            }
        }
    })
    .await
    .unwrap();
    wait
}
async fn begin(host: &mut Host) -> Response {
    let reply = start(host, true).await;
    key(host, KeyCode::Char('r')).await;
    assert!(host.state.permission_note.is_none());
    let page = draw(host);
    assert!(page.contains("R Deny with note"), "{page}");
    key(host, KeyCode::Char('r')).await;
    let page = draw(host);
    assert!(
        page.contains("Saved in chat") && !page.contains("allow once"),
        "{page}"
    );
    reply
}

async fn interrupt(host: &mut Host, kind: crossterm::event::KeyEventKind) {
    let mut key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    key.kind = kind;
    host.handle_terminal_event(Event::Key(key)).await;
}

#[tokio::test]
async fn reviewed_read_decline_requires_a_fresh_key_and_an_entire_current_view() {
    use crossterm::event::KeyEventKind::{Release, Repeat};
    use PermissionAction::{Glob, Grep, Read};
    for action in [Read, Glob, Grep] {
        let (provider, _fixture, mut host) = fixture().await;
        host.turn_runner = Some(host.runner.clone());
        host.state.turn_finished_seen = false;
        let reply = ask(&mut host, true, action, "scope.txt", None).await;
        let id = host.state.pending_permission.as_ref().unwrap().request.id;
        let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(host.reviewed_read_decline(n), None);
        draw(&mut host);
        for key in [
            n,
            KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        ] {
            assert_eq!(host.reviewed_read_decline(key), Some(id));
            for kind in [Release, Repeat] {
                assert_eq!(host.reviewed_read_decline(KeyEvent { kind, ..key }), None);
            }
        }
        for key in [
            KeyEvent::new(KeyCode::Esc, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        ] {
            assert_eq!(host.reviewed_read_decline(key), None);
        }
        host.active_job = Some(43);
        assert_eq!(host.reviewed_read_decline(n), None);
        host.active_job = Some(42);
        host.state.session_id = Some(Uuid::new_v4());
        assert_eq!(host.reviewed_read_decline(n), None);
        host.state.session_id = Some(host.session_id);
        assert_eq!(host.reviewed_read_decline(n), Some(id));
        fork_picker::draw(&mut host, 30, 8);
        assert_eq!(host.reviewed_read_decline(n), None);
        // Denial still works normally even without a full review.
        key(&mut host, KeyCode::Char('n')).await;
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        provider.shutdown();
    }
}

#[tokio::test]
async fn a_direct_prompt_without_a_tool_batch_never_offers_or_accepts_step_denial() {
    for action in [
        PermissionAction::Read,
        PermissionAction::Glob,
        PermissionAction::Grep,
    ] {
        let (provider, _fixture, mut host) = fixture().await;
        host.turn_runner = Some(host.runner.clone());
        host.state.turn_finished_seen = false;
        let reply = ask(&mut host, true, action, "unrelated", None).await;
        let id = host.state.pending_permission.as_ref().unwrap().request.id;
        assert!(!draw(&mut host).contains("Deny step reads"));
        let mut key_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE);
        assert!(!host.deny_step_reads(key_b));
        key(&mut host, KeyCode::Char('b')).await;
        assert!(host.runtime.permission_engine.is_prompt_pending(id));
        // Even an old shortcut painted by a previous dispatch is not
        // authority to take the current pending sender.
        host.state.permission_view.as_mut().unwrap().step_reads = true;
        for kind in [
            crossterm::event::KeyEventKind::Release,
            crossterm::event::KeyEventKind::Repeat,
            crossterm::event::KeyEventKind::Press,
        ] {
            key_b.kind = kind;
            assert!(host.deny_step_reads(key_b));
            assert!(host.runtime.permission_engine.is_prompt_pending(id));
        }
        draw(&mut host);
        key(&mut host, KeyCode::Char('n')).await;
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        assert_eq!(host.state.composer.text(), "unsent draft");
        provider.shutdown();
    }
}

#[tokio::test]
async fn reviewed_read_decline_excludes_overrides_unread_notes_and_other_owners() {
    use PermissionAction::{Edit, Mcp, Read};
    let long = "segment/".repeat(300);
    for (scenario, action, path) in [
        ("override", Read, "sample"),
        ("model", Read, "sample"),
        ("standalone", Read, "sample"),
        ("child", Read, "sample"),
        ("note", Read, "sample"),
        ("arrows", Read, "sample"),
        ("unread", Read, long.as_str()),
        ("once", Read, "history://calls/target"),
        ("write", Edit, "sample"),
        ("remote", Mcp, "fixture_scan"),
    ] {
        let (provider, _fixture, mut host) = fixture().await;
        let mut runner = host.runner.clone();
        if scenario == "override" {
            let mut cfg = runner.config().clone();
            cfg.permission_requester =
                std::sync::Arc::new(opencode_core::agent::AllowAllPermissionRequester);
            runner = AgentRunner::new(cfg);
            host.runner = runner.clone();
        } else if scenario == "model" {
            let mut cfg = runner.config().clone();
            cfg.model.id.push_str("-other");
            runner = AgentRunner::new(cfg);
        }
        host.turn_runner = Some(runner);
        host.state.turn_finished_seen = false;
        let child = (scenario == "child").then(Uuid::new_v4);
        if let Some(id) = child {
            host.turn_children.insert(id);
        }
        let reply = ask(&mut host, scenario != "standalone", action, path, child).await;
        draw(&mut host);
        if scenario == "note" {
            key(&mut host, KeyCode::Char('r')).await;
            assert!(draw(&mut host).contains("Deny with note"));
        } else if scenario == "arrows" {
            key(&mut host, KeyCode::Right).await;
            draw(&mut host);
            assert!(host.state.permission_selection.is_some());
        }
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(host.reviewed_read_decline(esc), None, "{scenario}");
        assert!(!reply.is_finished());
        reply.abort();
        assert!(reply.await.unwrap_err().is_cancelled());
        provider.shutdown();
    }
}

#[tokio::test]
async fn model_permission_stop_keeps_the_remote_and_delegation_choices_unchanged() {
    use crossterm::event::KeyEventKind::Press;
    use PermissionAction::{Mcp, Subagent};
    for (action, target) in [(Mcp, "fixture_scan"), (Subagent, "explore: sample")] {
        for response in [None, Some(KeyCode::Esc), Some(KeyCode::Char('n'))] {
            let (provider, _fixture, mut host) = fixture().await;
            host.turn_runner = Some(host.runner.clone());
            host.state.turn_finished_seen = false;
            host.state.view.mouse_capture = true;
            let wait = ask(&mut host, true, action, target, None).await;
            let frame = draw(&mut host);
            assert!(
                frame.contains("Ctrl+C Stop") && frame.contains("R Deny with note"),
                "{frame}"
            );
            assert!(!host.state.offers_permission_click());
            assert!(host
                .state
                .permission_menu(ratatui::layout::Size::new(88, 20))
                .is_none());
            if let Some(code) = response {
                key(&mut host, code).await;
                assert_eq!(finish(wait).await, (PermissionDecision::Deny, None));
                assert!(!host.runner.is_cancelled() && !host.state.cancelling);
            } else {
                interrupt(&mut host, Press).await;
                assert!(host.runner.is_cancelled() && host.state.cancelling);
                assert!(!wait.is_finished());
                assert!(host
                    .state
                    .pending_permission
                    .as_ref()
                    .unwrap()
                    .answered
                    .is_none());
                wait.abort();
                assert!(wait.await.unwrap_err().is_cancelled());
            }
            provider.shutdown();
        }
    }
}

#[tokio::test]
async fn model_permission_stop_refuses_standalone_child_and_special_requests() {
    use crossterm::event::KeyEventKind::Press;
    use PermissionAction::{Mcp, Subagent};
    for (action, target, origin) in [
        (Mcp, "fixture_scan", "standalone"),
        (Mcp, "fixture_scan", "child"),
        (Subagent, "explore: sample", "standalone"),
        (Mcp, "fixture_scan", "worker"),
        (Subagent, "explore: sample", "shell"),
        (Subagent, "session://interrupt/other", "model"),
        (Subagent, "classify:openai/gpt-6-luna", "model"),
        (Mcp, "fixture_scan", "no owner at admission"),
    ] {
        let (provider, _fixture, mut host) = fixture().await;
        if origin != "no owner at admission" {
            host.turn_runner = Some(host.runner.clone());
        }
        host.state.turn_finished_seen = false;
        let child = (origin == "child").then(Uuid::new_v4);
        if let Some(id) = child {
            host.turn_children.insert(id);
        }
        let wait = ask(&mut host, origin != "standalone", action, target, child).await;
        match origin {
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "shell" => host.state.user_shell = crate::tui::state::UserShell::Editing,
            "no owner at admission" => host.turn_runner = Some(host.runner.clone()),
            _ => {}
        }
        assert!(!draw(&mut host).contains("Ctrl+C Stop"), "{origin}");
        interrupt(&mut host, Press).await;
        assert!(
            !host.state.cancelling && !host.runner.is_cancelled(),
            "{origin}"
        );
        assert!(!wait.is_finished(), "{origin}");
        wait.abort();
        assert!(wait.await.unwrap_err().is_cancelled());
        provider.shutdown();
    }
}

#[tokio::test]
async fn model_permission_stop_freezes_the_requester_and_the_pending_engine() {
    use crossterm::event::KeyEventKind::Press;
    for replace_engine in [false, true] {
        let (provider, fixture, mut host) = fixture().await;
        host.turn_runner = Some(host.runner.clone());
        host.state.turn_finished_seen = false;
        let wait = ask(&mut host, true, PermissionAction::Mcp, "fixture_scan", None).await;
        assert!(draw(&mut host).contains("Ctrl+C Stop"));
        let request = host
            .state
            .pending_permission
            .as_ref()
            .unwrap()
            .request
            .clone();
        let mut duplicate = None;
        if replace_engine {
            // Recreate the exact request, even its ID, in another live broker.
            let other = test_host(&fixture).await;
            let engine = other.runtime.permission_engine.clone();
            let id = request.id;
            let tx = engine.clone();
            duplicate = Some(tokio::spawn(
                async move { tx.request_for_tool(request).await },
            ));
            tokio::time::timeout(Duration::from_secs(4), async {
                while !engine.can_deny_with_feedback(id, host.session_id) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            host.runtime.permission_engine = engine;
        } else {
            let mut cfg = host.runner.config().clone();
            cfg.permission_requester =
                std::sync::Arc::new(opencode_core::agent::AllowAllPermissionRequester);
            host.turn_runner = Some(AgentRunner::new(cfg));
        }
        interrupt(&mut host, Press).await;
        assert!(!host.state.cancelling && !host.turn_runner.as_ref().unwrap().is_cancelled());
        assert!(!wait.is_finished());
        if let Some(duplicate) = duplicate {
            assert!(!duplicate.is_finished());
            duplicate.abort();
            assert!(duplicate.await.unwrap_err().is_cancelled());
        }
        wait.abort();
        assert!(wait.await.unwrap_err().is_cancelled());
        provider.shutdown();
    }
}

#[tokio::test]
async fn permission_stop_needs_a_fresh_key_and_a_live_painted_foreground_owner() {
    use crossterm::event::KeyEventKind::{Press, Release, Repeat};
    let (provider, _fixture, mut host) = fixture().await;
    host.turn_runner = Some(host.runner.clone());
    host.state.turn_finished_seen = false;
    let reply = start(&mut host, true).await;
    interrupt(&mut host, Press).await;
    assert!(!host.state.cancelling);
    for (width, height) in [
        (88, 20),
        (50, 14),
        (37, 20),
        (36, 20),
        (35, 20),
        (34, 20),
        (26, 8),
    ] {
        let frame = fork_picker::draw(&mut host, width, height);
        if width >= 35 {
            assert!(frame.contains("permission required"), "{frame}");
        } else {
            assert!(frame.contains("Access"), "{frame}");
        }
        assert!(frame.contains("Ctrl+C Stop"), "{frame}");
        assert!(frame.contains("deny"), "{frame}");
    }
    let request = host.state.pending_permission.as_ref().unwrap().request.id;
    for kind in [Repeat, Release] {
        interrupt(&mut host, kind).await;
        assert!(!host.state.cancelling);
    }
    let tiny = fork_picker::draw(&mut host, 24, 7);
    assert!(!tiny.contains("Ctrl+C Stop"));
    interrupt(&mut host, Press).await;
    assert!(!host.state.cancelling);
    draw(&mut host);
    interrupt(&mut host, Press).await;
    assert!(host.state.cancelling && host.turn_runner.as_ref().unwrap().is_cancelled());
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert!(!host.state.quit_armed);
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.runtime.permission_engine.is_prompt_pending(request));
    assert!(!reply.is_finished());
    assert!(!draw(&mut host).contains("Ctrl+C Stop"));
    // The mock tool is independent of the runner and owns its own future.
    reply.abort();
    assert!(reply.await.unwrap_err().is_cancelled());
    provider.shutdown();
}

#[tokio::test]
async fn permission_stop_ignores_expired_delegated_and_replaced_requests() {
    use crossterm::event::KeyEventKind::Press;
    for changed in [
        "standalone",
        "worker",
        "job",
        "session",
        "workspace",
        "target",
        "settled",
        "runner",
        "resolved",
    ] {
        let (provider, _fixture, mut host) = fixture().await;
        host.turn_runner = Some(host.runner.clone());
        host.state.turn_finished_seen = false;
        let reply = start(&mut host, changed != "standalone").await;
        let request = host.state.pending_permission.as_ref().unwrap().request.id;
        let frame = draw(&mut host);
        match changed {
            "standalone" => assert!(!frame.contains("Ctrl+C Stop")),
            "worker" => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .session_id = Uuid::new_v4();
                assert!(!draw(&mut host).contains("Ctrl+C Stop"));
            }
            "job" => host.active_job = Some(43),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root.push("other"),
            "target" => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "next".into()
            }
            "settled" => host.state.turn_finished_seen = true,
            "runner" => host.turn_runner = None,
            _ => assert!(
                host.runtime
                    .permission_engine
                    .respond(request, PermissionDecision::Deny)
                    .await
            ),
        }
        interrupt(&mut host, Press).await;
        assert!(
            !host.runner.is_cancelled() && !host.state.cancelling,
            "{changed}"
        );
        assert_eq!(host.state.composer.text(), "unsent draft");
        if changed != "resolved" {
            assert!(!reply.is_finished());
            assert!(
                host.runtime
                    .permission_engine
                    .respond(request, PermissionDecision::Deny)
                    .await
            );
        }
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        provider.shutdown();
    }
}
pub(super) async fn finish(wait: Response) -> (PermissionDecision, Option<String>) {
    tokio::time::timeout(Duration::from_secs(4), wait)
        .await
        .unwrap()
        .unwrap()
}
pub(super) async fn fixture() -> (MockAnthropic, TuiFixture, Host) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nedit='ask'\n");
    let host = test_host(&fixture).await;
    (provider, fixture, host)
}

#[tokio::test]
async fn permission_note_keeps_approval_keys_literal_and_needs_a_fresh_visible_review() {
    let (provider, _fixture, mut host) = fixture().await;
    let reply = begin(&mut host).await;
    for c in "yanr".chars() {
        key(&mut host, KeyCode::Char(c)).await;
    }
    paste(&mut host, " 資x").await;
    key(&mut host, KeyCode::Left).await;
    key(&mut host, KeyCode::Delete).await;
    key(&mut host, KeyCode::Backspace).await;
    paste(&mut host, "see résumé").await;
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    assert!(!format!("{:?}", host.state.permission_note).contains("résumé"));
    assert!(draw(&mut host).contains("yanr see résumé"));
    host.handle_terminal_event(Event::Resize(24, 7)).await;
    key(&mut host, KeyCode::Enter).await;
    assert!(fork_picker::draw(&mut host, 24, 7).contains("Resize"));
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    draw(&mut host);
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(!draw(&mut host).contains("résumé"));
    paste(&mut host, "bad").await;
    host.handle_terminal_event(Event::FocusGained).await;
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    assert!(draw(&mut host).contains("Enter Deny and send"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        finish(reply).await,
        (PermissionDecision::Deny, Some("yanr see résumé".into()))
    );
    assert_eq!(host.state.composer.text(), "unsent draft");
    provider.shutdown();
}

#[tokio::test]
async fn permission_note_rejects_invalid_paste_oversize_clipping_and_saved_keys() {
    let (provider, fixture, mut host) = fixture().await;
    let reply = begin(&mut host).await;
    for input in ["ok\nallow", "a\u{202e}b", "❄".repeat(171).as_str()] {
        paste(&mut host, "FIRST").await;
        paste(&mut host, input).await;
        assert!(draw(&mut host).contains("Ctrl+U"));
        key(&mut host, KeyCode::Enter).await;
        assert!(!reply.is_finished());
        clear(&mut host).await;
    }
    paste(&mut host, &"w".repeat(512)).await;
    let small = fork_picker::draw(&mut host, 42, 8);
    assert!(
        small.contains("Shorten") && !small.contains("Deny and send"),
        "{small}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    clear(&mut host).await;
    paste(&mut host, "blocked-test-value").await;
    draw(&mut host);
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", "blocked-test-value")
        .unwrap();
    key(&mut host, KeyCode::Enter).await;
    let page = draw(&mut host);
    assert!(page.contains("Cannot send safely") && !page.contains("blocked-test-value"));
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Char('y')).await;
    key(&mut host, KeyCode::Char('n')).await;
    assert!(!reply.is_finished());
    assert!(draw(&mut host).contains("permission required"));
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
    provider.shutdown();
}

#[tokio::test]
async fn permission_note_stays_closed_after_a_job_request_or_owner_changes() {
    for changed in ["job", "session", "target", "cancel", "resolved"] {
        let (provider, _fixture, mut host) = fixture().await;
        let reply = begin(&mut host).await;
        paste(&mut host, "FIRST_OWNER").await;
        draw(&mut host);
        let request = host.state.pending_permission.as_ref().unwrap().request.id;
        match changed {
            "job" => host.active_job = Some(43),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "target" => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "next".into()
            }
            "cancel" => host.state.cancelling = true,
            _ => {
                assert!(
                    host.runtime
                        .permission_engine
                        .respond(request, PermissionDecision::Deny)
                        .await
                );
            }
        }
        key(&mut host, KeyCode::Enter).await;
        let page = draw(&mut host);
        assert!(
            page.contains("Request closed") && !page.contains("FIRST_OWNER"),
            "{changed} {page}"
        );
        for c in "yan".chars() {
            key(&mut host, KeyCode::Char(c)).await;
        }
        assert_eq!(host.state.composer.text(), "unsent draft");
        if changed != "resolved" {
            assert!(!reply.is_finished());
            assert!(
                host.runtime
                    .permission_engine
                    .respond(request, PermissionDecision::Deny)
                    .await
            );
        }
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        provider.shutdown();
    }
}

#[tokio::test]
async fn permission_note_never_offered_to_standalone_permission_requests() {
    let (provider, _fixture, mut host) = fixture().await;
    let reply = start(&mut host, false).await;
    assert!(!draw(&mut host).contains("Deny with note"));
    key(&mut host, KeyCode::Char('r')).await;
    assert!(host.state.permission_note.is_none());
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Char('n')).await;
    assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
    provider.shutdown();
}

#[tokio::test]
async fn rule_preview_matches_the_installed_literal_and_never_answers_for_you() {
    let (provider, _fixture, mut host) = fixture().await;
    host.turn_runner = Some(host.runner.clone());
    host.state.turn_finished_seen = false;
    let engine = host.runtime.permission_engine.clone();
    let initial = engine.rules().len();
    let target = "src\\a  b*[x]?\t\n\u{202e} ";
    let reply = ask(&mut host, true, PermissionAction::Read, target, None).await;
    key(&mut host, KeyCode::Char('p')).await;
    assert!(!host.state.previewing_rule());
    assert!(draw(&mut host).contains("P Preview rule"));
    key(&mut host, KeyCode::Right).await;
    draw(&mut host);
    key(&mut host, KeyCode::Enter).await;
    let confirmation = draw(&mut host);
    assert!(
        confirmation.contains("P Preview rule") && confirmation.contains("S Save and run"),
        "{confirmation}"
    );
    key(&mut host, KeyCode::Char('p')).await;
    key(&mut host, KeyCode::Char('s')).await;
    let preview = draw(&mut host);
    assert!(
        preview.contains("Project rule")
            && preview.contains("Pattern (escaped)")
            && preview.contains("Esc Back"),
        "{preview}"
    );
    assert!(
        !preview.contains("allow once") && !preview.contains("Save and run"),
        "{preview}"
    );
    assert!(
        preview.contains(r#""src/a  b[*][[]x[]][?]\t\n\u{202e} ""#),
        "{preview}"
    );
    let view = host.state.permission_view.unwrap();
    assert!(view.menu.is_none() && view.choices.is_none() && !view.review_complete);
    for code in [
        KeyCode::Enter,
        KeyCode::Right,
        KeyCode::Char('s'),
        KeyCode::Char('r'),
        KeyCode::Char('y'),
        KeyCode::Char('a'),
        KeyCode::Char('n'),
    ] {
        key(&mut host, code).await;
        assert!(host.state.previewing_rule());
        assert!(!reply.is_finished());
        assert!(host.state.permission_note.is_none());
    }
    assert_eq!(engine.rules().len(), initial);
    key(&mut host, KeyCode::Esc).await;
    assert!(!host.state.previewing_rule());
    for code in ['s', 'a', 'y'] {
        key(&mut host, KeyCode::Char(code)).await;
    }
    assert!(!reply.is_finished());
    assert!(host.state.permission_selection.is_none());
    assert!(draw(&mut host).contains("P Preview rule"));
    key(&mut host, KeyCode::Char('a')).await;
    assert_eq!(finish(reply).await, (PermissionDecision::AllowAlways, None));
    let rules = engine.rules();
    assert_eq!(rules.len(), initial + 1);
    assert!(preview.contains(&format!("{:?}", rules.last().unwrap().pattern)));
    assert_eq!(host.state.composer.text(), "unsent draft");
    provider.shutdown();
}

#[tokio::test]
async fn rule_preview_can_scroll_the_entire_pattern_and_does_not_review_the_original() {
    use crossterm::event::{KeyEventKind, MouseEventKind};
    let (provider, _fixture, mut host) = fixture().await;
    host.turn_runner = Some(host.runner.clone());
    host.state.turn_finished_seen = false;
    let path = format!("BEGIN/{}/END", "unicode 文 * /".repeat(160));
    let reply = ask(&mut host, true, PermissionAction::Glob, &path, None).await;
    let page = fork_picker::draw(&mut host, 48, 12);
    assert!(page.contains("P Preview rule"), "{page}");
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('p'),
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(!host.state.previewing_rule());
    key(&mut host, KeyCode::Char('p')).await;
    let page = fork_picker::draw(&mut host, 48, 12);
    assert!(
        page.contains("BEGIN") && !page.contains("END") && page.contains("PgUp/Dn"),
        "{page}"
    );
    host.state.scroll_permission(MouseEventKind::ScrollDown);
    assert!(host.state.permission_view.unwrap().offset > 0);
    let _ = fork_picker::draw(&mut host, 48, 12);
    key(&mut host, KeyCode::End).await;
    let last = fork_picker::draw(&mut host, 48, 12);
    assert!(last.contains("END") && !last.contains("BEGIN"), "{last}");
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(host.state.permission_fullscreen());
    assert!(fork_picker::draw(&mut host, 40, 10).contains("END"));
    key(&mut host, KeyCode::Home).await;
    let _ = draw(&mut host);
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    let tiny = fork_picker::draw(&mut host, 22, 6);
    assert!(tiny.contains("Esc Back"), "{tiny}");
    key(&mut host, KeyCode::Esc).await;
    assert!(!host.state.previewing_rule());
    assert!(host.state.permission_view.is_none());
    key(&mut host, KeyCode::Char('a')).await;
    assert!(!reply.is_finished());
    let page = draw(&mut host);
    assert!(page.contains("BEGIN") && !page.contains("END"), "{page}");
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    key(&mut host, KeyCode::Char('n')).await;
    assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
    provider.shutdown();
}

#[tokio::test]
async fn rule_preview_excludes_standalone_delegated_one_time_and_stale_requests() {
    for which in ["standalone", "child", "once", "stale", "note"] {
        let (provider, _fixture, mut host) = fixture().await;
        host.turn_runner = Some(host.runner.clone());
        host.state.turn_finished_seen = false;
        let child = (which == "child").then(Uuid::new_v4);
        if let Some(id) = child {
            host.turn_children.insert(id);
        }
        let path = if which == "once" {
            "history://earlier"
        } else {
            "file.txt"
        };
        let reply = ask(
            &mut host,
            which != "standalone",
            PermissionAction::Read,
            path,
            child,
        )
        .await;
        let first = draw(&mut host);
        if which == "note" {
            key(&mut host, KeyCode::Char('r')).await;
            assert!(draw(&mut host).contains("Deny with note"));
        } else if which == "stale" {
            host.active_job = Some(45);
        } else {
            assert!(!first.contains("P Preview rule"), "{which}: {first}");
        }
        key(&mut host, KeyCode::Char('p')).await;
        assert!(!host.state.previewing_rule(), "{which}");
        assert!(!reply.is_finished());
        reply.abort();
        assert!(reply.await.unwrap_err().is_cancelled());
        provider.shutdown();
    }
}
