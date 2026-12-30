use super::*;
use crate::{
    tui::workspace::WorkspaceMenu,
    worktrees::{validate_worktree_name, worktree_base_dir},
};
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction, PermissionRequest};

pub(super) fn git(f: &TuiFixture, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(&f.workspace)
        .args([
            "-c",
            "user.email=test@example.test",
            "-c",
            "user.name=Test",
            "-c",
            "commit.gpgSign=false",
        ])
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
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub(super) fn init(f: &TuiFixture, config: &str) {
    f.write_workspace_file("opencode.toml", config);
    f.write_workspace_file("tracked.txt", "committed");
    git(f, &["init", "-q", "-b", "main"]);
    git(f, &["add", "opencode.toml", "tracked.txt"]);
    git(f, &["commit", "-qm", "fixture"]);
}

fn menu(host: &Host) -> &WorkspaceMenu {
    let Overlay::Workspaces(menu) = &host.state.overlay else {
        panic!(
            "expected a worktree picker, got {}",
            rendered_screen(&host.state)
        )
    };
    menu
}

async fn open(host: &mut Host) {
    submit_draft(host, "/worktrees").await;
    let screen = fork_picker::draw(host, 120, 32);
    assert!(screen.contains("Ctrl+N"), "{screen}");
    host_key(host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert!(
        host.state.checking_out(),
        "{}",
        rendered_screen(&host.state)
    );
}

async fn review(host: &mut Host, name: &str) -> PathBuf {
    open(host).await;
    host_type(host, name).await;
    host_key_plain(host, KeyCode::Enter).await;
    let form = menu(host).checkout.as_ref().unwrap();
    assert!(!form.visible);
    assert!(form.review.is_some(), "{}", rendered_screen(&host.state));
    PathBuf::from(form.review.as_ref().unwrap().plan.destination())
}

fn paint(host: &mut Host) -> String {
    let screen = fork_picker::draw(host, 128, 32);
    assert!(screen.contains("Enter Create and open"), "{screen}");
    assert!(menu(host).checkout.as_ref().unwrap().visible);
    screen
}

#[tokio::test]
async fn new_worktree_switches_to_a_clean_chat_and_keeps_original_edits_without_running_setup() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut opts = f.options();
    opts.auto_approve = true;
    let runtime = Runtime::build(opts.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, opts).unwrap();
    let original = host.runtime.workspace_root.clone();
    let source = host.session_id;
    init(
        &f,
        concat!(
            "default_model = 'test-cheap'\n[agents.build]\nmodel = 'test-cheap'\n",
            "[worktree]\nstartup = 'echo unsafe > startup-ran'\n",
            "[mcp.servers.untrusted]\ncommand = 'project-command-must-not-run'\n",
        ),
    );
    f.write_workspace_file("tracked.txt", "dirty");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.write_workspace_file(
            ".git/hooks/post-checkout",
            "#!/bin/sh\necho unsafe > hook-ran\n",
        );
        std::fs::set_permissions(
            f.workspace.join(".git/hooks/post-checkout"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let path = review(&mut host, "review-work").await;
    assert_eq!(
        path,
        worktree_base_dir(
            &crate::runtime::canonicalize_workspace(&f.paths.data_dir).unwrap(),
            &original
        )
        .join("review-work")
    );
    let screen = paint(&mut host);
    assert!(
        screen.contains("main")
            && screen.contains("truongcode/review-work")
            && screen.contains(&git(&f, &["rev-parse", "HEAD"])),
        "{screen}"
    );
    assert!(!path.exists());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.runtime.workspace_root,
        path,
        "{}",
        rendered_screen(&host.state)
    );
    assert_ne!(host.session_id, source);
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(!host.options.auto_approve);
    assert!(host.active_job.is_none());
    assert!(host.state.composer.is_empty());
    assert_eq!(
        std::fs::read_to_string(path.join("tracked.txt")).unwrap(),
        "committed"
    );
    assert_eq!(f.read_workspace_file("tracked.txt"), "dirty");
    assert!(!path.join("startup-ran").exists() && !path.join("hook-ran").exists());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 2);
    submit_draft(&mut host, "/worktrees").await;
    host_type(&mut host, "main checkout").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).visible_folder.is_none());
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.runtime.workspace_root,
        original,
        "{}",
        rendered_screen(&host.state)
    );
    assert_eq!(host.session_id, source);
    assert!(path.is_dir());
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_generated_name_requires_a_visible_review_and_escape_restores_filter() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    submit_draft(&mut host, "/worktrees").await;
    host_type(&mut host, "main").await;
    let before = menu(&host).clone();
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.name.starts_with("work-"));
    validate_worktree_name(&form.name).unwrap();
    let path = PathBuf::from(form.review.as_ref().unwrap().plan.destination());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    paint(&mut host);
    let reviewed = menu(&host).clone();
    for code in [
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Home,
        KeyCode::End,
    ] {
        host_key_plain(&mut host, code).await;
        assert_eq!(menu(&host), &reviewed);
        assert!(!host.state.paging_chats);
        assert!(!path.exists());
    }
    for (w, h) in [(1, 1), (32, 16), (100, 8)] {
        let tiny = fork_picker::draw(&mut host, w, h);
        assert!(!tiny.contains("Enter Create and open"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!path.exists());
        paint(&mut host);
    }
    host.handle_terminal_event(Event::Resize(40, 10)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    paint(&mut host);
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(menu(&host), &before);
    assert!(!path.exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_modal_interrupts_and_invalidates_pending_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    let path = review(&mut host, "protected").await;
    paint(&mut host);
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    host.execute_effect(stale).await;
    assert!(host.state.pending_permission.is_some());
    assert!(!host.state.checking_out() && !path.exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_rejects_invalid_inputs_and_paste_never_submits_or_changes_a_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    open(&mut host).await;
    for invalid in [
        "bad\nbranch",
        "../outside",
        "aux.ext",
        ".name",
        "foo.lock",
        "foo..bar",
        "--help",
        "a\u{1b}b",
        &"a".repeat(65),
    ] {
        host.state.handle_paste(invalid);
        host_key_plain(&mut host, KeyCode::Enter).await;
        let form = menu(&host).checkout.as_ref().unwrap();
        assert!(
            form.review.is_none() && form.error.is_some(),
            "unexpectedly accepted {invalid:?}"
        );
        assert!(host.state.composer.is_empty());
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    }
    host.state.handle_paste("valid-name");
    assert!(menu(&host).checkout.as_ref().unwrap().review.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    paint(&mut host);
    host.state.handle_paste("\n");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.checking_out());
    host_key_plain(&mut host, KeyCode::Backspace).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.review.is_none());
    assert_eq!(form.name, "valid-name");
    assert!(host.state.composer.is_empty());
    assert!(!f.paths.data_dir.join("worktrees").exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_rechecks_head_session_and_occupied_path_without_deleting_anything() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let source = host.session_id;
    init(&f, "");
    let path = review(&mut host, "renamed").await;
    paint(&mut host);
    host.rename_session(source, "Updated source".into());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    let path = review(&mut host, "stale").await;
    paint(&mut host);
    git(&f, &["commit", "--allow-empty", "-qm", "new HEAD"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    let path = review(&mut host, "occupied").await;
    paint(&mut host);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("keep"), "mine").unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(std::fs::read_to_string(path.join("keep")).unwrap(), "mine");
    assert!(!path.join(".git").exists());
    assert_eq!(git(&f, &["branch", "--format=%(refname:short)"]), "main");
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_refuses_draft_worker_plan_busy_jobs_and_stale_tickets() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let source = host.session_id;
    init(&f, "");
    host.state.composer.set_text("my private draft");
    workspace_shortcut(&mut host, 'w').await;
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert!(!host.state.checking_out());
    assert_eq!(host.state.composer.text(), "my private draft");
    host.state.composer.clear();
    for i in 0..4 {
        let path = review(&mut host, "blocked").await;
        paint(&mut host);
        let ticket = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        match i {
            0 => host.state.worker_parent = Some(Uuid::new_v4()),
            1 => host.state.mode = AgentMode::Plan,
            2 => host.active_job = Some(99),
            _ => host_key_plain(&mut host, KeyCode::Esc).await,
        }
        host.execute_effect(ticket.clone()).await;
        host.active_job = None;
        host.state.worker_parent = None;
        host.state.mode = AgentMode::Build;
        assert!(!path.exists());
        host.state.close_overlay();
        host.execute_effect(ticket).await;
        assert!(!path.exists());
    }
    let path = review(&mut host, "running").await;
    paint(&mut host);
    let entry = Arc::new(ShellEntry::new(
        source,
        host.runtime.workspace_root.clone(),
        "busy",
        None,
    ));
    let registry = BackgroundShells::global();
    registry.register(Arc::clone(&entry)).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    assert!(entry.status().is_running() && entry.kill_reason().is_none());
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
    });
    registry.remove_finished(source);
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_explicit_denial_blocks_preview_even_with_auto_approval() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nedit = 'deny'\n");
    let mut opts = f.options();
    opts.auto_approve = true;
    let runtime = Runtime::build(opts.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, opts).unwrap();
    init(&f, "");
    open(&mut host).await;
    host_type(&mut host, "deny").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.review.is_none());
    assert!(form.error.unwrap().contains("does not permit"));
    assert!(!f.paths.data_dir.join("worktrees").exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_bad_destination_config_keeps_both_checkout_and_active_chat() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let source = host.session_id;
    let original = host.runtime.workspace_root.clone();
    init(&f, "[invalid toml");
    f.write_workspace_file("opencode.toml", "");
    let path = review(&mut host, "bad-config").await;
    paint(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("configuration could not load") && screen.contains("It was kept"),
        "{screen}"
    );
    assert!(path.join(".git").is_file());
    assert_eq!(host.session_id, source);
    assert_eq!(host.runtime.workspace_root, original);
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_worktree_blocks_a_saved_destination_duplicate_branch_or_lost_secret_filter() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    git(&f, &["branch", "truongcode/duplicate"]);
    open(&mut host).await;
    host_type(&mut host, "duplicate").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.review.is_none() && form.error.is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    let path = review(&mut host, "claimed").await;
    paint(&mut host);
    host.runtime
        .repository
        .create_session(&NewSession::new(
            opencode_core::normalize_path(&path),
            "test-model",
        ))
        .unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    let path = review(&mut host, "private").await;
    paint(&mut host);
    std::fs::write(host.secret_store.path(), "invalid header").unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!path.exists());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

async fn stage_worktree(host: &mut Host) {
    submit_draft(host, "/worktrees").await;
    let screen = fork_picker::draw(host, 128, 32);
    assert!(screen.contains("Ctrl+A"), "{screen}");
    host_key(host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    let screen = fork_picker::draw(host, 128, 32);
    assert!(screen.contains("Name worktree"), "{screen}");
    host_type(host, "My Spike!").await;
    host_key_plain(host, KeyCode::Enter).await;
    let view = fork_picker::draw(host, 94, 26);
    assert!(
        view.contains("(new worktree)") && view.contains("truongcode/my-spike"),
        "{view}"
    );
    let form = menu(host).checkout.as_ref().unwrap();
    assert!(form.review.is_none() && !form.visible && form.ticket.is_none());
    assert!(host.state.composer.is_empty());
}

#[tokio::test]
async fn staged_worktree_reviews_at_first_prompt_and_opens_an_unsent_draft_in_both_layouts() {
    for mini in [None, Some(0)] {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.options.mini_replay = mini;
        let original = host.session_id;
        init(&f, "");
        stage_worktree(&mut host).await;
        assert_eq!(git(&f, &["branch", "--format=%(refname:short)"]), "main");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        host_type(&mut host, "Review x").await;
        host_key_plain(&mut host, KeyCode::Backspace).await;
        host.state.handle_paste("🐾a\u{0301}!");
        host_key_plain(&mut host, KeyCode::Left).await;
        host_key_plain(&mut host, KeyCode::Backspace).await;
        host_key_plain(&mut host, KeyCode::End).await;
        host.state.handle_paste("\nKeep the original");
        let stage = fork_picker::draw(&mut host, 90, 22);
        // TestBackend stores the continuation cell of the wide paw as a blank.
        assert_eq!(
            menu(&host)
                .checkout
                .as_ref()
                .unwrap()
                .stage
                .as_ref()
                .unwrap()
                .text
                .as_str(),
            "Review 🐾!\nKeep the original"
        );
        assert!(
            stage.contains("Review 🐾 !") && stage.contains("Keep the original"),
            "{stage}"
        );
        assert!(host.state.composer.is_empty());
        host_key_plain(&mut host, KeyCode::Enter).await;
        let path = PathBuf::from(
            menu(&host)
                .checkout
                .as_ref()
                .unwrap()
                .review
                .as_ref()
                .unwrap()
                .plan
                .destination(),
        );
        assert!(!path.exists());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!path.exists());
        let small = fork_picker::draw(&mut host, 34, 12);
        assert!(!small.contains("Create and open"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!path.exists());
        let review = paint(&mut host);
        assert!(
            review.contains("stays unsent") && review.contains("truongcode/my-spike"),
            "{review}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.runtime.workspace_root,
            path,
            "mini={mini:?} created={} screen={}",
            path.exists(),
            rendered_screen(&host.state)
        );
        assert_ne!(host.session_id, original);
        assert_eq!(host.state.composer.text(), "Review 🐾!\nKeep the original");
        assert_eq!(host.runtime.model.id, "test-model");
        assert!(!host.options.auto_approve);
        assert!(host.state.composer.history().is_empty());
        assert!(host.active_job.is_none() && provider.turn_requests().is_empty());
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 2);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn staged_worktree_rejects_commands_disarms_review_on_paste_and_keeps_the_draft_after_head_moves(
) {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let original = host.session_id;
    init(&f, "");
    stage_worktree(&mut host).await;
    for invalid in [" /new", "!echo no", "bad\u{1b}prompt", &"x".repeat(8193)] {
        host.state.handle_paste(invalid);
        host_key_plain(&mut host, KeyCode::Enter).await;
        let form = menu(&host).checkout.as_ref().unwrap();
        assert!(form.error.is_some() && form.review.is_none());
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    }
    host_type(&mut host, "Keep me").await;
    host.state.handle_paste("bad\u{1b}command");
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.error.is_some() && form.review.is_none());
    host_type(&mut host, "x").await;
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    paint(&mut host);
    host.state.handle_paste("unreviewed\n");
    assert!(menu(&host).checkout.as_ref().unwrap().review.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    paint(&mut host);
    git(&f, &["commit", "--allow-empty", "-qm", "new HEAD"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.review.is_none() && form.error.is_some());
    assert_eq!(form.stage.as_ref().unwrap().text.as_str(), "Keep me");
    assert_eq!(git(&f, &["branch", "--format=%(refname:short)"]), "main");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(fork_picker::draw(&mut host, 110, 24).contains("again to discard"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(menu(&host).checkout.is_none());
    assert!(host.state.composer.is_empty());
    assert_eq!(host.session_id, original);
    assert!(host.active_job.is_none() && provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn staged_worktree_never_replaces_a_broken_model_preference_or_sends_the_draft() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let source = host.session_id;
    init(&f, "default_model = 'missing-choice'\n");
    stage_worktree(&mut host).await;
    host_type(&mut host, "Draft for the new checkout").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let path = PathBuf::from(
        menu(&host)
            .checkout
            .as_ref()
            .unwrap()
            .review
            .as_ref()
            .unwrap()
            .plan
            .destination(),
    );
    assert!(paint(&mut host).contains("If no model is configured"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(path.join(".git").is_file());
    assert_eq!(host.session_id, source);
    let form = menu(&host).checkout.as_ref().unwrap();
    assert!(form.review.is_none() && form.error.unwrap().contains("configuration could not load"));
    assert_eq!(
        form.stage.as_ref().unwrap().text.as_str(),
        "Draft for the new checkout"
    );
    assert!(host.state.composer.is_empty());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

async fn removal_checkout(f: &TuiFixture) -> (Host, PathBuf) {
    init(f, &f.read_workspace_file("opencode.toml"));
    let host = test_host(f).await;
    let removal = crate::worktrees::review_worktree_create(
        &host.runtime.workspace_root,
        &f.paths.data_dir,
        "temporary-branch",
    )
    .unwrap();
    let path = PathBuf::from(removal.destination());
    removal.create(|| true).unwrap();
    assert!(path
        .canonicalize()
        .unwrap()
        .starts_with(f._root.path().canonicalize().unwrap()));
    (host, path)
}

async fn choose_removal(host: &mut Host, path: &std::path::Path) {
    submit_draft(host, "/worktrees").await;
    if menu(host).selection().unwrap().current {
        host_key_plain(host, KeyCode::Down).await;
    }
    assert_eq!(menu(host).selection().unwrap().target.path, path);
    // No key between a row change and the next paint can reserve a checkout.
    host_key(host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(menu(host).checkout.is_none());
    let frame = fork_picker::draw(host, 148, 40);
    assert!(
        frame.contains("temporary-branch") && frame.contains("Ctrl+D"),
        "{frame}"
    );
    host_key(host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn picker_removes_only_a_freshly_reviewed_managed_worktree_and_keeps_the_branch() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, path) = removal_checkout(&f).await;
    let source = host.session_id;
    let head = git(&f, &["rev-parse", "HEAD"]);
    choose_removal(&mut host, &path).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(path.exists());
    let review = fork_picker::draw(&mut host, 148, 40);
    assert!(
        review.contains("again to confirm")
            && review.contains("cannot be undone")
            && review.contains(&head),
        "{review}"
    );
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(menu(&host).selection().unwrap().current && menu(&host).checkout.is_none());
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(path.exists());
    host_key_plain(&mut host, KeyCode::Esc).await;
    choose_removal(&mut host, &path).await;
    let small = fork_picker::draw(&mut host, 36, 12);
    assert!(!small.contains("again to confirm"));
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(path.exists());
    let review = fork_picker::draw(&mut host, 148, 40);
    assert!(
        review.contains("truongcode/temporary-branch") && review.contains("again to confirm"),
        "{review}"
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(path.exists());
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(!path.exists(), "{}", rendered_screen(&host.state));
    assert_eq!(git(&f, &["rev-parse", "truongcode/temporary-branch"]), head);
    assert_eq!(f.read_workspace_file("tracked.txt"), "committed");
    assert_eq!(host.session_id, source);
    assert!(host.state.composer.is_empty() && provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn picker_dirty_review_names_only_allowed_changes_and_never_accepts_force() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, path) = removal_checkout(&f).await;
    std::fs::write(
        path.join("opencode.toml"),
        "[permissions.read]\n'protected.txt'='deny'\n",
    )
    .unwrap();
    std::fs::write(path.join("protected.txt"), "body-not-for-display").unwrap();
    std::fs::write(path.join("old.txt"), "body-not-for-display").unwrap();
    std::fs::write(path.join(".env"), "body-not-for-display").unwrap();
    std::fs::write(path.join("tracked.txt"), "changed").unwrap();
    choose_removal(&mut host, &path).await;
    let view = fork_picker::draw(&mut host, 148, 40);
    assert!(
        view.contains("Local changes") && view.contains("old.txt") && view.contains("tracked.txt"),
        "{view}"
    );
    for hidden in [
        "body-not-for-display",
        "protected.txt",
        ".env",
        "again to confirm",
    ] {
        assert!(!view.contains(hidden), "{hidden}: {view}");
    }
    for modifiers in [KeyModifiers::NONE, KeyModifiers::CONTROL] {
        host_key(&mut host, KeyCode::Char('d'), modifiers).await;
        assert_eq!(
            std::fs::read_to_string(path.join("tracked.txt")).unwrap(),
            "changed"
        );
    }
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn picker_removal_rechecks_dirty_policy_owner_and_paste_after_review() {
    for new in ["dirty", "policy", "renamed", "paste"] {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, path) = removal_checkout(&f).await;
        choose_removal(&mut host, &path).await;
        let view = fork_picker::draw(&mut host, 148, 40);
        assert!(view.contains("again to confirm"), "{view}");
        match new {
            "dirty" => std::fs::write(path.join("keep.txt"), "save").unwrap(),
            "policy" => f.write_global_config("[permissions]\nedit='deny'\n"),
            "renamed" => host.rename_session(host.session_id, "New owner revision".to_owned()),
            _ => host.state.handle_paste("d"),
        }
        host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(path.join(".git").is_file(), "{new}");
        assert_eq!(
            std::fs::read_to_string(path.join("tracked.txt")).unwrap(),
            "committed"
        );
        assert!(provider.turn_requests().is_empty());
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn picker_rechecks_only_visible_dirty_reviews_and_never_converts_retry_into_consent() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let (mut host, path) = removal_checkout(&f).await;
    let original = path.join("notes.md");
    let changed = path.join("new-notes.txt");
    std::fs::write(&original, "unsaved contents").unwrap();
    choose_removal(&mut host, &path).await;
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    let view = fork_picker::draw(&mut host, 148, 40);
    assert!(
        view.contains("Local changes prevent")
            && view.contains("notes.md")
            && view.contains("D Recheck changes"),
        "{view}"
    );
    assert!(!view.contains("unsaved contents") && !view.contains("again to confirm"));
    std::fs::rename(&original, &changed).unwrap();
    let mut repeated = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
    repeated.kind = KeyEventKind::Repeat;
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    let small = fork_picker::draw(&mut host, 36, 12);
    assert!(!small.contains("Recheck changes"));
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    let enlarged = fork_picker::draw(&mut host, 148, 40);
    assert!(
        enlarged.contains("notes.md") && !enlarged.contains("new-notes.txt"),
        "{enlarged}"
    );
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    let view = fork_picker::draw(&mut host, 148, 40);
    assert!(
        view.contains("still prevent removal")
            && view.contains("new-notes.txt")
            && !view.contains("notes.md"),
        "{view}"
    );
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert_eq!(
        std::fs::read_to_string(&changed).unwrap(),
        "unsaved contents"
    );

    // Simulate the user saving the file elsewhere. No additional key
    // can remove a worktree until the new clean review has been drawn.
    let saved = f._root.path().join("saved.txt");
    std::fs::rename(&changed, &saved).unwrap();
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(path.join(".git").is_file());
    let clean = fork_picker::draw(&mut host, 148, 40);
    assert!(
        clean.contains("again to confirm")
            && !clean.contains("Recheck changes")
            && !clean.contains("new-notes.txt"),
        "{clean}"
    );
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    assert!(path.join(".git").is_file());
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(!path.exists());
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "unsaved contents");
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn picker_dirty_retry_rejects_a_new_owner_paste_or_revoked_access() {
    let provider = MockAnthropic::start().await;
    for change in ["rename", "paste", "deny"] {
        let f = TuiFixture::new(&provider.base_url);
        let (mut host, path) = removal_checkout(&f).await;
        let notes = path.join("notes.md");
        std::fs::write(&notes, "not displayed").unwrap();
        choose_removal(&mut host, &path).await;
        let view = fork_picker::draw(&mut host, 148, 40);
        assert!(view.contains("D Recheck changes"), "{view}");
        match change {
            "rename" => host.rename_session(host.session_id, "Changed title".to_owned()),
            "paste" => host.state.handle_paste("d"),
            _ => f.write_global_config("[permissions]\nedit='deny'\n"),
        }
        std::fs::rename(&notes, f._root.path().join("saved")).unwrap();
        host_key_plain(&mut host, KeyCode::Char('d')).await;
        let untrusted = fork_picker::draw(&mut host, 148, 40);
        assert!(
            !untrusted.contains("again to confirm"),
            "{change}: {untrusted}"
        );
        host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
        assert!(path.join(".git").is_file(), "{change}");
        assert_eq!(
            std::fs::read_to_string(f._root.path().join("saved")).unwrap(),
            "not displayed"
        );
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn worktree_suggestions_cycle_recover_and_never_replace_an_approved_path() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    open(&mut host).await;
    host_type(&mut host, "user-name").await;
    let name = |host: &Host| menu(host).checkout.as_ref().unwrap().name.clone();
    assert!(fork_picker::draw(&mut host, 120, 32).contains("Tab Suggest name"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    let first = name(&host);
    assert!(first.starts_with("work-"));
    validate_worktree_name(&first).unwrap();
    assert!(fork_picker::draw(&mut host, 120, 32).contains("Shift+Tab Restore"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Tab,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert_eq!(name(&host), first);
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_ne!(name(&host), first);
    host_key(&mut host, KeyCode::BackTab, KeyModifiers::SHIFT).await;
    assert_eq!(name(&host), "user-name");
    host_key_plain(&mut host, KeyCode::Tab).await;
    host_type(&mut host, "-v2").await;
    let edited = name(&host);
    assert!(edited.ends_with("-v2"));
    host_key(&mut host, KeyCode::Tab, KeyModifiers::SHIFT).await;
    assert_eq!(name(&host), edited);
    host_key_plain(&mut host, KeyCode::Tab).await;
    let proposed = name(&host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    let path = PathBuf::from(form.review.as_ref().unwrap().plan.destination());
    paint(&mut host);
    for code in [KeyCode::Tab, KeyCode::BackTab] {
        host_key_plain(&mut host, code).await;
        assert_eq!(name(&host), proposed);
        assert!(menu(&host).checkout.as_ref().unwrap().review.is_some());
    }
    assert!(!path.exists());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(menu(&host).checkout.is_none() && !path.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn worktree_profile_separates_the_name_message_and_review_from_project_navigation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    init(&f, "");
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{
        "dialog.worktree.generate":"f6","dialog.move_session.new":"f6",
        "dialog.move_session.move":"f2","dialog.move_session.refresh":"f3",
        "dialog.move_session.delete":false
    }}"#,
    )
    .unwrap();
    submit_draft(&mut host, "/worktrees").await;
    let list = fork_picker::draw(&mut host, 120, 32);
    assert!(
        list.contains("F6 stage") && list.contains("Ctrl+N create"),
        "{list}"
    );
    assert!(!list.contains("Ctrl+D review removal"));
    host_key(&mut host, KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).checkout.is_none());
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(fork_picker::draw(&mut host, 120, 32).contains("F6 Suggest name"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(menu(&host).checkout.as_ref().unwrap().name.is_empty());
    host_key_plain(&mut host, KeyCode::F(6)).await;
    let name = menu(&host).checkout.as_ref().unwrap().name.clone();
    validate_worktree_name(&name).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    host_type(&mut host, "private draft").await;
    host_key_plain(&mut host, KeyCode::F(6)).await;
    let form = menu(&host).checkout.as_ref().unwrap();
    let stage = form.stage.as_ref().unwrap();
    assert!(stage.editing && stage.text.as_str() == "private draft");
    assert_eq!(form.name, name);
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(
        !menu(&host)
            .checkout
            .as_ref()
            .unwrap()
            .stage
            .as_ref()
            .unwrap()
            .editing
    );
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert_ne!(menu(&host).checkout.as_ref().unwrap().name, name);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        menu(&host)
            .checkout
            .as_ref()
            .unwrap()
            .stage
            .as_ref()
            .unwrap()
            .text
            .as_str(),
        "private draft"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
