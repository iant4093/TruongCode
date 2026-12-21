use super::*;
use crate::tui::{
    display::Setting,
    editor::ProtectedValues,
    mini::history::{History, Protection},
    state::{NoticeKind, Overlay},
};
use opencode_core::AgentEvent;

fn demo() -> AppState {
    let mut state = AppState::new("/demo");
    state.session_id = Some(Uuid::new_v4());
    state.mini_replay = Some(0);
    state
}

fn start(state: &mut AppState, job: u64, adapter: &'static str) {
    state.busy = true;
    state.turn_finished_seen = false;
    state.last_stop = None;
    state.mini_turn = Some(Measurement {
        job,
        session: state.session_id.unwrap(),
        epoch: state.transcript_epoch,
        workspace: state.workspace_root.clone(),
        started: Instant::now() - Duration::from_millis(1200),
        model: "private-model".into(),
        mode: AgentMode::Build,
        adapter: Some(adapter),
        limit: 1000,
        reports: 0,
        latest: None,
        totals: Some(Totals::default()),
        finished: None,
    });
}

fn step(state: &mut AppState, id: Uuid, number: u32) {
    state.apply_event(&AgentEvent::StepFinished {
        session_id: state.session_id.unwrap(),
        message_id: id,
        step: number,
        usage: TokenUsage {
            input_tokens: 100,
            cache_read_tokens: 50,
            cache_write_tokens: 30,
            output_tokens: 20,
        },
        cost_usd: 0.0,
        model_id: "private-model".into(),
    });
}

fn end(state: &mut AppState, job: u64, steps: u32, reason: TurnStopReason, last: Option<Uuid>) {
    let outcome = TurnOutcome {
        session_id: state.session_id.unwrap(),
        steps,
        reason,
        final_message_id: last,
        final_text: Some("private-final-answer".into()),
    };
    state.finish_turn_from_outcome(&outcome);
    state.finish_mini_turn(job, Some(&outcome));
}

fn summary(state: &AppState) -> &TurnSummary {
    let Some(TranscriptEntry::TurnSummary(value)) = state.transcript.last() else {
        panic!("expected turn metadata")
    };
    value
}

fn native(history: &mut History, state: &AppState) -> String {
    history.append(state, state.transcript.len(), 100, || {
        Some(Protection::from(ProtectedValues::default()))
    })
}

#[test]
fn summary_uses_fresh_step_totals_last_context_and_owned_time() {
    for (adapter, expected, context) in [("anthropic", 400, 20), ("openai_compat", 240, 12)] {
        let mut state = demo();
        step(&mut state, Uuid::new_v4(), 1);
        start(&mut state, 1, adapter);
        let first = Uuid::new_v4();
        let last = Uuid::new_v4();
        step(&mut state, first, 1);
        step(&mut state, first, 1);
        step(&mut state, last, 2);
        end(&mut state, 1, 2, TurnStopReason::Completed, Some(last));
        let result = summary(&state);
        let line = result.line(90, false, false);
        assert!(result.elapsed >= Duration::from_millis(1200));
        assert!(
            line.contains(&format!("2 steps · {expected} tok · ctx {context}%")),
            "{line}"
        );
        assert!(!line.contains("private") && !line.contains('$'));
        let short = result.line(37, true, true);
        assert!(short.contains("Done - ") && short.contains("2 steps"));
        assert!(short.len() <= 37);
        start(&mut state, 2, adapter);
        let next = Uuid::new_v4();
        step(&mut state, next, 1);
        end(&mut state, 2, 1, TurnStopReason::Completed, Some(next));
        assert_eq!(summary(&state).totals.unwrap().tokens, expected / 2);
        assert_eq!(state.tokens.steps, 4);
    }
}

#[test]
fn missing_lagged_mismatched_or_stale_reports_never_supply_numbers() {
    for invalid in [
        "missing", "gap", "other", "final", "model", "late", "adapter", "last",
    ] {
        let mut state = demo();
        start(&mut state, 1, "anthropic");
        let id = Uuid::new_v4();
        let turn = state.mini_turn.as_mut().unwrap();
        match invalid {
            "missing" => turn.step(id, 1, "private-model", TokenUsage::default()),
            "gap" => turn.missed(),
            "other" => step(&mut state, Uuid::new_v4(), 2),
            "model" => turn.model = "switched".into(),
            "late" => turn.finished(1, TurnStopReason::Completed),
            "adapter" => turn.adapter = None,
            _ => {}
        }
        if invalid != "missing" {
            step(&mut state, id, 1);
        }
        end(
            &mut state,
            1,
            if invalid == "last" { 2 } else { 1 },
            TurnStopReason::Completed,
            Some(if invalid == "final" {
                Uuid::new_v4()
            } else {
                id
            }),
        );
        let receipt = summary(&state);
        assert!(receipt.totals.is_none(), "{invalid}");
        let line = receipt.line(100, true, true);
        assert!(!line.contains("tok") && !line.contains("ctx") && !line.contains('$'));
    }
}

#[test]
fn summary_drops_wrong_job_session_worker_epoch_workspace_and_duplicate_results() {
    for change in [
        "workspace",
        "session",
        "worker",
        "epoch",
        "layout",
        "outcome",
    ] {
        let mut state = demo();
        start(&mut state, 1, "anthropic");
        state.finish_mini_turn(0, None);
        assert!(state.mini_turn.is_some());
        match change {
            "workspace" => state.workspace_root = "/elsewhere".into(),
            "session" => state.session_id = Some(Uuid::new_v4()),
            "worker" => state.worker_parent = Some(Uuid::new_v4()),
            "epoch" => state.transcript_epoch += 1,
            "layout" => state.mini_replay = None,
            _ => {}
        }
        let outcome = TurnOutcome {
            session_id: if change == "outcome" {
                Uuid::new_v4()
            } else {
                state.session_id.unwrap()
            },
            steps: 1,
            reason: TurnStopReason::Completed,
            final_message_id: None,
            final_text: None,
        };
        state.finish_mini_turn(1, Some(&outcome));
        assert!(state.transcript.is_empty(), "{change}");
    }
    let mut state = demo();
    start(&mut state, 2, "anthropic");
    for _ in 0..2 {
        end(&mut state, 2, 1, TurnStopReason::Completed, None);
    }
    assert_eq!(state.transcript.len(), 1);
    state.open_navigation(false, "");
    assert!(matches!(state.overlay,Overlay::Navigation{matches,..} if matches.is_empty()));
}

#[test]
fn hidden_summaries_keep_cancellation_private_across_later_success() {
    let mut state = demo();
    state.change_view(Setting::TurnSummary, false);
    assert!(!state.view.show_turn_summary());
    start(&mut state, 1, "anthropic");
    let id = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: id,
        text: "partial-secret".into(),
    });
    end(&mut state, 1, 1, TurnStopReason::Cancelled, Some(id));
    assert!(state.transcript.iter().any(|entry|matches!(entry,TranscriptEntry::Notice{kind:NoticeKind::Warning,text} if text.contains("cancelled"))));
    state.change_view(Setting::TurnSummary, false);
    assert!(state.view.show_turn_summary());
    start(&mut state, 2, "anthropic");
    let ok = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: ok,
        text: "safe answer".into(),
    });
    step(&mut state, ok, 1);
    end(&mut state, 2, 1, TurnStopReason::Completed, Some(ok));
    let mut history = History::default();
    let text = native(&mut history, &state);
    assert!(
        text.contains("safe answer")
            && text.contains("Done")
            && text.contains("Reply kept private")
    );
    assert!(
        !text.contains("partial-secret")
            && !text.contains("Cancelled")
            && !text.contains("private-model")
            && !text.contains("private-final-answer")
    );
    assert_eq!(text.matches("1 step").count(), 1);
    assert!(native(&mut history, &state).is_empty());
}

#[test]
fn summary_visibility_follows_low_verbosity_and_preserves_errors() {
    let mut state = demo();
    assert!(state.view.show_turn_summary());
    state.change_view(Setting::Verbosity, true);
    assert!(!state.view.show_turn_summary());
    start(&mut state, 1, "anthropic");
    state.finish_turn_with_error("private failure");
    state.finish_mini_turn(1, None);
    assert_eq!(summary(&state).steps, None);
    assert!(!summary(&state).visible(&state));
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Error,
            ..
        }
    )));
    assert!(native(&mut History::default(), &state).is_empty());
    state.change_view(Setting::TurnSummary, true);
    assert!(state.view.show_turn_summary());
    assert!(!summary(&state).visible(&state));
}

#[test]
fn visibility_edits_merge_with_other_terminals_and_default_keeps_the_old_format() {
    use crate::tui::display::TranscriptDisplay;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let old = TranscriptDisplay::default();
    let mut state = demo();
    state.change_view(Setting::TurnSummary, false);
    state.view.save(path, Some(old)).unwrap();
    let mut concurrent = old;
    concurrent.animations = false;
    concurrent.save(path, Some(old)).unwrap();
    let reloaded = TranscriptDisplay::load(path);
    assert!(!reloaded.show_turn_summary() && !reloaded.animations);
    let before = state.view;
    state.change_view(Setting::TurnSummary, true);
    state.view.save(path, Some(before)).unwrap();
    let restored = TranscriptDisplay::load(path);
    assert!(restored.show_turn_summary() && !restored.animations);
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("tui-view.json")).unwrap()).unwrap();
    assert!(raw.get("turn_summary").is_none());
}

#[test]
fn step_limit_warning_and_missing_metrics_do_not_duplicate_counts() {
    let mut state = demo();
    start(&mut state, 1, "anthropic");
    end(&mut state, 1, 3, TurnStopReason::MaxSteps, None);
    let summary = summary(&state);
    let native_line = summary.line(90, true, true);
    assert!(native_line.contains("Step limit") && native_line.contains("3 steps"));
    assert!(!native_line.contains("ctx") && !native_line.contains("tok"));
    assert!(!summary.line(90, false, false).contains("3 steps"));
    assert!(state.transcript.iter().any(|entry|matches!(entry,TranscriptEntry::Notice{kind:NoticeKind::Warning,text} if text.contains("3 steps"))));
}
