use super::*;
use crate::tui::file_search::{mention_query, rank};

#[test]
fn source_positions_review_whole_lines_without_turning_a_column_into_a_line() {
    for (suffix, label) in [
        (":18", "#18"),
        (":18:7", "#18"),
        ("#L18", "#18"),
        ("#L18C7", "#18"),
        ("#L18-L217", "#18-217"),
    ] {
        let input = format!("docs#1/src/例.rs{suffix}");
        let (path, Some(Ok(lines))) = parse(&input) else {
            panic!("{suffix}")
        };
        assert_eq!(path, "docs#1/src/例.rs");
        assert_eq!(mention_query(&input), (path, true));
        assert_eq!(lines.label(), label);
    }
    for query in [
        "x.rs:0",
        "x.rs:",
        "x.rs:9:",
        "x.rs:9:0",
        "x.rs:2:-1",
        "x.rs:4:3:2",
        "x.rs:12:3:",
        "x.rs:0:5",
        "x.rs:1:4294967296",
        "x.rs:+9",
        "x.rs:1.2",
        "x.rs:#2",
        "x.rs#L12C0",
        "x.rs#L0",
        "x.rs#L5-L1",
        "x.rs#L5-L205",
        "x.rs#L3-L",
        "x.rs#L3C1-L4",
        "x.rs#L4:3",
    ] {
        assert!(!matches!(parse(query).1, Some(Ok(_))), "{query}");
    }
    for query in [
        "../x.rs:2",
        "/x.rs:2",
        "C:3",
        "c:/x.rs:1",
        "local:x.rs:1",
        "x.rs:2:0",
        "x.rs:9:3:2",
        ".config/x.rs:4",
    ] {
        assert!(
            rank(&["x.rs".to_owned(), "C".to_owned()], query, None).is_empty(),
            "{query}"
        );
    }
    assert_eq!(mention_query("folder#L7/notes"), ("folder#L7/notes", false));
    assert_eq!(mention_query("log#Latest"), ("log#Latest", false));
}

#[test]
fn exact_hash_location_names_win_and_no_commands_or_busy_drafts_start_reviews() {
    let mut state = AppState::new("/workspace").with_workspace_files(vec![
        "src/demo.rs".into(),
        "src/demo.rs#L2".into(),
        "src/demo.rs#L2-L3".into(),
    ]);
    state.session_id = Some(Uuid::new_v4());
    for text in ["@src/demo.rs#L2", "@src/demo.rs#L2-L3"] {
        state.composer.set_text(text);
        state.refresh_completion_overlay();
        assert!(press_key(&mut state, KeyCode::Tab).is_empty());
        assert_eq!(state.composer.text(), format!("{} ", &text[1..]));
        assert!(state.overlay.is_none());
    }
    for (draft, busy) in [
        ("!cat @src/demo.rs:2", false),
        ("/fast @src/demo.rs#L2C8", false),
        ("@src/demo.rs:2:8", true),
    ] {
        state.composer.set_text(draft);
        state.refresh_completion_overlay();
        state.busy = busy;
        assert!(press_key(&mut state, KeyCode::Enter).is_empty());
        assert!(matches!(state.overlay, Overlay::Files { .. }));
        assert_eq!(state.composer.text(), draft);
    }
}

#[tokio::test]
async fn pasted_compiler_locations_and_source_anchors_require_review_permission_and_insertion() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    fixture.write_workspace_file(
        "src/target.rs",
        "before-private\r\nchosen 😀 row\r\nthird row\r\nafter-private",
    );
    for (suffix, label, third) in [
        (":2:5", "#2", false),
        ("#L2-L3", "#2-3", true),
        ("#L2C5", "#2", false),
    ] {
        let mut host = test_host(&fixture).await;
        let draft = format!("Inspect @src/target.rs{suffix}");
        select(&mut host, &draft).await;
        let ticket = format!("src/target.rs{label}");
        assert_eq!(review(&host).ticket.label(), ticket);
        assert!(host.state.pending_permission.is_none());
        assert!(!display(&mut host, 110, 26).contains("chosen"));
        confirm(&mut host).await;
        approval(&mut host).await;
        let request = &host.state.pending_permission.as_ref().unwrap().request;
        assert_eq!(request.action, PermissionAction::Read);
        assert!(request.target.ends_with("/src/target.rs"));
        display(&mut host, 110, 26);
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Preview(_)));
        assert_eq!(host.state.composer.text(), draft);
        let frame = display(&mut host, 110, 26);
        assert!(frame.contains("Preview selected lines"));
        insert(&mut host).await;
        let text = host.state.composer.text();
        assert!(text.contains("2: chosen 😀 row"), "{text}");
        assert_eq!(text.contains("3: third row"), third);
        assert!(!text.contains("private"));
        assert!(host.state.overlay.is_none());
    }
}

#[tokio::test]
async fn live_file_search_revalidates_a_typed_compiler_location_before_preview() {
    use super::super::file_search::{finish as finish_names, paths, type_query};

    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("src/late.rs", "private first\nprivate second");
    type_query(&mut host, "read @late.rs:2:9").await;
    finish_names(&mut host).await;
    assert_eq!(paths(&host), ["src/late.rs"]);
    assert!(display(&mut host, 120, 25).contains("review lines"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(review(&host).ticket.label(), "src/late.rs#2");
    assert!(matches!(review(&host).phase, Phase::Confirm));
    assert!(!display(&mut host, 120, 25).contains("private"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "read @late.rs:2:9");
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
    host.state.refresh_completion_overlay();
    host.sync_file_search();
    finish_names(&mut host).await;
    assert_eq!(paths(&host), ["src/late.rs"]);
    display(&mut host, 120, 25);
    std::fs::remove_file(fixture.workspace.join("src/late.rs")).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!matches!(&host.state.overlay, Overlay::Excerpt(_)));
    assert_eq!(host.state.composer.text(), "read @late.rs:2:9");
    assert!(host.active_excerpt.is_none() && host.state.pending_permission.is_none());
}
