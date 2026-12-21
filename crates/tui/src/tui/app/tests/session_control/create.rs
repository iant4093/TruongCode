use super::super::excerpt;
use super::*;
use opencode_core::PermissionAction;

async fn directory_request(args: Value, rule: &str) -> (TuiFixture, MockAnthropic, Host) {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("create-in-dir", "session_control", &args),
        text_sse("finished"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("src/empty.rs", "");
    fixture.write_global_config(&format!("{ON}[permissions]\nread=\"{rule}\"\n"));
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Current".into());
    let mut observed = host.runtime.events.subscribe();
    submit_draft(&mut host, "prepare the new chat").await;
    request(&mut host).await;
    assert!(std::iter::from_fn(|| observed.try_recv().ok()).any(
        |event| matches!(event,AgentEvent::ToolCallStarted{name,arguments,..}
            if name=="session_control" && arguments==json!({"action":"create"}))
    ));
    (fixture, provider, host)
}

#[tokio::test]
async fn create_reviews_read_and_chat_separately_and_keeps_the_new_plan_empty() {
    let (_fixture,provider,mut host)=directory_request(
        json!({"action":"create","agent":"plan","directory":"src","model":"anthropic/test-cheap#default"}),"ask"
    ).await;
    let source = host.session_id;
    excerpt::approval(&mut host).await;
    let read = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(read.action, PermissionAction::Read);
    assert!(read.target.ends_with("/src"), "{}", read.target);
    let _ = paint(&mut host, 135, 48);
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    host.drain_events();
    excerpt::approval(&mut host).await;
    let approval = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(approval.action, PermissionAction::Subagent);
    assert_eq!(approval.target, "session://create");
    let view = paint(&mut host, 135, 48);
    for value in [
        "empty Plan chat",
        "New handoff",
        "test-cheap",
        "effort: default",
        "anthropic",
        "Working directory: \"src\"",
        "No prompt will be sent",
    ] {
        assert!(view.contains(value), "{value}: {view}");
    }
    let repo = host.runtime.repository.clone();
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let rows = repo.list_sessions().unwrap();
    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|r| r.id != source).unwrap();
    assert_eq!(row.mode, AgentMode::Plan);
    assert_eq!(row.model_id, "test-cheap");
    assert_eq!(row.title, "New handoff");
    assert_eq!(
        repo.session_directory(row.id, &row.workspace_path)
            .unwrap()
            .as_deref(),
        Some("src")
    );
    assert_eq!(
        repo.session_effort(row, "build", "test-cheap").unwrap(),
        Some(None)
    );
    assert!(repo.load_messages(row.id).unwrap().is_empty());
    assert_eq!(host.session_id, source);
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn terminal_creation_rejects_protected_denied_or_escaping_directories() {
    for path in [
        "../outside",
        "src/empty.rs",
        "tui-test-key",
        "src",
        "src\nfalse",
    ] {
        let rule = if path == "src" { "deny" } else { "allow" };
        let (_f, provider, mut host) =
            directory_request(json!({"action":"create","directory":path}), rule).await;
        next_turn(&mut host).await;
        host.drain_events();
        assert!(host.state.pending_permission.is_none(), "{path}");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(!provider.turn_requests()[1].contains("tui-test-key"));
        let messages = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        assert!(messages.iter().flat_map(|m| &m.parts).any(
            |part| matches!(part,MessagePart::ToolCall{name,arguments,..}
                if name=="session_control" && *arguments==json!({"action":"create"}))
        ));
        assert!(!serde_json::to_string(&messages)
            .unwrap()
            .contains("tui-test-key"));
        provider.shutdown();
    }
}

#[tokio::test]
async fn terminal_creation_cannot_follow_a_replacement_directory_or_new_model_settings() {
    for change in ["directory", "credentials", "catalog"] {
        let (f, provider, mut host) = directory_request(
            json!({"action":"create","directory":"src","agent":"explore"}),
            "allow",
        )
        .await;
        request(&mut host).await;
        excerpt::approval(&mut host).await;
        let view = paint(&mut host, 135, 48);
        assert!(view.contains("empty Explore chat"), "{view}");
        match change {
            "directory" => {
                std::fs::rename(f.workspace.join("src"), f.workspace.join("kept")).unwrap();
                std::fs::create_dir(f.workspace.join("src")).unwrap();
            }
            "credentials" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "credential-rotation")
                .unwrap(),
            _ => {
                let path = f.paths.model_catalog.as_ref().unwrap();
                let old = std::fs::read_to_string(path).unwrap();
                let changed = old.replace("max_output = 16384", "max_output = 16000");
                assert_ne!(changed, old);
                std::fs::write(path, changed).unwrap();
            }
        }
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        request(&mut host).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert_eq!(
            host.runtime.repository.list_sessions().unwrap().len(),
            1,
            "{change}"
        );
        assert!(!provider.turn_requests()[1].contains("Created chat"));
        provider.shutdown();
    }
}

#[tokio::test]
async fn terminal_creation_rejects_unknown_agent_ambiguous_input_and_unsupported_effort() {
    for args in [
        json!({"action":"create","agent":"absent"}),
        json!({"action":"create","model":"anthropic/test-cheap#persistent"}),
        json!({"action":"create","model":"other/test-cheap"}),
        json!({"action":"create","model":"absent"}),
    ] {
        let (_f, provider, mut host) = propose(args).await;
        next_turn(&mut host).await;
        host.drain_events();
        assert!(host.state.pending_permission.is_none());
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn first_prompt_opens_one_paid_background_plan_only_after_review() {
    let (_f, provider, mut host) = propose(json!({
        "action":"create","title":"New plan","agent":"plan","prompt":FORWARD
    }))
    .await;
    let source = host.session_id;
    let repo = host.runtime.repository.clone();
    host.state.composer.set_text("reserved local draft");
    excerpt::approval(&mut host).await;
    let view = paint(&mut host, 135, 48);
    for hint in [
        "New plan",
        "new Plan chat",
        "paid turn",
        "Your draft stays unsent",
        "Forwarded from chat",
        "/new\\n!echo literal request",
        &source.to_string(),
    ] {
        assert!(view.contains(hint), "{hint}: {view}");
    }
    assert!(host.live_tabs.is_empty());
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
    assert_eq!(provider.turn_requests().len(), 1);
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    assert_eq!(host.live_tabs.len(), 1);
    let target = *host.live_tabs.keys().next().unwrap();
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.mode, AgentMode::Build);
    assert_eq!(host.live_tabs[&target].state.mode, AgentMode::Plan);
    assert!(host.state.tabs.find(target).is_some());
    assert!(host.state.tabs.visits.step(source, false).is_none());
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    super::super::live_turns::wait_for_tab(&mut host, target, false).await;
    let turns = provider.turn_requests();
    assert_eq!(turns.len(), 3);
    assert_eq!(
        turns
            .iter()
            .filter(|r| r.contains("Forwarded from chat"))
            .count(),
        1
    );
    let receipt = turns
        .iter()
        .find(|r| r.contains("and started its initial turn"))
        .unwrap();
    assert!(receipt.contains(&target.to_string()));
    assert!(!receipt.contains("literal request"));
    assert!(turns.iter().all(|r| !r.contains("reserved local draft")));
    let messages = repo.load_messages(target).unwrap();
    assert_eq!(messages.len(), 2);
    assert!(
        matches!(messages[0].parts.as_slice(),[MessagePart::Text{text}]
        if text.contains(&source.to_string()) && text.ends_with(FORWARD))
    );
    assert_eq!(host.state.composer.text(), "reserved local draft");
    host.drain_events();
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, target);
    assert_eq!(host.state.mode, AgentMode::Plan);
    assert!(host.state.composer.is_empty());
    assert_eq!(
        host.state.tabs.visits.step(target, false).unwrap().0,
        source
    );
    provider.shutdown();
}

#[tokio::test]
async fn first_prompt_has_no_silent_fallback_or_implicit_local_command() {
    for input in [
        json!({"agent":"explore","prompt":"Inspect this"}),
        json!({"model":"absent/test-cheap","prompt":"Run this"}),
        json!({"prompt":"/CONNECT=unsaved"}),
        json!({"prompt":"/btw keep this private"}),
        json!({"prompt":"/goal never run"}),
        json!({"prompt":"/secret NAME=hidden"}),
        json!({"prompt":"protected tui-test-key"}),
    ] {
        let mut args = input;
        args["action"] = json!("create");
        let (_f, provider, mut host) = propose(args).await;
        next_turn(&mut host).await;
        host.drain_events();
        assert!(host.state.pending_permission.is_none());
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(host.live_tabs.is_empty());
        assert_eq!(provider.turn_requests().len(), 2);
        assert!(!provider.turn_requests()[1].contains("tui-test-key"));
        provider.shutdown();
    }
}

#[tokio::test]
async fn first_prompt_denial_or_superseded_approval_creates_nothing() {
    for change in ["deny", "grant", "credentials", "owner"] {
        let (f, provider, mut host) = propose(json!({"action":"create","prompt":FORWARD})).await;
        excerpt::approval(&mut host).await;
        let _ = paint(&mut host, 135, 48);
        match change {
            "owner" => host.checkout_owner = Arc::new(()),
            "grant" => f.write_global_config("terminal_session_control=false"),
            "credentials" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "changed-elsewhere")
                .unwrap(),
            _ => {}
        }
        host_key_plain(
            &mut host,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        if change != "deny" {
            request(&mut host).await;
        }
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert_eq!(
            host.runtime.repository.list_sessions().unwrap().len(),
            1,
            "{change}"
        );
        assert!(host.live_tabs.is_empty());
        assert_eq!(provider.turn_requests().len(), 2);
        provider.shutdown();
    }
}

#[tokio::test]
async fn concurrent_insert_keeps_the_created_row_but_revokes_first_prompt_and_its_charge() {
    let (_f, provider, mut host) =
        propose(json!({"action":"create","prompt":"Only into an empty chat"})).await;
    approve(&mut host).await;
    let id = *host.live_tabs.keys().next().unwrap();
    let repo = host.runtime.repository.clone();
    let other = Message::text(
        id,
        Role::User,
        "intervening edit",
        opencode_core::now_millis(),
    );
    repo.append_message(&other).unwrap();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    super::super::live_turns::wait_for_tab(&mut host, id, false).await;
    let after = repo.load_messages(id).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, other.id);
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains(&format!("Created chat {id}, but could not confirm")));
    assert!(!requests[1].contains("intervening edit"));
    provider.shutdown();
}

#[tokio::test]
async fn requested_alternate_model_runs_only_in_the_reviewed_new_chat() {
    let (_fixture, provider, mut host) =
        propose(json!({"action":"create","model":"test-cheap","prompt":"Run this"})).await;
    let source = host.session_id;
    excerpt::approval(&mut host).await;
    let view = paint(&mut host, 130, 48);
    assert!(
        view.contains("test-cheap") && view.contains("Run this") && view.contains("paid turn"),
        "{view}"
    );
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    let id = *host.live_tabs.keys().next().unwrap();
    assert_eq!(host.live_tabs[&id].runner.config().model.id, "test-cheap");
    assert_eq!(host.runtime.model.id, "test-model");
    next_turn(&mut host).await;
    super::super::live_turns::wait_for_tab(&mut host, id, false).await;
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 3);
    let destination = requests
        .iter()
        .find(|body| body.contains("Forwarded from chat"))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(destination).unwrap()["model"],
        "test-cheap"
    );
    assert!(destination.contains("Run this") && destination.contains(&source.to_string()));
    for request in requests
        .iter()
        .filter(|body| !body.contains("Forwarded from chat"))
    {
        assert_eq!(
            serde_json::from_str::<Value>(request).unwrap()["model"],
            "test-model"
        );
        assert!(!request.contains("Run this"));
    }
    assert_eq!(host.runtime.repository.load_messages(id).unwrap().len(), 2);
    assert_eq!(host.session_id, source);
    provider.shutdown();
}
