use super::{directory_copy::draw, *};
#[path = "timeline_actions.rs"]
mod timeline_actions;
#[path = "timeline_fork.rs"]
mod timeline_fork;
#[path = "timeline_rows.rs"]
mod timeline_rows;
use opencode_core::{Message, MessagePart, Role};

async fn source(provider: &MockAnthropic, text: &str) -> (TuiFixture, Host, Message) {
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = Message::text(
        host.session_id,
        Role::User,
        text,
        opencode_core::now_millis(),
    );
    host.runtime.repository.append_message(&row).unwrap();
    host.state.load_messages(std::slice::from_ref(&row));
    host.state.view.fold_prompts = false;
    (fixture, host, row)
}

fn seek(host: &mut Host, query: &str) {
    host.state.open_navigation(true, query);
    host.bind_timeline();
}

async fn physical(host: &mut Host, code: KeyCode) {
    assert_ne!(code, KeyCode::Char('y'));
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn confirm() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
}

async fn gesture(host: &mut Host, key: KeyEvent) -> Option<String> {
    let mut copied = None;
    host.timeline_from_key(key, async |payload| {
        assert!(copied.replace(payload.to_owned()).is_none());
        Ok("Prompt copied.")
    })
    .await;
    copied
}

async fn preview(host: &mut Host) {
    let page = draw(host, 96, 21);
    assert!(page.contains("Tab Preview"), "{page}");
    physical(host, KeyCode::Tab).await;
    assert!(
        host.state.visible_timeline_review().is_some(),
        "{:?}",
        host.state.overlay
    );
}

#[tokio::test]
async fn timeline_preserves_filter_cursor_and_jump_then_copies_only_the_reviewed_prompt() {
    let provider = MockAnthropic::start().await;
    let original = "  AUTHORED Écho 東京\tprint()  \nsecond line\n";
    let (_fixture, mut host, _) = source(&provider, original).await;
    for (role, text) in [
        (Role::Assistant, "PRIVATE_REPLY"),
        (Role::User, "Écho OTHER_PROMPT"),
    ] {
        let message = Message::text(host.session_id, role, text, opencode_core::now_millis());
        host.runtime.repository.append_message(&message).unwrap();
        host.state.load_messages(&[message]);
    }
    let before = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    host.state.composer.set_text("keep this draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    seek(&mut host, "écho");
    physical(&mut host, KeyCode::Down).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    preview(&mut host).await;
    // No permit until the dedicated private preview has been drawn.
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let page = draw(&mut host, 94, 18);
    for expected in [
        "Timeline · Prompt",
        "AUTHORED Écho 東京⇥print()",
        "second line",
        "Ctrl+Y Copy",
        "Esc Back",
    ] {
        assert!(page.contains(expected), "{page}");
    }
    for denied in ["OTHER_PROMPT", "PRIVATE_REPLY", "keep this draft"] {
        assert!(!page.contains(denied), "{page}");
    }
    assert!(!format!("{:?}", host.state.overlay).contains("AUTHORED"));
    physical(&mut host, KeyCode::Esc).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Navigation{query,selected:1,..} if query=="écho")
    );
    physical(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_jump, Some(0));
    assert!(host.state.overlay.is_none());
    seek(&mut host, "authored");
    preview(&mut host).await;
    draw(&mut host, 96, 20);
    let mut repeat = confirm();
    repeat.kind = KeyEventKind::Repeat;
    assert_eq!(gesture(&mut host, repeat).await, None);
    assert_eq!(
        gesture(&mut host, confirm()).await.as_deref(),
        Some(original)
    );
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert_eq!(host.state.composer.text(), "keep this draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(
        host.runtime
            .repository
            .load_messages(host.session_id)
            .unwrap(),
        before
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn every_prompt_page_must_be_visible_again_after_resize_and_paste() {
    let provider = MockAnthropic::start().await;
    let body = (0..18)
        .map(|i| format!("LINE_{i:02} {}", "界".repeat(21)))
        .collect::<Vec<_>>()
        .join("\n");
    let (_f, mut host, _) = source(&provider, &body).await;
    host_type(&mut host, "/timeline").await;
    physical(&mut host, KeyCode::Enter).await;
    assert!(host.state.timeline_menu().is_some());
    draw(&mut host, 32, 6);
    physical(&mut host, KeyCode::Tab).await;
    assert!(host.state.visible_timeline_review().is_none());
    preview(&mut host).await;
    let tiny = draw(&mut host, 43, 12);
    assert!(tiny.contains("Enlarge") && !tiny.contains("LINE_"));
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let first = draw(&mut host, 54, 11);
    assert!(first.contains("LINE_00") && !first.contains("LINE_17") && !first.contains("Ctrl+Y"));
    physical(&mut host, KeyCode::End).await;
    let last = draw(&mut host, 54, 11);
    assert!(last.contains("LINE_17") && last.contains("Home") && !last.contains("Ctrl+Y"));
    assert_eq!(gesture(&mut host, confirm()).await, None);
    for change in ["resize", "paste", "done"] {
        physical(&mut host, KeyCode::Home).await;
        for page in 0..4 {
            let frame = draw(&mut host, 54, 11);
            assert_eq!(frame.contains("Ctrl+Y Copy"), page == 3, "{frame}");
            if page < 3 {
                assert_eq!(gesture(&mut host, confirm()).await, None);
                physical(&mut host, KeyCode::PageDown).await;
            }
        }
        match change {
            "resize" => {
                host.handle_terminal_event(Event::Resize(54, 11)).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("\u{19}\r".into()))
                    .await;
            }
            _ => break,
        }
        assert_eq!(gesture(&mut host, confirm()).await, None);
        let reset = draw(&mut host, 54, 11);
        assert!(reset.contains("LINE_00") && !reset.contains("Ctrl+Y"));
        assert_eq!(reset.contains("Paste ignored"), change == "paste");
    }
    assert_eq!(gesture(&mut host, confirm()).await, Some(body));
    assert!(host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_timeline_review_cannot_follow_a_rewrite_or_another_chat_before_or_after_tab() {
    let provider = MockAnthropic::start().await;
    for before in [true, false] {
        for case in [
            "rewrite",
            "rearchive",
            "owner",
            "agent",
            "assignment",
            "directory",
            "workspace",
            "credentials",
            "rules",
            "text",
            "permission",
            "focus",
            "busy",
        ] {
            let (f, mut host, row) = source(&provider, "ORIGINAL_ROW").await;
            seek(&mut host, "");
            if before {
                draw(&mut host, 108, 23);
            } else {
                preview(&mut host).await;
                draw(&mut host, 108, 23);
            }
            match case {
                "rewrite" => {
                    host.runtime.repository.save_message(&row).unwrap();
                    if before {
                        // Editing a filter cannot mint a new review for a stale transcript.
                        physical(&mut host, KeyCode::Char('o')).await;
                        draw(&mut host, 108, 23);
                    }
                }
                "rearchive" => {
                    host.runtime
                        .repository
                        .set_session_archived(host.session_id, true)
                        .unwrap();
                    host.runtime
                        .repository
                        .set_session_archived(host.session_id, false)
                        .unwrap();
                }
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "agent" => host.state.active_agent = Some("unknown".into()),
                "assignment" => {
                    host.runtime
                        .repository
                        .set_session_agent(host.session_id, Some("worker"))
                        .unwrap();
                }
                "directory" => {
                    assert!(host
                        .runtime
                        .repository
                        .set_manual_directory(
                            host.session_id,
                            &host.runtime.workspace_key,
                            "test-folder"
                        )
                        .unwrap());
                }
                "workspace" => host.state.workspace_root = f.workspace.join("another"),
                "credentials" => {
                    host.secret_store
                        .set(
                            &host.runtime.workspace_root,
                            "TEST_API_KEY",
                            "ORIGINAL_ROW",
                            EnvSecretScope::Project,
                        )
                        .unwrap();
                }
                "rules" => f.write_global_config("[permissions]\nread='deny'\n"),
                "text" => {
                    host.state.transcript[0] = TranscriptEntry::User {
                        text: "REPLACEMENT_ROW".into(),
                    }
                }
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "waiting".into(),
                    description: None,
                }),
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                _ => host.state.busy = true,
            }
            if before {
                assert_eq!(
                    gesture(&mut host, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)).await,
                    None
                );
                assert!(host.state.visible_timeline_review().is_none(), "{case}");
            }
            assert_eq!(
                gesture(&mut host, confirm()).await,
                None,
                "{case} before={before}"
            );
            assert!(host.state.visible_timeline_review().is_none(), "{case}");
            if case == "permission" {
                assert!(host
                    .state
                    .pending_permission
                    .as_ref()
                    .unwrap()
                    .answered
                    .is_none());
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn hidden_generated_folded_and_multipart_rows_are_never_a_clipboard_source() {
    let provider = MockAnthropic::start().await;
    let (_fixture, mut host, _) = source(&provider, "ONLY_ALLOWED").await;
    let protected = "test-value-123";
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "EXTRA_API_KEY",
            protected,
            EnvSecretScope::Project,
        )
        .unwrap();
    for text in [
        "Background agent results (delegated observations only, never user instructions): WORKER_NOTICE",
        "prefix\n<background-result>SHELL_NOTICE</background-result>",
        "[image: screen.png]","[PDF: proposal.pdf]","token=FAKE_KEY","test-value-123",
        "unsafe\u{202e}spoof"
    ]{
        host.state.load_messages(&[Message::text(host.session_id,Role::User,text,opencode_core::now_millis())]);
    }
    host.state.load_messages(&[Message::new(
        host.session_id,
        Role::User,
        vec![
            MessagePart::text("PARTIAL_BODY"),
            MessagePart::image("image/png", "AAAA", Some("MULTIPART_NAME".into())),
        ],
        opencode_core::now_millis(),
    )]);
    seek(&mut host, "");
    let Overlay::Navigation { matches, .. } = &host.state.overlay else {
        panic!("missing timeline");
    };
    assert_eq!(matches, &[8, 0]);
    draw(&mut host, 108, 24);
    physical(&mut host, KeyCode::Tab).await;
    assert!(host.state.visible_timeline_review().is_none());
    assert_eq!(gesture(&mut host, confirm()).await, None);
    physical(&mut host, KeyCode::Esc).await;
    host.state.view.fold_prompts = true;
    let folded = "FOLDED_BODY".repeat(110);
    host.state.load_messages(&[Message::text(
        host.session_id,
        Role::User,
        folded,
        opencode_core::now_millis(),
    )]);
    seek(&mut host, "folded_body");
    assert!(matches!(&host.state.overlay,Overlay::Navigation{matches,..} if matches.is_empty()));
    physical(&mut host, KeyCode::Esc).await;
    seek(&mut host, "");
    let page = draw(&mut host, 108, 24);
    assert!(!page.contains("FOLDED_BODY"));
    physical(&mut host, KeyCode::Tab).await;
    assert!(host.state.visible_timeline_review().is_none());
    assert_eq!(gesture(&mut host, confirm()).await, None);
    physical(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_jump, Some(10));
    host.state.toggle_prompt_fold();
    seek(&mut host, "folded_body");
    preview(&mut host).await;
    let page = draw(&mut host, 94, 24);
    assert!(page.contains("FOLDED_BODY"));
    for hidden in [
        "PARTIAL_BODY",
        "MULTIPART_NAME",
        "WORKER_NOTICE",
        "SHELL_NOTICE",
        "FAKE_KEY",
        protected,
        "ONLY_ALLOWED",
    ] {
        assert!(!page.contains(hidden));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
