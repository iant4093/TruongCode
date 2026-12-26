use super::slash_pointer::{click, event, paint, DOWN, UP};
use super::*;
use crossterm::event::{MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;

mod drag;

const LABEL: &str = "[Pasted 3 lines]";
const BODY: &str = "start\nmiddle\nend";

fn frame(host: &mut Host, width: u16) -> Buffer {
    let frame = paint(host, width, 28);
    host.paint_paste_labels(frame.area.as_size());
    frame
}

fn points(host: &mut Host) -> Vec<(u16, u16)> {
    let frame = frame(host, 120);
    let mut points = Vec::new();
    for y in 0..frame.area.height {
        for x in 0..=frame.area.width - LABEL.len() as u16 {
            if LABEL
                .bytes()
                .enumerate()
                .all(|(i, c)| frame[(x + i as u16, y)].symbol().as_bytes() == [c])
            {
                points.push((x + 2, y));
            }
        }
    }
    points
}

fn preview(host: &Host) -> String {
    host.state.editor_layout(120).preview.chars.iter().collect()
}

fn cell(frame: &Buffer, symbol: &str) -> (u16, u16) {
    for row in 0..frame.area.height {
        for col in 0..frame.area.width {
            if frame[(col, row)].symbol() == symbol {
                return (col, row);
            }
        }
    }
    panic!("missing visible composer cell {symbol}")
}

#[tokio::test]
async fn composer_wheel_tracks_wrapped_rows_and_never_recalls_or_scrolls_chat_inside() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host.state.composer.set_text("earlier command");
        assert_eq!(
            host.state.composer.take_prompt().as_deref(),
            Some("earlier command")
        );
        // Six soft wraps plus the short row containing the caret.
        let text = format!("{}ø", "x".repeat(6 * 56));
        host.state.composer.set_text(&text);
        let point = cell(&frame(&mut host, 58), "ø");
        let offset = host.state.scroll_back;
        assert_eq!(host.state.composer_width, 56);
        // Moving over and clicking ordinary text need not trigger a redraw.
        for kind in [MouseEventKind::Moved, DOWN, UP] {
            host.handle_terminal_event(event(kind, point)).await;
        }
        for row in [5, 4, 3, 2, 1, 0, 0] {
            host.handle_terminal_event(event(MouseEventKind::ScrollUp, point))
                .await;
            assert_eq!(
                host.state.composer.cursor(),
                1 + row * 56,
                "mini {mini}, row {row}"
            );
            assert_eq!(host.state.composer.text(), text);
            assert_eq!(host.state.scroll_back, offset);
            assert!(!host.state.busy);
        }
        frame(&mut host, 58);
        host.handle_terminal_event(event(MouseEventKind::ScrollDown, point))
            .await;
        assert_eq!(host.state.composer.cursor(), 57);
        host.state.composer.insert_char('Q');
        assert_eq!(
            host.state.composer.text(),
            format!("{}Q{}", &text[..57], &text[57..])
        );
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), text);
        frame(&mut host, 58);
        host.handle_terminal_event(event(MouseEventKind::ScrollUp, (3, 5)))
            .await;
        assert_eq!(host.state.composer.cursor(), 57);
        assert!(host.state.scroll_back > offset);
    }
}

#[tokio::test]
async fn composer_wheel_rejects_changed_projection_owner_and_unpainted_input() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for change in [
        "same-size edit",
        "undo-redo",
        "recall-restore",
        "replacement",
        "cursor",
        "selected",
        "fold",
        "summary",
        "columns",
        "mini",
        "resize",
        "blur",
        "owner",
        "job",
        "epoch",
        "workspace",
        "archive",
        "overlay",
        "disabled",
        "modified",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("an earlier prompt");
        host.state.composer.take_prompt().unwrap();
        host.state.composer.set_text("a\nb\n");
        host.state.handle_paste(BODY);
        host.state.composer.insert_str("\nø");
        let original = host.state.composer.text();
        let point = cell(&frame(&mut host, 80), "ø");
        assert!(host.prompt_wheel.is_some(), "{change}");
        let mut up = event(MouseEventKind::ScrollUp, point);
        match change {
            "same-size edit" => {
                assert!(host.state.composer.backspace());
                host.state.composer.insert_char('ü');
            }
            "undo-redo" => {
                host.state.composer.undo_edit(false);
                host.state.composer.undo_edit(true);
                assert_eq!(host.state.composer.text(), original);
            }
            "recall-restore" => {
                assert!(host.state.composer.history_prev());
                assert!(host.state.composer.history_next());
                assert_eq!(host.state.composer.text(), original);
            }
            "replacement" => host.state.composer.set_text(&original),
            "cursor" => host.state.composer.move_left(),
            "selected" => host.state.composer.select_all(),
            "fold" => {
                host.state.toggle_pastes();
                host.state.toggle_pastes();
            }
            "summary" => host.state.view.paste_summary = false,
            "columns" => host.state.composer_width -= 1,
            "mini" => host.state.mini_replay = Some(3),
            "resize" => {
                host.handle_terminal_event(Event::Resize(64, 20)).await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "owner" => host.checkout_owner = Arc::new(()),
            "job" => host.job_seq += 1,
            "epoch" => host.state.transcript_epoch += 1,
            "workspace" => host.state.workspace_root.push("elsewhere"),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "overlay" => host.state.overlay = Overlay::Help,
            "disabled" => host.state.view.mouse_capture = false,
            "modified" => {
                if let Event::Mouse(mouse) = &mut up {
                    mouse.modifiers = KeyModifiers::SHIFT
                }
            }
            _ => unreachable!(),
        }
        let prior = (
            host.state.composer.text(),
            host.state.composer.cursor(),
            preview(&host),
        );
        host.handle_terminal_event(up).await;
        assert_eq!(
            (
                host.state.composer.text(),
                host.state.composer.cursor(),
                preview(&host)
            ),
            prior,
            "{change}"
        );
        assert!(!host.state.busy);
        assert!(host.active_clipboard.is_none());
    }
}

#[tokio::test]
async fn composer_wheel_respects_folds_pasted_commands_and_the_single_line_transcript() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("ø");
    let point = cell(&frame(&mut host, 80), "ø");
    assert!(host.prompt_wheel.is_none());
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, point))
        .await;
    assert!(host.state.scroll_back > 0);
    assert_eq!(host.state.composer.cursor(), 1);
    host.state.composer.set_text("above\n");
    host.state.handle_paste(BODY);
    host.state.composer.insert_str("\nbelowø");
    let point = cell(&frame(&mut host, 80), "ø");
    assert!(host.paste_pointer.is_some());
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, point))
        .await;
    assert_eq!(host.state.composer.cursor(), "above\n".len());
    assert_eq!(preview(&host), format!("above\n{LABEL}\nbelowø"));
    assert!(host.paste_pointer.is_none());
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, point))
        .await;
    assert_eq!(host.state.composer.text(), format!("above\n{BODY}\nbelowø"));
    assert_eq!(preview(&host), format!("above\n{LABEL}\nbelowø"));
    host.state.composer.clear();
    let text = "/help\nø";
    host.state.handle_paste(text);
    host.state.composer.mark_clipboard_command();
    assert!(host.state.composer.clipboard_command());
    let point = cell(&frame(&mut host, 80), "ø");
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, point))
        .await;
    assert_eq!(host.state.composer.cursor(), 1);
    assert!(host.state.composer.clipboard_command());
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), text);
    assert!(!host.state.busy);
}

#[tokio::test]
async fn paste_pointer_uses_mark_ranges_not_literal_glyphs_and_keeps_the_edit_journal() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        let prefix = format!("界 e\u{301} {LABEL}a");
        host.state.composer.set_text(&prefix);
        host.state.handle_paste(BODY);
        host.state.composer.insert_char('b');
        host.state.handle_paste(BODY);
        let original = host.state.composer.text();
        let cursor = host.state.composer.cursor();
        let targets = points(&mut host);
        assert_eq!(targets.len(), 3);
        click(&mut host, targets[0]).await;
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b{LABEL}"));
        let target = points(&mut host)[2];
        host.handle_terminal_event(event(DOWN, target)).await;
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b{LABEL}"));
        assert_eq!(points(&mut host), targets);
        host.handle_terminal_event(event(UP, target)).await;
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b{BODY}"));
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.text(), original);
        assert!(!host.state.composer.copy_origin());
        assert!(!host.state.composer.plain_queue_input());
        host.state.composer.undo_edit(false);
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b"));
        host.state.composer.undo_edit(true);
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b{BODY}"));
        host.state.handle_paste("later\nstill\nfolded");
        assert_eq!(preview(&host), format!("{prefix}{LABEL}b{BODY}{LABEL}"));
        assert!(!host.state.busy);
        assert!(host.active_clipboard.is_none());
    }
}

#[tokio::test]
async fn paste_pointer_rejects_drag_modifiers_focus_resize_and_mismatched_releases() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.handle_paste(BODY);
    let target = points(&mut host)[0];
    let mut modified = event(DOWN, target);
    if let Event::Mouse(mouse) = &mut modified {
        mouse.modifiers = KeyModifiers::SHIFT;
    }
    for events in [
        vec![event(UP, target)],
        vec![modified, event(UP, target)],
        vec![event(DOWN, target), event(UP, (target.0 + 1, target.1))],
        vec![
            event(DOWN, target),
            event(MouseEventKind::Drag(MouseButton::Left), target),
            event(UP, target),
        ],
        vec![
            event(DOWN, target),
            Event::Resize(90, 26),
            event(UP, target),
        ],
        vec![
            event(DOWN, target),
            Event::FocusLost,
            Event::FocusGained,
            event(UP, target),
        ],
    ] {
        for event in events {
            frame(&mut host, 120);
            host.handle_terminal_event(event).await;
        }
        assert_eq!(preview(&host), LABEL);
    }
    host.handle_terminal_event(Event::FocusLost).await;
    frame(&mut host, 120);
    assert!(host.paste_pointer.is_none());
    host.handle_terminal_event(Event::FocusGained).await;
    points(&mut host);
    click(&mut host, target).await;
    assert_eq!(preview(&host), BODY);
}

#[tokio::test]
async fn paste_pointer_rechecks_mark_cursor_owner_and_session_before_revealing() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for change in [
        "cursor",
        "cursor-inside",
        "replacement",
        "revision",
        "selection",
        "owner",
        "epoch",
        "job",
        "archive",
        "modal",
        "setting",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.handle_paste(BODY);
        let target = points(&mut host)[0];
        host.handle_terminal_event(event(DOWN, target)).await;
        match change {
            "cursor" => host.state.composer.buffer_edge(false, false),
            "cursor-inside" => host.state.composer.home(),
            "replacement" => {
                host.state.composer.select_all();
                host.state.handle_paste(BODY);
            }
            "revision" => {
                host.state.toggle_pastes();
                host.state.toggle_pastes();
            }
            "selection" => host.state.composer.select_all(),
            "owner" => host.checkout_owner = Arc::new(()),
            "epoch" => host.state.transcript_epoch += 1,
            "job" => host.job_seq += 1,
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "modal" => host.state.overlay = Overlay::Help,
            "setting" => host.state.view.mouse_capture = false,
            _ => unreachable!(),
        }
        host.handle_terminal_event(event(UP, target)).await;
        if change == "cursor-inside" {
            // Home moved into the final logical line. The cursor alone
            // temporarily exposes this block until it leaves the range.
            assert_eq!(preview(&host), BODY);
            host.state.composer.buffer_edge(true, false);
        }
        assert_eq!(preview(&host), LABEL, "{change}");
        assert_eq!(host.state.composer.text(), BODY);
        assert!(!host.state.busy);
    }
}

#[tokio::test]
async fn paste_pointer_requires_a_complete_visible_label_and_rejects_protected_text() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("prefix0123456789");
    host.state.handle_paste(BODY);
    frame(&mut host, 28);
    assert!(host.paste_pointer.is_none());
    frame(&mut host, 120);
    assert!(host.paste_pointer.is_some());
    host.state.composer.select_all();
    frame(&mut host, 120);
    assert!(host.paste_pointer.is_none());
    host.state.composer.deselect();
    host.state.composer.insert_str(&"\n".repeat(30));
    frame(&mut host, 120);
    assert!(host.paste_pointer.is_none());
    for text in [
        "abc\ntui-test-key\nxyz",
        "begin\nAPI_KEY=do-not-display\nend",
    ] {
        host.state.composer.clear();
        host.state.handle_paste(text);
        let target = points(&mut host)[0];
        click(&mut host, target).await;
        assert_eq!(preview(&host), LABEL);
        assert_eq!(host.state.composer.text(), text);
        assert!(host.active_clipboard.is_none());
    }
}
