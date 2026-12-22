use super::*;

fn path(parent: &str) -> String {
    format!("proj/{parent}/{}/common.rs", "same尾".repeat(19))
}

#[tokio::test]
async fn visible_choice_survives_long_identical_tails_pages_and_resizes() {
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let first = path("ALPHA");
        let second = path("BRAVO");
        for name in [&first, &second] {
            fixture.write_workspace_file(name, "PRIVATE_BODY");
        }
        let mut host = test_host(&fixture).await;
        if mini {
            host.options.mini_replay = Some(10);
            host.state.mini_replay = Some(10);
            host.options.mini_scrollback = true;
        }
        query(&mut host, "@common.rs");
        finish(&mut host).await;
        assert_eq!(paths(&host), [first.as_str(), second.as_str()]);
        let screen = draw(&mut host, 37, 22);
        assert!(
            screen.contains("proj/ALPHA") && screen.contains("BRAVO"),
            "{screen}"
        );
        assert!(!screen.contains("PRIVATE_BODY"));
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), second);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "@common.rs");

        let narrow = draw(&mut host, 27, 11);
        assert!(
            narrow.contains("PgUp/PgDn") && narrow.contains("proj/BRAVO"),
            "{narrow}"
        );
        let old_scroll = host.state.scroll_back;
        key(&mut host, KeyCode::PageDown).await;
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "@common.rs");
        let next = draw(&mut host, 27, 11);
        assert!(
            next.contains(" 2/") && !next.contains("proj/BRAVO"),
            "{next}"
        );
        key(&mut host, KeyCode::PageUp).await;
        let back = draw(&mut host, 27, 11);
        assert!(back.contains("proj/BRAVO"), "{back}");
        assert_eq!(host.state.scroll_back, old_scroll);
        let count = host.state.file_menu.preview.unwrap().count;
        for _ in 1..count {
            key(&mut host, KeyCode::PageDown).await;
            draw(&mut host, 27, 11);
        }
        assert_eq!(host.state.file_menu.preview.unwrap().index, count - 1);
        key(&mut host, KeyCode::PageDown).await;
        assert_eq!(host.state.scroll_back, old_scroll);

        let tiny = draw(&mut host, 24, 10);
        assert!(tiny.contains("Pg↑ Pg↓"), "{tiny}");
        host.handle_terminal_event(Event::Resize(18, 5)).await;
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "@common.rs");
        assert!(!draw(&mut host, 18, 5).contains("BRAVO"));
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "@common.rs");
        host.handle_terminal_event(Event::Resize(120, 24)).await;
        let large = draw(&mut host, 120, 24);
        assert!(large.contains("proj/BRAVO") && !large.contains("PgUp/PgDn"));
        assert_eq!(selected_path(&host), second);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), format!("{second} "));
        assert!(host.state.overlay.is_none() && !host.state.has_files());
        host.state.view.file_context = true;
        assert_eq!(
            host.state.context_hint(),
            Some(format!("Path only · {second} · Ctrl+X G"))
        );
        assert_eq!(host.state.composer.cursor(), second.chars().count() + 1);
        assert!(host.state.transcript.is_empty() && host.state.pending_permission.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn quoted_cd_preview_disambiguates_clipped_siblings_without_sending_or_changing_directory() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let suffix = " shared tail".repeat(8);
    let a = format!("Local Amber{suffix}/");
    let b = format!("Local Blue{suffix}/");
    for path in [&a, &b] {
        std::fs::create_dir_all(f.workspace.join(path)).unwrap();
    }
    let mut host = test_host(&f).await;
    type_query(&mut host, "/cd \"Loc").await;
    finish(&mut host).await;
    let frame = draw(&mut host, 49, 22);
    assert!(
        frame.contains("Local Amber") && frame.contains("Blue"),
        "{frame}"
    );
    assert!(frame.contains("Tab drill"));
    key(&mut host, KeyCode::Up).await;
    assert_eq!(selected_path(&host), b);
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/cd \"Loc");
    let frame = draw(&mut host, 49, 22);
    assert!(frame.contains("Local Blue"), "{frame}");
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), format!("/cd \"{b}\""));
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert!(host.state.transcript.is_empty() && host.state.pending_permission.is_none());
    assert_eq!(
        host.runtime
            .repository
            .session_directory(host.session_id, &host.runtime.workspace_key)
            .unwrap(),
        None
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_malformed_caller_supplied_row_never_binds_or_slices_a_control_character() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_workspace_file("caller.rs", "not read");
    let mut host = test_host(&fixture).await;
    query(&mut host, "@caller");
    finish(&mut host).await;
    let Overlay::Files { matches, .. } = &mut host.state.overlay else {
        panic!("expected picker")
    };
    matches[0].path = format!("unexpected\n{}", "猫".repeat(90));
    assert!(!draw(&mut host, 28, 15).contains("unexpected"));
    assert!(host.state.file_menu.needs_frame);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@caller");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
