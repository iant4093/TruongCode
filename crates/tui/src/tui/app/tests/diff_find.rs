use super::*;
use crossterm::event::{KeyEventKind, MouseButton, MouseEventKind};
use ratatui::style::Modifier;

fn active(host: &Host) -> &crate::tui::state::diff::find::Find {
    panel(host)
        .find
        .as_ref()
        .expect("find text in current diff")
}

fn position(host: &Host) -> (usize, usize, usize, usize) {
    let menu = panel(host);
    (menu.selected, menu.cursor, menu.anchor, menu.offset)
}

fn marked(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    // The monochrome theme also reverses the selected filename. Verify
    // that distinction and extract the full, underlined source hit.
    let cells = terminal.backend().buffer().content();
    if host.state.monochrome() && width >= 112 && panel(host).tree {
        assert!(cells.iter().any(|cell| cell.symbol() == "›"
            && cell.modifier.contains(Modifier::REVERSED)
            && !cell.modifier.contains(Modifier::UNDERLINED)));
    }
    cells
        .iter()
        .filter(|cell| {
            cell.modifier
                .contains(Modifier::REVERSED | Modifier::UNDERLINED | Modifier::BOLD)
        })
        .map(|cell| cell.symbol())
        .collect()
}

async fn start(host: &mut Host) {
    host_key(host, KeyCode::Char('f'), KeyModifiers::SHIFT).await;
    assert!(screen(host).contains("Find text"));
    assert_eq!(active(host).count(), 0);
}

async fn paste(host: &mut Host, text: &str) {
    host.handle_terminal_event(Event::Paste(text.to_owned()))
        .await;
}

async fn reset(host: &mut Host) {
    host_key(host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn find_tracks_exact_occurrences_across_files_and_requires_a_painted_hit_to_keep() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(
        &mut host,
        "write",
        "--- /dev/null\n+++ b/other.txt\n@@ -0,0 +1 @@\n+last cAfÉ\n",
    );
    change(&mut host,"edit","--- a/top.rs\n+++ b/top.rs\n@@ -1,2 +1,2 @@\n shared café\n-CAFÉ replaced\n+Café changed CAFÉ\n");
    submit_draft(&mut host, "/diff").await;
    assert!(screen(&mut host).contains("Shift+F Text"));
    key(&mut host, 'm').await;
    key(&mut host, 'v').await;
    let initial = screen(&mut host);
    assert!(panel(&host).side_by_side && panel(&host).files[0].reviewed);
    let original = position(&host);
    let pointer = text_location(&initial, "other.txt");
    start(&mut host).await;
    paste(&mut host, "café").await;
    assert_eq!(active(&host).count(), 5);
    assert_eq!(marked(&mut host, 126, 20), "cafécafé");
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (1, 7));
    host_key_plain(&mut host, KeyCode::F(3)).await;
    assert_eq!(marked(&mut host, 126, 20), "CAFÉ");
    assert_eq!(panel(&host).cursor, 2);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(marked(&mut host, 126, 20), "Café");
    assert_eq!(panel(&host).cursor, 3);
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!(marked(&mut host, 90, 18), "CAFÉ");
    assert_eq!(panel(&host).anchor, "Café changed ".len());
    host_key_plain(&mut host, KeyCode::Enter).await;
    let shown = screen(&mut host);
    assert!(
        shown.contains("Find 5/5") && shown.contains("Tab Keep") && shown.contains("last cAfÉ"),
        "{shown}"
    );
    assert_eq!(marked(&mut host, 126, 20), "cAfÉ");
    assert_eq!(panel(&host).selected, 1);
    assert!(panel(&host).painted.rows.is_empty());
    for kind in [
        MouseEventKind::ScrollUp,
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Down(MouseButton::Left),
    ] {
        assert!(!file_pointer(&mut host, kind, pointer).await);
        assert_eq!(panel(&host).selected, 1);
        assert!(panel(&host).confirm.is_none());
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(active(&host).number, 0);
    host_key(&mut host, KeyCode::F(3), KeyModifiers::SHIFT).await;
    assert_eq!(active(&host).number, 4);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).find.is_none());
    assert_eq!(position(&host), original);
    assert_eq!(screen(&mut host), initial);
    key(&mut host, 'F').await;
    paste(&mut host, "last").await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(panel(&host).find.is_some());
    assert_eq!(marked(&mut host, 112, 26), "last");
    host.handle_terminal_event(Event::Resize(22, 6)).await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(screen_at(&mut host, 22, 6).contains("Enlarge"));
    paste(&mut host, "ignored").await;
    assert_eq!(active(&host).query.as_str(), "last");
    assert_eq!(marked(&mut host, 110, 20), "last");
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(position(&host), (1, 1, 0, 0));
    assert!(panel(&host).find.is_none());
    assert!(panel(&host).files[0].reviewed && !panel(&host).files[1].reviewed);
    assert!(host.state.composer.is_empty() && host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn wrapped_and_panned_finds_keep_graphemes_and_restore_the_original_byte_anchor() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let word = "終わりe\u{301}👩\u{200d}🔬";
    let prefix = "界 more words ".repeat(40);
    let phrase = "étébleujaunebleuétébleujaune";
    let body = format!("{prefix}{word} {phrase} tail");
    change(&mut host, "edit", &EDIT.replace("after", &body));
    host.state.composer.set_text("pending review comment");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let [Effect::Diff(id)] = host.state.request_diff(false)[..] else {
        panic!("review ticket")
    };
    host.open_diff(id);
    screen(&mut host);
    host_key_plain(&mut host, KeyCode::Right).await;
    let before = position(&host);
    assert_eq!(before.3, 8);
    start(&mut host).await;
    paste(&mut host, word).await;
    for (width, height) in [(56, 11), (112, 18), (35, 16)] {
        assert_eq!(marked(&mut host, width, height), word);
        assert!(panel(&host).offset > 8);
        assert_eq!(panel(&host).anchor, prefix.len());
    }
    reset(&mut host).await;
    assert_eq!(position(&host), before);
    paste(&mut host, "\u{301}").await;
    assert_eq!(marked(&mut host, 54, 11), "e\u{301}");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(position(&host), before);
    key(&mut host, 'w').await;
    key(&mut host, 'v').await;
    screen_at(&mut host, 108, 18);
    host_key_plain(&mut host, KeyCode::End).await;
    host_key_plain(&mut host, KeyCode::Up).await;
    let from = position(&host);
    assert!(from.2 > 0);
    start(&mut host).await;
    paste(&mut host, &phrase.to_uppercase()).await;
    for (width, height) in [(26, 18), (130, 22), (45, 23), (120, 30)] {
        assert_eq!(marked(&mut host, width, height), phrase, "width {width}");
        assert_eq!(panel(&host).offset, 0);
        assert_eq!(panel(&host).anchor, prefix.len() + word.len() + 1);
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(position(&host), from);
    assert_eq!(host.state.composer.text(), "pending review comment");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.bg_rx.try_recv().is_err() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn search_ignores_hidden_rows_filenames_annotations_and_unverified_calls() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let omitted = EDIT.replace("after", "omitted token");
    let (start_event, mut finish) = events(host.session_id, "edit", &omitted);
    if let AgentEvent::ToolCallCompleted { truncated, .. } = &mut finish {
        *truncated = true;
    }
    host.handle_agent_event(start_event);
    host.handle_agent_event(finish);
    change(&mut host,"write",&format!("--- /dev/null\n+++ b/label-only.txt\n@@ -0,0 +1,4 @@\n+tui-test-key\n+{}\n+spoof\u{202e}\n+ok row\n\\ No newline at end of file\n","z".repeat(4100)));
    submit_draft(&mut host, "/diff").await;
    let visible = screen(&mut host);
    assert!(
        visible.contains("long line hidden")
            && visible.contains("⟨no newline⟩")
            && visible.contains("Partial"),
        "{visible}"
    );
    assert_eq!(panel(&host).files[0].hidden, 3);
    let before = position(&host);
    start(&mut host).await;
    for query in [
        "tui-test",
        "zzzz",
        "spoof",
        "hidden",
        "newline",
        "label-only",
        "@@",
        "omitted",
        "private result",
    ] {
        reset(&mut host).await;
        paste(&mut host, query).await;
        let shown = screen(&mut host);
        assert_eq!(active(&host).count(), 0, "{query}");
        assert!(
            shown.contains("No matches") && shown.contains("review unavailable"),
            "{shown}"
        );
        assert!(!shown.contains("tui-test-key"));
        assert!(!panel(&host).painted.hit);
        assert_eq!(position(&host), before);
    }
    reset(&mut host).await;
    for invalid in ["a\nb", "a\u{202e}b", "x\tz", "z\u{1b}y", &"m".repeat(193)] {
        paste(&mut host, invalid).await;
        assert!(active(&host).query.is_empty());
    }
    paste(&mut host, "ok row").await;
    assert_eq!(marked(&mut host, 95, 21), "ok row");
    host_key_plain(&mut host, KeyCode::Tab).await;
    screen(&mut host);
    key(&mut host, 'm').await;
    assert!(!panel(&host).files[0].reviewed);
    assert!(host.state.composer.history().is_empty() && host.bg_rx.try_recv().is_err());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn search_keeps_review_commands_and_sensitive_shortcuts_inert_until_dismissed() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    screen_at(&mut host, 80, 10);
    let old = position(&host);
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert_ne!(position(&host), old);
    assert!(panel(&host).find.is_none());
    screen(&mut host);
    key(&mut host, '/').await;
    key(&mut host, 'F').await;
    assert_eq!(panel(&host).filter.as_ref().unwrap().query, "F");
    assert!(panel(&host).find.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let event = KeyEvent::new_with_kind(KeyCode::Char('F'), KeyModifiers::NONE, kind);
        host.handle_terminal_event(Event::Key(event)).await;
        assert!(panel(&host).find.is_none());
    }
    start(&mut host).await;
    let before = position(&host);
    for ch in "BdbvmMswf/?q".chars() {
        key(&mut host, ch).await;
    }
    let frame = screen(&mut host);
    assert_eq!(active(&host).query.as_str(), "BdbvmMswf/?q");
    assert!(frame.contains("No matches") && frame.contains("BdbvmMswf/?q"));
    assert!(!format!("{:?}", host.state.overlay).contains("BdbvmMswf"));
    assert!(
        panel(&host).bases.is_none()
            && panel(&host).confirm.is_none()
            && panel(&host).choice.is_none()
    );
    assert!(
        !panel(&host).files[0].reviewed
            && !panel(&host).chat.enabled
            && !panel(&host).continuous
            && !panel(&host).wrap
    );
    assert_eq!(position(&host), before);
    assert!(host.active_job.is_none() && host.bg_rx.try_recv().is_err());
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "waiting".into(),
        description: None,
    });
    assert!(host.state.displayed_diff().is_none());
    assert!(!screen(&mut host).contains("BdbvmMswf"));
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn search_does_not_reappear_in_another_session_or_after_hiding_tool_details() {
    let provider = MockAnthropic::start().await;
    for stale in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        change(&mut host, "edit", EDIT);
        submit_draft(&mut host, "/diff").await;
        screen(&mut host);
        start(&mut host).await;
        paste(&mut host, "unique_term").await;
        if stale {
            host.state.session_id = Some(Uuid::new_v4());
            assert!(!screen(&mut host).contains("unique_term"));
            host_key_plain(&mut host, KeyCode::Enter).await;
        } else {
            host_key_plain(&mut host, KeyCode::F(7)).await;
            assert!(host.state.view.hide_tool_details);
        }
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert!(!screen(&mut host).contains("unique_term"));
        assert!(host.bg_rx.try_recv().is_err());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn dense_matches_are_all_reachable_without_a_per_hit_result_list() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let diff = format!(
        "--- /dev/null\n+++ b/dense.txt\n@@ -0,0 +1,16 @@\n{}",
        format!("+{}\n", "a".repeat(2048)).repeat(16)
    );
    change(&mut host, "write", &diff);
    submit_draft(&mut host, "/diff").await;
    screen(&mut host);
    start(&mut host).await;
    key(&mut host, 'a').await;
    assert_eq!(active(&host).count(), 32768);
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    assert_eq!(active(&host).number, 32767);
    assert_eq!(marked(&mut host, 52, 11), "a");
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (16, 2047));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!((panel(&host).cursor, panel(&host).anchor), (1, 0));
    assert!(host.bg_rx.try_recv().is_err() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn continuous_review_search_stays_out_of_the_docked_chat_and_abandons_stale_mouse_hits() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "CHAT_ONLY".to_owned(),
    });
    change(&mut host, "apply_patch", PATCH);
    submit_draft(&mut host, "/diff").await;
    screen(&mut host);
    key(&mut host, 's').await;
    key(&mut host, 'f').await;
    let mixed = screen(&mut host);
    assert!(mixed.contains("CHAT_ONLY") && mixed.contains("All files") && mixed.contains("f Full"));
    let point = text_location(&mixed, "removed.txt");
    start(&mut host).await;
    paste(&mut host, "CHAT_ONLY").await;
    assert!(screen(&mut host).contains("No matches"));
    assert_eq!(active(&host).count(), 0);
    reset(&mut host).await;
    paste(&mut host, "retired").await;
    assert_eq!(marked(&mut host, 128, 26), "retired");
    assert_eq!(panel(&host).selected, 2);
    assert!(panel(&host).chat.enabled);
    assert!(!file_pointer(&mut host, MouseEventKind::ScrollUp, (1, 5)).await);
    assert_eq!(panel(&host).chat.back, 0);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!file_pointer(&mut host, MouseEventKind::Down(MouseButton::Left), point).await);
    assert_eq!(panel(&host).selected, 0);
    assert_eq!(screen(&mut host), mixed);
    assert!(host.bg_rx.try_recv().is_err() && provider.turn_requests().is_empty());
    provider.shutdown();
}
