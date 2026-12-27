use super::*;
use crate::{
    cli::attachments::recording_fixture::{VIDEO, WAVE},
    tui::media::Preview,
};
use crossterm::event::KeyEventKind;
use opencode_core::{agent::UserAttachment, encode_base64, RecordingInput};

fn rules(state: &mut AppState, input: RecordingInput) {
    let id = state.displayed_model().to_owned();
    let model = state
        .catalog_models
        .iter_mut()
        .find(|model| model.id == id)
        .unwrap();
    model
        .input_media
        .get_or_insert_with(Default::default)
        .recordings = Some(input);
}

fn repeat(host: &mut Host) {
    let key = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(key, Instant::now()).is_empty());
}

async fn key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
        .await;
}

async fn review_path(host: &mut Host) {
    key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    key(host, KeyCode::Char('-'), KeyModifiers::NONE).await;
}

async fn confirm_path(host: &mut Host) {
    key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn attachment_review_is_a_private_physical_choice_for_paste_history_and_timeline() {
    let provider = MockAnthropic::start().await;
    for source in ["paste", "command", "history", "timeline"] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("docs/plan one.PDF", "%PDF-1.7\nPRIVATE_DATA");
        let mut host = test_host(&f).await;
        let draft = match source {
            "command" => "/attach \"docs/plan one.PDF\"",
            "paste" => "'docs/plan one.PDF'",
            _ => "docs/plan one.PDF",
        };
        match source {
            "history" => {
                host.state.composer.record_prompt(draft);
                key(&mut host, KeyCode::Up, KeyModifiers::NONE).await;
            }
            "timeline" => host.unsent_rewind_prompt(draft),
            _ => {
                host.handle_terminal_event(Event::Paste(draft.into())).await;
            }
        }
        assert_eq!(host.state.composer.text(), draft, "{source}");
        fork_picker::draw(&mut host, 82, 20);
        let history = host.state.composer.history().to_vec();
        let id = host.session_id;
        host.execute_effect(Effect::ReviewAttachment(id)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(
            host.state.attachment_review_key().as_deref(),
            Some("Ctrl+X -")
        );
        review_path(&mut host).await;
        assert!(
            matches!(host.state.overlay, Overlay::AttachmentReview(_)),
            "{source}: {}",
            fork_picker::draw(&mut host, 82, 20)
        );
        assert!(!format!("{:?}", host.state.overlay).contains("plan one.PDF"));
        assert!(host.awaiting_confirmation_frame());
        confirm_path(&mut host).await;
        assert!(!host.state.has_files(), "key arrived before paint");
        for (w, h) in [(2, 1), (33, 12), (84, 5)] {
            let short = fork_picker::draw(&mut host, w, h);
            assert!(!short.contains("Ctrl+Y") && !short.contains("plan one.PDF"));
            confirm_path(&mut host).await;
            assert!(!host.state.has_files(), "{source} {w}x{h}");
        }
        let complete = fork_picker::draw(&mut host, 82, 20);
        for label in [
            "Review attachment",
            "docs/plan one.PDF",
            "application/pdf",
            "Ctrl+Y Read and stage",
        ] {
            assert!(complete.contains(label), "{source}: {complete}");
        }
        assert!(!complete.contains("PRIVATE_DATA"));
        host.handle_terminal_event(Event::Resize(83, 20)).await;
        confirm_path(&mut host).await;
        assert!(!host.state.has_files());
        fork_picker::draw(&mut host, 83, 20);
        key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::CONTROL,
                kind,
            )))
            .await;
        }
        assert!(!host.state.has_files());
        assert_eq!(host.state.composer.text(), draft);
        confirm_path(&mut host).await;
        assert!(
            host.state.overlay.is_none() && host.state.picker_barrier,
            "{source}"
        );
        assert_eq!(
            host.state.file_labels().collect::<Vec<_>>(),
            [("PDF", "plan one.PDF")]
        );
        key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(!host.state.busy && host.state.has_files());
        assert!(host.state.composer.is_empty());
        assert_eq!(host.state.composer.history(), history);
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_rejects_replaced_files_drafts_batches_and_owners() {
    let provider = MockAnthropic::start().await;
    for changed in [
        "file", "batch", "draft", "undo", "cursor", "epoch", "focus", "escape", "paste", "archive",
        "ignored", "policy", "model", "bad type",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let draft = "picked.pdf";
        f.write_workspace_file(
            draft,
            if changed == "bad type" {
                "Not a PDF"
            } else {
                "%PDF-1.7\n"
            },
        );
        let mut host = test_host(&f).await;
        host.state.handle_paste(draft);
        review_path(&mut host).await;
        assert!(
            fork_picker::draw(&mut host, 92, 24).contains("Ctrl+Y Read"),
            "{changed}"
        );
        match changed {
            "file" => {
                std::fs::rename(f.workspace.join(draft), f.workspace.join("old.pdf")).unwrap();
                f.write_workspace_file(draft, "%PDF-1.7\n");
            }
            "batch" => host
                .state
                .pending_files
                .append(&f.workspace.join(draft))
                .unwrap(),
            "draft" => host.state.composer.set_text(draft),
            "undo" => {
                host.state.composer.insert_str("X");
                host.state.composer.undo_edit(false);
            }
            "cursor" => {
                host.state.composer.move_left();
            }
            "epoch" => host.state.transcript_epoch += 1,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "escape" => key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            "paste" => {
                host.handle_terminal_event(Event::Paste("later".into()))
                    .await;
            }
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "ignored" => f.write_workspace_file(".ignore", "picked.pdf\n"),
            "policy" => f.write_global_config("[permissions]\nread = 'deny'\n"),
            "model" => host.state.model_id = "other".into(),
            "bad type" => {}
            _ => unreachable!(),
        }
        let batch = host.state.pending_files.batch_id();
        if matches!(changed, "focus" | "escape") {
            assert!(host.state.overlay.is_none() && host.state.picker_barrier);
        } else {
            confirm_path(&mut host).await;
        }
        assert_eq!(host.state.composer.text(), draft, "{changed}");
        assert_eq!(host.state.pending_files.batch_id(), batch, "{changed}");
        assert!(
            !host.state.busy && host.state.composer.history().is_empty(),
            "{changed}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_never_follows_hidden_protected_or_unavailable_paths() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let pdf = "%PDF-1.7\n";
    for name in [
        "plan.pdf",
        ".gone/plan.pdf",
        "secret.pdf",
        "credentials/p.pdf",
        "api-key.pdf",
        "tui-test-key.pdf",
        "omitted.pdf",
        "alias.pdf",
        "docs/report.pdf",
        "unsupported.wav",
    ] {
        f.write_workspace_file(name, pdf);
    }
    f.write_workspace_file(".ignore", "omitted.pdf\n");
    std::fs::hard_link(
        f.workspace.join("alias.pdf"),
        f.workspace.join("alias-two.pdf"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("plan.pdf", f.workspace.join("sym.pdf")).unwrap();
        symlink("docs", f.workspace.join("moved")).unwrap();
    }
    let oversized = std::fs::File::create(f.workspace.join("big.pdf")).unwrap();
    oversized
        .set_len(opencode_core::document::MAX_DOCUMENT_BYTES as u64 + 1)
        .unwrap();
    drop(oversized);
    let mut host = test_host(&f).await;
    for name in [
        "missing.pdf",
        ".gone/plan.pdf",
        "secret.pdf",
        "credentials/p.pdf",
        "api-key.pdf",
        "tui-test-key.pdf",
        "omitted.pdf",
        "alias.pdf",
        "sym.pdf",
        "moved/report.pdf",
        "big.pdf",
        "unsupported.wav",
        "/attach plan.pdf\n",
        "/attach \"plan.pdf\" \"plan.pdf\"",
        "plan.pdf\t",
        "/attach plan.pdf\r",
        "docs/../plan.pdf",
        "../plan.pdf",
        "./plan.pdf",
        "https://host.invalid/plan.pdf",
        "/attach C:\\plan.pdf",
        "plan\u{200b}.pdf",
        "plan\u{202e}.pdf",
    ] {
        host.state.composer.set_text(name);
        fork_picker::draw(&mut host, 100, 20);
        review_path(&mut host).await;
        assert!(
            host.state.overlay.is_none() && !host.state.has_files(),
            "{name:?}"
        );
        assert_eq!(host.state.composer.text(), name);
    }
    let literal = format!("\"{}\"", f.workspace.join("plan.pdf").display());
    host.state.composer.set_text(&literal);
    fork_picker::draw(&mut host, 100, 20);
    review_path(&mut host).await;
    assert!(host.state.overlay.is_none() && !host.state.has_files());
    assert_eq!(host.state.composer.text(), literal);
    for action in ["read", "glob"] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config(&format!("[permissions]\n{action}='deny'\n"));
        f.write_workspace_file("denied.pdf", pdf);
        let mut host = test_host(&f).await;
        host.state.handle_paste("denied.pdf");
        review_path(&mut host).await;
        assert!(
            host.state.overlay.is_none() && !host.state.has_files(),
            "{action}"
        );
        assert!(host.state.pending_permission.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_respects_custom_leaders_history_and_competing_shortcuts() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("pick.pdf", "%PDF-1.7\n");
    let mut host = test_host(&f).await;
    host.state.composer.record_prompt("pick.pdf");
    host.state.composer.set_text("still working");
    key(&mut host, KeyCode::Up, KeyModifiers::NONE).await;
    assert_eq!(host.state.composer.text(), "pick.pdf");
    assert!(host.state.picker_barrier);
    fork_picker::draw(&mut host, 90, 22);
    assert!(host.state.composer.has_recall_draft());
    review_path(&mut host).await;
    assert!(host.state.overlay.is_none());
    fork_picker::draw(&mut host, 90, 22);
    key(&mut host, KeyCode::Down, KeyModifiers::NONE).await;
    assert_eq!(host.state.composer.text(), "still working");
    assert!(host.state.picker_barrier);
    assert!(fork_picker::draw(&mut host, 90, 22).contains("still working"));
    host.state.composer.set_text("pick.pdf");
    host.state.keymap = serde_json::from_str(r#"{"leader":"f11"}"#).unwrap();
    assert_eq!(host.state.attachment_review_key().as_deref(), Some("F11 -"));
    key(&mut host, KeyCode::F(11), KeyModifiers::NONE).await;
    key(&mut host, KeyCode::Char('-'), KeyModifiers::NONE).await;
    assert!(matches!(host.state.overlay, Overlay::AttachmentReview(_)));
    key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    fork_picker::draw(&mut host, 90, 22);
    host.state.keymap = serde_json::from_str(r#"{"input.buffer.home":"<leader>-"}"#).unwrap();
    assert!(host.state.attachment_review_key().is_none());
    review_path(&mut host).await;
    assert_eq!(host.state.composer.cursor(), 0);
    assert!(host.state.overlay.is_none() && !host.state.has_files());
    assert_eq!(host.state.composer.text(), "pick.pdf");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_keeps_typed_words_and_discards_only_the_confirmed_paste() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        image::RgbaImage::new(2, 2)
            .save(f.workspace.join("pic one.png"))
            .unwrap();
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(10);
        let prefix = "look at 界e\u{301} ";
        let paste = "\"pic one.png\"";
        let draft = format!("{prefix}{paste}");
        type_into(&mut host.state, prefix);
        host.handle_terminal_event(Event::Paste(paste.into())).await;
        assert_eq!(host.state.composer.text(), draft);
        assert!(!host.state.has_files());
        review_path(&mut host).await;
        let screen = fork_picker::draw(&mut host, 60, 20);
        assert!(screen.contains("Review attachment"), "{screen}");
        assert!(screen.contains("Keeps prompt") && screen.contains("pic one.png"));
        assert!(!screen.contains("look at"));
        key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        fork_picker::draw(&mut host, 60, 20);
        assert_eq!(host.state.composer.text(), draft);
        assert!(!host.state.has_files());
        review_path(&mut host).await;
        assert!(fork_picker::draw(&mut host, 60, 20).contains("Ctrl+Y Read"));
        confirm_path(&mut host).await;
        assert!(host.state.has_files() && !host.state.busy);
        assert_eq!(host.state.composer.cursor(), prefix.chars().count());
        assert_eq!(host.state.composer.text(), prefix);
        assert!(host.state.composer.plain_queue_input());
        let projected: String = host.state.editor_layout(60).preview.chars.iter().collect();
        assert_eq!(projected, format!("{prefix}[Image 1]"));
        assert!(host.state.composer.history().is_empty());
        // Undo still reaches the preceding space, and neither direction
        // can recover the staged path or erase the attachment.
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), prefix.trim_end());
        for _ in 0..2 {
            host.state.composer.undo_edit(true);
            assert_eq!(host.state.composer.text(), prefix);
            assert!(host.state.has_files());
        }
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_never_guesses_a_paste_boundary_or_a_joined_filename() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for name in ["picked.pdf", "look at picked.pdf", "look atpicked.pdf"] {
        f.write_workspace_file(name, "%PDF-1.7\n");
    }
    for source in [
        "history",
        "generated",
        "pasted",
        "selection",
        "marked",
        "undo",
        "caret",
        "edit",
        "native",
        "control",
        "formatted",
        "command",
        "secret",
        "unseparated",
        "nested",
        "worker",
        "partial",
    ] {
        let mut host = test_host(&f).await;
        match source {
            "history" => {
                host.state.composer.record_prompt("look at ");
                key(&mut host, KeyCode::Up, KeyModifiers::NONE).await;
            }
            "generated" => host.state.composer.set_text("look at "),
            "pasted" => host.state.handle_paste("look at "),
            "selection" => {
                type_into(&mut host.state, "look at x");
                host.state.composer.select_drag(8..9, true);
            }
            "marked" => {
                type_into(&mut host.state, "look at ");
                host.state.composer.note_file(5, "at", false);
            }
            "command" => type_into(&mut host.state, "/diff "),
            "secret" => type_into(&mut host.state, "password "),
            "unseparated" => type_into(&mut host.state, "look at"),
            _ => type_into(&mut host.state, "look at "),
        }
        match source {
            "native" => host.state.handle_paste_from("picked.pdf", false),
            "control" => host.state.handle_paste("pick\x07ed.pdf"),
            "formatted" => host.state.handle_paste("\x1b[31mpicked.pdf\x1b[0m"),
            "nested" => host.state.handle_paste("/attach picked.pdf"),
            _ => host.state.handle_paste("picked.pdf"),
        }
        match source {
            "undo" => {
                host.state.composer.undo_edit(false);
                host.state.composer.undo_edit(true);
            }
            "edit" => {
                host.state.composer.insert_char('x');
                host.state.composer.backspace();
            }
            "caret" => {
                host.state.composer.move_left();
                host.state.composer.move_right();
            }
            "partial" => host.state.composer.select_drag(8..18, true),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            _ => {}
        }
        let draft = host.state.composer.text();
        assert!(draft.ends_with("picked.pdf"), "{source}: {draft:?}");
        assert!(
            crate::tui::attachments::Selection::capture(&host.state, host.session_id).is_none(),
            "{source}"
        );
        review_path(&mut host).await;
        assert!(
            host.state.overlay.is_none() && !host.state.has_files(),
            "{source}"
        );
        assert_eq!(host.state.composer.text(), draft, "{source}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_checks_the_pasted_tail_again_before_consuming_it() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "undo",
        "changed",
        "edit",
        "bad bytes",
        "focus",
        "batch",
        "cancel",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let pdf = if reason == "bad bytes" {
            "Not PDF"
        } else {
            "%PDF-1.7\n"
        };
        f.write_workspace_file("picked.pdf", pdf);
        f.write_workspace_file("prior.pdf", "%PDF-1.7\n");
        let mut host = test_host(&f).await;
        host.state
            .pending_files
            .append(&f.workspace.join("prior.pdf"))
            .unwrap();
        type_into(&mut host.state, "look at ");
        host.state.handle_paste("picked.pdf");
        review_path(&mut host).await;
        assert!(
            fork_picker::draw(&mut host, 90, 28).contains("Keeps prompt"),
            "{reason}"
        );
        match reason {
            "undo" => {
                host.state.composer.undo_edit(false);
                host.state.composer.undo_edit(true);
            }
            "edit" => host.state.composer.insert_char('X'),
            "changed" => f.write_workspace_file("picked.pdf", "%PDF-1.7\nchanged"),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "batch" => host
                .state
                .pending_files
                .append(&f.workspace.join("prior.pdf"))
                .unwrap(),
            "cancel" => key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            _ => {}
        }
        let draft = host.state.composer.text();
        assert!(draft.starts_with("look at picked.pdf"));
        let batch = host.state.pending_files.batch_id();
        if matches!(host.state.overlay, Overlay::AttachmentReview(_)) {
            confirm_path(&mut host).await;
        }
        assert_eq!(host.state.composer.text(), draft, "{reason}");
        assert_eq!(host.state.pending_files.batch_id(), batch, "{reason}");
        assert!(host.state.composer.history().is_empty() && !host.state.busy);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn attachment_review_preserves_verified_labels_and_refuses_detached_ones() {
    let provider = MockAnthropic::start().await;
    for reason in ["reflow", "previews", "removed", "replaced", "removed early"] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("prior.pdf", "%PDF-1.7\n");
        image::RgbaImage::new(2, 2)
            .save(f.workspace.join("img.png"))
            .unwrap();
        let mut host = test_host(&f).await;
        let id = host.session_id;
        submit_draft(&mut host, "/attach prior.pdf").await;
        host.state.view.image_previews = reason == "previews";
        host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
        type_into(&mut host.state, "look at ");
        if reason == "removed early" {
            assert!(host.state.pending_files.remove(0));
        }
        host.state.handle_paste("img.png");
        if reason == "removed" {
            assert!(host.state.pending_files.remove(0));
        }
        review_path(&mut host).await;
        if reason.starts_with("removed") {
            assert!(
                host.state.overlay.is_none() && !host.state.has_files(),
                "{reason}"
            );
            assert_eq!(host.state.composer.text(), "look at img.png");
            continue;
        }
        assert!(
            fork_picker::draw(&mut host, 90, 28).contains("Keeps prompt"),
            "{reason}"
        );
        if reason == "replaced" {
            assert!(host.state.pending_files.remove(0));
            host.state
                .pending_files
                .append(&f.workspace.join("prior.pdf"))
                .unwrap();
            confirm_path(&mut host).await;
            assert_eq!(host.state.pending_files.iter().len(), 1);
            assert_eq!(host.state.composer.text(), "look at img.png");
            continue;
        }
        host.handle_terminal_event(Event::Resize(42, 12)).await;
        confirm_path(&mut host).await;
        assert_eq!(host.state.pending_files.iter().len(), 1);
        assert!(fork_picker::draw(&mut host, 42, 12).contains("Ctrl+Y Read"));
        confirm_path(&mut host).await;
        assert_eq!(host.state.composer.text(), "look at ");
        assert_eq!(host.state.composer.cursor(), 8);
        assert_eq!(
            host.state.file_labels().collect::<Vec<_>>(),
            [("PDF", "prior.pdf"), ("image", "img.png")]
        );
        let shown = |width| {
            host.state
                .editor_layout(width)
                .preview
                .chars
                .iter()
                .collect::<String>()
        };
        if reason == "previews" {
            assert!(host.state.can_preview_images());
            assert_eq!(shown(44), "look at ");
            assert!(crate::tui::render::fits_prompt_images(
                &host.state,
                ratatui::layout::Rect::new(0, 0, 90, 28)
            ));
        } else {
            assert_eq!(shown(10), "look at ");
            assert_eq!(shown(42), "[PDF 1]look at [Image 2]");
            assert_eq!(shown(90), "[PDF 1]look at [Image 2]");
        }
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn image_and_document_paths_require_direct_input_before_reading() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("plan one.pdf", "%PDF-1.7\n");
    std::fs::write(f.workspace.join("image.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let mut host = test_host(&f).await;
    for name in ["image.png", "plan one.pdf"] {
        let cmd = format!("/attach \"{name}\"");
        for source in ["paste", "tail", "prefix", "generated", "cursor", "epoch"] {
            host.state.close_overlay();
            host.state.composer.clear();
            match source {
                "paste" => host.state.handle_paste(&cmd),
                "tail" => {
                    type_into(&mut host.state, "/attach ");
                    host.state.handle_paste(&cmd[8..]);
                }
                "prefix" => {
                    host.state.handle_paste("/at");
                    type_into(&mut host.state, &cmd[3..]);
                }
                "generated" => host.state.composer.set_text(&cmd),
                _ => {
                    type_into(&mut host.state, &cmd);
                    if source == "cursor" {
                        host.state.composer.move_left();
                    } else {
                        host.state.transcript_epoch += 1;
                    }
                }
            }
            assert_eq!(host.state.composer.text(), cmd, "{source}");
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(!host.state.has_files(), "{source} with {name}");
            assert_eq!(host.state.composer.text(), cmd, "{source}");
            assert!(!host.state.busy && host.state.composer.history().is_empty());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn synthetic_or_recalled_attachment_paths_neither_stage_nor_send() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("plan.pdf", "%PDF-1.7\n");
    let mut host = test_host(&f).await;
    let cmd = "/attach plan.pdf";
    host.submit_initial(cmd).await;
    host.submit_piped(cmd.to_owned(), cmd.len()).await;
    assert!(host.state.composer.history().is_empty());
    assert!(host.state.composer.is_empty());
    assert!(!host.state.busy && !host.state.has_files());
    host.state.composer.record_prompt(cmd);
    host_key_plain(&mut host, KeyCode::Up).await;
    // The interactive filter skips slash commands. A programmatic recall
    // can show the same path, but cannot grant authority to read it.
    assert!(host.state.composer.is_empty());
    assert!(host.state.composer.history_prev());
    assert_eq!(host.state.composer.text(), cmd);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), cmd);
    assert!(!host.state.busy && !host.state.has_files());
    assert!(provider.turn_requests().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    for text in [
        "I typed /attach plan.pdf",
        "/attach.png",
        "/attachments plan.pdf",
        "/attach/file",
    ] {
        assert!(crate::tui::attachments::attachment_command(text).is_none());
    }
    provider.shutdown();
}

#[tokio::test]
async fn selected_file_checks_the_same_owner_edit_kind_cursor_and_batch_at_dispatch() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("plan.pdf", "%PDF-1.7\n");
    let file = f.workspace.join("image.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    let mut host = test_host(&f).await;
    let id = host.session_id;
    for kind in [
        "retyped",
        "path",
        "batch",
        "cursor",
        "kind",
        "owner",
        "focus",
        "workspace",
        "archive",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        type_into(&mut host.state, "/attach plan.pdf");
        repeat(&mut host);
        let mut effects = press_key(&mut host.state, KeyCode::Enter);
        assert!(
            matches!(&effects[..], [Effect::AttachFile { .. }]),
            "{kind}"
        );
        assert!(!format!("{effects:?}").contains("plan.pdf"));
        let mut effect = effects.pop().unwrap();
        match kind {
            "retyped" | "path" => {
                host.state.composer.clear();
                type_into(
                    &mut host.state,
                    if kind == "path" {
                        "/attach image.png"
                    } else {
                        "/attach plan.pdf"
                    },
                );
            }
            "batch" => host.state.pending_files.append(&file).unwrap(),
            "cursor" => {
                host.state.composer.move_left();
            }
            "kind" => {
                let Effect::AttachFile {
                    session,
                    command,
                    batch,
                } = effect
                else {
                    unreachable!()
                };
                effect = Effect::AttachRecording {
                    session,
                    command,
                    batch,
                };
            }
            "owner" => host.state.transcript_epoch += 1,
            "focus" => host.state.directory_blurred = true,
            "workspace" => host.state.workspace_root = f.workspace.join("foreign"),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(id, true)
                .unwrap(),
            _ => unreachable!(),
        }
        let draft = host.state.composer.text();
        let batch = host.state.pending_files.batch_id();
        host.execute_effect(effect).await;
        assert_eq!(host.state.composer.text(), draft, "{kind}");
        assert_eq!(host.state.pending_files.batch_id(), batch, "{kind}");
        assert_eq!(host.state.has_files(), kind == "batch", "{kind}");
        if kind == "batch" {
            assert!(host.state.pending_files.remove(0));
        }
        if kind == "archive" {
            host.runtime
                .repository
                .set_session_archived(id, false)
                .unwrap();
        }
        host.state.directory_blurred = false;
        host.state.workspace_root = host.runtime.workspace_root.clone();
    }
    host.state.composer.clear();
    type_into(&mut host.state, "/atta");
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/attach ");
    submit_draft(&mut host, "plan.pdf").await;
    submit_draft(&mut host, "/attach image.png").await;
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "plan.pdf"), ("image", "image.png")]
    );
    assert!(!host.state.busy);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn recordings_stay_in_order_and_survive_stash_missing_files_and_incompatible_routes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    std::fs::create_dir_all(f.workspace.join("private")).unwrap();
    for (name, bytes) in [
        ("voice note.wav", WAVE),
        ("movie.webm", VIDEO),
        ("plan.pdf", &b"%PDF-1.7\n"[..]),
    ] {
        let path = f.workspace.join("private").join(name);
        std::fs::write(&path, bytes).unwrap();
        let command = format!("/attach \"private/{name}\"");
        submit_draft(&mut host, &command).await;
        assert!(
            host.state.composer.is_empty(),
            "{}",
            rendered_screen(&host.state)
        );
        assert!(host.state.composer.history().is_empty());
        repeat(&mut host);
        std::fs::remove_file(&path).unwrap();
    }
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [
            ("audio", "voice note.wav"),
            ("video", "movie.webm"),
            ("PDF", "plan.pdf")
        ]
    );
    let shown = fork_picker::draw(&mut host, 138, 32);
    assert!(
        shown.contains("voice note.wav") && shown.contains("movie.webm"),
        "{shown}"
    );
    assert!(!shown.contains("private/") && !shown.contains("UklG") && !shown.contains("GkXf"));
    submit_draft(&mut host, "Discuss them.").await;
    assert!(host.state.composer.history().is_empty() && !host.state.busy);
    assert_eq!(host.state.composer.text(), "Discuss them.");
    assert!(rendered_screen(&host.state).contains("cannot accept that audio"));
    host.state.stash_draft();
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.restore_stash(0);
    assert_eq!(host.state.composer.text(), "Discuss them.");
    assert!(
        matches!(host.state.pending_files.iter().next(),Some(UserAttachment::Recording(file)) if file.data==encode_base64(WAVE))
    );
    assert!(
        matches!(host.state.pending_files.iter().nth(1),Some(UserAttachment::Recording(file)) if file.data==encode_base64(VIDEO))
    );
    rules(&mut host.state, RecordingInput::Audio);
    assert!(!host.state.files_compatible());
    rules(&mut host.state, RecordingInput::AudioVideo);
    assert!(host.state.files_compatible());
    fork_picker::draw(&mut host, 138, 32);
    assert!(!host.state.picker_barrier);
    // A catalog-only capability cannot authorize the running endpoint.
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Discuss them.");
    assert!(host.state.composer.history().is_empty());
    assert_eq!(host.state.pending_files.iter().len(), 3);
    assert!(provider.turn_requests().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn recordings_require_a_direct_owner_and_never_submit_stale_drafts() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    std::fs::write(f.workspace.join("sound.wav"), WAVE).unwrap();
    let attach = "/attach sound.wav";
    host.submit_initial(attach).await;
    assert!(!host.state.has_files());
    host.state.handle_paste(attach);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(!host.state.has_files());
    host.state.composer.clear();
    type_into(&mut host.state, attach);
    repeat(&mut host);
    let mut pending = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(&pending[..], [Effect::AttachRecording { .. }]));
    assert!(!format!("{pending:?}").contains("sound.wav"));
    host.state.composer.set_text("different");
    host.execute_effect(pending.pop().unwrap()).await;
    assert!(!host.state.has_files() && host.state.composer.text() == "different");
    host.state.composer.clear();
    submit_draft(&mut host, attach).await;
    assert!(host.state.has_files());
    repeat(&mut host);
    let batch = host.state.pending_files.batch_id();
    type_into(&mut host.state, "listen");
    repeat(&mut host);
    let mut effects = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(&effects[..], [Effect::SendRecordings(_)]));
    assert!(!format!("{effects:?}").contains("listen"));
    type_into(&mut host.state, " later");
    host.execute_effect(effects.pop().unwrap()).await;
    host.execute_effect(Effect::SendPrompt("synthetic".into()))
        .await;
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert_eq!(host.state.composer.text(), "listen later");
    assert!(!host.state.busy && host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn recording_history_and_gallery_expose_only_sanitized_metadata_without_a_decoder() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let message = Message::new(
        row.id,
        Role::User,
        vec![
            MessagePart::recording(
                "audio/wav",
                encode_base64(WAVE),
                Some("../../private/voice.wav".into()),
            ),
            MessagePart::recording(
                "video/webm",
                encode_base64(VIDEO),
                Some("https://private/video?hidden".into()),
            ),
            // A forged recording in an old database must never opt into image decoding.
            MessagePart::recording("image/png", encode_base64(VIDEO), None),
        ],
        1,
    );
    host.state.begin_session(&row, &[message]);
    host.state.view.session_images = true;
    let shown = fork_picker::draw(&mut host, 130, 30);
    for label in [
        "[audio: voice.wav]",
        "[video: video.webm]",
        "[recording: recording]",
    ] {
        assert!(shown.contains(label), "{label} {shown}");
    }
    assert!(!shown.contains("private") && !shown.contains("UklG") && !shown.contains("GkXf"));
    for entry in 0..host.state.transcript.len() {
        assert!(host.state.media_history.sent_image(entry).is_none());
    }
    submit_draft(&mut host, "/media").await;
    for (mime, title) in [
        ("unknown", ""),
        ("video/webm", "Video recording"),
        ("audio/wav", "Audio recording"),
    ] {
        let Overlay::Media(menu) = &host.state.overlay else {
            panic!("expected media viewer")
        };
        let item = menu.item().unwrap();
        assert_eq!(item.mime, mime);
        assert!(matches!(menu.preview, Preview::Metadata));
        assert!(host.state.preview_source(item).is_none());
        let shown = fork_picker::draw(&mut host, 132, 34);
        assert!(shown.contains(mime) && shown.contains(title), "{shown}");
        assert!(!shown.contains("private") && !shown.contains("UklG") && !shown.contains("GkXf"));
        host_key_plain(&mut host, KeyCode::Left).await;
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    // Reclaiming an old attachment slot must not turn generated chips into
    // exportable user text, even if the source is no longer available.
    host.state.media_history = Default::default();
    let visible = crate::tui::export::VisibleText::new(&host.state);
    let mut prompts = 0;
    for (index, entry) in host.state.transcript.iter().enumerate() {
        if matches!(entry, TranscriptEntry::User { .. }) {
            prompts += 1;
            assert!(visible.part(index).is_none());
        }
    }
    assert_eq!(prompts, 3);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn recording_attach_needs_a_fresh_physical_selection_or_explicit_completion() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    std::fs::write(f.workspace.join("clip.webm"), VIDEO).unwrap();
    for kind in [
        "short", "tail", "cursor", "owner", "stale", "slash", "palette",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        match kind {
            "short" => {
                host.state.handle_paste("/at");
                type_into(&mut host.state, "tach clip.webm");
            }
            "tail" => {
                type_into(&mut host.state, "/attach clip.");
                host.state.handle_paste("webm");
            }
            "slash" => {
                type_into(&mut host.state, "/atta");
                host_key_plain(&mut host, KeyCode::Tab).await;
                assert_eq!(host.state.composer.text(), "/attach ");
                type_into(&mut host.state, "clip.webm");
            }
            "palette" => {
                host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
                host.state.handle_paste("attach");
                let screen = fork_picker::draw(&mut host, 130, 30);
                assert!(
                    screen.contains("Attach an image, PDF, audio or video"),
                    "{screen}"
                );
                host_key_plain(&mut host, KeyCode::Enter).await;
                assert_eq!(host.state.composer.text(), "/attach ");
                type_into(&mut host.state, "clip.webm");
            }
            _ => type_into(&mut host.state, "/attach clip.webm"),
        }
        if kind == "cursor" {
            host.state.composer.move_left();
        }
        if kind == "owner" {
            host.state.transcript_epoch += 1;
        }
        repeat(&mut host);
        let effects = press_key(&mut host.state, KeyCode::Enter);
        if kind == "stale" {
            assert!(matches!(
                effects.as_slice(),
                [Effect::AttachRecording { .. }]
            ));
            host.state.composer.clear();
            type_into(&mut host.state, "/attach clip.webm");
        }
        for effect in effects {
            host.execute_effect(effect).await;
        }
        if matches!(kind, "slash" | "palette") {
            assert_eq!(
                host.state.file_labels().next(),
                Some(("video", "clip.webm")),
                "{kind}"
            );
            repeat(&mut host);
            assert!(host.state.pending_files.remove(0));
        } else {
            assert!(!host.state.has_files(), "{kind}");
            assert_eq!(host.state.composer.text(), "/attach clip.webm", "{kind}");
        }
    }
    assert!(!host.state.busy && provider.turn_requests().is_empty());
    provider.shutdown();
}
