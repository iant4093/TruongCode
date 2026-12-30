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

async fn fork_press(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
        .await;
}

async fn open_saved_prompt(host: &mut Host, command: bool) {
    if command {
        for ch in "/fork".chars() {
            fork_press(host, KeyCode::Char(ch), KeyModifiers::NONE).await;
        }
        fork_press(host, KeyCode::Enter, KeyModifiers::NONE).await;
    } else {
        fork_press(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        fork_press(host, KeyCode::Char('b'), KeyModifiers::NONE).await;
    }
    assert!(matches!(host.state.overlay, Overlay::Fork(_)));
    fork_press(host, KeyCode::Down, KeyModifiers::NONE).await;
    draw(host, 110, 26);
    fork_press(host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(menu(host).preview.is_some(), "{:?}", menu(host).warning);
}

fn saved_media(host: &mut Host, text: &str) -> Vec<Message> {
    seed(
        host,
        vec![vec![
            MessagePart::text(text),
            MessagePart::document(
                "application/pdf",
                encode_base64(b"%PDF-1.7\nsaved contents\n%%EOF"),
                Some("../../elsewhere/report.pdf".into()),
            ),
            MessagePart::image(
                "image/png",
                encode_base64(b"\x89PNG\r\n\x1a\nbody"),
                Some(r"C:\outside\screen.png".into()),
            ),
        ]],
    )
}

#[tokio::test]
async fn reuse_here_stages_the_exact_reviewed_media_without_forking_or_sending() {
    let provider = MockAnthropic::start().await;
    for command in [true, false] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = (!command).then_some(6);
        let id = host.session_id;
        let original = saved_media(&mut host, "review this\r\nquestion");
        let repo = host.runtime.repository.clone();
        let saved = repo.get_session(id).unwrap().unwrap();
        f.write_workspace_file("report.pdf", "different file");
        open_saved_prompt(&mut host, command).await;
        let frame = draw(&mut host, 110, 26);
        for label in [
            "PDF · report.pdf",
            "Image · screen.png",
            "review this",
            "question",
            "R reuse here",
            "Ctrl+Y fork",
        ] {
            assert!(frame.contains(label), "{label} in {frame}");
        }
        assert!(
            !frame.contains("JVBER") && !frame.contains("elsewhere") && !frame.contains("outside")
        );
        fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(!host.state.has_files());
        let frame = draw(&mut host, 110, 26);
        for label in [
            "Reuse prompt #1 here?",
            "Nothing will be sent",
            "Ctrl+D reuse",
            "PDF · report.pdf",
            "Image · screen.png",
        ] {
            assert!(frame.contains(label), "{label} in {frame}");
        }
        assert!(!frame.contains("Ctrl+Y fork"));
        host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        fork_press(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_eq!(
            host.state.composer.text(),
            if command { "/fork" } else { "" }
        );
        assert!(!host.state.has_files());
        fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.overlay.is_none() && !host.state.busy);
        assert_eq!(host.state.composer.text(), "review this\nquestion");
        assert!(!host.state.composer.plain_queue_input());
        assert_eq!(
            host.state.file_labels().collect::<Vec<_>>(),
            [("PDF", "report.pdf"), ("image", "screen.png")]
        );
        let mut files = host.state.pending_files.iter();
        assert!(
            matches!(files.next(),Some(UserAttachment::Document(file)) if file.data==encode_base64(b"%PDF-1.7\nsaved contents\n%%EOF"))
        );
        assert!(
            matches!(files.next(),Some(UserAttachment::Image(file)) if file.data==encode_base64(b"\x89PNG\r\n\x1a\nbody"))
        );
        assert_eq!(host.session_id, id);
        assert_eq!(repo.list_sessions().unwrap(), [saved]);
        assert_eq!(repo.load_messages(id).unwrap(), original);
        assert!(repo.list_snapshots(id).unwrap().is_empty());
        assert_eq!(f.read_workspace_file("report.pdf"), "different file");
        assert!(host.turn_redo.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_does_not_credit_hidden_fork_prompt_rows_for_reuse() {
    use crate::tui::terminal_pane::Panel;
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        let text = format!("{}LAST", "x".repeat(280));
        let saved = saved_media(&mut host, &text);
        open_saved_prompt(&mut host, false).await;
        let (dock, _receiver) = Panel::docked_fixture();
        host.state.terminals = dock;
        let first = draw(&mut host, 112, 16);
        assert!(first.contains("PDF · report.pdf") && !first.contains("LAST"));
        assert!(
            !first.contains("R reuse here") && !menu(&host).reuse_ready(),
            "{first}"
        );
        fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        assert!(!menu(&host).confirming_reuse());
        fork_press(&mut host, KeyCode::PageDown, KeyModifiers::NONE).await;
        let last = draw(&mut host, 112, 16);
        assert!(
            last.contains("LAST") && last.contains("R reuse here"),
            "{last}"
        );
        assert!(host.state.terminals.shutdown().await);
        let whole = draw(&mut host, 112, 16);
        assert!(
            whole.contains("LAST") && whole.contains("R reuse here"),
            "{whole}"
        );
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            saved
        );
        assert!(!host.state.has_files() && host.state.composer.is_empty());
    }
}

#[tokio::test]
async fn reuse_here_requires_contiguous_text_and_label_pages_and_new_confirmation_after_resize() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let text = format!("{}last line", "review private lines\n".repeat(60));
    let rows = saved_media(&mut host, &text);
    open_saved_prompt(&mut host, true).await;
    fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
    assert!(!draw(&mut host, 30, 6).contains("R reuse here"));
    let first = draw(&mut host, 74, 18);
    assert!(first.contains("PDF · report.pdf") && !first.contains("R reuse here"));
    fork_press(&mut host, KeyCode::End, KeyModifiers::NONE).await;
    let last = draw(&mut host, 74, 18);
    assert!(
        last.contains("last line")
            && last.contains("Skipped rows")
            && !last.contains("R reuse here"),
        "{last}"
    );
    fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
    assert!(!draw(&mut host, 74, 18).contains("Ctrl+D reuse"));
    fork_press(&mut host, KeyCode::Home, KeyModifiers::NONE).await;
    for _ in 0..16 {
        let frame = draw(&mut host, 74, 18);
        if frame.contains("R reuse here") {
            break;
        }
        fork_press(&mut host, KeyCode::PageDown, KeyModifiers::NONE).await;
    }
    assert!(draw(&mut host, 74, 18).contains("R reuse here"));
    fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
    assert!(draw(&mut host, 74, 18).contains("Ctrl+D reuse"));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('d'),
            KeyModifiers::CONTROL,
            kind,
        )))
        .await;
    }
    assert!(!host.state.has_files());
    host.handle_terminal_event(Event::Resize(100, 22)).await;
    fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(!draw(&mut host, 100, 22).contains("Ctrl+D reuse"));
    fork_press(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(host.state.composer.text(), "/fork");
    assert!(!host.state.has_files());
    assert_eq!(
        host.runtime
            .repository
            .load_messages(host.session_id)
            .unwrap(),
        rows
    );
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reuse_here_checks_model_policy_saved_bytes_and_draft_ownership_at_confirmation() {
    let provider = MockAnthropic::start().await;
    for case in [
        "changed",
        "reverted",
        "mode",
        "model",
        "owner",
        "session",
        "epoch",
        "job",
        "draft",
        "retyped",
        "label",
        "busy",
        "policy",
        "protected",
        "paste",
        "permission",
        "focus",
        "cancel",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        let original = saved_media(&mut host, "a saved marker");
        open_saved_prompt(&mut host, true).await;
        assert!(draw(&mut host, 110, 26).contains("R reuse here"));
        fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        assert!(draw(&mut host, 110, 26).contains("Ctrl+D reuse"));
        let permission = Uuid::new_v4();
        match case {
            "changed" | "reverted" => {
                let mut changed = original[0].clone();
                let MessagePart::Document { data, .. } = &mut changed.parts[1] else {
                    panic!("PDF")
                };
                *data = encode_base64(b"%PDF-1.7\nother contents\n%%EOF");
                repo.save_message(&changed).unwrap();
                if case == "reverted" {
                    repo.save_message(&original[0]).unwrap();
                }
            }
            "mode" => host.state.mode = AgentMode::Plan,
            "model" => host.state.catalog_models.clear(),
            "owner" => host.checkout_owner = Arc::new(()),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            "job" => host.job_seq += 1,
            "draft" => host.state.composer.set_text("unrelated draft"),
            "retyped" => host.state.composer.set_text("/fork"),
            "label" => {
                let Overlay::Fork(menu) = &mut host.state.overlay else {
                    panic!("fork")
                };
                menu.preview.as_mut().unwrap().files.swap(0, 1);
            }
            "busy" => host.state.busy = true,
            "policy" => f.write_global_config("[permissions]\nread='deny'\n"),
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "FORK_PROTECTED",
                        "a saved marker",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("paste".into()))
                    .await;
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: permission,
                session_id: id,
                action: PermissionAction::Read,
                target: "note.txt".into(),
                description: None,
            }),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "cancel" => fork_press(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            _ => unreachable!(),
        }
        let before = repo.load_messages(id).unwrap();
        let draft = host.state.composer.text();
        fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        if case == "permission" {
            assert_eq!(
                host.state.pending_permission.as_ref().unwrap().request.id,
                permission
            );
        }
        assert_eq!(host.session_id, id, "{case}");
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert!(!host.state.has_files(), "{case}");
        assert_eq!(repo.list_sessions().unwrap().len(), 1, "{case}");
        assert_eq!(repo.load_messages(id).unwrap(), before, "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reuse_here_never_borrows_fork_effects_live_drafts_or_command_like_prompts() {
    let provider = MockAnthropic::start().await;
    for case in [
        "effect", "replaced", "draft", "slash", "shell", "context", "handoff", "plain",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let text = match case {
            "slash" => "ordinary\n/new",
            "shell" => "ordinary\n!echo unsafe",
            "context" => "see @private",
            "handoff" => "[Forwarded from chat 1] private",
            _ => "saved marker",
        };
        if case == "plain" {
            two_prompts(&mut host);
        } else {
            saved_media(&mut host, text);
        }
        match case {
            "effect" => {
                workspace_shortcut(&mut host, 'b').await;
                preview(&mut host, 1).await;
            }
            "replaced" => {
                for ch in "/fork".chars() {
                    fork_press(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
                }
                host.checkout_owner = Arc::new(());
                fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                preview(&mut host, 1).await;
            }
            "draft" => {
                host.state.composer.set_text("keep my draft");
                open_saved_prompt(&mut host, false).await;
            }
            _ => open_saved_prompt(&mut host, true).await,
        }
        let draft = host.state.composer.text();
        let screen = draw(&mut host, 110, 26);
        assert!(
            screen.contains("Ctrl+Y fork") && !screen.contains("R reuse here"),
            "{case} {screen}"
        );
        fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        assert!(!draw(&mut host, 110, 26).contains("Ctrl+D reuse"), "{case}");
        fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert!(!host.state.has_files(), "{case}");
        assert_eq!(
            host.runtime.repository.list_sessions().unwrap().len(),
            1,
            "{case}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reuse_here_media_only_waits_for_a_render_then_allows_a_fresh_send() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let pdf = encode_base64(b"%PDF-1.7\nunchanged\n%%EOF");
    let original = seed(
        &mut host,
        vec![vec![MessagePart::document(
            "application/pdf",
            &pdf,
            Some("report.pdf".into()),
        )]],
    );
    open_saved_prompt(&mut host, false).await;
    let first = draw(&mut host, 110, 26);
    assert!(first.contains("R reuse here") && first.contains("Attachments only"));
    fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
    assert!(draw(&mut host, 110, 26).contains("Ctrl+D reuse"));
    fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(host.state.composer.is_empty() && host.state.has_files() && !host.state.busy);
    assert_eq!(
        host.runtime
            .repository
            .load_messages(host.session_id)
            .unwrap(),
        original
    );
    assert!(provider.turn_requests().is_empty());
    let frame = draw(&mut host, 110, 26);
    assert!(
        frame.contains("report.pdf") && !frame.contains("JVBER"),
        "{frame}"
    );
    fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(host.state.busy);
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    let body = request_json(&requests[0]);
    let sent = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(sent["content"][0]["source"]["data"], pdf);
    assert!(!host.state.has_files());
    provider.shutdown();
}

#[tokio::test]
async fn reuse_here_only_stages_recordings_on_the_reviewed_capable_route() {
    use crate::cli::attachments::recording_fixture::{VIDEO, WAVE};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let id = host.session_id;
    let audio = encode_base64(WAVE);
    let video = encode_base64(VIDEO);
    let original = seed(
        &mut host,
        vec![vec![
            MessagePart::text("Explain the token budget in this recording"),
            MessagePart::recording("audio/wav", &audio, Some("../old/voice.wav".into())),
            MessagePart::recording("video/webm", &video, Some("clip.webm".into())),
        ]],
    );
    // A mock endpoint never receives these bytes. Keep its displayed
    // capabilities in sync with the runner, as a compatible route does.
    host.runtime
        .model
        .input_media
        .get_or_insert_with(Default::default)
        .recordings = Some(opencode_core::RecordingInput::AudioVideo);
    let model = &host.runtime.model;
    *host
        .state
        .catalog_models
        .iter_mut()
        .find(|m| m.id == model.id)
        .unwrap() = model.clone();
    host.rebuild_runner();
    open_saved_prompt(&mut host, true).await;
    let screen = draw(&mut host, 110, 26);
    assert!(
        screen.contains("R reuse here")
            && screen.contains("Audio · voice.wav")
            && screen.contains("Video · clip.webm"),
        "{screen}"
    );
    assert!(!screen.contains("../old") && !screen.contains("UklG"));
    fork_press(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
    assert!(draw(&mut host, 110, 26).contains("Ctrl+D reuse"));
    fork_press(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(
        matches!(&host.state.pending_files.iter().collect::<Vec<_>>()[..],
        [UserAttachment::Recording(a), UserAttachment::Recording(b)] if a.data==audio && b.data==video)
    );
    assert_eq!(host.runtime.repository.load_messages(id).unwrap(), original);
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

fn fork_cell(host: &mut Host, needle: &str) -> (u16, u16) {
    let page = draw(host, 110, 26);
    let (prefix, _) = page
        .split_once(needle)
        .unwrap_or_else(|| panic!("missing {needle} in {page}"));
    let at = ratatui::text::Span::raw(prefix).width() as u16;
    (at % 110, at / 110)
}

async fn fork_mouse(host: &mut Host, kind: MouseEventKind, (column, row): (u16, u16)) {
    host.handle_terminal_event(Event::Mouse(crossterm::event::MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

async fn fork_click(host: &mut Host, p: (u16, u16)) {
    use crossterm::event::MouseButton::Left;
    fork_mouse(host, MouseEventKind::Down(Left), p).await;
    fork_mouse(host, MouseEventKind::Up(Left), p).await;
}

#[tokio::test]
async fn fork_pointer_first_highlights_then_can_only_preview_the_repainted_choice() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        let rows = two_prompts(&mut host);
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("typed draft");
        host.state.view.mouse_capture = true;
        workspace_shortcut(&mut host, 'b').await;
        for (label, expected) in [
            ("Full session", None),
            ("#1  first prompt", Some(rows[0].id)),
        ] {
            let p = fork_cell(&mut host, label);
            fork_click(&mut host, p).await;
            assert!(menu(&host).preview.is_none() && !menu(&host).visible);
            assert_eq!(menu(&host).current().unwrap().before, expected);
            assert!(host.awaiting_confirmation_frame());
            fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(menu(&host).preview.is_none());
            let p = fork_cell(&mut host, &format!("› {label}"));
            fork_click(&mut host, p).await;
            assert!(menu(&host).preview.is_none());
            let p = fork_cell(&mut host, label);
            assert!(draw(&mut host, 110, 26).contains("Click again"));
            fork_click(&mut host, p).await;
            assert_eq!(menu(&host).preview.as_ref().unwrap().before, expected);
            fork_press(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
            let button = fork_cell(&mut host, "Ctrl+Y fork");
            fork_click(&mut host, button).await;
            fork_click(&mut host, button).await;
            assert_eq!(menu(&host).preview.as_ref().unwrap().before, expected);
            assert_eq!(host.session_id, session);
            fork_press(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
        }
        let cell = fork_cell(&mut host, "#1  first prompt");
        fork_mouse(&mut host, MouseEventKind::ScrollUp, cell).await;
        assert_eq!(menu(&host).current().unwrap().before, Some(rows[2].id));
        draw(&mut host, 110, 26);
        fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(
            menu(&host).preview.as_ref().unwrap().before,
            Some(rows[2].id)
        );
        fork_press(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert_eq!(host.state.composer.text(), "typed draft");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert_eq!(
            host.runtime.repository.load_messages(session).unwrap(),
            rows
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_pointer_rejects_interrupted_clicks_hidden_targets_and_stale_history() {
    use crossterm::event::MouseButton::Left;
    use MouseEventKind::{Down, Drag, Moved, Up};
    let provider = MockAnthropic::start().await;
    for change in [
        "drag",
        "movement",
        "other",
        "held",
        "press twice",
        "resize",
        "focus",
        "filter",
        "paste",
        "workspace",
        "epoch",
        "session",
        "mini",
        "history",
        "permission",
        "disabled",
        "busy",
        "modified",
        "unpainted",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        two_prompts(&mut host);
        host.state.composer.set_text("keep this text");
        host.state.view.mouse_capture = true;
        workspace_shortcut(&mut host, 'b').await;
        let p = fork_cell(&mut host, "#1  first prompt");
        let other = fork_cell(&mut host, "#2  second prompt");
        fork_click(&mut host, p).await;
        assert_eq!(menu(&host).current().unwrap().number, 1);
        if change != "unpainted" {
            draw(&mut host, 110, 26);
        }
        fork_mouse(&mut host, Down(Left), p).await;
        match change {
            "drag" => fork_mouse(&mut host, Drag(Left), p).await,
            "movement" => fork_mouse(&mut host, Moved, other).await,
            "held" => fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await,
            "press twice" => fork_mouse(&mut host, Down(Left), p).await,
            "resize" => {
                host.handle_terminal_event(Event::Resize(97, 21)).await;
                draw(&mut host, 97, 21);
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
                draw(&mut host, 110, 26);
            }
            "filter" => fork_press(&mut host, KeyCode::Char('p'), KeyModifiers::NONE).await,
            "paste" => {
                host.handle_terminal_event(Event::Paste("private\n".into()))
                    .await;
                draw(&mut host, 110, 26);
            }
            "workspace" => host.state.workspace_root.push("other"),
            "epoch" => host.state.transcript_epoch += 1,
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "mini" => host.state.mini_replay = Some(1),
            "history" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(id, Role::User, "new", 10))
                    .unwrap();
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: id,
                action: PermissionAction::Read,
                target: "note.txt".into(),
                description: None,
            }),
            "disabled" => host.state.view.mouse_capture = false,
            "busy" => host.state.busy = true,
            "modified" => {
                host.handle_terminal_event(Event::Mouse(crossterm::event::MouseEvent {
                    kind: Up(Left),
                    column: p.0,
                    row: p.1,
                    modifiers: KeyModifiers::CONTROL,
                }))
                .await;
            }
            "other" | "unpainted" => {}
            _ => unreachable!(),
        }
        fork_mouse(
            &mut host,
            Up(Left),
            if change == "other" { other } else { p },
        )
        .await;
        if change == "permission" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
        } else {
            assert!(
                menu(&host).preview.is_none() && menu(&host).armed.is_none(),
                "{change}"
            );
            if change == "history" {
                assert_eq!(menu(&host).warning, Some(STALE));
            }
        }
        assert_eq!(host.session_id, id);
        assert_eq!(host.state.composer.text(), "keep this text");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_pointer_tracks_a_filtered_file_badge_when_the_window_scrolls() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let rows = seed(
        &mut host,
        (1..=24)
            .map(|i| {
                let mut parts = vec![MessagePart::text(format!("saved {i}"))];
                if i == 14 {
                    parts.push(MessagePart::document(
                        "application/pdf",
                        encode_base64(b"%PDF-1.4\nok"),
                        None,
                    ));
                }
                parts
            })
            .collect(),
    );
    host.state.view.mouse_capture = true;
    fork_press(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    fork_press(&mut host, KeyCode::Char('b'), KeyModifiers::NONE).await;
    host.state.handle_paste("saved");
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(menu(&host).current().unwrap().number, 1);
    let first = fork_cell(&mut host, "1 file");
    fork_click(&mut host, first).await;
    let next = fork_cell(&mut host, "1 file");
    assert_ne!(first.1, next.1);
    let screen = draw(&mut host, 110, 26);
    assert!(screen.contains("› #14  saved 14 · 1 file") && screen.contains("Ctrl+U clear"));
    fork_click(&mut host, next).await;
    let preview = menu(&host).preview.as_ref().unwrap();
    assert_eq!(preview.before, Some(rows[26].id));
    assert_eq!(preview.files.len(), 1);
    let consent = fork_cell(&mut host, "Ctrl+Y fork");
    fork_click(&mut host, consent).await;
    fork_click(&mut host, consent).await;
    assert!(menu(&host).preview.is_some() && !menu(&host).confirming_reuse());
    assert_eq!(host.session_id, session);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_pointer_ignores_clipped_unavailable_and_non_list_cells() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    seed(
        &mut host,
        vec![
            vec![MessagePart::text("/undo")],
            vec![MessagePart::text("zz".repeat(100))],
            vec![MessagePart::text(format!(
                "short{}hidden",
                "\u{301}".repeat(250)
            ))],
        ],
    );
    workspace_shortcut(&mut host, 'b').await;
    for target in [
        "#1  Unavailable",
        "#2  zzz",
        "#3  short",
        "Filter prompts",
        "Enter preview",
    ] {
        for _ in 0..2 {
            let p = fork_cell(&mut host, target);
            fork_click(&mut host, p).await;
            assert_eq!(menu(&host).current().unwrap().before, None);
            assert!(menu(&host).preview.is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_clock_distinguishes_identical_prompts_without_filtering_or_reviewing_dates() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        let mut ids = Vec::new();
        for i in 0..3 {
            let m = Message::text(
                session,
                Role::User,
                "same text",
                1_704_164_640_000 + i * 60_000,
            );
            host.runtime.repository.append_message(&m).unwrap();
            host.state.load_messages(std::slice::from_ref(&m));
            ids.push(m.id);
        }
        host.state.mini_replay = mini.then_some(2);
        host.state.composer.set_text("draft stays");
        workspace_shortcut(&mut host, 'b').await;
        let wide = draw(&mut host, 110, 26);
        let line = |s: &str, n: usize| {
            let start = s.find(&format!("#{n}  same text")).unwrap();
            s[start..]
                .split('│')
                .next()
                .unwrap()
                .chars()
                .take(98)
                .collect::<String>()
        };
        assert!(wide.contains("› Full session"));
        assert!(line(&wide, 3).contains("2024-01-02 03:06 UTC"), "{wide}");
        assert!(line(&wide, 2).contains("2024-01-02 03:05 UTC"));
        assert_eq!(wide.contains("03:04 UTC"), !mini);
        assert_eq!(wide.matches(" UTC").count(), if mini { 2 } else { 3 });
        let medium = draw(&mut host, 62, 18);
        assert!(medium.contains("03:05 UTC") && !medium.contains("2024-01-02"));
        let narrow = draw(&mut host, 51, 16);
        assert!(narrow.contains("#3  same text") && !narrow.contains(" UTC"));
        host.state.handle_paste("03:06");
        assert!(menu(&host).matches.is_empty());
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host.state.handle_paste("same👩‍💻e\u{301}");
        for text in ["same👩‍💻", "same"] {
            host_key_plain(&mut host, KeyCode::Backspace).await;
            assert_eq!(menu(&host).query, text);
        }
        assert!(draw(&mut host, 110, 26).contains("Ctrl+U clear"));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
            key.kind = kind;
            assert!(host.state.fork_key(key).is_empty());
            assert_eq!(menu(&host).query, "same");
        }
        fork_press(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(menu(&host).query.is_empty() && !menu(&host).visible);
        assert_eq!(menu(&host).current().unwrap().before, None);
        fork_press(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(menu(&host).preview.is_none());
        preview(&mut host, 2).await;
        assert_eq!(menu(&host).preview.as_ref().unwrap().before, Some(ids[1]));
        let review = draw(&mut host, 110, 26);
        assert!(review.contains("Fork before prompt #2?") && !review.contains(" UTC"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.session_id, session);
        assert_eq!(host.state.composer.text(), "draft stays");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_clock_omits_unavailable_attachments_missing_clipped_and_stale_prompts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let pdf = MessagePart::document("application/pdf", encode_base64(b"%PDF-1.4\nok"), None);
    let rows = seed(
        &mut host,
        vec![
            vec![MessagePart::text("valid")],
            vec![MessagePart::text("contains tui-test-key")],
            vec![MessagePart::text("/undo")],
            vec![pdf.clone()],
            vec![MessagePart::text("mixed"), pdf],
            vec![MessagePart::text("left"), MessagePart::text("right")],
            vec![MessagePart::text("z".repeat(110))],
            vec![MessagePart::text("missing")],
        ],
    );
    host.state.prompt_times.remove(&rows[14].id);
    workspace_shortcut(&mut host, 'b').await;
    let page = draw(&mut host, 110, 26);
    assert!(page.contains("#5  mixed · 1 file") && page.contains("#4  Attachments only · 1 file"));
    assert!(page.contains("#3  Unavailable prompt") && page.contains("#2  Unavailable prompt"));
    assert!(page.contains("#7  zzzzz") && !page.contains("tui-test-key"));
    assert_eq!(page.matches(" UTC").count(), 1);
    let (index, at) = host.state.prompt_times[&rows[0].id];
    host.state
        .prompt_times
        .insert(rows[0].id, (index, at + 60_000));
    assert!(!draw(&mut host, 110, 26).contains(" UTC"));
    host.state.prompt_times.insert(rows[0].id, (index, at));
    host.state.partial_prompts.insert(index);
    assert!(!draw(&mut host, 110, 26).contains(" UTC"));
    host.state.partial_prompts.remove(&index);
    host.state.session_id = Some(Uuid::new_v4());
    assert!(!draw(&mut host, 110, 26).contains(" UTC"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fork_clock_rejects_ambiguous_ids_invalid_times_and_a_reloaded_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let messages = two_prompts(&mut host);
    host.state.mini_replay = Some(2);
    workspace_shortcut(&mut host, 'b').await;
    let review = menu(&host).review.clone();
    let guarded = host.fork_protected().unwrap();
    assert_eq!(draw(&mut host, 110, 26).matches(" UTC").count(), 1);
    host.state.mini_replay = Some(4);
    assert!(!draw(&mut host, 110, 26).contains(" UTC"));
    host.state.mini_replay = Some(2);
    host.state.transcript_epoch += 1;
    assert!(!draw(&mut host, 110, 26).contains(" UTC"));
    for change in [
        "nil",
        "duplicate",
        "other",
        "zero",
        "negative",
        "overflow",
        "changed",
    ] {
        let mut history = messages.clone();
        match change {
            "nil" => history[2].id = Uuid::nil(),
            "duplicate" => history[0].id = history[2].id,
            "other" => history[2].session_id = Uuid::new_v4(),
            "zero" => history[2].created_at = 0,
            "negative" => history[2].created_at = -1,
            "overflow" => history[2].created_at = i64::MAX,
            _ => history[2].parts = vec![MessagePart::text("changed")],
        }
        let index = host.state.prompt_times[&messages[2].id].0;
        host.state
            .prompt_times
            .insert(history[2].id, (index, history[2].created_at));
        host.state.prompt_rows.insert(index, history[2].id);
        let picker = Picker::new(
            session,
            review.clone(),
            &history,
            None,
            &host.state,
            &guarded,
        );
        host.state.overlay = Overlay::Fork(Box::new(picker));
        let page = draw(&mut host, 110, 26);
        assert!(
            page.contains("#2  ") && !page.contains(" UTC"),
            "{change}: {page}"
        );
    }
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
