use super::*;
use crate::tui::{
    completions::{MAX_COMPLETION_ITEMS, MAX_WORKSPACE_FILES},
    excerpt::Phase,
    file_search::Status,
};
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction, PermissionRequest};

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
        .map(|c| c.symbol())
        .collect()
}

fn paths(host: &Host) -> Vec<&str> {
    let Overlay::Files { matches, .. } = &host.state.overlay else {
        panic!("expected file popup")
    };
    matches.iter().map(|row| row.path.as_str()).collect()
}

fn selected_path(host: &Host) -> &str {
    let Overlay::Files {
        selected, matches, ..
    } = &host.state.overlay
    else {
        panic!("expected file popup")
    };
    &matches[*selected].path
}

async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn type_query(host: &mut Host, text: &str) {
    for ch in text.chars() {
        key(host, KeyCode::Char(ch)).await;
    }
}

fn query(host: &mut Host, text: &str) -> Uuid {
    host.state.composer.set_text(text);
    host.state.refresh_completion_overlay();
    host.sync_file_search();
    host.file_index.active().unwrap().0
}

async fn finish(host: &mut Host) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while host.file_index.active().is_some() {
            let message = host.bg_rx.recv().await.unwrap();
            assert!(matches!(message, Background::Files { .. }));
            host.handle_background(message).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn debounced_file_search_goes_beyond_the_menu_and_never_sends_a_choice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    // One dense directory alone already exceeds the initial 200-file cap.
    for i in 0..=MAX_WORKSPACE_FILES {
        fixture.write_workspace_file(&format!("pkg/lib/generated{i:03}.rs"), "test");
    }
    let mut host = test_host(&fixture).await;
    let path = "pkg/lib/deep/z_unique.rs";
    fixture.write_workspace_file(path, "not in the name search\nsecond\nlast");
    assert!(host.state.workspace_files.len() <= MAX_WORKSPACE_FILES);
    assert!(!host.state.workspace_files.iter().any(|p| p == path));
    type_query(&mut host, "inspect @").await;
    assert!(host.file_index.active().is_none());
    type_query(&mut host, "z_unique").await;
    assert!(paths(&host).is_empty());
    assert!(draw(&mut host, 88, 24).contains("Searching workspace"));
    finish(&mut host).await;
    assert_eq!(paths(&host), [path]);
    assert_eq!(host.state.composer.text(), "inspect @z_unique");
    assert!(host.state.pending_permission.is_none());
    assert!(host.state.file_menu.needs_frame);
    key(&mut host, KeyCode::Enter).await;
    draw(&mut host, 12, 4);
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "inspect @z_unique");
    let frame = draw(&mut host, 88, 24);
    assert!(frame.contains(path));
    assert!(!frame.contains("not in the name search"));
    let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    host.handle_terminal_event(Event::Key(repeat)).await;
    assert_eq!(host.state.composer.text(), "inspect @z_unique");
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), format!("inspect {path} "));
    host.handle_terminal_event(Event::Key(repeat)).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.workspace_files.len() <= MAX_WORKSPACE_FILES);
    assert!(host.active_job.is_none() && !host.state.has_files());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_cd_and_open_never_dispatch_on_a_cached_late_or_repeated_file_choice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    for (i, cmd) in ["/fast", "/cd", "/open"].into_iter().enumerate() {
        let draft = format!("{cmd} @opencode.toml");
        let stale = query(&mut host, &draft);
        let (_, access) = host.file_index.active().unwrap();
        key(&mut host, KeyCode::Enter).await;
        assert!(access.cancelled());
        assert_eq!(host.state.composer.text(), format!("{cmd} opencode.toml "));
        host.file_results(stale, Some((vec!["opencode.toml".into()], false)));
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert!(host.state.overlay.is_none());
        let draft = format!("{cmd} @late{i}");
        fixture.write_workspace_file(&format!("new/late{i}.rs"), "local");
        query(&mut host, &draft);
        assert!(paths(&host).is_empty());
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), draft);
        finish(&mut host).await;
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), draft);
        draw(&mut host, 80, 24);
        key(&mut host, KeyCode::Tab).await;
        host.handle_terminal_event(Event::Key(repeat)).await;
        assert_eq!(host.state.composer.text(), format!("{cmd} new/late{i}.rs "));
        assert!(host.state.overlay.is_none());
        assert!(host.state.pending_permission.is_none() && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn malformed_mentions_and_workspace_changes_cannot_retarget_a_selection() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_workspace_file("visible.txt", "test");
    let mut host = test_host(&fixture).await;
    for suffix in [
        "../visible",
        "/visible",
        "hidden/../visible",
        "a:b",
        ".env",
        &"x".repeat(4096),
    ] {
        let text = format!("/cd @{suffix}");
        host.state.composer.set_text(&text);
        host.state.refresh_completion_overlay();
        host.sync_file_search();
        assert!(host.file_index.active().is_none() && paths(&host).is_empty());
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), text);
    }
    let active = query(&mut host, "@visible");
    let pending = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(
        pending.as_slice(),
        [Effect::ChooseWorkspaceFile(_)]
    ));
    let workspace = host.state.workspace_root.clone();
    host.state.workspace_root = fixture._root.path().join("other-project");
    host.file_results(active, Some((vec!["visible.txt".into()], false)));
    host.sync_file_search();
    assert!(paths(&host).is_empty());
    host.state.workspace_root = workspace;
    for effect in pending {
        host.execute_effect(effect).await;
    }
    assert_eq!(host.state.composer.text(), "@visible");
    query(&mut host, "@visible");
    let (_, access) = host.file_index.active().unwrap();
    host.state.worker_parent = Some(Uuid::new_v4());
    host.sync_file_search();
    assert!(access.cancelled() && paths(&host).is_empty());
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@visible");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn search_respects_glob_and_read_ancestors_ignored_paths_and_link_boundaries() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = { \"**/private-dir\" = \"deny\", \"**/read-needle.rs\" = \"deny\" }\nglob = { \"**/skip-dir\" = \"deny\", \"**/glob-needle.rs\" = \"deny\" }\n");
    fixture.write_workspace_file(".gitignore", "ignored-dir/\nignored-needle.rs\n");
    fixture
        .paths
        .auth_store()
        .save_profile("anthropic", "other", "inactive-test-key")
        .unwrap();
    for path in [
        "private-dir/needle.rs",
        "skip-dir/needle.rs",
        "lib/read-needle.rs",
        "lib/glob-needle.rs",
        "ignored-dir/needle.rs",
        "ignored-needle.rs",
        ".hidden/needle.rs",
        ".needle.rs",
        "public/tui-test-key-needle.rs",
        "public/inactive-test-key-needle.rs",
        "public/needle.rs",
    ] {
        fixture.write_workspace_file(path, "body must never appear");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = fixture._root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("needle.rs"), "other project").unwrap();
        symlink(&outside, fixture.workspace.join("escape")).unwrap();
        symlink(
            outside.join("needle.rs"),
            fixture.workspace.join("shortcut-needle.rs"),
        )
        .unwrap();
        symlink("public", fixture.workspace.join("alias")).unwrap();
        fixture.write_workspace_file("forged\\needle.rs", "wrong path");
        fixture.write_workspace_file("untrusted\u{202e}needle.rs", "wrong direction");
    }
    let mut host = test_host(&fixture).await;
    let initial: Vec<_> = host
        .state
        .workspace_files
        .iter()
        .filter(|p| p.contains("needle"))
        .map(String::as_str)
        .collect();
    assert_eq!(initial, ["public/needle.rs"]);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "EXTRA_KEY",
            "project-value",
            EnvSecretScope::Project,
        )
        .unwrap();
    fixture.write_workspace_file("public/project-value-needle.rs", "local");
    let id = query(&mut host, "@needle");
    let (_, access) = host.file_index.active().unwrap();
    for invalid in [
        "../outside/needle.rs",
        "public/../public/needle.rs",
        "private-dir/needle.rs",
        "skip-dir/needle.rs",
        ".needle.rs",
        "lib/read-needle.rs",
        "lib/glob-needle.rs",
    ] {
        assert!(!access.file(invalid));
    }
    finish(&mut host).await;
    assert_eq!(paths(&host), ["public/needle.rs"]);
    assert!(access.cancelled());
    assert!(host.state.pending_permission.is_none());
    host.file_results(id, Some((vec!["lib/glob-needle.rs".into()], false)));
    assert_eq!(paths(&host), ["public/needle.rs"]);
    let screen = draw(&mut host, 94, 24);
    for hidden in ["tui-test-key", "inactive-test-key", "project-value"] {
        assert!(!screen.contains(hidden));
    }
    assert!(!screen.contains("private-dir") && !screen.contains("body must never appear"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn deep_line_references_still_require_the_regular_read_review() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("new/sub/target.rs", "first\nhidden second\nhidden third");
    query(&mut host, "inspect @target#2-3");
    finish(&mut host).await;
    assert_eq!(paths(&host), ["new/sub/target.rs"]);
    draw(&mut host, 100, 26);
    key(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Excerpt(review) if matches!(review.phase,Phase::Confirm) && review.ticket.label()=="new/sub/target.rs#2-3")
    );
    let screen = draw(&mut host, 100, 26);
    assert!(screen.contains("Read file lines?"));
    assert!(!screen.contains("hidden second"));
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    assert_eq!(host.state.composer.text(), "inspect @target#2-3");
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "inspect @target#2-3");
    host.file_index.cancel();
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn replacing_cursor_policy_permission_or_tab_disarms_a_lookup_and_its_selection() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_workspace_file("target.rs", "private");
    fixture.write_project_agent(
        "denied",
        "---\nmode: primary\ntools: read\npermission:\n  read: deny\n---\nNo reads.",
    );
    let mut host = test_host(&fixture).await;
    let first = query(&mut host, "@tar");
    let (_, access) = host.file_index.active().unwrap();
    let replacement = query(&mut host, "@tar");
    assert!(access.cancelled());
    assert_ne!(first, replacement);
    host.file_results(first, None);
    assert_eq!(host.file_index.active().unwrap().0, replacement);
    assert!(host.state.file_menu.status == Status::Searching);
    let effects = press_key(&mut host.state, KeyCode::Tab);
    assert!(matches!(
        effects.as_slice(),
        [Effect::ChooseWorkspaceFile(_)]
    ));
    key(&mut host, KeyCode::Left).await;
    host.file_results(replacement, None);
    for effect in effects {
        host.execute_effect(effect).await;
    }
    assert_eq!(host.state.composer.text(), "@tar");
    assert!(host.state.file_menu.status == Status::Searching);
    let (_, behind_modal) = host.file_index.active().unwrap();
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "unrelated.txt".into(),
        description: None,
    });
    host.sync_file_search();
    assert!(behind_modal.cancelled());
    assert!(host.state.pending_permission.is_some());
    assert!(!draw(&mut host, 90, 24).contains("target.rs"));
    host.state.pending_permission = None;
    let owner = query(&mut host, "@target");
    let (_, previous) = host.file_index.active().unwrap();
    host.switch_agent(Some("denied".into()));
    host.sync_file_search();
    assert!(previous.cancelled());
    host.file_results(owner, Some((vec!["target.rs".into()], false)));
    finish(&mut host).await;
    assert!(host.state.workspace_files.is_empty());
    assert!(paths(&host).is_empty());
    host.switch_agent(None);
    let id = query(&mut host, "@target");
    let (_, previous) = host.file_index.active().unwrap();
    let old_session = host.session_id;
    host.new_session();
    assert!(previous.cancelled());
    assert_ne!(host.session_id, old_session);
    let draft = host.state.composer.text();
    host.file_results(id, Some((vec!["target.rs".into()], false)));
    assert_eq!(host.state.composer.text(), draft);
    assert!(host.file_index.active().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn delayed_ranking_preserves_navigation_failure_falls_back_and_swaps_are_rejected() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for path in ["src/name_first.rs", "src/name_second.rs"] {
        fixture.write_workspace_file(path, "original");
    }
    let mut host = test_host(&fixture).await;
    let id = query(&mut host, "@name");
    key(&mut host, KeyCode::Down).await;
    let selected = selected_path(&host).to_owned();
    let added: Vec<_> = (0..MAX_COMPLETION_ITEMS)
        .map(|i| format!("name{i}"))
        .collect();
    for path in &added {
        fixture.write_workspace_file(path, "later");
    }
    host.file_results(id, Some((added, true)));
    assert_eq!(selected_path(&host), selected);
    assert_eq!(paths(&host).len(), MAX_COMPLETION_ITEMS);
    assert!(draw(&mut host, 80, 24).contains("partial"));
    let failure = query(&mut host, "@name");
    host.file_results(failure, None);
    assert!(host.state.file_menu.status == Status::Unavailable);
    assert!(draw(&mut host, 80, 24).contains("unavailable"));
    let pending = press_key(&mut host.state, KeyCode::Enter);
    let [Effect::ChooseWorkspaceFile(id)] = pending.as_slice() else {
        panic!("expected a guarded choice")
    };
    let target = fixture.workspace.join(selected_path(&host));
    std::fs::remove_file(&target).unwrap();
    #[cfg(unix)]
    {
        let other = fixture._root.path().join("outside");
        std::fs::write(&other, "never available").unwrap();
        std::os::unix::fs::symlink(&other, &target).unwrap();
    }
    host.choose_workspace_file(*id);
    assert!(paths(&host).is_empty());
    assert_eq!(host.state.composer.text(), "@name");
    assert!(host.state.file_menu.status == Status::Unavailable);
    #[cfg(unix)]
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, "restored").unwrap();
    host.choose_workspace_file(*id);
    assert_eq!(host.state.composer.text(), "@name");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn folder_mentions_browse_one_level_and_insert_only_a_path_in_fullscreen_and_mini() {
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&endpoint.base_url);
        std::fs::create_dir_all(f.workspace.join("manual notes/topic/empty")).unwrap();
        f.write_workspace_file("manual notes/topic/reference.md", "not in a filename popup");
        f.write_workspace_file("other/manual notes/hidden.md", "elsewhere");
        f.write_workspace_file("other/manual notes/topic/target.rs", "unrelated");
        let mut host = test_host(&f).await;
        if mini {
            host.options.mini_replay = Some(20);
            host.state.mini_replay = host.options.mini_replay;
            host.options.mini_scrollback = true;
        }
        type_query(&mut host, "see @manual").await;
        finish(&mut host).await;
        assert_eq!(selected_path(&host), "manual notes/");
        let frame = draw(&mut host, 118, 26);
        assert!(
            frame.contains("browse folder") && frame.contains("insert path"),
            "{frame}"
        );
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "see @manual notes/");
        assert!(host.state.file_menu.needs_frame);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "see @manual notes/");
        finish(&mut host).await;
        assert_eq!(paths(&host), ["manual notes/topic/"]);
        type_query(&mut host, "to").await;
        finish(&mut host).await;
        assert!(paths(&host)
            .iter()
            .all(|path| path.starts_with("manual notes/")));
        assert_eq!(selected_path(&host), "manual notes/topic/");
        draw(&mut host, 100, 24);
        key(&mut host, KeyCode::Tab).await;
        finish(&mut host).await;
        assert_eq!(
            paths(&host),
            [
                "manual notes/topic/empty/",
                "manual notes/topic/reference.md"
            ]
        );
        let screen = draw(&mut host, 100, 28);
        assert!(!screen.contains("not in a filename popup") && !screen.contains("hidden.md"));
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), "manual notes/topic/reference.md");
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(
            host.state.composer.text(),
            "see manual notes/topic/reference.md "
        );
        assert!(
            host.state.overlay.is_none() && host.active_job.is_none() && !host.state.has_files()
        );
        assert!(
            host.state.pending_permission.is_none() && host.state.composer.history().is_empty()
        );
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn folder_mentions_include_actual_empty_and_late_folders_without_synthesizing_paths() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    std::fs::create_dir(f.workspace.join("vacant")).unwrap();
    let mut host = test_host(&f).await;
    type_query(&mut host, "@").await;
    assert!(paths(&host).contains(&"vacant/"));
    type_query(&mut host, "vac").await;
    finish(&mut host).await;
    assert_eq!(paths(&host), ["vacant/"]);
    draw(&mut host, 100, 24);
    key(&mut host, KeyCode::Tab).await;
    finish(&mut host).await;
    let frame = draw(&mut host, 100, 24);
    assert_eq!(host.state.composer.text(), "@vacant/");
    assert_eq!(paths(&host), ["vacant/"]);
    assert!(!frame.contains("browse folder") && !frame.contains("choose lines"));
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "@vacant/");
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "vacant/ ");
    std::fs::create_dir_all(f.workspace.join("src/new-empty")).unwrap();
    query(&mut host, "/cd @new-empty");
    assert!(paths(&host).is_empty());
    finish(&mut host).await;
    assert_eq!(paths(&host), ["src/new-empty/"]);
    draw(&mut host, 100, 24);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd src/new-empty/ ");
    query(&mut host, "@invented/");
    finish(&mut host).await;
    assert!(paths(&host).is_empty());
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@invented/");
    assert!(host.active_job.is_none() && !host.state.has_files());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn folder_mentions_filter_denied_ignored_linked_and_newly_protected_directories() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = { \"**/skip-read\" = \"deny\" }\nglob = { \"**/skip-glob\" = \"deny\" }\n");
    f.write_workspace_file(".gitignore", "ignored-pack/\n");
    for name in [
        "skip-read/needle",
        "skip-glob/needle",
        "ignored-pack/needle",
        ".needle",
        "allowed/needle",
        "rotated-value-needle",
    ] {
        std::fs::create_dir_all(f.workspace.join(name)).unwrap();
    }
    #[cfg(unix)]
    {
        let outside = f._root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(outside, f.workspace.join("linked-needle")).unwrap();
        std::os::unix::fs::symlink("allowed", f.workspace.join("alias-needle")).unwrap();
    }
    let mut host = test_host(&f).await;
    assert!(host
        .state
        .workspace_files
        .iter()
        .any(|row| row == "rotated-value-needle/"));
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "EXTRA_KEY",
            "rotated-value",
            EnvSecretScope::Project,
        )
        .unwrap();
    query(&mut host, "@needle");
    assert!(!draw(&mut host, 106, 29).contains("rotated-value"));
    finish(&mut host).await;
    assert_eq!(paths(&host), ["allowed/needle/"]);
    let screen = draw(&mut host, 106, 29);
    assert!(!screen.contains("rotated-value"));
    let access = crate::tui::file_search::Access::new(&host.runner).unwrap();
    assert!(access.entry("allowed/needle/") && !access.file("allowed/needle/"));
    for path in [
        "../outside/",
        "skip-read/",
        "skip-glob/",
        "allowed//",
        "./",
        ".needle/",
        "allowed/../allowed/",
        "allowed/needle",
        "linked-needle/",
        "alias-needle/",
    ] {
        assert!(!access.entry(path), "{path}");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn folder_mentions_revalidate_after_replacement_owner_change_and_range_selection() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = \"ask\"\n");
    f.write_workspace_file("guide books/example.rs", "first\nhidden second");
    std::fs::create_dir(f.workspace.join("vacant")).unwrap();
    let mut host = test_host(&f).await;
    query(&mut host, "@guide");
    finish(&mut host).await;
    draw(&mut host, 100, 25);
    key(&mut host, KeyCode::Tab).await;
    type_query(&mut host, "example.rs#2").await;
    finish(&mut host).await;
    assert_eq!(paths(&host), ["guide books/example.rs"]);
    draw(&mut host, 100, 25);
    key(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Excerpt(review) if matches!(review.phase,Phase::Confirm) && review.ticket.label()=="guide books/example.rs#2")
    );
    assert!(!draw(&mut host, 100, 25).contains("hidden second"));
    assert!(host.active_excerpt.is_none());
    key(&mut host, KeyCode::Esc).await;
    query(&mut host, "@vacant#2");
    finish(&mut host).await;
    assert!(paths(&host).is_empty());
    query(&mut host, "@vacant");
    finish(&mut host).await;
    draw(&mut host, 100, 25);
    let effect = host.state.expand_folder().unwrap().pop().unwrap();
    host.state.session_id = Some(Uuid::new_v4());
    host.execute_effect(effect).await;
    assert_eq!(host.state.composer.text(), "@vacant");
    host.state.session_id = Some(host.session_id);
    query(&mut host, "@vacant");
    finish(&mut host).await;
    draw(&mut host, 100, 25);
    let effect = host.state.expand_folder().unwrap().pop().unwrap();
    std::fs::remove_dir(f.workspace.join("vacant")).unwrap();
    f.write_workspace_file("vacant", "replaced directory");
    host.execute_effect(effect).await;
    assert!(paths(&host).is_empty());
    assert_eq!(host.state.composer.text(), "@vacant");
    assert!(host.state.pending_permission.is_none() && host.active_job.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
