use super::*;
use crate::tui::{state::TranscriptEntry, theme::Theme};
use opencode_core::{PermissionAction, PermissionRequest};

fn live(mini: bool) -> (AppState, Uuid, Uuid) {
    let mut state = AppState::new(".");
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.mini_replay = mini.then_some(4);
    state.busy = true;
    state.change_view(Setting::Verbosity, true);
    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id,
        message_id,
        delta: "PRIVATE_THOUGHT".into(),
    });
    (state, session_id, message_id)
}

fn start(state: &mut AppState, session_id: Uuid, message_id: Uuid) {
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "task".into(),
        name: "bash".into(),
        arguments: serde_json::json!({"command":"PRIVATE_ARGUMENT"}),
    });
    state.apply_event(&AgentEvent::ToolCallProgress {
        session_id,
        call_id: "task".into(),
        delta: "PRIVATE_PROGRESS".into(),
    });
}

#[test]
fn low_verbosity_keeps_the_live_thought_and_its_running_shell_on_one_line() {
    for mini in [false, true] {
        let (mut state, session_id, message_id) = live(mini);
        let theme = Theme::default();
        let (lines, cards) = render::transcript_lines(&state, 100, &theme);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].to_string().contains("thinking…"));
        assert!(cards.is_empty());
        start(&mut state, session_id, message_id);
        for width in [26, 60, 108] {
            let (lines, cards) = render::transcript_lines(&state, width, &theme);
            assert_eq!(cards, [(0, 1)]);
            assert_eq!(lines.len(), 1);
            let label = lines[0].to_string();
            assert!(
                label.contains("bash") && label.contains("running"),
                "{label}"
            );
            assert!(!label.contains("PRIVATE_"), "{label}");
            if width >= 60 {
                assert!(label.contains("1 thought"), "{label}");
            }
        }
        state.selected_tool = Some(0);
        assert!(!state.join_live_shell(0, 0));
        state.selected_tool = None;
        state.apply_event(&AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "task".into(),
            name: "bash".into(),
            is_error: false,
            cancelled: false,
            exit_code: Some(0),
            truncated: false,
            output: "PRIVATE_RESULT".into(),
            diff: None,
            images: vec![],
        });
        let (lines, cards) = render::transcript_lines(&state, 100, &theme);
        assert_eq!(cards, [(0, 1)]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0]
            .to_string()
            .contains("Activity · 1 command · 1 thought"));
        assert_eq!(state.transcript.len(), 2);
        assert!(
            matches!(&state.transcript[0],TranscriptEntry::Reasoning{text,..} if text=="PRIVATE_THOUGHT")
        );
        assert_eq!(state.tool_card(0).unwrap().output, "PRIVATE_RESULT");
    }
}

#[test]
fn live_grouping_does_not_consume_unrelated_replies_confirmations_or_expanded_cards() {
    for scenario in [
        "other",
        "expired",
        "medium",
        "expanded",
        "cancel",
        "permission",
        "quiet",
        "idle",
        "worker",
    ] {
        let (mut state, session_id, message_id) = live(scenario == "quiet");
        start(
            &mut state,
            session_id,
            if scenario == "other" {
                Uuid::new_v4()
            } else {
                message_id
            },
        );
        let TranscriptEntry::Tool(card) = &mut state.transcript[1] else {
            panic!("expected live card")
        };
        match scenario {
            "other" => {}
            "expired" => card.started_at = None,
            "expanded" => card.expanded = true,
            "worker" => card.name = "subagent".into(),
            "medium" => state.change_view(Setting::Verbosity, false),
            "cancel" => state.cancelling = true,
            "permission" => state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Shell,
                target: "examined".into(),
                description: None,
            }),
            "quiet" => state.mini_quiet = true,
            _ => state.busy = false,
        }
        assert!(!state.join_live_shell(0, 0), "{scenario}");
        let (lines, cards) = render::transcript_lines(&state, 90, &Theme::default());
        assert_eq!(cards.len(), 1, "{scenario}");
        if scenario != "quiet" {
            assert!(cards[0].0 > 0, "{scenario} {lines:?}");
        }
    }
}
