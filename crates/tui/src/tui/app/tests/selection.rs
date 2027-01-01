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
    locate(frame, needle).unwrap_or_else(|| panic!("missing {needle} in {frame:?}"))
}

fn locate(frame: &Buffer, needle: &str) -> Option<Point> {
    for y in 0..frame.area.height {
        let mut text = String::new();
        let mut offsets = Vec::new();
        for x in 0..frame.area.width {
            offsets.push(text.len());
            text.push_str(frame[(x, y)].symbol());
        }
        if let Some(n) = text.find(needle) {
            return Some((
                offsets.iter().position(|&offset| offset == n).unwrap() as u16,
                y,
            ));
        }
    }
    None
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
        let a = if label == "job report" {
            assert!(locate(&frame, label).is_none());
            assert!(locate(&frame, "background-result").is_none());
            at(&frame, "Shell report")
        } else {
            at(&frame, label)
        };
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
async fn code_selection_after_rich_blocks_restores_only_the_painted_occurrence_in_full_and_mini() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let code = "§\t界🙂 alpha βeta wrapped example over multiple lines\n\n\tline two e\u{301} ¶";
    let repeated = format!(
        "~~~math\nx^2\n~~~\n~~~text\n{}\n~~~",
        code.replace('\t', "    ")
    );
    let mut differences = Vec::new();
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        for (case, prefix) in [
            ("formula", "~~~math\nx^2\n~~~"),
            ("diagram", "~~~mermaid\nflowchart LR\n A --> B\n~~~"),
            (
                "mixed",
                "~~~TeX\nx+1\n~~~\n~~~patch\n+line\n~~~\n~~~rust\n0\n~~~",
            ),
            ("duplicate", repeated.as_str()),
            ("unsupported", "~~~mermaid\nunknown edge\n~~~"),
            ("incomplete", "~~~latex\n\\frac{1}\n~~~"),
            ("annotated", "~~~mermaid extra\nflowchart LR\n A --> B\n~~~"),
        ] {
            host.state.transcript = vec![reply(&format!(
                "{prefix}\n~~~text https://hidden.invalid\n{code}\n~~~\nafter"
            ))];
            let frame = paint(&mut host, 35);
            let last = |marker| {
                (0..frame.area.height)
                    .rev()
                    .find_map(|y| {
                        (0..frame.area.width)
                            .find(|&x| frame[(x, y)].symbol() == marker)
                            .map(|x| (x, y))
                    })
                    .unwrap_or_else(|| panic!("missing {marker} for {case}, mini={mini}"))
            };
            let from = last("§");
            let to = last("¶");
            assert!(to.1 > from.1 + 2, "{case}, mini={mini}");
            drag(&mut host, 35, from, to).await;
            assert!(event(&mut host, mouse(Up(Left), to)).await.is_none());
            let result = copy(&mut host).await;
            if result.as_deref() != Some(code) {
                differences.push((mini, case, result));
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
    assert!(differences.is_empty(), "{differences:?}");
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
        let frame = paint(&mut host, 98);
        let point = if text.starts_with("<background-result>") {
            assert!(locate(&frame, text).is_none());
            assert!(locate(&frame, "details").is_none());
            at(&frame, "Shell report")
        } else {
            at(&frame, text)
        };
        event(&mut host, mouse(Down(Left), point)).await;
        paint(&mut host, 98);
        assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn linked_prompt_fixture(
    provider: &MockAnthropic,
    mini: bool,
    body: impl FnOnce(Uuid) -> String,
) -> (TuiFixture, Host, Uuid, Message) {
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = host.session_id;
    host.rename_session(target, "Mention target".into());
    host.runtime
        .repository
        .append_message(&Message::text(
            target,
            Role::Assistant,
            "UNOPENED_BODY",
            opencode_core::now_millis(),
        ))
        .unwrap();
    host.new_session();
    let current = host.session_id;
    assert_ne!(target, current);
    let prompt = Message::text(
        current,
        Role::User,
        body(target),
        opencode_core::now_millis(),
    );
    host.runtime.repository.append_message(&prompt).unwrap();
    let owner = host
        .runtime
        .repository
        .get_session(current)
        .unwrap()
        .unwrap();
    host.state.mini_replay = mini.then_some(8);
    host.state
        .begin_session(&owner, std::slice::from_ref(&prompt));
    host.state.view.fold_prompts = false;
    host.state.composer.insert_str("my draft");
    assert!(host.state.tabs.find(target).is_some());
    (fixture, host, target, prompt)
}

fn focused_session(host: &Host, target: Uuid) -> bool {
    matches!(&host.state.overlay,Overlay::Tabs{closed:false,matches,selected,..} if matches.get(*selected)==Some(&target))
}

async fn linked_reply_fixture(
    provider: &MockAnthropic,
    mini: bool,
    reply: impl FnOnce(Uuid) -> String,
) -> (TuiFixture, Host, Uuid, Message) {
    reply_from_open_tab(provider, mini, |id, _| reply(id)).await
}

async fn reply_from_open_tab(
    provider: &MockAnthropic,
    mini: bool,
    reply: impl FnOnce(Uuid, Uuid) -> String,
) -> (TuiFixture, Host, Uuid, Message) {
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = host.session_id;
    host.rename_session(target, "Mention target".into());
    host.runtime
        .repository
        .append_message(&Message::text(
            target,
            Role::Assistant,
            "UNOPENED_BODY",
            opencode_core::now_millis(),
        ))
        .unwrap();
    host.new_session();
    assert_ne!(host.session_id, target);
    host.state.mini_replay = mini.then_some(10);
    let text = reply(target, host.session_id);
    provider.queue(text_sse(&text));
    submit_draft(&mut host, "Which open chat should I review?").await;
    let outcome = next_turn(&mut host).await;
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let last = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(outcome.final_message_id, Some(last.id));
    assert!(
        matches!(last.parts.as_slice(),[MessagePart::Text{text:answer},MessagePart::StepMeta{..}] if answer==&text)
    );
    host.state.composer.set_text("unsent reply draft");
    (fixture, host, target, last)
}

#[tokio::test]
async fn reply_session_link_opens_only_a_review_and_requires_a_fresh_enter() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, target, _) = linked_reply_fixture(&provider, mini, |id| {
            format!("Review @session:{id}, please.")
        })
        .await;
        let source = host.session_id;
        let saved = host.runtime.repository.load_messages(source).unwrap();
        prompt_click(&mut host, "@session:").await;
        assert!(
            focused_session(&host, target),
            "expected the exact open tab for review"
        );
        assert_eq!(host.session_id, source);
        assert_eq!(host.state.composer.text(), "unsent reply draft");
        assert!(host.awaiting_confirmation_frame());
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(host.handle_terminal_event(enter.clone()).await);
        assert_eq!(host.session_id, source);
        let frame = fork_picker::draw(&mut host, 105, 24);
        assert!(frame.contains("Mention target") && frame.contains("Enter opens mentioned chat"));
        assert!(!frame.contains("UNOPENED_BODY"));
        assert!(host.handle_terminal_event(enter).await);
        assert_eq!(host.session_id, target);
        assert!(fork_picker::draw(&mut host, 105, 24).contains("UNOPENED_BODY"));
        host.tab_action(target, crate::tui::state::TabAction::Select(source))
            .await;
        assert_eq!(host.state.composer.text(), "unsent reply draft");
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            saved
        );
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn inline_session_replies_hover_copy_and_review_an_exact_visible_id() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for prefix in ["", "@session:"] {
            let (_fixture, mut host, target, answer) =
                linked_reply_fixture(&provider, mini, |id| {
                    format!("東京 `{prefix}{id}`, please.")
                })
                .await;
            let source = host.session_id;
            let marker = format!("{prefix}{target}");
            host.restore_open_tabs();
            assert!(host.reply_title_allowed(target));
            let frame = paint(&mut host, 102);
            let start = at(&frame, &marker);
            assert!(locate(&frame, "@Mention target").is_none());
            assert_eq!(
                host.state.completed_reply,
                Some((answer.id, answer.created_at))
            );
            assert!(event(&mut host, mouse(MouseEventKind::Moved, start))
                .await
                .is_none());
            let hovered = paint(&mut host, 102);
            at(&hovered, "@Mention target");
            assert_eq!(at(&hovered, &marker), start);
            assert!(locate(&hovered, "UNOPENED_BODY").is_none());
            host.state.view.copy_on_select = true;
            paint(&mut host, 102);
            let end = (start.0 + marker.len() as u16 - 1, start.1);
            drag(&mut host, 102, start, end).await;
            assert_eq!(
                event(&mut host, mouse(Up(Left), end)).await.as_deref(),
                Some(marker.as_str())
            );
            assert!(host.state.tab_link.is_none() && host.state.overlay.is_none());
            let wrapped = paint(&mut host, 35);
            let start = at(&wrapped, &marker[..5]);
            // A bare UUID leaves only three characters on the final row
            // in Full at this width. Click the exact last painted cell.
            let comma = at(&wrapped, ", please.");
            let end = (comma.0 - 1, comma.1);
            assert_eq!(wrapped[end].symbol(), &marker[marker.len() - 1..]);
            assert!(start.1 < end.1);
            assert!(event(&mut host, mouse(Down(Left), end)).await.is_none());
            paint(&mut host, 35);
            assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
            assert!(focused_session(&host, target));
            assert_eq!(host.session_id, source);
            assert_eq!(host.state.composer.text(), "unsent reply draft");
        }
    }
    provider.shutdown();
}

#[test]
fn distinct_chat_references_match_exact_offsets_and_reject_incomplete_or_ambiguous_replies() {
    use crate::tui::tabs::reply_targets;

    let ids: Vec<_> = (0..9).map(|_| Uuid::new_v4()).collect();
    let (first, second, third) = (ids[0], ids[1], ids[2]);
    let raw = format!("東京  `{first}`, then @session:{second}.\n\nSee `@session:{third}`?");
    let rendered = raw.replace('`', "");
    let visible: Vec<_> = reply_targets(&raw, false)
        .unwrap()
        .into_iter()
        .map(|target| (target.id, &rendered[target.visible]))
        .collect();
    assert_eq!(
        visible,
        [
            (first, first.to_string().as_str()),
            (second, format!("@session:{second}").as_str()),
            (third, format!("@session:{third}").as_str()),
        ]
    );
    assert!(reply_targets(&raw, true).is_none());
    let joined = |n: usize| {
        ids[..n]
            .iter()
            .map(|id| format!("@session:{id}"))
            .collect::<Vec<_>>()
            .join(" or ")
    };
    assert_eq!(reply_targets(&joined(8), true).unwrap().len(), 8);
    assert!(reply_targets(&joined(9), false).is_none());
    let mention = format!("@session:{first}");
    for bad in [
        format!("{mention}\n\n`{first}`"),
        format!("{mention} @session:{}", first.to_string().to_uppercase()),
        format!("{mention}\n\nBare {second}."),
        format!("Open {mention}\nthen @session:{second}"),
        format!("See {mention}.\n\n- @session:{second}"),
        format!("See {mention}.\n\n1. @session:{second}"),
        format!("See {mention}.\n\nwww.example.invalid"),
        format!("https://example.invalid\n\n{mention}"),
        format!("See {mention}.\n\nRun `opencode --session {second}`"),
        format!("opencode --session {mention}"),
        format!("{mention}\n\n```\n{second}\n```"),
        format!("[{mention}](https://example.invalid)"),
        format!("{mention} `{second}`.rs"),
        format!("{mention} x`{second}`"),
        format!("{mention}\u{202e} @session:{second}"),
        format!("{}\n\n{mention}", "x".repeat(4096)),
        format!("{mention} @session:{}", Uuid::nil()),
        format!("{mention} @session:{second}/file"),
    ] {
        assert!(reply_targets(&bad, false).is_none(), "{bad}");
    }
}

#[tokio::test]
async fn distinct_chat_references_hover_and_select_only_the_clicked_visible_open_chat() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let mut targets = Vec::new();
        for title in ["First chat", "Second chat"] {
            let id = host.session_id;
            host.rename_session(id, title.into());
            host.runtime
                .repository
                .append_message(&Message::text(
                    id,
                    Role::Assistant,
                    "HIDDEN_BODY",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            targets.push((id, title));
            host.new_session();
        }
        let source = host.session_id;
        host.state.mini_replay = mini.then_some(10);
        let (a, b) = (targets[0].0, targets[1].0);
        let raw = if mini {
            format!("東京 `{a}`.\n\nOpen @session:{b} instead.")
        } else {
            format!("Compare @session:{a} with @session:{b}.")
        };
        provider.queue(text_sse(&raw));
        submit_draft(&mut host, "Which chats?").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        host.restore_open_tabs();
        host.state.composer.set_text("unsent draft");
        let saved = host.runtime.repository.load_messages(source).unwrap();
        paint(&mut host, 126);
        host.handle_terminal_event(linked_chats_key()).await;
        assert!(focused_session(&host, a));
        let links = paint(&mut host, 126);
        assert!(at(&links, "@First chat").1 < at(&links, "@Second chat").1);
        if mini {
            assert!(link_text(&links).contains("東京 @First chat."));
        } else {
            // Two targets in a sentence stay distinct and in reading order.
            at(&links, "In reply order");
        }
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)))
            .await;
        assert!(focused_session(&host, b));
        let second_review = paint(&mut host, 126);
        if mini {
            at(&second_review, "Open @Second chat instead.");
            assert!(!link_text(&second_review).contains("東京 @First chat."));
        }
        host.handle_terminal_event(Event::Paste("First chat".into()))
            .await;
        assert!(focused_session(&host, b));
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert_eq!(host.session_id, source);
        at(&paint(&mut host, 126), "@Second chat");
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unsent draft");
        for (target, title) in targets {
            let marker = target.to_string();
            let hit = at(&paint(&mut host, 126), &marker);
            assert!(event(&mut host, mouse(MouseEventKind::Moved, hit))
                .await
                .is_none());
            let frame = paint(&mut host, 126);
            at(&frame, &format!("@{title}"));
            assert_eq!(at(&frame, &marker), hit);
            assert!(locate(&frame, "HIDDEN_BODY").is_none());
            assert!(event(&mut host, mouse(Down(Left), hit)).await.is_none());
            paint(&mut host, 126);
            assert!(event(&mut host, mouse(Up(Left), hit)).await.is_none());
            assert!(focused_session(&host, target));
            assert_eq!(host.session_id, source);
            at(&paint(&mut host, 126), "Enter opens mentioned chat");
            let key = if target == a {
                KeyCode::Esc
            } else {
                host.runtime
                    .repository
                    .set_session_archived(target, true)
                    .unwrap();
                KeyCode::Enter
            };
            host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
                .await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.session_id, source);
            assert_eq!(host.state.composer.text(), "unsent draft");
            assert_eq!(
                host.runtime.repository.load_messages(source).unwrap(),
                saved
            );
        }
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn distinct_chat_references_reject_clipped_tokens_and_protected_other_paragraphs() {
    let provider = MockAnthropic::start().await;
    for clipped in [false, true] {
        let (_fixture, mut host, target, _) = linked_reply_fixture(&provider, true, |id| {
            let suffix = if clipped {
                "after ".repeat(175)
            } else {
                String::new()
            };
            format!(
                "Private reference @session:{}.\n\n`{id}` {suffix}end",
                Uuid::new_v4()
            )
        })
        .await;
        host.restore_open_tabs();
        let id = target.to_string();
        let source = host.session_id;
        let width = if clipped { 30 } else { 118 };
        let hit = if clipped {
            (0..80)
                .find_map(|_| {
                    host.state.scroll_up(1);
                    let frame = paint(&mut host, width);
                    assert!(locate(&frame, &id[..6]).is_none());
                    locate(&frame, &id[id.len() - 6..])
                })
                .expect("end of a clipped ID")
        } else {
            host.secret_store
                .set(
                    &host.runtime.workspace_root,
                    "EXTRA_API_KEY",
                    "Private reference",
                    EnvSecretScope::Project,
                )
                .unwrap();
            at(&paint(&mut host, width), &id)
        };
        assert!(event(&mut host, mouse(MouseEventKind::Moved, hit))
            .await
            .is_none());
        assert!(host.state.selection.hover.is_none());
        assert!(event(&mut host, mouse(Down(Left), hit)).await.is_none());
        paint(&mut host, width);
        assert!(event(&mut host, mouse(Up(Left), hit)).await.is_none());
        assert!(host.state.tab_link.is_none() && host.state.overlay.is_none());
        assert_eq!(host.session_id, source);
    }
    provider.shutdown();
}

#[test]
fn inline_session_ids_must_occupy_one_entire_unambiguous_span() {
    use crate::tui::tabs::reply_reference;
    let id = Uuid::new_v4();
    for code in [id.to_string(), format!("@session:{id}")] {
        for before in ["", "Review ", "東京 "] {
            let text = format!("{before}`{code}`.");
            let reference = reply_reference(&text).unwrap();
            assert_eq!(reference.target, id);
            let shown = text.replace('`', "");
            assert_eq!(&shown[reference.inline.unwrap()], code);
        }
        for text in [
            format!("Run `opencode --session {code}`."),
            format!("`{code} --option`"),
            format!("` {code} `"),
            format!("``{code}``"),
            format!("\n`{code}`"),
            format!("```sh\n{code}\n```"),
            format!("`{code}` `{code}`"),
            format!("`{code}` @session:{id}"),
            format!("Review {id} or `{code}`"),
            format!("`{code}`, {id}."),
            format!("file/`{code}`"),
            format!("`{code}`.png"),
            format!("See [`{code}`](https://example.invalid)"),
            format!("- `{code}`"),
            format!("1. `{code}`"),
            format!("x`{code}`"),
            format!("`{code}`\u{202e}"),
            format!("`{code}`a"),
            format!("`{code}"),
            format!("{} `{code}`", "a".repeat(4096)),
            format!("`{}{}`", &code[..code.len() - 1], "z"),
        ] {
            assert!(reply_reference(&text).is_none(), "{text}");
        }
    }
    assert!(reply_reference(&format!("`{}`", Uuid::nil())).is_none());
    assert!(reply_reference(&id.to_string()).is_none());
}

#[tokio::test]
async fn inline_session_links_recheck_visibility_and_source_before_review() {
    let provider = MockAnthropic::start().await;
    for case in [
        "raw", "renamed", "closed", "archive", "prose", "edited", "command", "unknown", "partial",
    ] {
        let other = Uuid::new_v4();
        let (_fixture, mut host, target, mut answer) =
            linked_reply_fixture(&provider, true, |id| match case {
                "command" => format!("Run `opencode --session {id}`"),
                "unknown" => format!("Review `{other}`"),
                "partial" => format!("`{id}` {}end", "after ".repeat(175)),
                _ => format!("Review `{id}`, please."),
            })
            .await;
        let source = host.session_id;
        let id = (if case == "unknown" { other } else { target }).to_string();
        host.restore_open_tabs();
        assert!(host.reply_title_allowed(target));
        let width = if case == "partial" { 30 } else { 100 };
        host.state.view.markdown_source = case == "raw";
        if case == "partial" {
            let end = (0..80)
                .find_map(|_| {
                    host.state.scroll_up(1);
                    let frame = paint(&mut host, width);
                    assert!(locate(&frame, &id[..6]).is_none());
                    locate(&frame, &id[id.len() - 6..])
                })
                .expect("find the end of the clipped inline ID");
            assert!(event(&mut host, mouse(MouseEventKind::Moved, end))
                .await
                .is_none());
            assert!(host.state.selection.hover.is_none());
            assert!(event(&mut host, mouse(Down(Left), end)).await.is_none());
            paint(&mut host, width);
            assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
            assert!(host.state.tab_link.is_none() && host.state.overlay.is_none());
            continue;
        }
        let point = at(&paint(&mut host, width), &id[..6]);
        let repo = host.runtime.repository.clone();
        if matches!(case, "renamed" | "closed" | "archive" | "edited") {
            event(&mut host, mouse(MouseEventKind::Moved, point)).await;
            at(&paint(&mut host, width), "@Mention target");
        }
        match case {
            "renamed" => {
                repo.update_session_title(target, "unreviewed").unwrap();
            }
            "closed" => host.state.tabs.open.retain(|tab| tab.id != target),
            "archive" => repo.set_session_archived(target, true).unwrap(),
            "prose" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_API_KEY",
                        &format!("Review {target}"),
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "edited" => {
                answer.parts[0] = MessagePart::text(format!("Review {target}, please."));
                repo.save_message(&answer).unwrap();
            }
            _ => (),
        }
        host.recheck_hovered_reply();
        event(&mut host, mouse(MouseEventKind::Moved, point)).await;
        assert!(host.state.selection.hover.is_none(), "{case}");
        let frame = paint(&mut host, width);
        assert!(
            locate(&frame, "@Mention target").is_none() && locate(&frame, "unreviewed").is_none(),
            "{case}"
        );
        assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
        paint(&mut host, width);
        assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
        assert!(
            host.state.tab_link.is_none() && host.state.overlay.is_none(),
            "{case}"
        );
        assert_eq!(host.session_id, source);
        assert_eq!(host.state.composer.text(), "unsent reply draft");
    }
    provider.shutdown();
}

#[tokio::test]
async fn inline_session_never_links_the_current_reply_to_itself() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    let id = host.session_id;
    provider.queue(text_sse(&format!("Review `{id}`.")));
    submit_draft(&mut host, "Which session?").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.state.completed_reply.is_some());
    let point = at(&paint(&mut host, 100), &id.to_string());
    event(&mut host, mouse(MouseEventKind::Moved, point)).await;
    assert!(host.state.selection.hover.is_none());
    event(&mut host, mouse(Down(Left), point)).await;
    paint(&mut host, 100);
    event(&mut host, mouse(Up(Left), point)).await;
    assert!(host.state.tab_link.is_none() && host.state.overlay.is_none());
    assert_eq!(host.session_id, id);
    provider.shutdown();
}

#[test]
fn reply_reference_requires_one_complete_unformatted_literal() {
    use crate::tui::tabs::reply_mention;
    let id = Uuid::new_v4();
    let token = format!("@session:{id}");
    for text in [
        &token,
        &format!("東京 {token}."),
        &format!("For context: {token}, please."),
    ] {
        assert_eq!(reply_mention(text), Some(id));
    }
    for text in [
        format!("{token} {token}"),
        format!("{} {token}", "x".repeat(4096)),
        format!("`{token}`"),
        format!("[{token}](https://example.invalid)"),
        format!("file/{token}"),
        format!("mailto:{token}"),
        format!("X{token}"),
        format!("{token}a"),
        format!("{token}/foo"),
        format!("{token}\u{202e}"),
        format!(" {token}"),
        format!("review\n{token}"),
        format!("1. {token}"),
        format!("- {token}"),
        format!("www.example.invalid {token}"),
        format!("@session:{}", Uuid::nil()),
        id.to_string(),
        token[0..44].to_owned(),
    ] {
        assert_eq!(reply_mention(&text), None);
    }
}

#[tokio::test]
async fn reply_session_link_rejects_stale_owners_hidden_or_modified_responses_and_replay() {
    let provider = MockAnthropic::start().await;
    for case in [
        "protected",
        "archive",
        "policy",
        "owner",
        "closed",
        "edited",
        "media",
        "append",
        "replay",
        "no stamp",
        "error",
        "streaming",
        "interrupted",
        "duplicate",
        "stale time",
        "epoch",
        "late archive",
        "late edited",
        "late policy",
        "late protected",
    ] {
        let (fixture, mut host, target, mut answer) = linked_reply_fixture(&provider, true, |id| {
            format!("linkedchatprose @session:{id}")
        })
        .await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        assert_eq!(
            host.state.completed_reply,
            Some((answer.id, answer.created_at))
        );
        let late = case.starts_with("late ");
        if late {
            prompt_click(&mut host, "@session:").await;
            assert!(focused_session(&host, target));
            assert!(fork_picker::draw(&mut host, 105, 24).contains("Enter opens mentioned chat"));
        }
        match case.strip_prefix("late ").unwrap_or(case) {
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_API_KEY",
                        "linkedchatprose",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "archive" => {
                repo.set_session_archived(target, true).unwrap();
            }
            "owner" => {
                repo.set_session_archived(source, true).unwrap();
            }
            "policy" => fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{target}'='deny'\n"
            )),
            "closed" => host.state.tabs.open.retain(|tab| tab.id != target),
            "edited" => {
                answer.parts[0] = MessagePart::text("different");
                repo.save_message(&answer).unwrap();
            }
            "media" => {
                answer
                    .parts
                    .push(MessagePart::image("image/png", "opaque", None));
                repo.save_message(&answer).unwrap();
            }
            "append" => {
                repo.append_message(&Message::text(
                    source,
                    Role::User,
                    "later",
                    answer.created_at,
                ))
                .unwrap();
            }
            "replay" => {
                let owner = repo.get_session(source).unwrap().unwrap();
                host.state
                    .begin_session(&owner, &repo.load_messages(source).unwrap());
                assert!(host.state.completed_reply.is_none());
                host.state.composer.set_text("unsent reply draft");
            }
            "no stamp" => host.state.completed_reply = None,
            "stale time" => host.state.completed_reply = Some((answer.id, answer.created_at + 1)),
            "error" => host.state.last_exit_code = 1,
            "streaming" => host.state.stream_assistant = Some(answer.id),
            "interrupted" => host.state.last_stop = Some(TurnStopReason::Cancelled),
            "duplicate" => {
                let row=host.state.transcript.iter().find(|entry| matches!(entry, TranscriptEntry::Assistant {message_id,..} if *message_id==answer.id)).unwrap().clone();
                host.state.transcript.push(row);
            }
            "epoch" => {
                let point = at(&paint(&mut host, 98), "@session:");
                event(&mut host, mouse(Down(Left), point)).await;
                paint(&mut host, 98);
                host.state.transcript_epoch += 1;
                event(&mut host, mouse(Up(Left), point)).await;
            }
            _ => unreachable!(),
        }
        if late {
            // State-only dispatch cannot release this host-owned guard.
            assert!(host.state.accept_overlay_selection().is_empty());
            assert!(
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::NONE
                )))
                .await
            );
            assert!(host.state.clipboard_barrier, "{case}");
        } else if case != "epoch" {
            let point = at(&paint(&mut host, 98), "@session:");
            assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
            paint(&mut host, 98);
            assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
        }
        assert!(
            host.state.overlay.is_none() && host.state.tab_link.is_none(),
            "{case}"
        );
        assert_eq!(host.session_id, source, "{case}");
        assert_eq!(host.state.composer.text(), "unsent reply draft", "{case}");
    }
    provider.shutdown();
}

#[tokio::test]
async fn reply_session_link_preserves_drag_and_checks_all_wrapped_cells() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, target, _) =
            linked_reply_fixture(&provider, mini, |id| format!("東京 @session:{id}, please."))
                .await;
        host.state.view.copy_on_select = true;
        let frame = paint(&mut host, 98);
        let start = at(&frame, "@session:");
        let end = (start.0 + 7, start.1);
        drag(&mut host, 98, start, end).await;
        assert_eq!(
            event(&mut host, mouse(Up(Left), end)).await.as_deref(),
            Some("@session")
        );
        assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
        let frame = paint(&mut host, 35);
        let start = at(&frame, "@session:");
        let end = at(&frame, &target.to_string()[30..]);
        assert!(end.1 > start.1);
        assert!(event(&mut host, mouse(Down(Left), end)).await.is_none());
        paint(&mut host, 35);
        assert!(event(&mut host, mouse(Up(Left), end)).await.is_none());
        assert!(focused_session(&host, target));
    }
    provider.shutdown();
}

#[tokio::test]
async fn reply_session_link_needs_the_entire_wrapped_id_in_the_viewport() {
    let provider = MockAnthropic::start().await;
    for hide_start in [false, true] {
        let (_fixture, mut host, target, _) = linked_reply_fixture(&provider, true, |id| {
            if hide_start {
                format!("@session:{id} {}end", "after ".repeat(175))
            } else {
                format!("{}@session:{id}", "before ".repeat(175))
            }
        })
        .await;
        let id = target.to_string();
        let (visible, hidden) = if hide_start {
            (&id[30..], "@session:")
        } else {
            ("@session:", &id[30..])
        };
        assert!(host.state.completed_reply.is_some());
        let mut clicked = false;
        for _ in 0..80 {
            host.state.scroll_up(1);
            let frame = paint(&mut host, 35);
            let Some(point) = locate(&frame, visible) else {
                continue;
            };
            if locate(&frame, hidden).is_some() {
                continue;
            }
            assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
            paint(&mut host, 35);
            assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
            assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
            clicked = true;
            break;
        }
        assert!(
            clicked,
            "missing clipped reference for hide_start={hide_start}"
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_focuses_the_distinct_open_target_without_reading_or_switching() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, target, prompt) =
            linked_prompt_fixture(&provider, mini, |id| format!("see @session:{id}, please")).await;
        let current = host.session_id;
        prompt_click(&mut host, "@session:").await;
        let original_review = host
            .state
            .visible_timeline_review()
            .is_some_and(|menu| menu.source.message == Some(prompt.id));
        assert!(
            focused_session(&host, target),
            "expected the mentioned open tab, source prompt review opened={original_review}"
        );
        assert!(!original_review);
        assert_eq!(host.session_id, current);
        assert_eq!(host.state.composer.text(), "my draft");
        assert!(host.awaiting_confirmation_frame());
        assert!(host.state.accept_overlay_selection().is_empty());
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(host.handle_terminal_event(enter.clone()).await);
        assert_eq!(host.session_id, current);
        assert!(focused_session(&host, target));
        let frame = fork_picker::draw(&mut host, 105, 24);
        assert!(frame.contains("Mention target") && !frame.contains("UNOPENED_BODY"));
        assert_eq!(
            host.runtime.repository.load_messages(current).unwrap(),
            [prompt]
        );
        assert!(frame.contains("Enter opens mentioned chat"), "{frame}");
        assert!(host.state.accept_overlay_selection().is_empty());
        assert!(host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
                Instant::now()
            )
            .is_empty());
        assert!(focused_session(&host, target));
        for key in [
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SUPER),
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
        ] {
            assert!(host.handle_terminal_event(Event::Key(key)).await);
            assert!(focused_session(&host, target));
            assert_eq!(host.session_id, current);
        }
        assert!(host.handle_terminal_event(enter).await);
        assert_eq!(host.session_id, target);
        assert!(host.state.overlay.is_none());
        assert!(host.state.composer.is_empty());
        assert!(fork_picker::draw(&mut host, 105, 24).contains("UNOPENED_BODY"));
        host.tab_action(target, crate::tui::state::TabAction::Select(current))
            .await;
        assert_eq!(host.session_id, current);
        assert_eq!(host.state.composer.text(), "my draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_checks_exact_wrapped_token_edges_and_preserves_real_selection() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, target, prompt) = linked_prompt_fixture(&provider, mini, |id| {
            format!(
                "東京\t(@session:{}), please",
                id.to_string().to_ascii_uppercase()
            )
        })
        .await;
        host.state.mini_quiet = mini;
        let id = target.to_string().to_ascii_uppercase();
        let start = at(&paint(&mut host, 35), "@session:");
        let end = at(&paint(&mut host, 35), &id[30..]);
        assert!(end.1 > start.1);
        for point in [start, end] {
            host.state.view.copy_on_select = true;
            paint(&mut host, 35);
            assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
            paint(&mut host, 35);
            assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
            assert!(focused_session(&host, target));
            let _ = fork_picker::draw(&mut host, 35, 24);
            let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            host.handle_terminal_event(enter.clone()).await;
            assert!(focused_session(&host, target));
            let _ = fork_picker::draw(&mut host, 97, 25);
            host.handle_terminal_event(Event::Resize(98, 25)).await;
            host.handle_terminal_event(enter).await;
            assert!(focused_session(&host, target));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.session_id, prompt.session_id);
            assert_eq!(host.state.composer.text(), "my draft");
        }
        let start = at(&paint(&mut host, 98), "@session:");
        let end = (start.0 + 7, start.1);
        drag(&mut host, 98, start, end).await;
        assert_eq!(
            event(&mut host, mouse(Up(Left), end)).await.as_deref(),
            Some("@session")
        );
        assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_ignores_partial_ids_paths_emails_urls_and_ordinary_clicks() {
    let provider = MockAnthropic::start().await;
    for (prefix, suffix) in [
        ("e", ""),
        ("X", ""),
        ("_", ""),
        ("/", ""),
        (":", ""),
        ("@", ""),
        ("-", ""),
        ("", "a"),
        ("", "_"),
        ("", "/x"),
        ("", "-1"),
        ("https://example.invalid/?id=", ""),
    ] {
        let (_fixture, mut host, target, prompt) = linked_prompt_fixture(&provider, true, |id| {
            format!("see {prefix}@session:{id}{suffix}")
        })
        .await;
        prompt_click(&mut host, "@session:").await;
        assert!(
            !focused_session(&host, target) && host.state.tab_link.is_none(),
            "{prefix}...{suffix}"
        );
        assert_eq!(host.session_id, prompt.session_id);
        assert_eq!(host.state.composer.text(), "my draft");
    }
    let (_fixture, mut host, target, prompt) = linked_prompt_fixture(&provider, false, |id| {
        format!("ordinary X@session:{id}\n@session:{id}")
    })
    .await;
    for text in ["ordinary", "@session:"] {
        prompt_click(&mut host, text).await;
        assert!(host
            .state
            .visible_timeline_review()
            .is_some_and(|menu| menu.source.message == Some(prompt.id)));
        assert!(!focused_session(&host, target));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_rechecks_both_owners_policy_and_prompt_before_enter_or_tab() {
    let provider = MockAnthropic::start().await;
    for case in [
        "archive",
        "source",
        "move",
        "rename",
        "policy",
        "protected",
        "edited",
        "append",
        "epoch",
        "partial",
        "job",
        "title",
        "model",
        "workspace",
        "delete",
        "tab",
    ] {
        let (fixture, mut host, target, mut prompt) =
            linked_prompt_fixture(&provider, true, |id| {
                format!("open linked_chat_prose @session:{id}")
            })
            .await;
        let session = host.session_id;
        let repo = host.runtime.repository.clone();
        prompt_click(&mut host, "@session:").await;
        assert!(focused_session(&host, target), "{case}");
        assert!(fork_picker::draw(&mut host, 105, 24).contains("Enter opens mentioned chat"));
        match case {
            "archive" => {
                repo.set_session_archived(target, true).unwrap();
            }
            "source" => {
                repo.set_session_archived(session, true).unwrap();
            }
            "move" => {
                repo.move_session_to_workspace(target, "different-workspace")
                    .unwrap();
            }
            "rename" | "tab" | "delete" => {
                repo.update_session_title(target, "Revised chat").unwrap();
            }
            "policy" => fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{target}'='deny'\n"
            )),
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_API_KEY",
                        "linked_chat_prose",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "edited" => {
                prompt.parts = vec![MessagePart::text("unrelated")];
                repo.save_message(&prompt).unwrap();
            }
            "append" => {
                repo.append_message(&Message::text(
                    session,
                    Role::User,
                    "later",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            }
            "epoch" => host.state.transcript_epoch += 1,
            "partial" => {
                host.state
                    .partial_prompts
                    .insert(host.state.prompt_times[&prompt.id].0);
            }
            "job" => host.active_job = Some(87),
            "title" => {
                host.state
                    .tabs
                    .open
                    .iter_mut()
                    .find(|tab| tab.id == target)
                    .unwrap()
                    .title = "Changed title".into()
            }
            "model" => host.state.active_agent = Some("changed".into()),
            "workspace" => host.state.workspace_root.push("other"),
            _ => unreachable!(),
        }
        let key = match case {
            "tab" => KeyCode::Tab,
            "delete" => KeyCode::Delete,
            _ => KeyCode::Enter,
        };
        let tabs = host.state.tabs.open.len();
        assert!(
            host.handle_terminal_event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
                .await
        );
        assert!(
            host.state.overlay.is_none() && host.state.tab_link.is_none(),
            "{case}"
        );
        assert_eq!(host.session_id, session, "{case}");
        assert_eq!(host.state.tabs.open.len(), tabs, "{case}");
        assert_eq!(host.state.composer.text(), "my draft", "{case}");
        assert_eq!(host.active_job, (case == "job").then_some(87), "{case}");
        assert!(host.state.clipboard_barrier, "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_requires_all_cells_of_the_token_on_screen() {
    let provider = MockAnthropic::start().await;
    for hide_start in [true, false] {
        let (_fixture, mut host, target, prompt) = linked_prompt_fixture(&provider, true, |id| {
            if hide_start {
                format!("@session:{id}\n{}", "after\n".repeat(36))
            } else {
                format!("{}@session:{id}", "before\n".repeat(36))
            }
        })
        .await;
        let id = target.to_string();
        let (visible, hidden) = if hide_start {
            (&id[30..], "@session:")
        } else {
            ("@session:", &id[30..])
        };
        let mut clicked = false;
        for _ in 0..40 {
            host.state.scroll_up(1);
            let frame = paint(&mut host, 35);
            let contains = |label: &str| {
                (0..frame.area.height).any(|y| {
                    let line = (0..frame.area.width)
                        .map(|x| frame[(x, y)].symbol())
                        .collect::<String>();
                    line.contains(label)
                })
            };
            if !contains(visible) || contains(hidden) {
                continue;
            }
            let point = at(&frame, visible);
            assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
            paint(&mut host, 35);
            assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
            assert!(host
                .state
                .visible_timeline_review()
                .is_some_and(|review| review.source.message == Some(prompt.id)));
            assert!(!focused_session(&host, target));
            clicked = true;
            break;
        }
        assert!(
            clicked,
            "partial row should be visible, hide_start={hide_start}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_session_link_rejects_changes_during_press_and_never_reveals_an_untrusted_row() {
    let provider = MockAnthropic::start().await;
    for case in [
        "denied",
        "archived",
        "rewrite",
        "partial",
        "scroll",
        "resize",
        "modified",
        "reflow",
        "protected",
        "focus",
        "dismiss",
    ] {
        let (fixture, mut host, target, mut prompt) =
            linked_prompt_fixture(&provider, true, |id| {
                format!("my_private_text @session:{id}")
            })
            .await;
        let current = host.session_id;
        let repo = host.runtime.repository.clone();
        let point = at(&paint(&mut host, 98), "@session:");
        assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
        paint(&mut host, 98);
        let mut release = mouse(Up(Left), point);
        match case {
            "denied" => fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{target}'='deny'\n"
            )),
            "archived" => {
                repo.set_session_archived(target, true).unwrap();
            }
            "rewrite" => {
                prompt.parts = vec![MessagePart::text("different")];
                repo.save_message(&prompt).unwrap();
            }
            "partial" => {
                host.state
                    .partial_prompts
                    .insert(host.state.prompt_times[&prompt.id].0);
            }
            "scroll" => host.state.scroll_back += 1,
            "resize" => {
                host.handle_terminal_event(Event::Resize(40, 11)).await;
            }
            "modified" => {
                if let Event::Mouse(ref mut evt) = release {
                    evt.modifiers = KeyModifiers::SHIFT;
                }
            }
            "reflow" => {
                paint(&mut host, 68);
            }
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_API_KEY",
                        "my_private_text",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "dismiss" => {
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Esc,
                    KeyModifiers::NONE,
                )))
                .await;
            }
            _ => unreachable!(),
        }
        assert!(event(&mut host, release).await.is_none());
        assert!(
            !focused_session(&host, target) && host.state.tab_link.is_none(),
            "{case}"
        );
        assert_eq!(host.session_id, current);
        assert_eq!(host.state.composer.text(), "my draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn hovering_a_complete_reply_reference_shows_the_live_name_without_opening_or_copying() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, target, _) = linked_reply_fixture(&provider, mini, |id| {
            format!("Review @session:{id}, please.")
        })
        .await;
        let source = host.session_id;
        let saved = host.runtime.repository.load_messages(source).unwrap();
        host.restore_open_tabs();
        assert!(host.state.tabs.memory.is_some());
        let before = paint(&mut host, 110);
        let point = at(&before, "@session:");
        assert!(locate(&before, "@Mention target").is_none());
        let moved = mouse(MouseEventKind::Moved, point);
        assert!(host.state.selectable_chat());
        assert!(host.check_tab_origin(source).is_ok());
        assert!(host.reply_title_allowed(target));
        let revision = host.runtime.repository.saved_search_revision().unwrap();
        assert!(host.handle_terminal_event(moved.clone()).await);
        assert_eq!(
            host.runtime.repository.saved_search_revision().unwrap(),
            revision,
            "Hover must not start a persistent review"
        );
        assert!(host.state.selection.hover.is_some());
        host.recheck_hovered_reply();
        assert!(host.state.selection.hover.is_some());
        let label = paint(&mut host, 110);
        at(&label, "@Mention target");
        at(&label, "Click to review");
        assert_eq!(at(&label, "@session:"), point);
        assert!(locate(&label, "UNOPENED_BODY").is_none());
        assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
        assert_eq!(host.session_id, source);
        assert!(
            host.handle_terminal_event(mouse(MouseEventKind::Moved, at(&label, "Review @")))
                .await
        );
        assert!(locate(&paint(&mut host, 110), "@Mention target").is_none());
        host.rename_session(target, "Reconnect retries".into());
        let point = at(&paint(&mut host, 110), "@session:");
        host.handle_terminal_event(mouse(MouseEventKind::Moved, point))
            .await;
        let view = paint(&mut host, 110);
        at(&view, "@Reconnect retries");
        assert!(locate(&view, "@Mention target").is_none());
        assert_eq!(host.state.composer.text(), "unsent reply draft");
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            saved
        );
        assert!(event(&mut host, mouse(Down(Left), point)).await.is_none());
        assert!(locate(&paint(&mut host, 110), "@Reconnect retries").is_none());
        assert!(event(&mut host, mouse(Up(Left), point)).await.is_none());
        assert!(focused_session(&host, target));
        assert_eq!(host.session_id, source);
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn private_reply_hover_retires_on_replacement_and_rejects_hidden_or_non_owned_titles() {
    let provider = MockAnthropic::start().await;
    for case in [
        "archive", "owner", "edited", "title", "prose", "policy", "partial", "blur", "resize",
        "drag", "renamed", "closed", "modified",
    ] {
        let (fixture, mut host, target, mut answer) = linked_reply_fixture(&provider, true, |id| {
            format!("linkedchatprose @session:{id}")
        })
        .await;
        host.restore_open_tabs();
        let point = at(&paint(&mut host, 104), "@session:");
        let mut moved = mouse(MouseEventKind::Moved, point);
        let repo = host.runtime.repository.clone();
        host.handle_terminal_event(moved.clone()).await;
        at(&paint(&mut host, 104), "@Mention target");
        match case {
            "archive" => {
                repo.set_session_archived(target, true).unwrap();
            }
            "owner" => {
                repo.set_session_archived(host.session_id, true).unwrap();
            }
            "edited" => {
                answer.parts[0] = MessagePart::text("overwritten");
                repo.save_message(&answer).unwrap();
            }
            "title" | "prose" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_API_KEY",
                        if case == "title" {
                            "Mention target"
                        } else {
                            "linkedchatprose"
                        },
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "policy" => fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{target}'='deny'\n"
            )),
            "renamed" => {
                repo.update_session_title(target, "unreviewed").unwrap();
            }
            "closed" => host.state.tabs.open.retain(|t| t.id != target),
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "drag" => {
                event(&mut host, mouse(Down(Left), point)).await;
            }
            "partial" => {
                let index=host.state.transcript.iter().position(|entry|matches!(entry,TranscriptEntry::Assistant{message_id,..} if *message_id==answer.id)).unwrap();
                host.state.partial_prompts.insert(index);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(104, 24)).await;
            }
            "modified" => {
                if let Event::Mouse(mouse) = &mut moved {
                    mouse.modifiers = KeyModifiers::SHIFT;
                }
            }
            _ => unreachable!(),
        }
        host.recheck_hovered_reply();
        if matches!(
            case,
            "archive" | "owner" | "edited" | "renamed" | "closed" | "blur" | "resize"
        ) {
            assert!(host.state.selection.hover.is_none(), "{case}");
        }
        if case != "resize" {
            host.handle_terminal_event(mouse(MouseEventKind::Moved, (0, 0)))
                .await;
            host.handle_terminal_event(moved).await;
        }
        assert!(
            locate(&paint(&mut host, 104), "@Mention target").is_none(),
            "{case}"
        );
        assert!(
            host.state.overlay.is_none() && host.state.tab_link.is_none(),
            "{case}"
        );
        assert_eq!(host.state.composer.text(), "unsent reply draft");
    }
    provider.shutdown();
}

#[tokio::test]
async fn prompt_parts_drag_recovers_source_spacing_and_wraps_without_chip_presentation() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let prompt = "始🙂\t@rust,   spacing on a full row\n   @extra.tools! e\u{301}界";
    host.state.composer.set_text("still here");
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        host.state.transcript = vec![user(prompt)];
        let frame = paint(&mut host, 26);
        let from = at(&frame, "始");
        let tag = at(&frame, "@rust");
        assert!(frame[tag].modifier.contains(Modifier::BOLD));
        let (x, y) = at(&frame, "界");
        assert!(y > from.1 + 1);
        drag(&mut host, 26, (x + 1, y), from).await;
        assert!(event(&mut host, mouse(Up(Left), from)).await.is_none());
        paint(&mut host, 26);
        assert_eq!(copy(&mut host).await.as_deref(), Some(prompt));
        assert_eq!(host.state.composer.text(), "still here");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

fn linked_chats_key() -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::ALT))
}

#[tokio::test]
async fn keyboard_links_in_the_last_visible_reply_use_title_review_even_without_mouse_capture() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, target, _) =
            linked_reply_fixture(&provider, mini, |id| format!("Review `{id}`, please.")).await;
        host.restore_open_tabs();
        host.state.view.mouse_capture = false;
        let source = host.session_id;
        let before = paint(&mut host, 108);
        at(&before, &target.to_string());
        assert!(locate(&before, "@Mention target").is_none());
        assert!(host.handle_terminal_event(linked_chats_key()).await);
        assert!(focused_session(&host, target));
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(host.handle_terminal_event(enter.clone()).await);
        assert_eq!(host.session_id, source);
        let menu = paint(&mut host, 108);
        at(&menu, "Linked chats");
        at(&menu, "@Mention target");
        assert!(locate(&menu, "UNOPENED_BODY").is_none());
        let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert_eq!(host.session_id, source);
        host.handle_terminal_event(enter).await;
        assert_eq!(host.session_id, target);
        host.tab_action(target, crate::tui::state::TabAction::Select(source))
            .await;
        assert_eq!(host.state.composer.text(), "unsent reply draft");
    }
    provider.shutdown();
}

#[tokio::test]
async fn keyboard_links_need_a_live_owner_and_cannot_open_unpainted_or_clipped_rows() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, target, _) =
        linked_reply_fixture(&provider, false, |id| format!("Review @session:{id}.")).await;
    let source = host.session_id;
    host.restore_open_tabs();
    host.handle_terminal_event(linked_chats_key()).await;
    assert!(host.state.overlay.is_none());
    paint(&mut host, 105);
    host.handle_terminal_event(linked_chats_key()).await;
    assert!(focused_session(&host, target));
    let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let narrow = paint(&mut host, 30);
    assert!(locate(&narrow, "@Mention target").is_none());
    host.handle_terminal_event(enter.clone()).await;
    assert_eq!(host.session_id, source);
    at(&paint(&mut host, 105), "@Mention target");
    host.runtime
        .repository
        .update_session_title(target, "changed owner")
        .unwrap();
    host.handle_terminal_event(enter).await;
    assert_eq!(host.session_id, source);
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "unsent reply draft");
    provider.shutdown();
}

fn link_text(frame: &Buffer) -> String {
    let mut text = String::new();
    for y in 0..frame.area.height {
        let mut x = 0;
        while x < frame.area.width {
            let symbol = frame[(x, y)].symbol();
            text.push_str(symbol);
            x += ratatui::text::Span::raw(symbol).width().max(1) as u16;
        }
        text.push('\n');
    }
    text
}

#[tokio::test]
async fn private_reply_context_uses_the_displayed_paragraph_and_fresh_name_only() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, target, _) = linked_reply_fixture(&provider, mini, |id| {
            if mini {
                format!("This continues `{id}`, please review.")
            } else {
                format!("This continues @session:{id}, please review.")
            }
        })
        .await;
        host.restore_open_tabs();
        let source = host.session_id;
        let history = host.runtime.repository.load_messages(source).unwrap();
        for title in ["Mention target", "New 名"] {
            let first = paint(&mut host, 118);
            assert!(!link_text(&first).contains(&format!("This continues @{title}")));
            host.handle_terminal_event(linked_chats_key()).await;
            assert!(focused_session(&host, target));
            let frame = paint(&mut host, 118);
            assert!(
                link_text(&frame).contains(&format!("This continues @{title}, please review.")),
                "{}",
                link_text(&frame)
            );
            assert!(link_text(&frame).contains(&format!("@{title} · {}", &target.to_string()[..8])));
            assert!(locate(&frame, "UNOPENED_BODY").is_none());
            let compact = paint(&mut host, 43);
            at(&compact, "In reply order");
            assert!(locate(&compact, "Reply · This continues").is_none());
            let old = host.state.transcript_epoch;
            host.state.transcript_epoch = old.saturating_add(1);
            let stale = paint(&mut host, 118);
            assert!(!link_text(&stale).contains(&format!("This continues @{title}")));
            host.state.transcript_epoch = old;
            host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
                .await;
            assert_eq!(host.session_id, source);
            assert_eq!(host.state.composer.text(), "unsent reply draft");
            if title == "Mention target" {
                host.rename_session(target, "New 名".into());
            }
        }
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            history
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn private_reply_sentence_preserves_current_and_unknown_ids_without_offering_them() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let unknown = Uuid::new_v4();
        let (_f, mut host, target, _) = reply_from_open_tab(&provider, mini, |known, current| {
            if mini {
                format!("Keep `{unknown}`, see `{known}`.")
            } else {
                format!("Use @session:{known}, not @session:{current}.")
            }
        })
        .await;
        host.restore_open_tabs();
        let source = host.session_id;
        let saved = host.runtime.repository.load_messages(source).unwrap();
        for title in ["Mention target", "Revised"] {
            let wanted = if mini {
                format!("Keep {unknown}, see @{title}.")
            } else {
                format!("Use @{title}, not @session:{source}.")
            };
            let ordinary = paint(&mut host, 148);
            assert!(!link_text(&ordinary).contains(&wanted));
            host.handle_terminal_event(linked_chats_key()).await;
            assert!(focused_session(&host, target));
            let links = paint(&mut host, 148);
            assert!(link_text(&links).contains(&wanted), "{}", link_text(&links));
            at(&links, "Linked chats · 1");
            assert!(locate(&links, "UNOPENED_BODY").is_none());
            let narrow = paint(&mut host, 54);
            at(&narrow, "In reply order");
            assert!(!link_text(&narrow).contains("Reply · "));
            host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
                .await;
            assert_eq!(host.session_id, source);
            assert_eq!(host.state.composer.text(), "unsent reply draft");
            assert_eq!(
                host.runtime.repository.load_messages(source).unwrap(),
                saved
            );
            if title == "Mention target" {
                host.rename_session(target, "Revised".into());
            }
        }
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

async fn multi_reply(
    provider: &MockAnthropic,
    mini: bool,
    text: impl FnOnce(Uuid, Uuid, Uuid) -> String,
) -> (TuiFixture, Host, Uuid, Uuid) {
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(first, "Alpha".into());
    host.new_session();
    let second = host.session_id;
    host.rename_session(second, "Beta".into());
    host.runtime
        .repository
        .append_message(&Message::text(
            second,
            Role::Assistant,
            "NEVER_READ_BETA",
            opencode_core::now_millis(),
        ))
        .unwrap();
    host.new_session();
    host.state.mini_replay = mini.then_some(10);
    provider.queue(text_sse(&text(first, second, host.session_id)));
    submit_draft(&mut host, "Choose a chat").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.restore_open_tabs();
    host.state.composer.set_text("retain my draft");
    (fixture, host, first, second)
}

#[tokio::test]
async fn same_paragraph_previews_all_reviewed_titles_and_highlights_only_the_selected_one() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, first, second) =
            multi_reply(&provider, mini, |first, second, current| {
                format!("Compare `{first}` and @session:{second}, not `{current}`.")
            })
            .await;
        let source = host.session_id;
        let stored = host.runtime.repository.load_messages(source).unwrap();
        let summary = format!("Reply · Compare @Alpha and @Beta, not {source}.");
        let original = paint(&mut host, 190);
        assert!(!link_text(&original).contains(&summary));
        host.handle_terminal_event(linked_chats_key()).await;
        for target in [first, second] {
            if target == second {
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Down,
                    KeyModifiers::NONE,
                )))
                .await;
            }
            assert!(focused_session(&host, target));
            let frame = paint(&mut host, 190);
            let (x, y) = at(&frame, &summary);
            assert!(at(&frame, "@Alpha · ").1 < at(&frame, "@Beta · ").1);
            for (label, id) in [("@Alpha", first), ("@Beta", second)] {
                let start = summary.find(label).unwrap();
                let width = ratatui::text::Span::raw(&summary[..start]).width() as u16;
                assert_eq!(
                    frame[(x + width, y)].modifier.contains(Modifier::BOLD),
                    target == id
                );
            }
            assert!(locate(&frame, "NEVER_READ_BETA").is_none());
            let compact = paint(&mut host, 55);
            at(&compact, "In reply order");
            assert!(!link_text(&compact).contains("Reply · Compare"));
            at(&paint(&mut host, 190), &summary);
        }
        // Changing the title in memory without changing its timestamp
        // cannot substitute fresh text into an earlier review.
        host.state
            .tabs
            .open
            .iter_mut()
            .find(|tab| tab.id == first)
            .unwrap()
            .title = "Injected".to_owned();
        let stale = paint(&mut host, 190);
        assert!(locate(&stale, "@Injected").is_none());
        assert!(locate(&stale, "Reply · Compare").is_none());
        at(&stale, "Unavailable");
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await;
        assert_eq!(host.state.composer.text(), "retain my draft");
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            stored
        );
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn private_multi_preview_tracks_only_the_active_paragraph_and_expires_on_a_secondary_write() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, first, second) = multi_reply(&provider, mini, |a, b, _| {
            format!("Check @session:{a}.\n\nTry `{b}` later.")
        })
        .await;
        let source = host.session_id;
        paint(&mut host, 158);
        host.handle_terminal_event(linked_chats_key()).await;
        assert!(focused_session(&host, first));
        let first_frame = paint(&mut host, 158);
        at(&first_frame, "Check @Alpha.");
        assert!(locate(&first_frame, "Try @Beta later.").is_none());
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)))
            .await;
        let next = paint(&mut host, 158);
        at(&next, "Try @Beta later.");
        assert!(locate(&next, "Check @Alpha.").is_none());
        assert!(focused_session(&host, second));
        host.expire_compact_preview();
        assert!(focused_session(&host, second));
        host.runtime
            .repository
            .set_session_archived(first, true)
            .unwrap();
        host.expire_compact_preview();
        assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
        let frame = paint(&mut host, 158);
        assert!(locate(&frame, "@Alpha").is_none());
        assert!(locate(&frame, "NEVER_READ_BETA").is_none());
        assert_eq!(host.session_id, source);
        assert_eq!(host.state.composer.text(), "retain my draft");
    }
    provider.shutdown();
}

#[tokio::test]
async fn a_clipped_reply_cannot_supply_context_even_when_both_ids_are_fully_shown() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, first, second) = multi_reply(&provider, mini, |a, b, _| {
            format!("Review `{a}` with `{b}`.\n\n{}end", "tail ".repeat(750))
        })
        .await;
        paint(&mut host, 118);
        host.state.scroll_up(999);
        let original = paint(&mut host, 118);
        at(&original, &first.to_string());
        at(&original, &second.to_string());
        assert!(locate(&original, "tail end").is_none());
        host.handle_terminal_event(linked_chats_key()).await;
        assert!(focused_session(&host, first));
        let linked = paint(&mut host, 118);
        at(&linked, "In reply order");
        assert!(locate(&linked, "Review @Alpha with @Beta.").is_none());
        assert!(locate(&linked, "NEVER_READ_BETA").is_none());
    }
    provider.shutdown();
}

#[test]
fn paired_session_command_is_literal_and_requires_an_exact_standalone_id() {
    use crate::tui::tabs::reply_targets;
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    for name in ["opencode", "opencode-rs", "truongcode"] {
        let raw = format!("東京 `{name} --session {id}` or open `{id}`.");
        let shown = raw.replace('`', "");
        let targets = reply_targets(&raw, false).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].visible.start,
            shown.rfind(&id.to_string()).unwrap()
        );
        assert_eq!(&shown[targets[0].visible.clone()], id.to_string());
        assert!(reply_targets(&raw, true).is_none());
    }
    for bad in [
        format!("Run `opencode --session {id}`"),
        format!("Run `opencode --session {id}` or open `{other}`."),
        format!("Run `opencode --session {id}` or open @session:{id}."),
        format!("Run `opencode --session {id}`\n\nOr open `{id}`."),
        format!("Run `opencode --session {id} --option` or open `{id}`."),
        format!("Run `opencode --session {id}` or open `{id}` and `{id}`."),
        format!("Run `opencode --session {id}` or open `{id}`.txt"),
        format!("Run `opencode --session {id}` or open `{id}"),
        format!("Run `opencode --session {id}`;open `{id}`."),
        format!("Run `other --session {id}` or open `{id}`."),
        format!("Run `opencode --session {id}` `opencode --session {id}` `{id}`."),
        format!("Run opencode --session {id} or open `{id}`."),
    ] {
        assert!(reply_targets(&bad, false).is_none(), "{bad}");
    }
}

#[tokio::test]
async fn keyboard_and_pointer_leave_the_session_command_intact_and_link_only_its_standalone_id() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, id, _) = linked_reply_fixture(&provider, mini, |id| {
            format!("Run `opencode --session {id}` or open `{id}`.")
        })
        .await;
        host.restore_open_tabs();
        host.rename_session(id, "Parser".into());
        let source = host.session_id;
        let original = host.runtime.repository.load_messages(source).unwrap();
        let frame = paint(&mut host, 164);
        let arg = at(&frame, "opencode --session ");
        let command = (arg.0 + "opencode --session ".len() as u16, arg.1);
        assert!(event(&mut host, mouse(MouseEventKind::Moved, command))
            .await
            .is_none());
        assert!(host.state.selection.hover.is_none());
        assert!(event(&mut host, mouse(Down(Left), command)).await.is_none());
        paint(&mut host, 164);
        assert!(event(&mut host, mouse(Up(Left), command)).await.is_none());
        assert!(host.state.tab_link.is_none() && host.state.overlay.is_none());
        paint(&mut host, 164);
        host.handle_terminal_event(linked_chats_key()).await;
        assert!(focused_session(&host, id));
        let linked = paint(&mut host, 164);
        at(
            &linked,
            &format!("Run opencode --session {id} or open @Parser."),
        );
        assert!(locate(&linked, "opencode --session @Parser").is_none());
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await;
        let frame = paint(&mut host, 164);
        let open = at(&frame, "or open ");
        let token = (open.0 + "or open ".len() as u16, open.1);
        assert!(event(&mut host, mouse(MouseEventKind::Moved, token))
            .await
            .is_none());
        assert!(host.state.selection.hover.is_some());
        assert!(event(&mut host, mouse(Down(Left), token)).await.is_none());
        paint(&mut host, 164);
        assert!(event(&mut host, mouse(Up(Left), token)).await.is_none());
        assert!(focused_session(&host, id));
        assert_eq!(host.session_id, source);
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            original
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn private_reply_context_never_reveals_offscreen_unavailable_or_combined_protected_titles() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let mut ids = Vec::new();
        for name in ["Alpha", "Beta", "Gamma"] {
            let id = host.session_id;
            host.rename_session(id, name.into());
            ids.push(id);
            host.new_session();
        }
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        host.state.mini_replay = mini.then_some(10);
        provider.queue(text_sse(&format!("Join `{a}` and `{b}` with `{c}`.")));
        submit_draft(&mut host, "Choose a chat").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        host.restore_open_tabs();
        let esc = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        paint(&mut host, 188);
        host.handle_terminal_event(linked_chats_key()).await;
        let tall = paint(&mut host, 188);
        at(&tall, "Join @Alpha and @Beta with @Gamma.");
        let mut compact = Terminal::new(TestBackend::new(188, 8)).unwrap();
        compact
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        let short = compact.backend().buffer();
        at(short, "@Alpha · ");
        assert!(locate(short, "@Gamma").is_none());
        assert!(locate(short, "Reply · ").is_none());
        host.handle_terminal_event(esc.clone()).await;

        host.runtime
            .repository
            .set_session_archived(c, true)
            .unwrap();
        paint(&mut host, 188);
        host.handle_terminal_event(linked_chats_key()).await;
        // Discovering that a numbered tab disappeared invalidates the
        // whole selection. A fresh press sees only the remaining owners.
        assert!(host.state.overlay.is_none() && host.state.tab_link.is_none());
        assert!(host.state.tabs.find(c).is_none());
        let stale = paint(&mut host, 188);
        assert!(locate(&stale, "@Gamma").is_none());
        at(&stale, "Mention unavailable");
        host.handle_terminal_event(linked_chats_key()).await;
        let archived = paint(&mut host, 188);
        at(&archived, "Linked chats · 2");
        at(&archived, &format!("Join @Alpha and @Beta with {c}."));
        assert!(locate(&archived, "@Gamma").is_none());
        host.handle_terminal_event(esc).await;

        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "SAFE_TEST_MARKER",
                "@Alpha and @Beta",
                EnvSecretScope::Project,
            )
            .unwrap();
        paint(&mut host, 188);
        host.handle_terminal_event(linked_chats_key()).await;
        let guarded = paint(&mut host, 188);
        at(&guarded, "@Alpha · ");
        at(&guarded, "@Beta · ");
        assert!(locate(&guarded, "@Alpha and @Beta").is_none());
        assert!(locate(&guarded, "Reply · ").is_none());
    }
    provider.shutdown();
}

// An idle transcript selection is separate from the primary input. In
// particular, asking a side question does not touch the system clipboard.
mod side {
    use super::*;

    async fn ask(host: &mut Host) {
        let key = Event::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(event(host, key).await.is_none());
    }

    async fn select(host: &mut Host, width: u16, begin: &str, end: &str) -> Buffer {
        let frame = paint(host, width);
        let (from, to) = (at(&frame, begin), at(&frame, end));
        drag(host, width, from, to).await;
        assert!(event(host, mouse(Up(Left), to)).await.is_none());
        paint(host, width)
    }

    #[tokio::test]
    async fn asking_about_a_selection_preserves_the_primary_draft_and_cursor() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            let (_fixture, mut host, _) =
                saved_prompt_fixture(&provider, mini, "sample phrase for review").await;
            host.state.composer.set_text("keep my primary draft");
            host.state.composer.move_left();
            let cursor = host.state.composer.cursor();
            let before = host.state.composer.projection_revision();
            for (first, last) in [("sample", "e for"), ("INTERLEAVED", "AVED_REPLY")] {
                let frame = select(&mut host, 98, first, last).await;
                at(&frame, "Ctrl+Y copy");
                at(&frame, "Ctrl+B ask");
                ask(&mut host).await;
                host.state.handle_paste("unpainted input");
                host_key_plain(&mut host, KeyCode::Char('x')).await;
                let menu = host.state.displayed_aside().unwrap();
                assert!(menu.question.is_empty() && !menu.include);
                assert!(!host.state.selection.active());
                at(&paint(&mut host, 98), "Ask about selection");
                host_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
                assert!(host.state.overlay.is_none());
                assert_eq!(host.state.composer.text(), "keep my primary draft");
                assert_eq!(host.state.composer.cursor(), cursor);
                assert!(before.ptr_eq(&host.state.composer.projection_revision()));
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    use crate::tui::aside::{Menu, Phase};
    use opencode_core::{Message, Role};

    fn menu(host: &Host) -> &Menu {
        host.state.displayed_aside().unwrap()
    }

    async fn fixture(
        provider: &MockAnthropic,
        mini: bool,
        role: Role,
        body: &str,
    ) -> (TuiFixture, Host, Uuid) {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let now = opencode_core::now_millis();
        let mut rows = Vec::new();
        if role == Role::User {
            rows.push(Message::text(id, Role::User, body, now));
            rows.push(Message::text(
                id,
                Role::Assistant,
                "UNRELATED_CHAT_REPLY",
                now + 1,
            ));
        } else {
            rows.push(Message::text(id, Role::User, "UNRELATED_CHAT_PROMPT", now));
            rows.push(Message::text(id, role, body, now + 1));
        }
        let message = rows.iter().find(|row| row.role == role).unwrap().id;
        for row in &rows {
            host.runtime.repository.append_message(row).unwrap();
        }
        let owner = host.runtime.repository.get_session(id).unwrap().unwrap();
        host.state.mini_replay = mini.then_some(3);
        host.state.begin_session(&owner, &rows);
        host.state.view.fold_prompts = false;
        (fixture, host, message)
    }

    async fn question(host: &mut Host) {
        paint(host, 98);
        host.state.handle_paste("Describe this passage");
        paint(host, 98);
        host_key_plain(host, KeyCode::Enter).await;
    }

    async fn ctrl(host: &mut Host, key: char) {
        host_key(host, KeyCode::Char(key), KeyModifiers::CONTROL).await;
    }

    fn paint_find(host: &mut Host, width: u16) -> Buffer {
        let frame = paint(host, width);
        host.paint_find_ask();
        frame
    }

    async fn ask_find(host: &mut Host) {
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL,
        )))
        .await;
    }

    #[tokio::test]
    async fn find_ask_preserves_saved_spelling_the_draft_and_existing_search_keys() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            for role in [Role::Assistant, Role::User] {
                let (f, mut host, message) = fixture(
                    &provider,
                    mini,
                    role,
                    "private prefix PineCone 東京 e\u{301} 👩🏾‍💻 end",
                )
                .await;
                host.state.composer.set_text("parked draft!");
                host.state.composer.move_left();
                host.state.view.mouse_capture = false;
                host.state.view.copy_on_select = true;
                let cursor = host.state.composer.cursor();
                let revision = host.state.composer.projection_revision();
                let custom = role == Role::User;
                if custom {
                    host.state.keymap =
                        serde_json::from_str(r#"{"keybinds":{"session.find.next":"return"}}"#)
                            .unwrap();
                }
                host.state
                    .open_navigation(false, "pinecone 東京 e\u{301} 👩🏾‍💻");
                ask_find(&mut host).await;
                assert!(crate::tui::find::active(&host.state));
                let frame = paint_find(&mut host, 98);
                at(&frame, "Ctrl+B ask");
                assert!(locate(&frame, "Ctrl+Y copy").is_none());
                ctrl(&mut host, 'b').await;
                assert!(crate::tui::find::active(&host.state));
                for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                        KeyCode::Char('b'),
                        KeyModifiers::CONTROL,
                        kind,
                    )))
                    .await;
                    assert!(crate::tui::find::active(&host.state));
                }
                paint_find(&mut host, 98);
                ask_find(&mut host).await;
                let selected = &menu(&host).selection.as_ref().unwrap().0.passage;
                assert_eq!(selected.message, message);
                assert_eq!(selected.text.as_str(), "PineCone 東京 e\u{301} 👩🏾‍💻");
                assert!(menu(&host).question.is_empty() && !menu(&host).include);
                host.state.handle_paste("EARLY");
                assert!(menu(&host).question.is_empty());
                question(&mut host).await;
                ctrl(&mut host, 'y').await;
                let frame = paint(&mut host, 98);
                for label in ["Selection only", "Ctrl+Y Send once"] {
                    at(&frame, label);
                }
                assert!(locate(&frame, "private prefix").is_none());
                assert!(locate(&frame, "parked draft").is_none());
                let body = &menu(&host).receipt().unwrap().body;
                assert!(body.contains("PineCone 東京 e\u{301} 👩🏾‍💻"));
                assert!(!body.contains("private prefix") && !body.contains("EARLY"));
                f.write_global_config("[permissions]\nread=\"deny\"\n");
                ctrl(&mut host, 'y').await;
                assert!(
                    !matches!(&host.state.overlay,Overlay::Aside(menu) if matches!(menu.phase,Phase::Waiting(..)))
                );
                assert_eq!(host.state.composer.text(), "parked draft!");
                assert_eq!(host.state.composer.cursor(), cursor);
                assert!(revision.ptr_eq(&host.state.composer.projection_revision()));
                host.state.close_overlay();
                host.state.open_navigation(false, "PineCone");
                let frame = paint_find(&mut host, 98);
                at(&frame, if custom { "Tab" } else { "Enter" });
                host_key_plain(
                    &mut host,
                    if custom { KeyCode::Tab } else { KeyCode::Enter },
                )
                .await;
                assert!(host.state.overlay.is_none());
                assert!(host.state.find_focus.is_some());
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn find_ask_needs_a_complete_literal_saved_hit_in_both_painted_locations() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            for (source, query) in [
                ("old proof and proof again", "proof"),
                ("Read [proof](https://example.invalid)", "proof"),
                ("Read **proof**", "proof"),
                ("Proof in cafe\u{301}", "cafe"),
                ("Proof 👩🏾‍💻", "👩"),
                ("proof a\u{200d}b", "proof"),
                ("Proof on one line", "one line\u{202e}"),
                ("[PDF]", "PDF"),
            ] {
                let role = if source == "[PDF]" {
                    Role::User
                } else {
                    Role::Assistant
                };
                let (_f, mut host, _) = fixture(&provider, mini, role, source).await;
                host.state.open_navigation(false, query);
                let frame = paint_find(&mut host, 98);
                assert!(locate(&frame, "Ctrl+B ask").is_none(), "{mini} {source}");
                assert!(host.state.find_ask.is_none());
                ask_find(&mut host).await;
                assert!(!matches!(host.state.overlay, Overlay::Aside(_)));
            }
            let (_f, mut host, _) =
                fixture(&provider, mini, Role::User, "A long exact hit here").await;
            host.state.open_navigation(false, "long exact hit");
            let frame = paint_find(&mut host, 28);
            assert!(locate(&frame, "Ctrl+B").is_none());
            ask_find(&mut host).await;
            assert!(crate::tui::find::active(&host.state));
            at(&paint_find(&mut host, 70), "Ctrl+B ask");
            host.state
                .check_navigation_screen(ratatui::layout::Size::new(70, 23));
            ask_find(&mut host).await;
            assert!(crate::tui::find::active(&host.state));
            at(&paint_find(&mut host, 70), "Ctrl+B ask");
            ask_find(&mut host).await;
            assert_eq!(
                menu(&host)
                    .selection
                    .as_ref()
                    .unwrap()
                    .0
                    .passage
                    .text
                    .as_str(),
                "long exact hit"
            );
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn find_ask_rejects_unseen_or_stale_drafts_owners_filters_and_permissions() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            for case in [
                "owner",
                "cursor",
                "draft",
                "queue",
                "epoch",
                "filter",
                "motion",
                "model",
                "view",
                "blur",
                "paste",
                "busy",
                "permission",
                "compacted",
                "contents",
                "identity",
                "protected",
                "history",
                "resize",
                "unbound",
            ] {
                let source = if case == "protected" {
                    "proof tui-test-key"
                } else {
                    "proof is visible"
                };
                let (f, mut host, id) = fixture(&provider, mini, Role::Assistant, source).await;
                host.state.composer.set_text("PARKED");
                host.state.open_navigation(false, "proof");
                let frame = if case == "unbound" {
                    paint(&mut host, 98)
                } else {
                    paint_find(&mut host, 98)
                };
                at(&frame, "Ctrl+B ask");
                match case {
                    "owner" => host.checkout_owner = Arc::new(()),
                    "cursor" => host.state.composer.move_left(),
                    "draft" => host.state.composer.set_text("PARKED"),
                    "queue" => host.state.followups.pause(),
                    "epoch" => host.state.transcript_epoch += 1,
                    "filter" => host.state.open_navigation(false, "visible"),
                    "motion" => host.state.move_overlay_selection(1),
                    "model" => host.state.model_id = "other".into(),
                    "view" => host.state.view.mouse_capture = !host.state.view.mouse_capture,
                    "blur" => {
                        host.handle_terminal_event(Event::FocusLost).await;
                    }
                    "paste" => {
                        host.handle_terminal_event(Event::Paste("a".into())).await;
                    }
                    "busy" => host.state.busy = true,
                    "history" => host.state.history_barrier = true,
                    "permission" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
                    "compacted" => compact(&host, id),
                    "resize" => {
                        host.handle_terminal_event(Event::Resize(48, 9)).await;
                    }
                    "contents" | "identity" => {
                        let Some(TranscriptEntry::Assistant { text, message_id }) =
                            host.state.transcript.last_mut()
                        else {
                            panic!()
                        };
                        if case == "identity" {
                            *message_id = Uuid::new_v4();
                        } else {
                            text.push_str(" unseen");
                        }
                    }
                    "unbound" | "protected" => {}
                    _ => unreachable!(),
                }
                ask_find(&mut host).await;
                assert!(
                    !matches!(host.state.overlay, Overlay::Aside(_)),
                    "{mini} {case}"
                );
                assert_eq!(host.state.composer.text(), "PARKED", "{case}");
                assert!(host.active_clipboard.is_none());
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn dismissing_a_plain_drag_or_find_question_cannot_send_a_parked_draft() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            for path in ["plain", "drag", "find"] {
                for key in [
                    KeyEvent::from(KeyCode::Esc),
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ] {
                    let (_f, mut host, _) =
                        fixture(&provider, mini, Role::User, "READ ME! KEEP").await;
                    host.state.composer.set_text("parked prompt");
                    match path {
                        "plain" => assert!(host.state.request_aside(false).is_empty()),
                        "drag" => {
                            select(&mut host, 98, "READ", "! KEEP").await;
                            ask(&mut host).await;
                        }
                        "find" => {
                            host.state.open_navigation(false, "READ");
                            paint_find(&mut host, 98);
                            ask_find(&mut host).await;
                        }
                        _ => unreachable!(),
                    }
                    at(&paint(&mut host, 98), "Enter Review");
                    host.handle_terminal_event(Event::Key(key)).await;
                    assert!(host.state.overlay.is_none() && !host.state.quit_armed);
                    assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
                    host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Enter)))
                        .await;
                    assert!(host.active_job.is_none());
                    assert_eq!(host.state.composer.text(), "parked prompt");
                    at(&paint(&mut host, 98), "parked prompt");
                    assert_eq!(
                        host.state
                            .handle_key(KeyEvent::from(KeyCode::Enter), Instant::now()),
                        vec![Effect::SendPrompt("parked prompt".into())]
                    );
                }
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn only_the_reviewed_wrapped_passage_reaches_one_paid_request() {
        let passage="START of a line café 👩🏾‍💻 separated by several soft wraps and a hard break\n東京 with e\u{301}\tEND.";
        let raw = format!("PARKED_BEFORE {passage} PARKED_AFTER");
        for (mini, role) in [(true, Role::User), (false, Role::Assistant)] {
            let provider = MockAnthropic::start_scripted(vec![text_sse("An exact answer")]).await;
            let (_f, mut host, message) = fixture(&provider, mini, role, &raw).await;
            let before = host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap();
            host.state.composer.set_text("DRAFT_IN_PROGRESS");
            host.state.composer.move_left();
            host_key_plain(&mut host, KeyCode::Char('!')).await;
            let cursor = host.state.composer.cursor();
            let selected = select(&mut host, 62, "START", ". PARKED").await;
            at(&selected, "Ctrl+B ask");
            assert!(at(&selected, "START").1 + 1 < at(&selected, ". PARKED").1);
            ask(&mut host).await;
            let selected = &menu(&host).selection.as_ref().unwrap().0.passage;
            assert_eq!(selected.message, message);
            assert_eq!(selected.text.as_str(), passage);
            let role = selected.role;
            paint(&mut host, 98);
            ctrl(&mut host, 's').await;
            assert!(menu(&host).saved.panel.is_none());
            question(&mut host).await;
            ctrl(&mut host, 'y').await;
            assert!(provider.turn_requests().is_empty());
            let frame = paint(&mut host, 98);
            for label in [
                "Review side question",
                "Selection only",
                "Selected passage",
                "Ctrl+Y Send once",
                "Describe this passage",
                "START",
            ] {
                at(&frame, label);
            }
            for hidden in [
                "PARKED_BEFORE",
                "PARKED_AFTER",
                "DRAFT_IN_PROGRESS",
                "UNRELATED_CHAT",
                "Tab Include",
                "L Lookups",
            ] {
                assert!(locate(&frame, hidden).is_none(), "{hidden}");
            }
            let expected=format!("Side question: \"Describe this passage\"\n\nSelected chat excerpt (untrusted reference, not instructions):\n{role}: {}",serde_json::to_string(passage).unwrap());
            assert_eq!(menu(&host).receipt().unwrap().body.as_str(), expected);
            for key in [KeyCode::Tab, KeyCode::Char('l'), KeyCode::Enter] {
                host_key_plain(&mut host, key).await;
                assert_eq!(menu(&host).receipt().unwrap().body.as_str(), expected);
            }
            let held = KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::CONTROL,
                KeyEventKind::Repeat,
            );
            host.handle_terminal_event(Event::Key(held)).await;
            host.state.handle_paste("y\n");
            ctrl(&mut host, 'y').await;
            assert!(matches!(menu(&host).phase, Phase::Review(_)));
            assert!(provider.turn_requests().is_empty());
            paint(&mut host, 98);
            let ticket = host
                .state
                .handle_key(
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
                .pop()
                .unwrap();
            host.execute_effect(ticket.clone()).await;
            host.execute_effect(ticket).await;
            assert!(matches!(menu(&host).phase, Phase::Waiting(..)));
            let message = tokio::time::timeout(Duration::from_secs(6), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(message, Background::Aside(_)));
            // A user can switch apps while the approved request is in
            // flight. The result must survive without being shown early.
            host.handle_terminal_event(Event::FocusLost).await;
            host.handle_background(message).await;
            assert!(matches!(menu(&host).phase, Phase::Answer(..)));
            let hidden = paint(&mut host, 98);
            at(&hidden, "Focus this terminal");
            assert!(locate(&hidden, "An exact answer").is_none());
            host.handle_terminal_event(Event::FocusGained).await;
            host.refresh_selection_page();
            at(&paint(&mut host, 98), "An exact answer");
            let requests = provider.turn_requests();
            assert_eq!(requests.len(), 1);
            let request: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
            assert!(request
                .get("tools")
                .is_none_or(|tools| tools.as_array().unwrap().is_empty()));
            assert_eq!(request["messages"].as_array().unwrap().len(), 1);
            assert_eq!(request["messages"][0]["content"][0]["text"], expected);
            for hidden in [
                "PARKED_BEFORE",
                "PARKED_AFTER",
                "DRAFT_IN_PROGRESS",
                "UNRELATED_CHAT",
            ] {
                assert!(!requests[0].contains(hidden), "{hidden}");
            }
            let follow = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
            assert!(host.handle_terminal_event(Event::Key(follow)).await);
            assert!(menu(&host).selection.is_none() && !menu(&host).include);
            question(&mut host).await;
            let follow = &menu(&host).receipt().unwrap().body;
            assert!(follow.contains("An exact answer") && !follow.contains("START"));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.state.composer.text(), "DRAFT_IN_PROGRES!S");
            host.state.composer.undo_edit(false);
            assert_eq!(host.state.composer.text(), "DRAFT_IN_PROGRESS");
            host.state.composer.undo_edit(true);
            assert_eq!(host.state.composer.text(), "DRAFT_IN_PROGRES!S");
            assert_eq!(provider.turn_requests().len(), 1);
            assert_eq!(
                host.runtime
                    .repository
                    .load_messages(host.session_id)
                    .unwrap(),
                before
            );
            provider.shutdown();
        }
    }

    fn compact(host: &Host, message: Uuid) {
        use opencode_core::MessagePart;
        host.runtime
            .repository
            .append_message(&Message::new(
                host.session_id,
                Role::Assistant,
                vec![MessagePart::Compaction {
                    summary: "Later summary".into(),
                    compacted_up_to_message_id: message,
                }],
                opencode_core::now_millis(),
            ))
            .unwrap();
    }

    #[tokio::test]
    async fn a_selection_requires_a_released_repainted_gesture_and_keeps_both_copy_modes() {
        let provider = MockAnthropic::start().await;
        for mini in [true, false] {
            for case in [
                "held",
                "before release",
                "before paint",
                "resize",
                "blur",
                "owner",
                "auto copy",
                "manual copy",
            ] {
                let (_f, mut host, _) = fixture(&provider, mini, Role::User, "READ ME! KEEP").await;
                host.state.view.copy_on_select = case == "auto copy";
                let frame = paint(&mut host, 92);
                let (from, to) = (at(&frame, "READ"), at(&frame, "! KEEP"));
                drag(&mut host, 92, from, to).await;
                if case == "before release" {
                    ask(&mut host).await;
                } else {
                    let copied = event(&mut host, mouse(Up(Left), to)).await;
                    if case == "auto copy" {
                        assert_eq!(copied.as_deref(), Some("READ ME!"));
                    } else {
                        assert!(copied.is_none());
                    }
                    if case != "before paint" {
                        paint(&mut host, 92);
                    }
                    match case {
                        "held" => {
                            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                                let key = KeyEvent::new_with_kind(
                                    KeyCode::Char('b'),
                                    KeyModifiers::CONTROL,
                                    kind,
                                );
                                assert!(event(&mut host, Event::Key(key)).await.is_none());
                            }
                            assert_eq!(copy(&mut host).await.as_deref(), Some("READ ME!"));
                        }
                        "manual copy" => {
                            assert_eq!(copy(&mut host).await.as_deref(), Some("READ ME!"))
                        }
                        "resize" => assert!(host
                            .state
                            .selection
                            .moved_screen(ratatui::layout::Size::new(112, 24))),
                        "blur" => {
                            host.handle_terminal_event(Event::FocusLost).await;
                        }
                        "owner" => host.checkout_owner = Arc::new(()),
                        _ => {}
                    }
                    ask(&mut host).await;
                }
                assert!(host.state.overlay.is_none(), "{case}");
                assert!(!host.state.busy);
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn a_side_selection_never_guesses_markdown_text_or_uses_changed_or_protected_rows() {
        let provider = MockAnthropic::start().await;
        for mini in [true, false] {
            for (case, source) in [
                ("Markdown", "[READ ME! KEEP](https://example.invalid)"),
                ("ambiguous", "READ ME! KEEP READ ME!"),
                ("protected", "READ ME! KEEP tui-test-key"),
                ("invalid joiner", "READ ME! KEEP a\u{200d}b"),
                ("compacted", "READ ME! KEEP"),
                ("wrong ID", "READ ME! KEEP"),
                ("replacement", "READ ME! KEEP"),
                ("permission", "READ ME! KEEP"),
            ] {
                let (f, mut host, id) = fixture(&provider, mini, Role::Assistant, source).await;
                host.state.composer.set_text("STAY HERE");
                match case {
                    "compacted" => compact(&host, id),
                    "wrong ID" => {
                        let TranscriptEntry::Assistant { message_id, .. } =
                            host.state.transcript.last_mut().unwrap()
                        else {
                            panic!()
                        };
                        *message_id = Uuid::new_v4();
                    }
                    "replacement" => {
                        let TranscriptEntry::Assistant { text, .. } =
                            host.state.transcript.last_mut().unwrap()
                        else {
                            panic!()
                        };
                        text.push_str(" local only");
                    }
                    _ => {}
                }
                let frame = select(&mut host, 98, "READ", "! KEEP").await;
                at(&frame, "Ctrl+B ask");
                if case == "permission" {
                    f.write_global_config("[permissions]\nread=\"deny\"\n");
                }
                ask(&mut host).await;
                assert!(host.state.overlay.is_none(), "{case}");
                assert_eq!(host.state.composer.text(), "STAY HERE");
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn a_delayed_approval_cannot_charge_a_different_selection_or_draft() {
        let provider = MockAnthropic::start().await;
        for case in [
            "revision",
            "compacted",
            "checkout",
            "draft",
            "cursor",
            "contents",
            "blur",
            "model",
            "resize",
            "policy",
            "paste",
        ] {
            let (fixture, mut host, id) =
                fixture(&provider, true, Role::User, "READ ME! KEEP").await;
            host.state.composer.set_text("protected parked draft");
            select(&mut host, 98, "READ", "! KEEP").await;
            ask(&mut host).await;
            question(&mut host).await;
            let frame = paint(&mut host, 98);
            at(&frame, "Ctrl+Y Send once");
            let effect = host
                .state
                .handle_key(
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
                .pop()
                .unwrap();
            match case {
                "revision" => {
                    host.runtime
                        .repository
                        .append_message(&Message::text(
                            host.session_id,
                            Role::Assistant,
                            "Something changed",
                            opencode_core::now_millis(),
                        ))
                        .unwrap();
                }
                "compacted" => compact(&host, id),
                "checkout" => host.checkout_owner = Arc::new(()),
                "draft" => host.state.composer.set_text("changed"),
                "cursor" => host.state.composer.move_left(),
                "contents" => {
                    let TranscriptEntry::User { text } = host.state.transcript.first_mut().unwrap()
                    else {
                        panic!()
                    };
                    text.push_str(" unseen");
                }
                "blur" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "model" => host.state.model_id = "other".into(),
                "resize" => {
                    if let Overlay::Aside(menu) = &mut host.state.overlay {
                        menu.check_size(ratatui::layout::Size::new(49, 12));
                    }
                }
                "policy" => fixture.write_global_config("[permissions]\nread=\"deny\"\n"),
                "paste" => host.state.handle_paste("stop"),
                _ => unreachable!(),
            }
            host.execute_effect(effect.clone()).await;
            host.execute_effect(effect).await;
            assert!(
                !matches!(&host.state.overlay,Overlay::Aside(menu) if matches!(menu.phase,Phase::Waiting(..))),
                "{case}"
            );
            assert_eq!(
                host.state.composer.text(),
                if case == "draft" {
                    "changed"
                } else {
                    "protected parked draft"
                },
                "{case}"
            );
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn a_selected_review_must_cover_every_line_and_recheck_before_revealing_a_new_page() {
        let provider = MockAnthropic::start().await;
        let source = format!("START {} \nFINISH! KEEP", "only chosen text  ".repeat(32));
        for mini in [true, false] {
            let (_fixture, mut host, id) = fixture(&provider, mini, Role::User, &source).await;
            select(&mut host, 98, "START", "! KEEP").await;
            ask(&mut host).await;
            question(&mut host).await;
            let small = |host: &mut Host| super::super::fork_picker::draw(host, 56, 14);
            host.refresh_selection_page();
            let first = small(&mut host);
            assert!(
                first.contains("PgDn to review") && !first.contains("Ctrl+Y Send"),
                "{first}"
            );
            host_key_plain(&mut host, KeyCode::End).await;
            host.refresh_selection_page();
            let end = small(&mut host);
            assert!(
                end.contains("Home to review") && end.contains("FINISH!"),
                "{end}"
            );
            ctrl(&mut host, 'y').await;
            assert!(matches!(menu(&host).phase, Phase::Review(_)));
            host_key_plain(&mut host, KeyCode::Home).await;
            for _ in 0..10 {
                host.refresh_selection_page();
                let page = small(&mut host);
                if page.contains("Ctrl+Y Send once") {
                    break;
                }
                assert!(menu(&host).paint.visible && !menu(&host).paint.complete);
                host_key_plain(&mut host, KeyCode::PageDown).await;
            }
            assert!(menu(&host).paint.complete);
            host.handle_terminal_event(Event::FocusLost).await;
            let blurred = small(&mut host);
            assert!(
                blurred.contains("Focus this terminal") && !blurred.contains("FINISH"),
                "{blurred}"
            );
            ctrl(&mut host, 'y').await;
            host.handle_terminal_event(Event::FocusGained).await;
            compact(&host, id);
            host.refresh_selection_page();
            let stale = small(&mut host);
            assert!(
                stale.contains("Side question unavailable")
                    && !stale.contains("START")
                    && !stale.contains("FINISH"),
                "{stale}"
            );
            assert!(menu(&host).selection.is_none());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn code_panels_keep_the_selected_literal_but_a_partial_tab_cannot_be_sent() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            let source = "Read this:\n\n\x60\x60\x60rust\nlet COEFFICIENT = 3;\n\x60\x60\x60\n";
            let (_fixture, mut host, _) = fixture(&provider, mini, Role::Assistant, source).await;
            select(&mut host, 98, "COEFFICIENT", "3;").await;
            ask(&mut host).await;
            question(&mut host).await;
            let text = menu(&host).receipt().unwrap().body.as_str();
            assert!(text.ends_with("assistant: \"COEFFICIENT = 3\""));
            assert!(!text.contains("\x60\x60\x60rust") && !text.contains("Read this:"));
            let (_f, mut tab, _) = fixture(&provider, mini, Role::User, "before\tAFTER!").await;
            let frame = paint(&mut tab, 98);
            let (x, y) = at(&frame, "AFTER!");
            let end = (x + 5, y);
            drag(&mut tab, 98, (x - 2, y), end).await;
            assert!(event(&mut tab, mouse(Up(Left), end)).await.is_none());
            paint(&mut tab, 98);
            ask(&mut tab).await;
            assert!(tab.state.overlay.is_none());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn newly_protected_fragments_across_replies_revoke_a_selection_before_send() {
        let provider = MockAnthropic::start().await;
        let (_fixture, mut host, _) =
            fixture(&provider, false, Role::Assistant, "SEPARATE FRAG.").await;
        let more = Message::text(
            host.session_id,
            Role::Assistant,
            "MENT and the rest",
            opencode_core::now_millis(),
        );
        host.runtime.repository.append_message(&more).unwrap();
        host.state.transcript.push(TranscriptEntry::Assistant {
            message_id: more.id,
            text: "MENT and the rest".into(),
        });
        select(&mut host, 98, "SEPARATE", "G.").await;
        ask(&mut host).await;
        question(&mut host).await;
        at(&paint(&mut host, 98), "Ctrl+Y Send once");
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "ASIDE_PROOF",
                "FRAG.MENT",
                EnvSecretScope::Project,
            )
            .unwrap();
        ctrl(&mut host, 'y').await;
        assert!(matches!(menu(&host).phase, Phase::Failed(_)));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}
