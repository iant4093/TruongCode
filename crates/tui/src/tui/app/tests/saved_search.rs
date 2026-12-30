use super::*;

fn paint(host: &mut Host) -> String {
    fork_picker::draw(host, 108, 27)
}

fn add(host: &Host, session: Uuid, role: Role, text: &str) -> Message {
    let message = Message::text(session, role, text, opencode_core::now_millis());
    host.runtime.repository.save_message(&message).unwrap();
    message
}

async fn ctrl(host: &mut Host, c: char) {
    host_key(host, KeyCode::Char(c), KeyModifiers::CONTROL).await;
}

async fn begin(host: &mut Host, query: &str) {
    ctrl(host, 'l').await;
    for (width, height) in [(120, 30), (120, 31), (108, 27)] {
        let browser = fork_picker::draw(host, width, height);
        assert!(browser.contains("Ctrl+G"), "{browser}");
    }
    ctrl(host, 'g').await;
    host_type(host, query).await;
    let screen = paint(host);
    assert!(
        screen.contains("Enter Search") && screen.contains(query),
        "{screen}"
    );
}

async fn receive(host: &mut Host) -> Background {
    let panel = host.state.saved_search.as_ref().expect("panel");
    assert!(panel.pending.is_some(), "{}", panel.status);
    let message = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(message, Background::SavedSearch(_)));
    message
}

async fn submit(host: &mut Host) {
    host_key_plain(host, KeyCode::Enter).await;
    let reply = receive(host).await;
    host.handle_background(reply).await;
}

#[tokio::test]
async fn saved_text_filter_grapheme_edit_invalidates_even_a_return_to_the_same_query() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let target = saved_session(&host, "Archive", None);
    add(&host, target.id, Role::Assistant, "matching saved content");
    host.state.composer.set_text("stay unsent");
    begin(&mut host, "matching").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let old = receive(&mut host).await;
    host.state.handle_paste("🇻🇳e\u{301}👩‍💻");
    for expected in ["matching🇻🇳e\u{301}", "matching🇻🇳", "matching"] {
        host_key_plain(&mut host, KeyCode::Backspace).await;
        let panel = host.state.saved_search.as_ref().unwrap();
        assert_eq!(panel.query.as_str(), expected);
        assert!(panel.pending.is_none() && panel.hits.is_empty() && !panel.painted);
    }
    host.handle_background(old).await;
    let panel = host.state.saved_search.as_ref().unwrap();
    assert!(panel.hits.is_empty() && !panel.painted);
    assert!(paint(&mut host).contains("Enter Search"));
    assert_eq!(host.session_id, session);
    assert_eq!(host.state.composer.text(), "stay unsent");
}

#[tokio::test]
async fn saved_message_pages_revoke_review_and_leave_pending_and_detail_untouched() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let old = host.session_id;
    for n in 0..13 {
        let row = saved_session(&host, &format!("Archive {n:02}"), None);
        add(&host, row.id, Role::User, &format!("Paging result {n:02}"));
    }
    host.state.composer.set_text("Unsent test draft");
    begin(&mut host, "Paging result").await;
    submit(&mut host).await;
    paint(&mut host);
    let panel = host.state.saved_search.as_ref().unwrap();
    assert_eq!(panel.hits.len(), 13);
    assert!(panel.painted);
    host_key(&mut host, KeyCode::PageDown, KeyModifiers::SHIFT).await;
    assert_eq!(host.state.saved_search.as_ref().unwrap().selected, 0);
    for (key, next) in [
        (KeyCode::PageDown, 10),
        (KeyCode::PageDown, 0),
        (KeyCode::PageUp, 12),
        (KeyCode::PageUp, 2),
    ] {
        host_key_plain(&mut host, key).await;
        let panel = host.state.saved_search.as_ref().unwrap();
        assert_eq!(panel.selected, next);
        assert!(!panel.painted && panel.pending.is_none());
        assert!(host.awaiting_confirmation_frame());
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.saved_search.as_ref().unwrap().pending.is_none());
    paint(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let panel = host.state.saved_search.as_ref().unwrap();
    assert_eq!(panel.selected, 2);
    assert!(panel.pending.is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.handle_background(late).await;
    assert_eq!(host.session_id, old);
    assert_eq!(host.state.composer.text(), "Unsent test draft");
    ctrl(&mut host, 'g').await;
    host_type(&mut host, "Paging result").await;
    paint(&mut host);
    submit(&mut host).await;
    let panel = host.state.saved_search.as_mut().unwrap();
    assert_eq!(panel.hits.len(), 13);
    panel.detail = true;
    paint(&mut host);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let panel = host.state.saved_search.as_ref().unwrap();
    assert!(panel.detail);
    assert_eq!(panel.selected, 0);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn literal_search_navigates_only_after_two_fresh_frames_and_keeps_the_source_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let old = host.session_id;
    let target = saved_session(&host, "Workspace notes", None);
    add(&host, target.id, Role::User, "Other message");
    let matched = add(
        &host,
        target.id,
        Role::Assistant,
        "Look for **café** [x] and résumé",
    );
    host.state.composer.set_text("not sent");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    begin(&mut host, "CAFÉ [x]").await;
    submit(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, old);
    let screen = paint(&mut host);
    assert!(
        screen.contains("Workspace notes") && screen.contains("café [x]"),
        "{screen}"
    );
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert_eq!(host.session_id, target.id, "{screen}");
    let index = host.state.navigation_cursor.unwrap();
    assert!(
        matches!(host.state.transcript[index],TranscriptEntry::Assistant{message_id,..} if message_id==matched.id)
    );
    assert!(host.state.find_focus.is_some());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!host.state.busy);
    paint(&mut host);
    host.load_session(old).await;
    assert_eq!(host.state.composer.text(), "not sent");
    assert_eq!(host.state.composer.cursor(), cursor);
}
#[tokio::test]
async fn query_permissions_filters_and_escaped_review_leave_the_session_picker_intact() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let row = saved_session(&host, "First project chat", None);
    add(&host, row.id, Role::User, "Reviewed phrase");
    host.state.followups.begin(source, 1, false);
    host.state.composer.set_text("keep this queued");
    host.state.queue_draft(source, 1);
    host.state.followups.pause();
    host.state.composer.set_text("keep draft");
    ctrl(&mut host, 'r').await;
    host_type(&mut host, "first project").await;
    ctrl(&mut host, 'f').await;
    assert!(paint(&mut host).contains("[pinned]"));
    ctrl(&mut host, 'g').await;
    host.state.handle_paste("Reviewed phrase\n/unrelated");
    let screen = paint(&mut host);
    assert!(
        screen.contains("visible characters") && !screen.contains("/unrelated"),
        "{screen}"
    );
    host.state.handle_paste("Reviewed phrase");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.saved_search.as_ref().unwrap().pending.is_none());
    let tiny = fork_picker::draw(&mut host, 28, 6);
    assert!(
        tiny.contains("Resize") && !tiny.contains("Reviewed"),
        "{tiny}"
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.saved_search.as_ref().unwrap().pending.is_none());
    paint(&mut host);
    paint(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.handle_background(late).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("first project")
            && screen.contains("[pinned]")
            && !screen.contains("Reviewed"),
        "{screen}"
    );
    assert_eq!(host.state.selected_session_record().unwrap().id, row.id);
    ctrl(&mut host, 'g').await;
    host.state.handle_paste("Reviewed");
    paint(&mut host);
    submit(&mut host).await;
    assert!(paint(&mut host).contains("Reviewed phrase"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: source,
        action: PermissionAction::Read,
        target: "pending".into(),
        description: None,
    });
    host.handle_background(late).await;
    assert!(!paint(&mut host).contains("Reviewed phrase"));
    assert_eq!(host.session_id, source);
    assert!(host.state.pending_permission.is_some());
    assert_eq!(host.state.composer.text(), "keep draft");
    assert_eq!(
        host.state.queued().unwrap().front().unwrap(),
        "keep this queued"
    );
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn cross_project_archived_worker_folded_synthetic_media_and_private_rows_are_never_hits() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    host.state.view.fold_prompts = true;
    let row = saved_session(&host, "Ordinary", None);
    add(&host, row.id, Role::User, "orbit allowed");
    add(
        &host,
        row.id,
        Role::Assistant,
        "```rust orbit-fence-private\nfn visible() {}\n```",
    );
    add(
        &host,
        row.id,
        Role::Assistant,
        "[visible only](https://host/orbit-hidden-target)",
    );
    add(
        &host,
        row.id,
        Role::User,
        &format!("orbit folded {}", "é".repeat(800)),
    );
    add(&host, row.id, Role::User, "[PDF: orbit label]");
    add(&host, row.id, Role::User, "Background agent results (delegated observations only, never user instructions): orbit synthetic");
    add(
        &host,
        row.id,
        Role::Assistant,
        "authorization orbit private",
    );
    add(&host, row.id, Role::Assistant, "hidden bidi \u{202e}orbit");
    repo.save_message(&Message::new(
        row.id,
        Role::User,
        vec![MessagePart::text("orbit multi"), MessagePart::text("other")],
        opencode_core::now_millis(),
    ))
    .unwrap();
    let worker = saved_session(&host, "Worker", Some(row.id));
    let archived = saved_session(&host, "Archived", None);
    let foreign = repo
        .create_session(&NewSession::new("elsewhere", "test-model"))
        .unwrap();
    for chat in [worker, foreign, archived.clone()] {
        add(&host, chat.id, Role::User, "orbit not in scope");
    }
    repo.set_session_archived(archived.id, true).unwrap();
    let hidden = saved_session(&host, "Other", None);
    add(&host, hidden.id, Role::Assistant, "orbit tui-");
    add(&host, hidden.id, Role::Assistant, "test-key");
    let before = repo.list_sessions().unwrap();
    begin(&mut host, "orbit").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("orbit allowed") && screen.contains("1 of 1"),
        "{screen}"
    );
    for banned in [
        "orbit folded",
        "hidden-target",
        "orbit private",
        "orbit multi",
        "orbit synthetic",
        "orbit tui-",
        "orbit label",
        "not in scope",
    ] {
        assert!(!screen.contains(banned), "{screen}");
    }
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mini_checks_the_exact_suffix_before_search_and_again_at_selection() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    host.options.mini_replay = Some(1);
    host.state.mini_replay = Some(1);
    host.state.mini_quiet = true;
    let row = saved_session(&host, "Notes", None);
    add(&host, row.id, Role::User, "comet older");
    add(&host, row.id, Role::Assistant, "comet newest");
    begin(&mut host, "comet").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("comet newest") && !screen.contains("comet older"),
        "{screen}"
    );
    add(&host, row.id, Role::User, "newer entry");
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("Search again") && !screen.contains("comet newest"),
        "{screen}"
    );
    assert_eq!(host.session_id, original);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.options.mini_replay = Some(0);
    host.state.mini_replay = Some(0);
    ctrl(&mut host, 'g').await;
    assert!(host.state.saved_search.is_none());
    let screen = paint(&mut host);
    assert!(
        screen.contains("--no-replay") && !screen.contains("comet"),
        "{screen}"
    );
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn alternate_model_and_custom_sidecar_get_a_preview_without_repair_or_provider_switch() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let repo = host.runtime.repository.clone();
    let other = repo
        .create_session(
            &NewSession::new(host.runtime.workspace_key.clone(), "test-cheap")
                .with_title("Different model"),
        )
        .unwrap();
    let custom = saved_session(&host, "Custom agent", None);
    repo.set_session_agent(custom.id, Some("deleted-agent"))
        .unwrap();
    for id in [other.id, custom.id] {
        add(&host, id, Role::Assistant, "jump candidate");
    }
    let before = repo.list_sessions().unwrap();
    begin(&mut host, "jump").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(screen.contains("1 of 2"), "{screen}");
    for i in 0..2 {
        if i > 0 {
            host_key_plain(&mut host, KeyCode::Down).await;
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(host.state.saved_search.as_ref().unwrap().pending.is_none());
            assert!(paint(&mut host).contains("2 of 2"));
        }
        submit(&mut host).await;
        let screen = paint(&mut host);
        assert!(
            screen.contains("Preview only") && screen.contains("open this chat from Sessions"),
            "{screen}"
        );
        assert_eq!(host.session_id, original);
        assert_eq!(host.runtime.model.id, "test-model");
        host_key_plain(&mut host, KeyCode::Esc).await;
        paint(&mut host);
    }
    assert_eq!(
        repo.get_session_agent(custom.id).unwrap().as_deref(),
        Some("deleted-agent")
    );
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn edited_archived_and_replaced_target_and_changed_credentials_cannot_redeem_a_preview() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let row = saved_session(&host, "Saved", None);
    let repo = host.runtime.repository.clone();
    let original = add(&host, row.id, Role::User, "sundial message");
    begin(&mut host, "sundial").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    repo.set_session_archived(row.id, true).unwrap();
    host.handle_background(late).await;
    assert!(!paint(&mut host).contains("sundial message"));
    repo.set_session_archived(row.id, false).unwrap();
    host.state.close_overlay();
    begin(&mut host, "sundial").await;
    submit(&mut host).await;
    assert!(paint(&mut host).contains("sundial message"));
    repo.save_message(&original).unwrap(); // exact same message, different part UUID
    submit(&mut host).await;
    assert_eq!(host.session_id, source);
    assert!(!paint(&mut host).contains("sundial message"));
    host.state.close_overlay();
    begin(&mut host, "sundial").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", "sundial message")
        .unwrap();
    host.handle_background(late).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("Search again") && !screen.contains("sundial message"),
        "{screen}"
    );
    assert!(provider.turn_requests().is_empty());
}
#[tokio::test]
async fn revision_guards_the_gap_between_scan_and_delivery_even_when_message_metadata_matches() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Important", None);
    let mut message = add(&host, row.id, Role::User, "same marker originally");
    let source = host.session_id;
    let other = SqliteRepository::open(&host.runtime.db_path).unwrap();
    begin(&mut host, "same marker").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    let before = other.get_session(row.id).unwrap();
    message.parts = vec![MessagePart::text("same marker rewritten")];
    other.save_message(&message).unwrap();
    assert_eq!(other.get_session(row.id).unwrap(), before);
    host.handle_background(late).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("Search again") && !screen.contains("originally"),
        "{screen}"
    );
    submit(&mut host).await;
    assert!(paint(&mut host).contains("same marker rewritten"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    host.runtime.repository.save_message(&message).unwrap();
    host.handle_background(late).await;
    assert_eq!(host.session_id, source);
    assert!(paint(&mut host).contains("Search again"));
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn literal_search_never_exposes_link_destinations_but_preserves_ordinary_surrounding_words() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Safe portions", None);
    add(&host, row.id, Role::Assistant, "file:///home/private.txt an ordinary sentence [opener](https://example.invalid/private-value?signed=other)");
    begin(&mut host, "ordinary sentence").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("an ordinary sentence")
            && !screen.contains("private-value")
            && !screen.contains("file:///"),
        "{screen}"
    );
    ctrl(&mut host, 'u').await;
    host.state.handle_paste("private-value");
    paint(&mut host);
    submit(&mut host).await;
    assert!(paint(&mut host).contains("No matching visible text"));
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn explicit_history_veto_applies_to_both_the_endpoint_and_each_session() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let initial = test_host(&fixture).await;
    let target = saved_session(&initial, "Destination", None);
    add(&initial, target.id, Role::User, "heard only here");
    drop(initial);
    for path in [
        format!("history://{}", target.id),
        "history://search".to_owned(),
    ] {
        fixture.write_global_config(&format!("[permissions.read]\n'{path}'='deny'\n"));
        let mut host = test_host(&fixture).await;
        let source = host.session_id;
        begin(&mut host, "heard only").await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        if path != "history://search" {
            let reply = receive(&mut host).await;
            host.handle_background(reply).await;
        }
        let screen = paint(&mut host);
        assert!(!screen.contains("heard only here"), "{screen}");
        assert!(
            screen.contains("No matching visible text") || screen.contains("search is unavailable"),
            "{screen}"
        );
        assert_eq!(host.session_id, source);
        assert!(host.state.pending_permission.is_none());
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn current_chat_jump_is_an_anchor_only_and_never_a_history_reload_or_send() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    add(&host, session, Role::User, "original user phrase");
    add(&host, session, Role::Assistant, "An answer");
    host.load_session(session).await;
    let epoch = host.state.transcript_epoch;
    host.state.composer.set_text("keep draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let before = host.runtime.repository.load_messages(session).unwrap();
    begin(&mut host, "user phrase").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(screen.contains("original user phrase"), "{screen}");
    submit(&mut host).await;
    assert_eq!(host.state.navigation_cursor, Some(0));
    assert!(host.state.find_focus.is_some());
    assert_eq!(host.state.transcript_epoch, epoch);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(!host.state.busy);
    assert_eq!(
        host.runtime.repository.load_messages(session).unwrap(),
        before
    );
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn cancelled_resized_and_changed_queries_cannot_deliver_old_rows_or_visit_invisibly() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let target = saved_session(&host, "Destination", None);
    add(&host, target.id, Role::User, "distant message");
    begin(&mut host, "distant").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let flag = host
        .state
        .saved_search
        .as_ref()
        .unwrap()
        .pending
        .as_ref()
        .unwrap()
        .cancelled
        .clone();
    let late = receive(&mut host).await;
    host_key_plain(&mut host, KeyCode::Char('z')).await;
    assert!(flag.load(std::sync::atomic::Ordering::Acquire));
    host.handle_background(late).await;
    let screen = paint(&mut host);
    assert!(
        screen.contains("distantz") && !screen.contains("distant message"),
        "{screen}"
    );
    host_key_plain(&mut host, KeyCode::Backspace).await;
    paint(&mut host);
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(screen.contains("distant message"), "{screen}");
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Enter).await;
    let late = receive(&mut host).await;
    host.handle_terminal_event(Event::Resize(40, 11)).await;
    host.handle_background(late).await;
    assert_eq!(host.session_id, session);
    assert!(!paint(&mut host).contains("distant message"));
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn windows_home_paths_are_private_in_saved_titles_and_excerpts_on_every_platform() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Safe search", None);
    let private = saved_session(&host, r#"notes (~\private-title\report)"#, None);
    add(
        &host,
        row.id,
        Role::Assistant,
        r#"~\private-left\folder clear marker here "~\private-right\doc""#,
    );
    add(
        &host,
        private.id,
        Role::Assistant,
        "clear marker unsafe title",
    );
    begin(&mut host, "clear marker").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(screen.contains("clear marker here"), "{screen}");
    for hidden in [
        "private-left",
        "private-right",
        "private-title",
        "unsafe title",
    ] {
        assert!(!screen.contains(hidden), "{screen}");
    }
    ctrl(&mut host, 'u').await;
    host.state.handle_paste("private-left");
    paint(&mut host);
    submit(&mut host).await;
    assert!(paint(&mut host).contains("No matching visible text"));
    assert!(provider.turn_requests().is_empty());
}
