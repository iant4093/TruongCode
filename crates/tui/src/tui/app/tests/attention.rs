use super::*;
use crate::tui::display::{Bell, Setting, TerminalStatus, TranscriptDisplay};
use crate::tui::tabs::TerminalResult;
use crate::tui::terminal::attention::{Alert, Pulse};
use crate::tui::terminal::program_status::State as ProgramState;
use opencode_core::{PermissionAction, PermissionRequest};

fn turn(host: &mut Host) {
    host.state.view.bell = Bell::Always;
    prepare_queue_job(host);
    host.state.live_tab_job = host.active_job;
}

fn permission(host: &Host) -> PermissionRequest {
    PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "private path".into(),
        description: Some("private reason".into()),
    }
}

fn ask(host: &mut Host, request: &PermissionRequest) {
    host.handle_agent_event(AgentEvent::PermissionRequested {
        request: request.clone(),
    });
}

fn resolve(host: &mut Host, request: &PermissionRequest) {
    host.handle_agent_event(AgentEvent::PermissionResolved {
        request_id: request.id,
        decision: PermissionDecision::Allow,
    });
}

#[tokio::test]
async fn terminal_bell_is_opt_in_searchable_and_uses_only_trusted_display_preferences() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("tui-view.json", r#"{"bell":"always"}"#);
    let mut host = test_host(&f).await;
    assert_eq!(host.state.view.bell, Bell::Off);
    let path = f.paths.data_dir.join("tui-view.json");
    submit_draft(&mut host, "/settings notifications").await;
    assert!(!path.exists());
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::Bell))
    );
    for mode in [Bell::Unfocused, Bell::Always, Bell::Off] {
        assert!(fork_picker::draw(&mut host, 104, 26).contains("Terminal bell"));
        super::display::press(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.view.bell, mode);
        assert_eq!(TranscriptDisplay::load(&f.paths.data_dir).bell, mode);
    }
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("bell") && !saved.contains("notifications"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_consumes_fifo_permissions_and_suppresses_duplicates_and_refocus() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    turn(&mut host);
    let first = permission(&host);
    let next = permission(&host);
    ask(&mut host, &first);
    ask(&mut host, &next);
    assert!(host.take_bell(true));
    for _ in 0..8 {
        assert!(!host.take_bell(true));
    }
    resolve(&mut host, &first);
    assert!(host.take_bell(true));
    assert!(!host.take_bell(true));
    resolve(&mut host, &next);
    ask(&mut host, &first);
    assert!(!host.take_bell(true));
    resolve(&mut host, &first);
    let muted = permission(&host);
    ask(&mut host, &muted);
    assert!(!host.take_bell(false));
    assert!(!host.take_bell(true));
    resolve(&mut host, &muted);
    let retracted = permission(&host);
    ask(&mut host, &retracted);
    resolve(&mut host, &retracted);
    ask(&mut host, &retracted);
    assert!(!host.take_bell(true));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_only_completes_once_for_authoritative_success() {
    let provider = MockAnthropic::start().await;
    for case in [
        "ok",
        "cancel",
        "failed",
        "denied",
        "limit",
        "turned off",
        "stale job",
        "old owner",
        "replaced project",
        "archive",
        "mini",
        "child",
        "runner cancelled",
        "superseded",
        "quit",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        turn(&mut host);
        let mut event = synthetic_turn(&host, TurnStopReason::Completed);
        match case {
            "ok" => {}
            "cancel" => event = synthetic_turn(&host, TurnStopReason::Cancelled),
            "failed" => {
                event = Background::Turn {
                    job_id: host.job_seq,
                    result: Err(AgentError::Storage("dummy".into())),
                }
            }
            "limit" => event = synthetic_turn(&host, TurnStopReason::MaxSteps),
            "denied" => host.runtime.permission_tracker.record_denial(),
            "turned off" => host.state.view.bell = Bell::Off,
            "stale job" => host.active_job = Some(9),
            "old owner" => host.state.session_id = Some(Uuid::new_v4()),
            "replaced project" => host.state.workspace_root.push("changed"),
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
            }
            "mini" => host.options.mini_scrollback = true,
            "child" => host.state.worker_parent = Some(Uuid::new_v4()),
            "runner cancelled" => host.turn_runner.as_ref().unwrap().cancel(),
            "superseded" => {}
            "quit" => host.quitting = true,
            _ => unreachable!(),
        }
        host.handle_background(event).await;
        if case == "superseded" {
            turn(&mut host);
        }
        assert_eq!(host.take_bell(true), case == "ok", "{case}");
        assert!(!host.take_bell(true), "{case}");
        if case == "ok" {
            host.handle_background(synthetic_turn(&host, TurnStopReason::Completed))
                .await;
            assert!(!host.take_bell(true));
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_bell_hidden_question_and_foreground_completion_never_replay_on_switch() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("ask", "question", &question_args_one()),
        text_sse("right"),
        text_sse("left"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.bell = Bell::Always;
    let left = host.session_id;
    submit_draft(&mut host, "first turn").await;
    let right = super::live_turns::new_tab(&mut host).await;
    super::live_turns::wait_for_tab(&mut host, left, true).await;
    assert!(host.take_bell(true));
    assert!(!host.take_bell(true));
    submit_draft(&mut host, "second turn").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.take_bell(true));
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, left);
    assert!(host.state.pending_question.is_some());
    assert!(!host.take_bell(true));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.take_bell(true));
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, right, "{}", rendered_screen(&host.state));
    assert!(!host.take_bell(true));
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_hidden_completion_is_coalesced_and_revalidated_before_delivery() {
    let provider = MockAnthropic::start().await;
    for archived in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.view.bell = Bell::Always;
        let left = host.session_id;
        submit_draft(&mut host, "run in background").await;
        let right = super::live_turns::new_tab(&mut host).await;
        super::live_turns::wait_for_tab(&mut host, left, false).await;
        if archived {
            host.runtime
                .repository
                .set_session_archived(left, true)
                .unwrap();
        }
        assert_eq!(host.take_bell(true), !archived);
        assert!(!host.take_bell(true));
        assert_eq!(host.session_id, right);
    }
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_simultaneous_completions_ring_once_before_tab_changes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.bell = Bell::Always;
    let left = host.session_id;
    submit_draft(&mut host, "left").await;
    let right = super::live_turns::new_tab(&mut host).await;
    submit_draft(&mut host, "right").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    super::live_turns::wait_for_tab(&mut host, left, false).await;
    assert_eq!(host.bells.finished, Some((right, host.job_seq)));
    assert_eq!(
        host.bells.hidden,
        [(
            left,
            Pulse {
                ring: true,
                alert: None
            }
        )]
    );
    assert!(host.take_bell(true));
    assert!(!host.take_bell(true));
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, left);
    assert!(!host.take_bell(true));
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_cancelled_or_stale_requests_cannot_replay() {
    let provider = MockAnthropic::start().await;
    for case in [
        "cancelled",
        "answered",
        "stale turn",
        "archive",
        "wrong owner",
        "quit",
        "off",
        "lost project",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        turn(&mut host);
        let request = permission(&host);
        ask(&mut host, &request);
        match case {
            "cancelled" => host.state.cancelling = true,
            "answered" => {
                host.state.pending_permission.as_mut().unwrap().answered =
                    Some(PermissionDecision::Deny)
            }
            "stale turn" => host.active_job = Some(host.job_seq + 1),
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
            }
            "wrong owner" => host.state.session_id = Some(Uuid::new_v4()),
            "quit" => host.quitting = true,
            "off" => host.state.view.bell = Bell::Off,
            "lost project" => host.state.workspace_root.push("changed"),
            _ => unreachable!(),
        }
        assert!(!host.take_bell(true), "{case}");
        host.state.view.bell = Bell::Always;
        host.state.cancelling = false;
        host.runtime
            .repository
            .set_session_archived(host.session_id, false)
            .unwrap();
        assert!(!host.take_bell(true), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_bell_queued_prompts_only_ring_when_the_last_turn_finishes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.bell = Bell::Always;
    submit_draft(&mut host, "first").await;
    queue_text(&mut host, "second").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.state.busy);
    assert!(!host.take_bell(true));
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.take_bell(true));
    assert!(!host.take_bell(true));
    provider.shutdown();
}

#[tokio::test]
async fn program_status_is_local_and_opt_in_and_excludes_cancelled_or_stale_owners() {
    use crate::tui::tabs::RunState;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("tui-view.json", r#"{"terminal_status":true}"#);
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state.view.terminal_status,
        TerminalStatus::Activity(false)
    );
    submit_draft(&mut host, "/settings 7501").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::TerminalStatus))
    );
    for (key, enabled) in [
        (KeyCode::Right, TerminalStatus::Activity(true)),
        (KeyCode::Left, TerminalStatus::Activity(false)),
        (KeyCode::Left, TerminalStatus::Results),
        (KeyCode::Right, TerminalStatus::Activity(false)),
        (KeyCode::Right, TerminalStatus::Activity(true)),
        (KeyCode::Right, TerminalStatus::Results),
        (KeyCode::Right, TerminalStatus::Activity(false)),
    ] {
        assert!(fork_picker::draw(&mut host, 104, 26).contains("Terminal status"));
        super::display::press(&mut host, key).await;
        assert_eq!(host.state.view.terminal_status, enabled);
        assert_eq!(
            TranscriptDisplay::load(&f.paths.data_dir).terminal_status,
            enabled
        );
    }
    let path = f.paths.data_dir.join("tui-view.json");
    assert!(!std::fs::read_to_string(path)
        .unwrap()
        .contains("terminal_status"));
    super::display::press(&mut host, KeyCode::Esc).await;
    assert!(host.program_activity().is_empty());
    turn(&mut host);
    let tab = host.state.tabs.find(host.session_id).unwrap().identity();
    assert_eq!(host.program_activity(), [(tab, RunState::Running)]);
    let request = permission(&host);
    ask(&mut host, &request);
    assert_eq!(host.program_activity(), [(tab, RunState::Permission)]);
    resolve(&mut host, &request);
    assert_eq!(host.program_activity(), [(tab, RunState::Running)]);
    host.state.cancelling = true;
    assert!(host.program_activity().is_empty());
    host.state.cancelling = false;
    host.state.live_tab_job = None;
    assert!(host.program_activity().is_empty());
    host.options.mini_replay = Some(0);
    assert_eq!(host.program_activity(), [(tab, RunState::Running)]);
    assert!(!host.bell_turn(host.job_seq));
    host.options.mini_scrollback = true;
    assert!(host.program_activity().is_empty());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn program_results_require_unseen_authoritative_outcomes_and_die_on_focus() {
    let provider = MockAnthropic::start().await;
    for case in [
        "success",
        "failure",
        "error",
        "denied",
        "limit",
        "cancel",
        "cancelled runner",
        "later",
        "activity",
        "focused",
        "archived",
        "moved",
        "worker",
        "stale job",
        "scrollback",
        "mini",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let owner = host.state.tabs.find(host.session_id).unwrap().identity();
        host.state.view.terminal_status = TerminalStatus::Results;
        turn(&mut host);
        let mut event = synthetic_turn(&host, TurnStopReason::Completed);
        let expected = match case {
            "failure" => {
                event = Background::Turn {
                    job_id: host.job_seq,
                    result: Err(AgentError::Storage("private".into())),
                };
                Some(TerminalResult::Error)
            }
            "error" => {
                event = synthetic_turn(&host, TurnStopReason::Error);
                Some(TerminalResult::Error)
            }
            "success" => Some(TerminalResult::Done),
            "mini" => {
                host.options.mini_replay = Some(0);
                host.state.live_tab_job = None;
                Some(TerminalResult::Done)
            }
            "denied" => {
                host.runtime.permission_tracker.record_denial();
                None
            }
            "limit" => {
                event = synthetic_turn(&host, TurnStopReason::MaxSteps);
                None
            }
            "cancel" => {
                event = synthetic_turn(&host, TurnStopReason::Cancelled);
                None
            }
            "cancelled runner" => {
                host.turn_runner.as_ref().unwrap().cancel();
                None
            }
            "activity" => {
                host.state.view.terminal_status = TerminalStatus::Activity(true);
                None
            }
            "worker" => {
                host.state.worker_parent = Some(Uuid::new_v4());
                None
            }
            "scrollback" => {
                host.options.mini_scrollback = true;
                None
            }
            "later" | "archived" | "moved" | "stale job" | "focused" => None,
            _ => unreachable!(),
        };
        host.handle_background(event).await;
        match case {
            "activity" => host.state.view.terminal_status = TerminalStatus::Results,
            "archived" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
            }
            "moved" => host.state.workspace_root.push("changed"),
            "stale job" => host.job_seq += 1,
            "later" => {
                assert!(host.program_reports(false, true).is_empty());
            }
            _ => {}
        }
        let expected = expected
            .map(|value| (owner, ProgramState::Unseen(value)))
            .into_iter()
            .collect::<Vec<_>>();
        assert_eq!(
            host.program_reports(true, case != "focused"),
            expected,
            "{case}"
        );
        assert_eq!(host.program_reports(true, true), expected, "{case}");
        assert!(host.program_reports(true, false).is_empty(), "{case}");
        assert!(host.program_reports(true, true).is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn program_results_only_survive_while_hidden_and_unread_in_this_project() {
    use crate::tui::state::TabAction;
    let provider = MockAnthropic::start().await;
    for case in ["visit", "close", "disable", "archive"] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.view.terminal_status = TerminalStatus::Results;
        let left = host.session_id;
        let owner = host.state.tabs.find(left).unwrap().identity();
        submit_draft(&mut host, "hidden run").await;
        let right = super::live_turns::new_tab(&mut host).await;
        super::live_turns::wait_for_tab(&mut host, left, false).await;
        assert_eq!(
            host.program_reports(true, false),
            [(owner, ProgramState::Unseen(TerminalResult::Done))],
            "{case}"
        );
        match case {
            "visit" => {
                host.tab_action(right, TabAction::Select(left)).await;
                assert_eq!(host.session_id, left);
            }
            "close" => host.state.tabs.close(left),
            "disable" => {
                host.state.view.terminal_status = TerminalStatus::Activity(true);
            }
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(left, true)
                    .unwrap();
            }
            _ => unreachable!(),
        }
        assert!(host.program_reports(true, false).is_empty(), "{case}");
        host.state.view.terminal_status = TerminalStatus::Results;
        host.runtime
            .repository
            .set_session_archived(left, false)
            .unwrap();
        host.state.tabs.mark_unread(left);
        assert!(host.program_reports(true, true).is_empty(), "{case}");
    }
    provider.shutdown();
}

#[tokio::test]
async fn desktop_alerts_must_be_enabled_locally_and_can_be_disabled_without_touching_bell_or_status(
) {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("tui-view.json", r#"{"desktop_alerts":true}"#);
    let mut host = test_host(&f).await;
    let path = f.paths.data_dir.join("tui-view.json");
    assert!(!host.state.view.desktop_alerts);
    submit_draft(&mut host, "/settings osc 9").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::DesktopAlerts))
    );
    assert!(!path.exists());
    for enabled in [true, false] {
        assert!(fork_picker::draw(&mut host, 104, 26).contains("Desktop alerts"));
        super::display::press(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.view.desktop_alerts, enabled);
        let saved = TranscriptDisplay::load(&f.paths.data_dir);
        assert_eq!(saved.desktop_alerts, enabled);
        assert_eq!(saved.bell, Bell::Off);
        assert_eq!(saved.terminal_status, TerminalStatus::Activity(false));
        assert_eq!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("desktop_alerts"),
            enabled
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn desktop_permission_alerts_are_consumed_once_even_muted_and_never_cross_turns() {
    let provider = MockAnthropic::start().await;
    for mode in [
        "full",
        "mini",
        "scrollback",
        "muted",
        "handoff",
        "stale",
        "worker",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        turn(&mut host);
        let normal = matches!(mode, "full" | "mini");
        host.state.view.bell = Bell::Off;
        host.state.view.desktop_alerts = mode != "muted";
        if matches!(mode, "mini" | "scrollback") {
            host.options.mini_replay = Some(1);
            host.options.mini_scrollback = mode == "scrollback";
            host.state.live_tab_job = None;
        }
        let one = permission(&host);
        let two = permission(&host);
        ask(&mut host, &one);
        ask(&mut host, &two);
        if mode == "stale" {
            host.job_seq += 1;
        }
        if mode == "worker" {
            host.state.worker_parent = Some(Uuid::new_v4());
        }
        let got = host.take_attention(mode != "handoff", true);
        assert_eq!(
            got,
            Pulse {
                ring: false,
                alert: normal.then_some(Alert::Input)
            },
            "{mode}"
        );
        host.state.view.desktop_alerts = true;
        assert_eq!(host.take_attention(true, true), Pulse::default(), "{mode}");
        if normal {
            resolve(&mut host, &one);
            assert_eq!(host.take_attention(true, true).alert, Some(Alert::Input));
            assert_eq!(host.take_attention(true, true), Pulse::default());
            resolve(&mut host, &two);
            ask(&mut host, &one);
            assert_eq!(host.take_attention(true, true), Pulse::default());
        }
    }
    provider.shutdown();
}

#[tokio::test]
async fn desktop_outcomes_are_one_shot_and_preserve_only_explicit_unseen_status() {
    let provider = MockAnthropic::start().await;
    for case in [
        "success", "error", "failed", "both", "focused", "denied", "cancel", "stale", "archived",
        "moved", "handoff", "worker", "mini",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let owner = host.state.tabs.find(host.session_id).unwrap().identity();
        turn(&mut host);
        host.state.view.bell = Bell::Off;
        host.state.view.desktop_alerts = true;
        let both = matches!(case, "both" | "focused");
        if both {
            host.state.view.terminal_status = TerminalStatus::Results;
        }
        let mut event = synthetic_turn(&host, TurnStopReason::Completed);
        let expected = match case {
            "success" | "both" | "focused" => Some(Alert::Done),
            "error" => {
                event = synthetic_turn(&host, TurnStopReason::Error);
                Some(Alert::Failed)
            }
            "failed" => {
                event = Background::Turn {
                    job_id: host.job_seq,
                    result: Err(AgentError::Storage("PRIVATE".into())),
                };
                Some(Alert::Failed)
            }
            "mini" => {
                host.options.mini_replay = Some(1);
                host.state.live_tab_job = None;
                Some(Alert::Done)
            }
            "worker" => {
                host.state.worker_parent = Some(Uuid::new_v4());
                None
            }
            "denied" => {
                host.runtime.permission_tracker.record_denial();
                None
            }
            "cancel" => {
                event = synthetic_turn(&host, TurnStopReason::Cancelled);
                None
            }
            "stale" | "archived" | "moved" | "handoff" => None,
            _ => unreachable!(),
        };
        host.handle_background(event).await;
        match case {
            "archived" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
            }
            "moved" => host.state.workspace_root.push("changed"),
            "stale" => host.job_seq += 1,
            _ => {}
        }
        let blurred = case != "focused";
        // The screen discards a focused pulse. The host must still consume it.
        assert_eq!(
            host.take_attention(case != "handoff", blurred),
            Pulse {
                ring: false,
                alert: expected
            },
            "{case}"
        );
        assert_eq!(host.take_attention(true, true), Pulse::default(), "{case}");
        let status = host.program_reports(both, blurred);
        if case == "both" {
            assert_eq!(
                status,
                [(owner, ProgramState::Unseen(TerminalResult::Done))]
            );
        } else {
            assert!(status.is_empty(), "{case}");
        }
    }
    provider.shutdown();
}

#[tokio::test]
async fn parked_alerts_revalidate_owner_and_coalesce_with_more_urgent_visible_input() {
    let provider = MockAnthropic::start().await;
    for case in ["archived", "complete", "input", "disabled"] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.view.desktop_alerts = true;
        host.state.view.bell = Bell::Off;
        let left = host.session_id;
        submit_draft(&mut host, "PRIVATE").await;
        let right = super::live_turns::new_tab(&mut host).await;
        super::live_turns::wait_for_tab(&mut host, left, false).await;
        assert_eq!(
            host.bells.hidden,
            [(
                left,
                Pulse {
                    ring: false,
                    alert: Some(Alert::Done)
                }
            )]
        );
        let expected = match case {
            "archived" => {
                host.runtime
                    .repository
                    .set_session_archived(left, true)
                    .unwrap();
                None
            }
            "disabled" => {
                host.state.view.desktop_alerts = false;
                None
            }
            "input" => {
                turn(&mut host);
                let req = permission(&host);
                ask(&mut host, &req);
                Some(Alert::Input)
            }
            _ => Some(Alert::Done),
        };
        assert_eq!(
            host.take_attention(true, true),
            Pulse {
                ring: case == "input",
                alert: expected
            },
            "{case}"
        );
        assert_eq!(host.take_attention(true, true), Pulse::default());
        assert_eq!(host.session_id, right);
    }
    provider.shutdown();
}
