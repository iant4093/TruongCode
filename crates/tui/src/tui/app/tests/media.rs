use super::*;
use crate::tui::media::{MediaAction, Preview, Source};
use crossterm::event::KeyEventKind;
use opencode_core::message::ToolResultImage;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([253, 61, 89, 255]));
    let mut output = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut output, image::ImageFormat::Png)
        .unwrap();
    output.into_inner()
}

fn display(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

async fn finish_preview(host: &mut Host) {
    while host.active_preview.is_some() {
        let event = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(event, Background::Media { .. }));
        host.handle_background(event).await;
    }
}

#[tokio::test]
async fn staged_browsing_uses_snapshots_and_visible_confirmations_without_losing_edits() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let path = fixture.workspace.join("photo.png");
    let original = png(4, 2);
    std::fs::write(&path, &original).unwrap();
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nprivate\n%%EOF");
    submit_draft(&mut host, "/attach photo.png").await;
    submit_draft(&mut host, "/attach keep.pdf").await;
    std::fs::remove_file(&path).unwrap();
    host.state.composer.set_text("draft still editing");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'i').await;
    assert!(host.active_preview.is_some());
    host_key_plain(&mut host, KeyCode::Right).await;
    finish_preview(&mut host).await;
    let screen = display(&mut host, 110, 26);
    assert!(
        screen.contains("Staged #2 · keep.pdf") && screen.contains("PDF document"),
        "{screen}"
    );
    assert!(!screen.contains("private") && !screen.contains("4×2"));
    host_key_plain(&mut host, KeyCode::Left).await;
    finish_preview(&mut host).await;
    let screen = display(&mut host, 110, 26);
    assert!(
        screen.contains("4×2") && screen.contains('▀') && screen.contains("photo.png"),
        "{screen}"
    );
    assert!(!screen.contains("iVBOR"));
    assert!(!format!("{:?}", host.state).contains("iVBOR"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    for (width, height) in [(1, 1), (9, 4), (43, 9)] {
        display(&mut host, width, height);
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
    }
    assert!(display(&mut host, 88, 24).contains("Del again to detach"));
    let repeat = KeyEvent::new_with_kind(KeyCode::Delete, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    let stale = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    host.state.handle_paste("\rdelete");
    host.execute_effect(stale).await;
    assert_eq!(host.state.pending_files.iter().len(), 2);
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "keep.pdf")]
    );
    assert!(display(&mut host, 88, 24).contains("Staged #1 · keep.pdf"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "draft still editing");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.composer.history().is_empty());
    assert!(fixture.workspace.join("keep.pdf").exists());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn gallery_obeys_visible_replay_and_tool_detail_boundaries_and_drops_stale_results() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let original = opencode_core::encode_base64(&png(5, 3));
    let source = [
        Message::new(
            id,
            Role::User,
            vec![MessagePart::image(
                "image/png",
                &original,
                Some("hidden.png".into()),
            )],
            1,
        ),
        Message::new(
            id,
            Role::User,
            vec![
                MessagePart::document(
                    "application/pdf",
                    "JVBERi0xLjc=",
                    Some("visible.pdf".into()),
                ),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("bad.png".into())),
            ],
            2,
        ),
        Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::tool_call("call", "read", json!({}))],
            3,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "call",
                "read",
                "",
                false,
                false,
                vec![ToolResultImage::new(
                    "image/png",
                    &original,
                    Some("outside/path/\u{1b}safe.png".into()),
                )],
            )],
            4,
        ),
    ];
    host.state.mini_replay = Some(2);
    host.state.begin_session(&row, &source);
    let transcript = rendered_screen(&host.state);
    assert!(transcript.contains("[image: safe.png]"));
    assert!(!transcript.contains("outside/path") && !transcript.contains('\u{1b}'));
    submit_draft(&mut host, "/media").await;
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!("expected gallery")
    };
    assert_eq!(menu.rows.len(), 3);
    assert!(matches!(menu.item().unwrap().source, Source::Tool(_, 0)));
    assert!(!menu.rows.iter().any(|row| row.name == "hidden.png"));
    finish_preview(&mut host).await;
    let screen = display(&mut host, 90, 28);
    assert!(
        screen.contains("Tool result · safe.png")
            && screen.contains("5×3")
            && screen.contains("read only"),
        "{screen}"
    );
    assert!(!screen.contains("outside") && !screen.contains('\u{1b}'));
    assert!(!format!("{:?}", host.state).contains(&original));
    host_key_plain(&mut host, KeyCode::Delete).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(
        matches!(&host.state.overlay, Overlay::Media(menu) if menu.rows.len()==3 && !menu.removing())
    );
    host_key_plain(&mut host, KeyCode::Left).await;
    finish_preview(&mut host).await;
    let screen = display(&mut host, 90, 28);
    assert!(
        screen.contains("bad.png") && screen.contains("preview unavailable"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(host.active_preview.is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.view.hide_tool_details = true;
    workspace_shortcut(&mut host, 'i').await;
    finish_preview(&mut host).await;
    assert!(
        matches!(&host.state.overlay, Overlay::Media(menu) if menu.rows.len()==2 && matches!(menu.preview, Preview::Metadata))
    );
    host_key_plain(&mut host, KeyCode::Home).await;
    assert!(display(&mut host, 90, 28).contains("Your prompt · visible.pdf"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.mini_replay = Some(0);
    host.state.begin_session(&row, &source);
    submit_draft(&mut host, "/media").await;
    assert!(host.state.overlay.is_none());
    assert!(!rendered_screen(&host.state).contains("visible.pdf"));
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn consent_or_identically_named_replacement_expires_detach_and_preserves_other_tabs() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let path = fixture.workspace.join("file.pdf");
    fixture.write_workspace_file("file.pdf", "%PDF-1.7\nold\n%%EOF");
    submit_draft(&mut host, "/attach file.pdf").await;
    workspace_shortcut(&mut host, 'i').await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 90, 28);
    let old = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: id,
        action: PermissionAction::Read,
        target: "example".into(),
        description: None,
    });
    assert!(host.state.overlay.is_none());
    host.execute_effect(old.clone()).await;
    assert!(host.state.has_files());
    host.state.pending_permission = None;
    workspace_shortcut(&mut host, 'i').await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 90, 28);
    host.execute_effect(old).await;
    assert!(host.state.has_files());
    let current = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    fixture.write_workspace_file("file.pdf", "%PDF-1.7\nnew\n%%EOF");
    host.state.pending_files = Default::default();
    host.state.pending_files.append(&path).unwrap();
    host.execute_effect(current.clone()).await;
    assert!(host.state.has_files() && host.state.overlay.is_none());
    host.new_session();
    host.execute_effect(current).await;
    host.execute_effect(Effect::Media {
        session: id,
        action: MediaAction::Open { slash: false },
    })
    .await;
    assert!(host.state.overlay.is_none() && !host.state.has_files());
    host.load_session(id).await;
    assert!(host.state.has_files());
    prepare_queue_job(&mut host);
    workspace_shortcut(&mut host, 'i').await;
    assert!(host.state.overlay.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn sent_media_is_read_only_and_composer_commands_stay_out_of_history() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "named".to_owned());
    fixture.write_workspace_file("read.pdf", "%PDF-1.7\ncontents\n%%EOF");
    submit_draft(&mut host, "/attach read.pdf").await;
    submit_draft(&mut host, "inspect this").await;
    next_turn(&mut host).await;
    std::fs::remove_file(fixture.workspace.join("read.pdf")).unwrap();
    submit_draft(&mut host, "/media").await;
    let screen = display(&mut host, 90, 28);
    assert!(
        screen.contains("Your prompt · read.pdf") && screen.contains("read only"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(!host.state.has_files());
    assert_eq!(host.state.composer.history(), ["inspect this"]);
    assert_eq!(endpoint.turn_requests().len(), 1);
    assert!(!endpoint.turn_requests()[0].contains("/media"));
    endpoint.shutdown();
}
