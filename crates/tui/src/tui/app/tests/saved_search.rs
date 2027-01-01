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

#[tokio::test]
async fn saved_search_limit_counts_active_roots_before_visibility_filters() {
    let provider = MockAnthropic::start().await;
    for (count, hidden) in [(499, false), (500, false), (501, false), (501, true)] {
        let fixture = TuiFixture::new(&provider.base_url);
        let seed = test_host(&fixture).await;
        let repo = seed.runtime.repository.clone();
        let oldest = seed.session_id;
        add(&seed, oldest, Role::Assistant, "boundary oldest");
        let edge = saved_session(&seed, "Edge", None);
        add(&seed, edge.id, Role::Assistant, "boundary visible");

        let peer = if hidden {
            let private = saved_session(&seed, "Path /private/example", None);
            let denied = saved_session(&seed, "Denied", None);
            let peer = test_host(&fixture).await;
            for id in [private.id, denied.id, peer.session_id] {
                add(&seed, id, Role::Assistant, "excluded answer");
            }
            fixture.write_global_config(&format!(
                "[permissions.read]\n'history://{}'='deny'\n",
                denied.id
            ));
            Some(peer)
        } else {
            None
        };
        let mut host = test_host(&fixture).await;
        if let Some(peer) = peer {
            host.live_tabs.insert(peer.session_id, Box::new(peer));
        }
        for _ in repo.list_sessions().unwrap().len()..count {
            saved_session(&host, "Unrelated", None);
        }
        let worker = saved_session(&host, "Worker", Some(edge.id));
        let other = repo
            .create_session(&NewSession::new("elsewhere", "test-model"))
            .unwrap();
        for id in [worker.id, other.id] {
            add(&host, id, Role::User, "excluded answer");
        }
        for _ in 0..201 {
            let archive = saved_session(&host, "Archived", None);
            repo.set_session_archived(archive.id, true).unwrap();
        }
        // Ties make rowid the only ordering key, including the archive-only prefix.
        rusqlite::Connection::open(&host.runtime.db_path)
            .unwrap()
            .execute(
                "UPDATE sessions SET updated_at=?1",
                [opencode_core::now_millis()],
            )
            .unwrap();
        let before = repo.list_sessions().unwrap();
        begin(&mut host, "boundary").await;
        submit(&mut host).await;
        let screen = paint(&mut host);
        let ids: Vec<_> = host
            .state
            .saved_search
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .map(|hit| hit.owner.id)
            .collect();
        if count > 500 {
            assert_eq!(ids, [edge.id]);
            assert!(screen.contains("1 of 1 · recent matches"), "{screen}");
        } else {
            assert_eq!(ids, [edge.id, oldest]);
            assert!(
                screen.contains("1 of 2") && !screen.contains("recent matches"),
                "{screen}"
            );
        }

        ctrl(&mut host, 'u').await;
        host.state.handle_paste("excluded");
        paint(&mut host);
        submit(&mut host).await;
        let screen = paint(&mut host);
        let expected = if count > 500 {
            "No matches within the search limit."
        } else {
            "No matching visible text in this project."
        };
        assert!(
            screen.contains(expected) && !screen.contains("excluded answer"),
            "{screen}"
        );
        assert_eq!(repo.list_sessions().unwrap(), before);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_search_limit_marks_hits_trimmed_in_the_final_chat() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    // Five hits per chat stays below the per-chat cap. Only the final
    // chat overflows the combined 48-hit result window.
    for index in 0..10 {
        let id = if index == 0 {
            seed.session_id
        } else {
            saved_session(&seed, "More", None).id
        };
        for n in 0..5 {
            add(
                &seed,
                id,
                Role::Assistant,
                &format!("harbor {index} line {n}"),
            );
        }
    }
    let mut host = test_host(&fixture).await;
    begin(&mut host, "harbor").await;
    submit(&mut host).await;
    let screen = paint(&mut host);
    assert!(screen.contains("1 of 48 · recent matches"), "{screen}");
}

async fn change_saved_page(host: &mut Host, key: char) -> String {
    ctrl(host, key).await;
    let reply = receive(host).await;
    let pending = paint(host);
    assert!(pending.contains("Searching saved text") && !pending.contains("Ctrl+O Older"));
    host_key_plain(host, KeyCode::Enter).await;
    ctrl(host, 'o').await;
    host.handle_background(reply).await;
    // No queued key may open a chat or chain another page before the new frame.
    host_key_plain(host, KeyCode::Enter).await;
    ctrl(host, 'n').await;
    let panel = host.state.saved_search.as_ref().unwrap();
    assert!(!panel.painted && panel.pending.is_none());
    paint(host)
}

#[tokio::test]
async fn saved_search_windows_walk_ties_both_ways_without_reading_excluded_messages() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let seed = test_host(&fixture).await;
    let oldest = seed.session_id;
    let target = add(&seed, oldest, Role::Assistant, "quartz solstice oldest");
    let mut hidden = Vec::new();
    for rank in (2..=1002).rev() {
        let title = if rank == 1002 {
            "Path /private/project"
        } else {
            "Notes"
        };
        let row = saved_session(&seed, title, None);
        match rank {
            500 | 501 | 1000 => {
                add(
                    &seed,
                    row.id,
                    Role::Assistant,
                    &format!("quartz rank {rank}"),
                );
            }
            1001 | 1002 => {
                if rank == 1001 {
                    fixture.write_global_config(&format!(
                        "[permissions.read]\n'history://{}'='deny'\n",
                        row.id
                    ));
                }
                hidden.push(row.id);
            }
            _ => {}
        }
    }
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let repo = host.runtime.repository.clone();
    hidden.push(saved_session(&host, "Worker", Some(oldest)).id);
    let archived = saved_session(&host, "Archived", None);
    repo.set_session_archived(archived.id, true).unwrap();
    hidden.push(archived.id);
    let sql = rusqlite::Connection::open(&host.runtime.db_path).unwrap();
    for id in hidden {
        let msg = add(&host, id, Role::Assistant, "quartz hidden");
        // The text reader must skip these chats completely. Reading even
        // one of these synthetic timestamps would cause a conversion error.
        assert_eq!(
            sql.execute(
                "UPDATE messages SET created_at='unreadable' WHERE id=?1",
                [msg.id.to_string()]
            )
            .unwrap(),
            1
        );
    }
    sql.execute(
        "UPDATE sessions SET updated_at=?1",
        [opencode_core::now_millis()],
    )
    .unwrap();
    drop(sql);
    let before = repo.list_sessions().unwrap();
    host.state.composer.set_text("preserve unsent work");
    begin(&mut host, "quartz").await;
    ctrl(&mut host, 'o').await;
    assert!(host.state.saved_search.as_ref().unwrap().pending.is_none());
    submit(&mut host).await;
    ctrl(&mut host, 'o').await;
    let first = paint(&mut host);
    assert!(
        first.contains("quartz rank 500")
            && first.contains("Ctrl+O Older")
            && !first.contains("Ctrl+N Newer")
            && !first.contains("quartz rank 501"),
        "{first}"
    );
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('o'), KeyModifiers::CONTROL, kind);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
    }
    ctrl(&mut host, 'n').await;
    let middle = change_saved_page(&mut host, 'o').await;
    assert!(
        middle.contains("Ctrl+O Older · Ctrl+N Newer")
            && middle.contains("quartz rank 501")
            && middle.contains("quartz rank 1000")
            && !middle.contains("rank 500")
            && !middle.contains("solstice"),
        "{middle}"
    );
    assert!(change_saved_page(&mut host, 'n')
        .await
        .contains("quartz rank 500"));
    ctrl(&mut host, 'u').await;
    host.state.handle_paste("solstice");
    paint(&mut host);
    submit(&mut host).await;
    let first = paint(&mut host);
    assert!(
        first.contains("No matches within the search limit.") && first.contains("Ctrl+O Older")
    );
    let empty = change_saved_page(&mut host, 'o').await;
    assert!(
        empty.contains("No matches within the search limit.")
            && empty.contains("Ctrl+O Older · Ctrl+N Newer")
    );
    let last = change_saved_page(&mut host, 'o').await;
    assert!(
        last.contains("quartz solstice oldest")
            && last.contains("Ctrl+N Newer")
            && !last.contains("Ctrl+O Older"),
        "{last}"
    );
    ctrl(&mut host, 'o').await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "preserve unsent work");
    submit(&mut host).await;
    assert_eq!(host.session_id, oldest);
    let index = host.state.navigation_cursor.unwrap();
    assert!(
        matches!(host.state.transcript[index], TranscriptEntry::Assistant { message_id, .. }
        if message_id == target.id)
    );
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_search_windows_reject_stale_boundaries_owners_and_access_before_scanning() {
    use opencode_core::permission::{
        PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
    };
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    let target = seed.session_id;
    let msg = add(&seed, target, Role::Assistant, "horizon older");
    for _ in 0..499 {
        saved_session(&seed, "Path /private/skip", None);
    }
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let repo = host.runtime.repository.clone();
    let path = host.runtime.db_path.clone();
    for case in [
        "boundary",
        "query",
        "width",
        "connection",
        "profile",
        "credentials",
        "revision",
        "policy",
    ] {
        begin(&mut host, "horizon").await;
        submit(&mut host).await;
        assert!(paint(&mut host).contains("Ctrl+O Older"));
        let width = host.state.transcript_width;
        match case {
            "boundary" => {
                let Overlay::Sessions { sessions, .. } = &mut host.state.overlay else {
                    panic!()
                };
                let edge = sessions.last_mut().unwrap();
                assert_eq!(edge.id, target);
                edge.title.push('!');
            }
            "query" => host.state.saved_search.as_mut().unwrap().query.push('x'),
            "width" => host.state.transcript_width += 1,
            "connection" => host.runtime.repository = SqliteRepository::open(&path).unwrap(),
            "profile" => host.runtime.db_path = path.with_file_name("other.db"),
            "credentials" => fixture
                .paths
                .auth_store()
                .save_api_key("anthropic", "rotated-test-key")
                .unwrap(),
            "revision" => {
                repo.save_message(&msg).unwrap();
            }
            "policy" => host
                .runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Read,
                    pattern: format!("history://{target}"),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Global,
                })
                .unwrap(),
            _ => unreachable!(),
        }
        ctrl(&mut host, 'o').await;
        let panel = host.state.saved_search.as_ref().unwrap();
        assert!(
            panel.pending.is_none() && panel.page.is_none() && panel.hits.is_empty(),
            "{case}"
        );
        assert!(
            panel.status.contains("Search again"),
            "{case} {}",
            panel.status
        );
        host.state.transcript_width = width;
        host.runtime.repository = repo.clone();
        host.runtime.db_path = path.clone();
        assert!(!path.with_file_name("other.db").exists());
        host.state.close_overlay();
        assert_eq!(host.session_id, source);
    }
}

#[tokio::test]
async fn saved_search_windows_refresh_without_auto_search_and_discard_late_pages() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    let target = seed.session_id;
    let msg = add(&seed, target, Role::Assistant, "frost window");
    for _ in 0..499 {
        saved_session(&seed, "Path /private/skip", None);
    }
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    begin(&mut host, "absent").await;
    submit(&mut host).await;
    assert!(paint(&mut host).contains("Page 1"));
    let last = change_saved_page(&mut host, 'o').await;
    assert!(
        last.contains("No matches in these older chats.")
            && last.contains("Page 2")
            && last.contains("Ctrl+N Newer")
            && !last.contains("Ctrl+O Older"),
        "{last}"
    );
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 1"));

    ctrl(&mut host, 'u').await;
    host.state.handle_paste("frost");
    paint(&mut host);
    submit(&mut host).await;
    assert!(paint(&mut host).contains("Page 1"));
    assert!(change_saved_page(&mut host, 'o')
        .await
        .contains("frost window"));
    // Even a rewrite with the same text invalidates a settled visit.
    host.runtime.repository.save_message(&msg).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, original);
    assert!(paint(&mut host).contains("Search again"));
    let panel = host.state.saved_search.as_ref().unwrap();
    assert!(panel.hits.is_empty() && panel.page.is_none() && panel.pending.is_none());
    host_key_plain(&mut host, KeyCode::F(5)).await;

    for case in ["edit", "resize", "write", "archive"] {
        paint(&mut host);
        submit(&mut host).await;
        assert!(paint(&mut host).contains("Ctrl+O Older"));
        ctrl(&mut host, 'o').await;
        let reply = receive(&mut host).await;
        match case {
            "edit" => {
                host_key_plain(&mut host, KeyCode::Char('x')).await;
                host_key_plain(&mut host, KeyCode::Backspace).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(80, 20)).await;
            }
            "write" => {
                host.runtime.repository.save_message(&msg).unwrap();
            }
            "archive" => host
                .runtime
                .repository
                .set_session_archived(target, true)
                .unwrap(),
            _ => unreachable!(),
        }
        host.handle_background(reply).await;
        let frame = paint(&mut host);
        assert!(
            !frame.contains("frost window") && !frame.contains("Ctrl+O Older"),
            "{case}: {frame}"
        );
        assert_eq!(host.session_id, original);
        host_key_plain(&mut host, KeyCode::F(5)).await;
        let frame = paint(&mut host);
        assert!(
            frame.contains("frost") && frame.contains("Enter Search"),
            "{frame}"
        );
        let panel = host.state.saved_search.as_ref().unwrap();
        assert!(panel.hits.is_empty() && panel.page.is_none() && panel.pending.is_none());
    }
    submit(&mut host).await;
    let frame = paint(&mut host);
    assert!(
        frame.contains("No matching visible text in this project.")
            && !frame.contains("Ctrl+O Older")
    );
}

fn saved_result_ids(host: &Host) -> Vec<Uuid> {
    host.state
        .saved_search
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .map(|hit| hit.message)
        .collect()
}

fn tie_saved_roots(host: &Host) {
    rusqlite::Connection::open(&host.runtime.db_path)
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at=?1",
            [opencode_core::now_millis()],
        )
        .unwrap();
}

#[tokio::test]
async fn saved_search_dense_split_preserves_the_six_hit_cap_and_rewinds_exactly() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    let mut all = Vec::new();
    for group in 0..10 {
        let session = if group == 0 {
            seed.session_id
        } else {
            saved_session(&seed, "Notes", None).id
        };
        let size = if group == 0 { 8 } else { 5 };
        for n in 0..size {
            all.push(
                add(
                    &seed,
                    session,
                    Role::Assistant,
                    &format!("ripple {group} line {n}"),
                )
                .id,
            );
        }
    }
    all.reverse();
    let mut host = test_host(&fixture).await;
    tie_saved_roots(&host);
    let original = host.session_id;
    host.state.composer.set_text("stay unsent");
    begin(&mut host, "ripple").await;
    submit(&mut host).await;
    assert!(paint(&mut host).contains("Ctrl+O Older"));
    // 45 hits from nine chats, then three from the oldest chat. Only
    // another three of its eight hits belong in the six-hit allowance.
    assert_eq!(saved_result_ids(&host), all[..48]);
    let last = change_saved_page(&mut host, 'o').await;
    assert!(
        last.contains("Page 2") && last.contains("Ctrl+N Newer") && !last.contains("Ctrl+O Older"),
        "{last}"
    );
    assert_eq!(saved_result_ids(&host), all[48..51]);
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 1"));
    assert_eq!(saved_result_ids(&host), all[..48]);
    assert!(change_saved_page(&mut host, 'o').await.contains("Page 2"));
    assert_eq!(saved_result_ids(&host), all[48..51]);
    assert_eq!(host.session_id, original);
    assert_eq!(host.state.composer.text(), "stay unsent");
    submit(&mut host).await;
    assert_eq!(host.session_id, seed.session_id);
    let index = host.state.navigation_cursor.unwrap();
    assert!(
        matches!(host.state.transcript[index], TranscriptEntry::Assistant { message_id, .. }
        if message_id == all[48])
    );
}

#[tokio::test]
async fn saved_search_dense_windows_include_unseen_slots_before_empty_and_later_roots() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let seed = test_host(&fixture).await;
    let oldest = add(&seed, seed.session_id, Role::Assistant, "cobalt last");
    let mut hidden = Vec::new();
    let mut expected = Vec::new();
    for rank in (2..=1000).rev() {
        let title = if rank < 11 || rank == 12 || rank == 500 {
            "Notes"
        } else {
            "Path /private/skip"
        };
        let row = saved_session(&seed, title, None);
        match rank {
            2..=9 | 12 | 500 => {
                let count = if rank <= 9 { 6 } else { 1 };
                for i in 0..count {
                    expected.push(
                        add(
                            &seed,
                            row.id,
                            Role::Assistant,
                            &format!("cobalt root {rank} line {i}"),
                        )
                        .id,
                    );
                }
            }
            10 | 11 => {
                if rank == 10 {
                    fixture.write_global_config(&format!(
                        "[permissions.read]\n'history://{}'='deny'\n",
                        row.id
                    ));
                }
                hidden.push(add(&seed, row.id, Role::Assistant, "cobalt hidden").id);
            }
            _ => {}
        }
    }
    expected.reverse();
    let mut host = test_host(&fixture).await;
    let sql = rusqlite::Connection::open(&host.runtime.db_path).unwrap();
    for id in hidden {
        assert_eq!(
            sql.execute(
                "UPDATE messages SET created_at='unreadable' WHERE id=?1",
                [id.to_string()]
            )
            .unwrap(),
            1
        );
    }
    drop(sql);
    tie_saved_roots(&host);
    let before = host.runtime.repository.list_sessions().unwrap();
    begin(&mut host, "cobalt").await;
    submit(&mut host).await;
    assert!(paint(&mut host).contains("1 of 48"));
    assert_eq!(saved_result_ids(&host), expected[..48]);
    assert!(change_saved_page(&mut host, 'o').await.contains("Page 2"));
    assert_eq!(saved_result_ids(&host), expected[48..]);
    let middle = change_saved_page(&mut host, 'o').await;
    assert!(
        middle.contains("Page 3") && middle.contains("No matches within the search limit."),
        "{middle}"
    );
    assert!(saved_result_ids(&host).is_empty());
    let end = change_saved_page(&mut host, 'o').await;
    assert!(
        end.contains("Page 4") && !end.contains("Ctrl+O Older"),
        "{end}"
    );
    assert_eq!(saved_result_ids(&host), [oldest.id]);
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 3"));
    assert!(saved_result_ids(&host).is_empty());
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 2"));
    assert_eq!(saved_result_ids(&host), expected[48..]);
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 1"));
    assert_eq!(saved_result_ids(&host), expected[..48]);
    assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_search_dense_continuations_reject_reordered_roots_edits_and_policy_changes() {
    use opencode_core::permission::{
        PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
    };
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    let split = saved_session(&seed, "Split", None);
    for group in 0..10 {
        let id = if group == 0 {
            split.id
        } else {
            saved_session(&seed, "Notes", None).id
        };
        for i in 0..5 {
            add(&seed, id, Role::Assistant, &format!("opal {group} row {i}"));
        }
    }
    let mut host = test_host(&fixture).await;
    tie_saved_roots(&host);
    let source = host.session_id;
    begin(&mut host, "opal").await;
    for case in ["reorder", "edit", "policy"] {
        paint(&mut host);
        submit(&mut host).await;
        assert!(paint(&mut host).contains("Ctrl+O Older"));
        match case {
            "reorder" => {
                let Overlay::Sessions { sessions, .. } = &mut host.state.overlay else {
                    panic!()
                };
                // Leave the first, last, and neighboring window edges intact.
                sessions.swap(4, 5);
                ctrl(&mut host, 'o').await;
            }
            "edit" => {
                ctrl(&mut host, 'o').await;
                assert!(saved_result_ids(&host).is_empty());
                let delayed = receive(&mut host).await;
                host_key_plain(&mut host, KeyCode::Char('x')).await;
                host_key_plain(&mut host, KeyCode::Backspace).await;
                host.handle_background(delayed).await;
            }
            "policy" => {
                host.runtime
                    .permission_engine
                    .add_rule(PermissionRule {
                        action: PermissionAction::Read,
                        pattern: format!("history://{}", split.id),
                        effect: PermissionEffect::Deny,
                        scope: PermissionScope::Global,
                    })
                    .unwrap();
                ctrl(&mut host, 'o').await;
            }
            _ => unreachable!(),
        }
        let panel = host.state.saved_search.as_ref().unwrap();
        assert!(
            panel.hits.is_empty() && panel.page.is_none() && panel.pending.is_none(),
            "{case}"
        );
        if case != "edit" {
            assert!(
                panel.status.contains("Search again"),
                "{case} {}",
                panel.status
            );
        }
        assert_eq!(host.session_id, source);
        let frame = paint(&mut host);
        assert!(
            frame.contains("opal")
                && !frame.contains("Ctrl+O Older")
                && !frame.contains("opal 0 row")
        );
        host_key_plain(&mut host, KeyCode::F(5)).await;
    }
    paint(&mut host);
    submit(&mut host).await;
    let frame = paint(&mut host);
    assert!(
        frame.contains("1 of 45") && !frame.contains("Ctrl+O Older"),
        "{frame}"
    );
}

#[tokio::test]
async fn saved_search_dense_message_budget_retries_partial_chats_but_advances_past_oversized_ones()
{
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let seed = test_host(&fixture).await;
    let last = add(&seed, seed.session_id, Role::Assistant, "nectar last");
    let oversized = saved_session(&seed, "Entire budget", None);
    let partial = saved_session(&seed, "Split budget", None);
    let wanted = add(&seed, partial.id, Role::Assistant, "nectar retry");
    let recent = saved_session(&seed, "Nearly full", None);
    let mut host = test_host(&fixture).await;
    // Even empty messages consume budget. The first page has room to
    // read the matching row but cannot prove the whole chat was checked.
    let sql = rusqlite::Connection::open(&host.runtime.db_path).unwrap();
    for (id, count, prefix) in [(recent.id, 19_999, 1), (oversized.id, 20_000, 2)] {
        let changed = sql
            .execute(
                "WITH RECURSIVE nums(n) AS (
             SELECT 0 UNION ALL SELECT n+1 FROM nums WHERE n+1 < ?2
             ) INSERT INTO messages (id, session_id, seq, role, created_at)
             SELECT printf('%08d-0000-4000-8000-%012d', ?3, n), ?1, n, 'assistant', n FROM nums",
                rusqlite::params![id.to_string(), i64::try_from(count).unwrap(), prefix],
            )
            .unwrap();
        assert_eq!(changed, count);
    }
    drop(sql);
    tie_saved_roots(&host);
    begin(&mut host, "nectar").await;
    submit(&mut host).await;
    let first = paint(&mut host);
    assert!(
        first.contains("Page 1")
            && first.contains("Ctrl+O Older")
            && saved_result_ids(&host).is_empty()
    );
    let second = change_saved_page(&mut host, 'o').await;
    assert!(second.contains("Page 2") && second.contains("Ctrl+O Older"));
    assert_eq!(saved_result_ids(&host), [wanted.id]);
    let third = change_saved_page(&mut host, 'o').await;
    assert!(
        third.contains("Page 3")
            && third.contains("Ctrl+O Older")
            && saved_result_ids(&host).is_empty()
    );
    let fourth = change_saved_page(&mut host, 'o').await;
    assert!(fourth.contains("Page 4") && !fourth.contains("Ctrl+O Older"));
    assert_eq!(saved_result_ids(&host), [last.id]);
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 3"));
    assert!(change_saved_page(&mut host, 'n').await.contains("Page 2"));
    assert_eq!(saved_result_ids(&host), [wanted.id]);
}
