use super::slash_pointer::{click, event, key, paint, DOWN, UP};
use super::*;
use crossterm::event::{KeyEventKind, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;

fn frame(host: &mut Host, width: u16) -> Buffer {
    let screen = paint(host, width, 30);
    host.paint_paste_labels(screen.area.as_size());
    screen
}

fn shown(host: &Host) -> String {
    host.state
        .editor_layout(host.state.composer_width)
        .preview
        .chars
        .iter()
        .collect()
}

async fn staged(fixture: &TuiFixture, mini: bool) -> Host {
    let mut host = test_host(fixture).await;
    host.state.mini_replay = mini.then_some(8);
    for name in ["first.pdf", "second.pdf"] {
        fixture.write_workspace_file(name, "%PDF-1.7\nsynthetic\n%%EOF");
        submit_draft(&mut host, &format!("/attach {name}")).await;
        std::fs::remove_file(fixture.workspace.join(name)).unwrap();
    }
    type_into(&mut host.state, "界e\u{301}");
    frame(&mut host, 100);
    assert_eq!(shown(&host), "[PDF 1][PDF 2]界e\u{301}");
    host
}

#[tokio::test]
async fn adjacent_document_labels_are_one_arrow_each_and_edits_keep_their_side() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        key(&mut host, KeyCode::Home).await;
        key(&mut host, KeyCode::Right).await;
        type_into(&mut host.state, "ab");
        assert_eq!(shown(&host), "[PDF 1]ab[PDF 2]界e\u{301}");
        assert_eq!(host.state.composer.text(), "ab界e\u{301}");
        host.state.composer.undo_edit(false);
        assert_eq!(shown(&host), "[PDF 1][PDF 2]界e\u{301}");
        host.state.composer.undo_edit(true);
        assert_eq!(shown(&host), "[PDF 1]ab[PDF 2]界e\u{301}");
        key(&mut host, KeyCode::Right).await;
        key(&mut host, KeyCode::Left).await;
        key(&mut host, KeyCode::Backspace).await;
        key(&mut host, KeyCode::Backspace).await;
        assert_eq!(shown(&host), "[PDF 1][PDF 2]界e\u{301}");
        type_into(&mut host.state, "X");
        assert_eq!(shown(&host), "[PDF 1]X[PDF 2]界e\u{301}");
        key(&mut host, KeyCode::End).await;
        key(&mut host, KeyCode::Left).await;
        key(&mut host, KeyCode::Left).await;
        key(&mut host, KeyCode::Left).await;
        type_into(&mut host.state, "Y");
        assert_eq!(shown(&host), "[PDF 1]XY[PDF 2]界e\u{301}");
        assert_eq!(host.state.pending_files.iter().len(), 2);
    }
}

fn label(screen: &Buffer, name: &str) -> (u16, u16) {
    for y in 0..screen.area.height {
        for x in 0..screen.area.width - name.len() as u16 {
            if name
                .bytes()
                .enumerate()
                .all(|(i, ch)| screen[(x + i as u16, y)].symbol().as_bytes() == [ch])
            {
                return (x, y);
            }
        }
    }
    panic!("No visible {name}")
}

#[tokio::test]
async fn wheel_and_wrapped_arrows_land_on_whole_attachment_boundaries() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        host.state.view.mouse_capture = true;
        key(&mut host, KeyCode::Home).await;
        type_into(&mut host.state, "top");
        key(&mut host, KeyCode::End).await;
        host.state.composer.insert_str("\n12345678");
        let p = label(&frame(&mut host, 100), "[PDF 1]");
        host.handle_terminal_event(event(MouseEventKind::ScrollUp, p))
            .await;
        assert_eq!(host.state.composer.cursor(), 3);
        assert_eq!(host.state.composer.attachment_right(), 2);
        type_into(&mut host.state, "W");
        assert_eq!(shown(&host), "topW[PDF 1][PDF 2]界e\u{301}\n12345678");
        // Put the second label on a new visual row, keeping source offsets.
        host.state.composer_width = 13;
        key(&mut host, KeyCode::Right).await;
        let layout = host.state.editor_layout(13);
        assert_eq!((layout.row, layout.column), (1, 0));
        key(&mut host, KeyCode::Right).await;
        key(&mut host, KeyCode::Up).await;
        type_into(&mut host.state, "U");
        assert_eq!(
            host.state
                .editor_layout(13)
                .preview
                .chars
                .iter()
                .collect::<String>(),
            "topWU[PDF 1][PDF 2]界e\u{301}\n12345678"
        );
    }
}

#[tokio::test]
async fn replaced_batch_and_archived_owner_keep_the_draft_and_all_files() {
    for after_review in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, false).await;
        key(&mut host, KeyCode::Home).await;
        frame(&mut host, 100);
        if after_review {
            key(&mut host, KeyCode::Delete).await;
            label(&frame(&mut host, 100), "Del again to detach");
        }
        // Rebuild a distinct batch, even with identical filenames and bytes.
        host.state.pending_files = Default::default();
        for name in ["first.pdf", "second.pdf"] {
            fixture.write_workspace_file(name, "%PDF-1.7\nsynthetic\n%%EOF");
            host.state
                .pending_files
                .append(&fixture.workspace.join(name))
                .unwrap();
        }
        key(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert_eq!(host.state.composer.text(), "界e\u{301}");
        assert!(host.state.overlay.is_none());
    }
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = staged(&fixture, false).await;
    key(&mut host, KeyCode::Home).await;
    frame(&mut host, 100);
    key(&mut host, KeyCode::Delete).await;
    label(&frame(&mut host, 100), "Del again to detach");
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.pending_files.iter().len(), 2);
    assert_eq!(host.state.composer.text(), "界e\u{301}");
}

#[tokio::test]
async fn labels_snap_to_the_nearest_edge_and_selection_is_only_source_text() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        host.state.view.mouse_capture = true;
        let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
        assert!(host.attachment_pointer.is_some());
        click(&mut host, (x + 1, y)).await;
        assert_eq!(host.state.composer.cursor(), 0);
        type_into(&mut host.state, "ab");
        assert_eq!(shown(&host), "[PDF 1]ab[PDF 2]界e\u{301}");
        let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
        click(&mut host, (x + 5, y)).await;
        type_into(&mut host.state, "c");
        assert_eq!(shown(&host), "[PDF 1]ab[PDF 2]c界e\u{301}");
        let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
        host.handle_terminal_event(event(DOWN, (x - 2, y))).await;
        frame(&mut host, 100);
        let drag = MouseEventKind::Drag(MouseButton::Left);
        host.handle_terminal_event(event(drag, (x + 2, y))).await;
        frame(&mut host, 100);
        host.handle_terminal_event(event(UP, (x + 2, y))).await;
        assert_eq!(host.state.composer.selection(), Some(0..2));
        assert_eq!(shown(&host), "abc界e\u{301}");
        type_into(&mut host.state, "Z");
        assert_eq!(shown(&host), "[PDF 1]Z[PDF 2]c界e\u{301}");
        assert_eq!(host.state.pending_files.iter().len(), 2);
    }
}

#[tokio::test]
async fn deletion_requires_a_current_adjacent_label_and_a_second_visible_confirmation() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        host.state.view.mouse_capture = false;
        key(&mut host, KeyCode::Home).await;
        key(&mut host, KeyCode::Right).await;
        let original = host.state.composer.text();
        // Buffered or synthetic keys never redeem the unpainted target.
        key(&mut host, KeyCode::Delete).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), original);
        frame(&mut host, 100);
        let effect = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
        host.execute_effect(effect).await;
        assert!(host.state.overlay.is_none());
        frame(&mut host, 100);
        key(&mut host, KeyCode::Backspace).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Media(menu) if menu.removing() && menu.selected==0)
        );
        assert!(host.active_preview.is_none());
        key(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
        label(&frame(&mut host, 100), "Del again to detach");
        label(&frame(&mut host, 100), "Review staged attachment");
        key(&mut host, KeyCode::Esc).await;
        label(&frame(&mut host, 100), "PDF document");
        key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        frame(&mut host, 100);
        key(&mut host, KeyCode::Delete).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Media(menu) if menu.removing() && menu.selected==1)
        );
        label(&frame(&mut host, 100), "second.pdf");
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Delete,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
        key(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.pending_files.iter().len(), 1);
        key(&mut host, KeyCode::Esc).await;
        label(&frame(&mut host, 100), "1 first.pdf");
        assert_eq!(host.state.composer.text(), original);
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn stale_position_resize_owner_and_literal_file_label_cannot_open_review() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = staged(&fixture, false).await;
    host.state.view.mouse_capture = true;
    key(&mut host, KeyCode::Home).await;
    let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
    host.handle_terminal_event(event(DOWN, (x + 4, y))).await;
    host.state.composer.insert_char('A');
    host.state.composer.undo_edit(false);
    host.handle_terminal_event(event(UP, (x + 4, y))).await;
    assert_eq!(host.state.composer.attachment_right(), 2);
    frame(&mut host, 100);
    host.handle_terminal_event(Event::Resize(84, 26)).await;
    key(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none());
    frame(&mut host, 84);
    let original = host.checkout_owner.clone();
    host.checkout_owner = Arc::new(());
    key(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none());
    host.checkout_owner = original;
    frame(&mut host, 84);
    host.state.composer.insert_char('X');
    host.state.composer.undo_edit(false);
    key(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "界e\u{301}");
    host.state.composer.set_text("[PDF 2]");
    frame(&mut host, 84);
    assert!(host.attachment_pointer.is_none());
    key(&mut host, KeyCode::Backspace).await;
    assert_eq!(host.state.composer.text(), "[PDF 2");
    assert_eq!(host.state.pending_files.iter().len(), 2);
}

#[tokio::test]
async fn double_click_then_arrow_collapses_at_the_label_before_the_cjk_grapheme() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        host.state.view.mouse_capture = true;
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        for _ in 0..2 {
            let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
            click(&mut host, (x + 5, y)).await;
        }
        let screen = frame(&mut host, 100);
        let (x, y) = label(&screen, "[PDF 2]");
        assert_eq!(host.state.selected_attachment(), Some(1));
        assert!(host.state.composer.selection().is_none());
        let theme = crate::tui::theme::Theme::default();
        assert_eq!(screen[(x - 1, y)].bg, theme.surface_alt);
        assert!((x..x + 7).all(|col| screen[(col, y)].bg == theme.selection_bg));
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Never);
        let mono = frame(&mut host, 100);
        let reverse = ratatui::style::Modifier::REVERSED;
        assert!(!mono[(x - 1, y)].modifier.contains(reverse));
        assert!((x..x + 7).all(|col| mono[(col, y)].modifier.contains(reverse)));
        key(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.selected_attachment(), None);
        type_into(&mut host.state, "X");
        assert_eq!(shown(&host), "[PDF 1][PDF 2]X界e\u{301}");
        assert_eq!(host.state.composer.text(), "X界e\u{301}");
    }
}

async fn extend(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::SHIFT)))
        .await;
}

#[tokio::test]
async fn shift_selects_only_an_attachment_and_enter_dismisses_without_submit() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        key(&mut host, KeyCode::Home).await;
        extend(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.selected_attachment(), Some(0));
        assert!(host.state.composer.selection().is_none());
        key(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.composer.attachment_right(), 2);
        assert_eq!(host.state.selected_attachment(), None);
        extend(&mut host, KeyCode::Right).await;
        extend(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.selected_attachment(), Some(1));
        extend(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.selected_attachment(), None);
        extend(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.selected_attachment(), Some(0));
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.selected_attachment(), None);
        assert!(!host.quitting);
        assert!(host.state.picker_barrier);
        key(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        assert_eq!(shown(&host), "[PDF 1][PDF 2]界e\u{301}");
        frame(&mut host, 100);
        assert!(!host.state.picker_barrier);
        extend(&mut host, KeyCode::Right).await;
        frame(&mut host, 100);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.selected_attachment(), None);
        key(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        assert_eq!(shown(&host), "[PDF 1][PDF 2]界e\u{301}");
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        // Adjacent file 2 is to the right, but only file 1 is highlighted.
        key(&mut host, KeyCode::Home).await;
        extend(&mut host, KeyCode::Right).await;
        frame(&mut host, 100);
        key(&mut host, KeyCode::Delete).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Media(menu) if menu.removing() && menu.selected==0)
        );
        assert!(host.active_preview.is_none());
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert_eq!(host.state.composer.text(), "界e\u{301}");
    }
}

#[tokio::test]
async fn interrupted_pairs_and_returning_drags_are_never_double_clicks() {
    for interruption in 0..7 {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, interruption % 2 == 0).await;
        host.state.view.mouse_capture = true;
        let p = label(&frame(&mut host, 100), "[PDF 1]");
        if interruption == 0 {
            host.handle_terminal_event(event(DOWN, p)).await;
            let drag = MouseEventKind::Drag(MouseButton::Left);
            for pos in [(p.0 + 1, p.1), p] {
                frame(&mut host, 100);
                host.handle_terminal_event(event(drag, pos)).await;
            }
            host.handle_terminal_event(event(UP, p)).await;
        } else {
            click(&mut host, p).await;
        }
        match interruption {
            1 => host.checkout_owner = Arc::new(()),
            2 => {
                host.state.composer.insert_char('a');
                host.state.composer.undo_edit(false);
            }
            3 => {
                host.handle_terminal_event(Event::Resize(100, 30)).await;
            }
            4 => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            5 => key(&mut host, KeyCode::Home).await,
            _ => {}
        }
        let point = label(&frame(&mut host, 100), "[PDF 1]");
        click(&mut host, (point.0 + u16::from(interruption == 6), point.1)).await;
        assert_eq!(
            host.state.selected_attachment(),
            None,
            "scenario {interruption}"
        );
        assert_eq!(host.state.composer.text(), "界e\u{301}");
        assert_eq!(host.state.pending_files.iter().len(), 2);
    }
}

#[tokio::test]
async fn selected_label_cannot_be_redeemed_after_owner_or_session_refresh() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = staged(&fixture, false).await;
    key(&mut host, KeyCode::Home).await;
    extend(&mut host, KeyCode::Right).await;
    frame(&mut host, 100);
    assert_eq!(host.state.selected_attachment(), Some(0));
    host.checkout_owner = Arc::new(());
    key(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none());
    frame(&mut host, 100);
    host.state.transcript_epoch += 1;
    assert!(host.state.selected_attachment().is_none());
    key(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.pending_files.iter().len(), 2);
    assert_eq!(host.state.composer.text(), "界e\u{301}");
}

#[tokio::test]
async fn interruption_undo_and_source_selection_drop_transient_attachment_selection() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = staged(&fixture, false).await;
    for interruption in [Event::Resize(100, 30), Event::FocusLost] {
        key(&mut host, KeyCode::Home).await;
        extend(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.selected_attachment(), Some(0));
        host.handle_terminal_event(interruption).await;
        host.handle_terminal_event(Event::FocusGained).await;
        frame(&mut host, 100);
        assert_eq!(host.state.selected_attachment(), None);
    }
    key(&mut host, KeyCode::Home).await;
    extend(&mut host, KeyCode::Right).await;
    type_into(&mut host.state, "A");
    assert_eq!(shown(&host), "[PDF 1]A[PDF 2]界e\u{301}");
    host.state.composer.undo_edit(false);
    assert_eq!(host.state.selected_attachment(), None);
    key(&mut host, KeyCode::End).await;
    extend(&mut host, KeyCode::Left).await;
    extend(&mut host, KeyCode::Left).await;
    assert_eq!(host.state.composer.selection(), Some(0..3));
    assert_eq!(shown(&host), "界e\u{301}");
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Home).await;
    extend(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.selected_attachment(), Some(0));
    host.handle_terminal_event(Event::Paste("Q".to_owned()))
        .await;
    assert_eq!(host.state.selected_attachment(), None);
    assert_eq!(host.state.composer.text(), "Q界e\u{301}");
    assert_eq!(host.state.pending_files.iter().len(), 2);
}

#[tokio::test]
async fn remapped_attachment_controls_preserve_disabled_and_replaced_keys() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = staged(&fixture, false).await;
    host.state.keymap = serde_json::from_str(
        r#"{"input.move.right":"f7","input.delete":"f10","input.backspace":"none"}"#,
    )
    .unwrap();
    key(&mut host, KeyCode::Home).await;
    key(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.composer.attachment_right(), 2);
    key(&mut host, KeyCode::F(7)).await;
    assert_eq!(host.state.composer.attachment_right(), 1);
    for code in [KeyCode::Backspace, KeyCode::Delete] {
        frame(&mut host, 100);
        key(&mut host, code).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "界e\u{301}");
    }
    frame(&mut host, 100);
    key(&mut host, KeyCode::F(10)).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Media(menu) if menu.selected==1 && menu.removing())
    );
}

#[tokio::test]
async fn wide_emoji_pointer_targets_whole_graphemes_and_the_following_document() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = staged(&fixture, mini).await;
        host.state.view.wide_emoji = true;
        host.state.view.mouse_capture = true;
        let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
        click(&mut host, (x + 1, y)).await;
        type_into(&mut host.state, "👩‍💻");
        let screen = frame(&mut host, 100);
        assert_eq!(label(&screen, "[PDF 2]"), (x + 4, y));
        assert_eq!(screen[(x, y)].symbol(), "👩‍");
        assert_eq!(screen[(x + 2, y)].symbol(), "💻");
        assert!(host.attachment_pointer.is_some());
        click(&mut host, (x + 3, y)).await;
        type_into(&mut host.state, "Z");
        assert_eq!(shown(&host), "[PDF 1]👩‍💻Z[PDF 2]界e\u{301}");
        let (x, y) = label(&frame(&mut host, 100), "[PDF 2]");
        click(&mut host, (x + 5, y)).await;
        type_into(&mut host.state, "A");
        assert_eq!(shown(&host), "[PDF 1]👩‍💻Z[PDF 2]A界e\u{301}");
    }
}
