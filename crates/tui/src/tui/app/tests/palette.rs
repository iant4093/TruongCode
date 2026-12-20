use super::*;
use crate::tui::completions::{BuiltinCommand, SlashCommand, SlashCommandKind};
use crate::tui::display::Setting;
use crate::tui::palette::Palette;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn menu(host: &Host) -> &Palette {
    let Overlay::Palette(menu) = &host.state.overlay else {
        panic!("expected command palette")
    };
    menu
}

async fn search(host: &mut Host, query: &str) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste(query);
    assert_eq!(menu(host).query, query);
}

#[tokio::test]
async fn palette_shortcuts_restore_a_completion_and_search_settings_without_mutating_the_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "/");
    host_key_plain(&mut host, KeyCode::Down).await;
    let previous = host.state.overlay.clone();
    for (key, modifiers) in [
        ('p', KeyModifiers::CONTROL),
        ('P', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        ('k', KeyModifiers::SUPER),
    ] {
        host_key(&mut host, KeyCode::Char(key), modifiers).await;
        let initial = rendered_screen(&host.state);
        assert!(
            initial.contains("Ctrl+P")
                && initial.contains("Switch session")
                && initial.contains("Ctrl+L"),
            "{initial}"
        );
        assert_eq!(menu(&host).selected, 0);
        for (width, height) in [(1, 1), (9, 5), (25, 12), (75, 18)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| render::draw_interactive(frame, &mut host.state))
                .unwrap();
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
        assert_eq!(menu(&host).selected, menu(&host).page);
        host_key_plain(&mut host, KeyCode::PageUp).await;
        host.state.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(menu(&host).selected, 1);
        host.state.handle_paste("scroll\n/undo");
        assert!(menu(&host).invalid);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(menu(&host).invalid);
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(!menu(&host).invalid);
        host.state.handle_paste(&"x".repeat(129));
        assert!(menu(&host).invalid);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.overlay, previous);
        assert_eq!(host.state.composer.text(), "/");
    }
    let before = host.state.view;
    search(&mut host, "settings speed").await;
    assert_eq!(menu(&host).rows[0].title, "Scroll speed");
    host_key_plain(&mut host, KeyCode::Enter).await;
    let Overlay::Transcript { selected } = host.state.overlay else {
        panic!("expected display settings")
    };
    assert_eq!(Setting::ALL[selected], Setting::Speed);
    assert_eq!(host.state.view, before);
    assert_eq!(host.state.composer.text(), "/");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_consequential_commands_need_an_explicit_separate_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command(
        "q",
        "---\ndescription: Custom shortcut\n---\nprivate template content",
    );
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let initial = host.state.mode;
    for name in [
        "q",
        "undo",
        "redo",
        "compact",
        "build",
        "plan",
        "fork",
        "reload",
        "copy",
        "exit",
        "editor",
        "cd",
        "rename",
        "attach",
        "detach",
        "paste-image",
    ] {
        search(&mut host, name).await;
        let row = &menu(&host).rows[0];
        assert_eq!(row.command, name);
        assert!(row.prepare() && row.blocked(&host.state).is_none());
        assert!(!rendered_screen(&host.state).contains("private template"));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text().trim(), format!("/{name}"));
        assert!(!host.state.busy && !host.quitting && host.terminal_action.is_none());
        assert_eq!(host.session_id, owner);
        assert_eq!(host.state.mode, initial);
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text().trim(), format!("/{name}"));
        host.state.composer.clear();
        host.state.close_overlay();
    }
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_refuses_to_replace_files_recalled_text_or_live_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nbody\n%%EOF");
    submit_draft(&mut host, "/attach keep.pdf").await;
    search(&mut host, "undo").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("Draft kept"));
    assert!(host.state.composer.is_empty() && host.state.has_files());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("work in progress");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    search(&mut host, "rename").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    assert_eq!(host.state.composer.cursor(), cursor);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    search(&mut host, "new").await;
    let parent = host.session_id;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, parent);
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, parent);
    assert_eq!(host.state.composer.text(), "work in progress");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.has_files());
    host.state.composer.record_prompt("old prompt");
    assert!(host.state.composer.history_prev());
    search(&mut host, "attach").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.composer.history_next());
    assert_eq!(host.state.composer.text(), "work in progress");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn exact_id_search_is_workspace_scoped_and_does_not_switch_before_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let repository = host.runtime.repository.clone();
    let local = repository
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-model").with_title("Local match"),
        )
        .unwrap();
    let foreign = repository
        .create_session(
            &NewSession::new("another workspace", "test-model").with_title("Foreign title"),
        )
        .unwrap();
    repository
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-model")
                .with_title(foreign.id.to_string()),
        )
        .unwrap();
    host.state.composer.set_text("unsent");
    for id in [local.id, foreign.id] {
        search(&mut host, &id.to_string()).await;
        assert!(!format!("{:?}", host.state.overlay).contains(&id.to_string()));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, original);
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        assert_eq!(
            host.state.selected_session_record().map(|row| row.id),
            (id == local.id).then_some(local.id)
        );
        assert!(!rendered_screen(&host.state).contains("Foreign title"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent");
    }
    search(&mut host, &local.id.to_string()).await;
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.new_session();
    host.execute_effect(stale).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_ownership_interrupts_palettes_and_blocks_stale_or_busy_submissions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    for ask in ["permission", "secret", "question"] {
        search(&mut host, "ignored query").await;
        match ask {
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Read,
                target: "file".into(),
                description: None,
            }),
            "secret" => host.state.present_secret_request(PendingSecretRequest {
                id: Uuid::new_v4(),
                session_id,
                call_id: "env".into(),
                created_at: 1,
                name: "TEST_KEY".into(),
                reason: None,
                scope: EnvSecretScope::Project,
            }),
            _ => host.state.present_question(PendingQuestion {
                id: Uuid::new_v4(),
                session_id,
                call_id: "ask".into(),
                created_at: 1,
                questions: vec![crate::questions::QuestionPrompt {
                    question: "Which?".into(),
                    header: None,
                    options: Vec::new(),
                    multiple: false,
                    custom: true,
                }],
            }),
        }
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_key(&mut host, KeyCode::Char('k'), KeyModifiers::SUPER).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        if let Some(secret) = &host.state.pending_secret {
            assert!(secret.value.is_empty());
        }
        host.state.pending_permission = None;
        host.state.clear_secret_requests();
        host.state.clear_questions();
    }
    prepare_queue_job(&mut host);
    queue_text(&mut host, "hold this").await;
    search(&mut host, "model").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host.execute_effect(Effect::SendPrompt("stale".into()))
        .await;
    let completed = synthetic_turn(&host, TurnStopReason::Completed);
    host.handle_background(completed).await;
    assert_eq!(host.state.queued().unwrap()[0], "hold this");
    assert!(!host.state.followups.running(session_id));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.worker_parent = Some(Uuid::new_v4());
    search(&mut host, "agent").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("primary chat"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("problems");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Diagnostics(_)));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn custom_choices_are_bounded_and_can_never_resolve_to_a_replaced_entry() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    for i in 0..650 {
        let mut item = SlashCommand::builtin(BuiltinCommand::Help);
        item.kind = SlashCommandKind::Custom;
        item.name = format!("action-{i}");
        item.template = Some("private template".into());
        state.commands.push(item);
    }
    state.open_palette();
    assert!(
        matches!(&state.overlay,Overlay::Palette(menu) if menu.limited && menu.rows.len()==256)
    );
    state.handle_paste("action-649");
    assert!(matches!(&state.overlay,Overlay::Palette(menu) if menu.rows[0].command=="action-649"));
    state.commands.pop();
    assert!(state.accept_overlay_selection().is_empty());
    assert!(matches!(&state.overlay, Overlay::Palette(_)) && state.composer.is_empty());
}
