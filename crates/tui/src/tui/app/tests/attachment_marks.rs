//! Virtual labels belong to the verified staged batch. The underlying
//! composer, its undo history and the provider only see the original text.
use super::*;
use crate::cli::attachments::ClipboardImage;

fn shown(state: &AppState, width: usize) -> String {
    state.editor_layout(width).preview.chars.iter().collect()
}

async fn stage_image(host: &mut Host) {
    host.start_clipboard(host.session_id, false, |_| async {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        ClipboardImage::from_png(bytes.get_ref())
    });
    assert!(host.active_clipboard.is_some());
    let event = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, Background::Clipboard { .. }));
    host.handle_background(event).await;
}

#[tokio::test]
async fn attachment_marks_project_only_verified_positions_across_widths_and_edits() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(10);
        let id = host.session_id;
        fixture.write_workspace_file("notes.pdf", "%PDF-1.7\nsynthetic\n%%EOF");
        submit_draft(&mut host, "/attach notes.pdf").await;
        let blank = rendered_screen(&host.state);
        assert!(blank.contains("1 notes.pdf") && !blank.contains("[PDF 1]"));
        std::fs::remove_file(fixture.workspace.join("notes.pdf")).unwrap();
        let prefix = "界e\u{301} ";
        type_into(&mut host.state, prefix);
        assert_eq!(shown(&host.state, 40), format!("[PDF 1]{prefix}"));
        stage_image(&mut host).await;
        let display = format!("[PDF 1]{prefix}[Image 2]");
        let screen = rendered_screen(&host.state);
        assert_eq!(shown(&host.state, 40), display);
        // rendered_screen includes the blank continuation cell after 界.
        assert!(screen.contains("[PDF 1]界 e\u{301} [Image 2]"));
        assert!(!screen.contains("notes.pdf") && !screen.contains("clipboard.png"));
        assert_eq!(host.state.composer.text(), prefix);
        assert_eq!(host.state.composer.cursor(), prefix.chars().count());
        assert_eq!(shown(&host.state, 8), prefix);
        for width in 12..=40 {
            let layout = host.state.editor_layout(width);
            assert_eq!(shown(&host.state, width), display);
            for label in ["[PDF 1]", "[Image 2]"] {
                assert!(
                    layout
                        .rows
                        .iter()
                        .any(|row| layout.preview.chars[row.clone()]
                            .iter()
                            .collect::<String>()
                            .contains(label)),
                    "width={width}"
                );
            }
        }
        host.state.composer.insert_char('q');
        assert_eq!(shown(&host.state, 32), format!("{display}q"));
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), prefix);
        assert_eq!(shown(&host.state, 32), display);
        host.state.composer.undo_edit(true);
        assert_eq!(shown(&host.state, 32), format!("{display}q"));
        host.state.composer.select_all();
        assert_eq!(shown(&host.state, 32), host.state.composer.text());
        host.state.composer.deselect();
        host.state.view.image_previews = true;
        assert_eq!(shown(&host.state, 32), host.state.composer.text());
        host.state.view.image_previews = false;
        host.state.session_id = Some(Uuid::new_v4());
        assert_eq!(shown(&host.state, 32), host.state.composer.text());
        host.state.session_id = Some(id);
        assert_eq!(shown(&host.state, 32), format!("{display}q"));
        assert!(host.state.pending_files.remove(0));
        assert_eq!(shown(&host.state, 32), host.state.composer.text());
        assert!(rendered_screen(&host.state).contains("1 clipboard.png"));
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn attachment_marks_follow_their_tab_and_do_not_change_sent_parts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    type_into(&mut host.state, "ask here");
    for _ in 0..4 {
        host.state.composer.move_left();
    }
    stage_image(&mut host).await;
    stage_image(&mut host).await;
    let display = "ask [Image 1][Image 2]here";
    assert_eq!(shown(&host.state, 40), display);
    assert_eq!(host.state.composer.cursor(), 4);
    assert!(host.state.composer.has_staged_positions());
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_ne!(host.session_id, session);
    assert!(!host.state.has_files());
    assert_eq!(shown(&host.state, 40), "");
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, session);
    assert_eq!(shown(&host.state, 40), display);
    assert!(provider.turn_requests().is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let messages = host.runtime.repository.load_messages(session).unwrap();
    let user = messages.iter().find(|m| m.role == Role::User).unwrap();
    assert!(matches!(
        user.parts.as_slice(),
        [MessagePart::Text { text }, MessagePart::Image { name: Some(a), .. }, MessagePart::Image { name: Some(b), .. }]
            if text == "ask here" && a == "clipboard.png" && b == "clipboard.png"
    ));
    assert!(!host.state.has_files());
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("ask here"));
    assert!(!requests[0].contains("[Image 1]") && !requests[0].contains("[Image 2]"));
    assert!(host
        .state
        .composer
        .history()
        .iter()
        .all(|s| !s.contains("[Image")));
    assert!(host.state.composer.history_prev());
    assert_eq!(host.state.composer.text(), "ask here");
    assert!(!host.state.composer.has_staged_positions());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_marks_reject_split_graphemes_literal_labels_and_replaced_drafts() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "e");
    stage_image(&mut host).await;
    assert_eq!(shown(&host.state, 40), "e[Image 1]");
    host.state.composer.insert_char('\u{301}');
    assert_eq!(shown(&host.state, 40), "e\u{301}");
    assert!(rendered_screen(&host.state).contains("1 clipboard.png"));
    host.state.composer.undo_edit(false);
    assert_eq!(shown(&host.state, 40), "e[Image 1]");
    host.state.composer.home();
    stage_image(&mut host).await;
    assert_eq!(shown(&host.state, 40), "[Image 2]e[Image 1]");
    host.state.composer.set_text("[Image 1]");
    assert!(host.state.editor_layout(40).preview.attachments.is_empty());
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("[Image 1]") && screen.contains("1 clipboard.png"));
    assert_eq!(host.state.pending_files.iter().len(), 2);
}
