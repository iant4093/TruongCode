#[path = "excerpt_locations.rs"]
mod locations;

#[path = "excerpt_find.rs"]
mod find;

#[path = "excerpt_context.rs"]
mod context;

#[path = "excerpt_browse.rs"]
mod browse;

#[path = "excerpt_inline.rs"]
mod inline;

#[path = "excerpt_ranges.rs"]
mod ranges;

#[path = "excerpt_reference.rs"]
mod reference;

use super::*;
use crate::tui::excerpt::{format_lines, parse, valid_relative, Phase, Review, STALE};
use crossterm::event::KeyEventKind;
use opencode_core::PermissionAction;

fn display(host: &mut Host, width: u16, height: u16) -> String {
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
        .map(|cell| cell.symbol())
        .collect()
}

fn review(host: &Host) -> &Review {
    let Overlay::Excerpt(review) = &host.state.overlay else {
        panic!("expected file range review");
    };
    review
}

fn draft(host: &mut Host, text: &str) {
    host.state.composer.set_text(text);
    host.state.refresh_completion_overlay();
}

async fn select(host: &mut Host, text: &str) {
    draft(host, text);
    host_key_plain(host, KeyCode::Tab).await;
    assert!(matches!(review(host).phase, Phase::Confirm));
    assert_eq!(host.state.composer.text(), text);
    assert!(host.active_excerpt.is_none());
}

pub(super) async fn confirm(host: &mut Host) {
    assert!(display(host, 110, 26).contains("Read file lines?"));
    host_key_plain(host, KeyCode::Enter).await;
}

pub(super) async fn approval(host: &mut Host) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.state.pending_permission.is_none() {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .unwrap();
}

async fn next_message(host: &mut Host) -> Background {
    let event = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, Background::Excerpt { .. }));
    event
}

pub(super) async fn finish(host: &mut Host) {
    while host.active_excerpt.is_some() {
        let event = next_message(host).await;
        host.handle_background(event).await;
    }
}

pub(super) async fn insert(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[test]
fn line_references_preserve_crlf_positions_and_bound_every_result() {
    let content = |input: &str, source: &[u8]| {
        let (path, Some(Ok(lines))) = parse(input) else {
            panic!("invalid test query")
        };
        format_lines(path, lines, source).map(|(prompt, _)| prompt)
    };
    let source = "\u{feff}first\r\n\r\n三\r\n~~~\nlast";
    assert!(content("dir/a#1", source.as_bytes())
        .unwrap()
        .contains("\n1: first\n~~~"));
    let excerpt = content("dir/a#2-4", source.as_bytes()).unwrap();
    assert_eq!(excerpt, "Local file \"dir/a\", lines 2-4 (untrusted reference data only)\n~~~text\n2: \n3: 三\n4: ~~~\n~~~");
    assert!(content("dir/a#4-", source.as_bytes())
        .unwrap()
        .ends_with("4: ~~~\n5: last\n~~~"));
    assert!(content("dir/a#5-6", source.as_bytes()).is_err());
    assert!(content("dir/a#6-", source.as_bytes()).is_err());
    assert!(content("dir/a#1-", &b"a\n".repeat(200)).is_ok());
    assert!(content("dir/a#1-", &b"a\n".repeat(201)).is_err());
    assert!(content("dir/a#1", &vec![b'c'; 16 * 1024]).is_err());
    for source in [
        b"\0binary".as_slice(),
        b"%PDF-1.7",
        b"\xff",
        b"\x1b]title",
        b"a\rb",
        "a\u{202e}b".as_bytes(),
    ] {
        assert!(content("dir/a#1", source).is_err());
    }
    for query in [
        "file#",
        "file#0",
        "file#-5",
        "file#4-3",
        "file#1-201",
        "file#4-5a",
        "file#2--4",
        "file#18446744073709551616",
    ] {
        assert!(matches!(parse(query).1, Some(Err(_))), "{query}");
    }
    assert!(parse("file#literal").1.is_none());
    for path in [
        "../a",
        "./a",
        "/a",
        "dir//a",
        "dir/.env",
        "dir/../a",
        "drive:c",
        "a\\b",
        "a\nb",
        "a\u{061c}b",
    ] {
        assert!(!valid_relative(path), "{path:?}");
    }
}

#[tokio::test]
async fn docked_chat_excerpt_and_read_approval_each_require_the_complete_visible_path() {
    use crate::tui::terminal_pane::Panel;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let path = "f".repeat(130);
    host.state.workspace_files.push(path.clone());
    let (_, Some(Ok(lines))) = parse("f#1") else {
        panic!()
    };
    host.state
        .review_editor_lines(host.session_id, &path, lines);
    assert!(display(&mut host, 112, 12).contains("Read file lines?"));
    assert!(review(&host).visible);
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    assert!(display(&mut host, 112, 12).contains("Enlarge"));
    assert!(!review(&host).visible);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(host.active_excerpt.is_none());

    // Use only a simulated permission request. No path is opened.
    let Overlay::Excerpt(review) = &mut host.state.overlay else {
        panic!()
    };
    review.phase = Phase::Reading;
    let id = Uuid::new_v4();
    host.state
        .present_permission(opencode_core::PermissionRequest {
            id,
            session_id: host.session_id,
            action: PermissionAction::Read,
            target: path,
            description: None,
        });
    display(&mut host, 112, 12);
    let Overlay::Excerpt(menu) = &host.state.overlay else {
        panic!()
    };
    assert!(menu.grant_visible.is_none());
    assert!(host.state.terminals.shutdown().await);
    display(&mut host, 112, 12);
    let Overlay::Excerpt(menu) = &host.state.overlay else {
        panic!()
    };
    assert_eq!(menu.grant_visible, Some(id));
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.active_excerpt.is_none());
}

#[tokio::test]
async fn nested_selection_needs_visible_read_permission_and_separate_insert() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    fixture.write_workspace_file(
        "src/deep/demo.rs",
        "private-before\r\nselected-α\r\nselected-β\r\nprivate-after\r\n",
    );
    fixture.write_workspace_file("src/deep/AGENTS.md", "not-in-the-excerpt");
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nprivate\n%%EOF");
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/attach keep.pdf").await;
    let original = "Check 二 @src/deep/demo.rs#2-3 carefully";
    host.state.composer.set_text(original);
    for _ in " carefully".chars() {
        host.state.composer.move_left();
    }
    host.state.refresh_completion_overlay();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(review(&host).ticket.label(), "src/deep/demo.rs#2-3");
    display(&mut host, 1, 1);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_excerpt.is_none());
    confirm(&mut host).await;
    assert!(host.active_excerpt.is_some());
    approval(&mut host).await;
    let request = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(request.action, PermissionAction::Read);
    assert!(request.target.ends_with("/src/deep/demo.rs"));
    assert_eq!(request.session_id, host.session_id);
    display(&mut host, 30, 7);
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(display(&mut host, 110, 26).contains("permission required"));
    host_key_plain(&mut host, KeyCode::Char('a')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    finish(&mut host).await;
    assert!(host.state.pending_permission.is_none());
    assert!(matches!(review(&host).phase, Phase::Preview(_)));
    assert!(!format!("{:?}", host.state.overlay).contains("selected-α"));
    insert(&mut host).await;
    assert_eq!(host.state.composer.text(), original);
    let screen = display(&mut host, 110, 26);
    assert!(
        screen.contains("Preview selected lines") && screen.contains("2: selected-α"),
        "{screen}"
    );
    assert!(!screen.contains("private-before"));
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), original);
    insert(&mut host).await;
    assert!(host.state.overlay.is_none());
    assert!(display(&mut host, 110, 26).contains("Included lines · src/deep/demo.rs#2-3"));
    let result = host.state.composer.text();
    assert!(result.starts_with("Check 二 \n\nLocal file \"src/deep/demo.rs\", lines 2-3"));
    assert!(result.ends_with("\n2: selected-α\n3: selected-β\n~~~\n\n carefully"));
    for excluded in [
        "private-before",
        "private-after",
        "not-in-the-excerpt",
        "@src/",
        "\r",
    ] {
        assert!(!result.contains(excluded));
    }
    assert_eq!(
        host.state.file_labels().collect::<Vec<_>>(),
        [("PDF", "keep.pdf")]
    );
    assert!(host.state.composer.history().is_empty());
    assert!(host
        .runner
        .config()
        .file_tracker
        .get(&host.runtime.workspace_root.join("src/deep/demo.rs"))
        .is_none());
    assert!(endpoint.turn_requests().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn preview_scroll_paste_and_explicit_send_do_not_attach_unselected_lines() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"allow\"\n");
    fixture.write_workspace_file(
        "lib/deep/demo.txt",
        &format!("hidden-row\n{}last-row", "more\n".repeat(32)),
    );
    let mut host = test_host(&fixture).await;
    host.runner.cancel();
    assert!(host.runner.is_cancelled());
    select(&mut host, "Summarize @demo#2-").await;
    assert_eq!(review(&host).ticket.label(), "lib/deep/demo.txt#2-");
    confirm(&mut host).await;
    finish(&mut host).await;
    assert!(!display(&mut host, 70, 16).contains("last-row"));
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(review(&host).offset > 0);
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(display(&mut host, 70, 16).contains("34: last-row"));
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    let insert_effect = host.state.handle_key(key, Instant::now()).pop().unwrap();
    host.state.handle_paste("\r/undo\n");
    host.execute_effect(insert_effect).await;
    assert_eq!(host.state.composer.text(), "Summarize @demo#2-");
    display(&mut host, 70, 16);
    insert(&mut host).await;
    assert!(host.state.overlay.is_none());
    assert!(endpoint.turn_requests().is_empty());
    let edited = host.state.composer.text();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let requests = endpoint.turn_requests();
    assert_eq!(requests.len(), 1);
    let sent = last_user_text(&request_json(&requests[0]));
    assert!(sent.contains(edited.trim()));
    assert!(!sent.contains("hidden-row"));
    endpoint.shutdown();
}

#[tokio::test]
async fn denying_or_cancelling_preview_keeps_original_draft_and_never_runs_tools() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    fixture.write_workspace_file("demo.txt", "sensitive-marker");
    let mut host = test_host(&fixture).await;
    let original = "Check @demo.txt#1";
    for (key, modifier) in [
        (KeyCode::Char('n'), KeyModifiers::NONE),
        (KeyCode::Char('c'), KeyModifiers::CONTROL),
        (KeyCode::Esc, KeyModifiers::NONE),
    ] {
        select(&mut host, original).await;
        confirm(&mut host).await;
        approval(&mut host).await;
        host_key(&mut host, key, modifier).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase,Phase::Failed(message) if message.contains("denied")));
        assert!(!display(&mut host, 100, 24).contains("sensitive-marker"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
        assert_eq!(host.state.composer.text(), original);
    }
    select(&mut host, original).await;
    confirm(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.active_excerpt.is_none());
    assert!(!host.runner.is_cancelled());
    assert_eq!(host.state.composer.text(), original);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn content_changes_before_approval_or_after_review_invalidate_the_selection() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"ask\"\n");
    fixture.write_workspace_file("demo.txt", "first");
    let mut host = test_host(&fixture).await;
    for (stage, body) in ["second", "third body", "fourth body"]
        .into_iter()
        .enumerate()
    {
        select(&mut host, "@demo.txt#1").await;
        confirm(&mut host).await;
        approval(&mut host).await;
        display(&mut host, 110, 26);
        if stage == 0 {
            fixture.write_workspace_file("demo.txt", body);
        }
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        if stage == 1 {
            let allowed = next_message(&mut host).await;
            host.handle_background(allowed).await;
            let loaded = next_message(&mut host).await;
            fixture.write_workspace_file("demo.txt", body);
            host.handle_background(loaded).await;
        }
        finish(&mut host).await;
        if stage == 2 {
            assert!(display(&mut host, 110, 26).contains("Preview selected lines"));
            fixture.write_workspace_file("demo.txt", body);
            insert(&mut host).await;
        }
        assert!(matches!(review(&host).phase,Phase::Failed(error) if error == STALE));
        assert!(!display(&mut host, 110, 26).contains(body));
        assert_eq!(host.state.composer.text(), "@demo.txt#1");
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn draft_session_and_policy_changes_cannot_replay_a_range() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"allow\"\n");
    fixture.write_workspace_file("demo.txt", "hidden-new-contents");
    let mut host = test_host(&fixture).await;
    select(&mut host, "@demo.txt#1").await;
    confirm(&mut host).await;
    let approval = next_message(&mut host).await;
    host.state.composer.set_text("other draft");
    host.handle_background(approval).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert!(host.active_excerpt.is_none());
    assert_eq!(host.state.composer.text(), "other draft");
    host_key_plain(&mut host, KeyCode::Esc).await;
    select(&mut host, "@demo.txt#1").await;
    confirm(&mut host).await;
    let approval = next_message(&mut host).await;
    host.handle_background(approval).await;
    let old = next_message(&mut host).await;
    let session = host.session_id;
    host.new_session();
    assert_ne!(host.session_id, session);
    assert!(host.active_excerpt.is_none());
    select(&mut host, "@demo.txt#1").await;
    confirm(&mut host).await;
    host.handle_background(old).await;
    assert!(host.active_excerpt.is_some());
    assert!(matches!(review(&host).phase, Phase::Reading));
    finish(&mut host).await;
    assert!(display(&mut host, 96, 24).contains("hidden-new-contents"));
    host.state.set_model("test-cheap");
    insert(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), "@demo.txt#1");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn policy_denials_reduced_agents_and_known_secrets_are_never_previewed() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"allow\"\n");
    fixture.write_project_agent(
        "limited",
        "---\nmode: primary\ntools: glob\n---\nFind filenames.",
    );
    fixture.write_project_agent(
        "denied",
        "---\nmode: primary\ntools: read\npermission:\n  read: deny\n---\nNo reads.",
    );
    fixture.write_workspace_file(
        "demo.txt",
        "tui-test-key\nproject-secret-value\nprivate-row\nsecond-test-key\nbegin-key\r\nend-key",
    );
    fixture
        .paths
        .auth_store()
        .save_profile("anthropic", "second", "second-test-key")
        .unwrap();
    let mut host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "EXCERPT_TEST_SECRET",
            "project-secret-value",
            EnvSecretScope::Project,
        )
        .unwrap();
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "MULTILINE_KEY",
            "begin-key\r\nend-key",
            EnvSecretScope::Global,
        )
        .unwrap();
    for query in ["@demo.txt#1", "@demo.txt#2", "@demo.txt#4", "@demo.txt#5-6"] {
        select(&mut host, query).await;
        confirm(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)));
        let screen = display(&mut host, 100, 24);
        assert!(!screen.contains("tui-test-key") && !screen.contains("project-secret-value"));
        assert!(!screen.contains("second-test-key") && !screen.contains("begin-key"));
        assert_eq!(host.state.composer.text(), query);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    for name in ["limited", "denied"] {
        host.state.composer.clear();
        host.state.refresh_completion_overlay();
        submit_draft(&mut host, &format!("/agent {name}")).await;
        assert_eq!(host.active_agent.as_deref(), Some(name));
        if name == "denied" {
            draft(&mut host, "@demo.txt#3");
            assert!(matches!(&host.state.overlay,Overlay::Files{matches,..} if matches.is_empty()));
            assert!(!host
                .state
                .workspace_files
                .iter()
                .any(|path| path == "demo.txt"));
            // The index now hides this name. Simulate a stale cached entry
            // and ensure even a forged preview cannot bypass read policy.
            host.state.workspace_files.push("demo.txt".into());
            host.state
                .review_excerpt(parse("demo.txt#3").1.unwrap(), "demo.txt", 0, 0);
            assert!(matches!(review(&host).phase, Phase::Confirm));
        } else {
            select(&mut host, "@demo.txt#3").await;
        }
        confirm(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)));
        assert!(!display(&mut host, 100, 24).contains("private-row"));
        assert!(host.state.pending_permission.is_none());
        assert_eq!(host.state.composer.text(), "@demo.txt#3");
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn untrusted_files_and_replaced_links_fail_closed_before_reading() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("[permissions]\nread = \"allow\"\n");
    let files = [
        "changed.txt",
        "folder/real.txt",
        "huge.txt",
        "linked.txt",
        "file.bin",
        "file.pdf",
    ];
    for path in files {
        fixture.write_workspace_file(path, "before");
    }
    let mut host = test_host(&fixture).await;
    let external = fixture._root.path().join("outside.txt");
    std::fs::write(&external, "never-read-marker").unwrap();
    std::fs::remove_file(fixture.workspace.join("linked.txt")).unwrap();
    std::fs::hard_link(&external, fixture.workspace.join("linked.txt")).unwrap();
    std::fs::File::create(fixture.workspace.join("huge.txt"))
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    fixture.write_workspace_file("file.bin", "never-read-marker\0");
    fixture.write_workspace_file("file.pdf", "%PDF-1.7\nnever-read-marker");
    for path in files {
        let query = format!("@{path}#1");
        select(&mut host, &query).await;
        // Swap after name selection, so the read-side check must reject
        // the new target independently of the completion guard.
        if path == "changed.txt" {
            std::fs::remove_file(fixture.workspace.join("changed.txt")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&external, fixture.workspace.join("changed.txt")).unwrap();
        } else if path == "folder/real.txt" {
            std::fs::rename(
                fixture.workspace.join("folder"),
                fixture.workspace.join("other"),
            )
            .unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("other", fixture.workspace.join("folder")).unwrap();
        }
        confirm(&mut host).await;
        finish(&mut host).await;
        assert!(matches!(review(&host).phase, Phase::Failed(_)), "{path}");
        let screen = display(&mut host, 100, 24);
        assert!(!screen.contains("never-read-marker") && !screen.contains("outside.txt"));
        assert_eq!(host.state.composer.text(), query);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[test]
fn completion_paths_remain_literal_and_ranges_require_idle_chat_drafts() {
    let mut state = AppState::new("/workspace").with_workspace_files(vec![
        "src/demo.rs".into(),
        "src/demo.rs#2".into(),
        "alt/src/demo.rs".into(),
    ]);
    state.session_id = Some(Uuid::new_v4());
    for name in ["src/demo.rs", "src/demo.rs#2"] {
        state.composer.set_text(&format!("inspect @{name}"));
        state.refresh_completion_overlay();
        assert!(press_key(&mut state, KeyCode::Tab).is_empty());
        assert_eq!(state.composer.text(), format!("inspect {name} "));
        assert!(state.overlay.is_none());
    }
    for text in [
        "/fast @src/demo.rs#1",
        "!echo @src/demo.rs#1",
        "@src/demo.rs#4-1",
        "@src/demo.rs#0",
    ] {
        state.composer.set_text(text);
        state.refresh_completion_overlay();
        assert!(press_key(&mut state, KeyCode::Enter).is_empty());
        assert!(matches!(state.overlay, Overlay::Files { .. }));
        assert_eq!(state.composer.text(), text);
    }
    state.composer.set_text("@src/demo.rs#1");
    state.refresh_completion_overlay();
    state.busy = true;
    assert!(press_key(&mut state, KeyCode::Tab).is_empty());
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    state.busy = false;
    state.worker_parent = Some(Uuid::new_v4());
    assert!(press_key(&mut state, KeyCode::Tab).is_empty());
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    state.worker_parent = None;
    #[cfg(windows)]
    {
        state.composer.set_text(r"@src\demo.rs#1");
        state.refresh_completion_overlay();
    }
    assert!(press_key(&mut state, KeyCode::Tab).is_empty());
    let Overlay::Excerpt(review) = &state.overlay else {
        panic!("expected exact file")
    };
    assert_eq!(review.ticket.label(), "src/demo.rs#1");
}

#[test]
fn accepting_a_file_never_dispatches_a_command_until_a_separate_enter() {
    let mut state = AppState::new("/workspace").with_workspace_files(vec!["src/demo.rs".into()]);
    state.session_id = Some(Uuid::new_v4());
    for command in ["/fast", "/cd", "/open"] {
        for query in ["src/demo.rs#2", "missing.txt#1", "missing.txt"] {
            let draft = format!("{command} @{query}");
            state.composer.set_text(&draft);
            state.refresh_completion_overlay();
            assert!(matches!(state.overlay, Overlay::Files { .. }));
            assert!(press_key(&mut state, KeyCode::Enter).is_empty());
            assert_eq!(state.composer.text(), draft);
            assert!(matches!(state.overlay, Overlay::Files { .. }));
        }
        state.composer.set_text(&format!("{command} @src/demo"));
        state.refresh_completion_overlay();
        assert!(press_key(&mut state, KeyCode::Enter).is_empty());
        assert_eq!(state.composer.text(), format!("{command} src/demo.rs "));
        assert!(state.overlay.is_none());
    }
    state.composer.set_text("/cd @src/demo");
    state.refresh_completion_overlay();
    assert!(press_key(&mut state, KeyCode::Enter).is_empty());
    assert!(matches!(press_key(&mut state,KeyCode::Enter).as_slice(),
        [Effect::ChangeDirectory{path:Some(path),..}] if path == "src/demo.rs"));
}
