use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, layout::Size, Terminal};

fn paint(host: &mut Host, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    term.draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    term.backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn type_text(host: &mut Host, text: &str) {
    for ch in text.chars() {
        key(host, KeyCode::Char(ch)).await;
    }
}

fn idle(host: &Host, text: &str) {
    assert!(!host.quitting && !host.state.busy && host.active_job.is_none());
    assert_eq!(host.state.composer.text(), text);
    assert!(host.state.queued().is_none());
}

#[tokio::test]
async fn exit_words_are_local_and_cancel_keeps_the_original_editable_draft() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for (i, text) in ["exit", " quit ", ":q", "/exit", "/q", "/quit", "/QUIT"]
        .into_iter()
        .enumerate()
    {
        let mut host = test_host(&fixture).await;
        type_text(&mut host, text).await;
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert!(!matches!(host.state.overlay, Overlay::ConfirmExit));
        idle(&host, text);
        // A modified Enter remains an editor command, even after a verb.
        let mut modified = test_host(&fixture).await;
        type_text(&mut modified, text).await;
        modified
            .handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::CONTROL,
            )))
            .await;
        assert!(!matches!(modified.state.overlay, Overlay::ConfirmExit));
        idle(&modified, &format!("{text}\n"));
        key(&mut host, KeyCode::Enter).await;
        assert!(matches!(host.state.overlay, Overlay::ConfirmExit), "{text}");
        assert!(host.drain_before_redraw() && host.awaiting_confirmation_frame());
        key(&mut host, KeyCode::Char('y')).await;
        idle(&host, text);
        assert!(paint(&mut host, 90, 24).contains("Running background shells will stop."));
        key(
            &mut host,
            if i % 2 == 0 {
                KeyCode::Esc
            } else {
                KeyCode::Char('n')
            },
        )
        .await;
        assert!(host.state.overlay.is_none());
        idle(&host, text);
        assert!(host.state.composer.history().is_empty());
        key(&mut host, KeyCode::Enter).await;
        assert!(paint(&mut host, 42, 18).contains("y Exit"));
        assert!(host.state.exit_frame.is_some());
        key(&mut host, KeyCode::Char('Y')).await;
        assert!(host.quitting && host.state.exit_frame.is_none());
    }
    assert!(endpoint.requests.lock().unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exit_approval_requires_a_complete_current_focused_warning() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for mutation in [
        "resize",
        "silent resize",
        "short",
        "narrow",
        "blur",
        "focus",
        "paste",
        "held",
        "modified",
        "checkout",
        "session",
        "draft",
        "epoch",
        "busy",
        "permission",
    ] {
        let mut host = test_host(&fixture).await;
        type_text(&mut host, "exit").await;
        key(&mut host, KeyCode::Enter).await;
        assert!(paint(&mut host, 110, 24).contains("y Exit"));
        assert!(host.state.exit_frame.is_some());
        let mut yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        match mutation {
            "resize" => {
                host.handle_terminal_event(Event::Resize(111, 24)).await;
            }
            "silent resize" => assert!(host.state.check_exit_screen(Size::new(110, 23))),
            "short" => assert!(!paint(&mut host, 110, 5).contains("y Exit")),
            "narrow" => assert!(!paint(&mut host, 32, 24).contains("y Exit")),
            "blur" | "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                assert!(!paint(&mut host, 110, 24).contains("y Exit"));
                if mutation == "focus" {
                    host.handle_terminal_event(Event::FocusGained).await;
                }
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("y".into())).await;
            }
            "held" => yes.kind = KeyEventKind::Repeat,
            "modified" => yes.modifiers = KeyModifiers::CONTROL,
            "checkout" => host.checkout_owner = Arc::new(()),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "draft" => host.state.composer.set_text("exit"),
            "epoch" => host.state.transcript_epoch += 1,
            "busy" => host.state.busy = true,
            "permission" => {
                let id = Uuid::new_v4();
                host.state.present_permission(PermissionRequest {
                    id,
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                });
                host.state.apply_event(&AgentEvent::PermissionResolved {
                    request_id: id,
                    decision: PermissionDecision::Deny,
                });
            }
            _ => unreachable!(),
        }
        host.handle_terminal_event(Event::Key(yes)).await;
        assert!(!host.quitting, "{mutation}");
        assert_eq!(host.state.composer.text(), "exit", "{mutation}");
        if matches!(mutation, "checkout" | "draft" | "session" | "epoch") {
            assert!(!paint(&mut host, 110, 24).contains("y Exit"), "{mutation}");
        }
    }
    assert!(endpoint.requests.lock().unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exit_text_is_inert_after_paste_recall_replacement_or_selection() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for text in ["quit", "/exit"] {
        for source in [
            "paste",
            "suffix",
            "prefix",
            "history",
            "set",
            "external",
            "piped",
            "selected",
            "checkout",
            "attachment",
        ] {
            let mut host = test_host(&fixture).await;
            match source {
                "paste" => {
                    host.handle_terminal_event(Event::Paste(text.into())).await;
                }
                "prefix" => {
                    host.handle_terminal_event(Event::Paste(text[..1].into()))
                        .await;
                    type_text(&mut host, &text[1..]).await;
                }
                "suffix" => {
                    type_text(&mut host, &text[..1]).await;
                    host.handle_terminal_event(Event::Paste(text[1..].into()))
                        .await;
                }
                "history" => {
                    host.state.composer.record_prompt(text);
                    assert!(host.state.composer.history_prev());
                }
                "set" => {
                    type_text(&mut host, text).await;
                    host.state.composer.set_text(text);
                }
                "external" => host.submit_initial(text).await,
                "piped" => host.submit_piped(text.into(), text.len()).await,
                "selected" => {
                    type_text(&mut host, text).await;
                    host.state.composer.select_all();
                }
                "checkout" => {
                    type_text(&mut host, text).await;
                    host.checkout_owner = Arc::new(());
                }
                "attachment" => {
                    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nbody\n%%EOF");
                    submit_draft(&mut host, "/attach keep.pdf").await;
                    assert!(host.state.has_files());
                    type_text(&mut host, text).await;
                }
                _ => unreachable!(),
            }
            idle(&host, text);
            let batch = host.state.pending_files.batch_id();
            paint(&mut host, 90, 24);
            key(&mut host, KeyCode::Enter).await;
            idle(&host, text);
            assert!(
                !matches!(host.state.overlay, Overlay::ConfirmExit),
                "{source} {text}"
            );
            assert_eq!(host.state.pending_files.batch_id(), batch);
        }
    }
    assert!(endpoint.requests.lock().unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exit_words_do_not_queue_or_steer_and_sentences_still_send() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for text in [" exit ", "quit", ":q", "/q", "/exit"] {
        let mut host = test_host(&fixture).await;
        host.state.busy = true;
        host.state.followups.begin(host.session_id, 4, false);
        host.state.followups.enable_steering();
        type_text(&mut host, text).await;
        for code in [
            KeyCode::Enter,
            KeyCode::F(8),
            KeyCode::Char('s'),
            KeyCode::Char('q'),
        ] {
            let mods = if matches!(code, KeyCode::Char(_)) {
                KeyModifiers::CONTROL
            } else {
                KeyModifiers::NONE
            };
            assert!(host
                .state
                .handle_key(KeyEvent::new(code, mods), Instant::now())
                .is_empty());
            assert!(!matches!(host.state.overlay, Overlay::ConfirmExit));
            assert!(!host.quitting && host.state.queued().is_none());
            assert_eq!(host.state.composer.text(), text);
        }
        host.state.queue_draft(host.session_id, 4);
        assert!(host.state.queued().is_none());
    }
    assert!(endpoint.requests.lock().unwrap().is_empty());
    let mut host = test_host(&fixture).await;
    type_text(&mut host, "exit status of the build").await;
    key(&mut host, KeyCode::Enter).await;
    assert!(host.state.busy);
    next_turn(&mut host).await;
    assert_eq!(endpoint.turn_requests().len(), 1);
    assert!(endpoint.turn_requests()[0].contains("exit status of the build"));
    endpoint.shutdown();
}

#[tokio::test]
async fn exit_palette_prepares_a_verb_and_keeps_enter_and_yes_separate() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL,
    )))
    .await;
    type_text(&mut host, "exit").await;
    assert!(paint(&mut host, 110, 32).contains("Exit TruongCode"));
    key(&mut host, KeyCode::Enter).await;
    idle(&host, "/exit");
    assert!(host.state.picker_barrier);
    key(&mut host, KeyCode::Enter).await;
    assert!(!matches!(host.state.overlay, Overlay::ConfirmExit));
    paint(&mut host, 110, 32);
    key(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::ConfirmExit));
    key(&mut host, KeyCode::Char('y')).await;
    idle(&host, "/exit");
    assert!(paint(&mut host, 110, 32).contains("y Exit"));
    key(&mut host, KeyCode::Char('y')).await;
    assert!(host.quitting);
    assert!(endpoint.requests.lock().unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn reviewed_exit_blocks_shell_resume_and_keeps_a_fresh_stay_or_quit_choice() {
    let provider = MockAnthropic::start().await;
    for stay in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        type_text(&mut host, "/exit").await;
        key(&mut host, KeyCode::Enter).await;
        assert!(paint(&mut host, 92, 24).contains("y Exit"));
        let entry = finish_shell(&host, "LOCAL_SHELL_RESULT\n", false);
        let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(wake, Background::ShellCompleted { session_id } if session_id == host.session_id)
        );
        host.handle_background(wake).await;
        host.sync_jobs();
        idle(&host, "/exit");
        assert!(host.deferred_shell.is_none() && !entry.notice_claimed());
        assert!(paint(&mut host, 92, 24).contains("y Exit"));
        key(&mut host, KeyCode::Char(if stay { 'n' } else { 'y' })).await;
        host.sync_jobs();
        assert_eq!(host.quitting, !stay);
        assert!(!host.state.busy && host.active_job.is_none() && !entry.notice_claimed());
        if stay {
            idle(&host, "/exit");
            assert!(host.state.overlay.is_none());
        }
        BackgroundShells::global().remove_finished(host.session_id);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
