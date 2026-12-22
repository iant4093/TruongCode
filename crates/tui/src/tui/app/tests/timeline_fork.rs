use super::*;

fn fork_key() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)
}

async fn review_fork(host: &mut Host, number: usize) {
    preview(host).await;
    let screen = draw(host, 94, 19);
    assert!(
        screen.contains("F Fork") && screen.contains("Ctrl+Y Copy"),
        "{screen}"
    );
    physical(host, KeyCode::Char('f')).await;
    assert_eq!(gesture(host, confirm()).await, None);
    let page = draw(host, 94, 19);
    assert!(
        page.contains(&format!("Fork before prompt #{number}?"))
            && page.contains("Copy earlier chat · draft stays unsent")
            && page.contains("Ctrl+Y Fork")
            && !page.contains("Copy · Esc")
            && !page.contains("clipboard"),
        "{page}"
    );
}

fn append(host: &mut Host, role: Role, text: &str, when: i64) -> Message {
    let row = Message::text(host.session_id, role, text, when);
    host.runtime.repository.append_message(&row).unwrap();
    host.state.load_messages(std::slice::from_ref(&row));
    row
}

#[tokio::test]
async fn a_timeline_fork_uses_the_saved_id_between_identical_prompts_and_parks_the_source_draft() {
    let provider = MockAnthropic::start().await;
    let prompt = " Try 東京 again  \nsecond line";
    let (f, mut host, first) = source(&provider, prompt).await;
    let original = host.session_id;
    let reply = append(
        &mut host,
        Role::Assistant,
        "PRIVATE_ANSWER",
        first.created_at + 1,
    );
    let selected = append(&mut host, Role::User, prompt, first.created_at + 2);
    append(
        &mut host,
        Role::Assistant,
        "DO_NOT_COPY",
        first.created_at + 3,
    );
    append(&mut host, Role::User, prompt, first.created_at + 4);
    let before = host.runtime.repository.load_messages(original).unwrap();
    f.write_workspace_file("active.pdf", "%PDF-1.7\nactive draft");
    submit_draft(&mut host, "/attach active.pdf").await;
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    seek(&mut host, "again");
    physical(&mut host, KeyCode::Down).await;
    review_fork(&mut host, 2).await;
    let review = host.state.visible_timeline_review().unwrap();
    assert_eq!(review.source.message, Some(selected.id));
    let picker = review.fork.as_ref().unwrap();
    assert_eq!(picker.rows.len(), 1);
    assert_eq!(picker.current().unwrap().before, Some(selected.id));
    assert!(!format!("{:?}", host.state.overlay).contains("東京"));
    // The fork confirmation has its own frame. Going back cannot
    // consume the pending confirmation as a clipboard gesture.
    physical(&mut host, KeyCode::Esc).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let page = draw(&mut host, 92, 18);
    assert!(page.contains("Ctrl+Y Copy") && !page.contains("Ctrl+Y Fork"));
    physical(&mut host, KeyCode::Esc).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Navigation{query,selected:1,..} if query=="again")
    );
    review_fork(&mut host, 2).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let fork = host.session_id;
    assert_ne!(fork, original);
    assert_eq!(host.state.composer.text(), prompt);
    assert!(!host.state.has_files());
    assert_eq!(
        host.runtime.repository.load_messages(original).unwrap(),
        before
    );
    let copied = host.runtime.repository.load_messages(fork).unwrap();
    assert_eq!(copied.len(), 2);
    for (copy, old) in copied.iter().zip([first, reply]) {
        assert_eq!(copy.session_id, fork);
        assert_ne!(copy.id, old.id);
        assert_eq!(copy.parts, old.parts);
    }
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 2);
    host.load_session(original).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "active.pdf")]
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn resized_unseen_pasted_and_repeated_keys_do_not_confirm_a_fork() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, _) = source(&provider, "Original").await;
    let previous = host.session_id;
    seek(&mut host, "");
    preview(&mut host).await;
    assert_eq!(gesture(&mut host, fork_key()).await, None);
    assert!(host.state.visible_timeline_review().unwrap().fork.is_none());
    let frame = draw(&mut host, 44, 8);
    assert!(
        frame.contains("F Fork") && frame.contains("Ctrl+Y Copy · Esc Back"),
        "{frame}"
    );
    let mut repeat = fork_key();
    repeat.kind = KeyEventKind::Repeat;
    assert_eq!(gesture(&mut host, repeat).await, None);
    assert!(host.state.visible_timeline_review().unwrap().fork.is_none());
    physical(&mut host, KeyCode::Char('f')).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let frame = draw(&mut host, 44, 8);
    assert!(frame.contains("Ctrl+Y Fork · Esc Back"), "{frame}");
    repeat = confirm();
    repeat.kind = KeyEventKind::Repeat;
    assert_eq!(gesture(&mut host, repeat).await, None);
    host.handle_terminal_event(Event::Resize(33, 7)).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert!(!draw(&mut host, 33, 7).contains("Ctrl+Y"));
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert!(draw(&mut host, 93, 28).contains("Ctrl+Y Fork"));
    host.handle_terminal_event(Event::Paste("\u{19}f\r".into()))
        .await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    let frame = draw(&mut host, 93, 28);
    assert!(
        frame.contains("Paste ignored") && frame.contains("Ctrl+Y Fork"),
        "{frame}"
    );
    physical(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, previous);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    host.handle_terminal_event(Event::FocusLost).await;
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert_eq!(host.session_id, previous);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_chat_selection_or_policy_cancels_before_either_confirmation() {
    let provider = MockAnthropic::start().await;
    for after in [false, true] {
        for change in [
            "rewrite",
            "archive",
            "selection",
            "identity",
            "text",
            "permission",
            "credential",
            "rules",
            "worker",
            "busy",
        ] {
            let (f, mut host, row) = source(&provider, "ORIGINAL_ROW").await;
            let original = host.session_id;
            append(&mut host, Role::User, "ORIGINAL_ROW", row.created_at + 1);
            host.state.composer.set_text("draft stays here");
            seek(&mut host, "row");
            if after {
                review_fork(&mut host, 2).await;
            } else {
                preview(&mut host).await;
                assert!(draw(&mut host, 91, 18).contains("F Fork"));
            }
            match change {
                "rewrite" => {
                    host.runtime.repository.save_message(&row).unwrap();
                }
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(original, true)
                        .unwrap();
                    host.runtime
                        .repository
                        .set_session_archived(original, false)
                        .unwrap();
                }
                "selection" => {
                    let Overlay::Navigation { selected, .. } = &mut host.state.overlay else {
                        panic!("timeline expected")
                    };
                    *selected = 1;
                }
                "identity" => {
                    host.state.prompt_rows.insert(1, Uuid::new_v4());
                }
                "text" => {
                    host.state.transcript[1] = TranscriptEntry::User {
                        text: "DIFFERENT_ROW".into(),
                    }
                }
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: original,
                    action: PermissionAction::Read,
                    target: "waiting".into(),
                    description: None,
                }),
                "credential" => {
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
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                _ => host.state.busy = true,
            }
            if !after {
                assert_eq!(gesture(&mut host, fork_key()).await, None);
                assert!(host.state.visible_timeline_review().is_none(), "{change}");
            }
            assert_eq!(
                gesture(&mut host, confirm()).await,
                None,
                "{change} after={after}"
            );
            assert_eq!(host.session_id, original);
            assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
            assert_eq!(host.state.composer.text(), "draft stays here");
            if change == "permission" {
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
async fn live_sends_without_receipts_ambiguous_ids_partial_prompts_and_blocked_commands_do_not_fork(
) {
    let provider = MockAnthropic::start().await;
    for case in [
        "live",
        "duplicate",
        "partial",
        "command",
        "shell",
        "queue",
        "foreign",
        "nil",
    ] {
        let text = match case {
            "command" => "/new",
            "shell" => "!echo fake",
            _ => "Which one?",
        };
        let (_f, mut host, row) = source(&provider, text).await;
        let original = host.session_id;
        match case {
            "live" => host
                .state
                .transcript
                .push(TranscriptEntry::User { text: text.into() }),
            "duplicate" => host.state.load_messages(&[row]),
            "nil" => {
                host.state.prompt_rows.insert(0, Uuid::nil());
            }
            "foreign" => host.state.load_messages(&[Message::text(
                Uuid::new_v4(),
                Role::User,
                "FOREIGN_PROMPT",
                row.created_at + 1,
            )]),
            "partial" => host.state.load_messages(&[Message::new(
                original,
                Role::User,
                vec![
                    MessagePart::text("PARTIAL_PROMPT"),
                    MessagePart::image("image/png", "AAAA", Some("image.png".into())),
                ],
                row.created_at + 1,
            )]),
            "queue" => {
                host.state.followups.begin(original, 1, false);
                host.state.composer.set_text("keep queued");
                host.state.queue_draft(original, 1);
                host.state.followups.pause();
            }
            _ => {}
        }
        if matches!(case, "foreign" | "partial") {
            seek(&mut host, "_PROMPT");
            assert!(
                matches!(&host.state.overlay,Overlay::Navigation{matches,..} if matches.is_empty())
            );
            physical(&mut host, KeyCode::Esc).await;
            seek(&mut host, "");
            let frame = draw(&mut host, 97, 22);
            assert!(
                frame.contains("Multipart or unavailable prompt") && !frame.contains("Tab Preview"),
                "{case} {frame}"
            );
            physical(&mut host, KeyCode::Tab).await;
            assert!(host.state.visible_timeline_review().is_none());
        } else {
            seek(&mut host, "");
            preview(&mut host).await;
            let frame = draw(&mut host, 97, 22);
            assert!(
                frame.contains("Ctrl+Y Copy") && !frame.contains("F Fork"),
                "{case} {frame}"
            );
            physical(&mut host, KeyCode::Char('f')).await;
            assert!(host.state.visible_timeline_review().unwrap().fork.is_none());
        }
        assert_eq!(host.session_id, original);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        if case == "queue" {
            assert_eq!(host.state.queued().unwrap()[0], "keep queued");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn selected_id_must_be_visible_in_a_fresh_unchanged_fork_review() {
    let provider = MockAnthropic::start().await;
    for case in ["parts", "rewrite", "outside", "missing"] {
        let (_f, mut host, mut row) = source(&provider, "STORED_ORIGINAL").await;
        let original = host.session_id;
        match case {
            "parts" => {
                row.parts.push(MessagePart::text("hidden tail"));
                host.runtime.repository.save_message(&row).unwrap();
            }
            "rewrite" => {
                row.parts = vec![MessagePart::text("changed text")];
                host.runtime.repository.save_message(&row).unwrap();
            }
            "outside" => {
                append(&mut host, Role::Assistant, "newest", row.created_at + 1);
                host.state.mini_replay = Some(1);
            }
            _ => {
                host.state.prompt_rows.insert(0, Uuid::new_v4());
            }
        }
        seek(&mut host, "original");
        preview(&mut host).await;
        assert!(draw(&mut host, 93, 19).contains("F Fork"));
        physical(&mut host, KeyCode::Char('f')).await;
        assert!(host.state.visible_timeline_review().is_none(), "{case}");
        assert_eq!(gesture(&mut host, confirm()).await, None);
        assert_eq!(host.session_id, original);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_persisted_steer_receipt_can_open_a_fork_after_the_turn_finishes() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, row) = source(&provider, "STORED_ORIGINAL").await;
    let original = host.session_id;
    let steer = Message::text(original, Role::User, "steer this", row.created_at + 1);
    host.runtime.repository.append_message(&steer).unwrap();
    host.state
        .apply_event(&opencode_core::AgentEvent::SteerInjected {
            session_id: original,
            message_id: steer.id,
            text: "steer this".into(),
        });
    seek(&mut host, "steer");
    review_fork(&mut host, 2).await;
    assert_eq!(
        host.state.visible_timeline_review().unwrap().source.message,
        Some(steer.id)
    );
    assert_eq!(gesture(&mut host, confirm()).await, None);
    assert_ne!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "steer this");
    assert_eq!(
        host.runtime.repository.load_messages(original).unwrap(),
        [row, steer]
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
