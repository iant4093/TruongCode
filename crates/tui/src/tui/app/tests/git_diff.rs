use super::{
    new_worktree::{git, init},
    *,
};
use crate::tui::state::diff::Menu;

pub(super) fn panel(host: &Host) -> &Menu {
    host.state.displayed_diff().expect("current Git review")
}

pub(super) async fn response(host: &mut Host) -> Background {
    let message = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(message, Background::GitDiff(_)));
    message
}

pub(super) async fn open(host: &mut Host, command: &str) {
    submit_draft(host, command).await;
    assert!(fork_picker::draw(host, 110, 30).contains("Reading Git changes"));
    let message = response(host).await;
    host.handle_background(message).await;
    assert!(panel(host).loading.is_none());
}

#[tokio::test]
async fn git_diff_worktree_and_branch_share_the_viewer_without_mutating_the_chat() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("earlier.txt", "committed change\n");
    f.write_workspace_file("old name.txt", "kept on rename\n");
    f.write_workspace_file("gone.txt", "removed later\n");
    git(&f, &["add", "earlier.txt", "old name.txt", "gone.txt"]);
    git(&f, &["commit", "-qm", "feature"]);
    git(&f, &["mv", "old name.txt", "renamed.txt"]);
    git(&f, &["rm", "gone.txt"]);
    f.write_workspace_file("tracked.txt", "modified on disk\n");
    f.write_workspace_file("new file.txt", "local contents");
    f.write_workspace_file("empty.txt", "");
    let before = git(&f, &["status", "--porcelain"]);
    let mut host = test_host(&f).await;
    let transcript = host.state.transcript.len();
    open(&mut host, "/diff worktree").await;
    let screen = fork_picker::draw(&mut host, 110, 30);
    assert!(
        screen.contains("Git worktree changes") && screen.contains("against HEAD"),
        "{screen}"
    );
    assert!(screen.contains("5 files · +2 -2"), "{screen}");
    let files = &panel(&host).files;
    let paths = files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "empty.txt",
            "gone.txt",
            "new file.txt",
            "old name.txt → renamed.txt",
            "tracked.txt"
        ]
    );
    assert_eq!(files[1].operation, "deleted");
    assert_eq!(files[2].rows[1].text, "local contents  ⟨no newline⟩");
    assert_eq!(files[3].operation, "renamed");
    assert_eq!(files[4].added, 1);
    assert_eq!(files[4].removed, 1);
    host_key_plain(&mut host, KeyCode::Char('v')).await;
    assert!(fork_picker::draw(&mut host, 110, 30).contains("Split · before / after"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    open(&mut host, "/DIFF branch").await;
    let screen = fork_picker::draw(&mut host, 110, 30);
    assert!(
        screen.contains("Git branch changes") && screen.contains("merge base"),
        "{screen}"
    );
    let files = &panel(&host).files;
    assert!(files
        .iter()
        .any(|file| file.path == "earlier.txt" && file.rows[1].text == "committed change"));
    assert!(files.iter().any(|file| file.path == "new file.txt"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.transcript.len(), transcript);
    assert!(host.state.composer.is_empty());
    assert_eq!(git(&f, &["status", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_applies_policy_to_visible_paths_both_rename_sides_and_unsupported_data() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = { '**/private' = 'deny', '**/guarded.txt' = 'deny' }\nglob = { '**/masked' = 'deny' }\n");
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("private/old-name", "first original\n");
    f.write_workspace_file("before", "second original\n");
    git(&f, &["add", "private/old-name", "before"]);
    git(&f, &["commit", "-qm", "originals"]);
    git(&f, &["mv", "private/old-name", "after"]);
    git(&f, &["mv", "before", "guarded.txt"]);
    for (name, text) in [
        ("private/hidden.txt", "confidential"),
        ("masked/glob-denied", "hidden"),
        (".env.example", "dotenv"),
        ("credentials.csv", "credentials"),
        ("id_ecdsa", "private key"),
        ("tui-test-key.rs", "provider"),
        ("binary", "\0binary"),
        (
            "visible.rs",
            "public\nAuthorization: Bearer do-not-print\ntui-test-key\n\u{1b}[2Jhijack\n",
        ),
    ] {
        f.write_workspace_file(name, text);
    }
    f.write_workspace_file(
        "oversized",
        &format!("hidden prefix\n{}", "z".repeat(75_000)),
    );
    #[cfg(unix)]
    {
        let outside = f.state_root.join("outside.txt");
        std::fs::create_dir_all(&f.state_root).unwrap();
        std::fs::write(&outside, "external").unwrap();
        std::os::unix::fs::symlink(&outside, f.workspace.join("redirect")).unwrap();
        std::fs::hard_link(&outside, f.workspace.join("alias")).unwrap();
    }
    let mut host = test_host(&f).await;
    open(&mut host, "/diff worktree").await;
    let screen = fork_picker::draw(&mut host, 120, 28);
    let menu = panel(&host);
    assert_eq!(menu.files.len(), 1, "{screen}");
    assert!(screen.contains("1 file · +4 -0"), "{screen}");
    assert_eq!(menu.files[0].path, "visible.rs");
    assert_eq!(menu.files[0].hidden, 3);
    assert!(screen.contains("public") && menu.limited, "{screen}");
    for name in [
        "private",
        "masked",
        "guarded",
        "tui-test-key",
        "do-not-print",
        "hijack",
        "hidden prefix",
        "external",
        "credentials.csv",
        "old-name",
        "first original",
    ] {
        assert!(!screen.contains(name), "{screen}");
    }
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    assert!(!panel(&host).files[0].reviewed);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_rechecks_credentials_and_ignores_stale_replies_even_on_reopen() {
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("example", "rotated-value\nkept\n");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/diff worktree").await;
    let stale = response(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/diff worktree").await;
    let live = response(&mut host).await;
    host.handle_background(stale).await;
    assert!(panel(&host).loading.is_some() && panel(&host).files.is_empty());
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "ROTATED_KEY",
            "rotated-value",
            EnvSecretScope::Project,
        )
        .unwrap();
    host.handle_background(live).await;
    let screen = fork_picker::draw(&mut host, 110, 30);
    assert!(
        screen.contains("kept") && !screen.contains("rotated-value"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/diff worktree").await;
    let reply = response(&mut host).await;
    std::fs::write(&f.paths.auth_file, "invalid toml").unwrap();
    host.handle_background(reply).await;
    assert!(host.state.overlay.is_none());
    assert!(!rendered_screen(&host.state).contains("example"));
    submit_draft(&mut host, "/diff worktree").await;
    assert!(host.state.overlay.is_none());
    assert!(rendered_screen(&host.state).contains("Could not verify credentials"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_palette_keeps_the_draft_and_abandons_replaced_owners_and_interrupted_reads() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("example", "discarded-value\n");
    let mut host = test_host(&f).await;
    host.state.composer.set_text("keep draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    for scope in ["worktree", "branch"] {
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host.handle_terminal_event(Event::Paste(format!("diff {scope}")))
            .await;
        let screen = fork_picker::draw(&mut host, 120, 28);
        assert!(
            screen.contains(&format!("Review Git {scope} changes")),
            "{screen}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        let reply = response(&mut host).await;
        if scope == "worktree" {
            let workspace = host.state.workspace_root.clone();
            host.state.workspace_root = f.state_root.clone();
            host.handle_background(reply).await;
            assert!(host.state.overlay.is_none());
            host.state.workspace_root = workspace;
        } else {
            host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            });
            host.handle_background(reply).await;
            assert!(host.state.pending_permission.is_some());
        }
        assert!(host.state.displayed_diff().is_none());
        assert!(!rendered_screen(&host.state).contains("discarded-value"));
        assert_eq!(host.state.composer.text(), "keep draft");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_refuses_restricted_agents_and_root_denials_before_dispatch() {
    let provider = MockAnthropic::start().await;
    for rule in [
        "read = 'deny'",
        "glob = 'deny'",
        "shell = 'deny'",
        "shell = { 'git diff *' = 'deny' }",
        "read = { '**/.git/index' = 'deny' }",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config(&format!("[permissions]\n{rule}\n"));
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/diff worktree").await;
        assert!(host.state.overlay.is_none(), "{rule}");
        assert!(
            rendered_screen(&host.state).contains("Git review unavailable"),
            "{rule}"
        );
        assert_eq!(host.git_reviews.available_permits(), 2);
    }
    let f = TuiFixture::new(&provider.base_url);
    f.write_project_agent(
        "limited",
        "---\nmode: primary\ntools: glob\n---\nFind filenames.",
    );
    f.write_project_agent(
        "denied",
        "---\nmode: primary\ntools: read\npermission:\n  read: deny\n---\nNo reads.",
    );
    let mut host = test_host(&f).await;
    for name in ["denied", "limited"] {
        submit_draft(&mut host, &format!("/agent {name}")).await;
        assert_eq!(host.active_agent.as_deref(), Some(name));
        submit_draft(&mut host, "/diff branch").await;
        assert!(host.state.overlay.is_none());
        assert!(rendered_screen(&host.state).contains("Git review unavailable"));
        assert!(host.state.pending_permission.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_rejects_busy_or_worker_and_never_accepts_extra_git_arguments() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for text in [
        "/diff branch main",
        "/diff worktree --help",
        "/diff --stat",
        "/diff\nworktree",
    ] {
        host.state.composer.set_text(text);
        assert!(host.state.typed_diff().unwrap().is_empty());
        assert_eq!(host.state.composer.text(), text);
    }
    host.state.composer.set_text("/diff worktree");
    host.state.busy = true;
    assert!(host.state.typed_diff().unwrap().is_empty());
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    assert!(host.state.typed_diff().unwrap().is_empty());
    assert_eq!(host.state.composer.text(), "/diff worktree");
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_worktree_skips_remote_metadata_when_branch_discovery_is_denied() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_global_config("[permissions]\nshell = { 'git remote' = 'deny' }\n");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/diff branch").await;
    assert!(host.state.overlay.is_none());
    assert!(rendered_screen(&host.state).contains("Git review unavailable"));
    open(&mut host, "/diff worktree").await;
    assert!(panel(&host).files.is_empty());
    assert!(fork_picker::draw(&mut host, 100, 24).contains("No reviewable changes"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_both_scopes_reopen_with_saved_split_and_tree_defaults() {
    use crate::tui::display::{DiffLayout, Setting};
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("tracked.txt", "edited on disk\n");
    let mut host = test_host(&f).await;
    for (query, setting) in [
        ("diff layout", Setting::DiffLayout),
        ("diff files", Setting::DiffTree),
        ("continuous diff", Setting::DiffContinuous),
    ] {
        submit_draft(&mut host, &format!("/settings {query}")).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(setting))
        );
        assert!(fork_picker::draw(&mut host, 102, 28).contains(setting.label()));
        super::display::press(&mut host, KeyCode::Left).await;
        super::display::press(&mut host, KeyCode::Esc).await;
        super::display::press(&mut host, KeyCode::Esc).await;
    }
    let path = f.paths.data_dir.join("tui-view.json");
    let saved = std::fs::read(&path).unwrap();
    drop(host);
    let mut host = test_host(&f).await;
    assert_eq!(host.state.view.diff_layout, DiffLayout::Split);
    assert!(!host.state.view.diff_tree);
    assert!(host.state.view.diff_continuous);
    for scope in ["/diff worktree", "/diff branch"] {
        open(&mut host, scope).await;
        let wide = fork_picker::draw(&mut host, 144, 30);
        assert!(
            wide.contains("Split · before / after") && !wide.contains("›[ ] tracked.txt"),
            "{wide}"
        );
        assert!(!panel(&host).tree);
        assert!(panel(&host).continuous && wide.contains("All files"));
        let narrow = fork_picker::draw(&mut host, 46, 14);
        assert!(narrow.contains("Unified · narrow"));
        assert!(fork_picker::draw(&mut host, 84, 22).contains("Split · before / after"));
        super::display::press(&mut host, KeyCode::Char('b')).await;
        super::display::press(&mut host, KeyCode::Char('v')).await;
        super::display::press(&mut host, KeyCode::Char('s')).await;
        let toggled = fork_picker::draw(&mut host, 144, 30);
        assert!(!panel(&host).continuous && !toggled.contains("All files"));
        assert!(
            toggled.contains("Unified") && toggled.contains("›[ ] tracked.txt"),
            "{toggled}"
        );
        super::display::press(&mut host, KeyCode::Esc).await;
        assert_eq!(std::fs::read(&path).unwrap(), saved);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn diff_source_picker_rechecks_git_access_and_rejects_cancelled_reads() {
    use opencode_storage::review::ReviewSource;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = { '**/private.txt' = 'deny' }\n");
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "review"]);
    f.write_workspace_file("feature.txt", "branch only\n");
    git(&f, &["add", "feature.txt"]);
    git(&f, &["commit", "-qm", "feature"]);
    f.write_workspace_file("private.txt", "denied payload\n");
    f.write_workspace_file("work.txt", "working copy\n");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/diff").await;
    for ch in ['s', 'b', 'v', 'd', 'j'] {
        host_key_plain(&mut host, KeyCode::Char(ch)).await;
    }
    let picker = fork_picker::draw(&mut host, 110, 26);
    assert!(picker.contains("› Worktree") && !picker.contains("working copy"));
    assert!(panel(&host).loading.is_none() && host.bg_rx.try_recv().is_err());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(panel(&host).source, ReviewSource::Uncommitted);
    let stale = response(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/diff").await;
    host.handle_background(stale).await;
    assert_eq!(panel(&host).source, ReviewSource::Session);
    assert!(panel(&host).files.is_empty());
    let wide = fork_picker::draw(&mut host, 180, 26);
    assert!(wide.contains("f Chat") && !wide.contains("Recent chat"));
    host_key_plain(&mut host, KeyCode::Char('f')).await;
    assert!(fork_picker::draw(&mut host, 180, 26).contains("Recent chat"));
    for ch in ['s', 'b', 'v'] {
        host_key_plain(&mut host, KeyCode::Char(ch)).await;
    }
    for source in [
        ReviewSource::Uncommitted,
        ReviewSource::Branch,
        ReviewSource::Session,
    ] {
        host_key_plain(&mut host, KeyCode::Char('d')).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        fork_picker::draw(&mut host, 110, 26);
        assert_eq!(panel(&host).visible_choice, Some(source));
        host_key_plain(&mut host, KeyCode::Enter).await;
        if source != ReviewSource::Session {
            let message = response(&mut host).await;
            host.handle_background(message).await;
        }
        assert_eq!(panel(&host).source, source);
        let shown = fork_picker::draw(&mut host, 110, 26);
        assert!(panel(&host).continuous && !panel(&host).tree && panel(&host).side_by_side);
        assert!(!shown.contains("Recent chat") && panel(&host).chat.enabled);
        let wide = fork_picker::draw(&mut host, 180, 26);
        assert!(
            wide.contains("Recent chat")
                && !wide.contains("private.txt")
                && !wide.contains("denied payload"),
            "{wide}"
        );
        assert!(panel(&host).files.iter().all(|f| !f.reviewed));
        assert!(
            !shown.contains("private.txt") && !shown.contains("denied payload"),
            "{shown}"
        );
        assert_eq!(
            shown.contains("branch only"),
            source == ReviewSource::Branch,
            "{shown}"
        );
        assert_eq!(
            shown.contains("working copy"),
            source != ReviewSource::Session,
            "{shown}"
        );
        host_key_plain(&mut host, KeyCode::Char('m')).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn browse_bases(host: &mut Host) -> String {
    fork_picker::draw(host, 108, 26);
    host_key_plain(host, KeyCode::Char('B')).await;
    assert!(fork_picker::draw(host, 108, 26).contains("Reading bases"));
    let reply = response(host).await;
    host.handle_background(reply).await;
    let list = fork_picker::draw(host, 108, 26);
    assert!(list.contains("Compare base"), "{list}");
    list
}

#[tokio::test]
async fn base_picker_displays_only_authorized_refs_and_compares_a_painted_selection() {
    use opencode_storage::review::ReviewSource;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = { '**/.git/refs/heads/private' = 'deny', '**/denied.txt' = 'deny' }\n");
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "release"]);
    f.write_workspace_file("earlier.txt", "earlier release\n");
    git(&f, &["add", "earlier.txt"]);
    git(&f, &["commit", "-qm", "earlier"]);
    git(&f, &["update-ref", "refs/remotes/origin/release", "HEAD"]);
    git(
        &f,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/release",
        ],
    );
    git(&f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("new.txt", "feature work\n");
    git(&f, &["add", "new.txt"]);
    git(&f, &["commit", "-qm", "feature"]);
    for branch in ["private", "tui-test-key", "version2"] {
        git(&f, &["branch", branch]);
    }
    f.write_workspace_file("draft.txt", "uncommitted row\n");
    f.write_workspace_file("denied.txt", "refused contents\n");
    let before = git(&f, &["status", "--porcelain"]);
    let mut host = test_host(&f).await;
    open(&mut host, "/diff worktree").await;
    assert!(fork_picker::draw(&mut host, 110, 26).contains("B Base"));
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    let list = browse_bases(&mut host).await;
    for label in [
        "Local · main",
        "Local · release",
        "Remote · origin/release",
        "Automatic",
        "Switch clears marks",
    ] {
        assert!(list.contains(label), "{label}: {list}");
    }
    for name in [
        "private",
        "tui-test-key",
        "origin/HEAD",
        "feature",
        "draft.txt",
        "uncommitted row",
        "refused contents",
    ] {
        assert!(!list.contains(name), "{name}: {list}");
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(fork_picker::draw(&mut host, 110, 26).contains("Change diff source"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).files[0].reviewed);
    browse_bases(&mut host).await;
    host.handle_terminal_event(Event::Paste("remote release".into()))
        .await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).bases.is_some() && panel(&host).loading.is_none());
    assert!(fork_picker::draw(&mut host, 24, 9).contains("Widen to compare"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).loading.is_none());
    let filtered = fork_picker::draw(&mut host, 110, 26);
    assert!(
        filtered.contains("› Remote · origin/release") && !filtered.contains("Local · release")
    );
    host.handle_terminal_event(Event::Resize(19, 6)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(panel(&host).loading.is_none());
    fork_picker::draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    let selected = fork_picker::draw(&mut host, 110, 26);
    assert!(
        selected.contains("Base · Remote · origin/release"),
        "{selected}"
    );
    assert_eq!(panel(&host).source, ReviewSource::Branch);
    let paths = panel(&host)
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(paths, ["draft.txt", "new.txt"]);
    assert!(panel(&host).files.iter().all(|f| !f.reviewed));
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    let chooser = fork_picker::draw(&mut host, 110, 26);
    assert!(
        chooser.contains("Branch · current") && chooser.contains("Base · Remote · origin/release"),
        "{chooser}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    let reopened = browse_bases(&mut host).await;
    assert!(reopened.contains("› Remote · origin/release"), "{reopened}");
    host_key_plain(&mut host, KeyCode::Home).await;
    assert!(fork_picker::draw(&mut host, 110, 26).contains("› Automatic"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    assert!(panel(&host).base.is_none());
    assert_eq!(panel(&host).source, ReviewSource::Branch);
    assert_eq!(git(&f, &["status", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn base_picker_ignores_cancelled_metadata_and_refuses_a_moved_ref_and_switched_owner() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "topic"]);
    f.write_workspace_file("stale.txt", "stale data\n");
    git(&f, &["add", "stale.txt"]);
    git(&f, &["commit", "-qm", "topic"]);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/diff").await;
    fork_picker::draw(&mut host, 100, 25);
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    let stale = response(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.handle_background(stale).await;
    assert!(panel(&host).bases.is_none() && panel(&host).loading.is_none());
    let ready = browse_bases(&mut host).await;
    assert!(!ready.contains("stale.txt") && !ready.contains("stale data"));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert!(fork_picker::draw(&mut host, 100, 25).contains("› Local · main"));
    git(&f, &["branch", "-f", "main", "topic"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    assert!(host.state.overlay.is_none());
    let warning = rendered_screen(&host.state);
    assert!(
        warning.contains("Git review unavailable") && !warning.contains("stale.txt"),
        "{warning}"
    );
    submit_draft(&mut host, "/diff").await;
    browse_bases(&mut host).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    fork_picker::draw(&mut host, 100, 25);
    host.state.session_id = Some(Uuid::new_v4());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn base_picker_requires_an_idle_painted_review_and_respects_metadata_and_shell_denials() {
    let provider = MockAnthropic::start().await;
    for rule in [
        "shell = { 'git for-each-ref *' = 'deny' }",
        "read = { '**/.git/refs/heads' = 'deny' }",
        "glob = { '**/.git/packed-refs' = 'deny' }",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config(&format!("[permissions]\n{rule}\n"));
        init(&f, &f.read_workspace_file("opencode.toml"));
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/diff").await;
        host_key_plain(&mut host, KeyCode::Char('B')).await;
        assert!(panel(&host).bases.is_none());
        host.state.busy = true;
        fork_picker::draw(&mut host, 100, 25);
        host_key_plain(&mut host, KeyCode::Char('B')).await;
        assert!(panel(&host).bases.is_none() && host.bg_rx.try_recv().is_err());
        host.state.busy = false;
        fork_picker::draw(&mut host, 100, 25);
        host_key_plain(&mut host, KeyCode::Char('B')).await;
        assert_eq!(host.git_reviews.available_permits(), 2, "{rule}");
        assert!(host.bg_rx.try_recv().is_err());
        assert!(host.state.overlay.is_none(), "{rule}");
        assert!(
            rendered_screen(&host.state).contains("Git review unavailable"),
            "{rule}"
        );
        assert!(host.state.pending_permission.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn base_picker_rejects_symlinked_metadata_before_listing_names() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    let mut host = test_host(&f).await;
    let refs = f.workspace.join(".git/refs/heads");
    let outside = tempfile::tempdir().unwrap();
    let moved = outside.path().join("heads");
    std::fs::rename(&refs, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &refs).unwrap();
    submit_draft(&mut host, "/diff").await;
    fork_picker::draw(&mut host, 110, 26);
    host_key_plain(&mut host, KeyCode::Char('B')).await;
    assert_eq!(host.git_reviews.available_permits(), 2);
    assert!(host.state.overlay.is_none() && host.bg_rx.try_recv().is_err());
    assert!(rendered_screen(&host.state).contains("Git review unavailable"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn find_stays_with_the_loaded_branch_or_worktree_snapshot_and_excludes_denied_rows() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread = { '**/private' = 'deny' }\n");
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "feature"]);
    f.write_workspace_file("committed.txt", "retained branch row\n");
    git(&f, &["add", "committed.txt"]);
    git(&f, &["commit", "-qm", "branch entry"]);
    let mut host = test_host(&f).await;
    f.write_workspace_file("private/quiet.txt", "retained hidden row\n");
    for (command, expected) in [("/diff worktree", 1), ("/diff branch", 2)] {
        f.write_workspace_file("marked.txt", "retained working row\ntui-test-key\n");
        open(&mut host, command).await;
        let shown = fork_picker::draw(&mut host, 128, 25);
        assert!(!shown.contains("hidden row") && !shown.contains("tui-test-key"));
        f.write_workspace_file("marked.txt", "replacement on disk\n");
        host_key_plain(&mut host, KeyCode::Char('F')).await;
        host.handle_terminal_event(Event::Paste("RETAINED".into()))
            .await;
        let found = fork_picker::draw(&mut host, 128, 25);
        assert_eq!(
            panel(&host).find.as_ref().unwrap().count(),
            expected,
            "{found}"
        );
        for _ in 0..expected {
            assert!(fork_picker::draw(&mut host, 98, 20).contains("retained "));
            host_key_plain(&mut host, KeyCode::Enter).await;
        }
        for query in ["tui-test", "hidden", "replacement", "committed.txt"] {
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            host.handle_terminal_event(Event::Paste(query.into())).await;
            assert_eq!(panel(&host).find.as_ref().unwrap().count(), 0, "{query}");
            assert!(fork_picker::draw(&mut host, 110, 20).contains("No matches"));
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(panel(&host).selected, 0);
        assert!(host.active_job.is_none() && host.bg_rx.try_recv().is_err());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(f.read_workspace_file("marked.txt"), "replacement on disk\n");
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn working_tree_does_not_publish_a_denied_git_batch_or_draft_after_a_late_veto() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("tracked.txt", "WORKTREE_ROW\n");
    let original = git(&f, &["status", "--porcelain"]);
    let oid = git(&f, &["rev-parse", "HEAD"]);
    for stage in ["before", "delivery", "draft"] {
        let mut host = test_host(&f).await;
        let target = if stage == "delivery" { &oid } else { "HEAD" };
        let denied=format!("git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative --numstat -z {target} -- tracked.txt");
        let veto = |host: &Host| {
            host.runtime
                .permission_engine
                .add_rule(opencode_core::PermissionRule {
                    action: opencode_core::PermissionAction::Shell,
                    pattern: denied.clone(),
                    effect: opencode_core::PermissionEffect::Deny,
                    scope: opencode_core::PermissionScope::Project,
                })
                .unwrap()
        };
        if stage == "before" {
            veto(&host);
        }
        submit_draft(&mut host, "/review worktree").await;
        let reply = response(&mut host).await;
        if stage == "delivery" {
            veto(&host);
        }
        host.handle_background(reply).await;
        let shown = fork_picker::draw(&mut host, 110, 30);
        match stage {
            "before" => assert!(
                panel(&host).failed
                    && panel(&host).files.is_empty()
                    && !shown.contains("WORKTREE_ROW"),
                "{shown}"
            ),
            "delivery" => assert!(
                host.state.overlay.is_none() && !shown.contains("WORKTREE_ROW"),
                "{shown}"
            ),
            _ => {
                assert!(shown.contains("WORKTREE_ROW"), "{shown}");
                host_key_plain(&mut host, KeyCode::Char('m')).await;
                assert!(fork_picker::draw(&mut host, 110, 30).contains("A Draft review"));
                host_key_plain(&mut host, KeyCode::Char('A')).await;
                assert!(fork_picker::draw(&mut host, 110, 30).contains("D Create draft"));
                veto(&host);
                host_key_plain(&mut host, KeyCode::Char('D')).await;
            }
        }
        assert_eq!(host.state.composer.text(), "/review worktree");
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
        assert_eq!(git(&f, &["status", "--porcelain"]), original);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn working_tree_rebinds_only_the_configured_project_under_a_workspace_alias() {
    use super::super::git_diff_host::working_paths;
    use opencode_integrations::config::ConfigPaths;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let other = root.join("other");
    std::fs::create_dir(&other).unwrap();
    let alias = other.join("..");
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &alias);
    let active = crate::runtime::canonicalize_workspace(root).unwrap();
    let rebound = working_paths(&paths, &active).expect("equivalent alias");
    assert_eq!(rebound.workspace_root, active);
    assert_eq!(rebound.global_config, paths.global_config);
    assert_eq!(rebound.project_config, active.join("opencode.toml"));
    assert!(working_paths(
        &paths,
        &crate::runtime::canonicalize_workspace(&other).unwrap()
    )
    .is_none());
    let mut injected = paths;
    injected.project_config = other.join("opencode.toml");
    assert!(working_paths(&injected, &active).is_none());
}

#[tokio::test]
async fn git_diff_path_reaches_late_files_and_keeps_a_pinned_comparison_narrow() {
    use opencode_storage::review::ReviewSource;
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    init(&f, &f.read_workspace_file("opencode.toml"));
    git(&f, &["checkout", "-qb", "feature"]);
    for i in 0..205 {
        f.write_workspace_file(&format!("a{i:03}.txt"), "earlier\n");
    }
    f.write_workspace_file("z dir/file [1].txt", "from commit\n");
    f.write_workspace_file("z directory/other.txt", "outside\n");
    git(&f, &["add", "."]);
    git(&f, &["commit", "-qm", "many files"]);
    f.write_workspace_file("z dir/file [1].txt", "edited again\n");
    f.write_workspace_file("z dir/file 1.txt", "new\n");
    f.write_workspace_file("z directory/later.txt", "local outside\n");
    let mut host = test_host(&f).await;
    let before = git(&f, &["status", "--porcelain"]);
    for (kind, expected) in [
        ("worktree", "edited again"),
        ("committed", "from commit"),
        ("branch", "edited again"),
    ] {
        open(
            &mut host,
            &format!("/diff {kind} --path ./z dir/file [1].txt"),
        )
        .await;
        let screen = fork_picker::draw(&mut host, 116, 28);
        assert!(
            screen.contains("Path filter") && screen.contains(expected),
            "{screen}"
        );
        assert_eq!(panel(&host).files.len(), 1);
        assert_eq!(panel(&host).files[0].path, "z dir/file [1].txt");
        assert!(!panel(&host).limited);
        host_key_plain(&mut host, KeyCode::Char('m')).await;
        fork_picker::draw(&mut host, 116, 28);
        assert!(panel(&host).review_file().is_none());
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    open(&mut host, "/diff worktree --path z dir/").await;
    let list = browse_bases(&mut host).await;
    assert!(list.contains("Local · main"), "{list}");
    host.handle_terminal_event(Event::Paste("local main".into()))
        .await;
    assert!(fork_picker::draw(&mut host, 108, 26).contains("› Local · main"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let reply = response(&mut host).await;
    host.handle_background(reply).await;
    let screen = fork_picker::draw(&mut host, 116, 28);
    assert!(
        screen.contains("Base · Local · main") && screen.contains("Path filter"),
        "{screen}"
    );
    assert_eq!(panel(&host).source, ReviewSource::Branch);
    assert_eq!(
        panel(&host)
            .files
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>(),
        ["z dir/file 1.txt", "z dir/file [1].txt"]
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    open(&mut host, "/diff worktree").await;
    assert_eq!(panel(&host).files.len(), 3);
    assert!(!fork_picker::draw(&mut host, 116, 28).contains("Path filter"));
    assert_eq!(before, git(&f, &["status", "--porcelain"]));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn git_diff_path_never_broadens_invalid_input_or_discloses_denied_rename_endpoints() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config(
        "[permissions]\nread = { '**/private' = 'deny', '**/guarded.txt' = 'deny' }\n",
    );
    init(&f, &f.read_workspace_file("opencode.toml"));
    f.write_workspace_file("private/old-name", "first original\n");
    f.write_workspace_file("before", "second original\n");
    f.write_workspace_file("permitted", "public file\n");
    git(&f, &["add", "private/old-name", "before", "permitted"]);
    git(&f, &["commit", "-qm", "originals"]);
    git(&f, &["mv", "private/old-name", "after"]);
    git(&f, &["mv", "before", "guarded.txt"]);
    git(&f, &["mv", "permitted", "moved.txt"]);
    let mut host = test_host(&f).await;
    for text in [
        "/diff worktree --path",
        "/diff committed --path    ",
        "/diff session --path src",
        "/diff branch --path ../not-here",
        "/diff turn --path x",
        "/diff worktree --path /absolute",
        "/diff worktree --path ./",
        "/diff branch --path C:/x",
    ] {
        host.state.composer.set_text(text);
        assert!(host.state.typed_diff().unwrap().is_empty(), "{text}");
        assert_eq!(host.state.composer.text(), text);
        assert!(host.state.overlay.is_none());
    }
    host.state.composer.set_text("");
    for path in ["before", "after", "private", "guarded.txt", "missing", "*"] {
        open(&mut host, &format!("/diff worktree --path {path}")).await;
        let screen = fork_picker::draw(&mut host, 110, 26);
        assert!(
            panel(&host).files.is_empty() && screen.contains("No reviewable changes"),
            "{screen}"
        );
        for hidden in [
            "guarded.txt",
            "old-name",
            "first original",
            "second original",
            "permitted →",
            "moved.txt",
        ] {
            assert!(!screen.contains(hidden), "{hidden}: {screen}");
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    for path in ["permitted", "moved.txt"] {
        open(&mut host, &format!("/diff worktree --path {path}")).await;
        assert_eq!(panel(&host).files.len(), 1);
        assert_eq!(panel(&host).files[0].path, "permitted → moved.txt");
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
