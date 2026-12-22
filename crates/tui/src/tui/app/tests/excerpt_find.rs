use super::*;
use crate::tui::theme::Theme;
use ratatui::style::Modifier;

async fn toggle(host: &mut Host) {
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
}

async fn clear(host: &mut Host) {
    host_key(host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
}

async fn local(host: &mut Host, cmd: &str) {
    submit_draft(host, cmd).await;
    assert!(display(host, 100, 24).contains("Read this file?"));
    host_key_plain(host, KeyCode::Enter).await;
    finish(host).await;
    assert!(matches!(review(host).phase, Phase::Preview(_)));
}

fn marked(host: &mut Host, width: u16, height: u16) -> String {
    use crate::tui::theme::ColorMode;
    let prior = host.state.colors.choice;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    host.state.colors.choice = Some(ColorMode::Always);
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let color: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|cell| {
            cell.modifier.contains(Modifier::UNDERLINED) && cell.bg == Theme::default().accent
        })
        .map(|cell| cell.symbol())
        .collect();
    host.state.colors.choice = Some(ColorMode::Never);
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let mono: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|cell| {
            cell.modifier
                .contains(Modifier::UNDERLINED | Modifier::BOLD | Modifier::REVERSED)
        })
        .map(|cell| cell.symbol())
        .collect();
    host.state.colors.choice = prior;
    assert_eq!(color, mono, "Search highlighting must survive NO_COLOR");
    color
}

#[tokio::test]
async fn cycles_literal_unicode_hits_and_restores_the_exact_page_without_editing() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    let spacer = "ordinary\n".repeat(22);
    let text = format!(
        "first κΣ.* marker\n{spacer}second κς.* marker\n{spacer}third Κσ.* marker\n{spacer}"
    );
    f.write_workspace_file("guide.txt", &text);
    let mut host = test_host(&f).await;
    let cmd = "/context file guide.txt";
    local(&mut host, cmd).await;
    toggle(&mut host).await;
    assert!(review(&host).find.is_none());
    let first = display(&mut host, 72, 16);
    assert!(
        first.contains("Ctrl+F") && first.contains("find"),
        "{first}"
    );
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let original = display(&mut host, 72, 16);
    assert!(!original.contains("marker"));
    let offset = review(&host).offset;
    toggle(&mut host).await;
    host_type(&mut host, "κσ.*").await;
    for (code, number, found) in [
        (None, "1/3", "κΣ.*"),
        (Some(KeyCode::Enter), "2/3", "κς.*"),
        (Some(KeyCode::Down), "3/3", "Κσ.*"),
        (Some(KeyCode::F(3)), "1/3", "κΣ.*"),
        (Some(KeyCode::Up), "3/3", "Κσ.*"),
    ] {
        if let Some(code) = code {
            host_key_plain(&mut host, code).await;
        }
        let frame = display(&mut host, 72, 16);
        assert!(
            frame.contains("Find in preview")
                && frame.contains(number)
                && frame.contains("restore page")
                && !frame.contains("Ctrl+Y"),
            "{frame}"
        );
        assert_eq!(marked(&mut host, 72, 16), found);
    }
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    assert_eq!(marked(&mut host, 72, 16), "κς.*");
    insert(&mut host).await;
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), cmd);
    host_key_plain(&mut host, KeyCode::Esc).await;
    insert(&mut host).await;
    assert_eq!(host.state.composer.text(), cmd);
    assert_eq!(display(&mut host, 72, 16), original);
    assert_eq!(review(&host).offset, offset);
    toggle(&mut host).await;
    host_type(&mut host, "third").await;
    assert_eq!(marked(&mut host, 72, 16), "third");
    toggle(&mut host).await;
    insert(&mut host).await;
    assert_eq!(host.state.composer.text(), cmd);
    assert!(display(&mut host, 72, 16).contains("third"));
    insert(&mut host).await;
    let formatted = crate::local_context::LocalContext::file("guide.txt", text)
        .unwrap()
        .formatted();
    assert_eq!(host.state.composer.text(), format!("{formatted}\n\n"));
    assert!(host.state.composer.history().is_empty() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn line_ranges_and_editor_selection_exclude_adjacent_hidden_lines_and_preserve_combining_marks(
) {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    let code = format!(
        "HIDDEN_BEFORE\n{}Café\u{301}Ω\n{}\nHIDDEN_AFTER\n",
        "x".repeat(38),
        "p".repeat(600)
    );
    f.write_workspace_file("code.txt", &code);
    for editor in [false, true] {
        let mut host = test_host(&f).await;
        let draft = if editor {
            host.state.composer.set_text("Explain this");
            host.state.review_editor_lines(
                host.session_id,
                "code.txt",
                crate::tui::excerpt::Lines::parse("2-3").unwrap(),
            );
            "Explain this"
        } else {
            select(&mut host, "@code.txt#2-3").await;
            "@code.txt#2-3"
        };
        confirm(&mut host).await;
        finish(&mut host).await;
        display(&mut host, 48, 16);
        toggle(&mut host).await;
        for text in ["HIDDEN_BEFORE", "HIDDEN_AFTER"] {
            clear(&mut host).await;
            host_type(&mut host, text).await;
            let screen = display(&mut host, 52, 16);
            assert!(screen.contains("No matches"), "{screen}");
            assert_eq!(marked(&mut host, 52, 16), "");
        }
        clear(&mut host).await;
        host_type(&mut host, "café").await;
        // The visible match crosses the line at 44 content cells. Its
        // final accent follows the last scalar of the literal query.
        for width in [48, 63, 44, 100] {
            host.handle_terminal_event(Event::Resize(width, 16)).await;
            insert(&mut host).await;
            assert_eq!(marked(&mut host, width, 16), "Café\u{301}");
        }
        host.handle_terminal_event(Event::Resize(24, 7)).await;
        assert!(display(&mut host, 24, 7).contains("Enlarge"));
        host_type(&mut host, "discard").await;
        host.state.handle_paste("ignored");
        assert_eq!(marked(&mut host, 48, 16), "Café\u{301}");
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(display(&mut host, 48, 16).contains("Preview selected lines"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), draft);
        assert!(host.state.composer.history().is_empty() && host.active_excerpt.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn query_paste_is_literal_bounded_and_never_reloads_or_reauthorizes_a_changed_file() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file("guide.txt", "first\tPRIVATE_QUERY\nsecond");
    let mut host = test_host(&f).await;
    let cmd = "/context file guide.txt";
    local(&mut host, cmd).await;
    display(&mut host, 99, 26);
    toggle(&mut host).await;
    assert!(display(&mut host, 99, 26).contains("Type to find"));
    f.write_workspace_file("guide.txt", "CHANGED_ON_DISK");
    host.state.handle_paste("first    private_query");
    let expected = "first    PRIVATE_QUERY";
    assert_eq!(marked(&mut host, 99, 26), expected);
    for value in [
        "\r/undo\n",
        "echo\u{2066}",
        "echo\u{200b}",
        "echo\x1b]52;",
        "p".repeat(300).as_str(),
    ] {
        host.state.handle_paste(value);
        assert_eq!(marked(&mut host, 99, 26), expected);
    }
    let debug = format!("{:?}", review(&host));
    assert!(!debug.contains("private_query") && !debug.contains("PRIVATE_QUERY"));
    clear(&mut host).await;
    host_type(&mut host, "CHANGED_ON_DISK").await;
    assert!(display(&mut host, 99, 26).contains("No matches"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    insert(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Preview(_)));
    display(&mut host, 99, 26);
    insert(&mut host).await;
    assert!(matches!(review(&host).phase, Phase::Failed(_)));
    assert_eq!(host.state.composer.text(), cmd);
    assert!(host.state.composer.history().is_empty() && host.active_excerpt.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn named_reviews_search_only_the_approved_body_and_block_browsing_while_finding() {
    let endpoint = MockAnthropic::start().await;
    for folder in [true, false] {
        let f = reference::fixture(&endpoint, "allow");
        let mut host = test_host(&f).await;
        let command = if folder {
            "/reference manual/pages/"
        } else {
            "/reference manual/pages/Guide one.md#2-3"
        };
        submit_draft(&mut host, command).await;
        finish(&mut host).await;
        display(&mut host, 110, 23);
        toggle(&mut host).await;
        assert!(review(&host).find.is_none() && host.active_excerpt.is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        finish(&mut host).await;
        assert!(display(&mut host, 110, 23).contains("Preview reference"));
        toggle(&mut host).await;
        for hidden in [
            "private manual",
            "manual/pages/",
            "ONLY_REFERENCE_BODY",
            "inert",
        ] {
            clear(&mut host).await;
            host_type(&mut host, hidden).await;
            let shown = display(&mut host, 110, 23);
            assert!(shown.contains("No matches"), "{shown}");
            assert!(marked(&mut host, 110, 23).is_empty());
        }
        clear(&mut host).await;
        let found = if folder { "Guide one.md" } else { "2:" };
        host_type(&mut host, found).await;
        assert!(display(&mut host, 110, 23).contains("1/1"));
        assert_eq!(marked(&mut host, 110, 23), found);
        host_key_plain(&mut host, KeyCode::Tab).await;
        insert(&mut host).await;
        assert!(
            matches!(review(&host).phase, Phase::Reference(_)) && host.active_excerpt.is_none()
        );
        assert_eq!(host.state.composer.text(), command);
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert!(host.active_excerpt.is_none());
        if folder {
            assert!(display(&mut host, 110, 23).contains("Tab choose entry"));
            host_key_plain(&mut host, KeyCode::Tab).await;
            finish(&mut host).await;
            assert!(display(&mut host, 110, 23).contains("Choose an entry"));
        }
        assert_eq!(host.state.composer.text(), command);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_new_owner_interruption_or_replaced_draft_cannot_obtain_the_old_find_text() {
    let endpoint = MockAnthropic::start().await;
    for reason in ["session", "draft", "mode", "permission"] {
        let f = TuiFixture::new(&endpoint.base_url);
        f.write_global_config("[permissions]\nread='allow'\n");
        f.write_workspace_file("example.txt", "PRIVATE_DATA");
        let mut host = test_host(&f).await;
        let cmd = "/context file example.txt";
        local(&mut host, cmd).await;
        display(&mut host, 99, 25);
        toggle(&mut host).await;
        host_type(&mut host, "UNSAVED_SEARCH").await;
        assert!(display(&mut host, 99, 25).contains("UNSAVED_SEARCH"));
        let request = Uuid::new_v4();
        match reason {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "draft" => host.state.composer.set_text("new draft"),
            "mode" => host.state.mode = AgentMode::Plan,
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: request,
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "other.txt".into(),
                    description: None,
                }),
            _ => unreachable!(),
        }
        let hidden = display(&mut host, 99, 25);
        assert!(
            !hidden.contains("UNSAVED_SEARCH") && !hidden.contains("PRIVATE_DATA"),
            "{hidden}"
        );
        if reason == "permission" {
            assert!(hidden.contains("permission required"));
            host.state.handle_paste("other value");
            host.state.apply_event(&AgentEvent::PermissionResolved {
                request_id: request,
                decision: PermissionDecision::Deny,
            });
            insert(&mut host).await;
            let fresh = display(&mut host, 99, 25);
            assert!(
                fresh.contains("UNSAVED_SEARCH") && !fresh.contains("other value"),
                "{fresh}"
            );
            host_key_plain(&mut host, KeyCode::Esc).await;
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        assert!(!matches!(host.state.overlay, Overlay::Excerpt(_)));
        let expected = if reason == "draft" { "new draft" } else { cmd };
        assert_eq!(host.state.composer.text(), expected);
        assert!(host.state.composer.history().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn long_single_line_keeps_a_text_anchor_after_reflow_and_discards_an_unfinished_insert() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config("[permissions]\nread='allow'\n");
    f.write_workspace_file("large.txt", &"q".repeat(48_000));
    let mut host = test_host(&f).await;
    let cmd = "/context file large.txt";
    local(&mut host, cmd).await;
    display(&mut host, 96, 22);
    let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    let mut effects = host.state.handle_key(ctrl_y, Instant::now());
    assert_eq!(effects.len(), 1);
    toggle(&mut host).await;
    host.execute_effect(effects.pop().unwrap()).await;
    assert_eq!(host.state.composer.text(), cmd);
    assert!(review(&host).find.is_none());
    display(&mut host, 96, 22);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    display(&mut host, 96, 22);
    let anchor = review(&host).page_start;
    assert!(anchor > 100);
    toggle(&mut host).await;
    host_type(&mut host, "qqqq").await;
    assert!(display(&mut host, 96, 22).contains("1/12000"));
    host_key_plain(&mut host, KeyCode::Up).await;
    assert!(display(&mut host, 96, 22).contains("12000/12000"));
    host.handle_terminal_event(Event::Resize(48, 14)).await;
    assert_eq!(marked(&mut host, 48, 14), "qqqq");
    host_key_plain(&mut host, KeyCode::Esc).await;
    insert(&mut host).await;
    assert_eq!(host.state.composer.text(), cmd);
    display(&mut host, 48, 14);
    let start = review(&host).page_start;
    assert!(
        start <= anchor && anchor < start + 44,
        "{start} .. {anchor}"
    );
    assert!(review(&host).find.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
