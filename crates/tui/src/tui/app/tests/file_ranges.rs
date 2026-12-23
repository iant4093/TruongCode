use super::*;

fn assert_lines(host: &Host, expected: &str) {
    let Overlay::Excerpt(review) = &host.state.overlay else {
        panic!("expected a local range confirmation for {expected}")
    };
    assert!(matches!(review.phase, Phase::Confirm));
    assert_eq!(review.ticket.label(), expected);
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
}

#[tokio::test]
async fn editing_just_the_line_range_keeps_the_painted_deep_choice_during_lookup() {
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        fixture.write_global_config("[permissions]\nread = \"ask\"\n");
        fixture.write_workspace_file("a/notes.txt", "wrong source");
        let mut host = test_host(&fixture).await;
        if mini {
            host.options.mini_replay = Some(10);
            host.state.mini_replay = Some(10);
            host.options.mini_scrollback = true;
        }
        let wanted = "z/notes.txt";
        fixture.write_workspace_file(wanted, "private text");
        assert!(!host.state.workspace_files.iter().any(|path| path == wanted));
        query(&mut host, "Inspect 日 @notes#1");
        finish(&mut host).await;
        assert_eq!(paths(&host), ["a/notes.txt", wanted]);
        draw(&mut host, 90, 24);
        key(&mut host, KeyCode::Down).await;
        assert!(draw(&mut host, 90, 24).contains(wanted));
        assert_eq!(selected_path(&host), wanted);
        key(&mut host, KeyCode::Char('2')).await;
        assert!(host.file_index.active().is_some());
        key(&mut host, KeyCode::Tab).await;
        assert_lines(&host, "z/notes.txt#12");
        assert_eq!(host.state.composer.text(), "Inspect 日 @notes#12");
        let screen = draw(&mut host, 90, 24);
        assert!(
            screen.contains("Read file lines?")
                && !screen.contains("private text")
                && !screen.contains("wrong source")
        );
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "Inspect 日 @notes#12");
        assert!(!draw(&mut host, 90, 24).contains(wanted));
        key(&mut host, KeyCode::Enter).await;
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
        finish(&mut host).await;
        assert_eq!(selected_path(&host), wanted);
        assert!(draw(&mut host, 90, 24).contains(wanted));
        key(&mut host, KeyCode::Enter).await;
        assert_lines(&host, "z/notes.txt#12");
        std::fs::remove_file(fixture.workspace.join(wanted)).unwrap();
        key(&mut host, KeyCode::Esc).await;
        finish(&mut host).await;
        assert!(!paths(&host).contains(&wanted));
        key(&mut host, KeyCode::Tab).await;
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
        assert!(!draw(&mut host, 90, 24).contains(wanted));
        assert_eq!(host.state.composer.text(), "Inspect 日 @notes#12");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn range_edits_require_the_final_query_the_original_row_and_a_separate_read_grant() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    let mut host = test_host(&fixture).await;
    let path = "src/東京.txt";
    fixture.write_workspace_file(path, "OMIT BEFORE\nselected α\nselected β\nOMIT AFTER\n");
    query(&mut host, "Explain 界 @東京");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), path);
    // TestBackend reserves a blank cell for the second column of each wide glyph.
    let painted = draw(&mut host, 100, 25);
    assert!(painted.contains("src/東 京 .txt"), "{painted}");
    type_query(&mut host, "#2-4").await;
    let (old, cancelled) = host.file_index.active().unwrap();
    let stale = press_key(&mut host.state, KeyCode::Tab);
    assert!(matches!(stale.as_slice(), [Effect::ChooseWorkspaceFile(_)]));
    key(&mut host, KeyCode::Backspace).await;
    key(&mut host, KeyCode::Char('3')).await;
    assert!(cancelled.cancelled());
    host.file_results(old, Some((vec![path.to_owned()], false)));
    for effect in stale {
        host.execute_effect(effect).await;
    }
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    let frame = draw(&mut host, 90, 24);
    assert!(
        frame.contains("Searching workspace")
            && !frame.contains(path)
            && !frame.contains("src/東 京 .txt"),
        "{frame}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert_lines(&host, "src/東京.txt#2-3");
    let draft = "Explain 界 @東京#2-3";
    assert_eq!(host.state.composer.text(), draft);
    let page = draw(&mut host, 110, 26);
    assert!(!page.contains("selected α") && !page.contains("OMIT"));
    key(&mut host, KeyCode::Enter).await;
    super::super::excerpt::approval(&mut host).await;
    let request = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(request.action, PermissionAction::Read);
    assert!(request.target.ends_with("/src/東京.txt"));
    assert!(draw(&mut host, 110, 26).contains("permission required"));
    key(&mut host, KeyCode::Char('y')).await;
    super::super::excerpt::finish(&mut host).await;
    let preview = draw(&mut host, 110, 26);
    assert!(
        preview.contains("2: selected α")
            && preview.contains("3: selected β")
            && !preview.contains("OMIT")
    );
    assert_eq!(host.state.composer.text(), draft);
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), draft);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stale_line_suggestions_cannot_outlive_an_ignore_change_navigation_or_a_new_base() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for path in ["a/notes.txt", "z/notes.txt", "note.md"] {
        fixture.write_workspace_file(path, "PRIVATE BODY\n");
    }
    let mut host = test_host(&fixture).await;
    let path = "z/notes.txt";
    for change in ["ignore", "navigate", "resize", "base", "owner"] {
        fixture.write_workspace_file(".gitignore", "");
        query(&mut host, "@notes#1");
        finish(&mut host).await;
        draw(&mut host, 90, 24);
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), path);
        assert!(draw(&mut host, 90, 24).contains(path));
        key(&mut host, KeyCode::Char('2')).await;
        let (old, cancelled) = host.file_index.active().unwrap();
        match change {
            "ignore" => fixture.write_workspace_file(".gitignore", "z/\n"),
            "navigate" => key(&mut host, KeyCode::Up).await,
            "resize" => {
                host.handle_terminal_event(Event::Resize(17, 5)).await;
                draw(&mut host, 17, 5);
            }
            "base" => {
                for _ in 0..4 {
                    key(&mut host, KeyCode::Backspace).await;
                }
                type_query(&mut host, ".md#3").await;
                assert!(cancelled.cancelled());
                host.file_results(old, Some((vec![path.to_owned()], false)));
                assert_eq!(host.state.composer.text(), "@note.md#3");
                finish(&mut host).await;
                assert_eq!(paths(&host), ["note.md"]);
                draw(&mut host, 92, 23);
                key(&mut host, KeyCode::Tab).await;
                assert_lines(&host, "note.md#3");
                key(&mut host, KeyCode::Esc).await;
                continue;
            }
            "owner" => {
                host.state.session_id = Some(Uuid::new_v4());
                host.sync_file_search();
            }
            _ => unreachable!(),
        }
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "@notes#12");
        assert!(
            matches!(host.state.overlay, Overlay::Files { .. }),
            "{change}"
        );
        assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
        host.state.session_id = Some(host.session_id);
        key(&mut host, KeyCode::Esc).await;
        assert!(cancelled.cancelled());
        host.file_results(old, Some((vec![path.to_owned()], false)));
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "@notes#12");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn range_cancel_rechecks_the_original_token_and_never_replays_a_changed_draft() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let path = "guide books/entry.txt";
    fixture.write_workspace_file(path, "PRIVATE BODY");
    let mut host = test_host(&fixture).await;
    query(&mut host, "@guide");
    finish(&mut host).await;
    draw(&mut host, 94, 24);
    key(&mut host, KeyCode::Tab).await;
    type_query(&mut host, "entry#1").await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), path);
    draw(&mut host, 94, 24);
    key(&mut host, KeyCode::Tab).await;
    assert_lines(&host, "guide books/entry.txt#1");
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Char('2')).await;
    key(&mut host, KeyCode::Tab).await;
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    assert_eq!(host.state.composer.text(), "@guide books/entry#12");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), path);
    draw(&mut host, 94, 24);
    key(&mut host, KeyCode::Tab).await;
    assert_lines(&host, "guide books/entry.txt#12");
    host.state.composer.set_text("replacement @guide");
    key(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.file_index.active().is_none());
    assert_eq!(host.state.composer.text(), "replacement @guide");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn literal_hash_paths_and_fresh_rows_survive_range_reranking_without_implicit_reads() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for name in ["notes", "notes#12", "more/notes"] {
        fixture.write_workspace_file(name, "unread");
    }
    let mut host = test_host(&fixture).await;
    query(&mut host, "@notes#1");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "notes");
    draw(&mut host, 95, 24);
    key(&mut host, KeyCode::Char('2')).await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "notes#12");
    draw(&mut host, 95, 24);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "notes#12 ");
    assert!(host.state.overlay.is_none() && host.active_excerpt.is_none());
    query(&mut host, "@notes#3");
    finish(&mut host).await;
    draw(&mut host, 95, 24);
    key(&mut host, KeyCode::Up).await;
    let selected = selected_path(&host).to_owned();
    assert_ne!(selected, "notes");
    draw(&mut host, 95, 24);
    type_query(&mut host, "-7").await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), selected);
    key(&mut host, KeyCode::Tab).await;
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    draw(&mut host, 95, 24);
    key(&mut host, KeyCode::Enter).await;
    assert_lines(&host, &format!("{selected}#3-7"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn typing_an_excerpt_suffix_reuses_the_walk_and_ranks_the_latest_literal_file() {
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        fixture.write_global_config("[permissions]\nread='ask'\n");
        let mut host = test_host(&fixture).await;
        if mini {
            host.state.mini_replay = Some(10);
            host.options.mini_replay = Some(10);
            host.options.mini_scrollback = true;
        }
        for name in ["notes.txt", "notes.txt#1", "notes.txt#12", "q/notes.txt"] {
            fixture.write_workspace_file(name, "not read");
        }
        // On this current-thread executor the worker can't start until we
        // actually yield, regardless of how slowly this test types.
        let id = query(&mut host, "Check @notes.txt#1");
        let (_, access) = host.file_index.active().unwrap();
        for code in [KeyCode::Char('2'), KeyCode::Char('-'), KeyCode::Backspace] {
            let _ = press_key(&mut host.state, code);
            host.sync_file_search();
            assert_eq!(host.file_index.active().unwrap().0, id);
            assert!(!access.cancelled());
        }
        finish(&mut host).await;
        assert_eq!(selected_path(&host), "notes.txt#12");
        assert!(!paths(&host).contains(&"notes.txt#1"));
        draw(&mut host, 100, 20);
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Check notes.txt#12 ");
        assert!(host.state.pending_permission.is_none());

        let first = query(&mut host, "Read @notes.txt#3");
        for ch in "-14".chars() {
            let _ = press_key(&mut host.state, KeyCode::Char(ch));
            host.sync_file_search();
            assert_eq!(host.file_index.active().unwrap().0, first);
        }
        finish(&mut host).await;
        draw(&mut host, 100, 20);
        key(&mut host, KeyCode::Enter).await;
        assert_lines(&host, "notes.txt#3-14");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn range_walk_never_survives_a_new_base_or_programmatic_replacement() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    query(&mut host, "@file#");
    let (first, old) = host.file_index.active().unwrap();
    let _ = press_key(&mut host.state, KeyCode::Char('x'));
    host.sync_file_search();
    let (second, next) = host.file_index.active().unwrap();
    assert_ne!(first, second);
    assert!(old.cancelled());
    assert_ne!(second, query(&mut host, "@file#3"));
    assert!(next.cancelled());
    let (third, latest) = host.file_index.active().unwrap();
    assert_ne!(third, query(&mut host, "@file#39"));
    assert!(latest.cancelled());
    host.file_index.cancel();
    endpoint.shutdown();
}
