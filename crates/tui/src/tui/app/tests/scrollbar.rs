use super::*;
use crate::tui::{state::MOUSE_SCROLL_LINES, theme::Theme};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest};

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

fn rows(host: &mut Host, count: usize) {
    host.state.view.scrollbar = true;
    host.state.transcript = (0..count)
        .map(|i| TranscriptEntry::User {
            text: format!("row {i}"),
        })
        .collect();
    host.state.follow_latest();
}

fn thumb(host: &mut Host, width: u16, height: u16) -> Vec<u16> {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let screen = terminal.backend().buffer();
    (0..height)
        .filter(|&y| {
            screen
                .cell((width - 1, y))
                .is_some_and(|cell| cell.symbol() == "┃")
        })
        .collect()
}

fn max_scroll(host: &Host, width: u16) -> usize {
    render::transcript_lines(&host.state, usize::from(width - 1), &Theme::default())
        .0
        .len()
        .saturating_sub(host.state.viewport_rows)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers,
    })
}

async fn pointer(host: &mut Host, kind: MouseEventKind, x: u16, y: u16) -> bool {
    host.handle_terminal_event(mouse(kind, x, y, KeyModifiers::NONE))
        .await
}

#[tokio::test]
async fn scrollbar_real_thumb_preserves_grab_offset_pages_once_and_releases_anywhere() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    rows(&mut host, 22);
    host.state.composer.set_text("draft stays here");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let painted = thumb(&mut host, 80, 28);
    assert!(painted.len() > 2);
    let page = host.state.viewport_rows;
    let bottom = *painted.last().unwrap();
    let start = bottom + 1 - page as u16;
    let grip = (painted.len() / 2) as u16;
    let pressed = painted[0] + grip;
    assert!(!pointer(&mut host, DOWN, 79, pressed).await);
    assert!(!pointer(&mut host, DRAG, 79, pressed).await);
    assert!(host.state.follow_latest);
    assert!(pointer(&mut host, DRAG, 64, start + grip + 3).await);
    assert_eq!(thumb(&mut host, 80, 28)[0], start + 3);
    assert!(!host.state.follow_latest);
    assert!(pointer(&mut host, DRAG, 32, 0).await);
    assert_eq!(host.state.scroll_back, max_scroll(&host, 80));
    assert_eq!(thumb(&mut host, 80, 28)[0], start);
    assert!(!pointer(&mut host, UP, 1, 0).await);
    assert!(!pointer(&mut host, DRAG, 79, bottom).await);
    let head = host.state.scroll_back;
    assert!(pointer(&mut host, DOWN, 79, bottom).await);
    assert_eq!(host.state.scroll_back, head - page);
    thumb(&mut host, 80, 28);
    assert!(!pointer(&mut host, DRAG, 79, start).await);
    assert!(!pointer(&mut host, UP, 79, start).await);
    assert!(pointer(&mut host, DOWN, 79, start).await);
    assert_eq!(host.state.scroll_back, head);
    thumb(&mut host, 80, 28);
    assert!(!pointer(&mut host, DOWN, 79, start).await);
    assert!(pointer(&mut host, DRAG, 1, 100).await);
    assert_eq!(host.state.scroll_back, 0);
    assert!(host.state.follow_latest);
    assert_eq!(host.state.composer.text(), "draft stays here");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn scrollbar_wrapped_filtered_geometry_keeps_anchor_while_new_content_arrives() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    rows(&mut host, 14);
    host.state.transcript.insert(
        2,
        TranscriptEntry::Reasoning {
            message_id: Uuid::new_v4(),
            text: "private ".repeat(200),
        },
    );
    host.state.transcript.push(TranscriptEntry::User {
        text: "wrap wide 界 ".repeat(220),
    });
    let unfiltered = max_scroll(&host, 33);
    host.state.view.hide_thinking = true;
    let painted = thumb(&mut host, 33, 19);
    let filtered = max_scroll(&host, 33);
    assert!(unfiltered > filtered);
    assert!(filtered > max_scroll(&host, 92));
    assert_eq!(painted.len(), 1);
    let y = painted[0];
    assert!(!pointer(&mut host, DOWN, 32, y).await);
    assert!(pointer(&mut host, DRAG, 32, 0).await);
    assert_eq!(host.state.scroll_back, filtered);
    assert!(!pointer(&mut host, UP, 32, 0).await);
    thumb(&mut host, 33, 19);
    let anchor = (host.state.viewport_entry, host.state.viewport_line);
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "new rows".repeat(50),
    });
    thumb(&mut host, 33, 19);
    assert_eq!(
        (host.state.viewport_entry, host.state.viewport_line),
        anchor
    );
    assert_eq!(host.state.scroll_back, max_scroll(&host, 33));
    assert!(!host.state.follow_latest);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn scrollbar_excludes_nonprimary_buttons_modifiers_off_track_and_idle_movement() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    rows(&mut host, 2200);
    let bar = thumb(&mut host, 100, 20);
    assert_eq!(bar.len(), 1);
    let y = bar[0];
    for (kind, column, row, modifier) in [
        (DOWN, 98, y, KeyModifiers::NONE),
        (DOWN, 99, 0, KeyModifiers::NONE),
        (DOWN, 99, y + 1, KeyModifiers::NONE),
        (DOWN, 99, y, KeyModifiers::SHIFT),
        (
            MouseEventKind::Down(MouseButton::Right),
            99,
            y,
            KeyModifiers::NONE,
        ),
    ] {
        assert!(
            !host
                .handle_terminal_event(mouse(kind, column, row, modifier))
                .await
        );
        assert!(!pointer(&mut host, DRAG, 99, 2).await);
    }
    // Idle motion must not trigger another full transcript layout.
    for _ in 0..1024 {
        assert!(!pointer(&mut host, MouseEventKind::Moved, 99, 2).await);
    }
    assert!(!pointer(&mut host, DOWN, 99, y).await);
    assert!(!pointer(&mut host, DRAG, 99, y).await);
    assert!(pointer(&mut host, MouseEventKind::ScrollUp, 99, y).await);
    assert_eq!(host.state.scroll_back, MOUSE_SCROLL_LINES);
    assert!(!pointer(&mut host, DRAG, 99, 1).await);
    assert!(pointer(&mut host, MouseEventKind::ScrollDown, 99, y).await);
    assert!(host.state.follow_latest);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn scrollbar_loses_grip_on_interruption_without_acting_on_the_new_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for reason in [
        "resize",
        "focus",
        "capture",
        "toggle",
        "filter",
        "session",
        "workspace",
        "epoch",
        "overlay",
        "approval",
        "cancel",
        "rejected",
        "quit",
        "leader",
        "shell",
    ] {
        let mut host = test_host(&fixture).await;
        rows(&mut host, 60);
        let row = thumb(&mut host, 90, 20)[0];
        assert!(!pointer(&mut host, DOWN, 89, row).await, "{reason}");
        match reason {
            "resize" => {
                host.handle_terminal_event(Event::Resize(94, 27)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "capture" => host.state.view.mouse_capture = false,
            "toggle" => host.state.view.scrollbar = false,
            "filter" => host.state.view.hide_thinking = !host.state.view.hide_thinking,
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root.push("different"),
            "epoch" => host.state.transcript_epoch += 1,
            "overlay" => host.state.open_help(),
            "approval" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "pending".into(),
                description: None,
            }),
            "cancel" => host.state.cancelling = true,
            "rejected" => host.state.composer.rejected_setup = true,
            "quit" => host.state.quit_armed = true,
            "leader" => host.state.leader_at = Some(Instant::now()),
            "shell" => host.state.user_shell = UserShell::Editing,
            _ => unreachable!(),
        }
        pointer(&mut host, DRAG, 89, 1).await;
        assert!(host.state.scrollbar_input.is_none(), "{reason}");
        assert_eq!(host.state.scroll_back, 0, "{reason}");
        assert!(host.state.follow_latest, "{reason}");
        if reason == "approval" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .is_some_and(|p| p.answered.is_none()));
        }
        if reason == "quit" {
            assert!(host.state.quit_armed);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn scrollbar_repaint_discards_stale_grips_and_unpainted_tracks() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    rows(&mut host, 64);
    let row = thumb(&mut host, 90, 20)[0];
    assert!(!pointer(&mut host, DOWN, 89, row).await);
    let replacement = thumb(&mut host, 90, 17)[0];
    assert!(!pointer(&mut host, DRAG, 89, 0).await);
    assert!(host.state.follow_latest);
    assert!(!pointer(&mut host, DOWN, 89, replacement).await);
    thumb(&mut host, 5, 17);
    assert!(host.state.scrollbar_input.is_none());
    assert!(!pointer(&mut host, DRAG, 4, 0).await);
    assert!(host.state.follow_latest);
    rows(&mut host, 1);
    thumb(&mut host, 90, 20);
    assert!(host.state.scrollbar_input.is_none());
    assert!(!pointer(&mut host, DOWN, 89, 3).await);
    rows(&mut host, 60);
    host.state.view.mouse_capture = false;
    assert!(!thumb(&mut host, 90, 20).is_empty());
    assert!(host.state.scrollbar_input.is_none());
    assert!(!pointer(&mut host, DOWN, 89, 3).await);
    assert!(host.state.follow_latest);
    provider.shutdown();
}

#[tokio::test]
async fn message_jumps_align_short_tails_and_manual_scrolling_moves_from_the_painted_row() {
    use super::fork_picker::draw;
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.composer.set_text("local draft");
        host.state.transcript = vec![
            TranscriptEntry::User {
                text: "FIRST_PROMPT".into(),
            },
            TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "EARLY_REPLY".into(),
            },
            TranscriptEntry::User {
                text: "LAST_PROMPT".into(),
            },
            TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "FINAL_REPLY".into(),
            },
        ];
        let page = draw(&mut host, 92, 28);
        assert!(page.contains("FIRST_PROMPT") && page.contains("FINAL_REPLY"));
        assert_eq!(host.state.viewport_padding, 0);
        host_key(&mut host, KeyCode::PageUp, KeyModifiers::ALT).await;
        for (width, height) in [(92, 28), (43, 13), (110, 30)] {
            let screen = draw(&mut host, width, height);
            assert!(
                screen.contains("FINAL_REPLY") && !screen.contains("LAST_PROMPT"),
                "{screen}"
            );
            assert_eq!(host.state.viewport_entry, Some(3));
            assert_eq!(host.state.viewport_line, 0);
            assert!((1..host.state.viewport_rows).contains(&host.state.viewport_padding));
        }
        let pad = host.state.viewport_padding;
        host.state.scroll_up(1);
        draw(&mut host, 110, 30);
        assert_eq!(host.state.viewport_padding, pad - 1);
        assert_eq!(host.state.viewport_entry, Some(2));
        host.state.scroll_down(1);
        assert!(draw(&mut host, 110, 30).contains("FIRST_PROMPT"));
        assert!(host.state.follow_latest);
        assert_eq!(host.state.viewport_padding, 0);

        host_key(&mut host, KeyCode::End, KeyModifiers::ALT).await;
        let last = draw(&mut host, 110, 30);
        assert!(last.contains("LAST_PROMPT") && last.contains("FINAL_REPLY"));
        assert!(!last.contains("EARLY_REPLY"));
        assert_eq!(host.state.viewport_entry, Some(2));
        host_key(&mut host, KeyCode::PageUp, KeyModifiers::ALT).await;
        let previous = draw(&mut host, 110, 30);
        assert!(previous.contains("EARLY_REPLY") && !previous.contains("FIRST_PROMPT"));
        assert_eq!(host.state.viewport_entry, Some(1));
        host_key(&mut host, KeyCode::PageDown, KeyModifiers::ALT).await;
        assert_eq!(draw(&mut host, 110, 30), last);
        host.state.transcript.push(TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "new output ".repeat(230),
        });
        let grown = draw(&mut host, 110, 30);
        assert!(grown.contains("LAST_PROMPT") && !grown.contains("EARLY_REPLY"));
        assert_eq!(host.state.viewport_entry, Some(2));
        assert_eq!(host.state.viewport_padding, 0);
        // Mini can fit this exact tail with no unused rows. Verify the
        // full offset, then keep the same text and shorten the window.
        let wrapped =
            render::transcript_lines(&host.state, host.state.transcript_width, &Theme::default()).0;
        let start = wrapped
            .iter()
            .position(|line| line.to_string().contains("LAST_PROMPT"))
            .unwrap()
            - usize::from(!mini);
        let height = host.state.viewport_rows;
        let offset = wrapped.len() - start - height;
        assert_eq!(host.state.scroll_back, offset);
        assert!(draw(&mut host, 110, 16).contains("LAST_PROMPT"));
        assert_eq!(host.state.viewport_entry, Some(2));
        assert_eq!(
            host.state.scroll_back,
            offset + height - host.state.viewport_rows
        );
        assert!(host.state.scroll_back > 0);
        host_key(&mut host, KeyCode::End, KeyModifiers::CONTROL).await;
        draw(&mut host, 110, 30);
        assert!(host.state.follow_latest && host.state.navigation_cursor.is_none());
        assert_eq!(host.state.scroll_back, 0);
        assert_eq!(host.state.composer.text(), "local draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn message_jump_padding_yields_to_the_painted_track_and_session_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    rows(&mut host, 32);
    let session = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    host.state.adjacent_prompt(false);
    let grip = thumb(&mut host, 80, 23);
    let extra = host.state.viewport_padding;
    assert!(extra > 0);
    assert_eq!(host.state.viewport_entry, Some(31));
    let page = host.state.viewport_rows;
    assert!(pointer(&mut host, DOWN, 79, grip[0] - 1).await);
    thumb(&mut host, 80, 23);
    assert_eq!(host.state.viewport_padding, 0);
    assert_eq!(host.state.scroll_back, page - extra);
    host.state.follow_latest();
    host.state.adjacent_prompt(false);
    let grip = thumb(&mut host, 80, 23);
    assert!(!pointer(&mut host, DOWN, 79, grip[0]).await);
    assert!(pointer(&mut host, DRAG, 79, 0).await);
    thumb(&mut host, 80, 23);
    assert_eq!(host.state.viewport_entry, Some(0));
    assert_eq!(host.state.scroll_back, max_scroll(&host, 80));
    assert_eq!(host.state.viewport_padding, 0);
    host.state.follow_latest();
    host.state.adjacent_prompt(false);
    thumb(&mut host, 80, 23);
    assert!(host.state.viewport_padding > 0);
    let messages = [Message::text(host.session_id, Role::User, "replacement", 1)];
    host.state.begin_session(&session, &messages);
    assert_eq!(host.state.viewport_padding, 0);
    assert!(host.state.navigation_cursor.is_none() && host.state.follow_latest);
    assert!(super::fork_picker::draw(&mut host, 80, 23).contains("replacement"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

mod latest {
    use super::*;
    use ratatui::{backend::TestBackend, buffer::Buffer, style::Modifier, Terminal};

    fn paint(host: &mut Host, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn row(screen: &Buffer, y: u16) -> String {
        (0..screen.area.width)
            .map(|x| screen[(x, y)].symbol())
            .collect()
    }

    fn point(host: &mut Host) -> u16 {
        let screen = paint(host, 112, 26);
        let p = host
            .state
            .latest_pointer
            .as_ref()
            .expect("scrolled control");
        assert_eq!(p.hit.y, 0);
        assert_eq!(p.hit.height, 1);
        let label = (p.hit.x..p.hit.right())
            .map(|x| {
                let cell = &screen[(x, 0)];
                assert!(cell.modifier.contains(Modifier::UNDERLINED));
                cell.symbol()
            })
            .collect::<String>();
        assert_eq!(label, "Jump to latest ↓");
        p.hit.x + 1
    }

    #[tokio::test]
    async fn latest_after_last_prompt_jump_rechecks_even_a_padding_only_anchor() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        for mini in [false, true] {
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(8);
            rows(&mut host, 42);
            host.state.composer.set_text("draft unchanged");
            host.state.last_prompt();
            let x = point(&mut host);
            assert_eq!(host.state.scroll_back, 0);
            let extra = host.state.viewport_padding;
            assert!(extra > 1 && !host.state.follow_latest);
            assert!(pointer(&mut host, DOWN, x, 0).await);
            host.state.viewport_padding -= 1;
            assert!(!pointer(&mut host, UP, x, 0).await);
            assert!(!host.state.follow_latest);
            let x = point(&mut host);
            assert_eq!(host.state.viewport_padding, extra);
            assert!(pointer(&mut host, DOWN, x, 0).await);
            paint(&mut host, 112, 24);
            pointer(&mut host, UP, x, 0).await;
            assert!(!host.state.follow_latest);
            let x = point(&mut host);
            assert!(pointer(&mut host, DOWN, x, 0).await);
            pointer(&mut host, DRAG, x + 1, 0).await;
            pointer(&mut host, UP, x, 0).await;
            assert!(!host.state.follow_latest);
            let x = point(&mut host);
            assert!(pointer(&mut host, DOWN, x, 0).await);
            assert!(pointer(&mut host, UP, x, 0).await);
            assert!(host.state.follow_latest && host.state.navigation_cursor.is_none());
            assert_eq!(host.state.viewport_padding, 0);
            assert!(!row(&paint(&mut host, 112, 26), 0).contains("latest"));
            assert!(host.state.latest_pointer.is_none());
            assert_eq!(host.state.composer.text(), "draft unchanged");
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn latest_click_matches_ctrl_end_and_tracks_new_output_without_moving_the_draft() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        rows(&mut host, 65);
        host.state.composer.set_text("private question");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        assert!(!row(&paint(&mut host, 112, 26), 0).contains("latest"));
        assert!(host.state.latest_pointer.is_none());
        host_key(&mut host, KeyCode::Home, KeyModifiers::CONTROL).await;
        let x = point(&mut host);
        let offset = host.state.scroll_back;
        assert!(pointer(&mut host, DOWN, x, 0).await);
        assert_eq!(offset, host.state.scroll_back);
        assert_eq!(point(&mut host), x);
        assert!(pointer(&mut host, UP, x, 0).await);
        assert!(host.state.follow_latest && host.state.latest_pointer.is_none());
        assert!(host.state.navigation_cursor.is_none() && host.state.selected_tool.is_none());
        let clicked = paint(&mut host, 112, 26);
        assert!(row(&clicked, 0).contains("ready") && !row(&clicked, 0).contains("latest"));
        host_key(&mut host, KeyCode::Home, KeyModifiers::CONTROL).await;
        point(&mut host);
        host_key(&mut host, KeyCode::End, KeyModifiers::CONTROL).await;
        let keyboard = paint(&mut host, 112, 26);
        assert_eq!(clicked, keyboard);
        host.state.transcript.push(TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "LIVE_TAIL".into(),
        });
        let grown = paint(&mut host, 112, 26);
        assert!((1..26).any(|y| row(&grown, y).contains("LIVE_TAIL")));
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.text(), "private question");
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn latest_hit_needs_the_same_visible_anchor_after_press_and_release() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        for case in [
            "drag",
            "out",
            "move",
            "right",
            "shift",
            "wheel",
            "resize",
            "repaint",
            "focus",
            "anchor",
            "owner",
            "epoch",
            "changed",
            "capture",
            "debug",
            "help",
            "permission",
            "leader",
            "pane",
            "quiet",
        ] {
            let mut host = test_host(&fixture).await;
            rows(&mut host, 46);
            host.state.scroll_up(30);
            let x = point(&mut host);
            let down = if case == "right" {
                MouseEventKind::Down(MouseButton::Right)
            } else {
                DOWN
            };
            let mods = if case == "shift" {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            host.handle_terminal_event(mouse(down, x, 0, mods)).await;
            match case {
                "drag" => {
                    pointer(&mut host, DRAG, x, 0).await;
                }
                "move" => {
                    pointer(&mut host, MouseEventKind::Moved, x, 0).await;
                }
                "wheel" => {
                    pointer(&mut host, MouseEventKind::ScrollDown, x, 0).await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(112, 26)).await;
                }
                "repaint" => {
                    paint(&mut host, 112, 24);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "anchor" => host.state.viewport_line += 1,
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "epoch" => host.state.transcript_epoch += 1,
                "changed" => host.state.transcript.push(TranscriptEntry::User {
                    text: "later".into(),
                }),
                "capture" => host.state.view.mouse_capture = false,
                "debug" => host.state.debug.panel = true,
                "help" => host.state.open_help(),
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "request".into(),
                    description: None,
                }),
                "leader" => host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await,
                "pane" => host.state.workspace_root.push("other"),
                "quiet" => host.state.view.hide_thinking = !host.state.view.hide_thinking,
                _ => {}
            }
            let before = host.state.scroll_back;
            let end = if case == "out" { x + 1 } else { x };
            pointer(&mut host, UP, end, 0).await;
            assert_eq!(host.state.scroll_back, before, "{case}");
            assert!(before > 0 && !host.state.follow_latest, "{case}");
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn inspection_shortcut_advertises_effective_latest_command_without_mouse() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            rows(&mut host, 55);
            host.state.view.mouse_capture = false;
            host.state.mini_replay = mini.then_some(30);
            for (binding, hint, code, modifiers) in [
                ("f5", "F5 latest", KeyCode::F(5), KeyModifiers::NONE),
                (
                    "none",
                    "Ctrl+Alt+G latest",
                    KeyCode::Char('g'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                ),
            ] {
                host.state.keymap =
                    serde_json::from_value(serde_json::json!({"session.last":binding})).unwrap();
                host.state.scroll_up(16);
                let label = row(&paint(&mut host, 98, 21), 0);
                assert!(
                    label.contains(hint) && !label.contains("Ctrl+End"),
                    "{label}"
                );
                assert!(host.state.latest_pointer.is_none());
                host_key(&mut host, code, modifiers).await;
                assert!(host.state.follow_latest && host.state.scroll_back == 0);
                assert!(!row(&paint(&mut host, 98, 21), 0).contains("latest"));
            }
            host.state.keymap =
                serde_json::from_str(r#"{"leader":"f5,f6","session.last":"<leader>z"}"#).unwrap();
            host.state.scroll_up(16);
            assert!(row(&paint(&mut host, 98, 21), 0).contains("F6 Z latest"));
            host_key_plain(&mut host, KeyCode::F(6)).await;
            host_key_plain(&mut host, KeyCode::Char('z')).await;
            assert!(host.state.follow_latest && host.state.scroll_back == 0);
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn latest_cue_fits_beside_priority_badges_and_disappears_when_content_fits() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        rows(&mut host, 55);
        host.state.scroll_up(16);
        host.state.auto_approve = true;
        let compact = paint(&mut host, 27, 21);
        assert!(row(&compact, 0).contains("AUTO") && row(&compact, 0).contains("ready"));
        assert!(
            row(&compact, 0).contains("Latest ↓"),
            "{}",
            row(&compact, 0)
        );
        assert_eq!(host.state.latest_pointer.as_ref().unwrap().hit.width, 8);
        let tiny = paint(&mut host, 19, 21);
        assert!(row(&tiny, 0).contains("AUTO") && row(&tiny, 0).contains("ready"));
        assert!(host.state.latest_pointer.is_none());
        host.state.quit_armed = true;
        let warning = paint(&mut host, 52, 21);
        assert!(row(&warning, 0).contains("Esc again to quit"));
        assert!(host.state.latest_pointer.is_none());
        host.state.quit_armed = false;
        host.state.view.mouse_capture = false;
        assert!(row(&paint(&mut host, 98, 21), 0).contains("Ctrl+End latest"));
        assert!(host.state.latest_pointer.is_none());
        host.state.view.mouse_capture = true;
        point(&mut host);
        host.state.transcript.truncate(1);
        let fits = paint(&mut host, 112, 26);
        assert!(host.state.latest_pointer.is_none());
        assert!(!row(&fits, 0).contains("latest"));
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}
