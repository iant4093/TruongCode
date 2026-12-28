use super::*;
use crate::tui::fork_picker::{Picker, STALE};
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::{agent::UserAttachment, encode_base64, PermissionAction, PermissionRequest};

pub(super) fn draw(host: &mut Host, width: u16, height: u16) -> String {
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

fn menu(host: &Host) -> &Picker {
    let Overlay::Fork(menu) = &host.state.overlay else {
        panic!("expected fork picker")
    };
    menu
}

fn seed(host: &mut Host, prompts: Vec<Vec<MessagePart>>) -> Vec<Message> {
    let id = host.session_id;
    let mut messages = Vec::new();
    for (i, parts) in prompts.into_iter().enumerate() {
        messages.push(Message::new(id, Role::User, parts, (i * 2 + 1) as i64));
        messages.push(Message::text(
            id,
            Role::Assistant,
            format!("answer {}", i + 1),
            (i * 2 + 2) as i64,
        ));
    }
    let repo = &host.runtime.repository;
    for message in &messages {
        repo.append_message(message).unwrap();
    }
    let row = repo.get_session(id).unwrap().unwrap();
    host.state.begin_session(&row, &messages);
    messages
}

fn two_prompts(host: &mut Host) -> Vec<Message> {
    seed(
        host,
        vec![
            vec![MessagePart::text("first prompt")],
            vec![MessagePart::text("second prompt")],
        ],
    )
}

async fn preview(host: &mut Host, number: usize) {
    host_key(host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste(&format!("#{number}"));
    assert_eq!(menu(host).current().unwrap().number, number);
    draw(host, 110, 26);
    host_key_plain(host, KeyCode::Enter).await;
    assert!(menu(host).preview.is_some(), "{:?}", menu(host).warning);
}

fn confirm_key() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
}

fn arm(host: &mut Host) -> Effect {
    assert!(draw(host, 110, 26).contains("Ctrl+Y fork"));
    host.state
        .handle_key(confirm_key(), Instant::now())
        .pop()
        .unwrap()
}

#[tokio::test]
async fn saved_session_destination_keeps_the_draft_if_a_committed_fork_has_changed() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = two_prompts(&mut host);
    let db = host.runtime.repository.clone();
    let source = db.get_session(host.session_id).unwrap().unwrap();
    let fork = db
        .fork_session_copy_through(&source, None, "Saved fork", None, false)
        .unwrap()
        .session;
    let messages = db.load_messages(fork.id).unwrap();
    let changed = db
        .update_session_title(fork.id, "changed after copy")
        .unwrap();
    host.state.composer.set_text("kept after copy");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    assert!(!host.open_saved_fork(&source, fork, &messages, true).await);
    assert_eq!(host.session_id, source.id);
    assert_eq!(host.state.composer.text(), "kept after copy");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(draw(&mut host, 112, 26).contains("The fork was saved"));
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert_eq!(db.load_messages(source.id).unwrap(), original);
    assert_eq!(db.get_session(changed.id).unwrap().unwrap(), changed);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_session_destination_rechecks_the_route_before_numbered_and_reviewed_forks() {
    let provider = MockAnthropic::start().await;
    for numbered in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let original = two_prompts(&mut host);
        let source = host.session_id;
        let db = host.runtime.repository.clone();
        let draft = if numbered {
            "/fork 1"
        } else {
            "original draft"
        };
        host.state.composer.set_text(draft);
        let cursor = host.state.composer.cursor();
        let action = if numbered {
            press_key(&mut host.state, KeyCode::Enter).pop().unwrap()
        } else {
            workspace_shortcut(&mut host, 'b').await;
            preview(&mut host, 2).await;
            arm(&mut host)
        };
        let path = fixture.paths.model_catalog.as_ref().unwrap();
        let catalog = std::fs::read_to_string(path).unwrap();
        let changed = format!("{catalog}\n[[providers]]\nid='anthropic'\nkind='anthropic'\nbase_url='http://127.0.0.1:1/private'\napi_key_env='PRIVATE_ENV'\n");
        std::fs::write(path, changed).unwrap();
        host.execute_effect(action).await;
        assert_eq!(host.session_id, source);
        assert_eq!(host.state.composer.text(), draft);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(source).unwrap(), original);
        std::fs::write(path, catalog).unwrap();
        if numbered {
            host_key_plain(&mut host, KeyCode::Enter).await;
        } else {
            assert!(menu(&host).preview.is_none());
            preview(&mut host, 2).await;
            let fresh = arm(&mut host);
            host.execute_effect(fresh).await;
        }
        assert_ne!(host.session_id, source);
        assert_eq!(db.list_sessions().unwrap().len(), 2);
        if !numbered {
            assert_eq!(host.state.composer.text(), "second prompt");
            host.load_session(source).await;
            assert_eq!(host.state.composer.text(), draft);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn first_prompt_becomes_an_unsent_editable_draft_in_a_new_empty_tab() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = two_prompts(&mut host);
    let source = host.session_id;
    host.state.composer.record_prompt("first prompt");
    host.state.composer.record_prompt("second prompt");
    submit_draft(&mut host, "/fork").await;
    let screen = draw(&mut host, 110, 26);
    assert!(screen.contains("Fork session") && screen.contains("Full session"));
    assert!(screen.find("#2  second prompt").unwrap() < screen.find("#1  first prompt").unwrap());
    assert!(!format!("{:?}", host.state.overlay).contains("first prompt"));
    host_key_plain(&mut host, KeyCode::End).await;
    draw(&mut host, 1, 1);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).preview.is_none());
    draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        menu(&host).preview.as_ref().unwrap().before,
        Some(original[0].id)
    );
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, source);
    draw(&mut host, 30, 6);
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, source);
    let screen = draw(&mut host, 110, 26);
    assert!(
        screen.contains("Fork before prompt #1?") && screen.contains("unsent draft"),
        "{screen}"
    );
    let mut repeated = confirm_key();
    repeated.kind = KeyEventKind::Repeat;
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, source);
    let action = arm(&mut host);
    host.execute_effect(action).await;
    let fork = host.session_id;
    assert_ne!(fork, source);
    assert!(host
        .runtime
        .repository
        .load_messages(fork)
        .unwrap()
        .is_empty());
    assert_eq!(
        host.runtime.repository.load_messages(source).unwrap(),
        original
    );
    assert_eq!(host.state.composer.text(), "first prompt");
    assert!(host.state.composer.history().is_empty());
    assert!(host.state.overlay.is_none());
    host_type(&mut host, " edited").await;
    host.load_session(source).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(
        host.state.composer.history(),
        ["first prompt", "second prompt"]
    );
    host.load_session(fork).await;
    assert_eq!(host.state.composer.text(), "first prompt edited");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_restores_stored_media_without_paths_and_parks_the_original_tab_input() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let pdf = encode_base64(b"%PDF-1.7\noriginal contents\n%%EOF");
    let png = encode_base64(b"\x89PNG\r\n\x1a\nbody");
    let messages = seed(
        &mut host,
        vec![
            vec![MessagePart::text("first prompt")],
            vec![
                MessagePart::text("revisit\r\nquestion"),
                MessagePart::document(
                    "application/pdf",
                    &pdf,
                    Some("../../missing/report.pdf".into()),
                ),
                MessagePart::image("image/png", &png, Some(r"C:\elsewhere\screen.png".into())),
            ],
            vec![MessagePart::text("skip later turns")],
        ],
    );
    fixture.write_workspace_file("report.pdf", "%PDF-1.7\nwrong-workspace-file");
    fixture.write_workspace_file("my-draft.pdf", "%PDF-1.7\noriginal draft");
    submit_draft(&mut host, "/attach my-draft.pdf").await;
    host.state.composer.record_prompt("first prompt");
    host.state.composer.record_prompt("skip later turns");
    host.state.composer.set_text("unsaved work");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'b').await;
    host_type(&mut host, "revisit").await;
    assert_eq!(menu(&host).current().unwrap().before, Some(messages[2].id));
    draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = draw(&mut host, 110, 26);
    assert!(
        screen.contains("2 files")
            && screen.contains("PDF · report.pdf")
            && screen.contains("Image · screen.png"),
        "{screen}"
    );
    assert!(
        !screen.contains("JVBER") && !screen.contains("iVBOR") && !screen.contains("elsewhere")
    );
    let action = arm(&mut host);
    host.execute_effect(action).await;
    let fork = host.session_id;
    assert_ne!(fork, source);
    let stored = host.runtime.repository.load_messages(fork).unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored
        .iter()
        .zip(&messages)
        .all(|(a, b)| a.parts == b.parts && a.id != b.id));
    assert_eq!(host.state.composer.text(), "revisit\nquestion");
    assert_eq!(host.state.composer.history(), ["first prompt"]);
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "report.pdf"), ("image", "screen.png")]
    );
    assert!(
        matches!(host.state.pending_files.iter().next(),Some(UserAttachment::Document(file)) if file.data==pdf)
    );
    assert!(
        matches!(host.state.pending_files.iter().nth(1),Some(UserAttachment::Image(file)) if file.data==png)
    );
    host.load_session(source).await;
    assert_eq!(host.state.composer.text(), "unsaved work");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "my-draft.pdf")]
    );
    host.load_session(fork).await;
    assert_eq!(host.state.pending_files.iter().len(), 2);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mini_view_scopes_prompt_choices_and_supports_attachment_only_restoration() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(2);
    let source = host.session_id;
    seed(
        &mut host,
        vec![
            vec![MessagePart::text("older hidden prompt")],
            vec![MessagePart::document(
                "application/pdf",
                encode_base64(b"%PDF-1.4\nfile"),
                None,
            )],
        ],
    );
    workspace_shortcut(&mut host, 'b').await;
    assert_eq!(menu(&host).rows.len(), 2);
    assert!(menu(&host).limited);
    assert!(!draw(&mut host, 110, 26).contains("older hidden prompt"));
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(menu(&host).current().unwrap().number, 2);
    draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host, 110, 26).contains("Attachments only"));
    let action = arm(&mut host);
    host.execute_effect(action).await;
    assert_ne!(host.session_id, source);
    assert_eq!(
        host.runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .len(),
        2
    );
    assert!(host.state.composer.is_empty());
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "document.pdf")]
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_requires_the_current_session_snapshot_and_fresh_visible_consent() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = two_prompts(&mut host);
    let source = host.session_id;
    host.state.composer.set_text("draft still here");
    workspace_shortcut(&mut host, 'b').await;
    preview(&mut host, 2).await;
    let stale = arm(&mut host);
    host.state.handle_paste("/undo\n");
    host.execute_effect(stale).await;
    assert!(menu(&host).preview.is_none());
    assert_eq!(host.session_id, source);
    preview(&mut host, 2).await;
    let stale = arm(&mut host);
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host.execute_effect(stale).await;
    assert!(menu(&host).preview.is_none());
    preview(&mut host, 2).await;
    let stale = arm(&mut host);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: source,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    host.execute_effect(stale).await;
    assert!(host.state.pending_permission.is_some());
    assert!(!matches!(host.state.overlay, Overlay::Fork(_)));
    host.state.pending_permission = None;
    workspace_shortcut(&mut host, 'b').await;
    preview(&mut host, 2).await;
    let stale = arm(&mut host);
    let mut modified = original[2].clone();
    modified.parts = vec![MessagePart::text("unexpected replacement")];
    host.runtime.repository.save_message(&modified).unwrap();
    host.execute_effect(stale).await;
    assert_eq!(menu(&host).warning, Some(STALE));
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert_eq!(host.state.composer.text(), "draft still here");
    host_key_plain(&mut host, KeyCode::Esc).await;
    workspace_shortcut(&mut host, 'b').await;
    preview(&mut host, 1).await;
    let stale = arm(&mut host);
    host.new_session();
    let newer = host.session_id;
    two_prompts(&mut host);
    workspace_shortcut(&mut host, 'b').await;
    preview(&mut host, 1).await;
    host.execute_effect(stale).await;
    assert_eq!(host.session_id, newer);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 2);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn blocked_controls_private_parts_and_invalid_stored_files_never_make_an_editable_fork() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let valid = MessagePart::document("application/pdf", encode_base64(b"%PDF-1.4\nok"), None);
    let malformed = MessagePart::image("image/png", "bm90LXBuZw==", Some("local.png".into()));
    seed(
        &mut host,
        vec![
            vec![MessagePart::text("/undo")],
            vec![MessagePart::text(" !echo not-a-shell")],
            vec![MessagePart::text("contains tui-test-key")],
            vec![MessagePart::text("bad\u{202e}direction")],
            vec![
                MessagePart::text("bad role"),
                MessagePart::tool_result("id", "read", "private", false, false),
            ],
            vec![MessagePart::text("steer <background-result>hidden")],
            vec![MessagePart::text("x".repeat(64 * 1024 + 1))],
            vec![MessagePart::text("review broken image"), malformed],
            vec![valid; 9],
        ],
    );
    workspace_shortcut(&mut host, 'b').await;
    assert_eq!(menu(&host).rows.len(), 10);
    assert!(menu(&host)
        .rows
        .iter()
        .all(|row| !row.label.contains("tui-test-key") && !row.label.contains("private")));
    for n in 1..=9 {
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host.state.handle_paste(&format!("#{n}"));
        assert_eq!(menu(&host).current().unwrap().number, n);
        draw(&mut host, 110, 26);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(menu(&host).preview.is_none() && menu(&host).warning.is_some());
        host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, source);
    }
    assert!(!host.state.has_files());
    assert!(host.state.composer.is_empty());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn revised_credentials_and_unsupported_media_do_not_restore_even_after_a_preview() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let catalog = std::fs::read_to_string(path).unwrap().replace(
        "max_output = 16384",
        "max_output = 16384\ninput_media = { images = [], pdf = \"unsupported\" }",
    );
    std::fs::write(path, catalog).unwrap();
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    seed(
        &mut host,
        vec![
            vec![MessagePart::text("current marker")],
            vec![MessagePart::document(
                "application/pdf",
                encode_base64(b"%PDF-1.7\nheader"),
                None,
            )],
        ],
    );
    workspace_shortcut(&mut host, 'b').await;
    host_key_plain(&mut host, KeyCode::Down).await;
    draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host)
        .warning
        .is_some_and(|text| text.contains("cannot accept")));
    preview(&mut host, 1).await;
    let stale = arm(&mut host);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "FORK_SECRET",
            "current marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    host.execute_effect(stale).await;
    assert!(menu(&host).warning.is_some());
    assert!(menu(&host).preview.is_none());
    assert!(!menu(&host)
        .rows
        .iter()
        .any(|row| row.label.contains("current marker")));
    assert_eq!(host.session_id, source);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn picker_preserves_cursor_replay_and_scroll_and_drops_stale_numeric_commands() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    seed(
        &mut host,
        vec![vec![MessagePart::text(format!(
            "{}end of draft",
            "many\n".repeat(45)
        ))]],
    );
    host.state.composer.set_text("/fork 1");
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.composer.set_text("do not discard me");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host.execute_effect(stale).await;
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    workspace_shortcut(&mut host, 'b').await;
    host.state.handle_paste("bad\nfilter");
    draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).preview.is_none());
    preview(&mut host, 1).await;
    draw(&mut host, 76, 17);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(menu(&host).offset > 0);
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(draw(&mut host, 76, 17).contains("end of draft"));
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "do not discard me");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.busy = true;
    workspace_shortcut(&mut host, 'b').await;
    assert!(host.state.overlay.is_none());
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    workspace_shortcut(&mut host, 'b').await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_restores_mixed_recordings_as_editable_metadata_and_keeps_the_precise_original_bytes()
{
    use crate::cli::attachments::recording_fixture::{VIDEO, WAVE};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let wave = encode_base64(WAVE);
    let video = encode_base64(VIDEO);
    let pdf = encode_base64(b"%PDF-1.7\n");
    let messages = seed(
        &mut host,
        vec![
            vec![MessagePart::text("first")],
            vec![
                MessagePart::text("revisit recording"),
                MessagePart::recording("audio/wav", &wave, Some("../../private/voice.wav".into())),
                MessagePart::document("application/pdf", &pdf, Some("summary.pdf".into())),
                MessagePart::recording("video/webm", &video, Some(r"C:\private\clip.webm".into())),
            ],
        ],
    );
    fixture.write_workspace_file("voice.wav", "must never read");
    fixture.write_workspace_file("clip.webm", "must never read");
    host.state.composer.set_text("source draft");
    workspace_shortcut(&mut host, 'b').await;
    host_type(&mut host, "revisit").await;
    assert_eq!(menu(&host).current().unwrap().before, Some(messages[2].id));
    draw(&mut host, 116, 29);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let denied = draw(&mut host, 116, 29);
    assert!(
        denied.contains("This model cannot accept the saved files"),
        "{denied}"
    );
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "source draft");
    assert!(!host.state.has_files());
    // Advertise input support only on the local mock runner, never
    // change the endpoint or submit the edited draft to a provider.
    host.runtime
        .model
        .input_media
        .get_or_insert_with(Default::default)
        .recordings = Some(opencode_core::RecordingInput::AudioVideo);
    host.rebuild_runner();
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = draw(&mut host, 116, 29);
    for label in [
        "3 files",
        "Audio · voice.wav",
        "Video · clip.webm",
        "PDF · summary.pdf",
    ] {
        assert!(screen.contains(label), "{screen}");
    }
    for hidden in ["private/", "UklG", "GkXf", "must never read"] {
        assert!(!screen.contains(hidden), "{screen}");
    }
    let action = arm(&mut host);
    host.execute_effect(action).await;
    let fork = host.session_id;
    assert_ne!(source, fork);
    assert_eq!(host.state.composer.text(), "revisit recording");
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [
            ("audio", "voice.wav"),
            ("PDF", "summary.pdf"),
            ("video", "clip.webm")
        ]
    );
    assert!(
        matches!(&host.state.pending_files.iter().collect::<Vec<_>>()[..],
        [UserAttachment::Recording(a),UserAttachment::Document(d),UserAttachment::Recording(v)]
            if a.data==wave && d.data==pdf && v.data==video)
    );
    assert!(!host.state.files_compatible());
    host.load_session(source).await;
    assert_eq!(host.state.composer.text(), "source draft");
    host.load_session(fork).await;
    assert_eq!(host.state.pending_files.iter().len(), 3);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
