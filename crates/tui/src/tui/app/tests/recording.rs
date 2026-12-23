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
