use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::{normalize_path, SnapshotRecord};

fn seed(host: &mut Host, target: &Path) -> SessionRecord {
    let id = host.session_id;
    host.rename_session(id, "Plan a release".to_owned());
    host.runtime
        .repository
        .create_session(
            &NewSession::new(normalize_path(target), "test-cheap").with_title("Destination notes"),
        )
        .unwrap()
}

async fn review(host: &mut Host) {
    submit_draft(host, "/move").await;
    let list = rendered_screen(&host.state);
    assert!(
        list.contains("Move chat to") && list.contains("second project"),
        "{list}"
    );
    paint_workspace_selection(host);
    host_key_plain(host, KeyCode::Enter).await;
    let confirm = fork_picker::draw(host, 120, 30);
    assert!(
        confirm.contains("Move this chat?") && confirm.contains("second project"),
        "{confirm}"
    );
}

#[tokio::test]
async fn workspace_pointer_never_confirms_or_opens_the_move_review() {
    use super::open_chat::{gesture, workspace_point};
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, ScrollDown, Up},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let original = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    seed(&mut host, &target);
    submit_draft(&mut host, "/move").await;
    let point = workspace_point(&mut host, "second project  ·  Project");
    assert!(!rendered_screen(&host.state).contains("Destination notes"));
    gesture(&mut host, Down(Left), point).await;
    assert!(host.state.tabs.picker.as_ref().unwrap().waiting());
    gesture(&mut host, Up(Left), point).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Workspaces(menu) if menu.visible_folder.is_none() && menu.review.is_none())
    );
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(fork_picker::draw(&mut host, 120, 30).contains("Move this chat?"));
    assert!(host.state.tabs.picker.is_none());
    let review = host.state.overlay.clone();
    for kind in [Down(Left), Up(Left), ScrollDown] {
        gesture(&mut host, kind, point).await;
        assert_eq!(host.state.overlay, review);
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.runtime.workspace_root, original);
    assert!(!target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_move_pages_only_in_the_destination_list_and_never_confirms_a_move() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    seed(&mut host, &target);
    submit_draft(&mut host, "/move").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Home).await;
    assert!(host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay, Overlay::Workspaces(menu) if menu.review.is_none() && menu.visible_folder.is_none())
    );
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = fork_picker::draw(&mut host, 120, 30);
    assert!(screen.contains("Move this chat?") && screen.contains("second project"));
    let reviewed = host.state.overlay.clone();
    for key in [
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ] {
        host_key_plain(&mut host, key).await;
        assert_eq!(host.state.overlay, reviewed);
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.runtime.workspace_root, original);
    assert!(!target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_move_requires_explicit_confirmation_and_rebuilds_the_destination() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&f);
    let mut options = f.options();
    options.auto_approve = true;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let original = host.runtime.workspace_root.clone();
    let primary = host.session_id;
    let existing = seed(&mut host, &target);
    let db = host.runtime.repository.clone();
    let chat = db.get_session(primary).unwrap().unwrap();
    let worker = db
        .create_session(
            &NewSession::new(chat.workspace_path.clone(), "test-model").with_parent_id(primary),
        )
        .unwrap();
    let message = Message::text(primary, Role::User, "Preserved transcript", 1);
    db.append_message(&message).unwrap();
    let checkpoint = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: worker.id,
        message_id: message.id,
        git_tree_oid: "1".repeat(40),
        files: vec!["src/edited.rs".to_owned()],
        created_at: 2,
    };
    db.insert_snapshot(&checkpoint).unwrap();
    f.write_workspace_file("keep.txt", "untouched");
    review(&mut host).await;
    let preview = rendered_screen(&host.state);
    assert!(
        preview.contains("Workers moving with this chat · 1"),
        "{preview}"
    );
    assert!(preview.contains("Undo points to discard · 1"));
    assert!(preview.contains("effort overrides and worker names"));
    assert!(preview.contains("Clears saved goals and working directories."));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste("y");
    let repeated =
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Char('n')).await;
    assert_eq!(host.runtime.workspace_root, original);
    assert_eq!(db.review_session_move(primary).unwrap().snapshot_count(), 1);
    assert!(host.state.auto_approve && host.state.composer.is_empty());
    review(&mut host).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(
        host.runtime.workspace_root,
        target,
        "{}",
        rendered_screen(&host.state)
    );
    assert_eq!(host.session_id, primary);
    assert_eq!(host.runner.config().session_id, primary);
    assert_eq!(host.runner.config().model.id, chat.model_id);
    assert!(host
        .runner
        .config()
        .system_prompt
        .contains("Second project rules"));
    assert!(host.runtime.loaded.config.mcp_servers.is_empty());
    assert!(!host.options.auto_approve && !host.state.auto_approve);
    assert_eq!(
        host.runtime.permission_engine.mode(),
        PermissionMode::Interactive
    );
    assert_eq!(
        db.get_session(worker.id).unwrap().unwrap().workspace_path,
        normalize_path(&target)
    );
    assert_eq!(db.review_session_move(primary).unwrap().snapshot_count(), 0);
    assert_eq!(db.get_session(existing.id).unwrap().unwrap(), existing);
    assert_eq!(db.load_messages(primary).unwrap(), vec![message]);
    assert!(rendered_screen(&host.state).contains("Preserved transcript"));
    assert_eq!(
        std::fs::read(original.join("keep.txt")).unwrap(),
        b"untouched"
    );
    assert!(!target.join("keep.txt").exists() && !target.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn terminal_move_refuses_changed_source_replaced_folder_and_invalid_project_config() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&f);
    let mut host = test_host(&f).await;
    let original = host.runtime.workspace_root.clone();
    let id = host.session_id;
    seed(&mut host, &target);
    let db = host.runtime.repository.clone();
    review(&mut host).await;
    db.append_message(&Message::text(id, Role::User, "arrived while reviewing", 3))
        .unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(host.runtime.workspace_root, original);
    assert_eq!(
        db.get_session(id).unwrap().unwrap().workspace_path,
        normalize_path(&original)
    );
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    review(&mut host).await;
    std::fs::rename(&target, target.with_extension("previous")).unwrap();
    std::fs::create_dir(&target).unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(host.runtime.workspace_root, original);
    assert_eq!(
        db.get_session(id).unwrap().unwrap().workspace_path,
        normalize_path(&original)
    );
    std::fs::write(target.join("opencode.toml"), "[invalid SECRET_DO_NOT_ECHO").unwrap();
    review(&mut host).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(host.runtime.workspace_root, original);
    assert_eq!(host.session_id, id);
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert!(!rendered_screen(&host.state).contains("SECRET_DO_NOT_ECHO"));
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn terminal_move_protects_parked_inputs_and_returns_to_a_project_without_chats() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&f);
    let mut host = test_host(&f).await;
    let source = host.runtime.workspace_root.clone();
    let id = host.session_id;
    let existing = seed(&mut host, &target);
    host.state.composer.set_text("source stash");
    host.state.stash_draft();
    submit_draft(&mut host, "/open ../second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, existing.id);
    host.state.composer.set_text("destination input");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "Plan a release").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id);
    host.state.composer.set_text("private source draft");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second project").await;
    paint_workspace_selection(&mut host);
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "private source draft");
    assert_eq!(host.runtime.workspace_root, source);
    host.state.composer.clear();
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, "second project").await;
    paint_workspace_selection(&mut host);
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
    assert!(fork_picker::draw(&mut host, 120, 30).contains("Move this chat?"));
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(host.session_id, id);
    assert_eq!(host.runtime.workspace_root, target);
    assert!(host.state.composer.is_empty());
    assert_eq!(host.state.stash_len(), 0);
    host.load_session(existing.id).await;
    assert_eq!(host.state.composer.text(), "destination input");
    workspace_shortcut(&mut host, 'p').await;
    host_type(&mut host, source.file_name().unwrap().to_str().unwrap()).await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, source);
    assert_ne!(host.session_id, id);
    assert!(host.state.composer.is_empty());
    assert_eq!(host.state.stash_len(), 1);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn terminal_move_to_an_existing_checkout_never_runs_setup_or_creates_a_spare_chat() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let primary = host.session_id;
    f.write_workspace_file(
        "opencode.toml",
        "[worktree]\nstartup = 'echo no > startup-ran'\n",
    );
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "opencode.toml"],
        &[
            "-c",
            "user.email=test@example.test",
            "-c",
            "user.name=Test",
            "commit",
            "-qm",
            "Test",
        ],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(&f.workspace)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let checkout = crate::worktrees::create_for_run(
        &host.runtime.workspace_root,
        &f.paths.data_dir,
        "review-work",
    )
    .unwrap();
    submit_draft(&mut host, "/move review-work").await;
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("Move chat to") && screen.contains("review-work"),
        "{screen}"
    );
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(fork_picker::draw(&mut host, 120, 30).contains("Y Move chat"));
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(
        host.runtime.workspace_key,
        checkout.path,
        "{}",
        rendered_screen(&host.state)
    );
    assert_eq!(host.session_id, primary);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(!host.runtime.workspace_root.join("startup-ran").exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_move_cannot_accept_a_hidden_destination() {
    use crate::tui::terminal_pane::Panel;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let original = host.runtime.workspace_root.clone();
    let target = second_workspace(&fixture);
    seed(&mut host, &target);
    review(&mut host).await;
    // Use a fixed-width label in this renderer test. Never execute a move.
    let Overlay::Workspaces(menu) = &mut host.state.overlay else {
        panic!()
    };
    menu.review.as_mut().unwrap().destination.path = "x".repeat(70).into();
    let height = (14..=30)
        .find(|h| fork_picker::draw(&mut host, 112, *h).contains("Y Move chat"))
        .unwrap();
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let split = fork_picker::draw(&mut host, 112, height);
    assert!(split.contains("Enlarge to review"));
    assert!(
        matches!(&host.state.overlay, Overlay::Workspaces(menu) if !menu.review.as_ref().unwrap().visible)
    );
    assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
    assert!(host.state.terminals.shutdown().await);
    assert!(fork_picker::draw(&mut host, 112, height).contains("Y Move chat"));
    assert!(
        matches!(&host.state.overlay, Overlay::Workspaces(menu) if menu.review.as_ref().unwrap().visible)
    );
    assert_eq!(host.runtime.workspace_root, original);
}

#[tokio::test]
async fn terminal_move_cannot_confirm_a_review_before_paint_or_after_clipping() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let target = second_workspace(&fixture);
    seed(&mut host, &target);
    let id = host.session_id;
    let db = host.runtime.repository.clone();
    submit_draft(&mut host, "/move").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(&host.state.overlay, Overlay::Workspaces(menu) if menu.review.is_none()));
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let original = db.get_session(id).unwrap().unwrap();
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(fork_picker::draw(&mut host, 120, 30).contains("Y Move chat"));
    host.handle_terminal_event(Event::Resize(32, 15)).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_eq!(db.get_session(id).unwrap().unwrap(), original);
    for (w, h) in [(32, 15), (100, 8)] {
        let clipped = fork_picker::draw(&mut host, w, h);
        assert!(clipped.contains("Enlarge to review") && !clipped.contains("Y Move chat"));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert_eq!(db.get_session(id).unwrap().unwrap(), original);
        assert!(fork_picker::draw(&mut host, 120, 30).contains("Y Move chat"));
    }
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert_ne!(
        db.get_session(id).unwrap().unwrap().workspace_path,
        original.workspace_path
    );
}
