//! Exercise the real composer and host, injecting the clipboard at the
//! OS boundary. No platform clipboard function is called by these tests.
use super::*;
use crate::cli::attachments::ClipboardImage;
use crossterm::event::KeyEventKind;
use opencode_core::{
    document::{MAX_MESSAGE_IMAGES, MAX_MESSAGE_IMAGE_BYTES},
    InputMedia,
};
use std::num::NonZeroUsize;

fn image() -> ClipboardImage {
    let mut output = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 1, image::Rgba([12, 34, 56, 255]))
        .write_to(&mut output, image::ImageFormat::Png)
        .unwrap();
    ClipboardImage::from_png(output.get_ref()).unwrap()
}

fn shortcut(state: &mut AppState) -> Vec<Effect> {
    let now = Instant::now();
    assert!(state
        .handle_key(
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            now
        )
        .is_empty());
    state.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE), now)
}

fn set_rules(state: &mut AppState, media: InputMedia) {
    let model = state.displayed_model().to_owned();
    state
        .catalog_models
        .iter_mut()
        .find(|entry| entry.id == model)
        .unwrap()
        .input_media = Some(media);
}

async fn pending(host: &mut Host, slash: bool) -> Background {
    host.start_clipboard(host.session_id, slash, |limit| async move {
        assert!(limit > 0 && limit <= MAX_MESSAGE_IMAGE_BYTES);
        Ok(image())
    });
    assert!(host.active_clipboard.is_some());
    let msg = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(msg, Background::Clipboard { .. }));
    msg
}

fn blocked(host: &mut Host) {
    host.start_clipboard(host.session_id, false, |_| async {
        panic!("clipboard must remain untouched")
    });
    assert!(host.active_clipboard.is_none());
}

#[tokio::test]
async fn only_explicit_enter_or_leader_reads_clipboard_and_never_auto_sends() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    assert!(host.active_clipboard.is_none());
    host.handle_terminal_event(Event::Paste("/paste-image".into()))
        .await;
    assert!(host.active_clipboard.is_none());
    assert_eq!(host.state.composer.text(), "/paste-image");
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    // Ordinary bracketed text paste deliberately does not open a popup.
    assert!(host.state.overlay.is_none());
    host.state.composer.clear();
    type_into(&mut host.state, "/paste-i");
    assert!(matches!(host.state.overlay, Overlay::Slash { .. }));
    assert!(press_key(&mut host.state, KeyCode::Tab).is_empty());
    assert_eq!(host.state.composer.text(), "/paste-image");
    assert_eq!(
        press_key(&mut host.state, KeyCode::Enter),
        [Effect::PasteImage {
            session,
            slash: true
        }]
    );
    let reply = pending(&mut host, true).await;
    host.handle_background(reply).await;
    assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
    assert_eq!(
        host.state.file_labels().next(),
        Some(("image", "clipboard.png"))
    );
    assert!(!format!("{:?}", host.state.pending_files).contains("iVBOR"));
    assert!(!rendered_screen(&host.state).contains("iVBOR"));
    submit_draft(&mut host, "/detach all").await;
    assert!(!host.state.has_files());
    type_into(&mut host.state, "/paste-image");
    assert_eq!(
        press_key(&mut host.state, KeyCode::Enter),
        [Effect::PasteImage {
            session,
            slash: true
        }]
    );
    host.state.composer.set_text("/paste-image file:///private");
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "/paste-image file:///private");
    host.state.composer.set_text("keep the draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    assert_eq!(
        shortcut(&mut host.state),
        [Effect::PasteImage {
            session,
            slash: false
        }]
    );
    let reply = pending(&mut host, false).await;
    host.handle_background(reply).await;
    assert_eq!(host.state.composer.text(), "keep the draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(!host.state.busy && provider.turn_requests().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(session)
        .unwrap()
        .is_empty());
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_ne!(host.session_id, session);
    assert!(!host.state.has_files());
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, session);
    assert!(host.state.has_files());
    assert!(provider.turn_requests().is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let messages = host.runtime.repository.load_messages(session).unwrap();
    assert!(messages
        .iter()
        .any(|m| m.parts.iter().any(
            |p| matches!(p, MessagePart::Image {name:Some(name),..} if name == "clipboard.png")
        )));
    assert!(!host.state.has_files());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn cancelled_or_late_reads_cannot_overtake_edits_approvals_or_another_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("note");
    let first = pending(&mut host, false).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
    assert!(host.active_clipboard.is_none() && !host.state.busy);
    let second = pending(&mut host, false).await;
    host.handle_background(first).await;
    assert!(host.active_clipboard.is_some() && !host.state.has_files());
    host.handle_terminal_event(Event::Paste(" edited".into()))
        .await;
    host.handle_background(second).await;
    assert_eq!(host.state.composer.text(), "note edited");
    assert!(!host.state.has_files());
    let reply = pending(&mut host, false).await;
    host.state.composer.insert_char('!');
    host.handle_background(reply).await;
    assert_eq!(host.state.composer.text(), "note edited!");
    assert!(!host.state.has_files());
    let reply = pending(&mut host, false).await;
    let before = host.state.model_id.clone();
    host.state.model_id = "different".into();
    host.handle_background(reply).await;
    assert!(!host.state.has_files());
    host.state.model_id = before;
    let reply = pending(&mut host, false).await;
    host.job_seq += 1;
    host.handle_background(reply).await;
    assert!(!host.state.has_files());
    let reply = pending(&mut host, false).await;
    host.state.open_help();
    host.handle_background(reply).await;
    assert!(!host.state.has_files());
    host.state.close_overlay();
    let reply = pending(&mut host, false).await;
    host.state.present_secret_request(PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        call_id: "env".into(),
        created_at: 1,
        name: "TEST_KEY".into(),
        reason: None,
        scope: EnvSecretScope::Project,
    });
    host.handle_background(reply).await;
    assert!(!host.state.has_files());
    blocked(&mut host);
    host.state.clear_secret_requests();
    let reply = pending(&mut host, false).await;
    let previous = host.session_id;
    host.new_session();
    assert_ne!(host.session_id, previous);
    host.handle_background(reply).await;
    assert!(!host.state.has_files() && host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn admission_refuses_busy_workers_shells_overlays_and_model_or_message_limits() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.busy = true;
    blocked(&mut host);
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    blocked(&mut host);
    host.state.worker_parent = None;
    host.state.user_shell = UserShell::Editing;
    blocked(&mut host);
    host.state.user_shell = UserShell::Off;
    host.state.open_help();
    blocked(&mut host);
    host.state.close_overlay();
    host.state
        .composer
        .set_text("/secret PRIVATE shouldn't-echo");
    blocked(&mut host);
    assert!(host.state.composer.rejected_setup);
    assert!(!rendered_screen(&host.state).contains("shouldn't-echo"));
    host.state.composer.clear();
    set_rules(
        &mut host.state,
        InputMedia {
            images: Some(Default::default()),
            ..Default::default()
        },
    );
    blocked(&mut host);
    set_rules(
        &mut host.state,
        InputMedia {
            max_encoded_image_bytes: NonZeroUsize::new(12),
            ..Default::default()
        },
    );
    blocked(&mut host);
    set_rules(
        &mut host.state,
        InputMedia {
            max_encoded_image_bytes: NonZeroUsize::new(512),
            max_images: NonZeroUsize::new(1),
            ..Default::default()
        },
    );
    assert_eq!(host.state.clipboard_image_limit(), Ok(384));
    let reply = pending(&mut host, false).await;
    set_rules(
        &mut host.state,
        InputMedia {
            images: Some(Default::default()),
            ..Default::default()
        },
    );
    host.handle_background(reply).await;
    assert!(!host.state.has_files());
    set_rules(
        &mut host.state,
        InputMedia {
            max_images: NonZeroUsize::new(1),
            ..Default::default()
        },
    );
    host.state
        .pending_files
        .append_clipboard_image(image())
        .unwrap();
    blocked(&mut host);
    set_rules(&mut host.state, InputMedia::default());
    for _ in 1..MAX_MESSAGE_IMAGES {
        host.state
            .pending_files
            .append_clipboard_image(image())
            .unwrap();
    }
    blocked(&mut host);
    assert!(host
        .state
        .pending_files
        .append_clipboard_image(image())
        .is_err());
    assert_eq!(host.state.pending_files.iter().len(), MAX_MESSAGE_IMAGES);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn startup_prompt_cannot_authorize_clipboard_access() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for input in [
        "/paste-image",
        "  /paste-image   ",
        "/PASTE-IMAGE",
        "/paste-image extra",
    ] {
        host.submit_initial(input).await;
        assert!(host.active_clipboard.is_none());
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert!(!host.state.busy && provider.turn_requests().is_empty());
    }
    assert!(rendered_screen(&host.state).contains("to read the clipboard"));
    provider.shutdown();
}
