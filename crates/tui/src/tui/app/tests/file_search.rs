use super::*;
use crate::tui::{
    completions::{MAX_COMPLETION_ITEMS, MAX_WORKSPACE_FILES},
    excerpt::Phase,
    file_search::Status,
};
use crossterm::event::KeyEventKind;
use opencode_core::{PermissionAction, PermissionRequest};

mod workers;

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

pub(super) fn paths(host: &Host) -> Vec<&str> {
    let Overlay::Files { matches, .. } = &host.state.overlay else {
        panic!("expected file popup")
    };
    matches.iter().map(|row| row.path.as_str()).collect()
}

pub(super) fn selected_path(host: &Host) -> &str {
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

pub(super) async fn type_query(host: &mut Host, text: &str) {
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

#[tokio::test]
async fn selected_file_mention_does_not_reopen_a_popup_or_split_across_wrapped_rows() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let long = format!("@long-{}file.rs", "atomic-".repeat(14));
    let spaced = "docs/界 @ending";
    for path in [long.as_str(), spaced] {
        fixture.write_workspace_file(path, "PRIVATE_ATOMIC_BODY");
    }
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        for (needle, path) in [("long", long.as_str()), ("ending", spaced)] {
            query(&mut host, &format!("read @{needle}"));
            finish(&mut host).await;
            assert_eq!(selected_path(&host), path);
            let picker = draw(&mut host, 196, 24);
            assert!(!picker.contains("PRIVATE_ATOMIC_BODY"));
            key(&mut host, KeyCode::Tab).await;
            assert_eq!(host.state.composer.text(), format!("read {path} "));
            draw(&mut host, 38, 24);
            key(&mut host, KeyCode::Left).await;
            assert!(host.state.overlay.is_none(), "lookup reopened for {path}");
            assert!(host.file_index.active().is_none());
            assert_eq!(host.state.composer.cursor(), 5 + path.chars().count());
            key(
                &mut host,
                if path == long {
                    KeyCode::Up
                } else {
                    KeyCode::Left
                },
            )
            .await;
            assert_eq!(host.state.composer.cursor(), 5);
            key(&mut host, KeyCode::Delete).await;
            assert_eq!(host.state.composer.text(), "read  ");
            assert!(!host.state.has_files() && host.state.pending_permission.is_none());
            assert!(host.active_job.is_none() && host.state.composer.history().is_empty());
        }
    }
}

#[tokio::test]
async fn late_fuzzy_subsequences_pick_the_exact_original_file_without_reading_it() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    for (needle, path) in [
        ("me", "docs/README.md"),
        ("pha", "src/alpha-parser.rs"),
        ("äpf", "src/Äpfel.rs"),
    ] {
        fixture.write_workspace_file(path, "PRIVATE_BODY");
        query(&mut host, &format!("inspect @{needle}"));
        finish(&mut host).await;
        assert_eq!(selected_path(&host), path);
        let frame = draw(&mut host, 88, 24);
        assert!(frame.contains(path) && !frame.contains("PRIVATE_BODY"));
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), format!("inspect {path} "));
        assert!(host.state.pending_permission.is_none() && !host.state.has_files());
        assert!(host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

pub(super) async fn finish(host: &mut Host) {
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
    // Feed the real walk's verified navigation candidates into this
    // partial-result simulation. The highlighted seed is outside the
    // first ten matches, exactly as it would be in a crowded workspace.
    let (_, access) = host.file_index.active().unwrap();
    let (found, _) = crate::tui::completions::search_files(
        &access,
        "name",
        None,
        std::slice::from_ref(&selected),
    );
    assert!(added
        .iter()
        .all(|path| found[..MAX_COMPLETION_ITEMS].contains(path)));
    assert_eq!(found.get(MAX_COMPLETION_ITEMS), Some(&selected));
    host.file_results(id, Some((found, true)));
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
    host.choose_workspace_file(*id).await;
    assert!(paths(&host).is_empty());
    assert_eq!(host.state.composer.text(), "@name");
    assert!(host.state.file_menu.status == Status::Unavailable);
    #[cfg(unix)]
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, "restored").unwrap();
    host.choose_workspace_file(*id).await;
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

#[tokio::test]
async fn cd_search_drills_quoted_directories_and_keeps_selection_separate_from_execution() {
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&endpoint.base_url);
        f.write_global_config("[permissions]\nread = \"ask\"\n");
        f.write_workspace_file("my notes/not a folder.txt", "hidden contents");
        std::fs::create_dir_all(f.workspace.join("my notes/日本 #2")).unwrap();
        std::fs::create_dir_all(f.workspace.join("my notes/Archive")).unwrap();
        let mut host = test_host(&f).await;
        if mini {
            host.options.mini_replay = Some(10);
            host.state.mini_replay = Some(10);
            host.options.mini_scrollback = true;
        }
        type_query(&mut host, "/cd \"MY").await;
        finish(&mut host).await;
        assert_eq!(paths(&host), ["my notes/"]);
        assert!(draw(&mut host, 104, 25).contains("Tab drill"));
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "/cd \"my notes/\"");
        assert_eq!(
            host.state.composer.cursor(),
            host.state.composer.chars().len() - 1
        );
        finish(&mut host).await;
        assert_eq!(paths(&host), ["my notes/Archive/", "my notes/日本 #2/"]);
        key(&mut host, KeyCode::Up).await;
        assert_eq!(selected_path(&host), "my notes/日本 #2/");
        let frame = draw(&mut host, 104, 25);
        assert!(!frame.contains("hidden contents") && !frame.contains("not a folder"));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "/cd \"my notes/日本 #2/\"");
        assert!(host.state.overlay.is_none() && !host.state.has_files());
        assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
        assert!(host.state.transcript.is_empty());
        let id = host.session_id;
        let root = host.runtime.workspace_key.clone();
        assert_eq!(
            host.runtime
                .repository
                .session_directory(id, &root)
                .unwrap(),
            None
        );
        key(&mut host, KeyCode::Enter).await;
        answer_read_prompt(&mut host, &format!("{root}/my notes/日本 #2"), 'y').await;
        assert!(finish_local_command(&mut host)
            .await
            .contains("my notes/日本 #2"));
        assert_eq!(
            host.runtime
                .repository
                .session_directory(id, &root)
                .unwrap()
                .as_deref(),
            Some("my notes/日本 #2")
        );
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_search_resolves_current_directory_and_remembers_only_accepted_destinations() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = \"ask\"\n");
    for dir in ["a project/deeper", "destination", "aaa root", "rejected"] {
        std::fs::create_dir_all(f.workspace.join(dir)).unwrap();
    }
    let mut host = test_host(&f).await;
    let root = host.runtime.workspace_key.clone();
    // First select the command itself. Empty-argument Enter fills only.
    type_query(&mut host, "/cd").await;
    key(&mut host, KeyCode::Tab).await;
    finish(&mut host).await;
    assert_eq!(host.state.composer.text(), "/cd ");
    assert_eq!(selected_path(&host), "a project/");
    draw(&mut host, 90, 22);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd a project/");
    assert!(host.active_job.is_none());
    key(&mut host, KeyCode::Enter).await;
    answer_read_prompt(&mut host, &format!("{root}/a project"), 'y').await;
    assert!(finish_local_command(&mut host).await.contains("a project"));
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(paths(&host), ["deeper/"]);
    query(&mut host, "/cd ../de");
    finish(&mut host).await;
    assert_eq!(paths(&host), ["../destination/"]);
    draw(&mut host, 90, 25);
    key(&mut host, KeyCode::Down).await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd ../destination/");
    key(&mut host, KeyCode::Enter).await;
    answer_read_prompt(&mut host, &format!("{root}/destination"), 'y').await;
    assert!(finish_local_command(&mut host)
        .await
        .contains("destination"));
    submit_draft(&mut host, "/cd '../rejected'").await;
    answer_read_prompt(&mut host, &format!("{root}/rejected"), 'n').await;
    assert!(finish_local_command(&mut host).await.contains("denied"));
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(paths(&host), ["../a project/"]);
    key(&mut host, KeyCode::Esc).await;
    assert!(host.state.picker_barrier && host.state.overlay.is_none());
    key(&mut host, KeyCode::Enter).await;
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    assert_eq!(host.state.composer.text(), "/cd ");
    assert!(draw(&mut host, 90, 25).contains("/cd "));
    assert!(!host.state.picker_barrier);
    host.state.composer.clear();
    submit_draft(&mut host, "/cd --reset").await;
    answer_read_prompt(&mut host, &root, 'y').await;
    finish_local_command(&mut host).await;
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(&paths(&host)[..2], ["destination/", "a project/"]);
    std::fs::remove_dir(f.workspace.join("destination")).unwrap();
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "a project/");
    assert!(!paths(&host).iter().any(|p| p.contains("destination")));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_search_respects_read_glob_ignore_link_and_credential_boundaries() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = { \"**/skip-read\" = \"deny\" }\nglob = { \"**/skip-glob\" = \"deny\" }\n");
    f.write_workspace_file(".gitignore", "ignored-pack/\n");
    for parent in [
        "skip-read",
        "skip-glob",
        "ignored-pack",
        ".hidden",
        "safe",
        "secret-dir",
    ] {
        std::fs::create_dir_all(f.workspace.join(parent).join("child")).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f._root.path(), f.workspace.join("outside")).unwrap();
        std::os::unix::fs::symlink("safe", f.workspace.join("inside")).unwrap();
    }
    let mut host = test_host(&f).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "EXTRA_KEY",
            "secret-dir",
            EnvSecretScope::Project,
        )
        .unwrap();
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(paths(&host), ["safe/"]);
    for parent in [
        "skip-read",
        "skip-glob",
        "ignored-pack",
        ".hidden",
        "secret-dir",
        "outside",
        "inside",
        "safe/..",
        "..",
    ] {
        host.state.composer.set_text(&format!("/cd {parent}/"));
        host.state.refresh_completion_overlay();
        host.sync_file_search();
        finish(&mut host).await;
        assert!(paths(&host).is_empty(), "{parent}");
    }
    query(&mut host, "/cd sa");
    finish(&mut host).await;
    draw(&mut host, 90, 22);
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "ROTATED",
            "safe",
            EnvSecretScope::Project,
        )
        .unwrap();
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/cd sa");
    assert!(paths(&host).is_empty());
    assert!(host.state.pending_permission.is_none() && host.active_job.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_search_keeps_typed_enter_and_rejects_unseen_rows_cursor_changes_or_new_owners() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = \"ask\"\n");
    for path in ["guide notes", "guide tools", "outside"] {
        std::fs::create_dir(f.workspace.join(path)).unwrap();
    }
    let mut host = test_host(&f).await;
    query(&mut host, "/cd gu");
    finish(&mut host).await;
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/cd gu");
    draw(&mut host, 20, 8);
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/cd gu");
    draw(&mut host, 90, 24);
    let stale = press_key(&mut host.state, KeyCode::Tab).pop().unwrap();
    key(&mut host, KeyCode::Left).await;
    host.execute_effect(stale).await;
    assert_eq!(host.state.composer.text(), "/cd gu");
    query(&mut host, "/cd gu");
    finish(&mut host).await;
    draw(&mut host, 90, 24);
    assert!(
        matches!(press_key(&mut host.state,KeyCode::Enter).as_slice(),[Effect::ChangeDirectory{path:Some(path),..}] if path=="gu")
    );
    query(&mut host, "/cd gu");
    finish(&mut host).await;
    draw(&mut host, 90, 24);
    let ticket = press_key(&mut host.state, KeyCode::Tab).pop().unwrap();
    let session = host.session_id;
    host.new_session();
    assert_ne!(host.session_id, session);
    host.execute_effect(ticket).await;
    assert!(host.state.composer.is_empty());
    host.load_session(session).await;
    assert_eq!(host.state.composer.text(), "/cd gu");
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_search_rejects_changed_working_directories_before_results_and_before_execution() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread = \"ask\"\n");
    for dir in ["target", "other/target"] {
        std::fs::create_dir_all(f.workspace.join(dir)).unwrap();
    }
    let mut host = test_host(&f).await;
    let repo = host.runtime.repository.clone();
    let session = host.session_id;
    let root = host.runtime.workspace_key.clone();
    query(&mut host, "/cd ta");
    assert!(repo.set_manual_directory(session, &root, "other").unwrap());
    finish(&mut host).await;
    assert!(paths(&host).is_empty());
    query(&mut host, "/cd ta");
    finish(&mut host).await;
    draw(&mut host, 90, 24);
    key(&mut host, KeyCode::Down).await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd target/");
    assert!(repo.set_manual_directory(session, &root, ".").unwrap());
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        repo.session_directory(session, &root).unwrap().as_deref(),
        Some(".")
    );
    assert_eq!(host.state.composer.text(), "/cd target/");
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    query(&mut host, "/cd ta");
    finish(&mut host).await;
    draw(&mut host, 90, 24);
    let selection = press_key(&mut host.state, KeyCode::Tab).pop().unwrap();
    std::fs::rename(f.workspace.join("target"), f.workspace.join("moved")).unwrap();
    std::fs::create_dir(f.workspace.join("target")).unwrap();
    host.execute_effect(selection).await;
    assert_eq!(host.state.composer.text(), "/cd ta");
    assert!(paths(&host).is_empty());
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_search_never_lists_for_custom_commands_disabled_tools_or_blocked_composers() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    std::fs::create_dir(f.workspace.join("private_folder")).unwrap();
    f.write_project_agent(
        "limited",
        "---\nmode: primary\ntools: read\n---\nRead only.",
    );
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/agent limited").await;
    host.state.composer.set_text("/cd ");
    host.state.refresh_completion_overlay();
    host.sync_file_search();
    assert!(host.file_index.active().is_none());
    assert!(!draw(&mut host, 92, 20).contains("private_folder"));
    host.state.close_overlay();
    host.state.composer.clear();
    host.state.commands.retain(|cmd| cmd.name != "cd");
    host.state.composer.set_text("/cd pr");
    host.state.refresh_completion_overlay();
    assert!(host.state.overlay.is_none());
    host.state.commands = crate::tui::completions::tui_builtin_commands();
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "other.txt".into(),
        description: None,
    });
    host.state.refresh_completion_overlay();
    assert!(!host.state.file_menu.directory);
    assert!(host.file_index.active().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[path = "directory_location.rs"]
mod directory_location;

#[path = "directory_forget.rs"]
mod directory_forget;

#[path = "file_recency.rs"]
mod file_recency;

#[path = "file_refresh.rs"]
mod file_refresh;

#[path = "file_paths.rs"]
mod file_paths;

#[path = "file_ranges.rs"]
mod file_ranges;

#[tokio::test]
async fn cd_restores_only_visible_current_destinations_and_rechecks_before_enter() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    let mut host = test_host(&f).await;
    for folder in [
        "kept",
        "removed",
        "replaced",
        "ignored",
        "blocked",
        "denied",
        "protected-name",
        "linked",
    ] {
        f.write_workspace_file(&format!("{folder}/nested/marker"), "PRIVATE_BODY");
        for command in [format!("/cd {folder}/nested"), "/cd --reset".to_owned()] {
            submit_draft(&mut host, &command).await;
            assert!(finish_local_command(&mut host)
                .await
                .contains("Working directory"));
        }
    }
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(
        paths(&host)
            .iter()
            .filter(|s| s.ends_with("/nested/"))
            .count(),
        8
    );
    drop(host);
    std::fs::remove_dir_all(f.workspace.join("removed")).unwrap();
    std::fs::rename(
        f.workspace.join("replaced/nested"),
        f.workspace.join("parked"),
    )
    .unwrap();
    std::fs::create_dir(f.workspace.join("replaced/nested")).unwrap();
    std::fs::remove_dir_all(f.workspace.join("linked")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("kept", f.workspace.join("linked")).unwrap();
    f.write_workspace_file(".gitignore", "ignored/\n");
    f.write_global_config(
        "[permissions]\nread = { \"**/blocked\" = 'deny' }\nglob = { \"**/denied\" = 'deny' }\n",
    );
    let mut fresh = test_host(&f).await;
    fresh
        .secret_store
        .set(
            &fresh.runtime.workspace_root,
            "EXTRA_KEY",
            "protected-name",
            EnvSecretScope::Project,
        )
        .unwrap();
    query(&mut fresh, "/cd ");
    finish(&mut fresh).await;
    assert_eq!(selected_path(&fresh), "kept/nested/");
    assert_eq!(
        paths(&fresh)
            .iter()
            .filter(|s| s.ends_with("/nested/"))
            .count(),
        1
    );
    let frame = draw(&mut fresh, 112, 25);
    for word in [
        "PRIVATE_BODY",
        "protected-name",
        "blocked/",
        "ignored/",
        "linked/",
        "denied/",
        "replaced/nested/",
    ] {
        assert!(!frame.contains(word), "{frame}");
    }
    key(&mut fresh, KeyCode::Enter).await;
    assert_eq!(fresh.state.composer.text(), "/cd kept/nested/");
    f.write_workspace_file(".gitignore", "ignored/\nkept/\n");
    key(&mut fresh, KeyCode::Enter).await;
    assert_eq!(fresh.state.composer.text(), "/cd kept/nested/");
    assert!(fresh.active_job.is_none() && fresh.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_does_not_record_a_different_session_directory_at_completion_or_an_ignored_visit() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    for folder in ["reviewed", "raced", "ignored"] {
        f.write_workspace_file(&format!("{folder}/nested/marker"), "PRIVATE_BODY");
    }
    f.write_workspace_file(".gitignore", "ignored/\n");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/cd reviewed/nested").await;
    let reply = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        reply,
        Background::UserShell {
            kind: NoticeKind::Success,
            ..
        }
    ));
    assert!(host
        .runtime
        .repository
        .set_manual_directory(host.session_id, &host.runtime.workspace_key, "raced/nested")
        .unwrap());
    host.handle_background(reply).await;
    for command in ["/cd --reset", "/cd ignored/nested", "/cd --reset"] {
        submit_draft(&mut host, command).await;
        assert!(finish_local_command(&mut host)
            .await
            .contains("Working directory"));
    }
    assert!(!std::fs::read_dir(&f.paths.data_dir)
        .unwrap()
        .any(|item| item
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("tui-recent-directories")));
    let mut reopened = test_host(&f).await;
    query(&mut reopened, "/cd ");
    finish(&mut reopened).await;
    assert_eq!(paths(&reopened), ["raced/", "reviewed/"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
