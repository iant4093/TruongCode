use super::*;
use crate::tui::{
    editor::ProtectedValues,
    render::transcript_lines,
    state::{ToolCard, ToolStatus},
    theme::Theme,
};

fn receipt(code: Option<u32>) -> MessagePart {
    let mut part =
        MessagePart::tool_result("cmd", "bash", "PRIVATE_LINES\nExit code: 0", false, true);
    if let MessagePart::ToolResult { exit_code, .. } = &mut part {
        *exit_code = code;
    }
    part
}

fn call() -> MessagePart {
    MessagePart::tool_call("cmd", "bash", json!({"command":"PRIVATE_ARGUMENT"}))
}

fn finished(session_id: Uuid, message_id: Uuid, code: Option<u32>) -> AgentEvent {
    AgentEvent::ToolCallCompleted {
        session_id,
        message_id,
        call_id: "cmd".into(),
        name: "bash".into(),
        output: "PRIVATE_LINES\nExit code: 0".into(),
        is_error: false,
        cancelled: false,
        exit_code: code,
        truncated: true,
        diff: None,
        images: vec![],
    }
}

fn live(session_id: Uuid, message_id: Uuid) -> AppState {
    let mut state = AppState::new(".");
    state.session_id = Some(session_id);
    state.busy = true;
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "cmd".into(),
        name: "bash".into(),
        arguments: json!({"command":"PRIVATE_ARGUMENT"}),
    });
    state
}

fn check(state: &AppState, code: Option<u32>) {
    let card = state.tool_card(0).unwrap();
    assert_eq!(card.exit_code, code);
    assert!(!card.expanded);
    let failed = code.is_some_and(|n| n != 0);
    assert_eq!(card.is_error, failed);
    assert_eq!(
        card.status,
        if failed {
            ToolStatus::Error
        } else {
            ToolStatus::Completed
        }
    );
    if code == Some(0xc000_013a) {
        for width in 20..42 {
            let line = transcript_lines(state, width, &Theme::default()).0[0].to_string();
            assert!(
                !line.contains("exit") || line.contains("exit 3221225786"),
                "{line}"
            );
            assert!(
                line.contains("failed") || line.contains("exit 3221225786"),
                "{line}"
            );
        }
    }
    for width in [36, 110] {
        let (rows, cards) = transcript_lines(state, width, &Theme::default());
        assert_eq!(cards, [(0, 1)]);
        let row = rows[0].to_string();
        assert!(!row.contains("PRIVATE") && row.contains("bash"), "{row}");
        if let Some(n) = code {
            assert!(row.contains(&format!("exit {n}")), "{row}");
        } else {
            assert!(!row.contains("exit"), "{row}");
        }
        if width == 110 {
            assert_eq!(row.contains("failed"), failed, "{row}");
        }
    }
}

#[test]
fn matching_shell_exit_survives_replay_and_spill_without_autoexpanding_private_output() {
    let owner = Uuid::new_v4();
    for code in [Some(0), Some(23), Some(0xc000_013a), None] {
        let assistant = Message::new(owner, Role::Assistant, vec![call()], 10);
        let result = Message::new(owner, Role::Tool, vec![receipt(code)], 15);
        let mut state = live(owner, assistant.id);
        state.apply_event(&finished(owner, assistant.id, code));
        check(&state, code);
        state.apply_event(&finished(owner, assistant.id, Some(78)));
        check(&state, code);
        for mini in [false, true] {
            let mut replay = AppState::new(".");
            replay.session_id = Some(owner);
            replay.mini_replay = mini.then_some(2);
            replay.load_messages(&[assistant.clone(), result.clone()]);
            check(&replay, code);
        }
    }
}

#[test]
fn command_exit_needs_an_owned_unambiguous_foreground_call() {
    let owner = Uuid::new_v4();
    for change in [
        "missing",
        "foreign",
        "background",
        "duplicated-call",
        "duplicated-result",
        "legacy",
        "cancel",
        "error",
        "other",
    ] {
        let mut request = Message::new(owner, Role::Assistant, vec![call()], 11);
        let mut result = Message::new(owner, Role::Tool, vec![receipt(Some(23))], 13);
        match change {
            "missing" => {
                request.parts.clear();
                result.role = Role::Assistant;
            }
            "foreign" => {
                request.session_id = Uuid::new_v4();
                result.session_id = request.session_id;
            }
            "background" => {
                request.parts[0] = MessagePart::tool_call(
                    "cmd",
                    "bash",
                    json!({"command":"PRIVATE","background":true}),
                )
            }
            "duplicated-call" => request.parts.push(call()),
            "duplicated-result" => result.parts.push(receipt(Some(23))),
            "legacy" => result.role = Role::User,
            "other" => {
                request.parts[0] =
                    MessagePart::tool_call("cmd", "read", json!({"path":"README.md"}));
                if let MessagePart::ToolResult { name, .. } = &mut result.parts[0] {
                    *name = "read".into();
                }
            }
            _ => {
                if let MessagePart::ToolResult {
                    cancelled,
                    is_error,
                    ..
                } = &mut result.parts[0]
                {
                    *cancelled = change == "cancel";
                    *is_error = true;
                }
            }
        }
        let mut state = AppState::new(".");
        state.session_id = Some(owner);
        state.load_messages(&[request, result]);
        let first = state.tool_card(0).unwrap();
        assert_eq!(first.exit_code, None, "{change}");
        if change == "cancel" {
            assert_eq!(first.status, ToolStatus::Cancelled);
        }
        if change == "error" {
            assert_eq!(first.status, ToolStatus::Error);
        }
    }
    let mut state = live(owner, Uuid::new_v4());
    state.apply_event(&finished(owner, Uuid::new_v4(), Some(23)));
    assert_eq!(state.tool_card(0).unwrap().exit_code, None);
}

#[test]
fn read_offsets_require_valid_integers_and_a_reviewed_non_sensitive_path() {
    let owner = Uuid::new_v4();
    for (args, expected) in [
        (
            json!({"path":"src/parser.rs","offset":1,"limit":40}),
            "src/parser.rs · offset 1 · limit 40",
        ),
        (
            json!({"path":"src/parser.rs","offset":-3}),
            "src/parser.rs · offset -3",
        ),
        (
            json!({"path":"src/parser.rs","limit":3}),
            "src/parser.rs · limit 3",
        ),
        (
            json!({"path":"src/parser.rs","offset":"PRIVATE","limit":2}),
            "src/parser.rs",
        ),
        (
            json!({"path":"src/parser.rs","offset":1,"limit":0}),
            "src/parser.rs",
        ),
        (
            json!({"path":"src/parser.rs","limit":71029942}),
            "src/parser.rs",
        ),
        (
            json!({"path":"src/parser.rs","pages":"1","offset":10}),
            "src/parser.rs",
        ),
        (json!({"path":"src/SECRET.rs","limit":5}), ""),
    ] {
        let mut state = AppState::new(".");
        state.session_id = Some(owner);
        let event = AgentEvent::ToolCallStarted {
            session_id: owner,
            message_id: Uuid::new_v4(),
            call_id: "read-1".into(),
            name: "read".into(),
            arguments: args,
        };
        state.apply_event_with(&event, || {
            Some(ProtectedValues::from_values(vec![
                "71029942".to_owned(),
                "SECRET".to_owned(),
            ]))
        });
        let card: &ToolCard = state.tool_card(0).unwrap();
        assert_eq!(card.arguments_summary(), expected);
        let (rows, _) = transcript_lines(&state, 110, &Theme::default());
        let label = rows[0].to_string();
        assert!(label.contains(expected), "{label}");
        assert!(
            !label.contains("71029942") && !label.contains("SECRET") && !label.contains("PRIVATE")
        );
        state.view.hide_tool_details = true;
        let hidden = transcript_lines(&state, 110, &Theme::default()).0[0].to_string();
        assert!(
            !hidden.contains("parser.rs")
                && !hidden.contains("offset")
                && !hidden.contains("limit")
        );
    }
}
