use super::*;

mod location;
use crate::tui::export::{document, file::Destination, Dialog, Format, Phase};
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction, PermissionRequest, ProviderReplay};
use std::fs;

fn draw(host: &mut Host, width: u16, height: u16) -> String {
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

fn dialog(host: &Host) -> &Dialog {
    let Overlay::Export(menu) = &host.state.overlay else {
        panic!("expected export dialog")
    };
    menu
}

fn conversation(host: &mut Host) {
    host.state.transcript.push(TranscriptEntry::User {
        text: "public request".into(),
    });
    host.state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "public answer".into(),
    });
}

async fn review(host: &mut Host) {
    assert!(draw(host, 112, 28).contains("Export transcript"));
    host_key_plain(host, KeyCode::Enter).await;
    let menu = dialog(host);
    assert!(matches!(menu.phase, Phase::Review(_)), "{:?}", menu.error);
}

async fn save(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

fn armed_save(host: &mut Host) -> Effect {
    assert!(draw(host, 112, 28).contains("Save this transcript?"));
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    host.state.handle_key(key, Instant::now()).pop().unwrap()
}

#[tokio::test]
async fn saved_export_advertises_copy_only_in_a_complete_success_frame() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    submit_draft(&mut host, "/export").await;
    assert!(!draw(&mut host, 112, 28).contains("C copy path"));
    review(&mut host).await;
    assert!(!draw(&mut host, 112, 28).contains("C copy path"));
    save(&mut host).await;
    assert!(matches!(dialog(&host).phase, Phase::Saved));
    assert!(host.awaiting_confirmation_frame());
    let clipped = draw(&mut host, 32, 7);
    assert!(!clipped.contains("C copy path"));
    assert!(host.awaiting_confirmation_frame());
    let frame = draw(&mut host, 112, 28);
    assert!(
        frame.contains("C copy path") && frame.contains("Enter or Esc to close"),
        "{frame}"
    );
    assert!(!host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_export_path_copy_is_one_shot_and_never_uses_the_draft_or_transcript() {
    let provider = MockAnthropic::start().await;
    for clipboard_error in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        conversation(&mut host);
        host.state.composer.set_text("my draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        workspace_shortcut(&mut host, 'x').await;
        host_type(&mut host, "Résumé_notes").await;
        let path = dialog(&host).shown_path();
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        let never = async |_: &str| -> std::io::Result<&'static str> { panic!("unreviewed path") };
        assert!(!host.copy_export_path(key, never).await);
        review(&mut host).await;
        draw(&mut host, 112, 28);
        assert!(!host.copy_export_path(key, never).await);
        save(&mut host).await;
        assert!(host.copy_export_path(key, never).await);
        assert!(draw(&mut host, 112, 28).contains("C copy path"));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(host.copy_export_path(KeyEvent { kind, ..key }, never).await);
        }
        assert!(
            !host
                .copy_export_path(
                    KeyEvent {
                        modifiers: KeyModifiers::CONTROL,
                        ..key
                    },
                    never
                )
                .await
        );
        let before = fs::read(&path).unwrap();
        let mut copied = None;
        assert!(
            host.copy_export_path(key, async |text| {
                assert!(copied.replace(text.to_owned()).is_none());
                if clipboard_error {
                    Err(std::io::Error::other("PRIVATE backend failure"))
                } else {
                    Ok("Copied to clipboard.")
                }
            })
            .await
        );
        assert_eq!(copied.as_deref(), path.to_str());
        let shown = draw(&mut host, 112, 28);
        assert!(
            shown.contains(if clipboard_error {
                "Clipboard unavailable"
            } else {
                "Path copied"
            }),
            "{shown}"
        );
        assert!(!shown.contains("PRIVATE") && !shown.contains("C copy path"));
        assert!(host.copy_export_path(key, never).await);
        assert_eq!(fs::read(&path).unwrap(), before);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "my draft");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_export_path_rejects_stale_files_owners_and_interrupted_reviews() {
    let provider = MockAnthropic::start().await;
    for case in [
        "moved",
        "replaced",
        "changed",
        "folder",
        "hard-link",
        "mismatched-name",
        "late-secret",
        "sensitive-name",
        "archive",
        "busy",
        "editor",
        "permission",
        "workspace",
        "owner",
        "paste",
        "focus",
        "focus-regained",
        "resize",
        "missed-resize",
        "clipped",
        #[cfg(unix)]
        "symlink",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        conversation(&mut host);
        submit_draft(&mut host, "/export").await;
        host_type(
            &mut host,
            if case == "sensitive-name" {
                "api_token"
            } else {
                "reviewed_notes"
            },
        )
        .await;
        review(&mut host).await;
        draw(&mut host, 112, 28);
        save(&mut host).await;
        let path = dialog(&host).shown_path();
        assert!(path.exists());
        let shown = draw(&mut host, 112, 28);
        assert_eq!(
            shown.contains("C copy path"),
            case != "sensitive-name",
            "{case}"
        );
        let folder = path.parent().unwrap();
        let moved = folder.join("moved.md");
        match case {
            "moved" => fs::rename(&path, moved).unwrap(),
            "replaced" => {
                fs::rename(&path, &moved).unwrap();
                fs::copy(moved, &path).unwrap();
            }
            "changed" => fs::write(&path, "replaced").unwrap(),
            "folder" => {
                let old = folder.with_file_name("old");
                // Windows can reject moving a directory with an open child.
                // Put the same file back at the same path under a new parent.
                let staged = folder.with_file_name("staged.md");
                fs::rename(&path, &staged).unwrap();
                fs::rename(folder, &old).unwrap();
                fs::create_dir(folder).unwrap();
                fs::rename(staged, &path).unwrap();
            }
            "hard-link" => fs::hard_link(&path, moved).unwrap(),
            #[cfg(unix)]
            "symlink" => {
                fs::rename(&path, &moved).unwrap();
                std::os::unix::fs::symlink(moved, &path).unwrap();
            }
            "mismatched-name" => {
                let Overlay::Export(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.stem = "changed".into();
            }
            "late-secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXPORT_VALUE",
                        "reviewed_notes",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "busy" => host.state.busy = true,
            "editor" => host.terminal_action = Some(TerminalAction::Editor { slash: false }),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "pending".into(),
                description: None,
            }),
            "workspace" => host.state.workspace_root = fixture.workspace.join("moved"),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "paste" => {
                host.handle_terminal_event(Event::Paste("c".into())).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                assert!(!draw(&mut host, 112, 28).contains("C copy path"));
            }
            "focus-regained" => {
                host.handle_terminal_event(Event::FocusLost).await;
                assert!(!draw(&mut host, 112, 28).contains("C copy path"));
                host.handle_terminal_event(Event::FocusGained).await;
                assert!(host.awaiting_confirmation_frame());
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(100, 25)).await;
            }
            "missed-resize" => {
                let Overlay::Export(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.check_screen(ratatui::layout::Size::new(113, 28));
                assert!(host.awaiting_confirmation_frame());
            }
            "clipped" => {
                assert!(!draw(&mut host, 28, 6).contains("C copy path"));
            }
            "sensitive-name" => {}
            _ => unreachable!(),
        }
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        host.copy_export_path(key, async |_| panic!("copied on {case}"))
            .await;
        assert!(host.state.composer.is_empty(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_export_requires_the_whole_destination_and_warning_before_save() {
    use crate::tui::terminal_pane::Panel;
    use ratatui::layout::Size;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    workspace_shortcut(&mut host, 'x').await;
    host_type(&mut host, "notes").await;
    review(&mut host).await;
    let target = dialog(&host).shown_path();
    // Account for platform-specific temporary directory lengths.
    let height = (12..=28)
        .find(|h| draw(&mut host, 112, *h).contains("Ctrl+Y save"))
        .unwrap();
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let clipped = draw(&mut host, 112, height);
    assert!(
        clipped.contains("Enlarge") && dialog(&host).screen.is_none(),
        "{clipped}"
    );
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert!(host.state.handle_key(key, Instant::now()).is_empty());
    assert!(draw(&mut host, 112, 32).contains("Ctrl+Y save"));
    assert_eq!(dialog(&host).screen, Some(Size::new(112, 32)));
    assert!(host.state.terminals.shutdown().await);
    assert!(draw(&mut host, 112, height).contains("Ctrl+Y save"));
    assert_eq!(dialog(&host).screen, Some(Size::new(112, height)));
    assert!(!target.exists());
}

#[tokio::test]
async fn export_requires_a_visible_choice_and_distinct_confirmation_and_keeps_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("pending.pdf", "%PDF-1.7\nprivate-body\n%%EOF");
    submit_draft(&mut host, "/attach pending.pdf").await;
    conversation(&mut host);
    host.state.composer.set_text("draft stays here");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'x').await;
    let offered = dialog(&host).shown_path();
    assert!(!offered.exists());
    host_type(&mut host, "work_notes").await;
    let target = dialog(&host).shown_path();
    assert!(target.ends_with("exports/work_notes.md"));
    assert!(!target.starts_with(&host.runtime.workspace_root));
    draw(&mut host, 1, 1);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(dialog(&host).phase, Phase::Options));
    review(&mut host).await;
    assert!(!format!("{:?}", host.state.overlay).contains("public request"));
    save(&mut host).await;
    assert!(!target.exists());
    draw(&mut host, 30, 8);
    save(&mut host).await;
    assert!(!target.exists());
    let screen = draw(&mut host, 112, 28);
    assert!(
        screen.contains("Ctrl+Y save") && screen.contains("work_notes.md"),
        "{screen}"
    );
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!target.exists());
    save(&mut host).await;
    assert!(draw(&mut host, 112, 28).contains("Transcript saved"));
    assert_eq!(fs::read_to_string(&target).unwrap(),"# TruongCode transcript\n\n## You\n\n    public request\n\n## Assistant\n\n    public answer\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(target.metadata().unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(
            target
                .parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "draft stays here");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.composer.history().is_empty());
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "pending.pdf")]
    );
    assert!(provider.turn_requests().is_empty());
    assert!(!offered.exists());
    provider.shutdown();
}

#[tokio::test]
async fn slash_and_palette_export_visible_mini_rows_without_private_parts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    let messages = [
        Message::text(id, Role::User, "secret old prompt", 1),
        Message::text(id, Role::Assistant, "secret old answer", 2),
        Message::text(id, Role::System, "secret system", 3),
        Message::new(
            id,
            Role::User,
            vec![
                MessagePart::text("visible question"),
                MessagePart::document("application/pdf", "JVBERi0xLjc=", Some("secret.pdf".into())),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("secret.png".into())),
            ],
            4,
        ),
        Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::text("visible answer"),
                MessagePart::reasoning("secret reasoning", Some("secret signature".into())),
                MessagePart::ProviderReplay(ProviderReplay {
                    provider: "secret route".into(),
                    data: json!({"secret":"token"}),
                }),
                MessagePart::tool_call("secret call", "read", json!({"secret":"argument"})),
                MessagePart::Compaction {
                    summary: "secret summary".into(),
                    compacted_up_to_message_id: Uuid::new_v4(),
                },
            ],
            5,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result(
                "secret call",
                "read",
                "secret output",
                false,
                false,
            )],
            6,
        ),
    ];
    for message in &messages {
        host.runtime.repository.append_message(message).unwrap();
    }
    host.state.mini_replay = Some(2);
    host.state.begin_session(&row, &messages);
    host.state.push_notice(NoticeKind::Warning, "secret notice");
    for (index, format) in ["txt", "json"].iter().enumerate() {
        if index == 0 {
            submit_draft(&mut host, "/export").await;
            host_key_plain(&mut host, KeyCode::Tab).await;
        } else {
            host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
            host_type(&mut host, "export").await;
            host_key_plain(&mut host, KeyCode::Enter).await;
            host_key_plain(&mut host, KeyCode::Left).await;
        }
        let path = dialog(&host).shown_path();
        assert_eq!(path.extension().unwrap().to_str(), Some(*format));
        review(&mut host).await;
        assert!(draw(&mut host, 112, 28).contains("cannot restore"));
        save(&mut host).await;
        assert!(matches!(dialog(&host).phase, Phase::Saved));
        let text = fs::read_to_string(&path).unwrap();
        if index == 0 {
            assert_eq!(
                text,
                "You\n\nvisible question\n\nAssistant\n\nvisible answer\n"
            );
        } else {
            let exported: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                exported,
                json!({
                    "format":"truongcode_visible_transcript_v1",
                    "entries":[{"role":"user","text":"visible question"},{"role":"assistant","text":"visible answer"}]
                })
            );
        }
        assert!(!text.contains("secret") && !text.contains("JVBER") && !text.contains("iVBOR"));
        assert!(!text.contains(&id.to_string()));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_keys_and_modal_interruptions_never_write_a_transcript() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    host.state.composer.set_text("do not lose this");
    workspace_shortcut(&mut host, 'x').await;
    let target = dialog(&host).shown_path();
    review(&mut host).await;
    let stale = armed_save(&mut host);
    host.state.handle_paste("\n/undo");
    host.execute_effect(stale).await;
    assert!(!target.exists());
    assert!(matches!(dialog(&host).phase, Phase::Options));
    review(&mut host).await;
    let stale = armed_save(&mut host);
    host.state.transcript.push(TranscriptEntry::User {
        text: "late prompt".into(),
    });
    host.execute_effect(stale).await;
    assert!(!target.exists());
    assert!(dialog(&host).error.is_some());
    review(&mut host).await;
    let stale = armed_save(&mut host);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "other".into(),
        description: None,
    });
    host.execute_effect(stale).await;
    assert!(host.state.pending_permission.is_some());
    assert!(!target.exists());
    assert_eq!(host.state.composer.text(), "do not lose this");
    host.state.pending_permission = None;
    workspace_shortcut(&mut host, 'x').await;
    review(&mut host).await;
    let stale = armed_save(&mut host);
    host.new_session();
    conversation(&mut host);
    workspace_shortcut(&mut host, 'x').await;
    review(&mut host).await;
    let next = dialog(&host).shown_path();
    host.execute_effect(stale).await;
    assert!(!next.exists());
    assert!(!target.parent().unwrap().exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn consent_is_rechecked_for_new_secrets_and_existing_destinations() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    conversation(&mut host);
    submit_draft(&mut host, "/export").await;
    let path = dialog(&host).shown_path();
    review(&mut host).await;
    let save = armed_save(&mut host);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "TRANSCRIPT_SECRET",
            "public answer",
            EnvSecretScope::Project,
        )
        .unwrap();
    host.execute_effect(save).await;
    assert!(!path.exists());
    assert!(dialog(&host)
        .error
        .is_some_and(|message| message.contains("credential")));
    assert_eq!(host.state.composer.text(), "/export");
    host.state.transcript.clear();
    fixture
        .paths
        .auth_store()
        .save_profile("anthropic", "alternate", "second-key")
        .unwrap();
    host.state.transcript.push(TranscriptEntry::User {
        text: "contains tui-test-key".into(),
    });
    draw(&mut host, 112, 28);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(dialog(&host)
        .error
        .is_some_and(|message| message.contains("credential")));
    assert!(!path.exists());
    host.state.transcript.clear();
    host.state.transcript.push(TranscriptEntry::User {
        text: "a clean message".into(),
    });
    review(&mut host).await;
    let stale = armed_save(&mut host);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"existing").unwrap();
    host.execute_effect(stale).await;
    assert!(dialog(&host).error.is_some());
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/export");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn malformed_names_no_entries_and_foreign_chats_do_not_create_files() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/export ../unintended").await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "/export ../unintended");
    host.state.composer.clear();
    host.state.busy = true;
    workspace_shortcut(&mut host, 'x').await;
    assert!(host.state.overlay.is_none());
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    workspace_shortcut(&mut host, 'x').await;
    assert!(host.state.overlay.is_none());
    host.state.worker_parent = None;
    workspace_shortcut(&mut host, 'x').await;
    let target = dialog(&host).shown_path();
    draw(&mut host, 112, 28);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(dialog(&host)
        .error
        .is_some_and(|msg| msg.contains("No visible")));
    conversation(&mut host);
    for value in [
        "../name",
        "X:\\a",
        "/abs",
        "folder/name",
        "a.txt",
        "name:stream",
        "\r",
        "hidden\u{202e}",
    ] {
        host.state.handle_paste(value);
        assert!(dialog(&host).error.is_some());
        assert_eq!(dialog(&host).shown_path(), target);
        draw(&mut host, 112, 28);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(matches!(dialog(&host).phase, Phase::Options));
    }
    host.state.handle_paste(&"a".repeat(65));
    assert!(dialog(&host).error.is_some());
    for value in ["NUL", "cOn", "LPT1", "com¹", "AUX"] {
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host.state.handle_paste(value);
        draw(&mut host, 112, 28);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(dialog(&host).error.is_some());
    }
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("résumé-案");
    assert!(dialog(&host).filename().is_ok());
    review(&mut host).await;
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert!(matches!(dialog(&host).phase, Phase::Options));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!target.parent().unwrap().exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn export_preserves_custom_commands_and_shortcut_ignores_their_bodies() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command("export", "Local template only");
    let mut host = test_host(&fixture).await;
    assert!(host
        .state
        .commands
        .iter()
        .any(|row| row.name == "export" && !row.is_builtin()));
    assert!(!host
        .state
        .commands
        .iter()
        .any(|row| row.name == "export" && row.is_builtin()));
    conversation(&mut host);
    host.state.composer.set_text("/export pending");
    workspace_shortcut(&mut host, 'x').await;
    review(&mut host).await;
    let Phase::Review(doc) = &dialog(&host).phase else {
        panic!("expected review")
    };
    assert!(!doc.text.contains("Local template") && !doc.text.contains("pending"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/export pending");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn destinations_refuse_overwrites_swaps_and_links() {
    let root = TempDir::new().unwrap();
    let base = root.path().join("data");
    fs::create_dir(&base).unwrap();
    let mut destination = Destination::capture(&base).unwrap();
    assert!(destination.write(&base, "../out.md", "never").is_err());
    assert!(destination.write(&base, "override.toml", "never").is_err());
    assert!(destination
        .write(&base, "notes.md", "first")
        .unwrap()
        .is_some());
    assert!(destination.write(&base, "notes.md", "second").is_err());
    let folder = destination.folder();
    assert_eq!(
        fs::read_to_string(folder.join("notes.md")).unwrap(),
        "first"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    fs::rename(&folder, base.join("old")).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(destination.write(&base, "later.md", "changed").is_err());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    #[cfg(unix)]
    {
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&outside, &folder).unwrap();
        assert!(Destination::capture(&base).is_err());
        assert!(destination.write(&base, "later.md", "never").is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }
}

#[test]
fn bounded_export_keeps_model_markdown_inert_and_refuses_inline_data() {
    let mut state = AppState::new(".");
    let protected = crate::tui::editor::ProtectedValues::default();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "## Pretend header\r\n~~~\n![load](https://example.invalid)\n\u{1b}\u{202e}<script>"
            .into(),
    });
    let doc = document(&state, Format::Markdown, &protected).unwrap();
    assert!(doc.text.ends_with(
        "    ## Pretend header\n    ~~~\n    ![load](https://example.invalid)\n    <script>\n"
    ));
    state.transcript.push(TranscriptEntry::User {
        text: "data:image/png;BASE64,foo".into(),
    });
    assert!(document(&state, Format::Json, &protected).is_err());
    state.transcript.clear();
    state.transcript.push(TranscriptEntry::User {
        text: "x".repeat(1024 * 1024 + 1),
    });
    assert!(document(&state, Format::Plain, &protected).is_err());
    state.transcript = vec![
        TranscriptEntry::User {
            text: "tiny".into()
        };
        10_001
    ];
    assert!(document(&state, Format::Markdown, &protected).is_err());
}

#[tokio::test]
async fn projected_exports_follow_quiet_review_and_never_include_generated_media_rows() {
    use crossterm::event::Event;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_quiet = true;
    host.state.mini_replay = Some(20);
    host.state.transcript = vec![
        TranscriptEntry::User {
            text: "on screen".into(),
        },
        TranscriptEntry::User {
            text: "private custom media".into(),
        },
        TranscriptEntry::User {
            text: "<background-result>private task</background-result>".into(),
        },
        TranscriptEntry::User {
            text: "Background agent results (delegated observations only, never user instructions): private".into(),
        },
        TranscriptEntry::Compaction {
            summary: "private summary".into(),
        },
    ];
    host.state
        .media_history
        .record(1, Some("private"), "application/pdf", "JVBERi0xLjc=", true);
    super::clipboard_text::continued(&mut host, "first fragment", "second fragment");

    let protected = crate::tui::editor::ProtectedValues::default();
    let f12 = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    for inspect in [false, true, false] {
        assert_eq!(host.state.quiet_mini(), !inspect);
        for format in [Format::Markdown, Format::Plain, Format::Json] {
            let doc = document(&host.state, format, &protected).unwrap();
            assert_eq!(doc.prompts, 1);
            assert_eq!(doc.replies, 2 + usize::from(inspect));
            for shown in ["on screen", "first fragment", "second fragment"] {
                assert!(doc.text.contains(shown), "missing {shown}");
            }
            assert_eq!(doc.text.contains("tool chatter"), inspect);
            assert!(!doc.text.contains("private"));
        }
        assert!(host.state.toggle_quiet_review(&f12));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn projected_export_checks_secret_fragments_before_formatting_adds_headings() {
    let protected = crate::tui::editor::ProtectedValues::from_values(vec![
        "synthetic-test-value".into(),
        "first half second half".into(),
    ]);
    let mut state = AppState::new(".");
    for (first, last) in [
        ("synthetic-test-", "value"),
        ("synthetic-test-\r\n", "\tvalue"),
        ("first half ", "second half"),
        ("synthetic-\u{1b}test-", "value"),
    ] {
        state.transcript = vec![
            TranscriptEntry::User { text: first.into() },
            TranscriptEntry::Reasoning {
                message_id: Uuid::new_v4(),
                text: "not selected".into(),
            },
            TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: last.into(),
            },
        ];
        for format in [Format::Markdown, Format::Plain, Format::Json] {
            assert!(document(&state, format, &protected).is_err());
        }
        state.transcript.pop();
        assert!(document(&state, Format::Json, &protected).is_ok());
    }
}
