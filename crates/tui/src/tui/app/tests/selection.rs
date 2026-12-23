use super::*;
use crossterm::event::{
    KeyEventKind,
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{self, Down, Drag, Up},
};
use opencode_core::permission::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, buffer::Buffer, style::Modifier, Terminal};
type Point = (u16, u16);

fn paint(host: &mut Host, width: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn at(frame: &Buffer, needle: &str) -> Point {
    for y in 0..frame.area.height {
        let mut text = String::new();
        let mut offsets = Vec::new();
        for x in 0..frame.area.width {
            offsets.push(text.len());
            text.push_str(frame[(x, y)].symbol());
        }
        if let Some(n) = text.find(needle) {
            return (
                offsets.iter().position(|&offset| offset == n).unwrap() as u16,
                y,
            );
        }
    }
    panic!("missing {needle} in {frame:?}");
}

fn reply(text: &str) -> TranscriptEntry {
    TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: text.into(),
    }
}
fn user(text: &str) -> TranscriptEntry {
    TranscriptEntry::User { text: text.into() }
}

fn mouse(kind: MouseEventKind, (column, row): Point) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

async fn event(host: &mut Host, event: Event) -> Option<String> {
    let mut sent = None;
    host.selection_event(&event, async |payload| {
        assert!(sent.replace(payload.to_string()).is_none());
        Ok("Copied.")
    })
    .await;
    sent
}
async fn copy(host: &mut Host) -> Option<String> {
    event(
        host,
        Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)),
    )
    .await
}
async fn drag(host: &mut Host, w: u16, from: Point, to: Point) -> Buffer {
    assert!(event(host, mouse(Down(Left), from)).await.is_none());
    paint(host, w);
    assert!(event(host, mouse(Drag(Left), to)).await.is_none());
    paint(host, w)
}

#[tokio::test]
async fn manual_selection_preserves_unicode_tabs_source_spacing_and_drafts_across_wraps() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let body =
        "始🙂\talpha βeta   wrapped example over multiple lines\n   line two with e\u{301} fin界";
    host.state.composer.set_text("private draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    for (mini, prompt) in [(false, true), (false, false), (true, true), (true, false)] {
        host.state.mini_replay = mini.then_some(100);
        host.state.transcript = vec![if prompt { user(body) } else { reply(body) }];
        let width = 26;
        let frame = paint(&mut host, width);
        let from = at(&frame, "始");
        let (x, y) = at(&frame, "界");
        assert!(y > from.1 + 1);
        let selected = drag(&mut host, width, (x + 1, y), from).await;
        assert!(selected[from].modifier.contains(Modifier::UNDERLINED));
        assert!(selected[(x, y)].modifier.contains(Modifier::UNDERLINED));
        assert!(event(&mut host, mouse(Up(Left), from)).await.is_none());
        let selection = paint(&mut host, width);
        at(&selection, "Ctrl+Y copy");
        let mut key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        key.kind = KeyEventKind::Repeat;
        assert!(event(&mut host, Event::Key(key)).await.is_none());
        assert_eq!(copy(&mut host).await.as_deref(), Some(body));
        assert!(copy(&mut host).await.is_none());
        assert_eq!(host.state.composer.text(), "private draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn selecting_rendered_markdown_never_copies_hidden_targets_or_markup() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.transcript = vec![reply(
        "before [painted]() and **bold** after\n~~~text https://example.invalid/unshown\ncode\n~~~",
    )];
    let frame = paint(&mut host, 90);
    assert!(!format!("{frame:?}").contains("unshown"));
    let from = at(&frame, "painted");
    let (x, y) = at(&frame, "bold");
    let end = (x + 3, y);
    drag(&mut host, 90, from, end).await;
    assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
    assert_eq!(copy(&mut host).await.as_deref(), Some("painted and bold"));
    assert!(!format!("{:?}", host.state.selection).contains("painted"));
    host.state.transcript = vec![reply(
        "before [painted](https://example.invalid/shown) and **bold** after",
    )];
    let frame = paint(&mut host, 90);
    at(&frame, "painted (https://example.invalid/shown) and bold");
    let from = at(&frame, "painted");
    let (x, y) = at(&frame, "bold");
    let end = (x + 3, y);
    drag(&mut host, 90, from, end).await;
    assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
    assert_eq!(
        copy(&mut host).await.as_deref(),
        Some("painted (https://example.invalid/shown) and bold")
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn release_copy_is_opt_in_and_requires_a_painted_continuous_drag_in_one_body() {
    use crate::tui::display::{Setting, TranscriptDisplay};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    assert!(!host.state.view.copy_on_select);
    submit_draft(&mut host, "/settings copy selection").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::CopySelection))
    );
    paint(&mut host, 90);
    super::display::press(&mut host, KeyCode::Right).await;
    assert!(TranscriptDisplay::load(&fixture.paths.data_dir).copy_on_select);
    super::display::press(&mut host, KeyCode::F(3)).await;
    assert!(host.state.selectable_chat());
    assert!(host.state.view.copy_on_select);
    host.state.transcript = vec![user("alpha start"), reply("beta end")];
    let frame = paint(&mut host, 90);
    let a = at(&frame, "alpha");
    let b = at(&frame, "start");
    let c = at(&frame, "beta");
    assert_eq!(b, (a.0 + 6, a.1), "{frame:?}");
    assert!(event(&mut host, mouse(Down(Left), a)).await.is_none());
    assert!(event(&mut host, mouse(Up(Left), a)).await.is_none());
    assert!(event(&mut host, mouse(Down(Left), a)).await.is_none());
    assert!(event(&mut host, mouse(Drag(Left), b)).await.is_none());
    assert!(event(&mut host, mouse(Up(Left), b)).await.is_none());
    paint(&mut host, 90);
    drag(&mut host, 90, a, c).await;
    assert!(!host.state.selection.active());
    assert!(event(&mut host, mouse(Up(Left), c)).await.is_none());
    drag(&mut host, 90, a, b).await;
    assert!(event(&mut host, mouse(Up(Left), c)).await.is_none());
    drag(&mut host, 90, a, b).await;
    assert!(host.state.selection.active());
    let sent = event(&mut host, mouse(Up(Left), b)).await;
    assert_eq!(
        sent.as_deref(),
        Some("alpha s"),
        "{:?}",
        host.state.transcript
    );
    assert!(event(&mut host, mouse(Up(Left), b)).await.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn manual_selection_expires_on_resize_scroll_replay_overlay_session_or_owner_changes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for cause in [
        "resize",
        "reflow",
        "scroll",
        "paste",
        "origin",
        "bytes",
        "identity",
        "session",
        "archived",
        "workspace",
        "profile",
        "busy",
        "permission",
        "cancel",
        "hidden",
    ] {
        host.state.transcript = vec![reply("selection example")];
        let frame = paint(&mut host, 90);
        let a = at(&frame, "selection");
        let b = at(&frame, "example");
        drag(&mut host, 90, a, b).await;
        assert!(event(&mut host, mouse(Up(Left), b)).await.is_none());
        assert!(host.state.selection.active(), "{cause}");
        match cause {
            "resize" => {
                assert!(event(&mut host, Event::Resize(30, 12)).await.is_none());
            }
            "reflow" => {
                paint(&mut host, 58);
            }
            "scroll" => {
                assert!(event(&mut host, mouse(MouseEventKind::ScrollUp, b))
                    .await
                    .is_none());
            }
            "paste" => {
                assert!(event(&mut host, Event::Paste("replace".into()))
                    .await
                    .is_none());
            }
            "origin" => host.state.transcript_epoch += 1,
            "bytes" => host.state.transcript[0] = reply("selection replacement"),
            "identity" => host.state.transcript[0] = reply("selection example"),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "profile" => host.state.view.mouse_capture = false,
            "busy" => host.state.busy = true,
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "blocked".into(),
                description: None,
            }),
            "cancel" => {
                assert!(
                    host.handle_terminal_event(Event::Key(KeyEvent::new(
                        KeyCode::Esc,
                        KeyModifiers::NONE
                    )))
                    .await
                );
                assert!(!host.state.quit_armed);
            }
            "hidden" => host.active_job = Some(19),
            _ => unreachable!(),
        }
        assert!(copy(&mut host).await.is_none(), "{cause}");
        host.state.pending_permission = None;
        host.state.busy = false;
        host.active_job = None;
        host.state.view.mouse_capture = true;
        host.state.session_id = Some(host.session_id);
        host.state.workspace_root = host.runtime.workspace_root.clone();
        if cause == "archived" {
            host.runtime
                .repository
                .set_session_archived(host.session_id, false)
                .unwrap();
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn selections_check_protected_source_entire_answer_and_synthetic_rows() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for entries in [
        vec![user("visible words tui-test-key")],
        vec![reply("visible words tui-test"), reply("-key")],
        vec![reply("visible words **tui-test**-key")],
        vec![reply("visible words unsafe\u{202e}control")],
        vec![reply("visible words [link](https://test/tui-test-key)")],
        vec![reply("visible words rotated-private-value")],
    ] {
        host.state.transcript = entries;
        let frame = paint(&mut host, 90);
        let from = at(&frame, "visible");
        let end = at(&frame, "words");
        drag(&mut host, 90, from, end).await;
        assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
        if matches!(&host.state.transcript[0],TranscriptEntry::Assistant{text,..} if text.contains("rotated-private-value"))
        {
            fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", "rotated-private-value")
                .unwrap();
        }
        assert!(copy(&mut host).await.is_none());
    }
    host.state.transcript = vec![
        user("[image: file.png]"),
        user("<background-result>job report</background-result>"),
        user("placeholder snapshot"),
    ];
    host.state
        .media_history
        .record(2, Some("hidden"), "application/pdf", "JVBERi0xLjc=", true);
    host.state
        .push_notice(NoticeKind::Warning, "private notice");
    for label in ["file.png", "job report", "placeholder", "private notice"] {
        let frame = paint(&mut host, 90);
        let a = at(&frame, label);
        let b = (a.0 + 2, a.1);
        drag(&mut host, 90, a, b).await;
        assert!(!host.state.selection.active(), "{label}");
        assert!(event(&mut host, mouse(Up(Left), b)).await.is_none());
        assert!(copy(&mut host).await.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn rendered_code_copy_preserves_tabs_and_source_lines_but_not_gutters_or_fence_metadata() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for mini in [false, true] {
        let code =
            "begin\t界🙂 alpha βeta wrapped example over multiple lines\n\n\tline two e\u{301} end";
        host.state.mini_replay = mini.then_some(100);
        host.state.transcript=vec![reply(&format!("before\n~~~diff\n+addition\n~~~\n~~~rust\nlet n = 1;\n~~~\n~~~text https://hidden.invalid\n{code}\n~~~\nafter"))];
        let frame = paint(&mut host, 35);
        let from = at(&frame, "begin");
        let (x, y) = at(&frame, "end");
        let to = (x + 2, y);
        assert!(y > from.1 + 2);
        let selected = drag(&mut host, 35, from, to).await;
        assert!(selected[from].modifier.contains(Modifier::UNDERLINED));
        assert!(!selected[(from.0 - 2, from.1 + 1)]
            .modifier
            .contains(Modifier::UNDERLINED));
        assert!(event(&mut host, mouse(Up(Left), to)).await.is_none());
        assert_eq!(copy(&mut host).await.as_deref(), Some(code));

        host.state.transcript = vec![reply(
            "start **styled** words wrapped on the next line with *emphasis* fin",
        )];
        let frame = paint(&mut host, 32);
        let a = at(&frame, "start");
        let (x, y) = at(&frame, "fin");
        let b = (x + 2, y);
        assert!(y > a.1);
        drag(&mut host, 32, a, b).await;
        assert!(copy(&mut host).await.is_none());
        assert!(event(&mut host, mouse(Up(Left), b)).await.is_none());
        assert_eq!(
            copy(&mut host).await.as_deref(),
            Some("start styled words wrapped on the next line with emphasis fin")
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn folded_prompt_excludes_the_marker_and_revokes_old_mouse_selection() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.fold_prompts = true;
    host.state.transcript = vec![user(&"PRIVATE\n".repeat(9))];
    for mini in [true, false] {
        host.state.mini_replay = mini.then_some(20);
        let point = at(&paint(&mut host, 90), "Folded prompt");
        drag(&mut host, 90, point, (point.0 + 5, point.1)).await;
        assert!(!host.state.selection.active());
        assert!(copy(&mut host).await.is_none());
        host.state.toggle_prompt_fold();
        let point = at(&paint(&mut host, 90), "PRIVATE");
        drag(&mut host, 90, point, (point.0 + 5, point.1)).await;
        assert!(host.state.selection.active());
        host.state.toggle_prompt_fold();
        assert!(!host.state.selection.active());
        assert!(copy(&mut host).await.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn markdown_tables_select_only_painted_cells_and_discard_stale_ranges() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("private draft");
    host.state.transcript=vec![reply(
        "First | Second | Third | Fourth\n--- | :---: | --- | ---\nother | **café**\\|tea | value | cell"
    )];
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        for (width, resize) in [(82, true), (24, false), (82, false)] {
            let frame = paint(&mut host, width);
            let from = at(&frame, "café|tea");
            let end = (from.0 + 7, from.1);
            let frame = drag(&mut host, width, from, end).await;
            assert!(frame[from].modifier.contains(Modifier::UNDERLINED));
            assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
            if resize {
                paint(&mut host, 24);
                assert!(copy(&mut host).await.is_none());
            } else {
                assert_eq!(copy(&mut host).await.as_deref(), Some("café|tea"));
            }
            assert_eq!(host.state.composer.text(), "private draft");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
