use super::*;
use crate::tui::media::{MediaAction, Preview, Source};
use crossterm::event::KeyEventKind;
use opencode_core::message::ToolResultImage;
use opencode_core::permission::{PermissionAction, PermissionRequest};

mod pip;

// Gallery and prompt tests share the production decoder quota. Isolate
// their runtimes so the tests cannot starve one another under parallel CI.
static MEDIA_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
async fn details_and_controls_show_only_admitted_metadata_and_keep_the_selected_preview() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let path = fixture.workspace.join("grid.png");
    let bytes = png(384, 256);
    std::fs::write(&path, &bytes).unwrap();
    host.state.pending_files.append(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nHIDDEN_PAYLOAD\n%%EOF");
    host.state
        .pending_files
        .append(&fixture.workspace.join("keep.pdf"))
        .unwrap();
    host.state.composer.set_text("unsent draft");
    workspace_shortcut(&mut host, 'i').await;
    finish_preview(&mut host).await;
    display(&mut host, 100, 26);
    host_key_plain(&mut host, KeyCode::Char('+')).await;
    let zoomed = display(&mut host, 100, 26);
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!()
    };
    let Preview::Ready(original) = &menu.preview else {
        panic!()
    };
    let (original, selection) = (original.clone(), menu.selection);
    host_key_plain(&mut host, KeyCode::Char('i')).await;
    let details = display(&mut host, 100, 26);
    for text in [
        "Attachment details",
        "grid.png",
        "image/png",
        "384×256",
        "96×64",
        "Zoom 150%",
    ] {
        assert!(details.contains(text), "missing {text}");
    }
    assert!(details.contains(&format!("{} bytes", bytes.len())));
    assert!(!details.contains('▀') && !details.contains("iVBOR") && !details.contains("keep.pdf"));
    assert!(!details.contains(fixture.workspace.to_string_lossy().as_ref()));
    for key in [
        KeyCode::Right,
        KeyCode::Left,
        KeyCode::Char(']'),
        KeyCode::Delete,
        KeyCode::Char('-'),
    ] {
        host_key_plain(&mut host, key).await;
        assert_eq!(display(&mut host, 100, 26), details);
    }
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert_eq!(display(&mut host, 100, 26), details);
    host_key(&mut host, KeyCode::Char('/'), KeyModifiers::SHIFT).await;
    let controls = display(&mut host, 44, 10);
    assert!(controls.contains("Viewer controls") && controls.contains("Previous"));
    host_key_plain(&mut host, KeyCode::End).await;
    let end = display(&mut host, 44, 10);
    assert!(end.contains("Viewer controls") && !end.contains("Previous"));
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(display(&mut host, 44, 10), controls);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(display(&mut host, 100, 26), zoomed);
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!()
    };
    assert_eq!(menu.selection, selection);
    assert!(matches!(&menu.preview, Preview::Ready(now) if Arc::ptr_eq(now, &original)));
    assert!(host.active_preview.is_none());
    host_key_plain(&mut host, KeyCode::Right).await;
    display(&mut host, 100, 26);
    host_key_plain(&mut host, KeyCode::Char('i')).await;
    let pdf = display(&mut host, 100, 26);
    assert!(pdf.contains("Attachment details") && pdf.contains("application/pdf"));
    assert!(!pdf.contains("96×64") && !pdf.contains("HIDDEN_PAYLOAD"));
    host_key_plain(&mut host, KeyCode::Char('i')).await;
    assert!(display(&mut host, 100, 26).contains("PDF document"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.pending_files.iter().len(), 2);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn image_view_controls_reuse_approved_pixels_and_clear_when_changing_items() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        let path = fixture.workspace.join("private.png");
        std::fs::write(&path, png(72, 54)).unwrap();
        host.state.pending_files.append(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        fixture.write_workspace_file("notes.pdf", "%PDF-1.7\nprivate\n%%EOF");
        host.state
            .pending_files
            .append(&fixture.workspace.join("notes.pdf"))
            .unwrap();
        host.state.composer.set_text("still editing");
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        let screen = display(&mut host, 110, 28);
        assert!(
            screen.contains("Fit") && screen.contains("zoom"),
            "{screen}"
        );
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let Preview::Ready(image) = &menu.preview else {
            panic!()
        };
        let (image, selection) = (image.clone(), menu.selection);
        for (key, expected) in [
            ('+', "Zoom 150%"),
            ('=', "Zoom 225%"),
            ('-', "Zoom 150%"),
            ('r', "Fit"),
            ('f', "Fill"),
            ('f', "Fit"),
            ('+', "Zoom 150%"),
        ] {
            assert!(press_key(&mut host.state, KeyCode::Char(key)).is_empty());
            assert!(display(&mut host, 110, 28).contains(expected), "{key}");
            assert!(host.active_preview.is_none());
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!()
            };
            assert_eq!(selection, menu.selection);
            assert!(matches!(&menu.preview, Preview::Ready(now) if Arc::ptr_eq(now, &image)));
        }
        for (next, previous) in [
            (KeyCode::Char(']'), KeyCode::Char('[')),
            (KeyCode::PageDown, KeyCode::PageUp),
        ] {
            host_key_plain(&mut host, next).await;
            host_key_plain(&mut host, KeyCode::Char('+')).await;
            let screen = display(&mut host, 110, 28);
            assert!(screen.contains("PDF document") && !screen.contains("Zoom"));
            assert!(host.active_preview.is_none());
            host_key_plain(&mut host, previous).await;
            finish_preview(&mut host).await;
            let screen = display(&mut host, 110, 28);
            assert!(screen.contains("Fit") && !screen.contains("Zoom 150%"));
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "still editing");
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert!(!path.exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn zoom_and_pan_are_clamped_to_visible_pixels_and_do_not_consume_a_removal() {
    use ratatui::style::Color;
    fn pixels(host: &mut Host, width: u16, height: u16) -> Vec<Color> {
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
            .filter(|cell| cell.symbol() == "▀")
            .flat_map(|cell| [cell.fg, cell.bg])
            .collect()
    }
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
    let file = fixture.workspace.join("gradient.png");
    image::RgbaImage::from_fn(90, 40, |x, y| image::Rgba([x as u8, y as u8, 191, 255]))
        .save(&file)
        .unwrap();
    host.state.pending_files.append(&file).unwrap();
    std::fs::write(&file, png(3, 3)).unwrap();
    host.state.pending_files.append(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    workspace_shortcut(&mut host, 'i').await;
    finish_preview(&mut host).await;
    // A 90 by 20 cell viewport shows all 90 by 40 source pixels at fit.
    let fit = pixels(&mut host, 94, 27);
    assert_eq!(fit.len(), 90 * 40);
    assert_eq!(fit[0], Color::Rgb(0, 0, 191));
    assert_eq!(fit[3599], Color::Rgb(89, 39, 191));
    host_key(&mut host, KeyCode::Char('+'), KeyModifiers::SHIFT).await;
    assert_eq!(pixels(&mut host, 94, 27)[0], Color::Rgb(15, 6, 191));
    host_key(&mut host, KeyCode::Right, KeyModifiers::SHIFT).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!(pixels(&mut host, 94, 27)[0], Color::Rgb(23, 10, 191));
    for _ in 0..8 {
        host_key(&mut host, KeyCode::Right, KeyModifiers::SHIFT).await;
        host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
    }
    let edge = pixels(&mut host, 94, 27);
    assert_eq!(edge[0], Color::Rgb(30, 13, 191));
    assert_eq!(edge[3599], Color::Rgb(89, 39, 191));
    for _ in 0..8 {
        host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await;
        host_key_plain(&mut host, KeyCode::Up).await;
    }
    assert_eq!(pixels(&mut host, 94, 27)[0], Color::Rgb(0, 0, 191));
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    assert_eq!(pixels(&mut host, 94, 27), fit);
    let narrower = pixels(&mut host, 64, 27);
    assert!(narrower.len() < 60 * 40);
    host_key_plain(&mut host, KeyCode::Char('f')).await;
    assert_eq!(pixels(&mut host, 64, 27).len(), 60 * 40);
    assert_eq!(pixels(&mut host, 94, 27), fit);
    host.handle_terminal_event(Event::Resize(43, 9)).await;
    assert!(pixels(&mut host, 43, 9).is_empty());
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(host.active_preview.is_none());
    assert!(display(&mut host, 94, 27).contains("Fill"));
    for _ in 0..18 {
        host_key_plain(&mut host, KeyCode::Char('+')).await;
    }
    assert!(display(&mut host, 94, 27).contains("Zoom 3200%"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(display(&mut host, 94, 27).contains("Del again to detach"));
    let stale = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    host.execute_effect(stale).await;
    assert_eq!(host.state.pending_files.iter().len(), 2);
    assert!(display(&mut host, 94, 27).contains("Zoom 3200%"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(display(&mut host, 94, 27).contains("Del again to detach"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    finish_preview(&mut host).await;
    let screen = display(&mut host, 94, 27);
    assert!(screen.contains("Fit") && screen.contains("3×3"));
    assert_eq!(host.state.pending_files.iter().len(), 1);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn live_attachment_hints_distinguish_a_shared_draft_chord_from_the_loaded_session() {
    use crate::tui::{
        completions::{BuiltinCommand, SlashCommand},
        display::{settings::Labels, Setting},
    };
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(30);
        let cmd = SlashCommand::builtin(BuiltinCommand::Media);
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "leader":["f11","ctrl+x"], "prompt.images.view":"<leader>i",
            "session.media.view":["<leader>i","f6"]
        }}"#,
        )
        .unwrap();
        assert_eq!(
            host.state.command_description(&cmd, None),
            "Browse attachments · F11 I"
        );
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nMEDIA_PRIVATE\n%%EOF");
        submit_draft(&mut host, "/attach draft.pdf").await;
        std::fs::remove_file(fixture.workspace.join("draft.pdf")).unwrap();
        host.state.composer.set_text("editing");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let staged = display(&mut host, 110, 32);
        assert!(
            staged.contains("F11 I view") && !staged.contains("MEDIA_PRIVATE"),
            "{staged}"
        );
        let narrow = display(&mut host, 19, 24);
        assert!(!narrow.contains("F11") && !narrow.contains("MEDIA_PRIVATE"));
        assert_eq!(
            host.state.command_description(&cmd, None),
            "Browse attachments · F6"
        );
        let labels = Labels::new(&host.state);
        assert!(labels
            .hint(Setting::SessionImages, host.state.view)
            .starts_with("F6 "));
        assert!(labels
            .hint(Setting::ImagePreviews, host.state.view)
            .starts_with("F11 I "));
        for (query, expected, wrong) in [
            ("session.media.view", "F6", "F11 I"),
            ("prompt.images.view", "F11 I", "F6"),
        ] {
            host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
            host.state.handle_paste(query);
            display(&mut host, 110, 32);
            let Overlay::Palette(menu) = &host.state.overlay else {
                panic!("missing palette")
            };
            let key = menu.rows[menu.selected].shortcut_hint(&host.state);
            assert_eq!(key, expected);
            assert!(!key.contains(wrong));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), "editing");
        }
        host.state.open_media(host.session_id, true);
        assert!(matches!(host.state.transcript.last(),
            Some(TranscriptEntry::Notice{text, ..}) if text.starts_with("Use F6 ")));
        host.state.keymap = serde_json::from_str(
            r#"{"prompt.images.view":"none","session.media.view":"none","session.copy.id":"<leader>i"}"#
        ).unwrap();
        host.state.open_media(host.session_id, true);
        assert!(matches!(host.state.transcript.last(),
            Some(TranscriptEntry::Notice{text, ..}) if text.starts_with("Use Ctrl+P ") && !text.contains("Ctrl+X I")));
        assert_eq!(
            host.state.command_description(&cmd, None),
            "Browse attachments"
        );
        let unbound = display(&mut host, 110, 32);
        assert!(unbound.contains("Ctrl+P draft attachments") && !unbound.contains("Ctrl+X I"));
        assert!(host.state.overlay.is_none() && host.state.has_files());
        assert_eq!(host.state.composer.text(), "editing");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn live_attachment_hints_use_only_a_session_key_on_an_unavailable_sent_thumbnail() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    sent_images(&mut host, &["sent.png"]);
    host.state.view.session_images = true;
    host.state.composer.set_text("still typing");
    session_frame(&mut host, 90, 30);
    let mut event = session_image_event(&mut host).await;
    let Background::Media {
        ref mut preview, ..
    } = event
    else {
        panic!()
    };
    *preview = None;
    host.handle_background(event).await;
    for (profile, expected) in [
        ("{}", "Ctrl+X I"),
        (r#"{"leader":"f11"}"#, "F11 I"),
        (
            r#"{"session.media.view":"<leader>b","prompt.images.view":"<leader>i"}"#,
            "Ctrl+X B",
        ),
        (r#"{"prompt.images.view":"<leader>i"}"#, "Ctrl+P media"),
        (
            r#"{"leader":"none","session.media.view":"<leader>i,f6"}"#,
            "F6",
        ),
    ] {
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let screen = session_frame(&mut host, 90, 30);
        assert!(screen.contains(expected), "{profile}: {screen}");
        if profile != "{}" {
            assert!(!screen.contains("Ctrl+X I"));
        }
        assert!(!screen.contains("iVBOR"));
        assert!(host.bg_rx.try_recv().is_err());
        assert_eq!(host.state.composer.text(), "still typing");
    }
    // A custom /media must never be advertised as a safe fallback for a
    // missing native viewer. Its name may refer to arbitrary prompt text.
    let shadowed = host
        .state
        .commands
        .iter_mut()
        .find(|command| command.name == "media")
        .unwrap();
    shadowed.kind = crate::tui::completions::SlashCommandKind::Custom;
    host.state.keymap = serde_json::from_str(r#"{"session.media.view":"f6"}"#).unwrap();
    let hidden = session_frame(&mut host, 90, 30);
    assert!(hidden.contains("Unavailable") && !hidden.contains("Ctrl+P media"));
    assert!(host.state.session_media_key().is_none());
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(host.state.overlay.is_none() && host.state.composer.text() == "still typing");
    host.state.keymap = Default::default();
    assert_eq!(host.state.session_media_key().as_deref(), Some("Ctrl+X I"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn prompt_navigation_profile_limits_the_draft_gallery_and_leaves_session_browsing_intact() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
        host.state.mini_replay = mini.then_some(30);
        host.state.begin_session(
            &row,
            &[Message::new(
                id,
                Role::User,
                vec![MessagePart::document(
                    "application/pdf",
                    "JVBERi0xLjc=",
                    Some("sent.pdf".into()),
                )],
                1,
            )],
        );
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "prompt.images.view":["f5","<leader>i"],
            "session.media.view":["f6","<leader>i"]
        }}"#,
        )
        .unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.overlay.is_none());
        workspace_shortcut(&mut host, 'i').await;
        assert!(display(&mut host, 110, 32).contains("Your prompt · sent.pdf"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\ndraft body\n%%EOF");
        submit_draft(&mut host, "/attach draft.pdf").await;
        std::fs::remove_file(fixture.workspace.join("draft.pdf")).unwrap();
        host.state.composer.set_text("still editing");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        for shortcut in [0, 1, 2] {
            match shortcut {
                0 => workspace_shortcut(&mut host, 'i').await,
                1 => host_key_plain(&mut host, KeyCode::F(5)).await,
                _ => {
                    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
                    host.state.handle_paste("prompt.images.view");
                    let frame = display(&mut host, 110, 32);
                    assert!(
                        frame.contains("View draft attachments") && frame.contains("F5"),
                        "{frame}"
                    );
                    host_key_plain(&mut host, KeyCode::Enter).await;
                }
            }
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!("missing draft gallery for {shortcut}");
            };
            assert_eq!(menu.rows.len(), 1);
            assert!(matches!(menu.rows[0].source, Source::Staged(0)));
            host_key_plain(&mut host, KeyCode::Right).await;
            let screen = display(&mut host, 110, 32);
            assert!(screen.contains("Staged #1 · draft.pdf") && !screen.contains("draft body"));
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(matches!(&host.state.overlay, Overlay::Media(menu) if menu.rows.len() == 2));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert!(host.state.has_files());
        assert!(display(&mut host, 110, 32).contains("Del again to detach"));
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert!(host.state.overlay.is_none() && !host.state.has_files());
        assert_eq!(host.state.composer.text(), "still editing");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.active_preview.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn prompt_navigation_profile_expires_on_replacement_consent_epoch_and_session_changes() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.state.keymap = serde_json::from_str(r#"{"prompt.images.view":"f5"}"#).unwrap();
    let path = fixture.workspace.join("draft.pdf");
    fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nsame\n%%EOF");
    submit_draft(&mut host, "/attach draft.pdf").await;
    let request = |state: &mut AppState| press_key(state, KeyCode::F(5)).pop().unwrap();
    let old = request(&mut host.state);
    host.state.pending_files = Default::default();
    host.state.pending_files.append(&path).unwrap();
    host.execute_effect(old).await;
    assert!(host.state.overlay.is_none() && host.state.has_files());
    let old = request(&mut host.state);
    host.state.transcript_epoch += 1;
    host.execute_effect(old).await;
    assert!(host.state.overlay.is_none());
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("prompt.images.view");
    display(&mut host, 110, 32);
    host.state.pending_files = Default::default();
    host.state.pending_files.append(&path).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let old = request(&mut host.state);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: id,
        action: PermissionAction::Read,
        target: "example".into(),
        description: None,
    });
    host.execute_effect(old).await;
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(host.state.pending_permission.is_some() && host.state.overlay.is_none());
    host.state.pending_permission = None;
    let old = request(&mut host.state);
    host.new_session();
    host.execute_effect(old).await;
    assert!(host.state.overlay.is_none() && !host.state.has_files());
    host.load_session(id).await;
    assert!(host.state.has_files());
    prepare_queue_job(&mut host);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(host.state.overlay.is_none() && host.state.has_files());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn staged_browsing_uses_snapshots_and_visible_confirmations_without_losing_edits() {
    let _media = MEDIA_TEST.lock().await;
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
async fn repeated_image_caption_is_a_single_row_but_gallery_keeps_both_ordinals() {
    use crate::tui::{clipboard, state::CopyTarget};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let prompt = "Look at [Image 1] and [Image 1]";
    let encoded = opencode_core::encode_base64(&png(1, 1));
    let image = MessagePart::image("image/png", &encoded, Some("pixel.png".into()));
    let history = [
        Message::new(
            id,
            Role::User,
            vec![MessagePart::text(prompt), image.clone(), image],
            1,
        ),
        Message::text(id, Role::Assistant, "A single pixel.", 2),
    ];
    for (mini, quiet) in [(false, false), (true, false), (true, true)] {
        host.state.mini_replay = mini.then_some(8);
        host.state.mini_quiet = quiet;
        host.state.view.session_images = false;
        host.state.begin_session(&row, &history);
        let screen = display(&mut host, 116, 30);
        assert_eq!(screen.matches("[image: pixel.png]").count(), 1, "{screen}");
        assert!(screen.contains("[image: pixel.png] ×2"));
        assert!(screen.contains(prompt) && screen.contains("A single pixel."));
        assert!(!screen.contains(&encoded));
        assert_eq!(host.state.transcript.len(), 4);
        for index in [1, 2] {
            assert!(
                matches!(&host.state.transcript[index],TranscriptEntry::User{text} if text=="[image: pixel.png]")
            );
            assert_eq!(
                host.state
                    .media_history
                    .sent_image(index)
                    .unwrap()
                    .1
                    .as_ref(),
                encoded
            );
        }
        let copy = clipboard::checked(&host.state, CopyTarget::Chat, &guard).unwrap();
        assert_eq!(copy.matches(prompt).count(), 1);
        assert!(!copy.contains("pixel.png") && !copy.contains("×2"));
        host.state.open_media(id, false);
        let Overlay::Media(view) = &host.state.overlay else {
            panic!("expected media gallery")
        };
        assert_eq!(view.rows.len(), 2);
        assert!(view.rows[0].source == Source::User(1));
        assert!(view.rows[1].source == Source::User(2));
        assert!(host.active_preview.is_none());
        host.state.close_media();
    }
}

// Read the rendered transcript without the independent Esc ×2 footer.
fn caption_rows(state: &AppState, width: usize) -> String {
    let (rows, _) = render::transcript_lines(state, width, &crate::tui::theme::Theme::default());
    assert!(rows.iter().all(|line| line.width() <= width));
    rows.into_iter().map(|line| line.to_string()).collect()
}

#[tokio::test]
async fn repeated_image_caption_needs_contiguous_equal_parts_of_a_single_visible_message() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let bytes = opencode_core::encode_base64(&png(2, 3));
    let named = |name: &str| MessagePart::image("image/png", &bytes, Some(name.into()));
    let a = named("test.png");
    let pdf = MessagePart::document("application/pdf", "JVBERi0xLjc=", Some("test.pdf".into()));
    let audio = MessagePart::recording("audio/wav", "UklGRg==", Some("test.wav".into()));
    let user = |parts| Message::new(id, Role::User, parts, 1);
    let pair = |part: MessagePart| vec![part.clone(), part];
    for parts in [
        vec![a.clone(), named("other.png")],
        vec![
            a.clone(),
            MessagePart::image("image/jpeg", &bytes, Some("test.png".into())),
        ],
        vec![
            a.clone(),
            MessagePart::image(
                "image/png",
                opencode_core::encode_base64(&png(2, 4)),
                Some("test.png".into()),
            ),
        ],
        vec![a.clone(), MessagePart::text(""), a.clone()],
        vec![a.clone(), named("other.png"), a.clone()],
        pair(named("/private/test.png")),
        pair(named("te\u{202e}st.png")),
        pair(named("test.png] ×3 [name")),
        pair(named("")),
        pair(MessagePart::image("image/unknown", &bytes, None)),
        pair(MessagePart::image("image/png", "bad", None)),
        pair(pdf),
        pair(audio),
        pair(MessagePart::text("[image: test.png]")),
    ] {
        host.state.begin_session(&row, &[user(parts)]);
        let screen = caption_rows(&host.state, 120);
        assert!(!screen.contains("×2"), "{screen}");
        assert_eq!(screen.matches("▌ you").count(), host.state.transcript.len());
    }
    host.state
        .begin_session(&row, &[user(vec![a.clone()]), user(vec![a.clone()])]);
    let separate = caption_rows(&host.state, 120);
    assert_eq!(separate.matches("[image: test.png]").count(), 2);
    assert!(!separate.contains("×2"));
    let unnamed = MessagePart::image("image/png", &bytes, None);
    let grouped = user(vec![
        a.clone(),
        a.clone(),
        MessagePart::text("[image: test.png]"),
        unnamed.clone(),
        unnamed.clone(),
        unnamed,
    ]);
    host.state
        .begin_session(&row, std::slice::from_ref(&grouped));
    let screen = rendered_screen(&host.state);
    assert_eq!(screen.matches("[image: test.png]").count(), 2);
    assert_eq!(screen.matches("[image: test.png] ×2").count(), 1);
    assert_eq!(screen.matches("[image] ×3").count(), 1);
    host.state.begin_session(
        &row,
        &[Message::new(Uuid::new_v4(), Role::User, pair(a), 4)],
    );
    assert!(!caption_rows(&host.state, 120).contains("×2"));
    host.state.mini_replay = Some(1);
    host.state.begin_session(
        &row,
        &[
            grouped,
            Message::text(id, Role::Assistant, "Visible last answer", 5),
        ],
    );
    let clipped = caption_rows(&host.state, 120);
    assert!(clipped.contains("Visible last answer"));
    assert!(!clipped.contains("test.png") && !clipped.contains("×2") && !clipped.contains("×3"));
}

#[tokio::test]
async fn repeated_image_caption_requires_a_whole_retained_run_and_enough_room_for_the_count() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let bytes = opencode_core::encode_base64(&png(1, 1));
    let image = MessagePart::image("image/png", &bytes, Some("界.png".into()));
    let history = [Message::new(id, Role::User, vec![image.clone(); 3], 1)];
    let label = "[image: 界.png]";
    let width = ratatui::text::Span::raw(format!("› {label} ×3")).width();
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(4);
        host.state.begin_session(&row, &history);
        assert!(caption_rows(&host.state, width).contains("[image: 界.png] ×3"));
        let clipped = caption_rows(&host.state, width - 1);
        assert_eq!(clipped.matches(label).count(), 3);
        assert!(!clipped.contains("×3"));
        assert!(caption_rows(&host.state, 120).contains("[image: 界.png] ×3"));
        host.state.view.session_images = true;
        assert_eq!(caption_rows(&host.state, 120).matches(label).count(), 3);
        host.state.view.session_images = false;
        host.state.session_id = Some(Uuid::new_v4());
        assert_eq!(caption_rows(&host.state, 120).matches(label).count(), 3);
        host.state.session_id = Some(id);
        host.state.media_history.trim_payloads(bytes.len() * 2);
        let evicted = caption_rows(&host.state, 120);
        assert_eq!(evicted.matches(label).count(), 3);
        assert!(!evicted.contains('×'));
        assert!(host.state.media_history.sent_image(0).is_none());
        assert!(host.state.media_history.sent_image(2).is_some());
    }
    // The oldest item's metadata was discarded. Do not silently
    // reinterpret the visible suffix as a shorter complete run.
    host.state
        .begin_session(&row, &[Message::new(id, Role::User, vec![image; 129], 1)]);
    let bounded = caption_rows(&host.state, 120);
    assert_eq!(bounded.matches(label).count(), 129);
    assert!(!bounded.contains('×'));
    assert!(!host.state.media_history.contains(0));
    assert!(host.state.media_history.contains(128));
    assert!(host.active_preview.is_none());
}

#[tokio::test]
async fn gallery_obeys_visible_replay_and_tool_detail_boundaries_and_drops_stale_results() {
    let _media = MEDIA_TEST.lock().await;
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

fn prompt_frame(host: &mut Host, width: u16, height: u16) -> String {
    host.sync_prompt_images(ratatui::layout::Rect::new(0, 0, width, height));
    display(host, width, height)
}

async fn next_prompt_image(host: &mut Host) -> Background {
    assert!(host
        .state
        .prompt_images
        .as_ref()
        .is_some_and(|batch| batch.pending.is_some()));
    let message = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(message, Background::Media { .. }));
    message
}

#[tokio::test]
async fn prompt_thumbnails_require_an_explicit_local_preference_and_fit_the_editor() {
    let _media = MEDIA_TEST.lock().await;
    use crate::tui::{
        display::{Setting, TranscriptDisplay},
        theme::ColorMode,
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("tui-view.json", r#"{"image_previews":true}"#);
    let mut host = test_host(&fixture).await;
    assert!(!host.state.view.image_previews);
    let photo = fixture.workspace.join("photo.png");
    std::fs::write(&photo, png(6, 4)).unwrap();
    submit_draft(&mut host, "/attach photo.png").await;
    std::fs::remove_file(photo).unwrap();
    assert!(prompt_frame(&mut host, 90, 26).contains("1 photo.png"));
    assert!(host.state.prompt_images.is_none());
    submit_draft(&mut host, "/settings thumbnail").await;
    assert!(
        matches!(&host.state.overlay, Overlay::Settings(menu) if menu.choice() == Some(Setting::ImagePreviews))
    );
    assert!(prompt_frame(&mut host, 90, 26).contains("Image previews"));
    super::display::press(&mut host, KeyCode::Right).await;
    assert!(TranscriptDisplay::load(&fixture.paths.data_dir).image_previews);
    super::display::press(&mut host, KeyCode::Esc).await;
    assert!(matches!(host.state.overlay, Overlay::Transcript { .. }));
    assert!(!prompt_frame(&mut host, 90, 26).contains('▀'));
    assert!(host.state.prompt_images.is_none());
    super::display::press(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    host.state.colors.choice = Some(ColorMode::Never);
    assert!(!prompt_frame(&mut host, 90, 26).contains('▀'));
    assert!(host.state.prompt_images.is_none());
    host.state.colors.choice = Some(ColorMode::Always);
    host.state.composer.set_text("preserve this draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    for (width, height) in [(90, 12), (43, 40), (1, 1)] {
        assert!(!prompt_frame(&mut host, width, height).contains('▀'));
        assert!(host.state.prompt_images.is_none());
    }
    assert!(!prompt_frame(&mut host, 90, 26).contains('▀'));
    let event = next_prompt_image(&mut host).await;
    host.handle_background(event).await;
    let screen = prompt_frame(&mut host, 90, 26);
    assert!(screen.contains('▀') && screen.contains("1 photo.png"));
    assert!(screen.contains("preserve this draft"));
    assert!(!screen.contains("iVBOR") && !screen.contains('\u{1b}'));
    assert!(!format!("{:?}", host.state).contains("iVBOR"));
    assert!(!rendered_screen(&host.state).contains('▀'));
    for (width, height) in [(43, 26), (90, 12)] {
        let small = prompt_frame(&mut host, width, height);
        assert!(!small.contains('▀'));
        assert!(small.contains("1 photo.png") && small.contains("preserve this draft"));
    }
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "preserve this draft");
    assert!(host.state.composer.history().is_empty());
    host.state.open_help();
    assert!(!prompt_frame(&mut host, 90, 26).contains('▀'));
    host.state.close_overlay();
    assert!(prompt_frame(&mut host, 90, 26).contains('▀'));
    assert!(host.bg_rx.try_recv().is_err());
    host.state.change_view(Setting::ImagePreviews, false);
    assert!(!prompt_frame(&mut host, 90, 26).contains('▀'));
    assert!(host.state.prompt_images.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_thumbnails_reject_old_batches_removal_tab_switch_and_submission() {
    let _media = MEDIA_TEST.lock().await;
    use crate::cli::attachments::PendingFiles;
    use crate::tui::theme::ColorMode;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.state.colors.choice = Some(ColorMode::Always);
    host.state.view.image_previews = true;
    let encoded = opencode_core::encode_base64(&png(6, 4));
    let restore = || {
        PendingFiles::from_stored_media(vec![MessagePart::image(
            "image/png",
            &encoded,
            Some("photo.png".into()),
        )])
        .unwrap()
    };
    host.state.pending_files = restore();
    prompt_frame(&mut host, 96, 24);
    let old = next_prompt_image(&mut host).await;
    host.state.pending_files = restore();
    host.handle_background(old).await;
    assert!(host.state.prompt_images.is_none());
    prompt_frame(&mut host, 96, 24);
    let old = next_prompt_image(&mut host).await;
    assert!(host.state.pending_files.remove(0));
    host.handle_background(old).await;
    assert!(host.state.prompt_images.is_none());

    host.state.pending_files = restore();
    prompt_frame(&mut host, 96, 24);
    let old = next_prompt_image(&mut host).await;
    host.new_session();
    host.handle_background(old).await;
    assert!(host.state.prompt_images.is_none());
    assert!(!prompt_frame(&mut host, 96, 24).contains('▀'));
    host.load_session(first).await;
    assert!(!prompt_frame(&mut host, 96, 24).contains('▀'));
    let restored = next_prompt_image(&mut host).await;
    host.handle_background(restored).await;
    assert!(prompt_frame(&mut host, 96, 24).contains('▀'));
    host.state.pending_files = restore();
    assert!(!display(&mut host, 96, 24).contains('▀'));
    prompt_frame(&mut host, 96, 24);
    let old = next_prompt_image(&mut host).await;
    assert_eq!(host.state.pending_files.take().len(), 1);
    host.handle_background(old).await;
    assert!(host.state.prompt_images.is_none());
    assert!(!prompt_frame(&mut host, 96, 24).contains('▀'));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_thumbnails_skip_documents_and_bad_decodes_and_yield_to_permissions() {
    use crate::cli::attachments::PendingFiles;
    use crate::tui::theme::ColorMode;
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.colors.choice = Some(ColorMode::Always);
    host.state.view.image_previews = true;
    let encoded = opencode_core::encode_base64(&png(6, 4));
    host.state.pending_files = PendingFiles::from_stored_media(vec![
        MessagePart::document("application/pdf", "JVBERi0xLjc=", Some("first.pdf".into())),
        MessagePart::image("image/png", "iVBORw0KGgo=", Some("bad.png".into())),
        MessagePart::image("image/png", &encoded, Some("good.png".into())),
        MessagePart::document("application/pdf", "JVBERi0xLjc=", Some("last.pdf".into())),
    ])
    .unwrap();
    host.state.composer.set_text("keep typing");
    prompt_frame(&mut host, 56, 36);
    // The first row has a PDF and an undecodable image. Neither gets pixels.
    let event = next_prompt_image(&mut host).await;
    assert!(matches!(event, Background::Media { preview: None, .. }));
    host.handle_background(event).await;
    assert!(!prompt_frame(&mut host, 56, 36).contains('▀'));
    let event = next_prompt_image(&mut host).await;
    assert!(matches!(
        event,
        Background::Media {
            preview: Some(_),
            ..
        }
    ));
    let permission = |session_id| PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Read,
        target: "other.txt".into(),
        description: None,
    };
    host.state.present_permission(permission(host.session_id));
    host.handle_background(event).await;
    assert!(host.state.prompt_images.is_none());
    assert!(!prompt_frame(&mut host, 56, 36).contains('▀'));
    assert!(host.state.prompt_images.is_none());
    host.state.pending_permission = None;
    for index in [1, 2] {
        prompt_frame(&mut host, 56, 36);
        let event = next_prompt_image(&mut host).await;
        assert_eq!(
            host.state
                .prompt_images
                .as_ref()
                .unwrap()
                .pending
                .unwrap()
                .1,
            index
        );
        host.handle_background(event).await;
    }
    let screen = prompt_frame(&mut host, 56, 36);
    let first = screen.find("1 first.pdf").unwrap();
    let preview = screen.find('▀').unwrap();
    let third = screen.find("3 good.png").unwrap();
    assert!(first < preview && preview < third);
    assert!(screen.contains("2 bad.png") && screen.contains("4 last.pdf"));
    assert!(screen.contains("keep typing") && !screen.contains("iVBOR"));
    let batch = host.state.prompt_images.as_ref().unwrap();
    assert_eq!(batch.ready.len(), 1);
    assert_eq!(batch.ready[0].0, 2);
    assert_eq!(batch.next, 4);
    assert_eq!(batch.row_count(2), 1);
    host.state.present_permission(permission(host.session_id));
    assert!(!display(&mut host, 56, 36).contains('▀'));
    assert!(!prompt_frame(&mut host, 56, 36).contains('▀'));
    assert!(host.state.prompt_images.is_none());
    assert_eq!(host.state.pending_files.iter().len(), 4);
    assert_eq!(host.state.composer.text(), "keep typing");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn session_frame(host: &mut Host, width: u16, height: u16) -> String {
    host.prepare_session_images();
    let frame = display(host, width, height);
    host.request_session_image();
    frame
}

async fn session_image_event(host: &mut Host) -> Background {
    let event = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let Background::Media {
        session, selection, ..
    } = &event
    else {
        panic!("unexpected event")
    };
    assert_eq!(*session, host.session_id);
    assert!(host
        .state
        .session_images
        .as_ref()
        .unwrap()
        .pending(*selection));
    event
}

fn sent_images(host: &mut Host, names: &[&str]) {
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let encoded = opencode_core::encode_base64(&png(5, 3));
    let messages = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            Message::new(
                host.session_id,
                Role::User,
                vec![MessagePart::image(
                    "image/png",
                    &encoded,
                    Some(name.to_string()),
                )],
                index as i64,
            )
        })
        .collect::<Vec<_>>();
    host.state.begin_session(&row, &messages);
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
}

#[tokio::test]
async fn session_thumbnails_need_an_independent_opt_in_and_never_follow_names() {
    use crate::tui::{
        display::{Setting, TranscriptDisplay},
        theme::ColorMode,
    };
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("tui-view.json", r#"{"session_images":true}"#);
    let mut host = test_host(&fixture).await;
    sent_images(&mut host, &["../outside/private-shot.png"]);
    assert!(!host.state.view.session_images);
    host.state.view.image_previews = true;
    let off = session_frame(&mut host, 80, 24);
    assert!(off.contains("[image: private-shot.png]") && !off.contains("outside"));
    assert!(host.state.session_images.is_none());
    host.state.view.image_previews = false;
    submit_draft(&mut host, "/settings session images").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::SessionImages))
    );
    assert!(session_frame(&mut host, 90, 28).contains("Session images"));
    super::display::press(&mut host, KeyCode::Right).await;
    let saved = TranscriptDisplay::load(&fixture.paths.data_dir);
    assert!(saved.session_images && !saved.image_previews);
    super::display::press(&mut host, KeyCode::Esc).await;
    super::display::press(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    host.state.composer.set_text("keep my draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host.state.colors.choice = Some(ColorMode::Never);
    assert!(!session_frame(&mut host, 80, 24).contains('▀'));
    assert!(host.state.session_images.is_none());
    host.state.colors.choice = Some(ColorMode::Always);
    for (w, h) in [(1, 1), (17, 28), (80, 4)] {
        assert!(!session_frame(&mut host, w, h).contains('▀'));
        assert!(host.bg_rx.try_recv().is_err());
    }
    let initial = session_frame(&mut host, 80, 24);
    assert!(!initial.contains('▀'));
    let geometry = (
        host.state.viewport_entry,
        host.state.viewport_line,
        host.state.scroll_back,
    );
    let next = session_image_event(&mut host).await;
    host.handle_background(next).await;
    let screen = session_frame(&mut host, 80, 24);
    assert!(screen.contains('▀') && screen.contains("private-shot.png"));
    assert!(!screen.contains("outside") && !screen.contains("iVBOR"));
    let debug = format!("{:?}", host.state.session_images);
    assert!(!debug.contains("private") && !debug.contains("iVBOR"));
    assert_eq!(
        geometry,
        (
            host.state.viewport_entry,
            host.state.viewport_line,
            host.state.scroll_back
        )
    );
    assert_eq!(host.state.composer.text(), "keep my draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.bg_rx.try_recv().is_err());
    host.state.open_navigation(false, "private-shot");
    assert!(
        matches!(&host.state.overlay, Overlay::Navigation {matches,..} if matches.as_slice()==[0])
    );
    assert!(!session_frame(&mut host, 80, 24).contains('▀'));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.open_navigation(false, "iVBOR");
    assert!(matches!(&host.state.overlay, Overlay::Navigation {matches,..} if matches.is_empty()));
    host_key_plain(&mut host, KeyCode::Esc).await;
    session_frame(&mut host, 80, 24);
    assert_eq!(
        geometry,
        (
            host.state.viewport_entry,
            host.state.viewport_line,
            host.state.scroll_back
        )
    );
    let next = session_image_event(&mut host).await;
    host.state.view.session_images = false;
    host.handle_background(next).await;
    assert!(host.state.session_images.is_none());
    assert!(!session_frame(&mut host, 80, 24).contains('▀'));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_images_ignore_late_results_after_permission_workspace_epoch_or_owner_changes() {
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    sent_images(&mut host, &["still.png"]);
    host.state.view.session_images = true;
    let root = host.state.workspace_root.clone();
    for veto in 0..7 {
        assert!(!session_frame(&mut host, 80, 24).contains('▀'));
        let event = session_image_event(&mut host).await;
        match veto {
            0 => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "denied.png".into(),
                description: None,
            }),
            1 => host.state.session_id = Some(Uuid::new_v4()),
            2 => host.state.workspace_root = fixture.workspace.join("replacement"),
            3 => host.state.worker_parent = Some(Uuid::new_v4()),
            4 => host.state.busy = true,
            5 => host.state.mini_replay = Some(200),
            _ => host.state.transcript_epoch += 1,
        }
        host.handle_background(event).await;
        assert!(host.state.session_images.is_none(), "{veto}");
        assert!(!display(&mut host, 80, 24).contains('▀'));
        if veto != 6 {
            assert!(!session_frame(&mut host, 80, 24).contains('▀'));
            assert!(host.state.session_images.is_none(), "{veto}");
        }
        host.state.pending_permission = None;
        host.state.session_id = Some(host.session_id);
        host.state.worker_parent = None;
        host.state.workspace_root = root.clone();
        host.state.mini_replay = None;
        host.state.busy = false;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_image_requests_stop_at_visible_rows_and_bound_cached_pixels() {
    use crate::tui::thumbnail::session::{Status, MAX_VISIBLE};
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    sent_images(
        &mut host,
        &[
            "one.png",
            "two.png",
            "three.png",
            "four.png",
            "five.png",
            "six.png",
        ],
    );
    host.state.view.session_images = true;
    session_frame(&mut host, 80, 90);
    for _ in 0..MAX_VISIBLE {
        let event = session_image_event(&mut host).await;
        host.handle_background(event).await;
        session_frame(&mut host, 80, 90);
    }
    let cache = host.state.session_images.as_ref().unwrap();
    assert_eq!(cache.visible.len(), MAX_VISIBLE);
    assert!(cache
        .visible
        .iter()
        .all(|source| matches!(cache.preview(&host.state, *source), Some(Status::Ready(_)))));
    assert!(host.bg_rx.try_recv().is_err());
    let bottom = session_frame(&mut host, 80, 13);
    assert!(bottom.contains("six.png") && !bottom.contains("one.png") && !bottom.contains('▀'));
    let event = session_image_event(&mut host).await;
    host.state.follow_latest = false;
    host.state.pending_jump = Some(0);
    let first = session_frame(&mut host, 80, 13);
    assert!(first.contains("one.png") && !first.contains("six.png"));
    host.handle_background(event).await;
    assert!(!display(&mut host, 80, 13).contains('▀'));
    let current = session_image_event(&mut host).await;
    host.handle_background(current).await;
    assert!(session_frame(&mut host, 80, 13).contains('▀'));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_tool_images_require_visible_success_and_revalidate_exact_bytes() {
    use crate::tui::state::{ToolStatus, TranscriptEntry};
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let image = opencode_core::encode_base64(&png(4, 3));
    let messages = [
        Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::tool_call("snapshot", "read", json!({}))],
            1,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "snapshot",
                "read",
                "",
                false,
                false,
                vec![
                    ToolResultImage::new("image/png", &image, Some("snapshot.png".into())),
                    ToolResultImage::new("image/png", "iVBORw0KGgo=", Some("bad.png".into())),
                ],
            )],
            2,
        ),
        Message::new(
            id,
            Role::User,
            vec![MessagePart::document(
                "application/pdf",
                "JVBERi0xLjc=",
                Some("notes.pdf".into()),
            )],
            3,
        ),
    ];
    host.state.begin_session(&row, &messages);
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
    host.state.view.session_images = true;
    let card = host
        .state
        .transcript
        .iter()
        .position(|entry| matches!(entry, TranscriptEntry::Tool(_)))
        .unwrap();
    let first = session_frame(&mut host, 90, 36);
    assert!(first.contains("snapshot.png") && first.contains("notes.pdf"));
    let event = session_image_event(&mut host).await;
    let TranscriptEntry::Tool(tool) = &mut host.state.transcript[card] else {
        unreachable!()
    };
    tool.images[0].data = opencode_core::encode_base64(&png(3, 4));
    host.handle_background(event).await;
    assert!(!session_frame(&mut host, 90, 36).contains('▀'));
    for valid in [true, false] {
        let event = session_image_event(&mut host).await;
        assert_eq!(
            matches!(
                &event,
                Background::Media {
                    preview: Some(_),
                    ..
                }
            ),
            valid
        );
        host.handle_background(event).await;
        assert!(session_frame(&mut host, 90, 36).contains('▀'));
    }
    assert_eq!(host.state.session_images.as_ref().unwrap().visible.len(), 2);
    assert!(host.bg_rx.try_recv().is_err());
    host.state.view.hide_tool_details = true;
    let hidden = session_frame(&mut host, 90, 36);
    assert!(!hidden.contains('▀') && !hidden.contains("snapshot.png"));
    host.state.view.hide_tool_details = false;
    for (expanded, status) in [
        (false, ToolStatus::Completed),
        (true, ToolStatus::Error),
        (true, ToolStatus::Running),
    ] {
        let TranscriptEntry::Tool(tool) = &mut host.state.transcript[card] else {
            unreachable!()
        };
        tool.status = status;
        tool.expanded = expanded;
        assert!(!session_frame(&mut host, 90, 36).contains('▀'));
        assert!(host
            .state
            .session_images
            .as_ref()
            .unwrap()
            .visible
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn live_session_images_survive_file_removal_but_do_not_cross_chat_switches() {
    let _media = MEDIA_TEST.lock().await;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(first, "named".into());
    host.state.view.session_images = true;
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
    let path = fixture.workspace.join("sent.png");
    std::fs::write(&path, png(6, 2)).unwrap();
    submit_draft(&mut host, "/attach sent.png").await;
    assert!(host.state.has_files());
    assert!(!session_frame(&mut host, 100, 40).contains('▀'));
    submit_draft(&mut host, "describe the image").await;
    assert!(!session_frame(&mut host, 100, 40).contains('▀'));
    next_turn(&mut host).await;
    std::fs::remove_file(&path).unwrap();
    assert!(session_frame(&mut host, 100, 40).contains("[image: sent.png]"));
    let event = session_image_event(&mut host).await;
    host.new_session();
    assert_ne!(host.session_id, first);
    host.handle_background(event).await;
    assert!(!session_frame(&mut host, 100, 40).contains('▀'));
    host.load_session(first).await;
    assert!(!session_frame(&mut host, 100, 40).contains('▀'));
    let event = session_image_event(&mut host).await;
    host.handle_background(event).await;
    assert!(session_frame(&mut host, 100, 40).contains('▀'));
    assert!(!path.exists() && !host.state.has_files());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn manual_gallery_can_decode_an_evicted_displayed_image_but_never_the_original_path_or_hidden_history(
) {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let image = |file: &str, width: u32| {
        MessagePart::image(
            "image/png",
            opencode_core::encode_base64(&png(width, 4)),
            Some(file.into()),
        )
    };
    let hidden = Message::new(id, Role::User, vec![image("omitted.png", 3)], 1);
    let shown = Message::new(
        id,
        Role::User,
        vec![MessagePart::text("inspect"), image("saved.png", 7)],
        2,
    );
    let items = [hidden, shown];
    for message in &items {
        host.runtime.repository.append_message(message).unwrap();
    }
    host.state.mini_replay = Some(1);
    host.state.begin_session(&row, &items);
    host.state.media_history.trim_payloads(0);
    std::fs::write(fixture.workspace.join("saved.png"), png(19, 1)).unwrap();
    submit_draft(&mut host, "/media").await;
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!("missing media")
    };
    assert_eq!(menu.rows.len(), 1);
    assert_eq!(menu.rows[0].name, "saved.png");
    assert!(host.state.preview_source(&menu.rows[0]).is_none());
    assert!(host.state.saved_preview(&menu.rows[0]).is_some());
    assert!(host.active_preview.is_some());
    finish_preview(&mut host).await;
    let frame = display(&mut host, 90, 28);
    assert!(
        frame.contains("7×4") && !frame.contains("19×1") && !frame.contains("omitted"),
        "{frame}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(matches!(&host.state.overlay, Overlay::None));
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_deleted_session_drops_a_completed_archived_preview_before_paint() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let item = Message::new(
        id,
        Role::User,
        vec![MessagePart::image(
            "image/png",
            opencode_core::encode_base64(&png(12, 4)),
            Some("archived.png".into()),
        )],
        1,
    );
    host.runtime.repository.append_message(&item).unwrap();
    host.state.begin_session(&row, &[item]);
    host.state.media_history.trim_payloads(0);
    submit_draft(&mut host, "/media").await;
    let ready = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        &ready,
        Background::Media {
            preview: Some(_),
            ..
        }
    ));
    assert!(host.runtime.repository.delete_session(id).unwrap());
    host.handle_background(ready).await;
    assert!(host.active_preview.is_none());
    let frame = display(&mut host, 90, 28);
    assert!(frame.contains("preview unavailable") && !frame.contains("12×4"));
    endpoint.shutdown();
}

mod thumbnail_click {
    use super::*;
    use crate::tui::thumbnail::session::Status;
    use crossterm::event::{
        MouseButton::Left,
        MouseEvent,
        MouseEventKind::{self, Down, Drag, Up},
    };
    use ratatui::{backend::TestBackend, buffer::Buffer, layout::Size, Terminal};

    fn frame(host: &mut Host) -> Buffer {
        host.prepare_session_images();
        let mut term = Terminal::new(TestBackend::new(90, 32)).unwrap();
        term.draw(|f| render::draw_interactive(f, &mut host.state))
            .unwrap();
        host.request_session_image();
        term.backend().buffer().clone()
    }
    fn point(frame: &Buffer) -> (u16, u16) {
        let cell = frame
            .content()
            .iter()
            .position(|cell| cell.symbol() == "▀")
            .unwrap();
        let w = usize::from(frame.area.width);
        ((cell % w) as u16, (cell / w) as u16)
    }
    fn mouse(kind: MouseEventKind, (column, row): (u16, u16)) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }
    async fn ready(host: &mut Host, n: usize) -> Buffer {
        host.state.view.session_images = true;
        let mut screen = frame(host);
        for _ in 0..n {
            let next = session_image_event(host).await;
            host.handle_background(next).await;
            screen = frame(host);
        }
        screen
    }

    async fn staged(host: &mut Host, n: usize) -> Buffer {
        host.state.view.image_previews = true;
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        for _ in 0..n {
            prompt_frame(host, 90, 32);
            let event = next_prompt_image(host).await;
            host.handle_background(event).await;
        }
        frame(host)
    }

    #[tokio::test]
    async fn gallery_strip_does_not_select_through_stale_or_unmatched_pointer_events() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let image = fixture.workspace.join("pixels.png");
        std::fs::write(&image, png(20, 12)).unwrap();
        host.state.pending_files.append(&image).unwrap();
        fixture.write_workspace_file("other.pdf", "%PDF-1.7\nSECRET\n%%EOF");
        host.state
            .pending_files
            .append(&fixture.workspace.join("other.pdf"))
            .unwrap();
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        for (width, height) in [(43, 10), (62, 25), (100, 23)] {
            assert!(!display(&mut host, width, height).contains("#2 PDF"));
        }
        let screen = display(&mut host, 100, 30);
        assert!(
            screen.contains("#2 PDF")
                && !screen.contains("other.pdf")
                && !screen.contains("SECRET")
        );
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let selection = menu.selection;
        let (_, rect) = menu.frame.unwrap().strip.unwrap().cards().nth(1).unwrap();
        let at = (rect.x, rect.y);
        let release = mouse(Up(Left), at);
        assert!(!host.handle_terminal_event(release.clone()).await);
        for cause in [
            "drag",
            "moved",
            "different cell",
            "resize",
            "geometry",
            "blur",
            "disabled",
            "modified",
            "repeated",
            "owner",
            "epoch",
            "keys",
            "remove",
        ] {
            display(&mut host, 100, 30);
            host.handle_terminal_event(mouse(Down(Left), at)).await;
            let session = host.state.session_id;
            let epoch = host.state.transcript_epoch;
            match cause {
                "drag" => {
                    host.handle_terminal_event(mouse(Drag(Left), at)).await;
                }
                "moved" => {
                    host.handle_terminal_event(mouse(MouseEventKind::Moved, at))
                        .await;
                }
                "different cell" => {
                    host.handle_terminal_event(mouse(Up(Left), (at.0 + 1, at.1)))
                        .await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(99, 30)).await;
                }
                "geometry" => {
                    display(&mut host, 99, 30);
                    display(&mut host, 100, 30);
                }
                "blur" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "disabled" => host.state.view.mouse_capture = false,
                "modified" => {
                    let Event::Mouse(mut up) = release.clone() else {
                        panic!()
                    };
                    up.modifiers = KeyModifiers::SHIFT;
                    host.handle_terminal_event(Event::Mouse(up)).await;
                }
                "repeated" => {
                    host.handle_terminal_event(mouse(Down(Left), at)).await;
                }
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "epoch" => host.state.transcript_epoch = epoch.wrapping_add(1),
                "keys" => {
                    host_key_plain(&mut host, KeyCode::Char('?')).await;
                    assert!(!display(&mut host, 100, 30).contains("#2 PDF"));
                    host_key_plain(&mut host, KeyCode::Esc).await;
                }
                "remove" => {
                    host_key_plain(&mut host, KeyCode::Delete).await;
                    assert!(!display(&mut host, 100, 30).contains("#2 PDF"));
                    host_key_plain(&mut host, KeyCode::Esc).await;
                }
                _ => unreachable!(),
            }
            host.handle_terminal_event(release.clone()).await;
            host.state.view.mouse_capture = true;
            host.state.session_id = session;
            host.state.transcript_epoch = epoch;
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!("{cause}")
            };
            assert_eq!(menu.selection, selection, "{cause}");
            assert!(host.active_preview.is_none() && host.bg_rx.try_recv().is_err());
        }
        display(&mut host, 100, 30);
        host.handle_terminal_event(mouse(Down(Left), at)).await;
        host.handle_terminal_event(release).await;
        let screen = display(&mut host, 100, 30);
        assert!(
            screen.contains("other.pdf")
                && screen.contains("PDF document")
                && !screen.contains("SECRET")
        );
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn numbered_gallery_cards_reuse_only_approved_staged_pixels_in_both_layouts() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        for mini in [None, Some(0)] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.state.view.mouse_capture = true;
            for (name, width) in [("first.png", 12), ("private-second.png", 20)] {
                let path = fixture.workspace.join(name);
                std::fs::write(&path, png(width, 6)).unwrap();
                host.state.pending_files.append(&path).unwrap();
                std::fs::remove_file(path).unwrap();
            }
            host.state.composer.set_text("private unsent");
            staged(&mut host, 2).await;
            let approved = host.state.staged_thumbnail(1).unwrap().clone();
            workspace_shortcut(&mut host, 'i').await;
            finish_preview(&mut host).await;
            let screen = display(&mut host, 90, 32);
            assert!(screen.contains("#1 PNG") && screen.contains("#2 PNG"));
            assert!(!screen.contains("private-second") && !screen.contains("20×6"));
            assert!(host.active_preview.is_none() && host.bg_rx.try_recv().is_err());
            let cells = frame(&mut host);
            let item = cells
                .content()
                .chunks(90)
                .take(4)
                .enumerate()
                .find_map(|(y, row)| {
                    row.windows(6)
                        .position(|range| {
                            range.iter().map(|cell| cell.symbol()).collect::<String>() == "#2 PNG"
                        })
                        .map(|x| (x as u16, y as u16))
                })
                .unwrap();
            host.handle_terminal_event(mouse(Down(Left), item)).await;
            assert!(!display(&mut host, 90, 32).contains("private-second"));
            assert!(host.handle_terminal_event(mouse(Up(Left), item)).await);
            let screen = display(&mut host, 90, 32);
            assert!(screen.contains("private-second.png") && screen.contains("20×6"));
            assert!(!screen.contains("first.png") && !screen.contains("12×6"));
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!()
            };
            assert_eq!(menu.selected, 1);
            assert!(matches!(&menu.preview, Preview::Ready(image) if Arc::ptr_eq(image,&approved)));
            assert!(host.active_preview.is_none() && host.bg_rx.try_recv().is_err());
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), "private unsent");
            assert_eq!(host.state.pending_files.iter().len(), 2);
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn gallery_panel_keeps_scroll_and_confirmation_local_across_resize_and_focus() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let path = fixture.workspace.join("metadata.png");
        std::fs::write(&path, png(26, 12)).unwrap();
        for _ in 0..2 {
            host.state.pending_files.append(&path).unwrap();
        }
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert!(display(&mut host, 90, 32).contains("Del again to detach"));
        let old = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
        host_key_plain(&mut host, KeyCode::Char('?')).await;
        host.execute_effect(old).await;
        let screen = display(&mut host, 90, 32);
        assert!(!screen.contains("Viewer controls") && !screen.contains("Del again"));
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let selection = menu.selection;
        host.handle_terminal_event(mouse(Down(Left), (40, 15)))
            .await;
        host_key_plain(&mut host, KeyCode::Char('?')).await;
        let start = display(&mut host, 44, 10);
        assert!(start.contains("Previous item"));
        let wheel = mouse(MouseEventKind::ScrollDown, (20, 6));
        assert!(host.handle_terminal_event(wheel.clone()).await);
        let next = display(&mut host, 44, 10);
        assert!(!next.contains("Previous item") && next.contains("Next item"));
        host.handle_terminal_event(Event::Resize(45, 11)).await;
        assert!(!host.handle_terminal_event(wheel.clone()).await);
        assert_eq!(display(&mut host, 44, 10), next);
        assert!(!host.handle_terminal_event(mouse(Drag(Left), (21, 6))).await);
        assert!(
            !host
                .handle_terminal_event(mouse(MouseEventKind::ScrollDown, (0, 0)))
                .await
        );
        host_key_plain(&mut host, KeyCode::PageDown).await;
        assert!(!display(&mut host, 44, 10).contains("Next item"));
        host_key_plain(&mut host, KeyCode::PageUp).await;
        assert_eq!(display(&mut host, 44, 10), next);
        host_key_plain(&mut host, KeyCode::Char('I')).await;
        assert!(display(&mut host, 90, 32).contains("Attachment details"));
        host.handle_terminal_event(Event::FocusLost).await;
        let blur = display(&mut host, 90, 32);
        assert!(!blur.contains("26×12") && !blur.contains("image/png"));
        assert!(!host.handle_terminal_event(wheel).await);
        host.handle_terminal_event(Event::FocusGained).await;
        let small = display(&mut host, 43, 9);
        assert!(!small.contains("26×12") && !small.contains("image/png"));
        assert!(display(&mut host, 90, 32).contains("26×12"));
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Char('i'), KeyModifiers::NONE, KeyEventKind::Repeat);
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert!(display(&mut host, 90, 32).contains("Attachment details"));
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        assert_eq!(menu.selection, selection);
        assert!(!menu.removing());
        assert!(host.active_preview.is_none());
        let approval = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: host.session_id,
            action: PermissionAction::Read,
            target: "example".into(),
            description: None,
        };
        host.state.present_permission(approval);
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn direct_gallery_gestures_require_current_cells_focus_and_draft_identity() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        host.state.view.mouse_capture = true;
        let path = fixture.workspace.join("padded.png");
        image::RgbaImage::from_fn(50, 50, |x, y| {
            image::Rgba([x as u8, y as u8, 242, if x == 0 { 0 } else { 255 }])
        })
        .save(&path)
        .unwrap();
        host.state.pending_files.append(&path).unwrap();
        host.state.pending_files.append(&path).unwrap();
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        let center = (45, 17);
        let wheel = |p| mouse(MouseEventKind::ScrollUp, p);
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let selection = menu.selection;
        assert!(!host.handle_terminal_event(wheel(center)).await);
        let fit = frame(&mut host);
        for p in [(0, 0), (u16::MAX, u16::MAX), (13, 12), (20, 4), (70, 28)] {
            assert!(!host.handle_terminal_event(wheel(p)).await);
            assert_eq!(frame(&mut host), fit);
        }
        // Last painted pixel, touching the bottom and right edges.
        assert!(host.handle_terminal_event(wheel((69, 28))).await);
        frame(&mut host);
        assert!(host.handle_terminal_event(wheel(center)).await);
        let zoom = frame(&mut host);
        for reason in [
            "resize",
            "missed resize",
            "redraw",
            "focus",
            "disabled",
            "busy",
            "foreign",
            "outside",
            "modified",
            "keyboard",
            "replacement",
            "draft",
        ] {
            host.handle_terminal_event(mouse(Down(Left), center)).await;
            let session = host.state.session_id;
            match reason {
                "resize" => {
                    host.handle_terminal_event(Event::Resize(90, 32)).await;
                }
                "missed resize" => {
                    let Overlay::Media(menu) = &mut host.state.overlay else {
                        panic!()
                    };
                    assert!(!menu.pointer.check_screen(Size::new(91, 32)));
                }
                "redraw" => {
                    display(&mut host, 89, 32);
                    frame(&mut host);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    frame(&mut host);
                    assert!(!host.handle_terminal_event(wheel(center)).await);
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "disabled" => host.state.view.mouse_capture = false,
                "busy" => host.state.busy = true,
                "foreign" => host.state.session_id = Some(Uuid::new_v4()),
                "outside" => {
                    host.handle_terminal_event(mouse(Drag(Left), (0, 0))).await;
                }
                "modified" => {
                    let Event::Mouse(mut event) = mouse(Drag(Left), (40, 12)) else {
                        panic!()
                    };
                    event.modifiers = KeyModifiers::ALT;
                    host.handle_terminal_event(Event::Mouse(event)).await;
                }
                "keyboard" => {
                    host.handle_terminal_event(Event::Key(KeyEvent::new(
                        KeyCode::Char('v'),
                        KeyModifiers::NONE,
                    )))
                    .await;
                }
                "replacement" => {
                    let Overlay::Media(menu) = &mut host.state.overlay else {
                        panic!()
                    };
                    let Preview::Ready(image) = &menu.preview else {
                        panic!()
                    };
                    menu.preview = Preview::Ready(Arc::new(crate::tui::thumbnail::Thumbnail {
                        original: image.original,
                        pixels: image.pixels.clone(),
                        animation: image.animation,
                        still: image.still,
                    }));
                }
                "draft" => {
                    assert!(host.state.pending_files.remove(0));
                    host.state.pending_files.append(&path).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(
                !host
                    .handle_terminal_event(mouse(Drag(Left), (40, 12)))
                    .await,
                "{reason}"
            );
            host.state.view.mouse_capture = true;
            host.state.busy = false;
            host.state.session_id = session;
            let screen = frame(&mut host);
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!()
            };
            assert_eq!(menu.selection, selection);
            assert_eq!(menu.view.label(), "Zoom 156%");
            assert_eq!(screen[center].fg, zoom[center].fg, "{reason}");
            assert!(host.active_preview.is_none());
        }
        // Even repainting cannot transfer approval to a restaged batch.
        assert!(!host.handle_terminal_event(wheel(center)).await);
        assert_eq!(frame(&mut host)[center].fg, zoom[center].fg);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn wheel_over_image_zooms_at_cursor_and_drag_pans_without_another_preview() {
        use ratatui::style::Color;
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        host.state.view.mouse_capture = true;
        let path = fixture.workspace.join("gradient.png");
        image::RgbaImage::from_fn(86, 50, |x, y| image::Rgba([x as u8, y as u8, 191, 255]))
            .save(&path)
            .unwrap();
        host.state.pending_files.append(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        fixture.write_workspace_file("next.pdf", "%PDF-1.7\nnext\n%%EOF");
        host.state
            .pending_files
            .append(&fixture.workspace.join("next.pdf"))
            .unwrap();
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        let anchor = (60, 20);
        let before = frame(&mut host);
        assert_eq!(before[anchor].fg, Color::Rgb(58, 32, 191));
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let selection = menu.selection;
        host.handle_terminal_event(mouse(MouseEventKind::ScrollUp, anchor))
            .await;
        let zoom = frame(&mut host);
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        assert_eq!(menu.selection, selection);
        assert_eq!(menu.view.label(), "Zoom 125%");
        let Color::Rgb(x, y, 191) = zoom[anchor].fg else {
            panic!()
        };
        assert!(x.abs_diff(58) <= 1 && y.abs_diff(32) <= 1);
        host.handle_terminal_event(mouse(Down(Left), anchor)).await;
        host.handle_terminal_event(mouse(Drag(Left), (70, 25)))
            .await;
        let panned = frame(&mut host);
        let Color::Rgb(px, py, 191) = panned[anchor].fg else {
            panic!()
        };
        assert!(px < x && py < y);
        host.handle_terminal_event(mouse(Up(Left), (70, 25))).await;
        host.handle_terminal_event(mouse(Drag(Left), anchor)).await;
        assert_eq!(frame(&mut host), panned);
        host.handle_terminal_event(mouse(MouseEventKind::ScrollDown, anchor))
            .await;
        assert_eq!(frame(&mut host)[anchor].fg, before[anchor].fg);
        assert!(host.active_preview.is_none());
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert!(display(&mut host, 90, 32).contains("Del again to detach"));
        let stale = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
        host.handle_terminal_event(mouse(MouseEventKind::ScrollDown, anchor))
            .await;
        host.execute_effect(stale).await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert_eq!(frame(&mut host)[anchor].fg, before[anchor].fg);
        host.handle_terminal_event(mouse(MouseEventKind::ScrollDown, (12, 2)))
            .await;
        assert!(display(&mut host, 90, 32).contains("PDF document"));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn staged_pixels_open_the_chosen_original_from_an_empty_chat_in_both_layouts() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        for mini in [None, Some(100)] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.state.transcript.clear();
            fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nprivate\n%%EOF");
            let path = fixture.workspace.join("second.png");
            std::fs::write(fixture.workspace.join("first.png"), png(4, 3)).unwrap();
            std::fs::write(&path, png(8, 2)).unwrap();
            for file in ["first.png", "keep.pdf", "second.png"] {
                host.state
                    .pending_files
                    .append(&fixture.workspace.join(file))
                    .unwrap();
            }
            let batch = host.state.pending_files.batch_id();
            std::fs::remove_file(&path).unwrap();
            host.state.composer.set_text("do not send");
            host.state.composer.move_left();
            let cursor = host.state.composer.cursor();
            let frame_before = staged(&mut host, 2).await;
            let last = frame_before
                .content()
                .iter()
                .rposition(|cell| cell.symbol() == "▀")
                .unwrap();
            let pos = ((last % 90) as u16, (last / 90) as u16);
            let original = host.state.staged_thumbnail(2).unwrap().clone();
            assert!(host.handle_terminal_event(mouse(Down(Left), pos)).await);
            assert_eq!(frame(&mut host)[pos].symbol(), "▀");
            assert!(host.handle_terminal_event(mouse(Up(Left), pos)).await);
            let Overlay::Media(menu) = &host.state.overlay else {
                panic!("staged gallery not opened in {mini:?}");
            };
            assert!(menu.item().unwrap().source == Source::Staged(2));
            assert!(
                matches!(&menu.preview, Preview::Ready(image) if Arc::ptr_eq(image, &original))
            );
            assert!(host.active_preview.is_none() && host.bg_rx.try_recv().is_err());
            let painted = display(&mut host, 90, 32);
            assert!(painted.contains("Staged #3 · second.png") && painted.contains("8×2"));
            assert!(!painted.contains("iVBOR") && !painted.contains("private"));
            host_key_plain(&mut host, KeyCode::Delete).await;
            assert!(host.awaiting_confirmation_frame());
            host_key_plain(&mut host, KeyCode::Delete).await;
            assert_eq!(host.state.pending_files.batch_id(), batch);
            display(&mut host, 90, 32);
            assert!(!host.awaiting_confirmation_frame());
            host.handle_terminal_event(Event::Resize(69, 20)).await;
            assert!(matches!(&host.state.overlay, Overlay::Media(menu) if !menu.removing()));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.pending_files.batch_id(), batch);
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.state.composer.text(), "do not send");
            assert!(host.state.composer.history().is_empty());
            assert!(host.state.transcript.is_empty());
            assert!(!path.exists());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn staged_click_ignores_padding_drags_moved_previews_new_drafts_and_stale_owners() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        for case in [
            "margin",
            "transparent",
            "drag",
            "modified",
            "no repaint",
            "different pixel",
            "resize",
            "narrow",
            "capture",
            "same name and bytes",
            "mode",
            "agent",
            "draft",
            "epoch",
            "session",
            "policy",
            "archived",
            "hidden",
            "mini",
            "busy",
            "job",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let path = fixture.workspace.join("staged.png");
            let mut source = image::RgbaImage::from_pixel(6, 6, image::Rgba([253, 61, 89, 255]));
            for y in 0..6 {
                source.put_pixel(0, y, image::Rgba([0, 0, 0, 0]));
            }
            source.save(&path).unwrap();
            host.state.pending_files.append(&path).unwrap();
            let screen = staged(&mut host, 1).await;
            let mut p = point(&screen);
            assert_eq!(screen[p].fg, screen[p].bg);
            if case == "margin" {
                p.0 -= 1;
                assert_ne!(screen[p].symbol(), "▀");
            } else if case != "transparent" {
                p.0 += 2;
                assert_eq!(screen[p].symbol(), "▀");
                assert_eq!(screen[p].fg, ratatui::style::Color::Rgb(253, 61, 89));
            }
            host.handle_terminal_event(mouse(Down(Left), p)).await;
            if case != "no repaint" {
                frame(&mut host);
            }
            let mut up = mouse(Up(Left), p);
            match case {
                "margin" | "transparent" | "no repaint" => (),
                "drag" => {
                    host.handle_terminal_event(mouse(Drag(Left), p)).await;
                }
                "modified" => {
                    if let Event::Mouse(ev) = &mut up {
                        ev.modifiers = KeyModifiers::ALT;
                    }
                }
                "different pixel" => up = mouse(Up(Left), (p.0 + 1, p.1)),
                "resize" => {
                    host.handle_terminal_event(Event::Resize(90, 33)).await;
                }
                "narrow" => assert!(!prompt_frame(&mut host, 42, 30).contains('▀')),
                "capture" => host.state.view.mouse_capture = false,
                "same name and bytes" => {
                    assert!(host.state.pending_files.remove(0));
                    host.state.pending_files.append(&path).unwrap();
                }
                "mode" => host.state.mode = opencode_core::AgentMode::Plan,
                "agent" => host.state.active_agent = Some("other".into()),
                "draft" => host.state.composer.set_text("changed"),
                "epoch" => host.state.transcript_epoch += 1,
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "policy" => fixture.write_global_config("[permissions]\nread=\"deny\"\n"),
                "archived" => host
                    .runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap(),
                "hidden" => host.state.view.image_previews = false,
                "mini" => host.state.mini_replay = Some(100),
                "busy" => host.state.busy = true,
                "job" => host.active_job = Some(7),
                _ => unreachable!(),
            }
            host.handle_terminal_event(up).await;
            assert!(!matches!(host.state.overlay, Overlay::Media(_)), "{case}");
            assert!(
                host.active_preview.is_none() && host.bg_rx.try_recv().is_err(),
                "{case}"
            );
            assert_eq!(host.state.pending_files.iter().len(), 1, "{case}");
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
    #[tokio::test]
    async fn opens_the_first_cached_image_with_no_second_decode_or_draft_change() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        sent_images(&mut host, &["first.png", "last.png"]);
        host.state.composer.set_text("leave my draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let slot = point(&ready(&mut host, 2).await);
        let Some(Status::Ready(image)) = host
            .state
            .session_images
            .as_ref()
            .unwrap()
            .preview(&host.state, Source::User(0))
        else {
            panic!("first image missing")
        };
        let image = image.clone();
        assert!(host.handle_terminal_event(mouse(Down(Left), slot)).await);
        assert_eq!(point(&frame(&mut host)), slot);
        assert!(host.handle_terminal_event(mouse(Up(Left), slot)).await);
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!("gallery not opened")
        };
        assert_eq!(menu.selected, 0);
        assert_eq!(menu.item().unwrap().name, "first.png");
        assert!(matches!(&menu.preview,Preview::Ready(shown) if Arc::ptr_eq(shown,&image)));
        assert!(host.active_preview.is_none() && host.bg_rx.try_recv().is_err());
        let screen = session_frame(&mut host, 90, 32);
        assert!(
            screen.contains("Attachments · 1 of 2") && screen.contains("Your prompt · first.png")
        );
        host_key_plain(&mut host, KeyCode::Right).await;
        finish_preview(&mut host).await;
        assert!(display(&mut host, 90, 32).contains("Your prompt · last.png"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "leave my draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn denies_changed_permission_archive_owner_geometry_capture_drag_and_replacement() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        for case in [
            "margin",
            "no repaint",
            "motion",
            "drag",
            "other pixel",
            "modified",
            "resize",
            "physical size",
            "screen change",
            "evicted",
            "label",
            "same bytes",
            "owner",
            "workspace",
            "permission",
            "policy",
            "archive",
            "job",
            "busy",
            "scroll",
            "capture disabled",
            "mono",
            "mini",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            sent_images(&mut host, &["selected.png"]);
            let screen = ready(&mut host, 1).await;
            let mut p = point(&screen);
            if case == "margin" {
                p.0 -= 1;
                assert_ne!(screen[p].symbol(), "▀");
            }
            host.handle_terminal_event(mouse(Down(Left), p)).await;
            if case != "no repaint" {
                frame(&mut host);
            }
            let mut up = mouse(Up(Left), p);
            match case {
                "motion" => {
                    host.handle_terminal_event(mouse(MouseEventKind::Moved, p))
                        .await;
                }
                "drag" => {
                    host.handle_terminal_event(mouse(Drag(Left), p)).await;
                }
                "other pixel" => up = mouse(Up(Left), (p.0 + 1, p.1)),
                "modified" => {
                    if let Event::Mouse(ev) = &mut up {
                        ev.modifiers = KeyModifiers::ALT;
                    }
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(65, 20)).await;
                }
                "physical size" => assert!(host.state.selection.moved_screen(Size::new(90, 33))),
                "screen change" => {
                    session_frame(&mut host, 104, 32);
                }
                "evicted" => host.state.session_images = None,
                "label" => {
                    host.state.transcript[0] = TranscriptEntry::User {
                        text: "[image: changed.png]".into(),
                    }
                }
                "same bytes" => host.state.media_history.record(
                    0,
                    Some("selected.png"),
                    "image/png",
                    &opencode_core::encode_base64(&png(5, 3)),
                    false,
                ),
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "held".into(),
                    description: None,
                }),
                "policy" => fixture.write_global_config("[permissions]\nread=\"deny\"\n"),
                "archive" => host
                    .runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap(),
                "job" => host.active_job = Some(7),
                "busy" => host.state.busy = true,
                "scroll" => host.state.scroll_back += 1,
                "capture disabled" => host.state.view.mouse_capture = false,
                "mono" => host.state.colors.choice = Some(crate::tui::theme::ColorMode::Never),
                "mini" => host.state.mini_replay = Some(100),
                "margin" | "no repaint" => {}
                _ => unreachable!(),
            }
            host.handle_terminal_event(up).await;
            assert!(!matches!(host.state.overlay, Overlay::Media(_)), "{case}");
            assert!(
                host.active_preview.is_none() && host.bg_rx.try_recv().is_err(),
                "{case}"
            );
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn newly_ready_and_transparent_thumbnails_cannot_finish_an_earlier_press() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        sent_images(&mut host, &["visible.png"]);
        let p = point(&ready(&mut host, 1).await);
        host.state.session_images = None;
        assert_ne!(frame(&mut host)[p].symbol(), "▀");
        host.handle_terminal_event(mouse(Down(Left), p)).await;
        let next = session_image_event(&mut host).await;
        host.handle_background(next).await;
        assert_eq!(point(&frame(&mut host)), p);
        host.handle_terminal_event(mouse(Up(Left), p)).await;
        assert!(host.state.overlay.is_none());
        let image = image::RgbaImage::new(5, 3);
        let mut output = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        host.state.media_history.record(
            0,
            Some("invisible.png"),
            "image/png",
            &opencode_core::encode_base64(&output.into_inner()),
            false,
        );
        let transparent = point(&ready(&mut host, 1).await);
        host.handle_terminal_event(mouse(Down(Left), transparent))
            .await;
        frame(&mut host);
        host.handle_terminal_event(mouse(Up(Left), transparent))
            .await;
        assert!(host.state.overlay.is_none());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn tool_image_click_matches_the_completed_call_and_only_the_visible_bytes() {
        let _permit = MEDIA_TEST.lock().await;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
        let image = opencode_core::encode_base64(&png(4, 3));
        let messages = [
            Message::new(
                id,
                Role::Assistant,
                vec![MessagePart::tool_call("shot", "read", json!({}))],
                1,
            ),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "shot",
                    "read",
                    "",
                    false,
                    false,
                    vec![
                        ToolResultImage::new("image/png", &image, Some("first.png".into())),
                        ToolResultImage::new("image/png", &image, Some("second.png".into())),
                    ],
                )],
                2,
            ),
        ];
        for case in [
            "call", "owner", "data", "error", "hidden", "folded", "name", "valid",
        ] {
            host.state.begin_session(&row, &messages);
            host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
            host.state.view.hide_tool_details = false;
            let p = point(&ready(&mut host, 2).await);
            host.handle_terminal_event(mouse(Down(Left), p)).await;
            frame(&mut host);
            let Some(TranscriptEntry::Tool(card)) = host
                .state
                .transcript
                .iter_mut()
                .find(|row| matches!(row, TranscriptEntry::Tool(_)))
            else {
                panic!("tool missing")
            };
            match case {
                "call" => card.call_id = "replacement".into(),
                "owner" => card.message_id = Some(Uuid::new_v4()),
                "data" => card.images[0].data = opencode_core::encode_base64(&png(3, 4)),
                "error" => card.is_error = true,
                "hidden" => host.state.view.hide_tool_details = true,
                "folded" => card.expanded = false,
                "name" => card.images[0].name = Some("new.png".into()),
                "valid" => {}
                _ => unreachable!(),
            }
            host.handle_terminal_event(mouse(Up(Left), p)).await;
            if case == "valid" {
                let screen = display(&mut host, 90, 32);
                assert!(
                    screen.contains("Tool result · first.png")
                        && screen.contains("Attachments · 1 of 2")
                );
            } else {
                assert!(host.state.overlay.is_none(), "{case}");
            }
            assert!(host.active_preview.is_none());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}

fn play_key(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
}

async fn next_animation(host: &mut Host) -> Background {
    let next = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(next, Background::Animation { .. }));
    next
}

#[tokio::test]
async fn animation_needs_a_painted_physical_request_and_stops_on_focus_loss() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let path = fixture.workspace.join("clip.gif");
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        for color in [50, 200] {
            encoder
                .encode_frame(image::Frame::from_parts(
                    image::RgbaImage::from_pixel(8, 6, image::Rgba([color, 0, 0, 255])),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(80, 1),
                ))
                .unwrap();
        }
    }
    std::fs::write(&path, gif).unwrap();
    host.state.pending_files.append(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let other = fixture.workspace.join("other.png");
    std::fs::write(&other, png(12, 10)).unwrap();
    host.state.pending_files.append(&other).unwrap();
    host.state.composer.set_text("unsent draft");
    workspace_shortcut(&mut host, 'i').await;
    finish_preview(&mut host).await;
    host.handle_terminal_event(play_key(' ')).await;
    assert!(display(&mut host, 100, 26).contains("Space play"));
    // Reducer replay, repeats and control overlays never start the decoder.
    host_key_plain(&mut host, KeyCode::Char(' ')).await;
    let mut repeat = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    host.handle_terminal_event(Event::Key(repeat)).await;
    assert!(display(&mut host, 100, 26).contains("Space play"));
    assert!(host.state.animation_deadline().is_none());
    host.handle_terminal_event(play_key(' ')).await;
    assert!(display(&mut host, 100, 26).contains("Space cancel"));
    let stale = next_animation(&mut host).await;
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_background(stale).await;
    assert!(host.state.animation_deadline().is_none());
    let next = next_animation(&mut host).await;
    host.handle_background(next).await;
    assert!(display(&mut host, 100, 26).contains("Space pause · 1/2"));
    let first = host.state.animation_deadline().unwrap();
    assert!(!host
        .state
        .advance_animation(first - Duration::from_millis(1)));
    assert!(host.state.advance_animation(first));
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!()
    };
    assert_eq!(menu.motion.frame().unwrap().pixels.get_pixel(0, 0)[0], 200);
    host.handle_terminal_event(play_key(',')).await;
    assert!(display(&mut host, 100, 26).contains("Space play · 1/2"));
    assert!(host.state.animation_deadline().is_none());
    host.handle_terminal_event(play_key('.')).await;
    assert!(display(&mut host, 100, 26).contains("Space play · 2/2"));
    host.handle_terminal_event(play_key(' ')).await;
    assert!(host.state.animation_deadline().is_some());
    host.handle_terminal_event(Event::FocusLost).await;
    host.handle_terminal_event(Event::FocusGained).await;
    display(&mut host, 100, 26);
    assert!(host.state.animation_deadline().is_none());
    host.handle_terminal_event(play_key(' ')).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    finish_preview(&mut host).await;
    assert!(host.state.animation_deadline().is_none());
    let screen = display(&mut host, 100, 26);
    assert!(screen.contains("other.png") && !screen.contains("Space play"));
    host_key_plain(&mut host, KeyCode::Left).await;
    finish_preview(&mut host).await;
    display(&mut host, 100, 26);
    host.handle_terminal_event(play_key(' ')).await;
    let old = next_animation(&mut host).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    host.handle_background(old).await;
    finish_preview(&mut host).await;
    assert!(host.state.animation_deadline().is_none());
    assert!(!display(&mut host, 100, 26).contains("Space play"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.pending_files.iter().count(), 2);
    assert!(!path.exists());
}

#[tokio::test]
async fn selected_video_uses_only_attached_bytes_and_halts_on_loss_of_ownership() {
    use crate::tui::thumbnail::animation::video::tests::CLIP;
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let path = fixture.workspace.join("private.mp4");
    std::fs::write(&path, opencode_core::image::decode_base64(CLIP).unwrap()).unwrap();
    submit_draft(&mut host, "/attach private.mp4").await;
    assert_eq!(host.state.pending_files.iter().count(), 1);
    std::fs::remove_file(&path).unwrap();
    let other = fixture.workspace.join("other.png");
    std::fs::write(&other, png(2, 2)).unwrap();
    host.state.pending_files.append(&other).unwrap();
    host.state.composer.set_text("draft");
    workspace_shortcut(&mut host, 'i').await;
    assert!(host.active_preview.is_none());
    host.handle_terminal_event(play_key(' ')).await;
    let before = display(&mut host, 100, 26);
    assert!(
        before.contains("Space play") && before.contains("Silent H.264 preview"),
        "{before}"
    );
    let mut repeat = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    host.handle_terminal_event(Event::Key(repeat)).await;
    host_key_plain(&mut host, KeyCode::Char(' ')).await;
    assert!(host.bg_rx.try_recv().is_err());
    assert!(display(&mut host, 100, 26).contains("Space play"));
    host.handle_terminal_event(play_key(' ')).await;
    let dismissed = next_animation(&mut host).await;
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_background(dismissed).await;
    assert!(host.state.animation_deadline().is_none());
    assert!(display(&mut host, 100, 26).contains("Space play"));
    host.handle_terminal_event(play_key(' ')).await;
    let event = next_animation(&mut host).await;
    host.handle_background(event).await;
    let screen = display(&mut host, 100, 26);
    assert!(
        screen.contains("Space pause · 0:00.0/0:01.0 · Silent"),
        "{screen}"
    );
    let color = |host: &Host| {
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        menu.motion.frame().unwrap().pixels.get_pixel(0, 0).0
    };
    assert!(color(&host)[0] > 210);
    let seek = |code| Event::Key(KeyEvent::new(code, KeyModifiers::SHIFT));
    host.handle_terminal_event(seek(KeyCode::Right)).await;
    assert!(color(&host)[2] > 210);
    assert!(host.state.animation_deadline().is_some());
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_terminal_event(seek(KeyCode::Left)).await;
    assert!(color(&host)[0] > 210);
    host.handle_terminal_event(play_key('5')).await;
    assert!(color(&host)[2] > 210);
    host.handle_terminal_event(play_key('l')).await;
    assert!(display(&mut host, 100, 26).contains("Silent · Loop"));
    host.handle_terminal_event(play_key('0')).await;
    assert!(host.state.animation_deadline().is_none());
    assert!(color(&host)[0] > 210);
    host.handle_terminal_event(play_key('.')).await;
    assert!(display(&mut host, 100, 26).contains("0:00.2/0:01.0"));
    host.handle_terminal_event(play_key(' ')).await;
    host.handle_terminal_event(Event::FocusLost).await;
    host.handle_terminal_event(Event::FocusGained).await;
    display(&mut host, 100, 26);
    assert!(host.state.animation_deadline().is_none());
    host_key_plain(&mut host, KeyCode::Right).await;
    finish_preview(&mut host).await;
    assert!(!display(&mut host, 100, 26).contains("Space play"));
    host_key_plain(&mut host, KeyCode::Left).await;
    assert!(display(&mut host, 100, 26).contains("Space play"));
    host.handle_terminal_event(play_key(' ')).await;
    let event = next_animation(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    host.handle_background(event).await;
    assert!(host.state.animation_deadline().is_none());
    assert!(host.state.overlay.is_none());
    assert!(!path.exists());
    assert_eq!(host.state.composer.text(), "draft");
    assert_eq!(host.state.pending_files.iter().count(), 2);
    assert!(endpoint.turn_requests().is_empty());
}

#[tokio::test]
async fn stored_video_rechecks_each_visible_owner_and_retires_after_archive() {
    use crate::tui::thumbnail::animation::video::tests::CLIP;
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for case in ["ok", "replaced", "before", "during", "after", "navigate"] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
        let image = MessagePart::image(
            "image/png",
            opencode_core::encode_base64(&png(2, 3)),
            Some("pic.png".into()),
        );
        let item = |data: &str| {
            MessagePart::recording("video/mp4", data.to_owned(), Some("saved.mp4".into()))
        };
        let mut sent = Message::new(
            id,
            Role::User,
            vec![MessagePart::text("review"), image, item(CLIP)],
            2,
        );
        let omitted = Message::new(
            id,
            Role::User,
            vec![MessagePart::recording(
                "video/mp4",
                CLIP,
                Some("hidden.mp4".into()),
            )],
            1,
        );
        for m in [&omitted, &sent] {
            host.runtime.repository.append_message(m).unwrap();
        }
        if case == "replaced" {
            let mut other = opencode_core::decode_base64(CLIP).unwrap();
            other[8..12].copy_from_slice(b"mp42");
            let other = opencode_core::encode_base64(&other);
            assert_eq!(other.len(), CLIP.len());
            sent.parts[2] = item(&other);
        }
        host.state.mini_replay = Some(1);
        host.state.begin_session(&row, &[omitted, sent]);
        submit_draft(&mut host, "/media").await;
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!("expected gallery")
        };
        assert_eq!(menu.rows.len(), 2);
        let item = menu.item().unwrap();
        assert!(host.state.saved_recording(item).is_some());
        assert!(host.state.preview_source(item).is_none());
        assert!(host.active_preview.is_none());
        let screen = display(&mut host, 100, 26);
        assert!(
            screen.contains("saved.mp4")
                && screen.contains("Space play")
                && screen.contains("Saved · read only"),
            "{screen}"
        );
        assert!(!screen.contains("hidden.mp4") && !screen.contains("Del to detach"));
        assert!(host.bg_rx.try_recv().is_err());
        if case == "before" {
            host.runtime
                .repository
                .set_session_archived(id, true)
                .unwrap();
        }
        host.handle_terminal_event(play_key(' ')).await;
        let event = next_animation(&mut host).await;
        if case == "during" {
            host.runtime
                .repository
                .set_session_archived(id, true)
                .unwrap();
        }
        if case == "navigate" {
            host_key_plain(&mut host, KeyCode::Left).await;
        }
        host.handle_background(event).await;
        if case == "navigate" {
            finish_preview(&mut host).await;
        }
        let screen = display(&mut host, 100, 26);
        let played = matches!(case, "ok" | "after");
        assert_eq!(
            host.state.animation_deadline().is_some(),
            played,
            "{case} {screen}"
        );
        assert_eq!(screen.contains("32×16"), played, "{case} {screen}");
        if case == "after" {
            host.runtime
                .repository
                .set_session_archived(id, true)
                .unwrap();
            assert!(host.advance_media(Instant::now() + Duration::from_secs(1)));
            assert!(host.state.animation_deadline().is_none());
            let screen = display(&mut host, 100, 26);
            assert!(screen.contains("Chat changed") && !screen.contains("32×16"));
        }
        assert!(!fixture.workspace.join("saved.mp4").exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn reviewed_movie_sound_is_muted_until_a_physical_key_and_fails_closed() {
    use crate::tui::thumbnail::animation::video::tests::SILENT;
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let path = fixture.workspace.join("muted.mp4");
    std::fs::write(&path, opencode_core::image::decode_base64(SILENT).unwrap()).unwrap();
    submit_draft(&mut host, "/attach muted.mp4").await;
    std::fs::remove_file(&path).unwrap();
    workspace_shortcut(&mut host, 'i').await;
    display(&mut host, 120, 26);
    host.handle_terminal_event(play_key(' ')).await;
    let event = next_animation(&mut host).await;
    host.handle_background(event).await;
    let text = display(&mut host, 120, 26);
    if !crate::tui::media::audio::available() {
        assert!(text.contains(" · Silent"), "{text}");
        return;
    }
    assert!(text.contains("M unmute · 60%"), "{text}");
    let mut repeat = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    host.handle_terminal_event(Event::Key(repeat)).await;
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    assert!(display(&mut host, 120, 26).contains("M unmute · 60%"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)))
        .await;
    assert!(display(&mut host, 120, 26).contains("M unmute · 65%"));
    host.handle_terminal_event(play_key('m')).await;
    // No real output devices are opened by this test binary.
    let text = display(&mut host, 120, 26);
    assert!(text.contains("Audio unavailable · M retry"), "{text}");
    assert!(host.state.animation_deadline().is_some());
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(host.state.animation_deadline().is_none());
}

#[tokio::test]
async fn docked_chat_media_uses_panel_geometry_and_physical_screen_for_pointer_events() {
    use crate::tui::terminal_pane::Panel;
    use ratatui::layout::Size;
    let _media = MEDIA_TEST.lock().await;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let path = fixture.workspace.join("preview.png");
    std::fs::write(&path, png(72, 54)).unwrap();
    host.state.pending_files.append(&path).unwrap();
    workspace_shortcut(&mut host, 'i').await;
    finish_preview(&mut host).await;
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 16)).unwrap();
    terminal
        .draw(|frame| {
            render::draw_interactive(frame, &mut host.state);
            assert!(render::graphics::collect(frame, &host.state).is_empty());
        })
        .unwrap();
    let Overlay::Media(menu) = &mut host.state.overlay else {
        panic!()
    };
    let panel = menu.frame.unwrap();
    assert_eq!(panel.screen, Size::new(112, 16));
    assert_eq!(panel.dialog.width, 54);
    assert_eq!(menu.view.painted, Some(Size::new(52, 9)));
    assert!(menu.pointer.check_screen(Size::new(112, 16)));
    assert!(!menu.pointer.check_screen(Size::new(56, 16)));
    assert!(host.state.terminals.shutdown().await);
    display(&mut host, 112, 16);
    let Overlay::Media(menu) = &host.state.overlay else {
        panic!()
    };
    assert_eq!(menu.view.painted, Some(Size::new(98, 9)));
    assert_eq!(menu.frame.unwrap().screen, Size::new(112, 16));
}

#[tokio::test]
async fn actual_pixels_show_only_the_reviewed_still_and_preserve_the_draft() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(0)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        let file = fixture.workspace.join("gradient.png");
        image::RgbaImage::from_fn(240, 160, |x, y| image::Rgba([x as u8, y as u8, 91, 255]))
            .save(&file)
            .unwrap();
        host.state.pending_files.append(&file).unwrap();
        std::fs::write(&file, png(3, 3)).unwrap();
        std::fs::remove_file(&file).unwrap();
        host.state.composer.set_text("draft");
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        host.handle_terminal_event(play_key('a')).await;
        assert!(host.active_preview.is_none());
        display(&mut host, 94, 27);
        host_key_plain(&mut host, KeyCode::Char('a')).await;
        let mut repeat = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert!(host.active_preview.is_none());
        host.handle_terminal_event(play_key('a')).await;
        assert!(host.active_preview.is_some());
        finish_preview(&mut host).await;
        let screen = display(&mut host, 94, 27);
        assert!(screen.contains("1:1 pixels"), "{screen}");
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let Preview::Ready(image) = &menu.preview else {
            panic!()
        };
        assert_eq!(image.pixels.dimensions(), (240, 160));
        let layout = menu
            .view
            .layout(menu.view.painted.unwrap(), image.original)
            .unwrap();
        assert_eq!(layout.pixel(0, 0), Some((75, 60)));
        assert_eq!(layout.pixel(1, 0), Some((76, 60)));
        assert_eq!(layout.pixel(0, 1), Some((75, 61)));
        assert_eq!(image.pixels.get_pixel(75, 60).0, [75, 60, 91, 255]);
        for (key, status) in [
            ('a', "Fit"),
            ('f', "Fill"),
            ('f', "1:1 pixels"),
            ('f', "Fit"),
        ] {
            host.handle_terminal_event(play_key(key)).await;
            assert!(host.active_preview.is_none());
            assert!(display(&mut host, 94, 27).contains(status), "{key}");
        }
        assert_eq!(host.state.composer.text(), "draft");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn actual_pixels_drop_a_late_decode_after_reset_focus_or_selection_change() {
    let _media = MEDIA_TEST.lock().await;
    let endpoint = MockAnthropic::start().await;
    for action in ["reset", "blur", "select", "change"] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let path = fixture.workspace.join("image.png");
        std::fs::write(&path, png(196, 164)).unwrap();
        host.state.pending_files.append(&path).unwrap();
        std::fs::write(&path, png(3, 3)).unwrap();
        host.state.pending_files.append(&path).unwrap();
        workspace_shortcut(&mut host, 'i').await;
        finish_preview(&mut host).await;
        display(&mut host, 94, 27);
        host.handle_terminal_event(play_key('a')).await;
        assert!(host.active_preview.is_some());
        match action {
            "reset" => host_key_plain(&mut host, KeyCode::Char('r')).await,
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "select" => host_key_plain(&mut host, KeyCode::Right).await,
            _ => {
                assert!(host.state.pending_files.remove(0));
            }
        }
        finish_preview(&mut host).await;
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!()
        };
        let Preview::Ready(image) = &menu.preview else {
            panic!()
        };
        assert!(
            image.pixels.width() <= 96 && image.pixels.height() <= 64,
            "{action}"
        );
        assert_ne!(menu.view.label(), "1:1 pixels");
        if action == "select" {
            assert_eq!(image.original, (3, 3));
        }
    }
    endpoint.shutdown();
}

#[test]
fn detail_decode_rejects_a_different_attachment_even_at_matching_dimensions() {
    let bytes = png(240, 160);
    let encoded = opencode_core::encode_base64(&bytes);
    let thumbnail = crate::tui::thumbnail::decode("image/png", &encoded).unwrap();
    assert_eq!(thumbnail.pixels.dimensions(), (96, 64));
    let identity = thumbnail.still.unwrap();
    assert_eq!(identity, blake3::hash(&bytes));
    let mut altered = bytes;
    altered.push(0);
    let replacement = opencode_core::encode_base64(&altered);
    assert_eq!(
        crate::tui::thumbnail::decode("image/png", &replacement)
            .unwrap()
            .original,
        thumbnail.original
    );
    assert!(
        crate::tui::thumbnail::decode_image("image/png", &replacement, Some(identity)).is_none()
    );
}
