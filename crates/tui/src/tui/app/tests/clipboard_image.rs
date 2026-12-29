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
async fn image_paste_warnings_never_suggest_copying_the_chat_instead() {
    for (profile, expected) in [
        (r#"{}"#, Some("Ctrl+X Y")),
        (r#"{"leader":"f11"}"#, Some("F11 Y")),
        (r#"{"messages.copy":"<leader>y"}"#, None),
        (r#"{"leader":"none"}"#, None),
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let verify = |text: &str| {
            for key in ["Ctrl+X Y", "F11 Y"] {
                assert_eq!(
                    text.contains(key),
                    expected == Some(key),
                    "{profile} in {text}"
                );
            }
        };
        host.submit_initial("/paste-image").await;
        let initial = fork_picker::draw(&mut host, 132, 30);
        assert!(initial.contains("to read the clipboard"));
        verify(&initial);
        host.state.composer.set_text("/paste-image bad");
        assert!(host.state.typed_paste_image(true).unwrap().is_empty());
        let malformed = fork_picker::draw(&mut host, 132, 30);
        assert!(malformed.contains("Use /paste-image alone"));
        verify(&malformed);
        host.state.composer.set_text("/paste-image");
        host.state.prepare_image_command(false);
        assert!(host.state.typed_paste_image(true).unwrap().is_empty());
        let copied = fork_picker::draw(&mut host, 132, 30);
        assert!(copied.contains("Type /paste-image"));
        verify(&copied);
        host.state.composer.clear();
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_type(&mut host, "paste-image").await;
        let Overlay::Palette(menu) = &host.state.overlay else {
            unreachable!()
        };
        let row = &menu.rows[0];
        assert_eq!(row.shortcut_hint(&host.state), expected.unwrap_or_default());
        verify(&row.live_hint(&host.state));
        assert!(host.active_clipboard.is_none() && host.copy_review.is_none());
    }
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

use crate::tui::clipboard::image::Paste;
use zeroize::Zeroizing;

fn native(state: &mut AppState) -> Vec<Effect> {
    state.handle_key(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
        Instant::now(),
    )
}

async fn requested(host: &mut Host, paste: Paste) -> Background {
    let command = native(&mut host.state);
    assert_eq!(
        command,
        [Effect::PasteClipboard(host.session_id)],
        "draft {:?}, popup {}, barrier {}",
        host.state.composer.text(),
        host.state.overlay.is_completion(),
        host.state.clipboard_barrier
    );
    host.read_clipboard(host.session_id, None, move |_| async move { Ok(paste) });
    assert!(host.active_clipboard.is_some());
    let msg = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(msg, Background::Clipboard { .. }));
    msg
}

async fn native_text(host: &mut Host, text: &str) -> Background {
    requested(host, Paste::Text(Zeroizing::new(text.into()))).await
}

fn reveal(host: &mut Host) -> String {
    let screen = super::fork_picker::draw(host, 106, 27);
    assert!(!host.state.clipboard_barrier);
    screen
}

#[tokio::test]
async fn explicit_native_paste_stages_at_the_cursor_after_model_and_draft_validation() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("ab");
    press_key(&mut host.state, KeyCode::Left);
    set_rules(
        &mut host.state,
        InputMedia {
            images: Some(Default::default()),
            ..Default::default()
        },
    );
    assert!(host.state.clipboard_image_limit().is_err());
    let first = native_text(&mut host, "你好\n🍋").await;
    host.handle_background(first).await;
    assert_eq!(host.state.composer.text(), "a你好\n🍋b");
    assert!(host.state.clipboard_barrier);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(native(&mut host.state).is_empty());
    assert!(host.state.composer.history().is_empty());
    super::fork_picker::draw(&mut host, 21, 6);
    assert!(host.state.clipboard_barrier);
    // TestBackend records the trailing cell of each wide glyph as a blank.
    let screen = reveal(&mut host);
    assert!(
        screen.contains("a你 好 ") && screen.contains("🍋 b"),
        "{screen}"
    );
    host.state.composer.select_all();
    let msg = native_text(&mut host, "text only").await;
    host.handle_background(msg).await;
    assert_eq!(host.state.composer.text(), "text only");
    assert!(reveal(&mut host).contains("text only"));
    let msg = requested(&mut host, Paste::Image(image())).await;
    host.handle_background(msg).await;
    assert!(!host.state.has_files());
    reveal(&mut host);
    set_rules(&mut host.state, InputMedia::default());
    let msg = requested(&mut host, Paste::Image(image())).await;
    host.handle_background(msg).await;
    assert!(host.state.has_files());
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(reveal(&mut host).contains("text only"));
    assert!(!press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn native_paste_invalidates_on_queued_actions_and_late_owner_selection_and_file_changes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep");
    for key in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('v')] {
        let pending = native_text(&mut host, "do not insert").await;
        let modifiers = if key == KeyCode::Char('v') {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        assert!(host.interrupt_clipboard(&Event::Key(KeyEvent::new(key, modifiers))));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        host.handle_background(pending).await;
        assert!(!reveal(&mut host).contains("do not insert"));
    }
    let msg = native_text(&mut host, "old cursor").await;
    press_key(&mut host.state, KeyCode::Left);
    host.handle_background(msg).await;
    reveal(&mut host);
    host.state.composer.select_all();
    let msg = native_text(&mut host, "old selection").await;
    host.state.composer.deselect();
    host.handle_background(msg).await;
    reveal(&mut host);
    let msg = native_text(&mut host, "old files").await;
    host.state
        .pending_files
        .append_clipboard_image(image())
        .unwrap();
    host.handle_background(msg).await;
    reveal(&mut host);
    let msg = native_text(&mut host, "old runtime").await;
    host.checkout_owner = Arc::new(());
    host.handle_background(msg).await;
    reveal(&mut host);
    let msg = native_text(&mut host, "old session").await;
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    host.handle_background(msg).await;
    reveal(&mut host);
    host.read_clipboard(host.session_id, None, |_| async {
        panic!("archived owner")
    });
    assert!(host.active_clipboard.is_none());
    assert_eq!(host.state.composer.text(), "keep");
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn native_paste_never_launders_a_command_via_undo_stash_or_a_fresh_enter() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for command in ["/new", "/paste-image", "!pwd", "   /cd src"] {
        host.state.composer.clear();
        let msg = native_text(&mut host, command).await;
        host.handle_background(msg).await;
        reveal(&mut host);
        assert!(host.state.composer.clipboard_command());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        host.state.composer.undo_edit(false);
        assert!(host.state.composer.is_empty());
        host.state.composer.undo_edit(true);
        assert!(host.state.composer.clipboard_command());
        host.state.stash_draft();
        assert!(host.state.composer.is_empty());
        host.state.restore_stash(0);
        assert!(host.state.composer.clipboard_command());
        reveal(&mut host);
        assert!(!host.state.picker_barrier);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), command);
        let draft = host.state.composer.take_accepted_steer(command.to_owned());
        assert!(!draft.portable());
        assert!(host.state.composer.history().is_empty());
        assert!(host.state.overlay.is_none());
    }
    host.state.composer.clear();
    type_into(&mut host.state, "/cd ");
    assert!(host.state.accepts_directory_paste());
    let msg = native_text(&mut host, "src").await;
    host.handle_background(msg).await;
    reveal(&mut host);
    assert_eq!(host.state.composer.text(), "/cd src");
    assert!(!host.state.composer.clipboard_command());
    assert!(!press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn clipboard_shortcuts_need_a_keyboard_press_and_a_current_explicit_command() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for (modifiers, kind) in [
        (KeyModifiers::CONTROL, KeyEventKind::Repeat),
        (KeyModifiers::CONTROL, KeyEventKind::Release),
        (
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            KeyEventKind::Press,
        ),
        (
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            KeyEventKind::Press,
        ),
    ] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('v'), modifiers, kind);
        assert!(!host
            .state
            .handle_key(key, Instant::now())
            .contains(&Effect::PasteClipboard(host.session_id)));
    }
    host.state.composer.clear();
    host.state.handle_paste("/paste-image");
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert_eq!(host.state.composer.text(), "/paste-image");
    host.state.composer.clear();
    for stale in [true, false] {
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host.state.handle_paste("paste-image");
        assert!(native(&mut host.state).is_empty());
        let Overlay::Palette(menu) = &host.state.overlay else {
            panic!("palette expected")
        };
        assert_eq!(menu.rows[menu.selected].title, "Paste image from clipboard");
        super::fork_picker::draw(&mut host, 106, 27);
        if stale {
            host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
        }
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        if stale {
            assert!(host.state.composer.is_empty());
        } else {
            assert_eq!(host.state.composer.text(), "/paste-image");
            assert_eq!(
                press_key(&mut host.state, KeyCode::Enter),
                [Effect::PasteImage {
                    session: host.session_id,
                    slash: true
                }]
            );
        }
    }
    assert!(host.active_clipboard.is_none());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn native_paste_refuses_credentials_including_a_value_split_at_insertion() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "PASTE_TEST",
            "NOLEAK-2345",
            EnvSecretScope::Project,
        )
        .unwrap();
    for (draft, text) in [
        ("", "/secret name value"),
        ("", "/connect unsafe"),
        ("", "NOLEAK-2345"),
        ("NOLEAK-", "2345"),
    ] {
        host.state.composer.set_text(draft);
        let msg = native_text(&mut host, text).await;
        host.handle_background(msg).await;
        assert_eq!(host.state.composer.text(), draft);
        let screen = reveal(&mut host);
        assert!(screen.contains("may be sensitive") && !screen.contains(text));
        assert!(host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn native_command_remains_inert_when_exposed_by_an_edit_to_recalled_prose() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("explain ");
    let msg = native_text(&mut host, "/new").await;
    host.handle_background(msg).await;
    reveal(&mut host);
    assert!(!host.state.composer.clipboard_command());
    assert_eq!(
        host.state.composer.take_prompt().as_deref(),
        Some("explain /new")
    );
    assert!(host.state.composer.history_prev());
    host.state.composer.replace_token(0, 8, "");
    assert_eq!(host.state.composer.text(), "/new");
    assert!(host.state.composer.clipboard_command());
    for key in [KeyCode::Enter, KeyCode::F(8)] {
        assert!(press_key(&mut host.state, key).is_empty());
    }
    assert_eq!(host.state.composer.text(), "/new");
    assert_eq!(host.state.composer.history(), ["explain /new"]);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn explore_keeps_foreground_clipboard_but_never_acquires_live_navigation_or_a_stale_route() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mode = AgentMode::Explore;
    host.runner.set_mode(AgentMode::Explore);
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    assert_eq!(row.mode, AgentMode::Explore);
    assert!(!host.live_owner_matches(&row));
    assert!(host.foreground_owner_matches(&row));
    let first = pending(&mut host, false).await;
    host.handle_background(first).await;
    assert!(host.state.has_files());
    let msg = native_text(&mut host, "allowed").await;
    host.handle_background(msg).await;
    assert_eq!(host.state.composer.text(), "allowed");
    reveal(&mut host);
    let msg = native_text(&mut host, "stale").await;
    host.runtime
        .repository
        .set_session_agent(id, Some("changed"))
        .unwrap();
    host.handle_background(msg).await;
    assert!(!host.foreground_owner_matches(&row));
    assert_eq!(host.state.composer.text(), "allowed");
    blocked(&mut host);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn only_full_replacement_releases_a_native_command_and_undo_restores_its_guard() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for delete in [true, false] {
        let msg = native_text(&mut host, "/new").await;
        host.handle_background(msg).await;
        reveal(&mut host);
        host.state.composer.replace_token(3, 4, "x");
        assert!(host.state.composer.clipboard_command());
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), "/new");
        let composer = &mut host.state.composer;
        composer.select_all();
        if delete {
            assert!(composer.backspace() && composer.is_empty());
        } else {
            composer.insert_char('/');
        }
        composer.undo_edit(false);
        assert_eq!(composer.text(), "/new");
        assert!(composer.clipboard_command());
        composer.undo_edit(true);
        let expected = if delete { "" } else { "/" };
        assert_eq!(composer.text(), expected);
        type_into(&mut host.state, if delete { "/new" } else { "new" });
        assert_eq!(host.state.composer.text(), "/new");
        assert!(!host.state.composer.clipboard_command());
        assert_eq!(
            press_key(&mut host.state, KeyCode::Enter),
            [Effect::NewSession]
        );
        assert!(host.state.composer.is_empty());
    }
    let msg = native_text(&mut host, "!pwd").await;
    host.handle_background(msg).await;
    reveal(&mut host);
    host.state.composer.select_all();
    host.state.composer.insert_str("replacement");
    let draft = host
        .state
        .composer
        .take_accepted_steer("replacement".into());
    assert!(!draft.portable());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn newlines_and_leader_keys_cannot_activate_a_pasted_command() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for code in [KeyCode::Enter, KeyCode::Char('j')] {
        host.state.composer.clear();
        let msg = native_text(&mut host, "/goal first").await;
        host.handle_background(msg).await;
        reveal(&mut host);
        let key = KeyEvent::new(code, KeyModifiers::CONTROL);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text(), "/goal first\n");
        assert!(host.state.composer.clipboard_command());
        assert!(host.state.composer.goal_id().is_none());
        assert!(host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
                Instant::now()
            )
            .is_empty());
        assert!(host.state.leader_pending() && host.state.composer.clipboard_command());
        assert!(host.state.composer.goal_id().is_none());
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        let expected = if code == KeyCode::Enter {
            "/goal first\n"
        } else {
            "/goal first\n\n"
        };
        assert_eq!(host.state.composer.text(), expected);
        assert!(host.state.composer.clipboard_command());
        assert!(host.state.composer.goal_id().is_none());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(host.state.composer.history().is_empty() && host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn native_colored_text_uses_the_same_private_value_and_command_checks_after_decoding() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "PASTE_TEST",
            "NOLEAK-2345",
            EnvSecretScope::Project,
        )
        .unwrap();
    for (draft, label, after) in [
        ("", "/new", ""),
        ("NOLEAK-", "2345", "NOLEAK-"),
        ("short ", "red paste", "short red paste"),
    ] {
        host.state.composer.set_text(draft);
        let msg = requested(&mut host, Paste::Styled(Zeroizing::new(label.into()))).await;
        host.handle_background(msg).await;
        assert_eq!(host.state.composer.text(), after);
        assert!(!reveal(&mut host).contains("NOLEAK-2345"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
