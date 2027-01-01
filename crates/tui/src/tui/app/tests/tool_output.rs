use super::*;
mod header;
#[path = "tool_receipts.rs"]
mod tool_receipts;

fn lines() -> String {
    let mut output = String::from("COMPILER_START\n");
    for n in 0..92 {
        output.push_str(&format!("step {n:03} • łąka\n"));
    }
    output.push_str("LAST_DIAGNOSTIC ∑");
    output
}

fn append(host: &Host, call: &str, output: String, failed: bool) {
    let at = opencode_core::now_millis();
    for (role, part) in [
        (
            Role::Assistant,
            MessagePart::ToolCall {
                call_id: call.into(),
                name: "bash".into(),
                arguments: serde_json::json!({"command":"SYNTHETIC_ARGUMENT_NOT_OUTPUT"}),
            },
        ),
        (
            Role::Tool,
            MessagePart::ToolResult {
                call_id: call.into(),
                name: "bash".into(),
                output,
                is_error: failed,
                cancelled: false,
                exit_code: None,
                truncated: false,
                documents: Vec::new(),
                recordings: Vec::new(),
                images: vec![],
            },
        ),
    ] {
        let mut message = Message::text(host.session_id, role, "", at);
        message.parts = vec![part];
        host.runtime.repository.append_message(&message).unwrap();
    }
}

async fn setup(host: &mut Host) {
    append(host, "build", lines(), true);
    host.load_session(host.session_id).await;
    assert_eq!(host.state.tool_count(), 1);
    if !host.state.tool_card(0).unwrap().expanded {
        host_key(host, KeyCode::Char('o'), KeyModifiers::CONTROL).await;
    }
    host.state.composer.set_text("Unsent, stay here");
}

async fn open(host: &mut Host) {
    host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    host_key_plain(host, KeyCode::Char('o')).await;
}

async fn stopped_shell(host: &mut Host, output: &str) {
    let at = opencode_core::now_millis();
    for (role, part, ms) in [
        (
            Role::Assistant,
            MessagePart::tool_call("stopped", "bash", json!({"command":"DO_NOT_REPLAY"})),
            at,
        ),
        (
            Role::Tool,
            MessagePart::cancelled_tool_result("stopped", "bash", output),
            at + 1550,
        ),
    ] {
        host.runtime
            .repository
            .append_message(&Message::new(host.session_id, role, vec![part], ms))
            .unwrap();
    }
    host.load_session(host.session_id).await;
}

#[tokio::test]
async fn stopped_shell_keys_review_the_exact_saved_output_tail_without_replacing_the_inspector() {
    use crate::tui::theme::Theme;
    let provider = MockAnthropic::start().await;
    let output = (1..=15)
        .map(|i| format!("retained step {i:02} 界"))
        .collect::<Vec<_>>()
        .join("\n");
    for code in [KeyCode::Char('o'), KeyCode::Char('t'), KeyCode::Enter] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        stopped_shell(&mut host, &output).await;
        if code == KeyCode::Enter {
            host.state.selected_tool = Some(0);
        }
        let initial = draw(&mut host);
        assert!(initial.contains("bash · cancelled") && !initial.contains("retained step"));
        let saved = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        let modifiers = if code == KeyCode::Char('o') {
            KeyModifiers::CONTROL
        } else {
            KeyModifiers::NONE
        };
        // The effect alone cannot authorize revealing the receipt.
        host_key(&mut host, code, modifiers).await;
        assert!(!host.state.tool_card(0).unwrap().expanded);
        draw(&mut host);
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
            .await;
        assert!(host.state.tool_card(0).unwrap().expanded);
        let page = draw(&mut host);
        for expected in [
            "bash · cancelled",
            "retained step 06 界",
            "retained step 15 界",
            "5 earlier output lines",
            "Ctrl+X O inspect",
        ] {
            assert!(page.contains(expected), "{expected}: {page}");
        }
        for omitted in ["retained step 05", " · failed", "DO_NOT_REPLAY"] {
            assert!(!page.contains(omitted), "{omitted}: {page}");
        }
        let theme = Theme::default();
        let (lines, _) = render::transcript_lines(&host.state, 95, &theme);
        let style = |text: &str| {
            lines
                .iter()
                .flat_map(|l| &l.spans)
                .find(|span| span.content.contains(text))
                .unwrap()
                .style
                .fg
        };
        assert_eq!(style(" · cancelled"), Some(theme.warning));
        assert_eq!(style("retained step 06"), Some(theme.text));
        assert_eq!(host.state.tool_card(0).unwrap().output, output);
        open(&mut host).await;
        let full = draw(&mut host);
        assert!(
            full.contains("Tool output cancelled") && full.contains("retained step 01"),
            "{full}"
        );
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            saved
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stopped_shell_disclosure_stays_closed_when_private_or_no_longer_reviewable() {
    let provider = MockAnthropic::start().await;
    for (case, body) in [
        ("sensitive", "API_KEY=PRIVATE_STOPPED"),
        ("configured", "tui-test-key"),
        ("joined", "tui-test\n-key"),
        ("control", "PRIVATE_STOPPED\u{202e}x"),
        ("denied", "PRIVATE_STOPPED"),
        ("epoch", "PRIVATE_STOPPED"),
        ("owner", "PRIVATE_STOPPED"),
        ("hidden", "PRIVATE_STOPPED"),
        ("quiet", "PRIVATE_STOPPED"),
        ("worker", "PRIVATE_STOPPED"),
        ("resize", "PRIVATE_STOPPED"),
        ("focus", "PRIVATE_STOPPED"),
        ("stale", "PRIVATE_STOPPED"),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if case == "denied" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        stopped_shell(&mut host, body).await;
        host.state.selected_tool = Some(0);
        draw(&mut host);
        match case {
            "epoch" => host.state.transcript_epoch += 1,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "hidden" => host.state.view.hide_tool_details = true,
            "quiet" => {
                host.state.mini_replay = Some(10);
                host.state.mini_quiet = true;
            }
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "resize" => {
                host.handle_terminal_event(Event::Resize(112, 24)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "stale" => {
                let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                    panic!()
                };
                card.output = "PRIVATE_STOPPED_NEW".into();
            }
            _ => {}
        }
        for (code, mods) in [
            (KeyCode::Char('o'), KeyModifiers::CONTROL),
            (KeyCode::Char('t'), KeyModifiers::NONE),
            (KeyCode::Enter, KeyModifiers::NONE),
        ] {
            if matches!(
                case,
                "sensitive" | "configured" | "joined" | "control" | "denied"
            ) {
                draw(&mut host);
                assert!(host.state.can_inspect_output(), "{case} {code:?}");
            }
            host.handle_terminal_event(Event::Key(KeyEvent::new(code, mods)))
                .await;
            if case == "hidden" && code == KeyCode::Char('t') {
                // With details disabled this key types normally. Remove the
                // literal before exercising Enter on the selected tool.
                assert_eq!(host.state.composer.text(), "t");
                key(&mut host, KeyCode::Backspace).await;
            }
            assert!(host.active_job.is_none(), "{case} {code:?}");
            assert!(
                !host.state.tool_card(0).unwrap().expanded,
                "{case} {code:?}"
            );
        }
        let page = draw(&mut host);
        assert!(
            !page.contains("PRIVATE_STOPPED") && !page.contains("tui-test-key"),
            "{case}: {page}"
        );
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_tool_cancellation_keeps_reviewed_scope_and_result_without_replaying_private_lines() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let at = opencode_core::now_millis();
    for (role, part, ms) in [
        (
            Role::Assistant,
            MessagePart::tool_call("read-stopped", "read", json!({"path":"src/main.rs"})),
            at,
        ),
        (
            Role::Tool,
            MessagePart::cancelled_tool_result(
                "read-stopped",
                "read",
                "Partial read\nAPI_KEY=PRIVATE_LINES",
            ),
            at + 4500,
        ),
    ] {
        host.runtime
            .repository
            .append_message(&Message::new(source, role, vec![part], ms))
            .unwrap();
    }
    host.load_session(source).await;
    let saved = host.runtime.repository.load_messages(source).unwrap();
    let screen = draw(&mut host);
    assert!(
        screen.contains("read src/main.rs · cancelled 4.5s"),
        "{screen}"
    );
    assert!(!screen.contains("Partial read") && !screen.contains("PRIVATE_LINES"));
    assert!(host.state.can_inspect_output());
    open(&mut host).await;
    let details = draw(&mut host);
    assert!(
        details.contains("Tool output cancelled") && details.contains("Partial read"),
        "{details}"
    );
    assert!(
        !details.contains("PRIVATE_LINES") && details.contains("[private line omitted]"),
        "{details}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.view.hide_tool_details = true;
    let hidden = draw(&mut host);
    assert!(hidden.contains("read · cancelled 4.5s"), "{hidden}");
    assert!(!hidden.contains("src/main.rs") && !host.state.can_inspect_output());
    assert_eq!(
        host.runtime.repository.load_messages(source).unwrap(),
        saved
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_failed_builds_last_diagnostic_is_reachable_without_changing_the_draft_or_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    setup(&mut host).await;
    let source = host.session_id;
    let saved = host.runtime.repository.load_messages(source).unwrap();
    let inline = fork_picker::draw(&mut host, 95, 22);
    assert!(
        inline.contains("more output lines") && !inline.contains("LAST_DIAGNOSTIC"),
        "{inline}"
    );
    let scroll = (
        host.state.follow_latest,
        host.state.scroll_back,
        host.state.selected_tool,
    );
    open(&mut host).await;
    let first = fork_picker::draw(&mut host, 95, 22);
    assert!(
        first.contains("Tool output") && first.contains("COMPILER_START"),
        "{first}"
    );
    assert!(!first.contains("SYNTHETIC_ARGUMENT_NOT_OUTPUT"));
    host_key_plain(&mut host, KeyCode::End).await;
    let last = fork_picker::draw(&mut host, 95, 22);
    assert!(
        last.contains("LAST_DIAGNOSTIC") && !last.contains("COMPILER_START"),
        "{last}"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "Unsent, stay here");
    assert_eq!(
        scroll,
        (
            host.state.follow_latest,
            host.state.scroll_back,
            host.state.selected_tool
        )
    );
    assert_eq!(
        host.runtime.repository.load_messages(source).unwrap(),
        saved
    );
    assert!(provider.turn_requests().is_empty());
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 95, 22)
}

async fn key(host: &mut Host, code: KeyCode) {
    assert!(
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .await
    );
}

fn current(host: &Host) -> &crate::tui::tool_output::Menu {
    host.state.displayed_tool_output().expect("visible output")
}

#[tokio::test]
async fn inspection_shortcut_describes_real_keys_and_commands_with_mouse_off() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        setup(&mut host).await;
        host.state.mini_replay = mini.then_some(30);
        host.state.view.mouse_capture = false;
        host.state.keymap =
            serde_json::from_str(r#"{"leader":"none","session.tool.details":"none"}"#).unwrap();
        let screen = draw(&mut host);
        assert!(screen.contains("Ctrl+P inspect tool"), "{screen}");
        assert!(!screen.contains("Click inspect") && !screen.contains("Ctrl+X O inspect"));
        assert!(host.state.tool_pointer.is_none());
        let small = fork_picker::draw(&mut host, 18, 24);
        assert!(
            !small.contains("Ctrl+P inspec") && !small.contains("Click"),
            "{small}"
        );
        let narrow = fork_picker::draw(&mut host, 60, 24);
        assert!(narrow.contains("Ctrl+P inspect tool"), "{narrow}");
        palette::search_transcript(&mut host, "inspect tool").await;
        assert!(draw(&mut host).contains("Inspect tool output"));
        // Reflowing the transcript while Commands is open must not transfer
        // the shortcut to the result now underneath the palette.
        assert!(!host.state.can_inspect_output());
        key(&mut host, KeyCode::Enter).await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        key(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host).contains("Ctrl+P inspect tool"));
        palette::search_transcript(&mut host, "inspect tool").await;
        assert!(draw(&mut host).contains("Inspect tool output"));
        assert!(host.state.can_inspect_output());
        key(&mut host, KeyCode::Enter).await;
        let page = draw(&mut host);
        assert!(page.contains("COMPILER_START"), "{page}");
        key(&mut host, KeyCode::Esc).await;
        host.state.view.hide_tool_details = true;
        let screen = draw(&mut host);
        assert!(
            screen.contains("details hidden · Ctrl+P tool details"),
            "{screen}"
        );
        assert!(!screen.contains("F7") && !screen.contains("inspect tool"));
        palette::search_transcript(&mut host, "tool details").await;
        assert!(draw(&mut host).contains("Tool details"));
        key(&mut host, KeyCode::Enter).await;
        assert!(host.state.view.hide_tool_details);
        assert!(draw(&mut host).contains("› Tool details"));
        key(&mut host, KeyCode::Enter).await;
        assert!(!host.state.view.hide_tool_details);
        key(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host).contains("Ctrl+P inspect tool"));
        host.state.keymap =
            serde_json::from_str(r#"{"leader":"f5,f6","session.tool.details":"f4"}"#).unwrap();
        let screen = draw(&mut host);
        assert!(
            screen.contains("F6 O inspect") && !screen.contains("F5 inspect"),
            "{screen}"
        );
        key(&mut host, KeyCode::F(4)).await;
        let screen = draw(&mut host);
        assert!(
            screen.contains("details hidden · F4") && !screen.contains("F7"),
            "{screen}"
        );
        key(&mut host, KeyCode::F(4)).await;
        draw(&mut host);
        key(&mut host, KeyCode::F(6)).await;
        key(&mut host, KeyCode::Char('o')).await;
        assert!(draw(&mut host).contains("COMPILER_START"));
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "Unsent, stay here");
        host.state.bookmark_rows_valid = false;
        assert!(!draw(&mut host).contains(" O inspect"));
        assert!(!host.state.can_inspect_output());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn literal_find_wraps_in_both_directions_and_keeps_the_same_hit_after_reflow() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    setup(&mut host).await;
    let inline = draw(&mut host);
    assert!(inline.contains("Ctrl+X O inspect"), "{inline}");
    open(&mut host).await;
    assert!(draw(&mut host).contains("/ Find"));
    key(&mut host, KeyCode::PageDown).await;
    assert!(draw(&mut host).contains("step 018"));
    key(&mut host, KeyCode::PageUp).await;
    assert!(draw(&mut host).contains("COMPILER_START"));
    let altgr = |ch| {
        Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ))
    };
    host.handle_platform_event(altgr('/'), true).await;
    assert!(!current(&host).finding);
    key(&mut host, KeyCode::Char('/')).await;
    for ch in "łą".chars() {
        host.handle_platform_event(altgr(ch), true).await;
    }
    // Ordinary ASCII letter shortcuts stay distinct from AltGr text.
    host.handle_platform_event(altgr('k'), true).await;
    assert_eq!(current(&host).query.as_str(), "łą");
    for ch in "ka".chars() {
        key(&mut host, KeyCode::Char(ch)).await;
    }
    assert_eq!(current(&host).query.as_str(), "łąka");
    assert_eq!(current(&host).count, 92);
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Char('/')).await;
    host.handle_terminal_event(Event::Paste("ŁĄKA".into()))
        .await;
    assert_eq!(current(&host).count, 92);
    assert!(draw(&mut host).contains("1/92"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::SHIFT,
    )))
    .await;
    let last = fork_picker::draw(&mut host, 31, 10);
    assert!(
        last.contains("92/92") && last.contains("step 091"),
        "{last}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("1/92"));
    host.handle_terminal_event(Event::Paste("\n!bad".into()))
        .await;
    assert!(current(&host).invalid);
    assert_eq!(current(&host).query.as_str(), "ŁĄKA");
    key(&mut host, KeyCode::Esc).await;
    assert!(!current(&host).finding);
    host.handle_terminal_event(Event::Paste("q/exit\n".into()))
        .await;
    assert!(current(&host).query.is_empty());
    key(&mut host, KeyCode::Char('/')).await;
    host.handle_terminal_event(Event::Paste("last_diagnostic".into()))
        .await;
    assert!(draw(&mut host).contains("LAST_DIAGNOSTIC"));
    let private = format!("{:?}", host.state.overlay);
    assert!(!private.contains("last_diagnostic") && !private.contains("COMPILER_START"));
    let tiny = fork_picker::draw(&mut host, 15, 5);
    assert!(tiny.contains("Resize") && !tiny.contains("LAST_DIAGNOSTIC"));
    let restored = fork_picker::draw(&mut host, 43, 15);
    assert!(restored.contains("LAST_DIAGNOSTIC"), "{restored}");
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "Unsent, stay here");
    assert!(host.state.overlay.is_none() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn palette_uses_the_last_painted_tool_and_explicit_selection_wins_even_with_reused_call_ids()
{
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    append(&host, "repeat", "first result".into(), true);
    append(&host, "repeat", "second result".into(), true);
    host.load_session(host.session_id).await;
    host.state.composer.set_text("stay here");
    draw(&mut host);
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("inspect tool output".into()))
        .await;
    let palette = draw(&mut host);
    assert!(palette.contains("Inspect tool output"), "{palette}");
    key(&mut host, KeyCode::Enter).await;
    let latest = draw(&mut host);
    assert!(
        latest.contains("second result") && !latest.contains("first result"),
        "{latest}"
    );
    key(&mut host, KeyCode::Esc).await;
    host.state.select_next_tool();
    assert_eq!(host.state.selected_tool, Some(1));
    host.state.select_prev_tool();
    assert_eq!(host.state.selected_tool, Some(0));
    host.state.view.f11_leader = true;
    draw(&mut host);
    key(&mut host, KeyCode::F(11)).await;
    key(&mut host, KeyCode::Char('o')).await;
    let first = draw(&mut host);
    assert!(
        first.contains("first result") && !first.contains("second result"),
        "{first}"
    );
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "stay here");
    assert_eq!(host.state.selected_tool, Some(0));
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn quiet_hidden_incomplete_or_stale_frames_cannot_open_or_retarget_a_viewer() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    setup(&mut host).await;
    assert!(!host.state.can_inspect_output());
    draw(&mut host);
    assert!(host.state.can_inspect_output());
    host.handle_terminal_event(Event::Resize(66, 15)).await;
    assert!(!host.state.can_inspect_output());
    draw(&mut host);
    assert!(host.state.can_inspect_output());
    host.state.view.hide_tool_details = true;
    open(&mut host).await;
    assert!(host.state.overlay.is_none());
    draw(&mut host);
    assert!(!host.state.can_inspect_output());
    host.state.view.hide_tool_details = false;
    host.state.mini_replay = Some(8);
    host.state.mini_quiet = true;
    draw(&mut host);
    assert!(!host.state.can_inspect_output());
    host.state.mini_inspect = true;
    draw(&mut host);
    assert!(host.state.can_inspect_output());
    let effect = host.state.request_tool_output().pop().unwrap();
    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
        panic!("tool")
    };
    card.output.push_str("\nreplaced");
    host.execute_effect(effect).await;
    assert!(host.state.overlay.is_none());
    draw(&mut host);
    open(&mut host).await;
    assert!(host.state.displayed_tool_output().is_some());
    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
        panic!("tool")
    };
    card.call_id = "other".into();
    assert!(host.state.displayed_tool_output().is_none());
    key(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
        panic!("tool")
    };
    card.status = crate::tui::state::ToolStatus::Running;
    draw(&mut host);
    assert!(!host.state.can_inspect_output());
    assert_eq!(host.state.composer.text(), "Unsent, stay here");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn owner_history_policy_limits_and_protected_text_are_rechecked_before_display() {
    let provider = MockAnthropic::start().await;
    for scenario in [
        "denied",
        "archived",
        "unsafe",
        "protected",
        "oversized",
        "too_many_lines",
        "invisible",
        "joined",
        "filtered",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if scenario == "denied" {
            fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let output = match scenario {
            "unsafe" => "start\nbad\u{202e}line".to_owned(),
            "protected" => "special\ntui-test-key".to_owned(),
            "oversized" => "x".repeat(128 * 1024 + 1),
            "too_many_lines" => "x\n".repeat(8192),
            "invisible" => "first\u{200b}last".to_owned(),
            "joined" => "tui-test\n-key".to_owned(),
            "filtered" => "start\nAuthorization: PRIVATE_SENTINEL\nend".to_owned(),
            _ => lines(),
        };
        append(&host, "build", output, false);
        let source = host.session_id;
        host.load_session(source).await;
        host.state.composer.set_text("private draft");
        draw(&mut host);
        if scenario == "archived" {
            host.runtime
                .repository
                .set_session_archived(source, true)
                .unwrap();
        }
        open(&mut host).await;
        if scenario == "filtered" {
            let screen = draw(&mut host);
            assert!(
                screen.contains("[private line omitted]") && !screen.contains("PRIVATE_SENTINEL"),
                "{screen}"
            );
            key(&mut host, KeyCode::Char('/')).await;
            host.state.handle_paste("PRIVATE_SENTINEL");
            assert_eq!(current(&host).count, 0);
            host.runtime
                .repository
                .set_session_archived(source, true)
                .unwrap();
            key(&mut host, KeyCode::PageDown).await;
        }
        assert!(host.state.overlay.is_none(), "{scenario}");
        assert_eq!(host.state.composer.text(), "private draft");
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn wide_graphemes_wrap_losslessly_and_manual_scrolling_survives_resizing_a_search() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let text = format!("{}début ŁĄKA{}", "画".repeat(5009), "界".repeat(121));
    append(&host, "build", text.clone(), true);
    host.load_session(host.session_id).await;
    draw(&mut host);
    open(&mut host).await;
    key(&mut host, KeyCode::Char('/')).await;
    host.handle_terminal_event(Event::Paste("DÉBUT łąka".into()))
        .await;
    let screen = fork_picker::draw(&mut host, 22, 10);
    assert!(
        screen.contains("1/1") && screen.contains("ŁĄKA"),
        "{screen}"
    );
    let menu = current(&host);
    let hit = menu.hit.as_ref().unwrap();
    assert_eq!(&text[hit.clone()], "début ŁĄKA");
    assert_eq!(
        menu.rows
            .iter()
            .filter(|row| row.start < hit.end && row.end > hit.start)
            .count(),
        2
    );
    assert_eq!(
        menu.rows
            .iter()
            .map(|row| &menu.body[row.clone()])
            .collect::<String>(),
        text
    );
    key(&mut host, KeyCode::Home).await;
    let start = fork_picker::draw(&mut host, 28, 12);
    assert_eq!(current(&host).top, 0);
    // The backend includes a continuation cell for each wide grapheme.
    let menu = current(&host);
    assert_eq!(&menu.body[menu.rows[0].clone()], "画".repeat(13));
    assert!(
        start.contains("画 画") && !start.contains("ŁĄKA"),
        "{start}"
    );
    host.handle_terminal_event(Event::Paste("\u{200b}".into()))
        .await;
    assert!(current(&host).invalid);
    assert_eq!(current(&host).query.as_str(), "DÉBUT łąka");
    key(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("ŁĄKA"));
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn only_an_exact_live_pair_can_authorize_full_output() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    for case in ["missing", "owner", "name", "duplicate", "late", "exact"] {
        let message_id = Uuid::new_v4();
        let start = AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: case.into(),
            name: "bash".into(),
            arguments: serde_json::json!({}),
        };
        if case == "duplicate" {
            host.handle_agent_event(start.clone());
        }
        if case != "missing" {
            host.handle_agent_event(start);
        }
        let finish = AgentEvent::ToolCallCompleted {
            session_id,
            message_id: if case == "owner" {
                Uuid::new_v4()
            } else {
                message_id
            },
            call_id: case.into(),
            name: if case == "name" { "other" } else { "bash" }.into(),
            output: lines(),
            is_error: true,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: vec![],
        };
        if case == "late" {
            host.handle_agent_event(finish.clone());
        }
        host.handle_agent_event(finish);
        assert!(draw(&mut host).contains("more output lines"));
        open(&mut host).await;
        if case == "exact" {
            assert!(host.state.displayed_tool_output().is_some());
            assert!(draw(&mut host).contains("COMPILER_START"));
            key(&mut host, KeyCode::End).await;
            assert!(draw(&mut host).contains("LAST_DIAGNOSTIC"));
            key(&mut host, KeyCode::Esc).await;
        } else {
            assert!(host.state.overlay.is_none(), "{case}");
        }
    }
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn unpaired_legacy_inline_results_remain_inline_only() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let mut message = Message::text(
        host.session_id,
        Role::Assistant,
        "",
        opencode_core::now_millis(),
    );
    message.parts = vec![MessagePart::ToolResult {
        call_id: "legacy".into(),
        name: "bash".into(),
        output: lines(),
        is_error: true,
        cancelled: false,
        exit_code: None,
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: vec![],
    }];
    host.runtime.repository.append_message(&message).unwrap();
    host.load_session(host.session_id).await;
    let inline = draw(&mut host);
    assert!(
        inline.contains("more output lines") && !inline.contains("Ctrl+X O inspect"),
        "{inline}"
    );
    assert!(!host.state.can_inspect_output());
    open(&mut host).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
}

#[test]
fn long_wrapped_and_multiline_outputs_preserve_the_exact_inline_budget() {
    use crate::tui::{
        render::transcript_lines,
        state::{AppState, ToolCard, ToolStatus},
        theme::Theme,
    };
    let theme = Theme::default();
    let width = 96;
    for (output, rows, first) in [
        ("x".repeat((width - 4) * 2048), 2048, "x".repeat(width - 4)),
        (
            "diagnostic 1\r\n".repeat(8191) + "final",
            8192,
            "diagnostic 1".to_owned(),
        ),
    ] {
        let mut state = AppState::new(".");
        let mut card = ToolCard::new("build", "bash", serde_json::Value::Null);
        card.output = output;
        card.expanded = true;
        card.status = ToolStatus::Error;
        card.is_error = true;
        card.truncated = true;
        state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
        let (shown, ranges) = transcript_lines(&state, width, &theme);
        assert_eq!(ranges, [(0, 43)]);
        assert_eq!(shown.len(), 43);
        for line in &shown[1..=40] {
            assert_eq!(line.to_string(), format!("    {first}"));
        }
        assert_eq!(
            shown[41].to_string(),
            format!("    … {} more output lines (view capped)", rows - 40)
        );
        assert_eq!(
            shown[42].to_string(),
            "    … output truncated by the runtime"
        );
    }
}

#[test]
fn capped_plain_rows_match_full_rendering_including_styles_and_hidden_counts() {
    use crate::tui::markdown::{preview_text_block, render_text_block};
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::Span;

    let style = Style::new()
        .fg(Color::Red)
        .bg(Color::Black)
        .add_modifier(Modifier::ITALIC);
    let indent = [
        Span::styled("界", Style::new().fg(Color::Blue)),
        Span::raw("  "),
    ];
    let compare = |text: &str| {
        for prefix in [&[][..], indent.as_slice()] {
            for width in [0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 19, 27, 80] {
                let full = render_text_block(text, width, style, prefix);
                for limit in [0, 1, 3, 40] {
                    let (preview, hidden) = preview_text_block(text, width, style, prefix, limit);
                    let shown = limit.min(full.len());
                    assert_eq!(
                        hidden,
                        full.len() - shown,
                        "width {width}, limit {limit}, {text:?}"
                    );
                    assert_eq!(
                        preview,
                        full[..shown],
                        "width {width}, limit {limit}, {text:?}"
                    );
                    let (tail, earlier) =
                        crate::tui::markdown::preview_text_tail(text, width, style, prefix, limit);
                    assert_eq!(earlier, hidden, "width {width}, limit {limit}, {text:?}");
                    assert_eq!(
                        tail,
                        full[earlier..],
                        "width {width}, limit {limit}, {text:?}"
                    );
                }
            }
        }
    };
    for text in [
        "",
        "\n",
        "\r\n\r",
        "     ",
        " \t\n  alpha  beta  \n",
        " a b c d  last",
        "  abcdefghij\n         xx  ",
        "界 界界界    画 \n",
        "e\u{301}\u{3000}界 a\u{301}   \u{301} b",
        "\u{301}\u{301}\u{301}  ab",
        "X\u{80}Y\u{7f}\r\nZ\u{1b}[31m warning",
        "\tالف\u{200c}ب 👩‍🔬🇵🇱 × 1️⃣",
    ] {
        compare(text);
    }

    // Mix boundaries that a per-character split can accidentally separate.
    let pieces = [
        "ab",
        " ",
        "  ",
        "c",
        "\t",
        "\u{1b}",
        "\r",
        "\n",
        "\u{200b}",
        "\u{3000}",
        "\u{301}",
        "℮",
        "日",
        "🇨",
        "👩‍🔬",
        "⚙️",
    ];
    let mut seed = 773_u32;
    for _ in 0..48 {
        let mut mixed = String::new();
        for _ in 0..24 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            mixed.push_str(pieces[(seed >> 28) as usize]);
        }
        compare(&mixed);
    }
}

#[test]
fn large_tool_argument_headers_repaint_without_changing_inputs_or_ranges() {
    use crate::tui::{
        render::transcript_lines,
        state::{AppState, ToolCard, ToolStatus},
        theme::Theme,
    };
    let mut state = AppState::new(".");
    let theme = Theme::default();
    let payload = "x".repeat(256 * 1024);
    for (name, args) in [
        ("write", json!({"path":"one.rs","content":payload})),
        (
            "edit",
            json!({"path":"two.rs","old_string":payload,"new_string":payload}),
        ),
        ("apply_patch", json!({"patchText":payload})),
        ("subagent", json!({"prompt":payload,"agent":"explore"})),
    ] {
        let mut card = ToolCard::new(name, name, args);
        card.status = ToolStatus::Completed;
        state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    }
    for _ in 0..8 {
        let (lines, ranges) = transcript_lines(&state, 96, &theme);
        assert_eq!(ranges, [(0, 1), (2, 3), (4, 5), (6, 7)]);
        assert!(lines.iter().all(|line| line.width() <= 96));
        for (ordinal, (start, _)) in ranges.into_iter().enumerate() {
            assert!(lines[start]
                .to_string()
                .contains(&state.tool_card(ordinal).unwrap().name));
        }
    }
    assert_eq!(state.tool_card(0).unwrap().arguments["content"], payload);
    assert_eq!(state.tool_card(1).unwrap().arguments["old_string"], payload);
    assert_eq!(state.tool_card(1).unwrap().arguments["new_string"], payload);
    assert_eq!(state.tool_card(2).unwrap().arguments["patchText"], payload);
    assert_eq!(state.tool_card(3).unwrap().arguments["prompt"], payload);
}

#[test]
fn tool_labels_only_consider_known_direct_fields_and_never_render_body_text() {
    use crate::tui::state::ToolCard;
    let label = |name: &str, args| ToolCard::new("call", name, args).arguments_summary();
    for (name, fields, expected) in [
        ("read", json!({"path":"src/β.rs", "offset":3}), "src/β.rs"),
        ("read", json!({"path":"./src/lib.rs"}), "./src/lib.rs"),
        ("list", json!({"path":"."}), "."),
        (
            "write",
            json!({"path":"dst.rs", "content":"青🙂"}),
            "dst.rs · 7 B",
        ),
        (
            "edit",
            json!({"path":"dst.rs","oldString":"blue","newString":"青"}),
            "dst.rs · 4 → 3 B",
        ),
        (
            "edit",
            json!({"path":"a", "old_string":"one","new_string":""}),
            "a · 3 → 0 B",
        ),
        (
            "edit",
            json!({"path":"a", "old_string":"one","oldString":"two","new_string":"x"}),
            "a",
        ),
        ("apply_patch", json!({"patch":"PRIVATE"}), "7 B"),
        ("apply_patch", json!({"patchText":"PRIVATE"}), "7 B"),
        (
            "glob",
            json!({"pattern":"src/**/*.rs", "path":"src","ignore":["PRIVATE"]}),
            "src/**/*.rs",
        ),
        (
            "grep",
            json!({"pattern":"Worker", "case_sensitive":true,"cursor":"PRIVATE"}),
            "Worker",
        ),
        (
            "list",
            json!({"path":"nested dir", "depth":3, "PRIVATE":{"command":"PRIVATE"}}),
            "nested dir",
        ),
    ] {
        assert_eq!(label(name, fields), expected);
    }
    for (name, args) in [
        (
            "subagent",
            json!({"prompt":"PRIVATE", "description":"PRIVATE", "path":"PRIVATE"}),
        ),
        ("subtask", json!({"command":"PRIVATE"})),
        (
            "session_control",
            json!({"action":"prompt","text":"PRIVATE"}),
        ),
        ("mcp_custom", json!({"path":"PRIVATE"})),
        ("request_secret", json!({"name":"PRIVATE","hint":"PRIVATE"})),
        ("question", json!({"questions":[{"header":"PRIVATE"}]})),
        ("bash", json!({"command":"env NAME=PRIVATE"})),
        ("webfetch", json!({"url":"https://user:PRIVATE@local/"})),
        ("read", json!({"path":{"path":"PRIVATE"}})),
        (
            "write",
            json!({"path":["PRIVATE"],"content":{"raw":"PRIVATE"}}),
        ),
        (
            "apply_patch",
            json!({"patchText":"PRIVATE","patch":"PRIVATE"}),
        ),
        ("grep", json!({"options":{"pattern":"PRIVATE"}})),
        ("read", json!(["PRIVATE",{"path":"PRIVATE"}])),
        ("read", json!("PRIVATE")),
        ("edit", json!(null)),
    ] {
        assert!(label(name, args).is_empty(), "{name}");
    }
    let mut many = json!({"path":"PRIVATE"});
    for i in 0..64 {
        many[format!("extra{i}")] = json!("PRIVATE");
    }
    assert!(label("read", many).is_empty());
    for unsafe_label in [
        "abc\u{1b}[31m",
        "abc\u{009b}",
        "abc\nend",
        "x\u{2066}spoof",
        "x\u{202e}spoof",
        r"literal\u001b",
        r"a\x1b[31m",
        "src/a%0a",
        "\u{200b}a",
        "a?x=1",
        "s@host",
        "https://bad",
        "/root/name",
        "a/../b",
        ".env.local",
        "src/.ssh/config",
        "keys/client.pem",
        "a/API_KEY",
        "sk-private",
        "github_pat_fake",
        "Bearer private",
    ] {
        for (tool, field) in [("read", "path"), ("grep", "pattern")] {
            assert!(
                label(tool, json!({(field):unsafe_label})).is_empty(),
                "{tool} {unsafe_label:?}"
            );
        }
    }
}

#[test]
fn checked_tool_labels_keep_the_status_and_clip_at_whole_graphemes() {
    use crate::tui::{
        render::transcript_lines,
        state::{ToolCard, ToolStatus},
        theme::Theme,
    };
    let theme = Theme::default();
    let row = |path: &str, width| {
        let mut state = AppState::new(".");
        let mut card = ToolCard::new("call", "read", json!({"path":path}));
        card.status = ToolStatus::Error;
        state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
        transcript_lines(&state, width, &theme).0.remove(0)
    };
    let path = "a👩‍🔬e\u{301}界●abc.rs";
    let fixed = row("", 96).width();
    for (room, suffix) in [
        (2, ""),
        (3, " a…"),
        (4, " a👩‍🔬…"),
        (5, " a👩‍🔬e\u{301}…"),
        (6, " a👩‍🔬e\u{301}…"),
        (7, " a👩‍🔬e\u{301}界…"),
    ] {
        let width = fixed + 1 + room;
        let line = row(path, width);
        assert!(line.width() <= width);
        assert!(
            line.to_string()
                .ends_with(&format!("read{suffix} · failed")),
            "{line:?}"
        );
        assert_eq!(line.spans.last().unwrap().style.fg, Some(theme.error));
        if !suffix.is_empty() {
            assert!(line
                .spans
                .iter()
                .any(|s| s.content == suffix && s.style.fg == Some(theme.muted)));
        }
    }
    assert!(row(path, 96).to_string().contains(path));
    assert!(row(&"a".repeat(160), 180)
        .to_string()
        .contains(&format!("read {}… · failed", "a".repeat(71))));
}

#[tokio::test]
async fn live_and_replayed_argument_checks_are_lazy_bounded_and_closed_without_a_profile() {
    use crate::tui::{editor, render::transcript_lines, theme::Theme};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let session = host.runtime.repository.get_session(id).unwrap().unwrap();
    let reads = std::cell::Cell::new(0);
    let synthetic = "FAKEunmarked42";
    let guard = || {
        reads.set(reads.get() + 1);
        Some(editor::ProtectedValues::from_values(vec![
            synthetic.to_owned(),
            "opaque-value".to_owned(),
        ]))
    };
    let call = |name: &str, args| AgentEvent::ToolCallStarted {
        session_id: id,
        message_id: Uuid::new_v4(),
        call_id: Uuid::new_v4().to_string(),
        name: name.into(),
        arguments: args,
    };
    let state = &mut host.state;
    for name in [
        "subagent",
        "subtask",
        "bash",
        "webfetch",
        "request_secret",
        "question",
        "todowrite",
        "mcp_custom",
        "apply_patch",
    ] {
        state.apply_event_with(&call(name, json!({"path":"PRIVATE"})), guard);
        assert!(state
            .tool_card(state.tool_count() - 1)
            .unwrap()
            .arguments_summary()
            .is_empty());
    }
    for path in [
        format!("{}{synthetic}", "a".repeat(509)),
        "control\u{1b}".to_owned(),
    ] {
        state.apply_event_with(&call("read", json!({"path":path})), guard);
        assert!(state
            .tool_card(state.tool_count() - 1)
            .unwrap()
            .arguments_summary()
            .is_empty());
    }
    state.view.hide_tool_details = true;
    state.apply_event_with(&call("read", json!({"path":"spec.rs"})), guard);
    state.view.hide_tool_details = false;
    state.mini_quiet = true;
    state.mini_replay = Some(2);
    state.apply_event_with(&call("read", json!({"path":"quiet.rs"})), guard);
    state.mini_quiet = false;
    state.mini_replay = None;
    let mut other = call("read", json!({"path":"other.rs"}));
    if let AgentEvent::ToolCallStarted { session_id, .. } = &mut other {
        *session_id = Uuid::new_v4();
    }
    state.apply_event_with(&other, guard);
    assert_eq!(reads.get(), 0);
    let blocked = format!("{}{synthetic}.rs", "b".repeat(66));
    state.apply_event_with(&call("read", json!({"path":blocked})), guard);
    assert_eq!(reads.get(), 1);
    assert!(state
        .tool_card(state.tool_count() - 1)
        .unwrap()
        .arguments_summary()
        .is_empty());
    state.apply_event_with(&call("read", json!({"path":"safe.rs"})), guard);
    assert_eq!(
        state
            .tool_card(state.tool_count() - 1)
            .unwrap()
            .arguments_summary(),
        "safe.rs"
    );
    assert_eq!(reads.get(), 2);
    state.apply_event_with(&call("list", json!({"path":"safe"})), || None);
    assert!(state
        .tool_card(state.tool_count() - 1)
        .unwrap()
        .arguments_summary()
        .is_empty());

    let mut row = Message::text(id, Role::Assistant, "", opencode_core::now_millis());
    row.parts = vec![MessagePart::tool_call(
        "a",
        "bash",
        json!({"command":"PRIVATE"}),
    )];
    state.begin_session_with(&session, std::slice::from_ref(&row), guard);
    assert_eq!(reads.get(), 2);
    row.parts.extend([
        MessagePart::tool_call(
            "b",
            "write",
            json!({"path":"lib.rs","content":"NEVER_PRINT"}),
        ),
        MessagePart::tool_call("c", "grep", json!({"pattern":blocked})),
        MessagePart::tool_call("d", "read", json!({"path":"src/lib.rs"})),
        MessagePart::tool_call("e", "read", json!({"path":"./b3BhcXVlLXZhbHVl.log"})),
    ]);
    state.begin_session_with(&session, std::slice::from_ref(&row), guard);
    assert_eq!(reads.get(), 3);
    assert_eq!(
        state.tool_card(1).unwrap().arguments_summary(),
        "lib.rs · 11 B"
    );
    assert!(state.tool_card(2).unwrap().arguments_summary().is_empty());
    assert_eq!(
        state.tool_card(3).unwrap().arguments_summary(),
        "src/lib.rs"
    );
    assert!(state.tool_card(4).unwrap().arguments_summary().is_empty());
    for width in [36, 58, 73, 99, 180] {
        let (lines, _) = transcript_lines(state, width, &Theme::default());
        let screen = lines.iter().map(ToString::to_string).collect::<String>();
        assert!(
            !screen.contains("PRIVATE")
                && !screen.contains("NEVER_PRINT")
                && !screen.contains("bbbbbbb")
        );
    }
    assert_eq!(reads.get(), 3);
    let mut foreign = session;
    foreign.workspace_path.push_str(".moved");
    state.begin_session_with(&foreign, &[row], guard);
    assert_eq!(reads.get(), 3);
    assert!(state.tool_card(3).unwrap().arguments_summary().is_empty());
    assert!(provider.turn_requests().is_empty());
}

fn question_events(session_id: Uuid, arguments: Value) -> (AgentEvent, AgentEvent) {
    let message_id = Uuid::new_v4();
    (
        AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "PRIVATE_CALL".into(),
            name: "question".into(),
            arguments,
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "PRIVATE_CALL".into(),
            name: "question".into(),
            // A result can contain arbitrary prose. The broker, never this
            // text, is authoritative about whether a form was skipped.
            output: "PRIVATE_RESULT User has answered your questions".into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: vec![],
        },
    )
}

fn ask_and_resolve(host: &mut Host, args: &Value, case: &str) {
    use opencode_integrations::mcp::{McpFormOrigin, McpTransport};
    let wait = host
        .questions
        .ask(
            host.session_id,
            "PRIVATE_CALL".into(),
            serde_json::from_value(args["questions"].clone()).unwrap(),
        )
        .unwrap();
    pump_question_events(host);
    let modal = host.state.pending_question.as_mut().unwrap();
    modal.submitting = case != "unsubmitted";
    match case {
        "call" => modal.call_id.push('x'),
        "child" => modal.session_id = Uuid::new_v4(),
        "mcp" => {
            modal.mcp = Some(McpFormOrigin {
                server: "private".into(),
                tool: "form".into(),
                transport: McpTransport::StreamableHttp,
            })
        }
        "form" => modal.questions[0].question.push('x'),
        _ => {}
    }
    if case == "answered" {
        let answers = vec![
            QuestionAnswerInput {
                selected: vec![0],
                custom: None
            };
            modal.questions.len()
        ];
        host.questions.answer(wait.id(), &answers).unwrap();
    } else if case == "cancel" {
        assert!(host.questions.abandon(wait.id()));
    } else {
        host.questions.skip(wait.id()).unwrap();
    }
    // The successful completion and broker event use independent channels.
    // Leave the resolved event queued until the caller chooses its order.
}

#[tokio::test]
async fn encoded_question_receipts_require_the_exact_reviewed_prompts_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for matches in [true, false] {
            let f = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(3);
            host.state.busy = true;
            let args = question_args_two();
            let mut rows = args["questions"].clone();
            if !matches {
                rows[0]["question"] = json!("PRIVATE_DIFFERENT_QUESTION");
            }
            let (start, finish) =
                question_events(host.session_id, json!({"questions":rows.to_string()}));
            host.handle_agent_event(start);
            ask_and_resolve(&mut host, &args, "answered");
            pump_question_events(&mut host);
            host.handle_agent_event(finish);
            host.state.busy = false;
            let screen = progress_header(&host.state, 104);
            assert_eq!(screen.contains("2 questions answered"), matches, "{screen}");
            assert!(
                !screen.contains("PRIVATE") && !screen.contains("Which framework"),
                "{screen}"
            );
        }
    }
}

#[tokio::test]
async fn repaired_question_receipts_use_the_live_form_flags_choices_and_owner() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for case in [
            "answered", "skipped", "call", "child", "mcp", "option", "multiple", "custom",
        ] {
            let f = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(3);
            host.state.busy = true;
            let typed = json!({"questions":[
                {"question":"Pick one","multiple":false,"custom":false,"options":[{"label":"PRIVATE_A"}]},
                {"question":"Pick more","multiple":true,"options":[{"label":"PRIVATE_B"},{"label":"C"}]}
            ]});
            let mut raw = typed.clone();
            raw["questions"][0]["options"] =
                json!({"label":if case == "option" {"PRIVATE_X"} else {"PRIVATE_A"}});
            raw["questions"][0]["custom"] = json!(if case == "custom" { "true" } else { "false" });
            raw["questions"][0]["multiple"] = json!("false");
            raw["questions"][1]["multiple"] =
                json!(if case == "multiple" { "false" } else { "true" });
            raw["questions"][1]["options"] = json!(typed["questions"][1]["options"].to_string());
            let (start, finish) = question_events(host.session_id, raw);
            host.handle_agent_event(start);
            ask_and_resolve(&mut host, &typed, case);
            pump_question_events(&mut host);
            host.handle_agent_event(finish);
            host.state.busy = false;
            let screen = progress_header(&host.state, 104);
            assert_eq!(
                screen.contains("2 questions answered"),
                case == "answered",
                "{case}: {screen}"
            );
            assert_eq!(
                screen.contains("2 questions skipped"),
                case == "skipped",
                "{case}: {screen}"
            );
            assert!(
                !screen.contains("PRIVATE") && !screen.contains("Pick"),
                "{screen}"
            );
        }
    }
    provider.shutdown();
}

#[tokio::test]
async fn question_receipt_pairs_the_live_broker_outcome_in_either_order_without_answer_text() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for resolved_first in [false, true] {
            for (case, args, label) in [
                ("answered", question_args_two(), "2 questions answered"),
                ("skipped", question_args_one(), "1 question skipped"),
            ] {
                let f = TuiFixture::new(&provider.base_url);
                let mut host = test_host(&f).await;
                host.state.mini_replay = mini.then_some(3);
                host.state.busy = true;
                let (start, finish) = question_events(host.session_id, args.clone());
                host.handle_agent_event(start);
                ask_and_resolve(&mut host, &args, case);
                if resolved_first {
                    pump_question_events(&mut host);
                } else {
                    host.handle_agent_event(finish.clone());
                }
                assert!(!progress_header(&host.state, 104).contains(label));
                if resolved_first {
                    host.handle_agent_event(finish.clone());
                } else {
                    pump_question_events(&mut host);
                }
                assert!(host.state.pending_question.is_none());
                host.state.busy = false;
                let screen = progress_header(&host.state, 104);
                assert!(
                    screen.contains(label),
                    "{case} {mini} {resolved_first}: {screen}"
                );
                for hidden in [
                    "PRIVATE",
                    "User has answered",
                    "React",
                    "Which",
                    "Runtime",
                    "Billing",
                ] {
                    assert!(!screen.contains(hidden), "{hidden}: {screen}");
                }
                for width in 16..68 {
                    let view = progress_header(&host.state, width);
                    if view.contains("1 ques") || view.contains("2 ques") {
                        assert!(view.contains(label), "{view}");
                    }
                }
                host.state.view.hide_tool_details = true;
                assert!(!progress_header(&host.state, 104).contains(label));
                host.state.view.hide_tool_details = false;
                if mini {
                    host.state.mini_quiet = true;
                    assert!(!progress_header(&host.state, 104).contains(label));
                    host.state.mini_quiet = false;
                }
                host.state.worker_parent = Some(Uuid::new_v4());
                assert!(!progress_header(&host.state, 104).contains(label));
                host.state.worker_parent = None;
                let path = host.state.workspace_root.clone();
                host.state.workspace_root.push("other");
                assert!(!progress_header(&host.state, 104).contains(label));
                host.state.workspace_root = path;
                assert!(progress_header(&host.state, 104).contains(label));
                host.handle_agent_event(finish);
                assert!(!progress_header(&host.state, 104).contains(label));
            }
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn question_receipt_rejects_untrusted_stale_interrupted_and_ambiguous_successes() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let owner = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    for case in [
        "no_form",
        "call",
        "child",
        "form",
        "unsubmitted",
        "mcp",
        "cancel",
        "interrupted",
        "duplicate",
        "epoch",
        "error",
        "truncated",
        "wrong_owner",
        "same_call",
        "late_duplicate",
    ] {
        host.state.begin_session(&owner, &[]);
        host.state.busy = true;
        let args = question_args_two();
        let (start, mut finish) = question_events(host.session_id, args.clone());
        host.handle_agent_event(start.clone());
        match case {
            "duplicate" => host.handle_agent_event(start.clone()),
            "interrupted" => host.state.cancelling = true,
            "epoch" => host.state.transcript_epoch += 1,
            "same_call" => {
                let mut other = start.clone();
                if let AgentEvent::ToolCallStarted { message_id, .. } = &mut other {
                    *message_id = Uuid::new_v4();
                }
                host.handle_agent_event(other);
            }
            _ => {}
        }
        if case != "no_form" {
            ask_and_resolve(&mut host, &args, case);
            pump_question_events(&mut host);
        }
        if let AgentEvent::ToolCallCompleted {
            message_id,
            is_error,
            truncated,
            ..
        } = &mut finish
        {
            *is_error = case == "error";
            *truncated = case == "truncated";
            if case == "wrong_owner" {
                *message_id = Uuid::new_v4();
            }
        }
        host.handle_agent_event(finish);
        if case == "late_duplicate" {
            host.handle_agent_event(start);
        }
        host.state.cancelling = false;
        let screen = progress_header(&host.state, 110);
        assert!(
            !screen.contains("questions skipped") && !screen.contains("questions answered"),
            "{case}: {screen}"
        );
    }
    // Replayed prose has no live broker outcome, even when it looks native.
    let history = [
        Message::new(
            host.session_id,
            Role::Assistant,
            vec![MessagePart::tool_call("a", "question", question_args_two())],
            1,
        ),
        Message::new(
            host.session_id,
            Role::Tool,
            vec![MessagePart::tool_result(
                "a",
                "question",
                "User has answered your questions: ...",
                false,
                false,
            )],
            2,
        ),
    ];
    host.state.begin_session(&owner, &history);
    let view = progress_header(&host.state, 110);
    assert!(
        view.contains("question")
            && !view.contains("questions answered")
            && !view.contains("questions skipped"),
        "{view}"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn progress_call(name: &str) -> (AppState, Uuid, Uuid) {
    let mut state = AppState::new(".");
    let session = Uuid::new_v4();
    let message = Uuid::new_v4();
    state.session_id = Some(session);
    state.busy = true;
    start_progress(&mut state, session, message, name);
    (state, session, message)
}

fn start_progress(state: &mut AppState, session: Uuid, message: Uuid, name: &str) {
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: session,
        message_id: message,
        name: name.into(),
        call_id: "measure".into(),
        arguments: json!({"unreviewed":"PRIVATE_ARGUMENT"}),
    });
}

fn update_progress(state: &mut AppState, session: Uuid, delta: &str) {
    state.apply_event(&AgentEvent::ToolCallProgress {
        session_id: session,
        call_id: "measure".into(),
        delta: delta.into(),
    });
}

fn progress_header(state: &AppState, width: usize) -> String {
    use crate::tui::{render::transcript_lines, theme::Theme};
    transcript_lines(state, width, &Theme::default())
        .0
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn collapsed_mcp_progress_tracks_only_the_latest_whole_live_sample() {
    for mini in [false, true] {
        let (mut state, session, _) = progress_call("fixture_scan");
        state.mini_replay = mini.then_some(20);
        update_progress(&mut state, session, "MCP progress · 25%");
        let first = progress_header(&state, 90);
        assert!(
            first.contains("fixture_scan · running ") && first.contains("s · MCP 25%"),
            "{first}"
        );
        assert!(!first.contains("PRIVATE_ARGUMENT"));
        assert!(!state.tool_card(0).unwrap().expanded);
        update_progress(&mut state, session, " → 100%");
        let next = progress_header(&state, 90);
        assert!(next.contains("MCP 100%") && next.contains("running") && !next.contains("25%"));
        update_progress(&mut state, session, "\nMCP progress · 0.05");
        let count = progress_header(&state, 90);
        assert!(
            count.contains("MCP 0.05") && !count.contains('%'),
            "{count}"
        );
        update_progress(&mut state, session, " → 1000000000000");
        assert!(progress_header(&state, 90).contains("MCP 1000000000000"));
        let narrow = progress_header(&state, 34);
        assert!(narrow.contains("running ") && narrow.contains('s') && !narrow.contains("MCP"));
        assert!(narrow
            .lines()
            .all(|row| ratatui::text::Line::raw(row).width() <= 34));
        state.view.hide_tool_details = true;
        assert!(!progress_header(&state, 90).contains("MCP"));
        state.view.hide_tool_details = false;
        state.mini_quiet = mini;
        assert_eq!(progress_header(&state, 90).contains("MCP"), !mini);
        state.mini_quiet = false;
        state.toggle_latest_tool();
        let expanded = progress_header(&state, 90);
        assert!(expanded.contains("MCP progress · 25% → 100%"));
        assert!(!expanded.contains(" · MCP 1000000000000"));
        let actual = state.tool_card(0).unwrap();
        assert_eq!(
            actual.progress,
            "MCP progress · 25% → 100%\nMCP progress · 0.05 → 1000000000000"
        );
    }
}

#[test]
fn collapsed_mcp_progress_refuses_spoofed_unbounded_or_fragmented_reports() {
    for bad in [
        "0% PRIVATE_MESSAGE",
        "100%\u{1b}[0m",
        "25%\nPRIVATE_MESSAGE",
        "101%",
        "-1%",
        "1.1%",
        "07%",
        "+1",
        "-0",
        "1.00",
        ".1",
        "1.",
        "00",
        "1.201",
        "1.2.3",
        "1e-1",
        "1e7",
        "1000000000000.01",
        "1000000000001",
        "１２",
        "1 → 25%",
        "1\nMCP progress · 25%",
    ] {
        let (mut state, session, _) = progress_call("fixture_scan");
        update_progress(&mut state, session, &format!("MCP progress · {bad}"));
        let row = progress_header(&state, 90);
        assert!(
            !row.contains("MCP") && !row.contains("PRIVATE_MESSAGE"),
            "{bad:?} {row}"
        );
        update_progress(&mut state, session, " → 50%");
        assert!(!progress_header(&state, 90).contains("MCP"));
    }
    for (name, deltas) in [
        ("bash", vec!["MCP progress · 45%"]),
        ("_bad", vec!["MCP progress · 45%"]),
        ("bad_", vec!["MCP progress · 45%"]),
        ("bad_\u{1b}", vec!["MCP progress · 45%"]),
        ("fixture_scan", vec![" → 45%"]),
        ("fixture_scan", vec!["", " → 45%"]),
        ("fixture_scan", vec!["MCP progress · 1", "00%"]),
        (
            "fixture_scan",
            vec!["MCP progress · 25%", "PRIVATE_MESSAGE"],
        ),
        (
            "fixture_scan",
            vec!["MCP progress · 25%", "MCP progress · 50%"],
        ),
    ] {
        let (mut state, session, _) = progress_call(name);
        for delta in deltas {
            update_progress(&mut state, session, delta);
        }
        let row = progress_header(&state, 90);
        assert!(
            !row.contains("MCP") && !row.contains("PRIVATE_MESSAGE"),
            "{row}"
        );
    }
    let (mut state, session, _) = progress_call("fixture_scan");
    update_progress(&mut state, session, "\nMCP progress · 0");
    for count in 1..10 {
        update_progress(&mut state, session, &format!(" → {count}"));
    }
    assert!(progress_header(&state, 90).contains("MCP 9"));
    update_progress(&mut state, session, " → 10");
    assert!(!progress_header(&state, 90).contains("MCP"));
    let (mut state, session, _) = progress_call("fixture_scan");
    update_progress(&mut state, session, "MCP progress · 1");
    for round in 2..=4 {
        update_progress(&mut state, session, &format!("\nMCP progress · {round}"));
        assert!(progress_header(&state, 90).contains(&format!("MCP {round}")));
    }
    update_progress(&mut state, session, "\nMCP progress · 5");
    assert!(!progress_header(&state, 90).contains("MCP"));
}

#[test]
fn collapsed_mcp_progress_needs_one_live_owner_and_ends_with_that_call() {
    let (mut state, session, message) = progress_call("fixture_scan");
    let other = Uuid::new_v4();
    update_progress(&mut state, other, "MCP progress · 3%");
    assert!(state.tool_card(0).unwrap().progress.is_empty());
    update_progress(&mut state, session, "MCP progress · 40%");
    assert!(progress_header(&state, 90).contains("MCP 40%"));
    state.session_id = Some(other);
    assert!(!progress_header(&state, 90).contains("MCP"));
    update_progress(&mut state, other, " → 55%");
    assert_eq!(state.tool_card(0).unwrap().progress, "MCP progress · 40%");
    state.session_id = Some(session);
    state.cancelling = true;
    assert!(!progress_header(&state, 90).contains("MCP"));
    state.cancelling = false;
    state.busy = false;
    assert!(!progress_header(&state, 90).contains("MCP"));
    state.busy = true;
    state.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: session,
        message_id: message,
        call_id: "measure".into(),
        name: "fixture_scan".into(),
        output: "ok".into(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: vec![],
    });
    update_progress(&mut state, session, "MCP progress · 50%");
    assert!(state.tool_card(0).unwrap().progress.is_empty());
    assert!(!progress_header(&state, 90).contains("MCP"));

    let (mut state, session, _) = progress_call("fixture_scan");
    update_progress(&mut state, session, "MCP progress · 30%");
    start_progress(&mut state, session, Uuid::new_v4(), "other_tool");
    assert!(!progress_header(&state, 90).contains("MCP"));
    update_progress(&mut state, session, "MCP progress · 72%");
    assert!(state.tool_card(1).unwrap().progress.is_empty());
    assert!(!progress_header(&state, 90).contains("MCP"));
    state.finish_turn_with_error("stopped");
    update_progress(&mut state, session, "MCP progress · 88%");
    for card in 0..2 {
        assert!(state.tool_card(card).unwrap().progress.is_empty());
    }
    assert!(!progress_header(&state, 90).contains("MCP"));
}

#[tokio::test]
async fn collapsed_mcp_progress_follows_its_own_live_tab_until_interruption() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let row = host
        .runtime
        .repository
        .get_session(session)
        .unwrap()
        .unwrap();
    host.job_seq = 1;
    host.active_job = Some(1);
    host.turn_runner = Some(host.runner.clone());
    host.state.live_tab_job = Some(1);
    host.state.busy = true;
    host.state.turn_finished_seen = false;
    start_progress(&mut host.state, session, Uuid::new_v4(), "fixture_scan");
    update_progress(&mut host.state, session, "MCP progress · 10%");
    assert!(progress_header(&host.state, 90).contains("MCP 10%"));

    host.change_live_tab(None).unwrap();
    let visible = host.session_id;
    assert_ne!(session, visible);
    let hidden = host.live_tabs.get_mut(&session).unwrap();
    hidden.handle_agent_event(AgentEvent::ToolCallProgress {
        session_id: session,
        call_id: "measure".into(),
        delta: " → 82%".into(),
    });
    assert!(progress_header(&hidden.state, 90).contains("MCP 82%"));
    assert!(!progress_header(&host.state, 90).contains("MCP"));
    host.change_live_tab(Some(&row)).unwrap();
    let restored = progress_header(&host.state, 90);
    assert!(restored.contains("MCP 82%") && !restored.contains("10%"));
    host.handle_agent_event(AgentEvent::TurnFinished {
        session_id: session,
        steps: 1,
        reason: TurnStopReason::Cancelled,
    });
    let stopped = progress_header(&host.state, 90);
    assert!(stopped.contains("Outcome unknown") && !stopped.contains("MCP"));
    assert!(host.state.tool_card(0).unwrap().progress.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn shell_progress_requires_one_live_visible_launch_and_respects_review_settings() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nshell = \"allow\"\n");
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.rename_session(session, "named".into());
    #[cfg(windows)]
    let command = r#"powershell.exe -NoProfile -NonInteractive -Command "Write-Output PRIVATE_SAMPLE; Start-Sleep -Seconds 30""#;
    #[cfg(not(windows))]
    let command = "printf PRIVATE_SAMPLE; sleep 30";
    provider.queue(tool_use_sse(
        "measure",
        "bash",
        &json!({"command":command,"timeout_ms":45000,"yield_ms":30000}),
    ));
    submit_draft(&mut host, "measure").await;
    let label = "output <1 KiB";
    tokio::time::timeout(Duration::from_secs(12), async {
        while host.state.foreground_shells().next().is_none() {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
        while !progress_header(&host.state, 90).contains(label) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("yielded foreground output did not reach the private row");
    let state = &mut host.state;
    let full = progress_header(state, 90);
    assert!(
        full.contains("bash · running") && !full.contains("PRIVATE_SAMPLE"),
        "{full}"
    );
    let narrow = progress_header(state, 33);
    assert!(
        narrow.contains("running") && !narrow.contains("output"),
        "{narrow}"
    );
    state.view.hide_tool_details = true;
    assert!(!progress_header(state, 90).contains(label));
    state.view.hide_tool_details = false;
    state.mini_replay = Some(20);
    assert!(progress_header(state, 90).contains(label));
    state.mini_quiet = true;
    assert!(!progress_header(state, 90).contains(label));
    state.mini_quiet = false;
    state.mini_replay = None;
    state.toggle_latest_tool();
    let details = progress_header(state, 90);
    assert!(
        details.contains("Running in foreground")
            && !details.contains(label)
            && !details.contains("PRIVATE_SAMPLE")
    );
    state.toggle_latest_tool();
    state.cancelling = true;
    assert!(!progress_header(state, 90).contains(label));
    state.cancelling = false;
    state.worker_parent = Some(Uuid::new_v4());
    assert!(!progress_header(state, 90).contains(label));
    state.worker_parent = None;
    let root = state.workspace_root.clone();
    state.workspace_root = root.join("other");
    assert!(!progress_header(state, 90).contains(label));
    state.workspace_root = root;
    state.session_id = Some(Uuid::new_v4());
    assert!(!progress_header(state, 90).contains(label));
    state.session_id = Some(session);
    assert!(progress_header(state, 90).contains(label));

    let row = host
        .runtime
        .repository
        .get_session(session)
        .unwrap()
        .unwrap();
    host.change_live_tab(None).unwrap();
    assert!(!progress_header(&host.state, 90).contains(label));
    host.change_live_tab(Some(&row)).unwrap();
    assert!(progress_header(&host.state, 90).contains(label));
    host.cancel_turn();
    assert!(!progress_header(&host.state, 90).contains(label));
    let result = next_turn(&mut host).await;
    assert_eq!(result.reason, TurnStopReason::Cancelled);
    assert!(!progress_header(&host.state, 90).contains(label));
    assert_eq!(provider.turn_requests().len(), 1);
    host.runtime.shutdown_background_shells().await;
    provider.shutdown();
}

#[test]
fn shell_progress_cannot_be_created_by_append_text_or_a_forged_launch() {
    let (mut state, session, _) = progress_call("bash");
    update_progress(&mut state, session, "Running in foreground");
    state.bind_shell_activity(
        session,
        "measure",
        std::path::Path::new("."),
        &opencode_tools::handoff::ForegroundShells::default(),
    );
    assert!(!progress_header(&state, 90).contains("KiB"));
    update_progress(&mut state, session, " · output 22 KiB\nPRIVATE_SAMPLE");
    let row = progress_header(&state, 90);
    assert!(
        row.contains("bash · running") && !row.contains("KiB") && !row.contains("PRIVATE_SAMPLE")
    );
}

#[test]
fn mono_tool_controls_preserve_all_statuses_widths_and_unicode_payloads() {
    use crate::tui::{
        state::{ToolCard, ToolStatus},
        theme::ColorMode,
    };
    let mut state = AppState::new(".");
    state.mini_replay = Some(30);
    state.colors.choice = Some(ColorMode::Never);
    for (status, code, expected) in [
        (ToolStatus::Completed, Some(0), "> + bash - exit 0"),
        (ToolStatus::Error, Some(7), "> x bash - failed - exit 7"),
        (ToolStatus::Error, None, "> x bash - failed"),
        (ToolStatus::Cancelled, None, "> ! bash - cancelled"),
        (ToolStatus::Unknown, None, "> ? bash - Outcome unknown"),
    ] {
        let mut card = ToolCard::new("one", "bash", json!({"command":"NEVER_PRINT"}));
        card.status = status;
        card.exit_code = code;
        state.transcript = vec![TranscriptEntry::Tool(Box::new(card))];
        let row = progress_header(&state, 90);
        assert!(
            row.is_ascii() && row.contains(expected) && !row.contains("NEVER_PRINT"),
            "{row}"
        );
    }
    let data = "text … · ✓ ✗ ⊘ ▾ ▸ 界";
    let path = "src/café · ✓ ….rs";
    let mut card = ToolCard::new("one", "read", json!({"path":path}));
    card.status = ToolStatus::Completed;
    card.expanded = true;
    card.truncated = true;
    card.output = data.to_owned();
    state.transcript = vec![TranscriptEntry::Tool(Box::new(card))];
    let text = progress_header(&state, 90);
    assert!(
        text.contains(&format!("v + read {path}"))
            && text.contains(data)
            && text.contains("~ output truncated"),
        "{text}"
    );
    state.view.hide_tool_details = true;
    let hidden = progress_header(&state, 90);
    assert!(
        hidden.is_ascii()
            && hidden.contains(". + read - details hidden - F7")
            && !hidden.contains(path),
        "{hidden}"
    );
    state.view.hide_tool_details = false;
    state.toggle_latest_tool();
    let clipped = progress_header(&state, 17);
    assert!(clipped.contains("src/c~"), "{clipped}");
    let mut card = ToolCard::new("long", "really_long_name", json!({}));
    card.status = ToolStatus::Completed;
    state.transcript = vec![TranscriptEntry::Tool(Box::new(card))];
    for width in 10..40 {
        let plain = progress_header(&state, width);
        state.colors.choice = Some(ColorMode::Always);
        let regular = progress_header(&state, width);
        state.colors.choice = Some(ColorMode::Never);
        let cells = |s: &str| ratatui::text::Line::raw(s).width();
        assert_eq!(cells(&plain), cells(&regular));
        assert!(plain.is_ascii() && plain.contains("> +") && regular.contains("▸ ✓"));
        assert!(cells(&plain) <= width);
    }
    state.mini_replay = None;
    assert!(progress_header(&state, 90).contains("▸ ✓"));
}

#[test]
fn mono_tool_progress_and_compact_rows_use_ascii_without_touching_tool_data() {
    use crate::tui::{display::Setting, theme::ColorMode};
    let (mut state, session, _) = progress_call("fixture_scan");
    state.mini_replay = Some(30);
    state.colors.choice = Some(ColorMode::Never);
    update_progress(&mut state, session, "MCP progress · 5%");
    update_progress(&mut state, session, " → 25%");
    let meter = progress_header(&state, 90);
    assert!(
        meter.is_ascii()
            && meter.contains("fixture_scan - running")
            && meter.contains("s - MCP 25%"),
        "{meter}"
    );
    state.toggle_latest_tool();
    let expanded = progress_header(&state, 90);
    assert!(
        expanded.is_ascii() && expanded.contains("MCP progress - 5% > 25%"),
        "{expanded}"
    );
    assert_eq!(
        state.tool_card(0).unwrap().progress,
        "MCP progress · 5% → 25%"
    );
    update_progress(&mut state, session, " arbitrary · → payload");
    assert!(progress_header(&state, 90).contains("arbitrary · → payload"));
    let (mut state, _, owner) = progress_call("bash");
    state.change_view(Setting::Verbosity, true);
    state.mini_replay = Some(30);
    state.colors.choice = Some(ColorMode::Never);
    state.transcript.insert(
        0,
        TranscriptEntry::Reasoning {
            message_id: owner,
            text: "PRIVATE".into(),
        },
    );
    let compact = progress_header(&state, 90);
    assert!(
        compact.is_ascii()
            && compact.contains(" - 1 thought")
            && compact.contains("bash - running")
            && !compact.contains("PRIVATE"),
        "{compact}"
    );
}

#[tokio::test]
async fn mono_tool_patch_separators_never_rewrite_literal_filenames_or_partial_paths() {
    use crate::tui::theme::ColorMode;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(20);
    let session_id = host.session_id;
    let message_id = Uuid::new_v4();
    let path = "src/café · added b.rs";
    let patch = format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-private\n+updated\n--- /dev/null\n+++ b/other.txt\n");
    host.handle_agent_event(AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "patch".into(),
        name: "apply_patch".into(),
        arguments: json!({"patch":patch}),
    });
    host.handle_agent_event(AgentEvent::ToolCallCompleted {
        session_id,
        message_id,
        call_id: "patch".into(),
        name: "apply_patch".into(),
        output: "PRIVATE_RESULT".into(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: Some(patch),
        images: vec![],
    });
    host.state.toggle_latest_tool();
    host.state.colors.choice = Some(ColorMode::Never);
    let wide = progress_header(&host.state, 132);
    assert!(
        wide.contains(&format!(" - updated {path} - added other.txt"))
            && !wide.contains("PRIVATE_RESULT"),
        "{wide}"
    );
    let small = progress_header(&host.state, 44);
    assert!(
        small.is_ascii() && small.contains(" - 2 files") && !small.contains("src/"),
        "{small}"
    );
    host.state.colors.choice = Some(ColorMode::Always);
    let ordinary = progress_header(&host.state, 132);
    assert!(
        ordinary.contains(&format!(" · updated {path} · added other.txt")),
        "{ordinary}"
    );
    host.state.paired_outputs.clear();
    assert!(!progress_header(&host.state, 132).contains(path));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn tool_headings_keep_registered_names_but_never_copy_untrusted_controls_or_long_inputs() {
    use crate::tui::{
        render::transcript_lines,
        state::{ToolCard, ToolStatus},
        theme::Theme,
    };
    let heading = |name: &str, width| {
        let mut state = AppState::new(".");
        let mut card = ToolCard::new("call", name, json!({"nested":{"raw":"PRIVATE"}}));
        card.status = ToolStatus::Error;
        state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
        let line = transcript_lines(&state, width, &Theme::default())
            .0
            .remove(0);
        assert_eq!(state.tool_card(0).unwrap().name, name);
        assert!(line.width() <= width && line.to_string().ends_with(" · failed"));
        line.spans[2].content.to_string()
    };
    let mcp = opencode_integrations::mcp::namespaced_tool_name("ACME.work", "list-packages.v2");
    for name in [
        mcp.as_str(),
        "request_secret",
        "session_control",
        "bash_wait",
        "subagent",
    ] {
        assert_eq!(heading(name, 96), name);
    }
    assert!(heading(&mcp, 24).ends_with('…'));
    for bad in [
        "",
        "echo\u{1b}]52;PRIVATE",
        r"bad\u001b",
        "a\u{2067}b",
        "foo\nbar",
        "user:password@local",
        "sk-private",
        &"x".repeat(1024 * 1024),
    ] {
        assert_eq!(heading(bad, 96), "tool");
    }
}

mod pointer {
    use super::*;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{backend::TestBackend, Terminal};

    type Point = (u16, u16);
    const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
    const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

    fn paint(host: &mut Host, size: (u16, u16), needle: &str) -> Vec<Point> {
        let mut term = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
        term.draw(|f| render::draw_interactive(f, &mut host.state))
            .unwrap();
        let buffer = term.backend().buffer();
        let mut hits = Vec::new();
        for y in 0..size.1 {
            for x in 0..size.0 {
                if needle.chars().enumerate().all(|(i, c)| {
                    let column = x + i as u16;
                    column < size.0 && buffer[(column, y)].symbol() == c.to_string()
                }) {
                    hits.push((x, y));
                }
            }
        }
        hits
    }

    async fn mouse(host: &mut Host, kind: MouseEventKind, (column, row): Point) {
        host.handle_terminal_event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
        .await;
    }

    async fn click(host: &mut Host, point: Point) {
        mouse(host, DOWN, point).await;
        mouse(host, UP, point).await;
    }

    fn expanded(host: &Host, ordinal: usize) -> bool {
        host.state.tool_card(ordinal).unwrap().expanded
    }

    #[tokio::test]
    async fn inspection_shortcut_belongs_to_one_card_and_only_clickable_neighbors_mention_click() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        append(&host, "first", format!("FIRST_RECEIPT\n{}", lines()), true);
        append(&host, "last", format!("LAST_RECEIPT\n{}", lines()), true);
        host.load_session(host.session_id).await;
        let size = (112, 112);
        let latest = paint(&mut host, size, "Ctrl+X O inspect");
        let first = paint(&mut host, size, "Click inspect");
        assert_eq!((latest.len(), first.len()), (1, 1));
        assert!(latest[0].1 > first[0].1);
        click(&mut host, first[0]).await;
        assert!(draw(&mut host).contains("FIRST_RECEIPT"));
        key(&mut host, KeyCode::Esc).await;
        paint(&mut host, size, "Click inspect");
        open(&mut host).await;
        assert!(draw(&mut host).contains("LAST_RECEIPT"));
        key(&mut host, KeyCode::Esc).await;
        host.state.selected_tool = Some(0);
        assert_eq!(paint(&mut host, size, "Ctrl+X O inspect"), first);
        assert_eq!(paint(&mut host, size, "Click inspect"), latest);
        mouse(&mut host, DOWN, latest[0]).await;
        host.state.selected_tool = None;
        mouse(&mut host, UP, latest[0]).await;
        assert!(host.state.overlay.is_none());
        host.state.view.mouse_capture = false;
        assert!(paint(&mut host, size, "Click inspect").is_empty());
        assert_eq!(paint(&mut host, size, "Ctrl+X O inspect"), latest);
        assert_eq!(paint(&mut host, size, "more output lines").len(), 2);
        host.state.view.mouse_capture = true;
        host.state.keymap = serde_json::from_str(r#"{"leader":"none"}"#).unwrap();
        assert_eq!(paint(&mut host, size, "Click inspect").len(), 2);
        assert!(paint(&mut host, size, "Ctrl+X O inspect").is_empty());
        host.state.paired_outputs.clear();
        assert!(paint(&mut host, size, "inspect").is_empty());
        assert!(host.state.tool_pointer.is_none());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn inspection_shortcut_honors_the_shared_pointer_budget_and_receipt_limits() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        for i in 0..5 {
            append(&host, &format!("large{i}"), lines(), true);
        }
        host.load_session(host.session_id).await;
        host.state.keymap = serde_json::from_str(r#"{"leader":"none"}"#).unwrap();
        for entry in &mut host.state.transcript {
            if let TranscriptEntry::Tool(card) = entry {
                card.output
                    .push_str(&"a".repeat(128 * 1024 - card.output.len()));
            }
        }
        // Two 128 KiB targets per card. Eight fit, including arrows.
        let size = (99, 240);
        let click_targets = paint(&mut host, size, "Click inspect");
        assert_eq!(click_targets.len(), 4);
        host.state.selected_tool = Some(0);
        let commands = paint(&mut host, size, "Ctrl+P inspect tool");
        assert_eq!(commands.len(), 1);
        assert!(commands[0].1 < click_targets[0].1);
        click(&mut host, commands[0]).await;
        assert!(host.state.overlay.is_none());
        if let Some(TranscriptEntry::Tool(card)) = host
            .state
            .transcript
            .iter_mut()
            .find(|row| matches!(row, TranscriptEntry::Tool(_)))
        {
            card.output.push('x');
        }
        assert!(paint(&mut host, size, "Ctrl+P inspect tool").is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn mono_tool_pointer_keeps_generated_arrows_and_inspect_at_the_same_cells() {
        use crate::tui::{display::Setting, theme::ColorMode};
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = Some(30);
        append(&host, "one", lines(), false);
        grouped(&host, "read", "file.rs");
        host.load_session(host.session_id).await;
        let size = (110, 68);
        host.state.colors.choice = Some(ColorMode::Always);
        let normal = paint(&mut host, size, "▸ ✓ bash");
        assert_eq!(normal.len(), 1);
        host.state.colors.choice = Some(ColorMode::Never);
        assert_eq!(paint(&mut host, size, "> + bash"), normal);
        let arrow = normal[0];
        click(&mut host, (arrow.0 + 1, arrow.1)).await;
        assert!(!expanded(&host, 0));
        click(&mut host, arrow).await;
        assert!(expanded(&host, 0));
        assert_eq!(paint(&mut host, size, "v + bash"), normal);
        host.state.selected_tool = Some(0);
        let action = paint(&mut host, size, "Ctrl+X O inspect");
        assert_eq!(action.len(), 1);
        assert_eq!(paint(&mut host, size, "~ ").len(), 1);
        host.state.colors.choice = Some(ColorMode::Always);
        assert_eq!(paint(&mut host, size, "Ctrl+X O inspect"), action);
        host.state.colors.choice = Some(ColorMode::Never);
        assert_eq!(paint(&mut host, size, "Ctrl+X O inspect"), action);
        host.state.selected_tool = None;
        assert!(paint(&mut host, size, "Ctrl+X O inspect").is_empty());
        assert_eq!(paint(&mut host, size, "Click inspect"), action);
        click(&mut host, action[0]).await;
        assert!(draw(&mut host).contains("COMPILER_START"));
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(paint(&mut host, size, "v + bash"), normal);
        click(&mut host, arrow).await;
        assert!(!expanded(&host, 0));
        host.state.selected_tool = None;
        host.state.change_view(Setting::Verbosity, true);
        let group = paint(&mut host, size, "> Activity - 1 command - 1 read");
        assert_eq!(group.len(), 1);
        click(&mut host, group[0]).await;
        assert_eq!(
            paint(&mut host, size, "v Activity - 1 command - 1 read"),
            group
        );
        assert_eq!(paint(&mut host, size, "> + read").len(), 1);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn exact_painted_arrow_expands_one_result_and_the_clipping_hint_opens_only_its_reader() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            if mini {
                host.state.mini_replay = Some(30);
            }
            append(&host, "again", lines(), false);
            append(&host, "again", "different".into(), false);
            host.load_session(host.session_id).await;
            let saved = host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap();
            host.state.composer.set_text("keep typing here");
            host.state.view.f11_leader = mini;

            let size = (112, 68);
            let controls = paint(&mut host, size, "▸ ✓ bash");
            assert_eq!(controls.len(), 2);
            let p = controls[0];
            click(&mut host, (p.0 + 1, p.1)).await;
            assert!(!expanded(&host, 0));
            mouse(&mut host, DOWN, p).await;
            assert!(!expanded(&host, 0));
            assert_eq!(paint(&mut host, size, "▸ ✓ bash"), controls);
            mouse(&mut host, UP, p).await;
            assert!(expanded(&host, 0) && !expanded(&host, 1));
            assert_eq!(paint(&mut host, size, "▾ ✓ bash"), [p]);
            // The first card offers its accelerator only while it owns
            // keyboard focus. Its pointer action survives a focus change.
            host.state.selected_tool = Some(0);
            let hint = if mini {
                "F11 O inspect"
            } else {
                "Ctrl+X O inspect"
            };
            let inspect = paint(&mut host, size, hint);
            assert_eq!(inspect.len(), 1);
            host.state.selected_tool = Some(1);
            assert!(paint(&mut host, size, hint).is_empty());
            assert_eq!(paint(&mut host, size, "Click inspect"), inspect);
            click(&mut host, inspect[0]).await;
            let screen = draw(&mut host);
            assert!(
                screen.contains("Tool output")
                    && screen.contains("COMPILER_START")
                    && !screen.contains("different"),
                "{screen}"
            );
            key(&mut host, KeyCode::End).await;
            assert!(draw(&mut host).contains("LAST_DIAGNOSTIC"));
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.selected_tool, Some(1));
            let open = paint(&mut host, size, "▾ ✓ bash");
            assert_eq!(open, [p]);
            click(&mut host, p).await;
            assert!(!expanded(&host, 0) && !expanded(&host, 1));
            assert!(paint(&mut host, size, "COMPILER_START").is_empty());
            assert_eq!(host.state.composer.text(), "keep typing here");
            assert_eq!(
                host.runtime
                    .repository
                    .load_messages(host.session_id)
                    .unwrap(),
                saved
            );
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn transcript_selection_owns_a_release_over_a_tool_disclosure() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        append(&host, "only", "withheld".into(), false);
        host.load_session(host.session_id).await;
        host.state.transcript.push(TranscriptEntry::User {
            text: "drag this sentence".into(),
        });
        let size = (112, 30);
        let p = paint(&mut host, size, "▸ ✓ bash")[0];
        let a = paint(&mut host, size, "drag this sentence")[0];
        assert!(!host.state.view.copy_on_select);
        mouse(&mut host, DOWN, a).await;
        paint(&mut host, size, "drag");
        mouse(
            &mut host,
            MouseEventKind::Drag(MouseButton::Left),
            (a.0 + 4, a.1),
        )
        .await;
        assert!(host.state.selection.active());
        assert_eq!(paint(&mut host, size, "▸ ✓ bash"), [p]);
        assert!(host.state.tool_pointer.is_none());
        mouse(&mut host, UP, p).await;
        assert!(!expanded(&host, 0));
        assert!(host.state.overlay.is_none());
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn stale_covered_or_interrupted_disclosures_cannot_expose_a_different_tool() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        append(&host, "only", "never selected".into(), false);
        let session = host.session_id;
        let size = (112, 30);
        for scenario in [
            "other_cell",
            "release",
            "drag",
            "move",
            "wheel",
            "resize",
            "reflow",
            "masked",
            "capture",
            "hide",
            "mini",
            "tab",
            "owner",
            "epoch",
            "focus",
            "same_length",
            "changed_label",
            "pair",
            "duplicate",
            "archive",
        ] {
            host.session_id = session;
            host.state.view.hide_tool_details = false;
            host.state.view.mouse_capture = true;
            host.state.mini_replay = None;
            host.state.mini_quiet = false;
            host.load_session(session).await;
            let p = paint(&mut host, size, "▸ ✓ bash")[0];
            assert!(host.state.tool_pointer.is_some(), "{scenario}");
            if scenario != "release" {
                mouse(&mut host, DOWN, p).await;
            }
            let mut end = p;
            match scenario {
                "release" => {}
                "other_cell" => end.0 += 1,
                "drag" => {
                    mouse(
                        &mut host,
                        MouseEventKind::Drag(MouseButton::Left),
                        (p.0 + 3, p.1),
                    )
                    .await
                }
                "move" => mouse(&mut host, MouseEventKind::Moved, p).await,
                "wheel" => mouse(&mut host, MouseEventKind::ScrollUp, p).await,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(111, 30)).await;
                }
                "reflow" => {
                    paint(&mut host, (111, 30), "▸");
                    paint(&mut host, size, "▸");
                }
                "masked" => {
                    host.state.busy = true;
                    paint(&mut host, size, "▸");
                    host.state.busy = false;
                    paint(&mut host, size, "▸");
                }
                "capture" => host.state.view.mouse_capture = false,
                "hide" => host.state.view.hide_tool_details = true,
                "mini" => {
                    host.state.mini_replay = Some(10);
                    host.state.mini_quiet = true;
                }
                "tab" => host.session_id = Uuid::new_v4(),
                "owner" => host.checkout_owner = Arc::new(()),
                "epoch" => host.state.transcript_epoch += 1,
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "same_length" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                        panic!("card")
                    };
                    card.output.replace_range(..1, "X");
                }
                "changed_label" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                        panic!("card")
                    };
                    card.argument_label = "different summary".into();
                }
                "pair" => host.state.paired_outputs.clear(),
                "duplicate" => {
                    host.state.transcript.push(host.state.transcript[0].clone());
                    paint(&mut host, size, "▸");
                    mouse(&mut host, DOWN, p).await;
                }
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(session, true)
                        .unwrap();
                }
                _ => unreachable!(),
            }
            mouse(&mut host, UP, end).await;
            assert!(!expanded(&host, 0), "{scenario}");
            assert!(host.state.overlay.is_none(), "{scenario}");
            assert!(host.state.composer.is_empty());
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn stopped_shell_pointer_checks_the_same_receipt_and_clipped_inspector_link() {
        let endpoint = MockAnthropic::start().await;
        for safe in [true, false] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            let output = if safe {
                (1..=15)
                    .map(|i| format!("observed {i:02}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                "Authorization: HIDDEN_STOPPED".to_string()
            };
            stopped_shell(&mut host, &output).await;
            let size = (112, 30);
            let caret = paint(&mut host, size, "▸ ⊘ bash")[0];
            click(&mut host, caret).await;
            assert_eq!(expanded(&host, 0), safe);
            if safe {
                let hint = paint(&mut host, size, "Ctrl+X O inspect")[0];
                assert!(paint(&mut host, size, "observed 01").is_empty());
                click(&mut host, hint).await;
                let page = draw(&mut host);
                assert!(
                    page.contains("Tool output cancelled") && page.contains("observed 01"),
                    "{page}"
                );
            } else {
                assert!(!draw(&mut host).contains("HIDDEN_STOPPED"));
            }
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn tool_disclosure_respects_denied_and_protected_values_and_never_parses_fake_hints() {
        let endpoint = MockAnthropic::start().await;
        for (name, output) in [
            ("policy", "PRIVATE_RESULT"),
            ("credentials", "tui-test-key"),
            ("joined", "tui-test\n-key"),
            ("filtered", "Authorization: PRIVATE_RESULT"),
            ("controls", "unsafe\u{202e}row"),
            ("fake", "Ctrl+X O inspect"),
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            if name == "policy" {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
            }
            let mut host = test_host(&fixture).await;
            append(&host, name, output.into(), false);
            host.load_session(host.session_id).await;
            let size = (112, 30);
            let control = paint(&mut host, size, "▸ ✓ bash")[0];
            click(&mut host, control).await;
            let fake = name == "fake";
            assert_eq!(expanded(&host, 0), fake, "{name}");
            if fake {
                let hint = paint(&mut host, size, output)[0];
                click(&mut host, hint).await;
                assert!(host.state.overlay.is_none());
            } else {
                let screen = draw(&mut host);
                assert!(!screen.contains("PRIVATE_RESULT") && !screen.contains("tui-test-key"));
            }
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
    fn grouped(host: &Host, name: &str, arg: &str) {
        let args = serde_json::json!({"path":arg});
        for (role, part) in [
            (Role::Assistant, MessagePart::tool_call(arg, name, args)),
            (
                Role::Tool,
                MessagePart::tool_result(arg, name, format!("HIDDEN_OUTPUT_{arg}"), false, false),
            ),
        ] {
            let mut message = Message::text(host.session_id, role, "", opencode_core::now_millis());
            message.parts = vec![part];
            host.runtime.repository.append_message(&message).unwrap();
        }
    }
    async fn shortcut(host: &mut Host, size: Point) {
        if host.state.view.f11_leader {
            host_key_plain(host, KeyCode::F(11)).await;
        } else {
            host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        }
        paint(host, size, "▸");
        host_key_plain(host, KeyCode::Char('k')).await;
    }

    #[tokio::test]
    async fn sticky_activity_only_exposes_visible_headers_and_their_real_ordinals() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            if mini {
                host.state.mini_replay = Some(100);
            }
            let size = (90, 18);
            for i in 0..36 {
                grouped(&host, "read", &format!("path-{i:02}.rs"));
            }
            host.load_session(host.session_id).await;
            host.state.composer.set_text("keep unsent");
            let header = paint(&mut host, size, "▸ Explored")[0];
            click(&mut host, header).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert_eq!(paint(&mut host, size, "path-00.rs")[0].1, header.1 + 1);
            host.state.scroll_down(6);
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert!(paint(&mut host, size, "path-05.rs").is_empty());
            assert_eq!(paint(&mut host, size, "path-06.rs")[0].1, header.1 + 1);
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());

            // A press from another scroll position cannot follow the pinned arrow.
            mouse(&mut host, DOWN, header).await;
            host.state.scroll_down(1);
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            mouse(&mut host, UP, header).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert_eq!(paint(&mut host, size, "path-07.rs")[0].1, header.1 + 1);

            click(&mut host, header).await;
            assert_eq!(paint(&mut host, size, "▸ Explored"), [header]);
            assert!((0..36).all(|i| !expanded(&host, i)));
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());

            shortcut(&mut host, size).await;
            paint(&mut host, size, "▾ Explored");
            host.state.follow_latest();
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert_eq!(paint(&mut host, size, "path-35.rs").len(), 1);
            shortcut(&mut host, size).await;
            assert_eq!(paint(&mut host, size, "▸ Explored"), [header]);
            click(&mut host, header).await;
            paint(&mut host, size, "▾ Explored");
            host.state.scroll_down(6);
            let first = paint(&mut host, size, "▸ ✓ read")[0];
            assert_eq!(first, (header.0, header.1 + 1));
            click(&mut host, first).await;
            assert!((0..36).all(|i| expanded(&host, i) == (i == 6)));
            assert_eq!(paint(&mut host, size, "HIDDEN_OUTPUT_path-06.rs").len(), 1);
            assert_eq!(paint(&mut host, size, "HIDDEN_OUTPUT").len(), 1);
            assert_eq!(host.state.composer.text(), "keep unsent");
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn sticky_activity_never_masks_the_final_card_or_survives_an_invalidated_frame() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let size = (90, 18);
        for i in 0..16 {
            grouped(&host, "read", &format!("step-{i:02}.rs"));
        }
        host.runtime
            .repository
            .append_message(&Message::text(
                host.session_id,
                Role::Assistant,
                lines(),
                opencode_core::now_millis(),
            ))
            .unwrap();
        host.load_session(host.session_id).await;
        host.state.scroll_up(1000);
        let header = paint(&mut host, size, "▸ Explored")[0];
        click(&mut host, header).await;
        paint(&mut host, size, "▾ Explored");
        host.state.scroll_down(15);
        assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
        assert_eq!(paint(&mut host, size, "step-15.rs")[0].1, header.1 + 1);
        host.state.scroll_down(1);
        assert!(paint(&mut host, size, "▾ Explored").is_empty());
        assert_eq!(paint(&mut host, size, "step-15.rs")[0].1, header.1);
        assert!(host.state.activity_target.is_none());
        host.state.scroll_down(1);
        assert!(paint(&mut host, size, "step-").is_empty());
        assert!(host.state.activity_target.is_none());
        host.state.scroll_up(3);
        assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
        mouse(&mut host, DOWN, header).await;
        assert!(paint(&mut host, (89, 18), "▾ Explored").is_empty());
        mouse(&mut host, UP, header).await;
        assert!(host.state.open_activity.is_none());
        assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
        assert!((0..16).all(|i| !expanded(&host, i)));
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn activity_palette_collapses_the_top_group_only_after_painting_its_command() {
        const TITLE: &str = "Collapse group";
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let size = (110, 29);
            host.state.mini_replay = mini.then_some(100);
            host.state.view.mouse_capture = false;
            for i in 0..32 {
                grouped(&host, "read", &format!("file-{i:02}.rs"));
            }
            host.load_session(host.session_id).await;
            host.state.composer.set_text("draft λ");
            let cursor = host.state.composer.cursor();
            let header = paint(&mut host, size, "▸ Explored")[0];
            shortcut(&mut host, size).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            if mini {
                host.state.scroll_down(3);
                assert_eq!(paint(&mut host, size, "file-03.rs")[0].1, header.1 + 1);
            }
            host.state.keymap = serde_json::from_str(if mini {
                r#"{"leader":"none"}"#
            } else {
                r#"{"leader":"f11"}"#
            })
            .unwrap();
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert!(host.state.tool_pointer.is_none());
            let query = if mini {
                "session.group.collapse"
            } else {
                "collapse group"
            };
            super::super::palette::search_transcript(&mut host, query).await;
            let Overlay::Palette(menu) = &host.state.overlay else {
                panic!("palette")
            };
            let selected = &menu.rows[menu.selected];
            assert_eq!(selected.title, TITLE);
            assert_eq!(
                selected.shortcut_hint(&host.state),
                if mini { "" } else { "F11 K" }
            );
            key(&mut host, KeyCode::Enter).await;
            assert!(matches!(host.state.overlay, Overlay::Palette(_)));
            assert!(host.state.open_activity.is_some());
            assert_eq!(paint(&mut host, size, TITLE).len(), 1);
            key(&mut host, KeyCode::Enter).await;
            assert!(host.state.overlay.is_none() && host.state.open_activity.is_none());
            assert_eq!(paint(&mut host, size, "▸ Explored"), [header]);
            assert!(paint(&mut host, size, "file-").is_empty());
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
            assert_eq!(host.state.composer.text(), "draft λ");
            assert_eq!(host.state.composer.cursor(), cursor);
            super::super::palette::search_transcript(&mut host, "session.group.collapse").await;
            assert!(paint(&mut host, size, TITLE).is_empty());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn activity_palette_rejects_stale_or_obscured_choices_and_never_reuses_a_summary_review()
    {
        const ACTION: &str = "session.group.collapse";
        let provider = MockAnthropic::start().await;
        for cause in [
            "lower",
            "unpainted",
            "clipped",
            "owner",
            "heading",
            "viewport",
            "width",
            "rows",
            "workspace",
            "epoch",
            "repeat",
            "synthetic",
            "paste",
            "choice",
            "resize",
            "worker",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let size = (if cause == "clipped" { 20 } else { 100 }, 34);
            if cause == "lower" {
                append(&host, "bash", "HIDDEN_OUTPUT".into(), false);
            }
            grouped(&host, "read", "one.rs");
            grouped(&host, "read", "two.rs");
            host.load_session(host.session_id).await;
            host.state.composer.set_text("draft");
            let view = host.state.view;
            let header = paint(&mut host, size, "▸ Explored")[0];
            click(&mut host, header).await;
            assert!(host.state.open_activity.is_some(), "{cause}");
            if cause != "unpainted" {
                assert_eq!(paint(&mut host, size, "▾ Explored"), [header], "{cause}");
            }
            super::super::palette::search_transcript(&mut host, ACTION).await;
            let Overlay::Palette(menu) = &host.state.overlay else {
                panic!("palette")
            };
            let offered = menu.rows.iter().any(|row| row.title == "Collapse group");
            if matches!(cause, "lower" | "unpainted") {
                assert!(!offered, "{cause}");
                continue;
            }
            assert!(offered, "{cause}");
            let visible = paint(&mut host, size, "Collapse group");
            assert_eq!(visible.is_empty(), cause == "clipped", "{cause}");
            match cause {
                "owner" => host.checkout_owner = Arc::new(()),
                "epoch" => host.state.transcript_epoch += 1,
                "viewport" => host.state.scroll_up(2),
                "width" => host.state.transcript_width -= 1,
                "rows" => host.state.viewport_rows -= 1,
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "workspace" => host.state.workspace_root.push("different"),
                "heading" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                        panic!("card")
                    };
                    card.argument_label = "changed.rs".into();
                }
                "choice" => {
                    host.state.transcript_palette.as_mut().unwrap().reviewed =
                        Some(crate::tui::tool_output::TranscriptCommand::Summary)
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste(" ".into())).await;
                }
                "resize" => {
                    paint(&mut host, (85, 30), "Collapse");
                    paint(&mut host, size, "Collapse");
                }
                _ => {}
            }
            match cause {
                "synthetic" => host_key_plain(&mut host, KeyCode::Enter).await,
                "repeat" => {
                    let mut enter = KeyEvent::from(KeyCode::Enter);
                    enter.kind = crossterm::event::KeyEventKind::Repeat;
                    host.handle_terminal_event(Event::Key(enter)).await;
                }
                _ => key(&mut host, KeyCode::Enter).await,
            }
            if cause == "resize" {
                assert!(host.state.open_activity.is_none());
                assert!(matches!(host.state.overlay, Overlay::Palette(_)));
            } else {
                assert!(host.state.open_activity.is_some(), "{cause}");
            }
            assert!(!expanded(&host, 0) && !expanded(&host, 1), "{cause}");
            assert_eq!(host.state.view, view);
            assert_eq!(host.state.composer.text(), "draft");
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn collapsed_activity_that_fits_immediately_follows_new_replies_even_with_keep() {
        let provider = MockAnthropic::start().await;
        let size = (100, 20);
        for mini in [false, true] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(100);
            host.state.view.keep_position = true;
            host.runtime
                .repository
                .append_message(&Message::text(
                    host.session_id,
                    Role::User,
                    "check the sources",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            for i in 0..32 {
                grouped(&host, "read", &format!("task-{i:02}.rs"));
            }
            host.runtime
                .repository
                .append_message(&Message::text(
                    host.session_id,
                    Role::Assistant,
                    "Tall answer",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            host.load_session(host.session_id).await;
            host.state.composer.set_text("draft retained");
            let header = paint(&mut host, size, "▸ Explored")[0];
            click(&mut host, header).await;
            let expanded = fork_picker::draw(&mut host, size.0, size.1);
            assert!(expanded.contains("▾ Explored") && !expanded.contains("Tall answer"));
            assert!(!host.state.follow_latest && host.state.scroll_back > 0);
            if mini {
                host.state.scroll_down(8);
            }
            let active = paint(&mut host, size, "▾ Explored")[0];
            click(&mut host, active).await;
            let closed = fork_picker::draw(&mut host, size.0, size.1);
            for shown in [
                "▸ Explored",
                "check the sources",
                "Tall answer",
                "draft retained",
            ] {
                assert!(closed.contains(shown), "{shown}: {closed}");
            }
            for hidden in ["scrolled", "Jump to latest", "HIDDEN_OUTPUT", "task-"] {
                assert!(!closed.contains(hidden), "{hidden}: {closed}");
            }
            assert!(host.state.follow_latest && host.state.scroll_back == 0);
            assert!(host.state.latest_pointer.is_none() && host.state.view.keep_position);
            host.state.on_submission();
            host.state.transcript.push(TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: lines(),
            });
            assert!(host.state.follow_latest);
            assert_eq!(paint(&mut host, size, "LAST_DIAGNOSTIC").len(), 1);
            assert_eq!(host.state.composer.text(), "draft retained");
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn collapsed_activity_preserves_deliberate_positions_and_declines_stale_frames() {
        let provider = MockAnthropic::start().await;
        for cause in [
            "overflow",
            "scroll",
            "jump",
            "find",
            "select",
            "reflowed selection",
            "changed",
            "other area",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let size = (100, 20);
            host.state.view.keep_position = true;
            host.runtime
                .repository
                .append_message(&Message::text(
                    host.session_id,
                    Role::User,
                    "remember the start",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            grouped(&host, "read", "a.rs");
            grouped(&host, "read", "b.rs");
            // An answer below the group changes the selection map when it
            // moves on collapse. Also exercise an unchanged map (no answer).
            if cause != "select" {
                let body = if cause == "overflow" {
                    lines()
                } else {
                    "nearby answer".into()
                };
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        host.session_id,
                        Role::Assistant,
                        body,
                        opencode_core::now_millis(),
                    ))
                    .unwrap();
            }
            host.load_session(host.session_id).await;
            host.state.scroll_up(1000);
            let header = paint(&mut host, size, "▸ Explored")[0];
            click(&mut host, header).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            let text = paint(&mut host, size, "remember the start")[0];
            click(&mut host, header).await;
            assert!(host.state.collapsed_activity.is_some());
            match cause {
                "scroll" => host.state.scroll_up(1),
                "jump" => host.state.jump_to_entry(3),
                "find" => {
                    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
                    host_type(&mut host, "nearby").await;
                    assert!(crate::tui::find::active(&host.state));
                }
                "select" | "reflowed selection" => {
                    mouse(&mut host, DOWN, text).await;
                    mouse(
                        &mut host,
                        MouseEventKind::Drag(MouseButton::Left),
                        (text.0 + 5, text.1),
                    )
                    .await;
                    assert!(host.state.selection.active());
                }
                "changed" => host.state.transcript_epoch += 1,
                _ => {}
            }
            let width = if cause == "other area" { 99 } else { size.0 };
            let page = fork_picker::draw(&mut host, width, size.1);
            assert!(host.state.collapsed_activity.is_none());
            assert!(!host.state.follow_latest, "{cause}");
            match cause {
                "overflow" => {
                    assert!(page.contains("Jump to latest"));
                    assert!(host.state.scroll_back > 0);
                    host.state.on_submission();
                    assert!(!host.state.follow_latest);
                }
                "jump" => {
                    assert_eq!(host.state.navigation_cursor, Some(3));
                    assert!(!page.contains("remember the start"));
                }
                "find" => {
                    key(&mut host, KeyCode::Esc).await;
                }
                "select" => assert!(host.state.selection.active()),
                "reflowed selection" => assert!(!host.state.selection.active()),
                _ => {}
            }
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
            assert!(!host.state.follow_latest, "{cause}");
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn open_group_palette_exposes_only_the_reviewed_headings_without_pointer_or_leader() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            let size = (96, 26);
            host.state.mini_replay = mini.then_some(30);
            host.state.view.mouse_capture = false;
            host.state.keymap = serde_json::from_str(r#"{"leader":"none"}"#).unwrap();
            let view = host.state.view;
            grouped(&host, "read", "reviewed.rs");
            grouped(&host, "read", "tui-test-key");
            host.load_session(host.session_id).await;
            host.state.composer.set_text("draft λ");
            let cursor = host.state.composer.cursor();
            let header = paint(&mut host, size, "▸ Explored")[0];
            assert!(host.state.tool_pointer.is_none());
            assert!(paint(&mut host, size, "reviewed.rs").is_empty());
            super::super::palette::search_transcript(&mut host, "open tool group").await;
            let Overlay::Palette(menu) = &host.state.overlay else {
                panic!("palette")
            };
            let selected = menu.rows.get(menu.selected).expect("open group command");
            assert_eq!(selected.title, "Open tool group");
            assert_eq!(selected.shortcut_hint(&host.state), "");
            key(&mut host, KeyCode::Enter).await;
            assert!(matches!(host.state.overlay, Overlay::Palette(_)));
            assert!(host.state.open_activity.is_none());
            assert_eq!(paint(&mut host, size, "Open tool group").len(), 1);
            key(&mut host, KeyCode::Enter).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(paint(&mut host, size, "▾ Explored"), [header]);
            assert_eq!(paint(&mut host, size, "reviewed.rs").len(), 1);
            for hidden in ["HIDDEN_OUTPUT", "tui-test-key"] {
                assert!(paint(&mut host, size, hidden).is_empty());
            }
            assert!(!expanded(&host, 0) && !expanded(&host, 1));
            assert_eq!(host.state.view, view);
            assert_eq!(host.state.composer.text(), "draft λ");
            assert_eq!(host.state.composer.cursor(), cursor);
            super::super::palette::search_transcript(&mut host, "open tool group").await;
            assert!(paint(&mut host, size, "Open tool group").is_empty());
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn open_group_palette_requires_one_complete_heading_and_rechecks_its_live_owner() {
        let provider = MockAnthropic::start().await;
        for cause in [
            "two",
            "thought",
            "clipped",
            "unpaired",
            "worker",
            "quiet",
            "owner",
            "denied",
            "archived",
            "new neighbor",
            "reflowed",
            "changed",
            "epoch",
            "paste",
            "resize",
            "synthetic",
            "repeat",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            if cause == "denied" {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
            }
            let mut host = test_host(&fixture).await;
            let size = (if cause == "clipped" { 20 } else { 98 }, 30);
            if cause == "reflowed" {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        host.session_id,
                        Role::User,
                        "preamble",
                        opencode_core::now_millis(),
                    ))
                    .unwrap();
            }
            grouped(&host, "read", "first.rs");
            grouped(&host, "read", "second.rs");
            if matches!(cause, "two" | "thought" | "new neighbor") {
                append(&host, "separator", "OTHER".into(), true);
            }
            if cause == "two" {
                grouped(&host, "glob", "third.rs");
                grouped(&host, "list", "fourth.rs");
            }
            host.load_session(host.session_id).await;
            host.state.composer.set_text("preserve");
            match cause {
                "unpaired" => {
                    host.state.paired_outputs.remove(&0);
                }
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "quiet" => {
                    host.state.mini_replay = Some(30);
                    host.state.mini_quiet = true;
                }
                "thought" => {
                    host.state
                        .change_view(crate::tui::display::Setting::Verbosity, true);
                    host.state.transcript.push(TranscriptEntry::Reasoning {
                        message_id: Uuid::new_v4(),
                        text: "HIDDEN_THOUGHT".into(),
                    });
                }
                "new neighbor" => {
                    host.state
                        .transcript
                        .push(TranscriptEntry::User { text: "one".into() });
                    host.state
                        .transcript
                        .push(TranscriptEntry::User { text: "two".into() });
                }
                _ => {}
            }
            let view = host.state.view;
            let closed = paint(&mut host, size, "▸ Explored");
            match cause {
                "two" => assert_eq!(closed.len(), 2),
                "thought" => assert_eq!(paint(&mut host, size, "▸ Activity").len(), 2),
                "clipped" => assert_eq!(closed.len(), 1),
                _ => {}
            }
            super::super::palette::search_transcript(&mut host, "open tool group").await;
            let Overlay::Palette(menu) = &host.state.overlay else {
                panic!("palette")
            };
            let offered = menu.rows.iter().any(|row| row.title == "Open tool group");
            if matches!(
                cause,
                "two" | "thought" | "clipped" | "unpaired" | "worker" | "quiet"
            ) {
                assert!(!offered, "{cause}");
                continue;
            }
            assert!(offered, "{cause}");
            assert_eq!(
                paint(&mut host, size, "Open tool group").len(),
                1,
                "{cause}"
            );
            match cause {
                "owner" => host.checkout_owner = Arc::new(()),
                "archived" => host
                    .runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap(),
                "epoch" => host.state.transcript_epoch += 1,
                "new neighbor" => {
                    // A second title appears without changing the original pair.
                    host.state.transcript[3] = host.state.transcript[0].clone();
                    host.state.transcript[4] = host.state.transcript[1].clone();
                    paint(&mut host, size, "Open tool group");
                }
                "reflowed" => {
                    host.state.transcript[0] = TranscriptEntry::User {
                        text: "new\npreamble".into(),
                    };
                    paint(&mut host, size, "Open tool group");
                }
                "changed" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                        panic!("card")
                    };
                    card.argument_label = "changed".into();
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste(" ".into())).await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(97, 30)).await;
                }
                _ => {}
            }
            match cause {
                "synthetic" => host_key_plain(&mut host, KeyCode::Enter).await,
                "repeat" => {
                    let mut enter = KeyEvent::from(KeyCode::Enter);
                    enter.kind = crossterm::event::KeyEventKind::Repeat;
                    host.handle_terminal_event(Event::Key(enter)).await;
                }
                _ => key(&mut host, KeyCode::Enter).await,
            }
            assert!(host.state.open_activity.is_none(), "{cause}");
            assert!(!expanded(&host, 0) && !expanded(&host, 1));
            assert_eq!(host.state.view, view);
            assert_eq!(host.state.composer.text(), "preserve");
            for marker in ["first.rs", "HIDDEN_OUTPUT"] {
                assert!(paint(&mut host, size, marker).is_empty(), "{cause}");
            }
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn grouped_tool_disclosure_opens_only_the_requested_headers_and_can_close_by_keyboard() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            if mini {
                host.state.mini_replay = Some(20);
            }
            grouped(&host, "read", "first.rs");
            grouped(&host, "grep", "second.rs");
            append(&host, "separate", "SEPARATE_RESULT".into(), false);
            grouped(&host, "glob", "third.rs");
            grouped(&host, "list", "fourth.rs");
            host.load_session(host.session_id).await;
            let saved = host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap();
            host.state.composer.set_text("keep unsent");
            host.state.view.f11_leader = mini;
            let view = host.state.view;
            let size = (110, 36);
            let groups = paint(&mut host, size, "▸ Explored");
            assert_eq!(groups.len(), 2);
            click(&mut host, groups[0]).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [groups[0]]);
            assert_eq!(paint(&mut host, size, "first.rs").len(), 1);
            assert_eq!(paint(&mut host, size, "second.rs").len(), 1);
            assert!(paint(&mut host, size, "third.rs").is_empty());
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
            assert!((0..5).all(|i| !expanded(&host, i)));
            shortcut(&mut host, size).await;
            assert_eq!(paint(&mut host, size, "▸ Explored"), groups);
            shortcut(&mut host, size).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [groups[1]]);
            assert_eq!(paint(&mut host, size, "fourth.rs").len(), 1);
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT").is_empty());
            click(&mut host, groups[0]).await;
            assert_eq!(paint(&mut host, size, "▾ Explored"), [groups[0]]);
            assert!(paint(&mut host, size, "third.rs").is_empty());
            let read = paint(&mut host, size, "▸ ✓ read")[0];
            click(&mut host, read).await;
            assert!(expanded(&host, 0));
            assert_eq!(paint(&mut host, size, "HIDDEN_OUTPUT_first.rs").len(), 1);
            assert!(paint(&mut host, size, "HIDDEN_OUTPUT_second").is_empty());
            assert_eq!(host.state.view, view);
            assert_eq!(host.state.composer.text(), "keep unsent");
            assert_eq!(
                host.runtime
                    .repository
                    .load_messages(host.session_id)
                    .unwrap(),
                saved
            );
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn mixed_activity_opens_without_thoughts_arguments_or_private_results_and_respects_keyboard_only_mode(
    ) {
        use crate::tui::display::Setting;
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        grouped(&host, "read", "a.rs");
        append(&host, "bash", "SECRET_RESULT".into(), false);
        grouped(&host, "read", "tui-test-key");
        host.load_session(host.session_id).await;
        host.state.view.mouse_capture = false;
        host.state.change_view(Setting::Verbosity, true);
        host.state.transcript.push(TranscriptEntry::Reasoning {
            message_id: Uuid::new_v4(),
            text: "HIDDEN_THOUGHT".into(),
        });
        let size = (110, 36);
        let p = paint(&mut host, size, "▸ Activity")[0];
        assert!(host.state.tool_pointer.is_none());
        click(&mut host, p).await;
        assert!(host.state.open_activity.is_none());
        shortcut(&mut host, size).await;
        assert_eq!(paint(&mut host, size, "▾ Activity"), [p]);
        assert_eq!(paint(&mut host, size, "▸ ✓ read").len(), 2);
        assert_eq!(paint(&mut host, size, "▸ ✓ bash").len(), 1);
        assert_eq!(paint(&mut host, size, "a.rs").len(), 1);
        for hidden in [
            "HIDDEN_THOUGHT",
            "HIDDEN_OUTPUT",
            "tui-test-key",
            "SYNTHETIC_ARGUMENT",
            "SECRET_RESULT",
        ] {
            assert!(paint(&mut host, size, hidden).is_empty(), "{hidden}");
        }
        assert_eq!(paint(&mut host, (109, 36), "▸ Activity"), [p]);
        assert!(host.state.open_activity.is_none());
        assert!(paint(&mut host, size, "a.rs").is_empty());
        shortcut(&mut host, size).await;
        assert_eq!(paint(&mut host, size, "a.rs").len(), 1);
        host.state.change_view(Setting::Verbosity, false);
        assert!(host.state.open_activity.is_none() && host.state.activity_target.is_none());
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn activity_ignores_stale_covered_unpaired_denied_and_oversized_groups() {
        let endpoint = MockAnthropic::start().await;
        let size = (110, 36);
        for scenario in [
            "drag",
            "scroll",
            "resize",
            "settings",
            "quiet",
            "capture",
            "epoch",
            "owner",
            "missing",
            "changed",
            "blocked",
            "archive",
            "policy",
            "large",
            "selection",
            "repeat",
            "release",
            "worker",
            "duplicate",
            "merged",
            "workspace",
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            if scenario == "policy" {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
            }
            let mut host = test_host(&fixture).await;
            if scenario == "merged" {
                append(&host, "before", "prior command".into(), false);
            }
            grouped(&host, "read", "a.rs");
            grouped(&host, "glob", "b.rs");
            if scenario == "large" {
                for i in 2..65 {
                    grouped(&host, "read", &format!("entry_{i}"));
                }
            }
            host.load_session(host.session_id).await;
            let point = paint(&mut host, size, "▸ Explored")[0];
            mouse(&mut host, DOWN, point).await;
            match scenario {
                "drag" => {
                    mouse(
                        &mut host,
                        MouseEventKind::Drag(MouseButton::Left),
                        (point.0 + 1, point.1),
                    )
                    .await
                }
                "scroll" => mouse(&mut host, MouseEventKind::ScrollDown, point).await,
                "resize" => {
                    paint(&mut host, (111, 36), "▸");
                    paint(&mut host, size, "▸");
                }
                "settings" => host.state.view.hide_tool_details = true,
                "quiet" => {
                    host.state.mini_replay = Some(20);
                    host.state.mini_quiet = true;
                }
                "capture" => host.state.view.mouse_capture = false,
                "epoch" => host.state.transcript_epoch += 1,
                "owner" => host.checkout_owner = Arc::new(()),
                "missing" => host.state.paired_outputs.clear(),
                "changed" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[1] else {
                        panic!("card")
                    };
                    card.argument_label = "different heading".into();
                }
                "blocked" => host.state.busy = true,
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(host.session_id, true)
                        .unwrap();
                }
                "selection" => host.state.selected_tool = Some(0),
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "duplicate" => {
                    host.state.transcript[1] = host.state.transcript[0].clone();
                    host.state
                        .paired_outputs
                        .insert(1, host.state.paired_outputs[&0]);
                    paint(&mut host, size, "▸");
                    mouse(&mut host, DOWN, point).await;
                }
                "workspace" => host.state.workspace_root.push("changed"),
                "merged" => {
                    let TranscriptEntry::Tool(card) = &mut host.state.transcript[0] else {
                        panic!("card")
                    };
                    card.name = "read".into();
                }
                "repeat" | "release" => {
                    use crossterm::event::KeyEventKind;
                    host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
                    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                        KeyCode::Char('k'),
                        KeyModifiers::NONE,
                        if scenario == "repeat" {
                            KeyEventKind::Repeat
                        } else {
                            KeyEventKind::Release
                        },
                    )))
                    .await;
                }
                "policy" | "large" => {}
                _ => unreachable!(),
            }
            mouse(&mut host, UP, point).await;
            assert!(host.state.open_activity.is_none(), "{scenario}");
            assert!(
                (0..host.state.tool_count()).all(|i| !expanded(&host, i)),
                "{scenario}"
            );
            assert!(host.state.composer.is_empty(), "{scenario}");
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
    fn summary(tail: &str) -> TranscriptEntry {
        TranscriptEntry::Compaction {
            summary: format!("{}{}", "summary line\n".repeat(16), tail),
        }
    }

    #[tokio::test]
    async fn mono_transcript_summary_uses_the_same_title_and_hint_hit_cells() {
        use crate::tui::theme::ColorMode;
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = Some(50);
        host.state.composer.set_text("draft kept");
        let entry = host.state.transcript.len();
        let tail = "unchanged ⟳ · summary";
        host.state.transcript.push(summary(tail));
        let size = (112, 46);
        host.state.colors.choice = Some(ColorMode::Always);
        let title = paint(&mut host, size, "⟳ context compacted");
        let hint = paint(&mut host, size, "Ctrl+X C to expand");
        assert_eq!(title.len(), 1);
        assert_eq!(hint.len(), 1);
        host.state.colors.choice = Some(ColorMode::Never);
        assert_eq!(paint(&mut host, size, "= context compacted"), title);
        assert_eq!(paint(&mut host, size, "more summary lines - ").len(), 1);
        assert_eq!(paint(&mut host, size, "Ctrl+X C to expand"), hint);
        click(&mut host, (hint[0].0 - 1, hint[0].1)).await;
        assert!(paint(&mut host, size, tail).is_empty());
        click(&mut host, hint[0]).await;
        assert_eq!(paint(&mut host, size, tail).len(), 1);
        let header = paint(&mut host, size, "= context compacted")[0];
        click(&mut host, header).await;
        assert!(host.state.summary_folded(entry));
        let folded = paint(
            &mut host,
            size,
            "= context compacted - summary folded - Ctrl+X C",
        );
        assert_eq!(folded.len(), 1);
        click(&mut host, folded[0]).await;
        assert_eq!(paint(&mut host, size, tail).len(), 1);
        assert_eq!(host.state.composer.text(), "draft kept");
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn summary_click_keeps_the_painted_header_in_place_across_wraps_and_hidden_thoughts() {
        let endpoint = MockAnthropic::start().await;
        for mini in [None, Some(50)] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.state.view.hide_thinking = true;
            host.state.composer.set_text("draft kept");
            host.state.transcript.extend([
                TranscriptEntry::User {
                    text: "wrapped lead-in Ω ".repeat(320),
                },
                TranscriptEntry::Reasoning {
                    message_id: Uuid::new_v4(),
                    text: "hidden thought\n".repeat(60),
                },
            ]);
            let first = host.state.transcript.len();
            host.state.transcript.extend([
                TranscriptEntry::Compaction {
                    summary: format!("step one\n{}last step", "work in progress\n".repeat(60)),
                },
                TranscriptEntry::Assistant {
                    message_id: Uuid::new_v4(),
                    text: format!("{}last reply", "after the summary\n".repeat(7)),
                },
            ]);
            host.state.folded_summaries.insert(first, true);
            let title = "context compacted";
            for size in [(83, 33), (109, 37)] {
                host.state.follow_latest();
                let header = paint(&mut host, size, title)[0];
                assert!(host.state.viewport_line > 0);
                assert_eq!(host.state.scroll_back, 0);
                assert!(paint(&mut host, size, "hidden thought").is_empty());
                assert_eq!(paint(&mut host, size, "last reply").len(), 1);
                mouse(&mut host, DOWN, header).await;
                host.state.view.hide_thinking = false;
                assert!(!paint(&mut host, size, "hidden thought").is_empty());
                mouse(&mut host, UP, header).await;
                assert!(host.state.summary_folded(first));
                host.state.view.hide_thinking = true;
                assert_eq!(paint(&mut host, size, title), [header]);
                mouse(&mut host, DOWN, header).await;
                let smaller = (size.0 - 6, size.1 - 3);
                host.handle_terminal_event(Event::Resize(smaller.0, smaller.1))
                    .await;
                paint(&mut host, smaller, title);
                mouse(&mut host, UP, header).await;
                assert!(host.state.summary_folded(first));
                assert_eq!(paint(&mut host, size, title), [header]);
                click(&mut host, header).await;
                assert!(!host.state.summary_folded(first));
                assert_eq!(paint(&mut host, size, title), [header]);
                assert!(host.state.scroll_back > 0);
                assert_eq!(paint(&mut host, size, "step one").len(), 1);
                assert!(paint(&mut host, size, "hidden thought").is_empty());
                click(&mut host, header).await;
                assert!(host.state.summary_folded(first));
                assert_eq!(paint(&mut host, size, title), [header]);
                assert_eq!(host.state.scroll_back, 0);
                assert_eq!(paint(&mut host, size, "last reply").len(), 1);
                assert_eq!(host.state.composer.text(), "draft kept");

                // A keyboard jump still puts the selected summary at the
                // top, so the first step is immediately readable.
                host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
                host_key_plain(&mut host, KeyCode::Char('c')).await;
                let top = paint(&mut host, size, title)[0];
                assert!(top.1 < header.1);
                assert_eq!(host.state.viewport_entry, Some(first));
                assert_eq!(host.state.viewport_line, 0);
                assert_eq!(paint(&mut host, size, "step one").len(), 1);
                click(&mut host, top).await;
                assert!(host.state.summary_folded(first));
            }

            // In a shorter viewport the last line of the preview is the
            // only disclosure control on screen. Reveal the first step.
            host.state.folded_summaries.remove(&first);
            host.state.follow_latest();
            let size = (95, 24);
            let hint = paint(&mut host, size, "Ctrl+X C to expand")[0];
            assert!(paint(&mut host, size, title).is_empty());
            assert_eq!(host.state.viewport_entry, Some(first));
            assert!(host.state.viewport_line > 0);
            click(&mut host, hint).await;
            assert_eq!(paint(&mut host, size, title).len(), 1);
            assert_eq!(host.state.viewport_line, 0);
            assert_eq!(paint(&mut host, size, "step one").len(), 1);
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn effective_fold_summary_uses_only_current_hint_cells_when_the_leader_changes() {
        let endpoint = MockAnthropic::start().await;
        for (profile, f11, hint) in [
            ("{}", true, "Ctrl+X/F11 C to expand"),
            (r#"{"leader":"f11"}"#, false, "F11 C to expand"),
            (r#"{"leader":"f5,f11"}"#, false, "F11 C to expand"),
            (r#"{"leader":"none"}"#, false, "Click to expand"),
            (r#"{"prompt_queue":"<leader>c"}"#, false, "Click to expand"),
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            host.state.keymap = serde_json::from_str(profile).unwrap();
            host.state.view.f11_leader = f11;
            let entry = host.state.transcript.len();
            host.state.transcript.push(summary("private tail"));
            let size = (112, 44);
            assert!(paint(&mut host, size, "Ctrl+X C").is_empty());
            let row = paint(&mut host, size, hint);
            assert_eq!(row.len(), 1, "{profile}");
            let (x, y) = row[0];
            click(&mut host, (x + hint.len() as u16, y)).await;
            assert!(paint(&mut host, size, "private tail").is_empty());
            click(&mut host, (x + hint.len() as u16 - 1, y)).await;
            assert_eq!(paint(&mut host, size, "private tail").len(), 1);
            let header = paint(&mut host, size, "context compacted")[0];
            click(&mut host, header).await;
            assert!(host.state.summary_folded(entry));
            let action = hint
                .strip_suffix(" to expand")
                .filter(|key| *key != "Click")
                .unwrap_or(hint);
            assert_eq!(
                paint(&mut host, size, &format!("summary folded · {action}")).len(),
                1
            );
            if hint.starts_with("Click") {
                host.state.view.mouse_capture = false;
                assert!(paint(&mut host, size, "Click").is_empty());
                assert!(paint(&mut host, size, "Ctrl+X C").is_empty());
                host.state.folded_summaries.clear();
                assert_eq!(
                    paint(&mut host, size, "/settings compaction summaries").len(),
                    1
                );
                assert!(paint(&mut host, size, "private tail").is_empty());
            }
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn clicking_the_compaction_header_or_hint_targets_only_that_summary() {
        let endpoint = MockAnthropic::start().await;
        for mini in [false, true] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            let mut host = test_host(&fixture).await;
            if mini {
                host.state.mini_replay = Some(50);
            }
            host.state.view.hide_tool_details = true;
            host.state.composer.set_text("draft kept");
            let view = host.state.view;
            let first = host.state.transcript.len();
            host.state.transcript.extend([
                summary("visible only after opening"),
                TranscriptEntry::Compaction {
                    summary: "small second summary".into(),
                },
                TranscriptEntry::Assistant {
                    message_id: Uuid::new_v4(),
                    text: "⟳ context compacted\nCtrl+X C to expand".into(),
                },
            ]);
            let size = (100, 45);
            let titles = paint(&mut host, size, "context compacted");
            assert_eq!(titles.len(), 3);
            let hints = paint(&mut host, size, "Ctrl+X C to expand");
            assert_eq!(hints.len(), 2);
            assert!(paint(&mut host, size, "visible only after opening").is_empty());
            // The assistant's identical message is still plain text.
            click(&mut host, titles[2]).await;
            assert_eq!(paint(&mut host, size, "Ctrl+X C to expand"), hints);
            click(&mut host, hints[1]).await;
            assert!(host.state.folded_summaries.is_empty());
            paint(&mut host, size, "context compacted");
            host.state.navigation_cursor = Some(first + 1);
            click(&mut host, hints[0]).await;
            assert_eq!(host.state.navigation_cursor, Some(first));
            assert!(!host.state.summary_preview(first) && !host.state.summary_folded(first));
            assert!(host.state.summary_preview(first + 1));
            assert_eq!(
                paint(&mut host, size, "visible only after opening").len(),
                1
            );
            let p = paint(&mut host, size, "context compacted")[0];
            click(&mut host, p).await;
            assert!(host.state.summary_folded(first));
            assert!(paint(&mut host, size, "visible only after opening").is_empty());
            let folded = paint(&mut host, size, "summary folded")[0];
            click(&mut host, folded).await;
            assert_eq!(
                paint(&mut host, size, "visible only after opening").len(),
                1
            );
            let second = paint(&mut host, size, "context compacted")[1];
            click(&mut host, second).await;
            assert!(host.state.summary_folded(first + 1));
            assert!(paint(&mut host, size, "small second summary").is_empty());
            host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
            host_key_plain(&mut host, KeyCode::Char('c')).await;
            assert_eq!(paint(&mut host, size, "small second summary").len(), 1);
            assert_eq!(host.state.composer.text(), "draft kept");
            assert_eq!(host.state.view, view);
            assert!(host.state.overlay.is_none());
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn summary_palette_rechecks_the_same_protected_source_and_live_owner() {
        let endpoint = MockAnthropic::start().await;
        for cause in [
            "resize",
            "resize-event",
            "focus",
            "paste",
            "reselect",
            "repeat",
            "synthetic",
            "changed",
            "same-size",
            "owner",
            "archive",
            "policy",
            "secret",
            "joined",
            "sensitive",
            "controls",
            "worker",
            "busy",
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            if cause == "policy" {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
            }
            let mut host = test_host(&fixture).await;
            host.state.composer.set_text("preserve this draft");
            let index = host.state.transcript.len();
            let tail = match cause {
                "secret" => "tui-test-key",
                "joined" => "tui-test\n-key",
                "sensitive" => "Authorization: PRIVATE_TAIL",
                "controls" => "unsafe\u{202e}tail",
                _ => "PRIVATE_TAIL",
            };
            host.state.transcript.push(summary(tail));
            let size = (105, 41);
            assert_eq!(paint(&mut host, size, "context compacted").len(), 1);
            super::super::palette::search_transcript(&mut host, "session.compaction.toggle").await;
            assert_eq!(
                paint(&mut host, size, "Toggle compaction summary").len(),
                1,
                "{cause}"
            );
            match cause {
                "resize" => {
                    paint(&mut host, (19, 34), "Toggle");
                    paint(&mut host, size, "Toggle");
                }
                "resize-event" => {
                    host.handle_terminal_event(Event::Resize(19, 34)).await;
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste(" ".into())).await;
                }
                "reselect" => {
                    key(&mut host, KeyCode::Up).await;
                    key(&mut host, KeyCode::Down).await;
                }
                "changed" => host.state.transcript_epoch += 1,
                "same-size" => host.state.transcript[index] = summary("ANOTHER_TAIL"),
                "owner" => host.checkout_owner = Arc::new(()),
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(host.session_id, true)
                        .unwrap();
                }
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "busy" => host.state.busy = true,
                _ => {}
            }
            match cause {
                "synthetic" => host_key_plain(&mut host, KeyCode::Enter).await,
                "repeat" => {
                    let mut enter = KeyEvent::from(KeyCode::Enter);
                    enter.kind = crossterm::event::KeyEventKind::Repeat;
                    host.handle_terminal_event(Event::Key(enter)).await;
                }
                _ => key(&mut host, KeyCode::Enter).await,
            }
            assert!(host.state.summary_preview(index), "{cause}");
            assert!(host.state.folded_summaries.is_empty(), "{cause}");
            assert_eq!(host.state.composer.text(), "preserve this draft", "{cause}");
            let page = fork_picker::draw(&mut host, size.0, size.1);
            for hidden in ["PRIVATE_TAIL", "ANOTHER_TAIL", "tui-test", "unsafe\u{202e}"] {
                assert!(!page.contains(hidden), "{cause}");
            }
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn summary_click_does_not_open_a_stale_private_or_unpainted_tail() {
        let endpoint = MockAnthropic::start().await;
        for cause in [
            "wheel",
            "resize",
            "resize_event",
            "drag",
            "shift",
            "stale",
            "changed",
            "same_size",
            "owner",
            "quiet",
            "archive",
            "draft",
            "event",
            "policy",
            "secret",
            "joined",
            "controls",
            "sensitive",
            "worker",
            "active",
            "capture",
            "clipped",
            "large",
        ] {
            let fixture = TuiFixture::new(&endpoint.base_url);
            if cause == "policy" {
                fixture.write_global_config("[permissions.read]\n'history://search'='deny'\n");
            }
            let mut host = test_host(&fixture).await;
            let index = host.state.transcript.len();
            let private = match cause {
                "secret" => "tui-test-key".into(),
                "joined" => "tui-test\n-key".into(),
                "sensitive" => "Authorization: PRIVATE_TAIL".into(),
                "controls" => "unsafe\u{202e}tail".into(),
                "large" => "x".repeat(129 * 1024),
                _ => "PRIVATE_TAIL".to_owned(),
            };
            host.state.transcript.push(summary(&private));
            let size = (95, 37);
            let mut point = paint(&mut host, size, "Ctrl+X C to expand")[0];
            if cause == "clipped" {
                let small = (40, 37);
                assert!(paint(&mut host, small, "Ctrl+X C to expand").is_empty());
                point = paint(&mut host, small, "Ctrl+X")[0];
            }
            mouse(&mut host, DOWN, point).await;
            match cause {
                "wheel" => mouse(&mut host, MouseEventKind::ScrollUp, point).await,
                "resize" => {
                    paint(&mut host, (94, 37), "context");
                    paint(&mut host, size, "context");
                }
                "resize_event" => {
                    host.handle_terminal_event(Event::Resize(95, 36)).await;
                }
                "drag" => mouse(&mut host, MouseEventKind::Drag(MouseButton::Left), point).await,
                "shift" => point.0 += 1,
                "stale" => host.state.transcript_epoch += 1,
                "changed" => host.state.view.markdown_source = true,
                "same_size" => host.state.transcript[index] = summary("ANOTHER_TAIL"),
                "owner" => host.checkout_owner = Arc::new(()),
                "quiet" => {
                    host.state.mini_replay = Some(10);
                    host.state.mini_quiet = true;
                }
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(host.session_id, true)
                        .unwrap();
                }
                "draft" => host_key_plain(&mut host, KeyCode::Char('x')).await,
                "event" => key(&mut host, KeyCode::Char('x')).await,
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "active" => host.state.busy = true,
                "capture" => host.state.view.mouse_capture = false,
                _ => {}
            }
            mouse(&mut host, UP, point).await;
            assert!(host.state.summary_preview(index), "{cause}");
            assert!(host.state.folded_summaries.is_empty(), "{cause}");
            assert!(
                host.state.overlay.is_none() && host.state.navigation_cursor.is_none(),
                "{cause}"
            );
            let screen = fork_picker::draw(&mut host, size.0, size.1);
            assert!(
                !screen.contains("PRIVATE_TAIL")
                    && !screen.contains("ANOTHER_TAIL")
                    && !screen.contains("tui-test"),
                "{cause}"
            );
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}

#[tokio::test]
async fn tool_page_copy_is_discoverable_only_when_the_whole_action_is_visible() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    setup(&mut host).await;
    let _ = draw(&mut host);
    open(&mut host).await;
    let frame = draw(&mut host);
    assert!(frame.contains("o Copy page"), "{frame}");
    let narrow = fork_picker::draw(&mut host, 25, 12);
    assert!(narrow.contains("/ Find") && !narrow.contains("Copy"));
    let _ = draw(&mut host);
    key(&mut host, KeyCode::Char('/')).await;
    let searching = draw(&mut host);
    assert!(!searching.contains("o Copy page"));
    key(&mut host, KeyCode::Char('o')).await;
    assert_eq!(current(&host).query.as_str(), "o");
    assert_eq!(host.state.composer.text(), "Unsent, stay here");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
async fn tool_page_press(host: &mut Host, event: KeyEvent) -> Option<String> {
    let mut text = None;
    let accepted = host
        .tool_page_from_key(event, async |value| {
            assert!(text.replace(value.to_owned()).is_none());
            Ok("Copied to clipboard.")
        })
        .await;
    assert!(text.is_none() || accepted);
    text
}

fn tool_page_key() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)
}

#[tokio::test]
async fn tool_page_copy_sends_only_the_visible_lines_once_and_leaves_the_draft_intact() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if mini {
            host.state.mini_replay = Some(20);
        }
        setup(&mut host).await;
        let sid = host.session_id;
        let saved = host.runtime.repository.load_messages(sid).unwrap();
        let _ = draw(&mut host);
        open(&mut host).await;
        assert!(host.awaiting_confirmation_frame());
        assert!(tool_page_press(&mut host, tool_page_key()).await.is_none());
        let top = fork_picker::draw(&mut host, 78, 8);
        assert!(
            top.contains("o Copy page") && top.contains("step 003") && !top.contains("step 004")
        );
        assert!(!host.awaiting_confirmation_frame());
        let got = tool_page_press(&mut host, tool_page_key()).await.unwrap();
        assert_eq!(got, lines().lines().take(5).collect::<Vec<_>>().join("\n"));
        assert!(tool_page_press(&mut host, tool_page_key()).await.is_none());
        let confirmed = fork_picker::draw(&mut host, 78, 8);
        assert!(confirmed.contains("Copied to clipboard.") && !confirmed.contains("o Copy page"));
        assert!(!format!("{:?}", current(&host)).contains("COMPILER"));
        key(&mut host, KeyCode::End).await;
        assert!(tool_page_press(&mut host, tool_page_key()).await.is_none());
        let bottom = fork_picker::draw(&mut host, 78, 8);
        assert!(bottom.contains("o Copy page") && bottom.contains("LAST_DIAGNOSTIC"));
        let got = tool_page_press(&mut host, tool_page_key()).await.unwrap();
        assert_eq!(got, lines().lines().skip(89).collect::<Vec<_>>().join("\n"));
        assert!(!got.contains("SYNTHETIC_ARGUMENT_NOT_OUTPUT"));
        key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "Unsent, stay here");
        assert_eq!(host.runtime.repository.load_messages(sid).unwrap(), saved);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tool_page_copy_preserves_hard_lines_wrapped_graphemes_and_redactions_without_hidden_bytes()
{
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let lead = "x".repeat(38);
    let two_rows = "界".repeat(38);
    let start = format!("{lead}{two_rows}");
    let private = "Authorization: PRIVATE_SENTINEL";
    let last = "OK\tcafe\u{301} 😀";
    append(
        &host,
        "mixed",
        format!("{start}\n{private}\n\n{last}"),
        false,
    );
    host.load_session(host.session_id).await;
    let _ = draw(&mut host);
    open(&mut host).await;
    let first = fork_picker::draw(&mut host, 40, 6);
    assert!(first.contains("o Copy page") && !first.contains("private"));
    assert_eq!(
        tool_page_press(&mut host, tool_page_key()).await.as_deref(),
        Some(start.as_str())
    );
    key(&mut host, KeyCode::Down).await;
    let mid = fork_picker::draw(&mut host, 40, 6);
    assert!(mid.contains("[private line omitted]") && !mid.contains("PRIVATE_SENTINEL"));
    assert_eq!(
        tool_page_press(&mut host, tool_page_key()).await.unwrap(),
        format!("{two_rows}\n[private line omitted]")
    );
    key(&mut host, KeyCode::End).await;
    let end = fork_picker::draw(&mut host, 40, 6);
    assert!(!end.contains("PRIVATE_SENTINEL") && end.contains("[private line omitted]"));
    let got = tool_page_press(&mut host, tool_page_key()).await.unwrap();
    assert_eq!(got, "[private line omitted]\n\nOK    cafe\u{301} 😀");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tool_page_copy_rechecks_pair_visibility_policy_geometry_and_fresh_physical_keys() {
    use crossterm::event::KeyEventKind;
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    for case in [
        "resize",
        "geometry",
        "focus",
        "paste",
        "scroll",
        "search",
        "repeat",
        "release",
        "ctrl",
        "altgr",
        "narrow",
        "height",
        "busy",
        "owner",
        "archive",
        "hidden",
        "changed_policy",
        "agent",
        "new_secret",
        "mutation",
        "unpaired",
        "altered",
        "permission",
        "wrong_model",
        "invalid_bounds",
        "worker",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        setup(&mut host).await;
        let _ = draw(&mut host);
        open(&mut host).await;
        assert!(draw(&mut host).contains("o Copy page"));
        let mut input = tool_page_key();
        match case {
            "resize" => {
                host.handle_terminal_event(Event::Resize(33, 11)).await;
            }
            "geometry" => {
                let Overlay::ToolOutput(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.check_screen(ratatui::layout::Size::new(40, 10));
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("o".into())).await;
            }
            "scroll" => key(&mut host, KeyCode::Down).await,
            "search" => key(&mut host, KeyCode::Char('/')).await,
            "repeat" => input.kind = KeyEventKind::Repeat,
            "release" => input.kind = KeyEventKind::Release,
            "ctrl" => input.modifiers = KeyModifiers::CONTROL,
            "altgr" => input.modifiers = KeyModifiers::CONTROL | KeyModifiers::ALT,
            "narrow" => {
                let _ = fork_picker::draw(&mut host, 30, 20);
            }
            "height" => {
                let _ = fork_picker::draw(&mut host, 95, 5);
            }
            "busy" => host.state.busy = true,
            "owner" => host.session_id = Uuid::new_v4(),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "hidden" => host.state.view.hide_tool_details = true,
            "changed_policy" => fixture.write_global_config("[permissions]\nread='deny'\n"),
            "agent" => host.state.active_agent = Some("changed".into()),
            "new_secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "NEW_API_KEY",
                        "LAST_DIAGNOSTIC",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "mutation" => {
                let item = host
                    .state
                    .transcript
                    .iter_mut()
                    .find_map(|entry| match entry {
                        TranscriptEntry::Tool(card) => Some(card),
                        _ => None,
                    })
                    .unwrap();
                item.output.push('x');
            }
            "unpaired" => host.state.paired_outputs.clear(),
            "altered" => {
                let Overlay::ToolOutput(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.body.replace_range(..2, "XX");
            }
            "invalid_bounds" => {
                let Overlay::ToolOutput(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.rows[2].start += 1;
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "file".into(),
                description: None,
            }),
            "wrong_model" => host.state.model_id = "another".into(),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            _ => unreachable!(),
        }
        assert!(tool_page_press(&mut host, input).await.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), "Unsent, stay here", "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn tool_page_copy_enforces_the_clipboard_budget_and_keeps_failures_out_of_chat() {
    let provider = MockAnthropic::start().await;
    let limit = crate::tui::clipboard::MAX_BYTES;
    for n in [limit, limit + 1] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        append(&host, "bounded", "x".repeat(n), false);
        host.load_session(host.session_id).await;
        host.state.composer.set_text("keep me");
        let _ = draw(&mut host);
        open(&mut host).await;
        let large = fork_picker::draw(&mut host, 1026, 78);
        assert_eq!(large.contains("o Copy page"), n == limit);
        let copied = tool_page_press(&mut host, tool_page_key()).await;
        assert_eq!(copied.as_deref().map(str::len), (n == limit).then_some(n));
        key(&mut host, KeyCode::Home).await;
        let first = fork_picker::draw(&mut host, 52, 8);
        assert!(first.contains("o Copy page"));
        let before = host.state.transcript.len();
        assert!(
            host.tool_page_from_key(tool_page_key(), async |text| {
                assert_eq!(text.len(), 250);
                Err(std::io::Error::other("PRIVATE_IO_DETAIL"))
            })
            .await
        );
        let failed = draw(&mut host);
        assert!(failed.contains("Clipboard unavailable.") && !failed.contains("PRIVATE_IO_DETAIL"));
        assert_eq!(host.state.transcript.len(), before);
        assert_eq!(host.state.composer.text(), "keep me");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
