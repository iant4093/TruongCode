use super::*;

const FIRST: &str = "choose-a.rs";
const SECOND: &str = "choose-b.rs";
const THIRD: &str = "choose-c.rs";

fn files(f: &TuiFixture) {
    for path in [FIRST, SECOND, THIRD] {
        f.write_workspace_file(path, "BODY_MUST_STAY_PRIVATE");
    }
}

async fn choose(host: &mut Host, path: &str, accept: KeyCode) {
    query(host, "@choose");
    finish(host).await;
    let index = paths(host).iter().position(|&item| item == path).unwrap();
    draw(host, 92, 23);
    for _ in 0..index {
        key(host, KeyCode::Down).await;
    }
    let frame = draw(host, 96, 25);
    assert!(frame.contains(path) && !frame.contains("BODY_MUST_STAY_PRIVATE"));
    assert_eq!(selected_path(host), path);
    key(host, accept).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), format!("{path} "));
}

#[tokio::test]
async fn recent_repeated_picks_prefer_fresh_ties_without_learning_browsing_or_retargeting_enter() {
    let endpoint = MockAnthropic::start().await;
    for mini in [true, false] {
        let f = TuiFixture::new(&endpoint.base_url);
        files(&f);
        let mut host = test_host(&f).await;
        if mini {
            host.state.mini_replay = Some(10);
            host.options.mini_replay = Some(10);
            host.options.mini_scrollback = true;
        }
        query(&mut host, "@choose");
        finish(&mut host).await;
        assert_eq!(paths(&host), [FIRST, SECOND, THIRD]);
        draw(&mut host, 96, 24);
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), SECOND);
        key(&mut host, KeyCode::Esc).await;
        query(&mut host, "@choose");
        finish(&mut host).await;
        assert_eq!(selected_path(&host), FIRST);
        choose(&mut host, THIRD, KeyCode::Enter).await;
        query(&mut host, "@choose");
        draw(&mut host, 90, 25);
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), SECOND);
        finish(&mut host).await;
        assert_eq!(paths(&host), [THIRD, FIRST, SECOND]);
        assert_eq!(selected_path(&host), SECOND);
        assert!(host.state.file_menu.needs_frame);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "@choose");
        draw(&mut host, 90, 25);
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), format!("{SECOND} "));
        query(&mut host, "@choose");
        finish(&mut host).await;
        assert_eq!(paths(&host), [SECOND, THIRD, FIRST]);
        choose(&mut host, THIRD, KeyCode::Tab).await;
        choose(&mut host, THIRD, KeyCode::Enter).await;
        choose(&mut host, FIRST, KeyCode::Enter).await;
        query(&mut host, "@choose");
        finish(&mut host).await;
        assert_eq!(selected_path(&host), THIRD);
        assert!(host.state.composer.history().is_empty());
        assert!(host.state.pending_permission.is_none());
        let next = test_host(&f).await;
        assert_eq!(next.state.workspace_files, host.state.workspace_files);
        drop(host);
        let mut host = next;
        query(&mut host, "@choose");
        finish(&mut host).await;
        assert_eq!(selected_path(&host), FIRST);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn file_preference_does_not_revive_newly_ignored_deleted_or_credential_protected_names() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    files(&f);
    let mut host = test_host(&f).await;
    choose(&mut host, SECOND, KeyCode::Tab).await;
    choose(&mut host, THIRD, KeyCode::Enter).await;
    f.write_workspace_file(".gitignore", "choose-b.rs\n");
    std::fs::remove_file(f.workspace.join(THIRD)).unwrap();
    query(&mut host, "@choose");
    finish(&mut host).await;
    assert_eq!(paths(&host), [FIRST]);
    let screen = draw(&mut host, 80, 22);
    assert!(!screen.contains(THIRD) && !screen.contains(SECOND));
    choose(&mut host, FIRST, KeyCode::Enter).await;
    host.secret_store
        .set(&f.workspace, "DUMMY_PICK", FIRST, EnvSecretScope::Project)
        .unwrap();
    query(&mut host, "@choose");
    finish(&mut host).await;
    assert!(paths(&host).is_empty());
    assert!(!draw(&mut host, 90, 20).contains(FIRST));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn exact_hash_and_range_candidates_win_and_cancelled_read_reviews_do_not_count() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    for path in ["readme", "readme#1", "readme#1-old", "readme-backup"] {
        f.write_workspace_file(path, "LINE_CONTENT_MUST_STAY_PRIVATE");
    }
    let mut host = test_host(&f).await;
    for path in ["readme-backup", "readme#1-old"] {
        query(&mut host, &format!("@{path}"));
        finish(&mut host).await;
        let page = draw(&mut host, 90, 25);
        assert!(page.contains(path));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), format!("{path} "));
    }
    for (query_text, expected) in [
        ("@readme", "readme"),
        ("@readme#1", "readme#1"),
        ("@readme#2-3", "readme"),
    ] {
        query(&mut host, query_text);
        finish(&mut host).await;
        assert_eq!(selected_path(&host), expected);
    }
    draw(&mut host, 96, 25);
    key(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Excerpt(_)));
    assert!(!draw(&mut host, 96, 25).contains("LINE_CONTENT_MUST_STAY_PRIVATE"));
    key(&mut host, KeyCode::Esc).await;
    query(&mut host, "@read");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "readme#1-old");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn agent_policy_switch_resets_file_order_and_long_unicode_choices_keep_exact_spelling() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_project_agent(
        "denied",
        "---\nmode: primary\ntools: read\npermission:\n  read: deny\n---\nNo reads.",
    );
    files(&f);
    let path = format!("{}/猫/ending.rs", "deep-directory-".repeat(7));
    f.write_workspace_file(&path, "BODY_MUST_STAY_PRIVATE");
    let mut host = test_host(&f).await;
    choose(&mut host, SECOND, KeyCode::Enter).await;
    query(&mut host, "@choose");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), SECOND);
    host.switch_agent(Some("denied".into()));
    host.sync_file_search();
    finish(&mut host).await;
    assert!(paths(&host).is_empty());
    host.switch_agent(None);
    query(&mut host, "@choose");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), FIRST);
    query(&mut host, "@ending");
    finish(&mut host).await;
    for width in [35, 94, 48, 128] {
        let screen = draw(&mut host, width, 22);
        assert!(
            screen.contains("ending.rs") && !screen.contains("BODY_MUST_STAY_PRIVATE"),
            "{screen}"
        );
        assert_eq!(selected_path(&host), path);
    }
    key(&mut host, KeyCode::Enter).await;
    let expected = format!("{path} ");
    assert_eq!(host.state.composer.text(), expected);
    assert_eq!(host.state.composer.cursor(), expected.chars().count());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
