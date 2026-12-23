use super::*;
use crate::tui::workspace::{WorkspaceList, WorkspaceMenu};
use opencode_core::{normalize_path, permission::engine::PermissionMode};

fn menu(host: &Host) -> &WorkspaceMenu {
    let Overlay::Workspaces(menu) = &host.state.overlay else {
        panic!("expected workspace menu");
    };
    menu
}

fn frame(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

async fn open(host: &mut Host, query: &str) {
    workspace_shortcut(host, 'p').await;
    assert_eq!(menu(host).list, WorkspaceList::Projects);
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(menu(host).list.is_chats());
    host.state.handle_paste(query);
}

async fn select(host: &mut Host, id: Uuid) {
    open(host, &id.to_string()).await;
    assert_eq!(menu(host).matches.len(), 1);
    let text = frame(host, 110, 26);
    assert!(text.contains(&id.to_string()), "{text}");
    assert_eq!(menu(host).visible_chat, Some(id));
    host_key_plain(host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id, "{}", rendered_screen(&host.state));
}

fn saved(host: &Host, path: &std::path::Path, title: &str, model: &str) -> SessionRecord {
    host.runtime
        .repository
        .create_session(&NewSession::new(normalize_path(path), model).with_title(title))
        .unwrap()
}

#[tokio::test]
async fn open_chat_picker_filters_roots_and_requires_a_visible_exact_choice() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Older 界\u{202e}\u{1b} entry", "test-cheap");
    let recent = saved(&host, &target, "More recent", "test-cheap");
    let hidden = saved(&host, &target, "Archived title", "test-cheap");
    let repo = host.runtime.repository.clone();
    repo.set_session_archived(hidden.id, true).unwrap();
    repo.create_session(
        &NewSession::new(normalize_path(&target), "test-cheap")
            .with_parent_id(previous.id)
            .with_title("Child title"),
    )
    .unwrap();
    saved(&host, &target.join("missing"), "Missing root", "test-cheap");
    submit_draft(&mut host, "/open").await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    assert_eq!(
        menu(&host)
            .rows
            .iter()
            .filter(|r| r.target.path == target)
            .count(),
        1
    );
    assert!(menu(&host)
        .rows
        .iter()
        .any(|r| r.target.session == Some(recent.id)));
    assert!(rendered_screen(&host.state).contains("Ctrl+F"));
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    let view = frame(&mut host, 112, 25);
    assert!(
        view.contains("Chats across projects")
            && view
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("Older 界 entry"),
        "{view}"
    );
    for hidden in [
        "Archived title",
        "Child title",
        "Missing root",
        "\u{202e}",
        "\u{1b}",
    ] {
        assert!(!view.contains(hidden));
    }
    assert_eq!(menu(&host).rows.len(), 3);
    // On macOS the temporary project's absolute path itself contains
    // “folders”, so “older” is also a legitimate folder match.
    host.state.handle_paste("older SECOND 界");
    assert_eq!(menu(&host).matches.len(), 1);
    for (width, height) in [(1, 1), (44, 24), (90, 5)] {
        frame(&mut host, width, height);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, initial);
        assert!(menu(&host).visible_chat.is_none());
    }
    frame(&mut host, 110, 25);
    assert_eq!(menu(&host).visible_chat, Some(previous.id));
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).review.is_none());
    host.handle_terminal_event(Event::Resize(45, 12)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    frame(&mut host, 110, 25);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(menu(&host).visible_chat.is_none());
    saved(&host, &target, "Older third 界", "test-cheap");
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(menu(&host).matches.len(), 2);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(previous.id)
    );
    assert!(menu(&host).visible_chat.is_none());
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("private unsent");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("open chats across projects");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(menu(&host).list, WorkspaceList::Chats { focus: None });
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "private unsent");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_switch_preserves_parked_drafts_files_and_models_per_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut options = fixture.options();
    options.auto_approve = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let initial = host.session_id;
    let root = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    let first = saved(&host, &target, "Older target", "test-cheap");
    let second = saved(&host, &target, "Newer target", "test-model");
    let local = saved(&host, &root, "Second local chat", "test-model");
    let different = saved(&host, &root, "Other local model", "test-cheap");
    fixture.write_workspace_file("sample.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach sample.pdf").await;
    host.state.composer.set_text("private original draft");
    host.state.composer.move_left();
    let caret = host.state.composer.cursor();
    select(&mut host, local.id).await;
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.composer.set_text("second local draft");
    select(&mut host, different.id).await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(host.state.auto_approve);
    select(&mut host, initial).await;
    assert_eq!(host.state.composer.text(), "private original draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "sample.pdf")));
    fixture.write_workspace_file("editor.rs", "first\nsecond\n");
    let selection = crate::tui::editor_context::parse_selection(json!({
        "filePath":root.join("editor.rs"), "ranges":[{"selection":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}}}]
    }));
    assert!(host.receive_editor_selection(selection));
    assert!(host.state.current_editor().is_some());
    select(&mut host, first.id).await;
    assert_eq!(host.runtime.workspace_root, target);
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert_eq!(
        host.runtime.permission_engine.mode(),
        PermissionMode::Interactive
    );
    assert!(!host.state.auto_approve && !host.options.auto_approve);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert!(host.state.current_editor().is_none());
    assert!(!target.join("startup-ran").exists());
    assert!(host.runtime.loaded.config.mcp_servers.is_empty());
    std::fs::write(target.join("private.pdf"), "%PDF-1.7\nsecond\n%%EOF").unwrap();
    submit_draft(&mut host, "/attach private.pdf").await;
    host.state.composer.set_text("private target draft");
    select(&mut host, local.id).await;
    assert_eq!(host.runtime.workspace_root, root);
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(!host.options.auto_approve);
    assert_eq!(host.state.composer.text(), "second local draft");
    assert!(!host.state.has_files());
    select(&mut host, second.id).await;
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    host.state.composer.set_text("different target draft");
    select(&mut host, first.id).await;
    assert_eq!(host.state.composer.text(), "private target draft");
    assert_eq!(
        host.state.file_labels().next(),
        Some(("PDF", "private.pdf"))
    );
    select(&mut host, initial).await;
    assert_eq!(host.runtime.workspace_root, root);
    assert_eq!(host.state.composer.text(), "private original draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "sample.pdf")));
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_mini_replays_only_the_exact_older_chat_without_appending_messages() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut options = fixture.options();
    options.mini_replay = Some(1);
    options.mini_scrollback = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let source = host.session_id;
    let repo = host.runtime.repository.clone();
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "OLDER_PRIVATE_CHAT", "test-model");
    let message = Message::text(
        previous.id,
        opencode_core::Role::Assistant,
        "OTHER_PRIVATE_REPLY",
        previous.created_at,
    );
    repo.append_message(&message).unwrap();
    let latest = saved(&host, &target, "LATEST_PRIVATE_CHAT", "test-model");
    select(&mut host, previous.id).await;
    let view = frame(&mut host, 120, 30);
    assert!(view.contains("OTHER_PRIVATE_REPLY"), "{view}");
    assert!(!view.contains("LATEST_PRIVATE_CHAT"));
    select(&mut host, source).await;
    assert!(!frame(&mut host, 120, 30).contains("OTHER_PRIVATE_REPLY"));
    assert_eq!(repo.load_messages(previous.id).unwrap(), vec![message]);
    assert!(repo.load_messages(latest.id).unwrap().is_empty());
    assert!(repo.load_messages(source).unwrap().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn chosen(host: &mut Host, target: Uuid) -> Effect {
    open(host, &target.to_string()).await;
    frame(host, 120, 26);
    assert_eq!(menu(host).visible_chat, Some(target));
    assert!(!format!("{:?}", host.state.overlay).contains(&target.to_string()));
    let effects = host.state.choose_workspace(false);
    assert_eq!(effects.len(), 1);
    effects.into_iter().next().unwrap()
}

#[tokio::test]
async fn open_chat_never_substitutes_changed_sessions_or_a_replaced_directory() {
    use crate::tui::workspace::WorkspaceAction;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Same title", "test-cheap");
    saved(&host, &target, "Same title", "test-cheap");
    let repo = host.runtime.repository.clone();
    let running = Arc::clone(&host.runtime.lsp);
    host.state.composer.set_text("owner only");
    for change in [
        "source birth",
        "target birth",
        "owner directory",
        "other id",
        "agent",
        "archive",
        "rename",
        "source rename",
        "directory",
    ] {
        let mut effect = chosen(&mut host, previous.id).await;
        let Effect::Workspace {
            action: WorkspaceAction::Switch(ref mut row),
            ..
        } = effect
        else {
            unreachable!()
        };
        let pair = Arc::make_mut(row.chat.as_mut().unwrap());
        match change {
            // Keep every other field identical to model ID reuse after import.
            "source birth" => Arc::make_mut(&mut pair.source).created_at -= 1,
            "target birth" => pair.destination.created_at -= 1,
            "owner directory" => pair.directory.file ^= 1,
            "other id" => row.session = Some(Uuid::new_v4()),
            "agent" => {
                repo.set_session_agent(previous.id, Some("missing-agent"))
                    .unwrap();
            }
            "archive" => repo.set_session_archived(previous.id, true).unwrap(),
            "rename" => {
                repo.update_session_title(previous.id, "Renamed after review")
                    .unwrap();
            }
            "source rename" => {
                repo.update_session_title(source, "Changed owner").unwrap();
            }
            "directory" => {
                std::fs::rename(&target, target.with_file_name("retired")).unwrap();
                std::fs::create_dir(&target).unwrap();
            }
            _ => unreachable!(),
        }
        host.execute_effect(effect).await;
        assert_eq!(host.session_id, source, "{change}");
        assert!(Arc::ptr_eq(&running, &host.runtime.lsp), "{change}");
        assert_eq!(host.state.composer.text(), "owner only");
        assert_eq!(repo.list_sessions().unwrap().len(), 3);
        if change == "archive" {
            repo.set_session_archived(previous.id, false).unwrap();
        }
        if change == "agent" {
            repo.set_session_agent(previous.id, None).unwrap();
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_rejects_pending_approval_and_running_shell_without_cancelling_or_claiming() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let previous = saved(&host, &target, "Destination", "test-cheap");
    let effect = chosen(&mut host, previous.id).await;
    let entry = Arc::new(ShellEntry::new(
        previous.id,
        target.clone(),
        "unseen job",
        None,
    ));
    let registry = BackgroundShells::global();
    registry.register(Arc::clone(&entry)).unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert!(entry.status().is_running() && entry.kill_reason().is_none());
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
    });
    assert_eq!(registry.pending_notice_count(previous.id), 1);
    registry.remove_finished(previous.id);
    open(&mut host, &previous.id.to_string()).await;
    frame(&mut host, 120, 24);
    assert_eq!(menu(&host).visible_chat, Some(previous.id));
    let approval = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id: approval,
        session_id: source,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    assert!(!matches!(host.state.overlay, Overlay::Workspaces(_)));
    assert!(host.state.choose_workspace(false).is_empty());
    let pending = host.state.pending_permission.as_ref().unwrap();
    assert!(pending.answered.is_none() && pending.request.id == approval);
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn open_chat_parked_owner_move_or_config_failure_keeps_both_drafts_and_pauses_the_queue() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    let source = host.session_id;
    let previous = saved(&host, &target, "Previous chat", "test-model");
    let current = saved(&host, &target, "Current chat", "test-cheap");
    let repo = host.runtime.repository.clone();
    select(&mut host, previous.id).await;
    host.state.followups.begin(previous.id, 12, false);
    host.state.composer.set_text("paused target prompt");
    host.state.queue_draft(previous.id, 12);
    host.state.followups.pause();
    host.state.composer.set_text("private target input");
    select(&mut host, source).await;
    assert!(host.state.queued().is_none());
    host.state.composer.set_text("origin draft");
    let effect = chosen(&mut host, current.id).await;
    repo.move_session_to_workspace(previous.id, normalize_path(&root))
        .unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "origin draft");
    repo.move_session_to_workspace(previous.id, normalize_path(&target))
        .unwrap();
    let effect = chosen(&mut host, current.id).await;
    let config = target.join("opencode.toml");
    let original = std::fs::read(&config).unwrap();
    std::fs::write(&config, "broken configuration = [").unwrap();
    host.execute_effect(effect).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "origin draft");
    std::fs::write(&config, original).unwrap();
    select(&mut host, current.id).await;
    assert!(host.state.composer.is_empty() && host.state.queued().is_none());
    select(&mut host, previous.id).await;
    assert_eq!(host.state.composer.text(), "private target input");
    assert_eq!(host.state.queued().unwrap()[0], "paused target prompt");
    assert!(!host.state.followups.running(previous.id));
    select(&mut host, source).await;
    assert_eq!(host.state.composer.text(), "origin draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn folder_picker_must_paint_the_current_owner_and_filter_before_open_or_move() {
    use crossterm::event::KeyEventKind;
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let target = second_workspace(&fixture);
    let destination = saved(&host, &target, "Target", "test-cheap");
    host.state.composer.set_text("private source draft");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second").await;
    assert_eq!(menu(&host).matches.len(), 1);
    assert!(rendered_screen(&host.state).contains("second project"));
    for key in [KeyCode::Enter, KeyCode::Char('m')] {
        let mods = if key == KeyCode::Enter {
            KeyModifiers::NONE
        } else {
            KeyModifiers::CONTROL
        };
        host_key(&mut host, key, mods).await;
        assert!(menu(&host).visible_folder.is_none());
        assert_eq!(host.session_id, source);
    }
    paint_workspace_selection(&mut host);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
        assert!(host.state.handle_key(event, Instant::now()).is_empty());
        assert!(menu(&host).visible_folder.is_some());
    }
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    assert_eq!(host.session_id, source);
    host.state.handle_paste(" project");
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(host.state.choose_workspace(true).is_empty());
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    for interruption in [Event::Resize(40, 10), Event::FocusLost] {
        paint_workspace_selection(&mut host);
        host.handle_terminal_event(interruption).await;
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.state.choose_workspace(false).is_empty());
    }
    paint_workspace_selection(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    assert!(host.state.choose_workspace(false).is_empty());
    frame(&mut host, 120, 30);
    assert!(menu(&host).visible_folder.is_none());
    host.state.session_id = Some(source);
    paint_workspace_selection(&mut host);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: source,
        action: PermissionAction::Read,
        target: "file".into(),
        description: None,
    });
    assert!(menu(&host).visible_folder.is_none());
    frame(&mut host, 120, 30);
    assert!(menu(&host).visible_folder.is_none());
    host.state.pending_permission = None;
    assert!(host.state.choose_workspace(false).is_empty());
    assert_eq!(host.state.composer.text(), "private source draft");
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, destination.id);
    assert!(!target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn repeated_folder_names_show_distinct_parents_and_the_complete_selected_path() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for branch in ["north", "south"] {
        let path = f
            ._root
            .path()
            .join(branch)
            .join("same-parent")
            .join("shared-界");
        std::fs::create_dir_all(&path).unwrap();
        let destination = crate::runtime::canonicalize_workspace(&path).unwrap();
        saved(&host, &destination, "Identical title", "test-cheap");
    }
    workspace_shortcut(&mut host, 'p').await;
    host.state.handle_paste("shared-界");
    assert_eq!(menu(&host).matches.len(), 2);
    for (width, height) in [(1, 1), (27, 30), (110, 7)] {
        frame(&mut host, width, height);
        assert!(menu(&host).visible_folder.is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(menu(&host).matches.len(), 2);
    }
    let wide = frame(&mut host, 120, 30);
    for parent in ["north", "south"] {
        assert!(
            wide.contains(&format!("{parent} › … › shared-界")),
            "{wide}"
        );
    }
    let before = menu(&host).selection().unwrap().target.clone();
    let wrapped = frame(&mut host, 32, 30);
    assert!(wrapped.contains("shared"), "{wrapped}");
    assert_eq!(menu(&host).visible_folder.as_ref().unwrap().target, before);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let row = &mut items.rows[items.matches[items.selected]];
    assert_ne!(row.target.path, before.path);
    row.target.identity.file = row.target.identity.file.wrapping_add(1);
    assert!(host.state.choose_workspace(false).is_empty());
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let row = &mut items.rows[items.matches[items.selected]];
    row.target.path = std::path::PathBuf::from("short").join("blanks  ");
    let quoted = frame(&mut host, 120, 30);
    assert!(quoted.contains("blanks  ”"), "{quoted}");
    // Both sides of the 24-cell boundary contain intentional blanks.
    let Overlay::Workspaces(items) = &mut host.state.overlay else {
        panic!("folder picker missing")
    };
    let target = &mut items.rows[items.matches[items.selected]].target;
    target.path = std::path::PathBuf::from(format!("{}   界-end", "x".repeat(23)));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(28, 24)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    let rows = terminal
        .backend()
        .buffer()
        .content()
        .chunks(28)
        .collect::<Vec<_>>();
    let top = rows
        .iter()
        .position(|row| row.iter().filter(|c| c.symbol() == "x").count() == 23)
        .unwrap();
    let underline = ratatui::style::Modifier::UNDERLINED;
    for blank in [&rows[top][25], &rows[top + 1][2], &rows[top + 1][3]] {
        assert_eq!(blank.symbol(), " ");
        assert!(blank.modifier.contains(underline));
    }
    assert_eq!(rows[top + 1][4].symbol(), "界");
    assert!(menu(&host).visible_folder.is_some());
    frame(&mut host, 28, 8);
    assert!(menu(&host).visible_folder.is_none());
    assert!(host.state.choose_workspace(false).is_empty());
    for hidden in ['\u{202e}', '\u{200b}', '\u{2060}', '\u{feff}'] {
        let Overlay::Workspaces(items) = &mut host.state.overlay else {
            panic!("folder picker missing")
        };
        let row = &mut items.rows[items.matches[items.selected]];
        row.target.path.pop();
        row.target.path.push(format!("misleading{hidden}part"));
        row.label = format!("hidden{hidden}part");
        let unsafe_view = frame(&mut host, 120, 30);
        assert!(unsafe_view.contains("Cannot safely show") && !unsafe_view.contains(hidden));
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.state.choose_workspace(false).is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn scope(host: &mut Host) {
    host_key(host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
}

fn local(host: &Host) -> (&str, Option<Uuid>) {
    let Overlay::Sessions { query, action, .. } = &host.state.overlay else {
        panic!("expected local sessions")
    };
    assert!(action.is_browse());
    (query, host.state.selected_session_record().map(|s| s.id))
}

#[tokio::test]
async fn session_scope_preserves_query_exact_selection_and_draft_without_reading_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let initial = host.session_id;
    let target = second_workspace(&fixture);
    let expected = saved(
        &host,
        &host.runtime.workspace_root,
        "Shared 東京 older",
        "test-model",
    );
    let adjacent = saved(
        &host,
        &host.runtime.workspace_root,
        "Shared 東京 newest",
        "test-model",
    );
    let foreign = saved(&host, &target, "Shared 東京 external", "test-model");
    let repo = host.runtime.repository.clone();
    for row in [&expected, &adjacent, &foreign] {
        repo.append_message(&Message::text(
            row.id,
            Role::Assistant,
            "PRIVATE_HISTORY",
            row.created_at,
        ))
        .unwrap();
    }
    host.state.composer.set_text("original draft");
    host.open_sessions();
    host.state.handle_paste("Shared 東京");
    if local(&host).1 != Some(expected.id) {
        host_key_plain(&mut host, KeyCode::Down).await;
    }
    assert_eq!(local(&host), ("Shared 東京", Some(expected.id)));
    let screen = frame(&mut host, 130, 24);
    assert!(
        screen.contains("all projects") && !screen.contains("external"),
        "{screen}"
    );
    scope(&mut host).await;
    assert_eq!(menu(&host).query, "Shared 東京");
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(expected.id)
    );
    assert_eq!(menu(&host).matches.len(), 3);
    assert_eq!(menu(&host).visible_chat, None);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    let screen = frame(&mut host, 116, 24);
    assert!(
        screen.contains("this project")
            && screen.contains("external")
            && !screen.contains("PRIVATE_HISTORY"),
        "{screen}"
    );
    assert_eq!(menu(&host).visible_chat, Some(expected.id));
    scope(&mut host).await;
    assert_eq!(local(&host), ("Shared 東京", Some(expected.id)));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = frame(&mut host, 32, 16);
    assert!(screen.contains("Widen for chat ID"), "{screen}");
    for key in [
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Delete,
        KeyCode::F(2),
        KeyCode::F(3),
    ] {
        host_key_plain(&mut host, key).await;
        assert_eq!(local(&host).1, Some(expected.id));
    }
    let screen = frame(&mut host, 114, 24);
    assert!(
        screen.contains(&expected.id.to_string()) && !screen.contains("PRIVATE_HISTORY"),
        "{screen}"
    );
    host.handle_terminal_event(Event::Resize(36, 9)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, initial);
    assert_eq!(host.state.composer.text(), "original draft");
    assert!(host.state.composer.history().is_empty());
    frame(&mut host, 110, 21);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, expected.id);
    assert!(rendered_screen(&host.state).contains("PRIVATE_HISTORY"));
    assert!(repo.load_messages(initial).unwrap().is_empty());
    assert_eq!(repo.list_sessions().unwrap().len(), 4);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_exact_uuid_ignores_misleading_title_and_preserves_an_empty_filter_result() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let foreign = saved(
        &host,
        &second_workspace(&fixture),
        "Remote only",
        "test-model",
    );
    let id = foreign.id.to_string();
    let spoof = saved(&host, &host.runtime.workspace_root, &id, "test-model");
    host.open_sessions();
    host.state.handle_paste(&id);
    assert_eq!(local(&host), (id.as_str(), None));
    scope(&mut host).await;
    assert_eq!(menu(&host).query, id);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(foreign.id)
    );
    scope(&mut host).await;
    assert_eq!(local(&host), (id.as_str(), None));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, spoof.id);
    host.runtime
        .repository
        .set_session_archived(foreign.id, true)
        .unwrap();
    scope(&mut host).await;
    assert!(menu(&host).matches.is_empty());
    assert!(frame(&mut host, 105, 18).contains("No matching chats"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_refuses_replayed_keys_and_keeps_review_commands_in_their_own_mode() {
    use crate::tui::sessions::SessionAction;
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let row = saved(
        &host,
        &host.runtime.workspace_root,
        "Second local chat",
        "test-model",
    );
    let repo = host.runtime.repository.clone();
    host.state.composer.set_text("unchanged");
    host.open_sessions();
    host.state.handle_paste(&row.id.to_string());
    for (kind, modifiers) in [
        (KeyEventKind::Repeat, KeyModifiers::CONTROL),
        (
            KeyEventKind::Press,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ),
        (KeyEventKind::Release, KeyModifiers::CONTROL),
    ] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('a'), modifiers, kind);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        assert_eq!(local(&host).1, Some(row.id));
    }
    host_key_plain(&mut host, KeyCode::F(2)).await;
    scope(&mut host).await;
    host.state.handle_paste("renamed");
    assert!(matches!(
        &host.state.overlay,
        Overlay::Sessions {
            action: SessionAction::Rename { .. },
            ..
        }
    ));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    scope(&mut host).await;
    host.state.handle_paste("y\r");
    assert!(matches!(
        &host.state.overlay,
        Overlay::Sessions {
            action: SessionAction::ConfirmDelete { .. },
            ..
        }
    ));
    assert!(repo.get_session(row.id).unwrap().is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    scope(&mut host).await;
    assert!(host.delete_review.is_none());
    assert!(menu(&host).list.is_chats());
    host.state.busy = true;
    scope(&mut host).await;
    assert!(menu(&host).list.is_chats());
    host.state.busy = false;
    scope(&mut host).await;
    assert_eq!(local(&host).1, Some(row.id));
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "unchanged");
    assert_eq!(repo.get_session(row.id).unwrap(), Some(row));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_bounds_paste_and_never_shortens_an_overlong_transferred_query() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    host.state.composer.set_text("keep this draft");
    for invalid in [
        "one\ntwo".to_owned(),
        "left\u{202e}right".into(),
        "x".repeat(81),
    ] {
        host.open_sessions();
        host.state.handle_paste(&invalid);
        assert_eq!(local(&host), ("", None));
        assert!(frame(&mut host, 104, 23).contains("Use one line"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(local(&host), ("", None));
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    host.open_sessions();
    host.state.handle_paste("kept");
    host.state.handle_paste(" argument");
    assert_eq!(local(&host).0, "kept argument");
    scope(&mut host).await;
    host.state.handle_paste(&"z".repeat(73));
    let full = menu(&host).query.clone();
    assert!(full.len() > 80);
    scope(&mut host).await;
    assert_eq!(menu(&host).query, full);
    assert!(frame(&mut host, 105, 22).contains("Ctrl+A needs a plain filter"));
    assert_eq!(menu(&host).visible_chat, None);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "keep this draft");
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_scope_rejects_stale_rows_owners_archives_filters_and_permissions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let repo = host.runtime.repository.clone();
    for changed in [
        "refresh",
        "selection",
        "owner",
        "archive",
        "rename",
        "permissions",
    ] {
        let row = saved(
            &host,
            &host.runtime.workspace_root,
            &format!("Saved {changed}"),
            "test-model",
        );
        host.state.composer.set_text("my draft");
        host.open_sessions();
        host.state.handle_paste(&row.id.to_string());
        scope(&mut host).await;
        scope(&mut host).await;
        let screen = frame(&mut host, 104, 23);
        assert!(screen.contains(&row.id.to_string()), "{screen}");
        let mut effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(effects.len(), 1);
        let effect = effects.pop().unwrap();
        match changed {
            "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
            "selection" => host_key_plain(&mut host, KeyCode::Backspace).await,
            "owner" => {
                repo.update_session_title(original, "Changed owner")
                    .unwrap();
            }
            "archive" => repo.set_session_archived(row.id, true).unwrap(),
            "rename" => {
                repo.update_session_title(row.id, "Changed row").unwrap();
            }
            "permissions" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            _ => unreachable!(),
        }
        frame(&mut host, 92, 23);
        host.execute_effect(effect).await;
        assert_eq!(host.session_id, original, "{changed}");
        assert_eq!(host.state.composer.text(), "my draft", "{changed}");
        assert!(repo.load_messages(row.id).unwrap().is_empty());
        host.state.close_overlay();
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_scope_ignores_a_title_that_impersonates_a_foreign_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    host.state.composer.insert_str("original draft");
    let remote = saved(
        &host,
        &second_workspace(&fixture),
        "Foreign chat",
        "test-model",
    );
    let marker = format!("@session:{}", remote.id);
    let impostor = saved(&host, &host.runtime.workspace_root, &marker, "test-model");
    host.open_sessions();
    host.state.handle_paste(&marker);
    assert_eq!(
        local(&host),
        (marker.as_str(), None),
        "title impostor {}",
        impostor.id
    );
    scope(&mut host).await;
    assert_eq!(menu(&host).query, marker);
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(
        menu(&host).selection().unwrap().target.session,
        Some(remote.id)
    );
    scope(&mut host).await;
    assert_eq!(local(&host), (marker.as_str(), None));
    let _ = frame(&mut host, 100, 23);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, current);
    assert_eq!(host.state.composer.text(), "original draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_invalid_paste_never_reuses_or_constructs_a_reference() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    host.rename_session(current, "Author".into());
    host.new_session();
    let active = host.session_id;
    let marker = format!("@session:{current}");
    host.state.composer.insert_str("kept");
    for all in [false, true] {
        for bad in [
            marker.replace(':', ":\n"),
            marker.replace(':', ":\u{200b}"),
            "x".repeat(65537),
        ] {
            for armed in [false, true] {
                if all {
                    host.open_sessions();
                    scope(&mut host).await;
                } else {
                    host.state.browse_tabs(String::new(), None, false);
                }
                if armed {
                    host.state.handle_paste(&marker);
                    let screen = frame(&mut host, 102, 24);
                    assert!(screen.contains(&current.to_string()), "{screen}");
                }
                host.state.handle_paste(&bad);
                let _ = frame(&mut host, 102, 24);
                let previous = if armed { marker.as_str() } else { "" };
                if all {
                    assert_eq!(menu(&host).query, previous);
                    assert!(
                        menu(&host).selection().is_none() && menu(&host).visible_chat.is_none()
                    );
                } else {
                    assert!(
                        matches!(&host.state.overlay,Overlay::Tabs{query,matches,painted:None,..} if query==previous && matches.is_empty())
                    );
                }
                host_key_plain(&mut host, KeyCode::Enter).await;
                assert_eq!(host.session_id, active);
                host_key_plain(&mut host, KeyCode::Esc).await;
                assert_eq!(host.state.composer.text(), "kept");
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_stale_records_and_explicit_denials_cannot_open_a_saved_chat() {
    let provider = MockAnthropic::start().await;
    for change in [
        "geometry",
        "rename",
        "archive",
        "owner",
        "policy",
        "changed_policy",
        "selection",
        "refresh",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if change == "policy" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let current = host.session_id;
        host.state.composer.insert_str("original");
        let target = saved(
            &host,
            &host.runtime.workspace_root,
            "Review me",
            "test-model",
        );
        let marker = format!("@session:{}", target.id);
        host.open_sessions();
        host.state.handle_paste(&marker);
        assert!(frame(&mut host, 102, 24).contains(&target.id.to_string()));
        let mut effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(effects.len(), 1);
        let repo = host.runtime.repository.clone();
        match change {
            "geometry" => host
                .state
                .check_lookup_screen(ratatui::layout::Size::new(32, 16)),
            "rename" => {
                repo.update_session_title(target.id, "Changed").unwrap();
            }
            "owner" => {
                repo.update_session_title(current, "Changed owner").unwrap();
            }
            "archive" => repo.set_session_archived(target.id, true).unwrap(),
            "selection" => host_key_plain(&mut host, KeyCode::Backspace).await,
            "refresh" => host_key_plain(&mut host, KeyCode::F(5)).await,
            "changed_policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "policy" => {}
            _ => unreachable!(),
        }
        let _ = frame(&mut host, 102, 24);
        host.execute_effect(effects.remove(0)).await;
        assert_eq!(host.session_id, current, "{change}");
        assert_eq!(host.state.composer.text(), "original", "{change}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn session_literal_project_lookup_only_opens_after_a_fresh_authorized_choice() {
    let provider = MockAnthropic::start().await;
    for case in [
        "ready", "geometry", "resize", "rename", "retype", "archive", "denied",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "denied" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let original = host.session_id;
        let dir = second_workspace(&fixture);
        let target = saved(&host, &dir, "Other project", "test-model");
        let marker = format!("@session:{}", target.id);
        let _ = saved(&host, &host.runtime.workspace_root, &marker, "test-model");
        host.state.composer.insert_str("keep this");
        host.open_sessions();
        host.state.handle_paste(&marker);
        scope(&mut host).await;
        assert!(host.state.choose_workspace(false).is_empty());
        assert!(frame(&mut host, 112, 31).contains(&target.id.to_string()));
        let mut effects = host.state.choose_workspace(false);
        assert_eq!(effects.len(), 1, "{case}");
        let repo = host.runtime.repository.clone();
        match case {
            "geometry" => host
                .state
                .check_lookup_screen(ratatui::layout::Size::new(30, 12)),
            "resize" => {
                host.handle_terminal_event(Event::Resize(100, 32)).await;
            }
            "rename" => {
                repo.update_session_title(target.id, "Changed").unwrap();
            }
            "archive" => repo.set_session_archived(target.id, true).unwrap(),
            "retype" => {
                host_key_plain(&mut host, KeyCode::Backspace).await;
                host.state.handle_paste(&marker[marker.len() - 1..]);
            }
            "ready" | "denied" => {}
            _ => unreachable!(),
        }
        let _ = frame(&mut host, 112, 31);
        host.execute_effect(effects.remove(0)).await;
        if case == "ready" {
            assert_eq!(host.session_id, target.id);
            assert_eq!(
                normalize_path(&host.runtime.workspace_root),
                normalize_path(&dir)
            );
        } else {
            assert_eq!(host.session_id, original, "{case}");
            assert_eq!(host.state.composer.text(), "keep this", "{case}");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
