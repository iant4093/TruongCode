use super::*;
use crate::tui::state::ToolCard;
use ratatui::{backend::TestBackend, Terminal};

const PATH: &str =
    "src/components/navigation/sidebar/sections/project-tree/expanded-folder-row.tsx";
const REQUEST: &str = "Rename every expanded folder row in the project tree so that the sidebar and the file picker share one component";

fn review(state: &mut AppState) {
    state.transcript.push(TranscriptEntry::User {
        text: format!("{REQUEST}\n{} end", "u".repeat(68)),
    });
    for (name, args) in [
        ("write", json!({"path":PATH,"content":"private argument"})),
        (
            "edit",
            json!({"path":PATH,"old_string":"old","new_string":"private argument"}),
        ),
        ("apply_patch", json!({"patch":"private argument"})),
    ] {
        let mut card = ToolCard::new(name, name, args);
        card.status = ToolStatus::Completed;
        card.expanded = true;
        card.output = format!("Changed {PATH} in {name}");
        card.diff = Some(format!(
            "- {name}_{}ending\n+ {name}_{}finish",
            "a".repeat(62),
            "b".repeat(62)
        ));
        state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    }
    state.push_notice(NoticeKind::Success, format!("Rewound one prompt.\n{PATH}"));
}

fn paint(state: &mut AppState, width: u16, height: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|frame| render::draw_interactive(frame, state))
        .unwrap();
    term.backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect())
        .collect()
}

#[test]
fn two_columns_stay_clear_beside_wrapped_prompts_tool_targets_diffs_and_action_notices() {
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(20);
        review(&mut state);
        for scrollbar in [false, true] {
            state.view.scrollbar = scrollbar;
            let screen = paint(&mut state, 60, 50);
            // Measure the two content cells immediately before any
            // visible right-edge track. Check every wrapped prompt word.
            let visible = screen[1..=state.viewport_rows]
                .iter()
                .map(|line| {
                    if scrollbar {
                        line.strip_suffix(['│', '┃']).unwrap_or(line)
                    } else {
                        line.as_str()
                    }
                })
                .collect::<Vec<_>>();
            let text = visible.join("\n");
            let prompt = visible
                .iter()
                .filter_map(|row| row.strip_prefix(if mini { "› " } else { "▌ " }))
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                prompt.contains(REQUEST) && prompt.contains("one component"),
                "{text}"
            );
            for token in [
                "Rename every",
                "write src/components",
                "edit src/components",
                "apply_patch",
                "Rewound one prompt.",
                "expanded-folder-row.tsx",
            ] {
                assert!(text.contains(token), "{token}: {text}");
            }
            assert_eq!(text.matches("ending").count(), 3, "{text}");
            assert_eq!(text.matches("finish").count(), 3, "{text}");
            assert!(!text.contains("private argument"));
            for row in visible {
                assert!(row.ends_with("  "), "{row:?} in {text}");
            }
        }
    }
}

#[test]
fn compact_margin_keeps_the_scroll_track_at_the_edge_and_tiny_widths_usable() {
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(30);
        state.transcript.push(TranscriptEntry::User {
            text: "abcdefghijklmnopqrstuvwxyz".repeat(180),
        });
        for scrollbar in [false, true] {
            state.view.scrollbar = scrollbar;
            let screen = paint(&mut state, 60, 14);
            assert_eq!(state.transcript_width, if scrollbar { 57 } else { 58 });
            let body = &screen[1..=state.viewport_rows];
            assert!(body.iter().any(|line| line.contains("abcd")));
            if scrollbar {
                assert!(body.iter().any(|line| line.ends_with("  ┃")));
                assert!(body
                    .iter()
                    .all(|line| line.ends_with("  ┃") || line.ends_with("  │")));
            } else {
                assert!(body.iter().all(|line| line.ends_with("  ")));
            }
            for width in [1, 5, 20, 26, 32] {
                let _ = paint(&mut state, width, 14);
                let cells = width - u16::from(scrollbar && width >= 6);
                assert_eq!(
                    state.transcript_width,
                    usize::from(cells),
                    "{width}, {scrollbar}"
                );
            }
        }
    }
}

#[tokio::test]
async fn compact_review_aligns_hits_find_and_drag_selection_with_the_same_wrap() {
    use crossterm::event::{
        MouseButton::Left,
        MouseEvent,
        MouseEventKind::{Down, Drag, Up},
    };
    let provider = MockAnthropic::start().await;
    let mouse = |kind, (column, row)| {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };
    let at = |rows: &[String], part: &str| {
        rows.iter()
            .enumerate()
            .find_map(|(y, line)| {
                let (prefix, _) = line.split_once(part)?;
                Some((prefix.chars().count() as u16, y as u16))
            })
            .unwrap_or_else(|| panic!("missing {part} in {rows:?}"))
    };
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(10);
        // A physical disclosure needs a paired result in the active chat.
        let at_ms = opencode_core::now_millis();
        for (role, part) in [
            (Role::User, MessagePart::text(REQUEST)),
            (
                Role::Assistant,
                MessagePart::tool_call("w", "write", json!({"path":PATH,"content":"hidden"})),
            ),
            (
                Role::Tool,
                MessagePart::tool_result("w", "write", "safe receipt", false, false),
            ),
        ] {
            let item = Message::new(host.session_id, role, vec![part], at_ms);
            host.runtime.repository.append_message(&item).unwrap();
        }
        host.load_session(host.session_id).await;
        host.state.view.scrollbar = false;
        host.state.composer.set_text("private draft");
        let frame = paint(&mut host.state, 60, 25);
        let arrow = at(&frame, "▸ ✓ write");
        for point in [(59, arrow.1), arrow] {
            for kind in [Down(Left), Up(Left)] {
                host.handle_terminal_event(mouse(kind, point)).await;
            }
            let visible = paint(&mut host.state, 60, 25);
            assert_eq!(
                visible.concat().contains("safe receipt"),
                point == arrow,
                "{visible:?}"
            );
        }
        let frame = paint(&mut host.state, 60, 25);
        let start = at(&frame, "Rename");
        let (x, y) = at(&frame, "component");
        assert!(y > start.1);
        let end = (x + 8, y);
        for event in [
            mouse(Down(Left), start),
            mouse(Drag(Left), end),
            mouse(Up(Left), end),
        ] {
            host.selection_event(&event, async |_| panic!("automatic copy"))
                .await;
            paint(&mut host.state, 60, 25);
        }
        let mut copied = None;
        let key = Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        host.selection_event(&key, async |payload| {
            assert!(copied.replace(payload.to_string()).is_none());
            Ok("Copied.")
        })
        .await;
        assert_eq!(copied.as_deref(), Some(REQUEST));
        host.state.open_navigation(false, "component");
        paint(&mut host.state, 60, 25);
        host_key_plain(&mut host, KeyCode::Enter).await;
        for width in [60, 41, 76] {
            let frame = paint(&mut host.state, width, 25);
            at(&frame, "component");
            assert!(host
                .state
                .find_focus
                .as_ref()
                .and_then(|focus| focus.resolve(&host.state, host.state.transcript_width))
                .is_some());
        }
        assert_eq!(host.state.composer.text(), "private draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
