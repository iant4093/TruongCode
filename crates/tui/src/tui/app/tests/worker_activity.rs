//! A launch receipt is separate from a result and from worker liveness.
use super::*;
use crate::tui::{display::Setting, mini::tests::measured_footer, state::ToolStatus};
use opencode_core::{
    agent::{AgentRunnerConfig, SubagentConfig},
    CompletionRequest, Provider, ProviderError, ProviderStream,
};

fn launch(state: &mut AppState, owner: Uuid, call: &str, name: &str) {
    let session_id = state.session_id.unwrap();
    for event in [
        AgentEvent::ToolCallStarted {
            session_id,
            message_id: owner,
            call_id: call.into(),
            name: name.into(),
            arguments: json!({"prompt":"PRIVATE_WORKER_PROMPT", "background":true}),
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id: owner,
            call_id: call.into(),
            name: name.into(),
            output: "FAKE worker running · private-child-id".into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: Vec::new(),
        },
    ] {
        state.apply_event(&event);
    }
}

fn state() -> AppState {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.busy = true;
    state.change_view(Setting::Verbosity, true);
    state
}

#[test]
fn projected_activity_requires_one_exact_finished_launch_even_when_call_ids_repeat() {
    let mut state = state();
    let first = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let launch_id = (owner, "shared".to_owned());
    launch(&mut state, first, "shared", "subagent");
    launch(&mut state, owner, "shared", "subagent");
    assert!(!state.worker_active());
    assert_eq!(state.activity_group(0, 0).unwrap().cards, 2);
    state.bind_worker_activity(std::slice::from_ref(&launch_id));
    assert!(!state.active_worker_at(0));
    assert!(state.active_worker_at(1));
    assert_eq!(state.activity_group(0, 0).unwrap().cards, 1);
    assert!(state.activity_group(1, 1).is_none());
    let visible = rendered_screen(&state);
    assert!(
        visible.contains("Worker active")
            && !visible.contains("PRIVATE_WORKER_PROMPT")
            && !visible.contains("private-child-id"),
        "{visible}"
    );
    assert_eq!(state.tool_card(1).unwrap().status, ToolStatus::Completed);
    state.bind_worker_activity(&[(Uuid::new_v4(), "shared".into())]);
    assert!(!state.worker_active());
    state.bind_worker_activity(&[launch_id.clone(), launch_id.clone()]);
    assert!(!state.worker_active());
    launch(&mut state, owner, "shared", "other");
    state.bind_worker_activity(&[launch_id]);
    assert!(!state.worker_active());
}

#[test]
fn hidden_stale_or_indeterminate_results_never_report_a_worker() {
    for case in [
        "foreign",
        "failed",
        "truncated",
        "missing",
        "summary",
        "hidden",
        "changed",
        "cancelled",
        "worker",
        "idle",
        "quiet",
        "orphan",
    ] {
        let mut state = state();
        let owner = Uuid::new_v4();
        launch(&mut state, owner, "shared", "subagent");
        let TranscriptEntry::Tool(card) = &mut state.transcript[0] else {
            unreachable!()
        };
        match case {
            "foreign" => card.message_id = Some(Uuid::new_v4()),
            "failed" => card.is_error = true,
            "truncated" => card.truncated = true,
            "missing" => card.message_id = None,
            "summary" => card.name = "subagent_other".to_owned(),
            "hidden" => state.view.hide_tool_details = true,
            "changed" => card.call_id = "different".into(),
            "cancelled" => state.cancelling = true,
            "worker" => state.worker_parent = Some(Uuid::new_v4()),
            "idle" => state.busy = false,
            "quiet" => {
                state.mini_replay = Some(10);
                state.mini_quiet = true;
            }
            "orphan" => state.paired_outputs.clear(),
            _ => unreachable!(),
        }
        state.bind_worker_activity(&[(owner, "shared".to_owned())]);
        assert!(!state.worker_active(), "{case}");
        assert!(!rendered_screen(&state).contains("Worker active"), "{case}");
    }
}

#[test]
fn active_worker_counts_follow_visible_verified_launches_and_leave_the_controls_intact() {
    use crate::tui::display::MiniFooter;
    let first = (Uuid::new_v4(), "first".to_owned());
    let next = (Uuid::new_v4(), "second".to_owned());
    for mini in [false, true] {
        let mut state = state();
        state.mini_replay = mini.then_some(8);
        launch(&mut state, first.0, &first.1, "subagent");
        launch(&mut state, next.0, &next.1, "subagent");
        assert!(!rendered_screen(&state).contains("1 worker"));
        state.bind_worker_activity(std::slice::from_ref(&first));
        assert!(rendered_screen(&state).contains("1 worker  "));
        state.bind_worker_activity(&[first.clone(), first.clone(), next.clone()]);
        assert!(rendered_screen(&state).contains("1 worker  "));
        state.bind_worker_activity(&[first.clone(), next.clone()]);
        let screen = rendered_screen(&state);
        assert!(screen.contains("2 workers  "), "{screen}");
        assert!(!screen.contains("PRIVATE_WORKER_PROMPT") && !screen.contains("private-child-id"));
        if mini {
            for mode in [
                MiniFooter::Standard,
                MiniFooter::Compact,
                MiniFooter::Detailed,
            ] {
                state.view.mini_footer = mode;
                let footer = measured_footer(&state, 80);
                assert!(
                    footer.contains("Workers active (2)") && footer.contains("F12"),
                    "{footer}"
                );
                assert!(!footer.contains("PRIVATE_") && !footer.contains("private-child-id"));
                state.stream_reasoning = Some(Uuid::new_v4());
                let footer = measured_footer(&state, 80);
                assert!(
                    footer.contains("Thinking") && footer.contains("2 workers"),
                    "{footer}"
                );
                state.stream_reasoning = None;
                let narrow = measured_footer(&state, 40);
                assert!(
                    narrow.contains("Esc cancels") && narrow.contains("F12"),
                    "{narrow}"
                );
                assert!(!narrow.contains("active ("));
            }
            state.mini_quiet = true;
            assert!(!measured_footer(&state, 120).contains("active ("));
            assert!(!rendered_screen(&state).contains("2 workers"));
            state.mini_quiet = false;
        }
        state.paired_outputs.remove(&0);
        assert!(rendered_screen(&state).contains("1 worker  "));
        state.worker_parent = Some(Uuid::new_v4());
        assert!(!rendered_screen(&state).contains("1 worker"));
        state.worker_parent = None;
        state.view.hide_tool_details = true;
        assert!(!rendered_screen(&state).contains("1 worker"));
        state.view.hide_tool_details = false;
        state.cancelling = true;
        assert!(!rendered_screen(&state).contains("1 worker"));
        state.cancelling = false;
        state.bind_worker_activity(&[]);
        assert!(!rendered_screen(&state).contains("1 worker"));
    }
}

#[test]
fn mini_never_names_a_worker_in_native_status_and_honors_the_active_control() {
    let mut state = state();
    let owner = Uuid::new_v4();
    state.mini_replay = Some(8);
    launch(&mut state, owner, "worker-call", "subagent");
    state.bind_worker_activity(&[(owner, "worker-call".to_owned())]);
    let shown = measured_footer(&state, 120);
    assert!(shown.contains("Worker active"), "{shown}");
    for marker in ["PRIVATE_WORKER_PROMPT", "worker-call", "private-child-id"] {
        assert!(!shown.contains(marker), "{shown}");
    }
    state.mini_quiet = true;
    assert!(!measured_footer(&state, 120).contains("Worker active"));
    state.mini_quiet = false;
    state.view.hide_tool_details = true;
    assert!(!measured_footer(&state, 120).contains("Worker active"));
    state.view.hide_tool_details = false;
    state.stream_reasoning = Some(Uuid::new_v4());
    assert!(measured_footer(&state, 120).contains("Thinking"));
    state.stream_reasoning = None;
    state.cancelling = true;
    assert!(measured_footer(&state, 120).contains("Stopping"));
    state.cancelling = false;
    state.bind_worker_activity(&[]);
    assert!(!measured_footer(&state, 120).contains("Worker active"));
}

#[derive(Default)]
struct Held(tokio::sync::Notify);

#[async_trait::async_trait]
impl Provider for Held {
    fn name(&self) -> &str {
        "fixture"
    }

    async fn stream(&self, _: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.0.notify_one();
        Ok(Box::pin(futures::stream::pending()))
    }
}

#[tokio::test]
async fn live_worker_status_belongs_only_to_the_foreground_turn_and_follows_return_to_its_tab() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "launch",
            "subagent",
            &json!({"thread":"private-thread","prompt":"PRIVATE_WORKER_PROMPT","background":true}),
        ),
        tool_use_sse(
            "wait",
            "subagent",
            &json!({"thread":"private-thread","action":"wait"}),
        ),
        text_sse("parent resumed"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nsubagent=\"allow\"\n");
    let mut host = test_host(&fixture).await;
    let parent = host.session_id;
    let cfg = host.runner.config();
    let held = Arc::new(Held::default());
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
        .with_subagent(SubagentConfig::new(held.clone(), cfg.model.clone())),
    );
    host.runner = runner.clone();
    submit_draft(&mut host, "start one worker").await;
    tokio::time::timeout(Duration::from_secs(5), held.0.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.state.tool_count() < 2 {
            host.drain_events();
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(runner.active_worker_launches().len(), 1);
    host.refresh_worker_launches();
    assert!(host.state.worker_active());
    assert!(rendered_screen(&host.state).contains("Worker active"));
    let job = host.active_job.take().unwrap();
    host.refresh_worker_launches();
    assert!(!host.state.worker_active());
    host.active_job = Some(job);
    host.refresh_worker_launches();
    assert!(host.state.worker_active());
    host.state.composer.set_text("do not move");
    let idle = live_turns::new_tab(&mut host).await;
    assert_ne!(parent, idle);
    host.refresh_worker_launches();
    assert!(!host.state.worker_active() && !rendered_screen(&host.state).contains("Worker active"));
    assert!(host.state.composer.is_empty());
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, parent);
    host.refresh_worker_launches();
    assert!(host.state.worker_active());
    assert_eq!(host.state.composer.text(), "do not move");
    let id = host.turn_children.iter().copied().next().unwrap();
    let cancel = runner.background_worker_cancel(id).unwrap();
    assert!(cancel());
    host.refresh_worker_launches();
    assert!(!host.state.worker_active());
    let outcome = next_turn(&mut host).await;
    assert_eq!(outcome.final_text.as_deref(), Some("parent resumed"));
    host.refresh_worker_launches();
    assert!(!host.state.worker_active());
    assert_eq!(host.state.composer.text(), "do not move");
    provider.shutdown();
}

#[tokio::test]
async fn only_the_painted_active_worker_count_opens_the_worker_list() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEvent,
        MouseEventKind::{Down, Up},
    };
    use ratatui::{backend::TestBackend, Terminal};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for stale in [true, false] {
        let mut host = test_host(&fixture).await;
        let state = &mut host.state;
        state.busy = true;
        let owner = Uuid::new_v4();
        launch(state, owner, "worker", "subagent");
        state.bind_worker_activity(&[(owner, "worker".into())]);
        let mut terminal = Terminal::new(TestBackend::new(112, 26)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
        let b = terminal.backend().buffer();
        let column = (0..100)
            .find(|x| {
                "1 worker"
                    .chars()
                    .enumerate()
                    .all(|(i, ch)| b[(*x + i as u16, 0)].symbol() == ch.to_string())
            })
            .unwrap();
        let click = |kind| MouseEvent {
            kind,
            column,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let down = state.status_click(click(Down(Left)), None).unwrap();
        assert!(down.is_empty() && state.overlay.is_none());
        let pressed = state.latest_pointer.as_mut().and_then(|p| p.pressed.take());
        if stale {
            state.bind_worker_activity(&[]);
        }
        let open = state.status_click(click(Up(Left)), pressed);
        if stale {
            assert!(open.is_none() && state.overlay.is_none());
        } else {
            assert!(matches!(open.as_deref(), Some([Effect::Workers(_)])));
            assert!(matches!(state.overlay, Overlay::Workers(_)));
        }
    }
    provider.shutdown();
}
