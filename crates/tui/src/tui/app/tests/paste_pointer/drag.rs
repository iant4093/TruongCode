use super::*;

const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);

#[tokio::test]
async fn composer_drag_replaces_only_the_last_drag_after_a_lost_release() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        assert!(!host.state.view.copy_on_select);
        let text = "ø copy this text now";
        host_type(&mut host, text).await;
        let (x, y) = cell(&frame(&mut host, 80), "ø");
        let at = |offset| (x + offset, y);
        for (kind, offset) in [(DOWN, 2), (DRAG, 5), (DOWN, 12), (DRAG, 15)] {
            host.handle_terminal_event(event(kind, at(offset))).await;
            frame(&mut host, 80);
            assert_eq!(host.state.composer.selection(), None);
            assert_eq!(host.state.composer.text(), text);
        }
        host.handle_terminal_event(event(UP, at(15))).await;
        assert_eq!(host.state.composer.selection(), Some(12..16));
        host_type(&mut host, "Z").await;
        assert_eq!(host.state.composer.text(), "ø copy this Z now");
        host_key(&mut host, KeyCode::Char('-'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), text);
        assert_eq!(host.state.composer.selection(), Some(12..16));
        assert!(!host.state.busy);
    }
}

#[tokio::test]
async fn composer_drag_refuses_an_elided_grapheme_or_unpainted_row() {
    use crate::tui::app::composer_pointer::Grid;
    use ratatui::{backend::TestBackend, Terminal};
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    let mut terminal = Terminal::new(TestBackend::new(1, 3)).unwrap();
    host.state.composer_width = 1;
    terminal
        .draw(|frame| {
            let area = frame.area();
            let rows = [0..1, 1..2, 2..3];
            let buffer = frame.buffer_mut();
            buffer[(0, 0)].set_symbol("a");
            buffer[(0, 1)].set_symbol("…");
            buffer[(0, 2)].set_symbol("b");
            host.state.composer.set_text("a…b");
            assert!(Grid::painted(frame, &host.state, area, rows.iter()).is_some());
            host.state.composer.set_text("a界b");
            assert!(Grid::painted(frame, &host.state, area, rows.iter()).is_none());
            host.state.composer.set_text("a…b");
            let clipped = ratatui::layout::Rect::new(0, 0, 1, 2);
            assert!(Grid::painted(frame, &host.state, clipped, rows.iter()).is_none());
        })
        .unwrap();
}

#[tokio::test]
async fn composer_drag_surviving_release_cannot_answer_a_new_permission_review() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    let body = "øcopy∂ farther";
    assert!(!host.state.view.copy_on_select);
    host.state.composer.insert_str(body);
    let picture = frame(&mut host, 80);
    let start = cell(&picture, "ø");
    let end = cell(&picture, "∂");
    host.handle_terminal_event(event(DOWN, start)).await;
    host.handle_terminal_event(event(DRAG, end)).await;
    frame(&mut host, 80);
    assert!(host.state.has_drag_highlight());
    let id = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id,
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "file".into(),
        description: None,
    });
    assert!(host.state.composer_pointer.is_none());
    frame(&mut host, 80);
    host.handle_terminal_event(event(UP, end)).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .is_some_and(|p| p.request.id == id && p.answered.is_none()));
    assert_eq!(host.state.composer.text(), body);
    assert_eq!(host.state.composer.selection(), None);
}

#[tokio::test]
async fn composer_drag_rejects_changed_origin_owner_projection_focus_and_unpainted_releases() {
    use opencode_core::{PermissionAction, PermissionRequest};
    for case in [
        "different end",
        "modifier",
        "moved",
        "no paint",
        "only click",
        "outside",
        "setting",
        "redraw",
        "resize",
        "mini",
        "focus",
        "owner",
        "workspace",
        "agent",
        "archived",
        "job",
        "epoch",
        "new text",
        "undo",
        "cursor",
        "blocked",
        "hidden",
        "busy",
        "permission",
        "sensitive",
        "late key",
    ] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&f).await;
        host.state.view.copy_on_select = case != "setting";
        let body = if case == "sensitive" {
            "øcopy∂ token"
        } else {
            "øcopy∂ farther"
        };
        host.state.composer.insert_str(body);
        let picture = frame(&mut host, 80);
        let a = cell(&picture, "ø");
        let b = cell(&picture, "∂");
        assert!(host.state.composer_pointer.is_some());
        assert_eq!(gesture(&mut host, event(DOWN, a), false).await, None);
        if case != "only click" {
            assert_eq!(gesture(&mut host, event(DRAG, b), false).await, None);
            if case != "no paint" {
                frame(&mut host, 80);
                assert!(host.state.has_drag_highlight(), "{case}");
            }
        }
        let mut release = event(UP, b);
        match case {
            "different end" | "only click" => release = event(UP, a),
            "modifier" => {
                if let Event::Mouse(m) = &mut release {
                    m.modifiers = KeyModifiers::SHIFT;
                }
            }
            "moved" => {
                host.handle_terminal_event(event(MouseEventKind::Moved, b))
                    .await;
            }
            "outside" => {
                assert_eq!(gesture(&mut host, event(DRAG, (0, 0)), false).await, None);
            }
            "setting" => host.state.view.copy_on_select = true,
            "redraw" => {
                frame(&mut host, 79);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(110, 27)).await;
            }
            "mini" => host.state.mini_replay = Some(9),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "owner" => host.checkout_owner = Arc::new(()),
            "workspace" => host.state.workspace_root.push("changed"),
            "agent" => host.state.active_agent = Some("other".into()),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "job" => host.job_seq += 1,
            "epoch" => host.state.transcript_epoch += 1,
            "new text" => host.state.composer.set_text(body),
            "undo" => {
                host.state.composer.undo_edit(false);
                host.state.composer.undo_edit(true);
                assert_eq!(host.state.composer.text(), body);
            }
            "cursor" => host.state.composer.move_left(),
            "blocked" => host.state.clipboard_barrier = true,
            "hidden" => host.state.overlay = Overlay::Help,
            "busy" => host.state.busy = true,
            "permission" => {
                host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                });
                assert!(host.state.composer_pointer.is_none());
                assert!(host
                    .state
                    .pending_permission
                    .as_ref()
                    .is_some_and(|p| p.answered.is_none()));
            }
            "late key" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_KEY",
                        "farther",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "sensitive" | "no paint" => {}
            _ => unreachable!(),
        }
        let mark = host.state.transcript.len();
        assert_eq!(gesture(&mut host, release, false).await, None, "{case}");
        assert_eq!(host.state.composer.text(), body, "{case}");
        assert_eq!(host.state.composer.selection(), None, "{case}");
        assert_eq!(host.state.transcript.len(), mark, "{case}");
    }
}

async fn gesture(host: &mut Host, input: Event, fail: bool) -> Option<String> {
    let Event::Mouse(mouse) = input else {
        panic!("mouse input")
    };
    let receipt = host.state.composer_pointer.take()?;
    let mut text = None;
    host.composer_drag(receipt, mouse, async |payload| {
        assert!(text.replace(payload.to_owned()).is_none());
        if fail {
            Err(std::io::Error::other("hidden sink detail"))
        } else {
            Ok("Copied selection.")
        }
    })
    .await;
    text
}

#[tokio::test]
async fn composer_drag_highlights_and_copies_whole_graphemes_only_with_the_setting_enabled() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    for (auto, fail) in [(false, false), (true, false), (true, true)] {
        let mut host = test_host(&f).await;
        host.state.view.copy_on_select = auto;
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        let input = "øC界a\u{301}\nよH∂!";
        host.state.composer.set_text(input);
        let picture = frame(&mut host, 80);
        let anchor = cell(&picture, "∂");
        let (x, y) = cell(&picture, "界");
        let head = (x + 1, y);
        let mark = host.state.transcript.len();
        assert_eq!(gesture(&mut host, event(DOWN, anchor), false).await, None);
        assert_eq!(gesture(&mut host, event(DRAG, head), false).await, None);
        assert_eq!(host.state.awaiting_drag_highlight(), auto);
        let picture = frame(&mut host, 80);
        let selected = crate::tui::theme::Theme::default().selection_bg;
        for symbol in ["界", "a\u{301}", "よ", "∂"] {
            assert_eq!(picture[cell(&picture, symbol)].bg, selected, "{symbol}");
        }
        assert_ne!(picture[(x - 1, y)].bg, selected);
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Never);
        let mono = frame(&mut host, 80);
        for symbol in ["界", "a\u{301}", "よ", "∂"] {
            assert!(mono[cell(&mono, symbol)]
                .modifier
                .contains(ratatui::style::Modifier::REVERSED));
        }
        assert!(!mono[(x - 1, y)]
            .modifier
            .contains(ratatui::style::Modifier::REVERSED));
        assert!(!host.state.awaiting_drag_highlight());
        assert!(host.state.has_drag_highlight());
        assert_eq!(
            gesture(&mut host, event(UP, head), fail).await,
            auto.then(|| "界a\u{301}\nよH∂".to_owned())
        );
        assert_eq!(host.state.composer.selection(), Some(2..9));
        assert_eq!(host.state.composer.cursor(), 2);
        assert_eq!(host.state.composer.text(), input);
        assert_eq!(host.state.transcript.len(), mark + usize::from(auto));
        if auto {
            let expected = if fail {
                "Clipboard unavailable."
            } else {
                "Copied selection."
            };
            assert!(
                matches!(&host.state.transcript[mark],TranscriptEntry::Notice{text,..} if text==expected)
            );
        }
        assert_eq!(gesture(&mut host, event(UP, head), false).await, None);
        host_type(&mut host, "K").await;
        assert_eq!(host.state.composer.text(), "øCK!");
    }
}

#[tokio::test]
async fn composer_drag_keeps_soft_wrapping_out_of_the_selected_text() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    host.state.view.copy_on_select = true;
    host.state
        .composer
        .set_text(&format!("{}øabcd∂", "x".repeat(53)));
    let picture = frame(&mut host, 58);
    let anchor = cell(&picture, "ø");
    let head = cell(&picture, "∂");
    assert_eq!(anchor.1 + 1, head.1);
    assert_eq!(gesture(&mut host, event(DOWN, anchor), false).await, None);
    assert_eq!(gesture(&mut host, event(DRAG, head), false).await, None);
    frame(&mut host, 58);
    assert_eq!(
        gesture(&mut host, event(UP, head), false).await.as_deref(),
        Some("øabcd∂")
    );
    assert_eq!(host.state.composer.selection(), Some(53..59));
    assert_eq!(host.state.composer.cursor(), 59);
}

#[tokio::test]
async fn composer_drag_never_arms_private_generated_folded_or_command_input() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    for case in [
        "shell", "command", "external", "private", "recall", "paste", "fold", "file", "selected",
        "control", "oversize", "busy",
    ] {
        let mut host = test_host(&f).await;
        host.state.view.copy_on_select = true;
        let prompt = "ordinary draft";
        let c = &mut host.state.composer;
        match case {
            "shell" => c.set_text("  !echo x"),
            "command" => c.set_text(" /copy dir"),
            "external" => c.set_external_prompt(prompt),
            "private" => {
                c.start_shell_edit();
                c.insert_str(prompt);
            }
            "recall" => {
                c.record_prompt(prompt);
                assert!(c.history_prev());
            }
            "paste" => c.insert_paste(prompt),
            "fold" => c.insert_paste(BODY),
            "file" => {
                c.insert_str(prompt);
                c.note_file(0, "ordinary", false);
            }
            "selected" => {
                c.insert_str(prompt);
                c.select_all();
            }
            "control" => c.set_text("visible\tname"),
            "oversize" => c.set_text(&"x".repeat(crate::tui::clipboard::MAX_BYTES + 1)),
            "busy" => {
                c.insert_str(prompt);
                host.state.busy = true;
            }
            _ => unreachable!(),
        }
        frame(&mut host, 80);
        assert!(host.state.composer_pointer.is_none(), "{case}");
    }
}
