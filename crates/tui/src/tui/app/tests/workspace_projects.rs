use super::new_worktree::{git, init};
use super::*;
use crate::tui::workspace::{WorkspaceList, WorkspaceMenu};
use crate::worktrees::{browse_project_worktrees, worktree_base_dir};
use crossterm::event::KeyEventKind;
use opencode_core::normalize_path;
use std::path::Path;

const LABEL: &str = "ORBIT_PROJECT";
const CONFIG:&str="default_model='test-model'\n[worktree]\nstartup='echo unexpected > startup-ran'\n[mcp.servers.project_only]\ncommand='NEVER_LAUNCH_PROJECT_CMD'\n";

fn menu(host: &Host) -> &WorkspaceMenu {
    let Overlay::Workspaces(menu) = &host.state.overlay else {
        panic!("workspace menu unavailable")
    };
    menu
}

fn project(host: &Host, other: &TuiFixture) -> (Uuid, PathBuf) {
    init(other, CONFIG);
    let main = crate::runtime::canonicalize_workspace(&other.workspace).unwrap();
    let branch = main.with_file_name("Checkout Aurora");
    git(
        other,
        &[
            "worktree",
            "add",
            "-qb",
            "topic/review",
            &normalize_path(&branch),
            "HEAD",
        ],
    );
    let id = host
        .runtime
        .repository
        .create_session(&NewSession::new(normalize_path(&main), "test-model").with_title(LABEL))
        .unwrap()
        .id;
    (id, branch)
}

async fn select_project(host: &mut Host) {
    workspace_shortcut(host, 'p').await;
    host.state.handle_paste("oRbIt_");
    assert_eq!(menu(host).matches.len(), 1);
    assert_eq!(menu(host).list, WorkspaceList::Projects);
}

async fn reply(host: &mut Host) -> Background {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let msg = host.bg_rx.recv().await.unwrap();
            if matches!(msg, Background::ProjectWorktrees(_)) {
                return msg;
            }
            host.handle_background(msg).await;
        }
    })
    .await
    .unwrap()
}

async fn inspect(host: &mut Host) {
    paint_workspace_selection(host);
    host_key_plain(host, KeyCode::Right).await;
    assert!(menu(host).loading(), "{:?}", menu(host).scope_error);
    let msg = reply(host).await;
    host.handle_background(msg).await;
}

#[tokio::test]
async fn workspace_filter_rejection_cancels_inspection_and_blocks_checkout_until_reset() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    init(&here, "default_model='test-model'\n");
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    let source = host.session_id;
    project(&host, &there);
    select_project(&mut host).await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Right).await;
    let stale = reply(&mut host).await;
    assert!(menu(&host).loading());
    host.state.handle_paste("PR\nOJECT");
    assert!(!menu(&host).loading());
    host.handle_background(stale).await;
    assert!(menu(&host).selection().is_none());
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    host.state.handle_paste("PROJECT");
    assert!(menu(&host).selection().is_some());
    inspect(&mut host).await;
    assert!(menu(&host).projects.is_some());
    host.state.handle_paste("topic/\nreview");
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert!(menu(&host).selection().is_none() && !menu(&host).loading());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(menu(&host).query, "oRbIt_PROJECT");
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/worktrees").await;
    host.state.handle_paste("ma\nin");
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert!(!host.state.checking_out());
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("main");
    paint_workspace_selection(&mut host);
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert!(host.state.checking_out());
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(menu(&host).query, "main");
    assert!(host.state.checking_out());
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_rank_finds_branch_subsequences_without_mixing_checkout_decorations() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    let source = host.session_id;
    let (_, branch) = project(&host, &there);
    select_project(&mut host).await;
    inspect(&mut host).await;
    host.state.handle_paste("tprvw");
    assert_eq!(menu(&host).matches.len(), 1);
    assert_eq!(menu(&host).selection().unwrap().target.path, branch);
    assert!(host.state.choose_workspace(false).is_empty());
    paint_workspace_selection(&mut host);
    assert!(host.state.choose_workspace(true).is_empty());
    for _ in 0..5 {
        host_key_plain(&mut host, KeyCode::Backspace).await;
    }
    for needle in ["chkrvw", "mnchkt"] {
        host.state.handle_paste(needle);
        assert!(menu(&host).matches.is_empty());
        for _ in needle.chars() {
            host_key_plain(&mut host, KeyCode::Backspace).await;
        }
    }
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(menu(&host).query, "oRbIt_");
    assert_eq!(host.session_id, source);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_tree_open_is_explicit_preserves_back_navigation_and_never_runs_setup() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    init(&here, "default_model='test-model'\n");
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    let (id, folder) = project(&host, &there);
    let owner = host.session_id;
    let original = host.runtime.workspace_root.clone();
    let db = host.runtime.repository.clone();
    let initial = db.list_sessions().unwrap();
    let before = git(&there, &["worktree", "list", "--porcelain"]);
    host.state.composer.set_text("leave this draft");
    select_project(&mut host).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(!menu(&host).loading());
    fork_picker::draw(&mut host, 24, 8);
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(!menu(&host).loading());
    for back in [KeyCode::Left, KeyCode::Esc] {
        let project = menu(&host).selection().unwrap().clone();
        let selected = menu(&host).selected;
        let screen = fork_picker::draw(&mut host, 116, 29);
        assert!(screen.contains("→ project worktrees") && screen.contains(LABEL));
        inspect(&mut host).await;
        let view = fork_picker::draw(&mut host, 128, 28);
        assert!(
            view.contains("Project worktrees") && view.contains("topic/review"),
            "{view}"
        );
        assert!(
            !view.contains("Ctrl+N")
                && !view.contains("move chat")
                && !view.contains("NEVER_LAUNCH")
        );
        assert_eq!(menu(&host).rows.len(), 2);
        assert_eq!(menu(&host).selection().unwrap().target.session, Some(id));
        host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
        host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
        assert!(menu(&host).checkout.is_none() && menu(&host).review.is_none());
        host.state.handle_paste("AuRoRa");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(menu(&host).selection().unwrap().target.path, folder);
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, back).await;
        assert_eq!(menu(&host).selected, selected);
        assert_eq!(menu(&host).selection(), Some(&project));
        assert_eq!(menu(&host).query, "oRbIt_");
        assert!(menu(&host).visible_folder.is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.runtime.workspace_root, original);
        assert_eq!(host.session_id, owner);
        assert_eq!(host.state.composer.text(), "leave this draft");
    }
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(menu(&host).projects.is_none());
    assert_eq!(menu(&host).rows.len(), 1);
    assert_eq!(menu(&host).rows[0].target.path, original);
    host_key_plain(&mut host, KeyCode::Esc).await;
    select_project(&mut host).await;
    inspect(&mut host).await;
    host.state.handle_paste("aurora");
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let event = reply(&mut host).await;
    host.handle_background(event).await;
    assert_eq!(menu(&host).query, "aurora");
    assert_eq!(menu(&host).selection().unwrap().target.path, folder);
    assert_eq!(db.list_sessions().unwrap(), initial);
    paint_workspace_selection(&mut host);
    fork_picker::draw(&mut host, 23, 8);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, owner);
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, folder);
    assert!(host.state.composer.is_empty());
    assert_eq!(db.list_sessions().unwrap().len(), initial.len() + 1);
    assert!(host.runtime.loaded.config.mcp_servers.is_empty());
    assert!(!folder.join("startup-ran").exists() && !there.workspace.join("startup-ran").exists());
    assert_eq!(git(&there, &["worktree", "list", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn workspace_pointer_selects_the_project_worktree_without_checking_out_or_moving() {
    use super::open_chat::{gesture, workspace_point};
    use crossterm::event::{
        MouseButton::Left,
        MouseEventKind::{Down, Up},
    };
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    host.state.view.mouse_capture = true;
    project(&host, &there);
    let start = host.session_id;
    let before = git(&there, &["worktree", "list", "--porcelain"]);
    select_project(&mut host).await;
    inspect(&mut host).await;
    let index = menu(&host).matches[1];
    let expected = menu(&host).rows[index].clone();
    let point = workspace_point(&mut host, &expected.label);
    gesture(&mut host, Down(Left), point).await;
    gesture(&mut host, Up(Left), point).await;
    assert_eq!(menu(&host).selection(), Some(&expected));
    assert!(menu(&host).visible_folder.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(menu(&host).selection(), Some(&expected));
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_eq!(menu(&host).selection(), Some(&expected));
    host_key(&mut host, KeyCode::Char('m'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).review.is_none() && menu(&host).checkout.is_none());
    paint_workspace_selection(&mut host);
    assert_eq!(menu(&host).visible_folder.as_deref(), Some(&expected));
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    assert_eq!(menu(&host).query, "oRbIt_");
    assert_eq!(host.session_id, start);
    assert_eq!(git(&there, &["worktree", "list", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_tree_pages_revoke_pending_inspection_and_require_fresh_worktree_choice() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    project(&host, &there);
    let start = host.session_id;
    let before = git(&there, &["worktree", "list", "--porcelain"]);
    select_project(&mut host).await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Right).await;
    let stale = reply(&mut host).await;
    assert!(menu(&host).loading());
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(!menu(&host).loading());
    host.handle_background(stale).await;
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    assert!(menu(&host).visible_folder.is_none());
    inspect(&mut host).await;
    assert_eq!(menu(&host).list, WorkspaceList::Worktrees);
    assert_eq!(menu(&host).matches.len(), 2);
    paint_workspace_selection(&mut host);
    for (code, next) in [
        (KeyCode::Home, 0),
        (KeyCode::PageUp, 1),
        (KeyCode::PageDown, 0),
        (KeyCode::End, 1),
    ] {
        host_key_plain(&mut host, code).await;
        assert_eq!(menu(&host).selected, next);
        assert!(menu(&host).visible_folder.is_none());
        assert!(host.state.choose_workspace(false).is_empty());
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, start);
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Left).await;
    assert_eq!(menu(&host).query, "oRbIt_");
    assert_eq!(menu(&host).list, WorkspaceList::Projects);
    assert_eq!(git(&there, &["worktree", "list", "--porcelain"]), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_tree_rejects_hidden_actions_and_invalidates_owned_worker_results() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    let (anchor, _) = project(&host, &there);
    let root = host.runtime.workspace_root.clone();
    select_project(&mut host).await;
    paint_workspace_selection(&mut host);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(host
            .state
            .handle_key(
                KeyEvent::new_with_kind(KeyCode::Right, KeyModifiers::NONE, kind),
                Instant::now()
            )
            .is_empty());
    }
    for case in 0..5 {
        if case != 0 {
            host.state.close_overlay();
            select_project(&mut host).await;
        }
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Right).await;
        let response = reply(&mut host).await;
        match case {
            0 => host_key_plain(&mut host, KeyCode::Esc).await,
            1 => host.state.handle_paste("changed"),
            2 => {
                host.handle_terminal_event(Event::Resize(61, 19)).await;
            }
            3 => host.state.transcript_epoch += 1,
            _ => {
                host.runtime
                    .repository
                    .set_session_archived(anchor, true)
                    .unwrap();
            }
        }
        host.handle_background(response).await;
        assert!(menu(&host).projects.is_none() && !menu(&host).loading());
        assert_eq!(host.runtime.workspace_root, root);
    }
    assert!(provider.turn_requests().is_empty());
}

#[test]
fn project_tree_inventory_checks_main_linked_detached_managed_and_head_identity() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    init(&f, CONFIG);
    let main = crate::runtime::canonicalize_workspace(&f.workspace).unwrap();
    let root = main.parent().unwrap();
    let linked = root.join("plain");
    let detached = root.join("detached");
    let data = crate::runtime::canonicalize_workspace(&root.join("data-home")).unwrap();
    let managed = worktree_base_dir(&data, &main).join("codex");
    for (folder, branch) in [(&linked, "ordinary"), (&managed, "truongcode/codex")] {
        git(
            &f,
            &["worktree", "add", "-qb", branch, &normalize_path(folder)],
        );
    }
    git(
        &f,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &normalize_path(&detached),
        ],
    );
    let info = browse_project_worktrees(&linked, &data, |_, _| true).unwrap();
    assert!(info.current());
    assert_eq!(info.entries().len(), 4);
    assert!(info
        .entries()
        .iter()
        .any(|r| r.is_current && Path::new(&r.path) == linked));
    assert!(info
        .entries()
        .iter()
        .any(|r| r.detached && Path::new(&r.path) == detached));
    assert!(info
        .entries()
        .iter()
        .any(|r| r.branch.as_deref() == Some("truongcode/codex") && Path::new(&r.path) == managed));
    assert!(info
        .entries()
        .iter()
        .any(|r| r.is_main && Path::new(&r.path) == main));
    info.recheck(|_, _| true).unwrap();
    assert!(info.recheck(|p, _| p != managed).is_err());
    git(&f, &["commit", "--allow-empty", "-qm", "advance"]);
    assert!(info.recheck(|_, _| true).is_err());
    assert!(!main.join("startup-ran").exists());
}

#[tokio::test]
async fn project_tree_uses_the_canonical_runtime_root_even_for_aliased_config_paths() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    init(&here, "default_model='test-model'\n");
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    let _ = project(&host, &there);
    host.state.composer.set_text("leave this draft");
    select_project(&mut host).await;
    paint_workspace_selection(&mut host);
    let folder = menu(&host).selection().unwrap().target.path.clone();
    host.test_known_checkout_policy(&folder);
}

#[tokio::test]
async fn project_tree_refuses_source_selected_and_linked_checkout_denials_and_secret_branches() {
    let provider = MockAnthropic::start().await;
    for case in 0..6 {
        let here = TuiFixture::new(&provider.base_url);
        let there = TuiFixture::new(&provider.base_url);
        if case == 0 {
            here.write_global_config("[permissions]\nshell='deny'");
        }
        let mut host = test_host(&here).await;
        let (_, branch) = project(&host, &there);
        let owner = host.session_id;
        match case {
            0 => {}
            1 => there.write_workspace_file(
                "opencode.toml",
                "[permissions]\nshell={'git worktree list'='deny'}",
            ),
            2 => there.write_workspace_file(
                "opencode.toml",
                "[permissions]\nread={'.git/worktrees/*'='deny'}",
            ),
            3 => {
                std::fs::write(branch.join("opencode.toml"), "[permissions]\nread='deny'").unwrap()
            }
            4 => {
                git(&there, &["branch", "-m", "tui-test-key"]);
            }
            _ => {
                git(
                    &there,
                    &["config", "filter.hidden.clean", "echo private-output"],
                );
            }
        }
        select_project(&mut host).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Right).await;
        if menu(&host).loading() {
            let response = reply(&mut host).await;
            host.handle_background(response).await;
        }
        let view = fork_picker::draw(&mut host, 126, 30);
        assert!(view.contains("Worktrees unavailable"), "case {case} {view}");
        let refusal = menu(&host).scope_error;
        assert!(refusal.is_some());
        assert!(menu(&host).visible_folder.is_some());
        host.state
            .check_lookup_screen(ratatui::layout::Size::new(76, 21));
        assert!(menu(&host).visible_folder.is_none());
        assert!(menu(&host).lookup_ticket.is_none());
        assert_eq!(menu(&host).scope_error, refusal);
        assert!(fork_picker::draw(&mut host, 114, 26).contains("Worktrees unavailable"));
        for hidden in [
            "Checkout Aurora",
            "topic/review",
            "tui-test-key",
            "private-output",
            "NEVER_LAUNCH",
        ] {
            assert!(!view.contains(hidden));
        }
        assert_eq!(host.session_id, owner);
        assert_eq!(menu(&host).query, "oRbIt_");
        assert!(!there.workspace.join("startup-ran").exists());
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn project_tree_revalidates_policy_head_and_selected_chat_before_open() {
    let provider = MockAnthropic::start().await;
    for case in 0..5 {
        let here = TuiFixture::new(&provider.base_url);
        let there = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&here).await;
        let (id, branch) = project(&host, &there);
        let owner = host.session_id;
        select_project(&mut host).await;
        inspect(&mut host).await;
        host.state.handle_paste("aurora");
        paint_workspace_selection(&mut host);
        assert_eq!(menu(&host).selection().unwrap().target.path, branch);
        match case {
            0 => {
                git(&there, &["commit", "--allow-empty", "-qm", "changed"]);
            }
            1 => {
                std::fs::write(branch.join("opencode.toml"), "[permissions]\nshell='deny'").unwrap()
            }
            2 => host
                .runtime
                .repository
                .set_session_archived(id, true)
                .unwrap(),
            3 => {
                host.runtime
                    .repository
                    .create_session(&NewSession::new(normalize_path(&branch), "test-model"))
                    .unwrap();
            }
            _ => here.write_global_config("[permissions]\nread='deny'"),
        }
        let before = host.runtime.repository.list_sessions().unwrap();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, owner, "case {case}");
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
        assert!(branch.join("tracked.txt").is_file() && !branch.join("startup-ran").exists());
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn project_tree_respects_custom_read_tools_and_permissions() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    here.write_project_agent(
        "limited",
        "---\nmode: primary\ntools: glob\n---\nFind filenames.",
    );
    here.write_project_agent(
        "denied",
        "---\nmode: primary\ntools: read\npermission:\n  read: deny\n---\nNo reads.",
    );
    let mut host = test_host(&here).await;
    let _ = project(&host, &there);
    for name in ["limited", "denied"] {
        submit_draft(&mut host, &format!("/agent {name}")).await;
        assert_eq!(host.active_agent.as_deref(), Some(name));
        select_project(&mut host).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Right).await;
        if menu(&host).loading() {
            assert_eq!(name, "denied");
            let response = reply(&mut host).await;
            host.handle_background(response).await;
        }
        let view = fork_picker::draw(&mut host, 120, 28);
        assert!(view.contains("Worktrees unavailable") && !view.contains("topic/review"));
        assert!(menu(&host).projects.is_none() && host.state.pending_permission.is_none());
        assert_eq!(host.active_agent.as_deref(), Some(name));
        host.state.close_overlay();
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn project_tree_stale_worker_cannot_paint_after_cancel_change_or_directory_replacement() {
    let provider = MockAnthropic::start().await;
    for case in 0..3 {
        let here = TuiFixture::new(&provider.base_url);
        let there = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&here).await;
        let (_, linked) = project(&host, &there);
        select_project(&mut host).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Right).await;
        let response = reply(&mut host).await;
        match case {
            0 => host.runner.cancel(),
            1 => {
                std::fs::write(linked.join("opencode.toml"), "[permissions]\nread='deny'").unwrap()
            }
            _ => {
                std::fs::rename(&linked, linked.with_file_name("old")).unwrap();
                std::fs::create_dir(&linked).unwrap();
            }
        }
        host.handle_background(response).await;
        assert!(menu(&host).projects.is_none() && !menu(&host).loading());
        assert_eq!(menu(&host).query, "oRbIt_");
        let view = fork_picker::draw(&mut host, 120, 28);
        assert!(view.contains("Worktrees unavailable") && !view.contains("topic/review"));
        assert_eq!(host.runner.is_cancelled(), case == 0);
    }
    assert!(provider.turn_requests().is_empty());
}

#[test]
fn project_tree_rejects_malformed_or_redirected_registrations_before_following_them() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    init(&f, CONFIG);
    let main = crate::runtime::canonicalize_workspace(&f.workspace).unwrap();
    let root = main.parent().unwrap();
    let data = crate::runtime::canonicalize_workspace(&root.join("data-home")).unwrap();
    let linked = root.join("ordinary");
    git(
        &f,
        &[
            "worktree",
            "add",
            "-qb",
            "feature",
            &normalize_path(&linked),
        ],
    );
    let admin = main.join(".git/worktrees/ordinary");
    let backlink = admin.join("gitdir");
    let original = std::fs::read(&backlink).unwrap();
    assert!(browse_project_worktrees(&main, &data, |_, _| true).is_ok());
    for invalid in [
        "../fake/.git\n",
        "./relative/.git\n",
        "not-a-directory\n",
        "",
    ] {
        std::fs::write(&backlink, invalid).unwrap();
        assert!(browse_project_worktrees(&main, &data, |path, _| {
            assert_eq!(path, main);
            true
        })
        .is_err());
    }
    std::fs::write(&backlink, original).unwrap();
    let pointer = linked.join(".git");
    let original = std::fs::read(&pointer).unwrap();
    std::fs::write(&pointer, "gitdir: ../unrelated\n").unwrap();
    assert!(browse_project_worktrees(&main, &data, |_, _| true).is_err());
    std::fs::write(pointer, original).unwrap();
    assert!(browse_project_worktrees(&main, &data, |_, _| true).is_ok());
    #[cfg(unix)]
    {
        let moved = root.join("redirect");
        std::fs::rename(&admin, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &admin).unwrap();
        assert!(browse_project_worktrees(&main, &data, |path, _| {
            assert_eq!(path, main);
            true
        })
        .is_err());
    }
}

#[tokio::test]
async fn project_worktrees_reserve_ctrl_n_even_when_next_row_is_explicitly_mapped() {
    let provider = MockAnthropic::start().await;
    let here = TuiFixture::new(&provider.base_url);
    let there = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&here).await;
    project(&host, &there);
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"dialog.select.next":"ctrl+n,alt+j"}}"#).unwrap();
    select_project(&mut host).await;
    inspect(&mut host).await;
    paint_workspace_selection(&mut host);
    let first = menu(&host).selection().unwrap().clone();
    let second = menu(&host).rows[menu(&host).matches[1]].clone();
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_eq!(menu(&host).selection(), Some(&first));
    assert_eq!(menu(&host).visible_folder.as_deref(), Some(&first));
    host_key(&mut host, KeyCode::Char('j'), KeyModifiers::ALT).await;
    assert_eq!(menu(&host).selection(), Some(&second));
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    paint_workspace_selection(&mut host);
    assert_eq!(menu(&host).visible_folder.as_deref(), Some(&second));
    assert!(menu(&host).review.is_none() && menu(&host).checkout.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
