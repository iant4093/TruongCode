use super::*;

#[tokio::test]
async fn bare_at_refreshes_visible_names_once_per_popup_and_never_uses_a_stale_row() {
    let endpoint = MockAnthropic::start().await;
    for mini in [true, false] {
        let f = TuiFixture::new(&endpoint.base_url);
        f.write_workspace_file("aaa_hidden.rs", "SECRET FILE BODY");
        f.write_workspace_file("bbb_removed.rs", "SECRET FILE BODY");
        f.write_workspace_file("nested/ignored/sub.txt", "SECRET FILE BODY");
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(20);
        assert!(host
            .state
            .workspace_files
            .iter()
            .any(|p| p == "aaa_hidden.rs"));
        f.write_workspace_file(".gitignore", "aaa_hidden.rs\nnested/ignored/\n");
        std::fs::remove_file(f.workspace.join("bbb_removed.rs")).unwrap();
        f.write_workspace_file("aaa_visible.rs", "SECRET FILE BODY");
        type_query(&mut host, "compare @").await;
        assert!(host.file_index.active().is_none());
        host.prepare_file_search(true);
        let (id, _) = host.file_index.active().unwrap();
        host.prepare_file_search(true);
        assert_eq!(id, host.file_index.active().unwrap().0);
        let pending = draw(&mut host, 100, 24);
        assert!(pending.contains("Searching workspace"));
        for hidden in [
            "aaa_hidden",
            "bbb_removed",
            "nested/ignored",
            "SECRET FILE BODY",
        ] {
            assert!(!pending.contains(hidden), "{pending}");
        }
        for action in [KeyCode::Enter, KeyCode::Tab] {
            key(&mut host, action).await;
            assert_eq!(host.state.composer.text(), "compare @");
        }
        finish(&mut host).await;
        assert_eq!(selected_path(&host), "aaa_visible.rs");
        for hidden in ["aaa_hidden.rs", "bbb_removed.rs", "nested/ignored/"] {
            assert!(!paths(&host).contains(&hidden));
        }
        host.prepare_file_search(true);
        assert!(host.file_index.active().is_none());
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "compare @");
        let screen = draw(&mut host, 86, 21);
        assert!(screen.contains("aaa_visible.rs") && !screen.contains("SECRET FILE BODY"));
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "compare aaa_visible.rs ");
        assert!(host.state.pending_permission.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn ignore_edits_revoke_cached_and_already_painted_files_ranges_and_folders() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_workspace_file("tree/demo.rs", "PRIVATE BODY\n");
    f.write_workspace_file("tree/sub/hidden.rs", "PRIVATE BODY\n");
    let mut host = test_host(&f).await;
    for (query_text, ignored) in [
        ("@tree/demo.rs", "demo.rs"),
        ("@tree/demo.rs#1", "demo.rs"),
        ("@tree/sub", "sub/"),
    ] {
        for painted in [true, false] {
            for action in [KeyCode::Enter, KeyCode::Tab] {
                f.write_workspace_file("tree/.gitignore", "");
                query(&mut host, query_text);
                if painted {
                    finish(&mut host).await;
                    assert!(!paths(&host).is_empty());
                    draw(&mut host, 112, 25);
                }
                f.write_workspace_file("tree/.gitignore", ignored);
                key(&mut host, action).await;
                finish(&mut host).await;
                assert_eq!(host.state.composer.text(), query_text);
                assert!(paths(&host).is_empty(), "{query_text}");
                assert!(host.state.pending_permission.is_none() && host.active_excerpt.is_none());
                assert!(!draw(&mut host, 89, 24).contains("PRIVATE BODY"));
            }
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stale_bare_refresh_and_ignored_navigated_seeds_cannot_retarget_enter() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    for i in 0..15 {
        f.write_workspace_file(&format!("candidate-{i:02}.txt"), "");
    }
    let mut host = test_host(&f).await;
    type_query(&mut host, "@").await;
    host.prepare_file_search(true);
    let (first, cancelled) = host.file_index.active().unwrap();
    f.write_workspace_file(".ignore", "candidate-01.txt\n");
    type_query(&mut host, "candidate").await;
    assert!(cancelled.cancelled());
    host.file_results(first, Some((vec!["candidate-01.txt".into()], false)));
    key(&mut host, KeyCode::Down).await;
    let page = draw(&mut host, 92, 24);
    assert!(!page.contains("candidate-01.txt"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@candidate");
    finish(&mut host).await;
    assert_eq!(paths(&host).len(), MAX_COMPLETION_ITEMS);
    assert!(!paths(&host).contains(&"candidate-01.txt"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@candidate");
    assert!(draw(&mut host, 93, 24).contains("candidate-00.txt"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "candidate-00.txt ");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
