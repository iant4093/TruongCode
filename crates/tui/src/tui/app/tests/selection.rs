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

async fn saved_prompt_fixture(
    provider: &MockAnthropic,
    mini: bool,
    text: &str,
) -> (TuiFixture, Host, opencode_core::Message) {
    use opencode_core::{Message, Role};
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let now = opencode_core::now_millis();
    let saved = Message::text(id, Role::User, text, now);
    let rows = [
        Message::text(id, Role::User, "OMITTED_PROMPT", now - 2),
        Message::text(id, Role::Assistant, "OMITTED_REPLY", now - 1),
        saved.clone(),
        Message::text(id, Role::Assistant, "INTERLEAVED_REPLY", now + 1),
        Message::text(id, Role::User, text, now + 2),
    ];
    for row in &rows {
        host.runtime.repository.append_message(row).unwrap();
    }
    let owner = host.runtime.repository.get_session(id).unwrap().unwrap();
    host.state.mini_replay = mini.then_some(3);
    host.state.begin_session(&owner, &rows);
    host.state.view.fold_prompts = false;
    (fixture, host, saved)
}

pub(super) async fn prompt_click(host: &mut Host, needle: &str) {
    let point = at(&paint(host, 98), needle);
    assert!(host.handle_terminal_event(mouse(Down(Left), point)).await);
    paint(host, 98);
    assert!(host.handle_terminal_event(mouse(Up(Left), point)).await);
}

#[tokio::test]
async fn prompt_click_opens_exact_earlier_message_with_fresh_actions_and_preserves_draft() {
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let text = "review source 東京";
        let (_fixture, mut host, saved) = saved_prompt_fixture(&provider, mini, text).await;
        host.state.composer.set_text("keep this draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let index = host.state.prompt_times[&saved.id].0;
        if mini {
            assert_eq!(index, 0);
            assert!(!format!("{:?}", paint(&mut host, 98)).contains("OMITTED_PROMPT"));
        } else {
            assert_eq!(index, 2);
        }
        prompt_click(&mut host, "review").await;
        assert!(host.awaiting_confirmation_frame());
        let review = host.state.visible_timeline_review().unwrap();
        assert_eq!(review.source.index, index);
        assert_eq!(review.source.message, Some(saved.id));
        assert!(!review.visible && review.fork.is_none() && review.rewind.is_none());
        let copy = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        let mut sent = None;
        assert!(
            host.timeline_from_key(copy, async |_| panic!("unpainted clipboard"))
                .await
        );
        for key in ['f', 'r', 'j'] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char(key),
                KeyModifiers::NONE,
            )))
            .await;
        }
        let review = host.state.visible_timeline_review().unwrap();
        assert!(!review.visible && review.fork.is_none() && review.rewind.is_none());
        let mut terminal = Terminal::new(TestBackend::new(44, 8)).unwrap();
        let painted = terminal
            .draw(|f| render::draw_interactive(f, &mut host.state))
            .unwrap();
        let mut frame = String::new();
        for y in 0..painted.area.height {
            let mut x = 0;
            while x < painted.area.width {
                let symbol = painted.buffer[(x, y)].symbol();
                let advance = ratatui::text::Span::raw(symbol).width().max(1) as u16;
                for filler in 1..advance {
                    assert_eq!(painted.buffer[(x + filler, y)].symbol(), " ");
                }
                frame.push_str(symbol);
                x += advance;
            }
            frame.push('\n');
        }
        for marker in [
            "Timeline · Prompt",
            text,
            "Ctrl+Y Copy",
            "F Fork",
            "R Rewind",
            "J Jump",
        ] {
            assert!(frame.contains(marker), "{marker}: {frame}");
        }
        for hidden in ["INTERLEAVED_REPLY", "OMITTED_PROMPT", "keep this draft"] {
            assert!(!frame.contains(hidden), "{frame}");
        }
        assert!(!host.awaiting_confirmation_frame());
        assert!(
            host.timeline_from_key(copy, async |payload| {
                assert!(sent.replace(payload.to_owned()).is_none());
                Ok("Copied")
            })
            .await
        );
        assert_eq!(sent.as_deref(), Some(text));
        assert!(host.state.overlay.is_none());
        prompt_click(&mut host, "review").await;
        paint(&mut host, 98);
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await;
        assert!(
            matches!(&host.state.overlay,Overlay::Navigation{matches,selected,..} if matches.get(*selected)==Some(&index))
        );
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await;
        assert!(host.state.overlay.is_none());
        prompt_click(&mut host, "review").await;
        paint(&mut host, 98);
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('j'),
            KeyModifiers::NONE,
        )))
        .await;
        assert_eq!(host.state.pending_jump, Some(index));
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap()
                .len(),
            5
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_click_requires_same_owner_and_visible_gesture_without_links_or_drags() {
    let provider = MockAnthropic::start().await;
    for case in [
        "link",
        "moved",
        "drag back",
        "modified",
        "no paint",
        "reflow",
        "resize",
        "physical resize",
        "scroll",
        "busy",
        "permission",
        "archived",
        "same id rewrite",
        "changed bytes",
        "stale time",
        "unverified",
        "partial",
        "same text new id",
        "epoch",
        "assistant",
        "other workspace",
        "other session",
        "capture off",
        "hidden",
    ] {
        let (fixture, mut host, mut saved) =
            saved_prompt_fixture(&provider, true, "check https://example.invalid/docs now").await;
        let index = host.state.prompt_times[&saved.id].0;
        let needle = match case {
            "link" => "invalid",
            "assistant" => "INTERLEAVED",
            _ => "check",
        };
        let point = at(&paint(&mut host, 98), needle);
        let adjacent = (point.0 + 1, point.1);
        assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
        if case != "no paint" {
            paint(&mut host, 98);
        }
        let mut release = mouse(Up(Left), point);
        match case {
            "moved" => {
                event(&mut host, mouse(MouseEventKind::Moved, adjacent)).await;
            }
            "drag back" => {
                event(&mut host, mouse(Drag(Left), adjacent)).await;
                paint(&mut host, 98);
                event(&mut host, mouse(Drag(Left), point)).await;
                paint(&mut host, 98);
            }
            "modified" => {
                if let Event::Mouse(mouse) = &mut release {
                    mouse.modifiers = KeyModifiers::ALT;
                }
            }
            "reflow" => {
                paint(&mut host, 61);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(60, 12)).await;
            }
            "physical resize" => assert!(host
                .state
                .selection
                .moved_screen(ratatui::layout::Size::new(98, 25))),
            "scroll" => host.state.scroll_back += 1,
            "busy" => host.state.busy = true,
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "held".into(),
                description: None,
            }),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "same id rewrite" => {
                saved.parts = vec![opencode_core::MessagePart::Text {
                    text: "different prompt".into(),
                }];
                host.runtime.repository.save_message(&saved).unwrap();
            }
            "changed bytes" => host.state.transcript[index] = user("replacement"),
            "stale time" => host.state.prompt_times.get_mut(&saved.id).unwrap().1 += 1,
            "unverified" => {
                host.state.prompt_times.remove(&saved.id);
            }
            "partial" => {
                host.state.partial_prompts.insert(index);
            }
            "same text new id" => {
                let id = host.state.prompt_rows[&(index + 2)];
                host.state.prompt_rows.insert(index, id);
                host.state
                    .prompt_times
                    .insert(id, (index, saved.created_at + 2));
                host.state.prompt_rows.remove(&(index + 2));
            }
            "epoch" => host.state.transcript_epoch += 1,
            "other workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "other session" => host.state.session_id = Some(Uuid::new_v4()),
            "capture off" => host.state.view.mouse_capture = false,
            "hidden" => host.active_job = Some(3),
            "link" | "assistant" | "no paint" => {}
            _ => unreachable!(),
        }
        assert!(event(&mut host, release).await.is_none(), "{case}");
        assert!(host.state.timeline_menu().is_none(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_click_keeps_copy_on_select_for_a_real_drag_only() {
    let provider = MockAnthropic::start().await;
    let (_fixture, mut host, _) =
        saved_prompt_fixture(&provider, false, "check this message").await;
    host.state.view.copy_on_select = true;
    let point = at(&paint(&mut host, 90), "check");
    let end = (point.0 + 4, point.1);
    drag(&mut host, 90, point, end).await;
    assert_eq!(
        event(&mut host, mouse(Up(Left), end)).await.as_deref(),
        Some("check")
    );
    assert!(host.state.overlay.is_none());
    let point = at(&paint(&mut host, 90), "check");
    assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
    paint(&mut host, 90);
    assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
    assert!(host.state.visible_timeline_review().is_some());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_click_never_previews_protected_generated_or_shell_text() {
    let provider = MockAnthropic::start().await;
    for text in [
        "test-value-123",
        "token=FAKE_KEY",
        "<background-result>details</background-result>",
        "!echo status",
        "/new",
    ] {
        let (_fixture, mut host, _) = saved_prompt_fixture(&provider, true, text).await;
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "EXTRA_API_KEY",
                "test-value-123",
                EnvSecretScope::Project,
            )
            .unwrap();
        let point = at(&paint(&mut host, 98), text);
        event(&mut host, mouse(Down(Left), point)).await;
        paint(&mut host, 98);
        assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
