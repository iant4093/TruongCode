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
        first_entry: state.transcript.len(),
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

#[test]
fn quiet_waits_for_settlement_and_rejects_progress_even_when_a_tool_event_is_lost() {
    use crate::tui::mini::quiet::hidden;
    let mut state = demo();
    state.mini_quiet = true;
    let prior = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: prior,
        text: "prior answer".into(),
    });
    start(&mut state, 1, "anthropic");
    let activity = Uuid::new_v4();
    let answer = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: activity,
        text: "progress text".into(),
    });
    step(&mut state, activity, 1);
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: answer,
        text: "settled answer".into(),
    });
    step(&mut state, answer, 2);
    let pending = hidden(&state, 0, state.transcript.len());
    assert!(!pending.contains(&prior) && pending.contains(&activity) && pending.contains(&answer));
    let outcome = TurnOutcome {
        session_id: state.session_id.unwrap(),
        steps: 2,
        reason: TurnStopReason::Completed,
        final_message_id: Some(answer),
        final_text: Some("settled answer".into()),
    };
    state.finish_turn_from_outcome(&outcome);
    assert!(!state.busy && state.mini_turn.is_some());
    assert!(hidden(&state, 0, state.transcript.len()).contains(&answer));
    state.finish_mini_turn(1, Some(&outcome));
    let mut history = History::default();
    let first = native(&mut history, &state);
    assert!(first.contains("prior answer") && first.contains("settled answer"));
    assert!(!first.contains("progress text") && !first.contains("Done"));
    assert!(!summary(&state).visible(&state));
    state.change_view(Setting::TurnSummary, false);
    state.change_view(Setting::TurnSummary, false);
    assert!(summary(&state).visible(&state));
    start(&mut state, 2, "anthropic");
    let second = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: second,
        text: "next answer".into(),
    });
    step(&mut state, second, 1);
    end(&mut state, 2, 1, TurnStopReason::Completed, Some(second));
    let next = native(&mut history, &state);
    assert!(next.contains("next answer") && next.contains("Done"));
    assert!(!next.contains("settled answer"));
    let replay = native(&mut History::default(), &state);
    assert!(replay.contains("settled answer") && replay.contains("next answer"));
    assert!(!replay.contains("progress text"));
}

fn continued(
    state: &mut AppState,
    job: u64,
    left: &str,
    right: &str,
    reason: TurnStopReason,
    join: &str,
) {
    start(state, job, "anthropic");
    let first = Uuid::new_v4();
    let last = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: first,
        text: left.into(),
    });
    step(state, first, 1);
    state.transcript.push(TranscriptEntry::User {
        text: "continue".into(),
    });
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: last,
        text: right.into(),
    });
    step(state, last, 2);
    let outcome = TurnOutcome {
        session_id: state.session_id.unwrap(),
        steps: 2,
        reason,
        final_message_id: Some(last),
        final_text: Some(join.into()),
    };
    state.finish_turn_from_outcome(&outcome);
    state.finish_mini_turn(job, Some(&outcome));
}

#[test]
fn continued_answers_are_verified_joined_once_and_separate_from_other_turns() {
    let mut state = demo();
    state.mini_quiet = true;
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "earlier answer".into(),
    });
    continued(
        &mut state,
        1,
        "first α ",
        "second β",
        TurnStopReason::Completed,
        "first α second β",
    );
    continued(
        &mut state,
        2,
        "next ",
        "reply",
        TurnStopReason::Completed,
        "next reply",
    );
    let mut history = History::default();
    let shown = native(&mut history, &state);
    assert!(shown.find("earlier answer").unwrap() < shown.find("first α second β").unwrap());
    assert!(shown.find("first α second β").unwrap() < shown.find("next reply").unwrap());
    assert_eq!(shown.matches("Assistant\r\n").count(), 3);
    assert!(native(&mut history, &state).is_empty());
    history.reset_cursor();
    assert!(native(&mut history, &state).is_empty());
}

#[test]
fn continued_credential_is_checked_together_before_any_scrollback_write() {
    for quiet in [false, true] {
        let mut state = demo();
        state.mini_quiet = quiet;
        continued(
            &mut state,
            1,
            "canary-before",
            "-after",
            TurnStopReason::Completed,
            "canary-before-after",
        );
        let mut history = History::default();
        let shown = history.append(&state, state.transcript.len(), 100, || {
            Some(Protection::from(ProtectedValues::from_values(vec![
                "canary-before-after".into(),
            ])))
        });
        assert!(shown.contains("Reply kept private"));
        assert!(!shown.contains("canary") && !shown.contains("-after"));
        assert_eq!(shown.matches("Assistant\r\n").count(), 1);
        assert!(native(&mut history, &state).is_empty());
    }
}

#[test]
fn quiet_continuations_reject_wrong_scope_unverified_partial_and_tool_replies() {
    use crate::tui::state::ToolCard;
    let mut state = demo();
    state.mini_quiet = true;
    continued(
        &mut state,
        1,
        "not a prefix",
        "verified text",
        TurnStopReason::Completed,
        "verified text",
    );
    continued(
        &mut state,
        2,
        "unrelated",
        "unverified tail",
        TurnStopReason::Completed,
        "missing start unverified tail",
    );
    continued(
        &mut state,
        3,
        "failure ",
        "sensitive",
        TurnStopReason::Error,
        "failure sensitive",
    );
    start(&mut state, 4, "anthropic");
    let tool = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: tool,
        text: "tool only".into(),
    });
    let mut card = ToolCard::new("id", "read", serde_json::json!({}));
    card.message_id = Some(tool);
    state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    end(&mut state, 4, 1, TurnStopReason::Completed, Some(tool));
    let shown = native(&mut History::default(), &state);
    assert!(shown.contains("verified text"));
    for hidden in [
        "not a prefix",
        "unrelated",
        "unverified tail",
        "failure",
        "sensitive",
        "tool only",
    ] {
        assert!(!shown.contains(hidden), "{hidden}");
    }
    state.transcript_epoch += 1;
    let changed = native(&mut History::default(), &state);
    assert!(!changed.contains("verified text"));
}

#[test]
fn quiet_never_commits_the_tail_of_a_continuation_after_clipping() {
    let mut state = demo();
    state.mini_quiet = true;
    continued(
        &mut state,
        1,
        "prefix",
        "private-tail",
        TurnStopReason::Completed,
        "prefixprivate-tail",
    );
    let marker = TranscriptEntry::Notice {
        kind: NoticeKind::Info,
        text: "private".into(),
    };
    state
        .transcript
        .splice(1..1, std::iter::repeat_n(marker, 520));
    let shown = native(&mut History::default(), &state);
    assert!(shown.contains("Only recent replies shown"));
    assert!(!shown.contains("private-tail") && !shown.contains("prefix"));
}

fn live_mixed_step() -> (AppState, Uuid) {
    let mut state = demo();
    state.set_model("private-model");
    let id = Uuid::new_v4();
    let session = state.session_id.unwrap();
    start(&mut state, 1, "anthropic");
    state.apply_event(&AgentEvent::TextDelta {
        session_id: session,
        message_id: id,
        delta: "未公開 step answer".into(),
    });
    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id: session,
        message_id: id,
        delta: "PRIVATE_THOUGHT".into(),
    });
    step(&mut state, id, 1);
    for call in ["first", "second"] {
        state.apply_event(&AgentEvent::ToolCallStarted {
            session_id: session,
            message_id: id,
            call_id: call.into(),
            name: "private_tool".into(),
            arguments: serde_json::json!({"path":"private_path"}),
        });
        state.apply_event(&AgentEvent::ToolCallProgress {
            session_id: session,
            call_id: call.into(),
            delta: "PRIVATE_ACTIVITY".into(),
        });
    }
    (state, id)
}

const STEP_HINT: &str = "F12 to review this step's reply";

fn step_footer(state: &AppState, width: u16, settled: bool) -> String {
    crate::tui::mini::footer::Preview::default().draw(state, width, settled, &|| {
        panic!("Step hint must not request private output")
    })
}

#[test]
fn native_step_reply_is_a_complete_neutral_hint_only_while_the_step_runs() {
    use crate::tui::display::MiniFooter;
    let (mut state, id) = live_mixed_step();
    assert!(state.mini_turn.as_ref().unwrap().current_step(&state, id));
    for layout in [MiniFooter::Standard, MiniFooter::Detailed] {
        state.view.mini_footer = layout;
        for width in [40, 90, 145] {
            let frame = step_footer(&state, width, false);
            assert!(
                frame.contains(STEP_HINT) && frame.contains("Running tool"),
                "{frame:?}"
            );
            assert_eq!(frame.matches("F12").count(), 1);
            for value in [
                "未公開",
                "step answer",
                "private_tool",
                "private_path",
                "PRIVATE_",
                "Waiting for the current step",
            ] {
                assert!(!frame.contains(value));
            }
        }
        assert!(!step_footer(&state, 28, false).contains("F12 to"));
        assert!(!step_footer(&state, 100, true).contains(STEP_HINT));
    }
    state.view.mini_footer = MiniFooter::Compact;
    assert!(!step_footer(&state, 100, false).contains(STEP_HINT));
    state.view.mini_footer = MiniFooter::Standard;
    step(&mut state, Uuid::new_v4(), 2);
    assert!(!state.mini_turn.as_ref().unwrap().current_step(&state, id));
    assert!(!step_footer(&state, 100, false).contains(STEP_HINT));
}

#[test]
fn native_step_reply_rejects_stale_steps_replayed_cards_and_hidden_views() {
    for change in [
        "workspace",
        "session",
        "model",
        "mode",
        "worker",
        "epoch",
        "lag",
        "finish",
        "cancel",
        "quiet",
        "hidden",
        "blur",
        "retry",
        "job",
        "wrong reply",
        "no reply",
        "blank",
        "unrelated",
        "completed",
        "replayed",
        "old prefix",
        "no measurement",
        "no mini",
        "pending",
    ] {
        let (mut state, id) = live_mixed_step();
        assert!(step_footer(&state, 100, false).contains(STEP_HINT));
        let first = state.mini_turn.as_ref().unwrap().first_entry;
        match change {
            "workspace" => state.workspace_root = "/other".into(),
            "session" => state.session_id = Some(Uuid::new_v4()),
            "model" => state.set_model("changed"),
            "mode" => state.mode = AgentMode::Plan,
            "worker" => state.worker_parent = Some(Uuid::new_v4()),
            "epoch" => state.transcript_epoch += 1,
            "lag" => state.mini_turn.as_mut().unwrap().missed(),
            "finish" => state
                .mini_turn
                .as_mut()
                .unwrap()
                .finished(1, TurnStopReason::Completed),
            "cancel" => state.cancelling = true,
            "quiet" => state.mini_quiet = true,
            "hidden" => state.view.hide_tool_details = true,
            "blur" => state.directory_blurred = true,
            "retry" => state.retrying = Some("retry".into()),
            "job" => state.busy = false,
            "wrong reply" => {
                state.transcript[first] = TranscriptEntry::Assistant {
                    message_id: Uuid::new_v4(),
                    text: "OTHER".into(),
                }
            }
            "no reply" => {
                state.transcript.remove(first);
            }
            "blank" => {
                state.transcript[first] = TranscriptEntry::Assistant {
                    message_id: id,
                    text: " \t\n\u{200b}".into(),
                }
            }
            "unrelated" => state.transcript.insert(
                first + 1,
                TranscriptEntry::User {
                    text: "new question".into(),
                },
            ),
            "completed" | "replayed" => {
                let TranscriptEntry::Tool(card) = state.transcript.last_mut().unwrap() else {
                    panic!()
                };
                if change == "completed" {
                    card.status = crate::tui::state::ToolStatus::Completed;
                } else {
                    card.started_at = None;
                }
            }
            "old prefix" => state.mini_turn.as_mut().unwrap().first_entry = first + 1,
            "no measurement" => state.mini_turn = None,
            "no mini" => state.mini_replay = None,
            "pending" => state.tool_input = Some((id, "pending".into())),
            _ => unreachable!(),
        }
        let frame = step_footer(&state, 100, false);
        assert!(!frame.contains(STEP_HINT), "{change}: {frame:?}");
        assert!(!frame.contains("PRIVATE_") && !frame.contains("未公開"));
    }
}
