use super::*;
use crate::tui::{
    render::transcript_lines,
    state::{ToolCard, ToolStatus},
    theme::{ColorMode, Theme},
};

fn render(state: &AppState, width: usize) -> String {
    let (lines, ranges) = transcript_lines(state, width, &Theme::default());
    assert_eq!(ranges.len(), 1);
    let line = &lines[ranges[0].0];
    let text = line.to_string();
    assert!(line.width() <= width, "width={width} {text:?}");
    assert!(!text.contains("PRIVATE"), "{text}");
    if state.ascii_mini() {
        assert!(text.is_ascii(), "{text}");
    }
    text
}

#[test]
fn inline_tool_rows_keep_the_current_status_and_never_advertise_unreviewed_inputs() {
    for ascii in [false, true] {
        for (name, args) in [
            ("webfetch", json!({"url":"https://example.test/?PRIVATE"})),
            ("websearch", json!({"query":"PRIVATE_SEARCH"})),
            ("skill", json!({"name":"PRIVATE_SKILL"})),
            (
                "question",
                json!({"questions":[{"question":"PRIVATE_QUESTION"}]}),
            ),
            (
                "todowrite",
                json!({"todos":[{"content":"PRIVATE_ITEM","status":"pending"}]}),
            ),
            (
                "subagent",
                json!({"prompt":"PRIVATE_WORKER","background":true}),
            ),
            ("bash", json!({"command":"PRIVATE_COMMAND"})),
        ] {
            let mut state = AppState::new(".");
            let session_id = Uuid::new_v4();
            let message_id = Uuid::new_v4();
            state.session_id = Some(session_id);
            state.busy = true;
            state.mini_replay = ascii.then_some(20);
            state.colors.choice = Some(if ascii {
                ColorMode::Never
            } else {
                ColorMode::Always
            });
            let started = AgentEvent::ToolCallStarted {
                session_id,
                message_id,
                call_id: "one".into(),
                name: name.into(),
                arguments: args,
            };
            state.apply_event(&started);
            let running = render(&state, 25);
            assert!(
                running.contains(name)
                    && running.contains("running")
                    && (name == "bash" || running.ends_with("running")),
                "{running}"
            );
            let wide = render(&state, 100);
            assert!(
                wide.contains(name) && wide.contains("running ") && wide.ends_with('s'),
                "{wide}"
            );
            state.apply_event(&AgentEvent::ToolCallCompleted {
                session_id,
                message_id,
                call_id: "one".into(),
                name: name.into(),
                output: "PRIVATE_RESULT".into(),
                is_error: false,
                cancelled: false,
                exit_code: None,
                diff: None,
                truncated: false,
                images: vec![],
            });
            let done = render(&state, 26);
            let mark = if ascii { "+ " } else { "✓ " };
            assert!(
                done.contains(&format!("{mark}{name}")) && !done.contains("running"),
                "{done}"
            );
            if name == "subagent" {
                state.bind_worker_activity(&[(message_id, "one".into())]);
                let short = render(&state, 23);
                assert!(
                    short.ends_with("active") && !short.contains(mark),
                    "{short}"
                );
                assert!(render(&state, 100).contains("Worker active"));
                state.bind_worker_activity(&[]);
                assert!(render(&state, 23).contains(mark));
            }
            state.view.hide_tool_details = true;
            assert!(render(&state, 100).contains("details hidden"));
        }
    }
}

#[test]
fn compact_tool_headers_preserve_gutter_and_only_print_whole_exit_codes_and_shortcuts() {
    for ascii in [false, true] {
        let mut state = AppState::new(".");
        state.mini_replay = ascii.then_some(20);
        state.colors.choice = Some(if ascii {
            ColorMode::Never
        } else {
            ColorMode::Always
        });
        for (name, status, exit) in [
            ("websearch", ToolStatus::Running, None),
            ("websearch", ToolStatus::Cancelled, None),
            ("subagent", ToolStatus::Unknown, None),
            ("session_control", ToolStatus::Error, None),
            ("really_long_mcp_name", ToolStatus::Completed, None),
            ("bash", ToolStatus::Completed, Some(0)),
            ("bash", ToolStatus::Error, Some(u32::MAX)),
        ] {
            let mut card = ToolCard::new("test", name, json!({"command":"PRIVATE_COMMAND"}));
            card.status = status;
            card.duration_ms = Some(u64::MAX);
            card.exit_code = exit;
            state.transcript = vec![TranscriptEntry::Tool(Box::new(card))];
            for hidden in [true, false] {
                state.view.hide_tool_details = hidden;
                for width in 1..=116 {
                    let row = render(&state, width);
                    if let Some(code) = exit {
                        if row.contains("exit") {
                            assert!(row.contains(&format!("exit {code}")), "{row}");
                        }
                        if width >= 30 {
                            assert!(row.contains(&format!("exit {code}")), "{row}");
                        }
                    }
                    if width >= 3 {
                        let expected = match (hidden, ascii) {
                            (true, true) => '.',
                            (true, false) => '·',
                            (false, true) => '>',
                            (false, false) => '▸',
                        };
                        assert_eq!(row.chars().nth(2), Some(expected), "{row}");
                    }
                    if row.contains("details") {
                        assert!(hidden && row.contains("details hidden"), "{row}");
                    }
                    if width >= 26 {
                        let required = match status {
                            ToolStatus::Running => "running",
                            ToolStatus::Unknown => "unknown",
                            ToolStatus::Cancelled => "cancelled",
                            ToolStatus::Error if exit.is_none() => "failed",
                            _ => continue,
                        };
                        assert!(row.contains(required), "{width}: {row}");
                    }
                }
            }
        }
    }
}
