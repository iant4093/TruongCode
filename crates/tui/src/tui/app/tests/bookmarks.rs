use super::*;

fn add(host: &Host, id: Uuid, role: Role, text: &str) -> Message {
    let message = Message::text(id, role, text, opencode_core::now_millis());
    host.runtime.repository.append_message(&message).unwrap();
    message
}

fn append(host: &Host, id: Uuid, count: usize) {
    for i in 0..count {
        add(host, id, Role::Assistant, &format!("newer row #{i}"));
    }
}

fn paint(host: &mut Host, width: u16) -> String {
    fork_picker::draw(host, width, 19)
}

async fn ctrl(host: &mut Host, key: KeyCode) {
    host_key(host, key, KeyModifiers::CONTROL).await;
}

async fn find(host: &mut Host, phrase: &str) {
    ctrl(host, KeyCode::Char('l')).await;
    paint(host, 87);
    ctrl(host, KeyCode::Char('g')).await;
    host.state.handle_paste(phrase);
    for _ in 0..2 {
        let screen = paint(host, 87);
        host_key_plain(host, KeyCode::Enter).await;
        assert!(
            host.state
                .saved_search
                .as_ref()
                .is_some_and(|panel| panel.pending.is_some()),
            "{screen}"
        );
        let message = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(message, Background::SavedSearch(_)));
        host.handle_background(message).await;
    }
}

#[tokio::test]
async fn ctrl_g_preserves_the_exact_active_reply_across_new_tail_and_resize() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    add(&host, source, Role::User, "first question");
    add(
        &host,
        source,
        Role::Assistant,
        "A bright constellation. Unique anchor.",
    );
    host.load_session(source).await;
    host.state.composer.set_text("unsent draft");
    find(&mut host, "bright constellation").await;
    let first = paint(&mut host, 87);
    assert!(
        first.contains("Unique anchor") && host.state.find_focus.is_some(),
        "{first}"
    );
    assert_eq!(host.state.navigation_cursor, Some(1));
    assert_eq!(host.state.scroll_back, 0);
    ctrl(&mut host, KeyCode::Char('n')).await;
    assert_ne!(host.session_id, source);
    append(&host, source, 40);
    paint(&mut host, 47);
    ctrl(&mut host, KeyCode::Tab).await;
    assert_eq!(host.session_id, source);
    let screen = paint(&mut host, 47);
    assert!(
        screen.contains("Unique anchor") && !screen.contains("newer row #39"),
        "{screen}"
    );
    assert_eq!(host.state.navigation_cursor, Some(1));
    assert!(host
        .state
        .find_focus
        .as_ref()
        .and_then(|focus| focus.resolve(&host.state, host.state.transcript_width))
        .is_some());
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn a_manual_reading_position_tracks_wrapped_text_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for role in [Role::User, Role::Assistant] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let source = host.session_id;
            if mini {
                host.state.mini_replay = Some(100);
                host.options.mini_replay = Some(100);
            }
            let text = (0..800)
                .map(|i| format!("m{i:04} 東 e\u{301} "))
                .collect::<String>();
            add(&host, source, role, &text);
            host.state.view.fold_prompts = false;
            host.load_session(source).await;
            host.state.scroll_up(25);
            let original = paint(&mut host, 96);
            let marker = original
                .match_indices('m')
                .find_map(|(i, _)| {
                    original
                        .get(i..i + 5)
                        .filter(|v| v[1..].bytes().all(|c| c.is_ascii_digit()))
                })
                .unwrap();
            let line = host.state.viewport_line;
            assert!(line > 20);
            assert_eq!(host.state.viewport_entry, Some(0));
            assert_eq!(host.state.navigation_cursor, None);
            ctrl(&mut host, KeyCode::Char('n')).await;
            assert_ne!(host.session_id, source);
            append(&host, source, 25);
            paint(&mut host, 37);
            ctrl(&mut host, KeyCode::Tab).await;
            let screen = paint(&mut host, 37);
            assert_eq!(host.session_id, source);
            assert!(
                screen.contains(marker),
                "{mini:?} {role:?} lost {marker} on line {line}: {screen}"
            );
            assert!(host.state.viewport_line > line);
            assert!(!host.state.follow_latest);
            assert_eq!(host.state.navigation_cursor, None);
            assert!(host.state.find_focus.is_none());
            assert!(!screen.contains("newer row #24"));
            host.state.follow_latest();
            ctrl(&mut host, KeyCode::Tab).await;
            append(&host, source, 10);
            ctrl(&mut host, KeyCode::Tab).await;
            let tail = paint(&mut host, 37);
            assert!(
                host.state.follow_latest && tail.contains("newer row #9"),
                "{tail}"
            );
            assert!(!tail.contains(marker));
        }
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn requires_a_unique_unchanged_message_in_the_same_birth_and_visible_replay() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let mut away = row.clone();
    away.id = Uuid::new_v4();
    let answer = Message::text(row.id, Role::Assistant, "same phrase · genuine answer", 42);
    let mut copy = answer.clone();
    copy.id = Uuid::new_v4();
    let entries = [answer.clone(), copy.clone()];
    for scenario in [
        "same",
        "changed",
        "removed",
        "duplicate",
        "owner",
        "birth",
        "trimmed",
        "hidden",
    ] {
        host.state.mini_replay = Some(6);
        host.state.mini_quiet = true;
        host.state.begin_session(&row, &entries);
        host.state.jump_to_entry(0);
        host.state.find_focus = crate::tui::find::Focus::capture(&host.state, 0, "same phrase", 0);
        assert!(host.state.find_focus.is_some());
        host.state.composer.set_text("unsent");
        paint(&mut host, 80);
        host.state.begin_session(&away, &[]);
        assert!(host.state.composer.is_empty());
        assert!(!format!("{:?}", host.state.tabs).contains("genuine"));
        let mut changed = row.clone();
        let mut rows = vec![copy.clone(), answer.clone()];
        match scenario {
            "same" => (),
            "changed" => {
                rows[1].parts = vec![opencode_core::MessagePart::Text {
                    text: "same phrase · edited".into(),
                }]
            }
            "removed" => {
                rows.pop();
            }
            "duplicate" => rows.push(answer.clone()),
            "owner" => rows[1].session_id = away.id,
            "birth" => changed.created_at += 1,
            "trimmed" => host.state.mini_replay = Some(0),
            "hidden" => rows[1].parts.push(opencode_core::MessagePart::ToolCall {
                call_id: "fixture".into(),
                name: "read".into(),
                arguments: serde_json::json!({}),
            }),
            _ => unreachable!(),
        }
        host.state.begin_session(&changed, &rows);
        let visible = paint(&mut host, 80);
        if scenario == "same" {
            assert_eq!(host.state.navigation_cursor, Some(1));
            assert!(!host.state.follow_latest);
            assert!(host.state.find_focus.is_some());
            assert!(visible.contains("genuine answer"));
        } else {
            assert_eq!(host.state.navigation_cursor, None, "{scenario}");
            assert!(host.state.follow_latest, "{scenario}");
            assert!(host.state.find_focus.is_none(), "{scenario}");
        }
        assert_eq!(
            host.state.composer.text(),
            if scenario == "birth" { "" } else { "unsent" }
        );
        host.state.follow_latest();
        host.state.composer.clear();
        host.state.begin_session(&away, &[]);
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn only_an_explicit_unchanged_expansion_follows_the_prompt() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let mut away = row.clone();
    away.id = Uuid::new_v4();
    let text = "EXPLICIT_EXPANSION\n".repeat(15);
    let prompt = Message::text(row.id, Role::User, text.clone(), 11);
    let copy = Message::text(row.id, Role::User, text, 10);
    host.state.view.fold_prompts = true;
    host.state
        .begin_session(&row, std::slice::from_ref(&prompt));
    assert!(!paint(&mut host, 87).contains("EXPLICIT_EXPANSION"));
    host.state.toggle_prompt_fold();
    assert!(paint(&mut host, 87).contains("EXPLICIT_EXPANSION"));
    host.state.begin_session(&away, &[]);
    let mut prompts = [copy, prompt];
    host.state.begin_session(&row, &prompts);
    assert_eq!(host.state.navigation_cursor, Some(1));
    assert!(host.state.prompt_folded(0));
    assert!(!host.state.prompt_folded(1));
    assert!(paint(&mut host, 76).contains("EXPLICIT_EXPANSION"));
    host.state.begin_session(&away, &[]);
    // Changing the setting must invalidate a hidden expansion too.
    for _ in 0..2 {
        host.state
            .change_view(crate::tui::display::Setting::FoldPrompts, false);
    }
    host.state.begin_session(&row, &prompts);
    assert!(host.state.prompt_folded(0) && host.state.prompt_folded(1));
    assert!(host.state.expanded_prompt.is_none());
    assert!(!paint(&mut host, 87).contains("EXPLICIT_EXPANSION"));
    host.state.jump_to_entry(1);
    host.state.toggle_prompt_fold();
    assert!(paint(&mut host, 87).contains("EXPLICIT_EXPANSION"));
    host.state.begin_session(&away, &[]);
    prompts[1].parts = vec![opencode_core::MessagePart::Text {
        text: "STALE_REPLACEMENT\n".repeat(15),
    }];
    host.state.begin_session(&row, &prompts);
    let screen = paint(&mut host, 87);
    assert!(host.state.follow_latest);
    assert!(host.state.expanded_prompt.is_none());
    assert!(!screen.contains("STALE_REPLACEMENT") && !screen.contains("EXPLICIT_EXPANSION"));
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn position_budget_never_evicts_drafts_or_revives_an_oversize_message() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    let original = [Message::text(row.id, Role::User, "original", 1)];
    host.state.begin_session(&row, &original);
    host.state.composer.set_text("oldest still unsent");
    host.state.jump_to_entry(0);
    let mut next = row.clone();
    for i in 0..110 {
        next.id = Uuid::new_v4();
        host.state
            .begin_session(&next, &[Message::text(next.id, Role::User, "another", i)]);
        host.state.jump_to_entry(0);
    }
    host.state.begin_session(&row, &original);
    assert!(host.state.follow_latest);
    assert_eq!(host.state.navigation_cursor, None);
    assert_eq!(host.state.composer.text(), "oldest still unsent");
    let oversized = [Message::text(
        row.id,
        Role::User,
        "a".repeat(crate::tui::tabs::MAX_BOOKMARK_BYTES + 1),
        1,
    )];
    host.state.view.fold_prompts = true;
    host.state.begin_session(&row, &oversized);
    host.state.toggle_prompt_fold();
    assert!(!host.state.prompt_folded(0));
    host.state.begin_session(&next, &[]);
    host.state.begin_session(&row, &oversized);
    assert!(host.state.follow_latest && host.state.prompt_folded(0));
    assert_eq!(host.state.composer.text(), "oldest still unsent");
    assert!(provider.turn_requests().is_empty());
}
