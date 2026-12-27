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

const MODIFIED: &str = "--- a/notes.rs\n+++ b/notes.rs\n@@ -1 +1 @@\n-before\n+after\n";
const CREATED: &str = "--- /dev/null\n+++ b/notes.rs\n@@ -0,0 +1 @@\n+after\n";
const DELETED: &str = "--- a/notes.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-before\n";

fn edit_receipt(name: &str, body: &str, scenario: &str) -> AppState {
    use crate::tui::editor::ProtectedValues;
    let (mut state, session_id, message_id) = live(scenario == "quiet");
    let path = match scenario {
        "wrong path" => "other.rs",
        "hidden path" => ".hidden/notes.rs",
        _ => "./notes.rs",
    };
    let event = AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "change".into(),
        name: name.into(),
        arguments: serde_json::json!({"path":path}),
    };
    state.apply_event(&event);
    match scenario {
        "idle" => state.busy = false,
        "cancelling" => state.cancelling = true,
        "selected" => state.selected_tool = Some(0),
        "expanded" => {
            assert!(state.toggle_tool_card(0));
            state.selected_tool = None;
        }
        "duplicate" => state.apply_event(&event),
        "worker" => state.worker_parent = Some(Uuid::new_v4()),
        "workspace" => state.workspace_root = "elsewhere".into(),
        "read only" => state.mode = opencode_core::AgentMode::Plan,
        "hidden" => state.view.hide_tool_details = true,
        "quiet" => state.mini_quiet = true,
        "medium" => state.change_view(Setting::Verbosity, false),
        "high" => state.change_view(Setting::Verbosity, true),
        "pending" => state.present_permission(PermissionRequest {
            id: Uuid::new_v4(),
            session_id,
            action: PermissionAction::Edit,
            target: path.into(),
            description: None,
        }),
        _ => {}
    }
    state.apply_event_with(
        &AgentEvent::ToolCallCompleted {
            session_id,
            message_id: if scenario == "legacy" {
                Uuid::new_v4()
            } else {
                message_id
            },
            name: name.into(),
            call_id: "change".into(),
            output: "private result".into(),
            is_error: scenario == "failure",
            cancelled: scenario == "cancelled",
            exit_code: (scenario == "exit").then_some(0),
            truncated: scenario == "truncated",
            diff: Some(body.into()),
            images: vec![],
        },
        || match scenario {
            "no guard" => None,
            "protected" => Some(ProtectedValues::from_values(vec!["after".to_owned()])),
            _ => Some(ProtectedValues::default()),
        },
    );
    state
}

#[test]
fn low_grouped_edit_keeps_each_receipt_for_explicit_inspection() {
    for (name, body) in [
        ("write", CREATED),
        ("write", MODIFIED),
        ("edit", MODIFIED),
        ("apply_patch", CREATED),
        ("apply_patch", MODIFIED),
        ("apply_patch", DELETED),
    ] {
        let mut state = edit_receipt(name, body, "");
        let card = state.tool_card(0).unwrap();
        assert!(!card.expanded);
        assert_eq!(card.diff.as_deref(), Some(body));
        assert_eq!(card.output, "private result");
        assert_eq!(
            card.patch_labels(&state, 1).is_some(),
            name == "apply_patch"
        );
        let (lines, cards) = render::transcript_lines(&state, 100, &Theme::default());
        assert_eq!(cards, [(0, 1)]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0]
            .to_string()
            .contains("Activity · 1 edit · 1 thought"));
        assert!(state.toggle_latest_tool());
        assert!(state.tool_card(0).unwrap().expanded);
        assert_eq!(state.selected_tool, Some(0));
        let (lines, _) = render::transcript_lines(&state, 100, &Theme::default());
        assert!(lines.iter().any(|l| l.to_string().contains("@@ ")));
    }
}

#[test]
fn low_grouped_edit_refuses_nonmatching_redacted_incomplete_and_stale_receipts() {
    for name in ["apply_patch", "edit", "write"] {
        for scenario in [
            "idle",
            "cancelling",
            "selected",
            "expanded",
            "duplicate",
            "worker",
            "workspace",
            "read only",
            "hidden",
            "quiet",
            "medium",
            "high",
            "pending",
            "legacy",
            "failure",
            "cancelled",
            "exit",
            "truncated",
            "no guard",
            "protected",
        ] {
            let state = edit_receipt(name, MODIFIED, scenario);
            let card = state.tool_card(state.tool_count() - 1).unwrap();
            assert!(card.expanded, "{name} {scenario}");
            assert_eq!(card.diff.as_deref(), Some(MODIFIED));
        }
        for body in [
            MODIFIED.replace("after", "private token"),
            MODIFIED.replace("+after\n", ""),
            MODIFIED.replace("notes.rs", ".hidden/notes.rs"),
            "--- /dev/null\n+++ b/notes.rs\n".into(),
        ] {
            for scenario in ["", "hidden path"] {
                assert!(
                    edit_receipt(name, &body, scenario)
                        .tool_card(0)
                        .unwrap()
                        .expanded,
                    "{name} {body}"
                );
            }
        }
    }
    for name in ["edit", "write"] {
        let extra = MODIFIED.to_owned() + &MODIFIED.replace("notes.rs", "other.rs");
        for (body, scenario) in [(DELETED, ""), (&extra[..], ""), (MODIFIED, "wrong path")] {
            assert!(
                edit_receipt(name, body, scenario)
                    .tool_card(0)
                    .unwrap()
                    .expanded,
                "{name} {body}"
            );
        }
    }
    assert!(
        edit_receipt("edit", CREATED, "")
            .tool_card(0)
            .unwrap()
            .expanded
    );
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
