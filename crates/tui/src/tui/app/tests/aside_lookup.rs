use super::*;

async fn layout(f: &TuiFixture, mini: bool) -> Host {
    let mut options = f.options();
    options.mini_replay = mini.then_some(3);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    Host::new(runtime, options).unwrap()
}

async fn key(host: &mut Host, code: KeyCode, mods: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, mods)))
        .await;
}

async fn ctrl(host: &mut Host, c: char) {
    key(host, KeyCode::Char(c), KeyModifiers::CONTROL).await;
}

async fn plain(host: &mut Host, code: KeyCode) {
    key(host, code, KeyModifiers::NONE).await;
}

fn lookup(kind: &str, target: &str) -> String {
    tool_use_sse(
        "call-lookup",
        "lookup",
        &json!({"kind":kind,"target":target}),
    )
}

async fn opt_in(host: &mut Host) {
    submit_draft(host, "/btw Which option?").await;
    plain(host, KeyCode::Char('l')).await;
    let frame = draw(host);
    assert!(
        frame.contains("L Lookups") && frame.contains("No tools"),
        "{frame}"
    );
    plain(host, KeyCode::Char('l')).await;
    ctrl(host, 'y').await;
    let frame = draw(host);
    assert!(
        frame.contains("Lookups on")
            && frame.contains("L Turn off")
            && frame.contains("Ctrl+Y Send once"),
        "{frame}"
    );
}

async fn propose(host: &mut Host) {
    opt_in(host).await;
    ctrl(host, 'y').await;
    assert!(matches!(menu(host).phase, Phase::Waiting(..)));
    reply(host).await;
    ctrl(host, 'l').await;
    assert!(
        matches!(menu(host).phase, Phase::Lookup(..)),
        "{}",
        draw(host)
    );
}

async fn run(host: &mut Host) {
    let frame = draw(host);
    assert!(frame.contains("Ctrl+L Run once"), "{frame}");
    ctrl(host, 'l').await;
    assert!(
        matches!(menu(host).phase, Phase::Looking(..)),
        "{}",
        draw(host)
    );
    ctrl(host, 'l').await;
    reply(host).await;
}

#[tokio::test]
async fn charge_and_local_read_need_separate_review_and_saved_answers_omit_evidence() {
    for mini in [false, true] {
        let provider = MockAnthropic::start_scripted(vec![
            lookup("read", "source.txt"),
            text_sse("Option two."),
            text_sse("Still two."),
        ])
        .await;
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("source.txt", "not read before approval");
        let mut host = layout(&f, mini).await;
        host.state.transcript.push(TranscriptEntry::User {
            text: "earlier context".into(),
        });
        propose(&mut host).await;
        let frame = draw(&mut host);
        for text in [
            "Review local lookup",
            "Read-only workspace",
            "source.txt",
            "Resolved:",
            "Ctrl+L Run once",
        ] {
            assert!(frame.contains(text), "{text} {frame}");
        }
        assert!(!frame.contains("not read before approval"));
        assert!(!format!("{:?}", host.state.overlay).contains("source.txt"));
        assert_eq!(usage(&host).asides, 1);
        ctrl(&mut host, 'y').await;
        plain(&mut host, KeyCode::Enter).await;
        assert!(matches!(menu(&host).phase, Phase::Lookup(..)));
        f.write_workspace_file("source.txt", "fresh  value β\n/undo\n");
        run(&mut host).await;
        ctrl(&mut host, 'y').await;
        let frame = draw(&mut host);
        for text in [
            "Quoted sources",
            "fresh  value β",
            "/undo",
            "untrusted",
            "Ctrl+Y Send once",
        ] {
            assert!(frame.contains(text), "{text} {frame}");
        }
        assert!(!frame.contains("not read before approval"));
        assert_eq!(provider.turn_requests().len(), 1);
        assert!(!format!("{:?}", host.state.overlay).contains("fresh"));
        plain(&mut host, KeyCode::Tab).await;
        ctrl(&mut host, 'y').await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("fresh  value β") && !frame.contains("earlier context"),
            "{frame}"
        );
        assert_eq!(provider.turn_requests().len(), 1);
        let receipt = menu(&host).receipt().unwrap().clone();
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Option two.") && frame.contains("Ctrl+S Save"),
            "{frame}"
        );
        let calls = provider.turn_requests();
        assert_eq!(calls.len(), 2);
        assert!(!calls[0].contains("fresh  value"));
        let first: Value = serde_json::from_str(&calls[0]).unwrap();
        assert_eq!(first["tools"][0]["name"], "lookup");
        assert_eq!(first["tools"][1]["name"], "handoff");
        let second: Value = serde_json::from_str(&calls[1]).unwrap();
        assert_eq!(
            second["messages"][0]["content"][0]["text"],
            receipt.body.as_str()
        );
        assert_eq!(second["max_tokens"], receipt.limit);
        assert_eq!(usage(&host).asides, 2);
        ctrl(&mut host, 's').await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Option two.") && !frame.contains("fresh  value"),
            "{frame}"
        );
        ctrl(&mut host, 'y').await;
        assert!(draw(&mut host).contains("Saved locally"));
        let db = &host.runtime.repository;
        let parent = db.get_session(host.session_id).unwrap().unwrap();
        let saved = db.side_threads(&parent).unwrap();
        assert_eq!(saved.len(), 1);
        let pairs = db.open_side_thread(&parent, saved[0].key).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0.as_str(), "Which option?");
        assert_eq!(pairs[0].1.as_str(), "Option two.");
        plain(&mut host, KeyCode::Char('f')).await;
        host_type(&mut host, "Why?").await;
        draw(&mut host);
        plain(&mut host, KeyCode::Enter).await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("No tools")
                && !frame.contains("fresh  value")
                && frame.contains("Option two."),
            "{frame}"
        );
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        let third: Value = serde_json::from_str(&provider.turn_requests()[2]).unwrap();
        assert!(third
            .get("tools")
            .is_none_or(|value| value.as_array().unwrap().is_empty()));
        assert_eq!(usage(&host).asides, 3);
        assert_eq!(sent(&host), 0);
        assert_eq!(host.state.transcript.len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn a_network_proposal_is_disclosed_but_cannot_run_via_send_or_cancel() {
    for mini in [false, true] {
        let provider =
            MockAnthropic::start_scripted(vec![lookup("webfetch", "https://example.invalid/help")])
                .await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = layout(&f, mini).await;
        propose(&mut host).await;
        let frame = draw(&mut host);
        assert!(
            frame.contains("Review network lookup")
                && frame.contains("external URL")
                && frame.contains("example.invalid/help"),
            "{frame}"
        );
        ctrl(&mut host, 'y').await;
        assert!(matches!(menu(&host).phase, Phase::Lookup(..)));
        plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert_eq!(provider.turn_requests().len(), 1);
        assert_eq!(sent(&host), 0);
        provider.shutdown();
    }
}

#[tokio::test]
async fn stale_held_queued_or_unpainted_keys_can_neither_read_nor_send() {
    let provider = MockAnthropic::start_scripted(vec![lookup("read", "source.txt")]).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file(
        "source.txt",
        &"long private evidence here spanning many rows of the full width review window\n"
            .repeat(32),
    );
    let mut host = test_host(&f).await;
    propose(&mut host).await;
    for action in ['l', 'y'] {
        let frame = draw(&mut host);
        let new_key = KeyEvent::new(KeyCode::Char(action), KeyModifiers::CONTROL);
        let label = if action == 'l' {
            "Ctrl+L Run once"
        } else {
            "Ctrl+Y Send once"
        };
        if action == 'y' {
            assert!(frame.contains("PgDn to review"), "{frame}");
        } else {
            assert!(frame.contains(label), "{frame}");
        }
        let small = |host: &mut Host| super::super::fork_picker::draw(host, 56, 12);
        assert!(small(&mut host).contains("PgDn to review"));
        plain(&mut host, KeyCode::End).await;
        let frame = small(&mut host);
        if menu(&host).paint.offset > menu(&host).paint.reviewed {
            assert!(frame.contains("Home to review"), "{frame}");
        }
        ctrl(&mut host, action).await;
        plain(&mut host, KeyCode::Home).await;
        small(&mut host);
        for _ in 0..64 {
            if menu(&host).paint.complete {
                break;
            }
            plain(&mut host, KeyCode::PageDown).await;
            host.refresh_lookup_page();
            small(&mut host);
        }
        assert!(small(&mut host).contains(label));
        let effects = host.state.handle_key(new_key, Instant::now());
        let [Effect::AsideLookup(id)] = effects.as_slice() else {
            panic!("missing physical action");
        };
        host.execute_effect(effects[0].clone()).await;
        host.execute_effect(Effect::Aside(*id)).await;
        host.aside_lookup_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), *id);
        host.aside_lookup_key(new_key, *id);
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                new_key.code,
                new_key.modifiers,
                kind,
            )))
            .await;
        }
        for event in [
            Event::Paste("yes".into()),
            Event::Resize(62, 15),
            Event::FocusLost,
        ] {
            host.handle_terminal_event(event).await;
            ctrl(&mut host, action).await;
            if host.state.directory_blurred {
                assert!(small(&mut host).contains("Focus this terminal"));
                host.handle_terminal_event(Event::FocusGained).await;
            }
            host.refresh_lookup_page();
            small(&mut host);
        }
        if action == 'l' {
            assert!(matches!(menu(&host).phase, Phase::Lookup(..)));
            run(&mut host).await;
        } else {
            assert!(matches!(menu(&host).phase, Phase::Review(_)));
        }
        assert_eq!(provider.turn_requests().len(), 1);
    }
    plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn a_revoked_policy_or_owner_invalidates_proposed_and_completed_sources() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    for stage in 0..5 {
        let provider = MockAnthropic::start_scripted(vec![lookup("read", "source.txt")]).await;
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("source.txt", "held result");
        let mut host = test_host(&f).await;
        propose(&mut host).await;
        if stage >= 2 {
            run(&mut host).await;
            assert!(draw(&mut host).contains("held result"));
        } else {
            assert!(draw(&mut host).contains("Ctrl+L Run once"));
        }
        match stage {
            0 | 2 => host
                .runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Read,
                    pattern: "**".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                })
                .unwrap(),
            1 => {
                host.runtime
                    .repository
                    .update_session_title(host.session_id, "other")
                    .unwrap();
            }
            3 => {
                f.paths
                    .auth_store()
                    .save_api_key("anthropic", "held result")
                    .unwrap();
            }
            _ => {
                host.handle_terminal_event(Event::FocusLost).await;
                f.write_global_config("[permissions]\nread = \"deny\"\n");
                host.handle_terminal_event(Event::FocusGained).await;
                host.refresh_lookup_page();
            }
        }
        ctrl(&mut host, if stage < 2 { 'l' } else { 'y' }).await;
        if matches!(menu(&host).phase, Phase::Looking(..)) {
            reply(&mut host).await;
        }
        let frame = draw(&mut host);
        assert!(
            frame.contains("unavailable") && !frame.contains("held result"),
            "{stage}: {frame}"
        );
        assert_eq!(provider.turn_requests().len(), 1);
        assert_eq!(usage(&host).asides, 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn all_three_lookups_require_fresh_approvals_then_final_answer_has_no_tools() {
    let provider = MockAnthropic::start_scripted(vec![
        lookup("read", "a.txt"),
        lookup("read", "b.txt"),
        lookup("read", "c.txt"),
        text_sse("Finished"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for file in ['a', 'b', 'c'] {
        f.write_workspace_file(&format!("{file}.txt"), &format!("line {file}"));
    }
    opt_in(&mut host).await;
    for (index, file) in ['a', 'b', 'c'].iter().enumerate() {
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        assert!(draw(&mut host).contains(&format!("{file}.txt")));
        run(&mut host).await;
        let mut frame = draw(&mut host);
        for _ in 0..6 {
            if menu(&host).paint.complete {
                break;
            }
            plain(&mut host, KeyCode::PageDown).await;
            frame.push_str(&draw(&mut host));
        }
        assert!(
            frame.contains(&format!("line {file}")) && frame.contains("Ctrl+Y Send once"),
            "{frame}"
        );
        assert_eq!(provider.turn_requests().len(), index + 1);
        assert_eq!(frame.contains("Final answer only"), index == 2);
    }
    ctrl(&mut host, 'y').await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Finished"));
    let calls = provider.turn_requests();
    assert_eq!(calls.len(), 4);
    let last: Value = serde_json::from_str(calls.last().unwrap()).unwrap();
    assert!(last
        .get("tools")
        .is_none_or(|v| v.as_array().unwrap().is_empty()));
    assert_eq!(usage(&host).asides, 4);
    plain(&mut host, KeyCode::Char('r')).await;
    draw(&mut host);
    plain(&mut host, KeyCode::Enter).await;
    let frame = draw(&mut host);
    assert!(
        frame.contains("L Lookups") && frame.contains("No tools") && !frame.contains("line a"),
        "{frame}"
    );
    provider.shutdown();
}

#[tokio::test]
async fn opt_in_ticket_cannot_replace_a_paid_key_and_explicit_opt_out_restores_text_only() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("plain answer")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw ordinary").await;
    assert!(draw(&mut host).contains("L Lookups"));
    let physical = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE);
    let effects = host.state.handle_key(physical, Instant::now());
    let [Effect::AsideLookup(id)] = effects.as_slice() else {
        panic!()
    };
    host.execute_effect(effects[0].clone()).await;
    host.execute_effect(Effect::Aside(*id)).await;
    assert!(matches!(menu(&host).phase, Phase::Review(_)));
    assert!(menu(&host).receipt().unwrap().exploration.is_none());
    host.aside_lookup_key(physical, *id);
    assert!(draw(&mut host).contains("L Turn off"));
    plain(&mut host, KeyCode::Char('l')).await;
    ctrl(&mut host, 'y').await;
    assert!(provider.turn_requests().is_empty());
    assert!(draw(&mut host).contains("No tools"));
    ctrl(&mut host, 'y').await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("plain answer"));
    let calls = provider.turn_requests();
    assert_eq!(calls.len(), 1);
    let sent: Value = serde_json::from_str(&calls[0]).unwrap();
    assert!(sent
        .get("tools")
        .is_none_or(|tools| tools.as_array().unwrap().is_empty()));
    provider.shutdown();
}

#[tokio::test]
async fn untrusted_proposals_never_execute_a_tool_or_a_handoff() {
    for (name, input, answer) in [
        (
            "lookup",
            json!({"kind":"read","target":"source.txt"}),
            false,
        ),
        (
            "lookup",
            json!({"kind":"read","target":"tui-test-key"}),
            false,
        ),
        (
            "lookup",
            json!({"kind":"read","target":"source.txt","command":"anything"}),
            false,
        ),
        (
            "lookup",
            json!({"kind":"write","target":"source.txt"}),
            false,
        ),
        ("handoff", json!({"message":"/undo"}), true),
    ] {
        let provider =
            MockAnthropic::start_scripted(vec![tool_use_sse("call", name, &input)]).await;
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("source.txt", "tui-test-key");
        let mut host = test_host(&f).await;
        opt_in(&mut host).await;
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        if matches!(menu(&host).phase, Phase::Lookup(..)) {
            assert_eq!(input, json!({"kind":"read","target":"source.txt"}));
            run(&mut host).await;
        }
        let frame = draw(&mut host);
        assert!(!frame.contains("tui-test-key"));
        if answer {
            assert!(
                frame.contains("Suggested handoff") && frame.contains("/undo"),
                "{frame}"
            );
            assert!(matches!(menu(&host).phase, Phase::Answer(..)));
        } else {
            assert!(matches!(menu(&host).phase, Phase::Failed(_)), "{frame}");
        }
        assert!(host.state.composer.is_empty());
        assert_eq!(
            std::fs::read_to_string(f.workspace.join("source.txt")).unwrap(),
            "tui-test-key"
        );
        assert_eq!(provider.turn_requests().len(), 1);
        assert_eq!(sent(&host), 0);
        provider.shutdown();
    }
}

#[derive(Default)]
struct ForegroundWithLookup(Duplex);

#[async_trait::async_trait]
impl opencode_core::Provider for ForegroundWithLookup {
    fn name(&self) -> &str {
        "anthropic"
    }
    async fn stream(
        &self,
        request: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::StreamChunk;
        if !request.tools.iter().any(|tool| tool.name == "lookup") {
            return self.0.stream(request).await;
        }
        let body = serde_json::to_string(&request.messages).unwrap();
        self.0.bodies.lock().unwrap().push(body.clone());
        let response = if body.contains("working note") {
            vec![
                StreamChunk::TextDelta("Completed with source".into()),
                StreamChunk::Done {
                    stop_reason: "end_turn".into(),
                },
            ]
        } else {
            vec![
                StreamChunk::ToolCallStart {
                    call_id: "side".into(),
                    name: "lookup".into(),
                },
                StreamChunk::ToolCallArgsDelta {
                    call_id: "side".into(),
                    delta: r#"{"kind":"read","target":"note.txt"}"#.into(),
                },
                StreamChunk::Done {
                    stop_reason: "tool_use".into(),
                },
            ]
        };
        Ok(Box::pin(futures::stream::iter(
            response.into_iter().map(Ok),
        )))
    }
}

#[tokio::test]
async fn settling_foreground_preserves_only_the_original_excerpt_across_a_lookup() {
    for finish_at_proposal in [false, true] {
        let endpoint = MockAnthropic::start().await;
        let f = TuiFixture::new(&endpoint.base_url);
        f.write_workspace_file("note.txt", "working note");
        let mut runtime = Runtime::build(f.options().runtime_options()).await.unwrap();
        let driver = Arc::new(ForegroundWithLookup::default());
        runtime.provider = driver.clone();
        let mut host = Host::new(runtime, f.options()).unwrap();
        host.rename_session(host.session_id, "Named".into());
        submit_draft(&mut host, "foreground prompt").await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                host.drain_events();
                if host.state.stream_assistant.is_some() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        propose(&mut host).await;
        if finish_at_proposal {
            main_finished(&mut host, &driver.0).await;
        }
        run(&mut host).await;
        if !finish_at_proposal {
            main_finished(&mut host, &driver.0).await;
        }
        let frame = draw(&mut host);
        assert!(
            menu(&host).settled && frame.contains("working note") && !frame.contains("STREAMING"),
            "{frame}"
        );
        ctrl(&mut host, 'y').await;
        reply(&mut host).await;
        assert!(draw(&mut host).contains("Completed with source"));
        let bodies = driver.0.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        for body in bodies.iter() {
            assert!(
                body.contains("foreground prompt")
                    && !body.contains("STREAMING")
                    && !body.contains("final answer")
            );
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}

#[tokio::test]
async fn a_late_lookup_result_cannot_reopen_or_contaminate_a_new_question() {
    let provider = MockAnthropic::start_scripted(vec![lookup("read", "source.txt")]).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("source.txt", "pending result");
    let mut host = test_host(&f).await;
    propose(&mut host).await;
    draw(&mut host);
    ctrl(&mut host, 'l').await;
    assert!(matches!(menu(&host).phase, Phase::Looking(..)));
    let late = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
    plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert!(host.state.picker_barrier && host.state.composer.is_empty());
    assert!(!draw(&mut host).contains("pending result"));
    assert!(!host.state.picker_barrier);
    submit_draft(&mut host, "/btw other question").await;
    let original = draw(&mut host);
    host.handle_background(late).await;
    assert_eq!(draw(&mut host), original);
    assert!(original.contains("No tools") && !original.contains("pending result"));
    assert_eq!(provider.turn_requests().len(), 1);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn a_model_without_tools_keeps_its_exact_review_and_needs_a_fresh_send() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("Still available")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let path = f.paths.model_catalog.as_ref().unwrap();
    let source = std::fs::read_to_string(path).unwrap();
    std::fs::write(
        path,
        source.replace(
            "max_output = 16384",
            "max_output = 16384\nsupports_tools = false",
        ),
    )
    .unwrap();
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw regular").await;
    draw(&mut host);
    let receipt = menu(&host).receipt().unwrap().clone();
    plain(&mut host, KeyCode::Char('l')).await;
    ctrl(&mut host, 'y').await;
    assert!(provider.turn_requests().is_empty());
    let frame = draw(&mut host);
    assert!(
        frame.contains("cannot propose side lookups") && frame.contains("No tools"),
        "{frame}"
    );
    assert!(Arc::ptr_eq(&receipt, menu(&host).receipt().unwrap()));
    ctrl(&mut host, 'y').await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Still available"));
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}
