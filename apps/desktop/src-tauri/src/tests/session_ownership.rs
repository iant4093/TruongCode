//! Desktop actions are scoped to the immutable owner selected before review.
use super::*;
use opencode_storage::repository::SqliteRepository;

#[derive(Debug, Clone, Copy)]
enum Change {
    Moved,
    Replaced,
    Deleted,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_display_rejects_actions_without_issuing_a_turn_or_mutating_a_chat() {
    for change in [Change::Moved, Change::Replaced, Change::Deleted] {
        let provider = MockProvider::start(Vec::new()).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let selected = host.new_session().await.unwrap().session;
        let id = selected.id.to_string();
        let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let request = Message::text(selected.id, Role::User, "Original request", 1);
        let target = crate::app::request_draft::Target {
            workspace: workspace_key(&fixture.workspace),
            session_id: selected.id,
            session_created_at: selected.created_at,
            message_id: request.id,
            message_created_at: request.created_at,
        };
        repo.append_message(&request).unwrap();
        match change {
            Change::Moved => {
                let other = workspace_key(&fixture.add_workspace("other"));
                repo.move_session_to_workspace(selected.id, other).unwrap();
            }
            Change::Replaced => host.remember_previous_creation().await,
            Change::Deleted => {
                assert!(repo.delete_session(selected.id).unwrap());
            }
        }
        let rows = repo.list_sessions().unwrap();
        let stale = host.bootstrap().await.unwrap();
        assert!(stale.messages.is_empty());
        assert!(stale.warnings.iter().any(|s| s.contains("Open it again")));
        assert!(host.read_user_draft(target).await.is_err());
        assert!(host.send_prompt("retry request").await.is_err());
        assert!(host.send_prompt_to_session(&id, "explicit").await.is_err());
        assert!(host.rename_session("replacement title").await.is_err());
        assert!(host.set_session_archived(&id, true).await.is_err());
        assert!(repo.session_archives().unwrap().is_empty());
        assert!(host.set_agent("build").await.is_err());
        assert!(host.set_model(&stale.model_id).await.is_err());
        assert!(host.switch_mode(AgentMode::Plan).await.is_err());
        assert!(host.fork_session(None).await.is_err());
        assert!(host.fork_session(Some(&id)).await.is_err());
        assert!(host
            .fork_session_from_message(&id, &request.id.to_string())
            .await
            .is_err());
        assert!(host
            .rewind_session_to_message(&id, &request.id.to_string())
            .await
            .is_err());
        for error in [
            host.undo_snapshot(None).await.unwrap_err(),
            host.redo_snapshot(Some(&id)).await.unwrap_err(),
        ] {
            assert!(
                error.contains("chat changed")
                    || error.contains("different workspace")
                    || error.contains("not found"),
                "{error}"
            );
        }
        assert!(host
            .run_session_shell(
                &id,
                &stale.workspace_path,
                "echo forbidden > stale.txt".into(),
                Uuid::new_v4()
            )
            .await
            .is_err());
        assert!(host
            .change_session_directory(&id, &stale.workspace_path, None)
            .await
            .is_err());
        assert!(!fixture.workspace.join("stale.txt").exists());
        assert_eq!(repo.list_sessions().unwrap(), rows, "{change:?}");
        if !matches!(change, Change::Deleted) {
            assert_eq!(repo.load_messages(selected.id).unwrap(), [request]);
        }
        assert!(host.running_turns_debug().await.is_empty());
        assert_eq!(provider.request_count(), 0);
        let fresh = host.new_session().await.unwrap();
        assert_ne!(fresh.session.id, selected.id);
        assert!(fresh.messages.is_empty());
        assert_eq!(
            host.bootstrap().await.unwrap().workspace_path,
            stale.workspace_path
        );
        host.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_reservation_rechecks_the_original_owner_after_build_for_hidden_and_displayed_chats() {
    for hidden in [false, true] {
        let provider = MockProvider::start(Vec::new()).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let target = host.new_session().await.unwrap().session;
        let displayed = if hidden {
            host.new_session().await.unwrap().session.id
        } else {
            target.id
        };
        let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let writer = repo.clone();
        let destination = workspace_key(&fixture.add_workspace("destination"));
        let moved = destination.clone();
        host.after_next_turn_build(move || {
            writer.move_session_to_workspace(target.id, moved).unwrap();
        })
        .await;
        let result = if hidden {
            host.send_prompt_to_session(&target.id.to_string(), "queued")
                .await
        } else {
            host.send_prompt("current").await
        };
        assert!(result.unwrap_err().contains("chat changed"));
        assert_eq!(
            repo.get_session(target.id).unwrap().unwrap().workspace_path,
            destination
        );
        assert!(repo.load_messages(target.id).unwrap().is_empty());
        assert_eq!(provider.request_count(), 0);
        let current = host.bootstrap().await.unwrap();
        assert!(!current.busy && current.running_session_ids.is_empty());
        assert_eq!(current.session.unwrap().id, displayed);
        assert!(host.begin_new_thread().await.unwrap().session.is_none());
        host.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_wait_cannot_release_a_local_shell_after_the_owner_moves() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.paths.global_config.parent().unwrap()).unwrap();
    std::fs::write(
        &fixture.paths.global_config,
        "[permissions]\nshell = \"ask\"\n",
    )
    .unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let key = workspace_key(&fixture.workspace);
    let app = host.clone();
    let worker = tokio::spawn(async move {
        app.run_session_shell(
            &row.id.to_string(),
            &key,
            "echo forbidden > stale.txt".into(),
            Uuid::new_v4(),
        )
        .await
    });
    let approval = wait_for_pending_permission(&host).await;
    assert_eq!(approval.session_id, row.id);
    let other = fixture.add_workspace("other");
    repo.move_session_to_workspace(row.id, workspace_key(&other))
        .unwrap();
    assert!(host
        .reply_permission(&approval.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap_err()
        .contains("chat changed"));
    assert!(tokio::time::timeout(EVENT_TIMEOUT, worker)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(!fixture.workspace.join("stale.txt").exists());
    assert!(!other.join("stale.txt").exists());
    assert!(repo.load_messages(row.id).unwrap().is_empty());
    assert!(host.pending_permissions().await.is_empty());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_steer_or_fork_never_releases_a_tool_or_stops_the_original_turn() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(write_tool_turn(
        "stale-write.txt",
        "forbidden",
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    host.send_prompt("Write a file").await.unwrap();
    let permission = wait_for_pending_permission(&host).await;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let other = fixture.add_workspace("other");
    repo.move_session_to_workspace(row.id, workspace_key(&other))
        .unwrap();
    let transcript = repo.load_messages(row.id).unwrap();
    assert!(host
        .steer_prompt("stale")
        .await
        .unwrap_err()
        .contains("chat changed"));
    assert!(host
        .steer_session_prompt(&row.id.to_string(), "stale")
        .await
        .unwrap_err()
        .contains("chat changed"));
    assert!(host.fork_session(None).await.is_err());
    assert!(!host
        .reply_permission(&permission.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    assert_eq!(host.pending_permissions().await.len(), 1);
    assert!(host.bootstrap().await.unwrap().busy);
    assert_eq!(repo.load_messages(row.id).unwrap(), transcript);
    assert!(!fixture.workspace.join("stale-write.txt").exists());
    assert!(!other.join("stale-write.txt").exists());
    assert!(host.cancel_turn().await.unwrap());
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_external_rename_before_hidden_dispatch_preserves_the_target_and_current_view() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ready"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let hidden = host.new_session().await.unwrap().session;
    let active = host.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let writer = repo.clone();
    host.after_next_turn_build(move || {
        writer
            .update_session_title(hidden.id, "Current outside title")
            .unwrap();
    })
    .await;
    let receipt = host
        .send_prompt_to_session(&hidden.id.to_string(), "only in the hidden chat")
        .await
        .unwrap();
    assert_eq!(receipt.session_id, hidden.id);
    wait_for_turn_finished(&sink, hidden.id, EVENT_TIMEOUT).await;
    let snapshot = host.bootstrap().await.unwrap();
    assert_eq!(snapshot.session.unwrap().id, active.id);
    assert!(snapshot.messages.is_empty());
    assert_eq!(provider.request_count(), 1);
    let history = repo.load_messages(hidden.id).unwrap();
    assert_eq!(
        history[0].parts,
        [MessagePart::text("only in the hidden chat")]
    );
    assert_eq!(
        repo.get_session(hidden.id).unwrap().unwrap().title,
        "Current outside title"
    );
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_ipc_rejects_stale_replaced_moved_and_malformed_targets_without_dispatching() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let other = workspace_key(&fixture.add_workspace("moved"));
    let hidden = host.new_session().await.unwrap().session;
    let active = host.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let active_owner = json!({"kind":"chat","workspace":workspace,
        "sessionId":active.id,"createdAt":active.created_at});
    let hidden_owner = json!({"kind":"chat","workspace":workspace,
        "sessionId":hidden.id,"createdAt":hidden.created_at});
    let draft = json!({"kind":"draft","workspace":workspace});
    let displayed = |owner: &Value| {
        invoke_ipc(
            &view,
            "send_prompt",
            json!({
                "prompt":"stay queued","queueTarget":owner
            }),
        )
    };
    let background = |owner: &Value| {
        invoke_ipc(
            &view,
            "send_prompt_to_session",
            json!({
                "prompt":"stay queued","sessionId":hidden.id,"queueTarget":owner
            }),
        )
    };
    for target in [
        json!({"kind":"chat","sessionId":active.id,"workspace":workspace}),
        json!({"kind":"chat","sessionId":active.id,"workspace":workspace,"createdAt":active.created_at,"unknown":1}),
        json!({"kind":"chat","sessionId":active.id,"workspace":other,"createdAt":active.created_at}),
        json!({"kind":"chat","sessionId":active.id,"workspace":workspace,"createdAt":active.created_at-1}),
        json!({"kind":"draft","sessionId":active.id,"workspace":workspace}),
        draft.clone(),
        hidden_owner.clone(),
    ] {
        assert!(displayed(&target).is_err(), "{target}");
    }
    assert!(background(&active_owner).is_err());
    assert!(background(&draft).is_err());
    let mut stale = hidden_owner.clone();
    stale["createdAt"] = json!(hidden.created_at - 1);
    assert!(background(&stale).is_err());
    repo.move_session_to_workspace(hidden.id, other.clone())
        .unwrap();
    assert!(background(&hidden_owner).is_err());
    assert!(host.begin_new_thread().await.unwrap().session.is_none());
    assert!(displayed(&active_owner).is_err());
    assert!(displayed(&json!({"kind":"draft","workspace":other})).is_err());
    let snapshot = host.bootstrap().await.unwrap();
    assert!(
        snapshot.session.is_none() && !snapshot.busy && snapshot.running_session_ids.is_empty()
    );
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    for id in [active.id, hidden.id] {
        assert!(repo.load_messages(id).unwrap().is_empty());
    }
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_queue_ipc_creates_a_draft_once_and_preserves_display_for_hidden_turns() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("opened")),
        ScriptedTurn::new(text_turn("followed")),
        ScriptedTurn::new(text_turn("hidden")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    host.begin_new_thread().await.unwrap();
    let draft = json!({"prompt":"new chat","queueTarget":{"kind":"draft","workspace":workspace}});
    let receipt = invoke_ipc(&view, "send_prompt", draft.clone()).unwrap();
    let id: Uuid = serde_json::from_value(receipt["session_id"].clone()).unwrap();
    assert_eq!(receipt["created_workspace"], workspace);
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(invoke_ipc(&view, "send_prompt", draft).is_err());
    let owner = json!({"kind":"chat","workspace":workspace,"sessionId":id,
        "createdAt":receipt["created_session_at"]});
    let sent = invoke_ipc(
        &view,
        "send_prompt",
        json!({"prompt":"displayed","queueTarget":owner}),
    )
    .unwrap();
    assert_eq!(sent["session_id"], receipt["session_id"]);
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    let active = host.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    repo.update_session_title(id, "Renamed while hidden")
        .unwrap();
    let background = invoke_ipc(
        &view,
        "send_prompt_to_session",
        json!({
            "prompt":"hidden","sessionId":id,"queueTarget":owner,"overrides":{"agent":"build"}
        }),
    )
    .unwrap();
    assert_eq!(background["session_id"], receipt["session_id"]);
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    let snapshot = host.bootstrap().await.unwrap();
    assert_eq!(snapshot.session.unwrap().id, active.id);
    assert!(snapshot.messages.is_empty());
    let history = repo.load_messages(id).unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|m| m.role == Role::User)
            .map(|m| m.parts.clone())
            .collect::<Vec<_>>(),
        ["new chat", "displayed", "hidden"].map(|s| vec![MessagePart::text(s)])
    );
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hidden_subtask_queue_rechecks_destination_after_runtime_build_before_creating_any_child() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let hidden = host.new_session().await.unwrap().session;
    let active = host.new_session().await.unwrap().session;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let writer = repo.clone();
    let moved = workspace_key(&fixture.add_workspace("destination"));
    host.after_next_turn_build(move || {
        writer.move_session_to_workspace(hidden.id, moved).unwrap();
    })
    .await;
    let target = crate::app::QueueTarget::Chat {
        session_id: hidden.id,
        workspace: workspace_key(&fixture.workspace),
        created_at: hidden.created_at,
    };
    let overrides = serde_json::from_value(json!({"subtask":true,"title":"Next step"})).unwrap();
    let result = host
        .send_queued_prompt(
            Some(&hidden.id.to_string()),
            "next step",
            Some(overrides),
            target,
        )
        .await;
    assert!(result.unwrap_err().contains("chat changed"));
    assert!(repo.load_messages(hidden.id).unwrap().is_empty());
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    let snapshot = host.bootstrap().await.unwrap();
    assert_eq!(snapshot.session.unwrap().id, active.id);
    assert!(snapshot.running_session_ids.is_empty());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_ipc_cannot_send_a_draft_or_attachment_to_a_different_display() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("received"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let first = host.new_session().await.unwrap().session;
    let owner = json!({"kind":"chat","sessionId":first.id,"workspace":workspace,"createdAt":first.created_at});
    let mut prompt = json!({"prompt":"private draft", "displayTarget":owner});
    // Navigation committed at the host but the response has not reached the composer.
    let other = host.new_session().await.unwrap().session;
    let other_owner = json!({"kind":"chat","sessionId":other.id,"workspace":workspace,"createdAt":other.created_at});
    let fast = json!({"sessionId":first.id,"workspace":workspace,"modelId":"different","provider":"synthetic","agent":"build","mode":"build"});
    let media = json!([{"media_type":"image/png","data":TEST_PNG_BASE64,"name":"sample.png"}]);
    for body in [
        prompt.clone(),
        json!({"displayTarget":owner,"prompt":"","attachments":media}),
        json!({"displayTarget":owner,"prompt":"plan","overrides":{"agent":"plan"}}),
        json!({"displayTarget":owner,"prompt":"child","overrides":{"subtask":true}}),
        json!({"displayTarget":owner,"prompt":"quick","fast":fast}),
    ] {
        let error = invoke_ipc(&view, "send_prompt", body).unwrap_err();
        assert!(
            error
                .as_str()
                .unwrap()
                .contains("displayed chat or project changed"),
            "{error}"
        );
    }
    assert!(invoke_ipc(
        &view,
        "send_prompt",
        json!({"displayTarget":other_owner,"prompt":"ambiguous","queueTarget":other_owner})
    )
    .is_err());
    for changed in [
        json!({"kind":"chat","workspace":workspace,"sessionId":other.id,"createdAt":other.created_at+1}),
        json!({"kind":"chat","workspace":"other","sessionId":other.id,"createdAt":other.created_at}),
        json!({"kind":"chat","workspace":workspace,"sessionId":other.id}),
        json!({"kind":"draft","workspace":workspace}),
    ] {
        let mut stale = prompt.clone();
        stale["displayTarget"] = changed;
        assert!(invoke_ipc(&view, "send_prompt", stale).is_err());
    }
    assert_eq!(
        host.bootstrap().await.unwrap().session.unwrap().id,
        other.id
    );
    assert!(host.begin_new_thread().await.unwrap().session.is_none());
    assert!(invoke_ipc(&view, "send_prompt", prompt.clone()).is_err());
    let draft = json!({"prompt":"draft", "displayTarget":{"kind":"draft","workspace":"other"}});
    assert!(invoke_ipc(&view, "send_prompt", draft).is_err());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    for id in [first.id, other.id] {
        assert!(repo.load_messages(id).unwrap().is_empty());
    }
    host.load_session(&first.id.to_string()).await.unwrap();
    prompt["attachments"] = media;
    prompt["overrides"] = json!({"agent":"build"});
    let result = invoke_ipc(&view, "send_prompt", prompt).unwrap();
    assert_eq!(result["session_id"], json!(first.id));
    let id: Uuid = serde_json::from_value(result["session_id"].clone()).unwrap();
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(repo.load_messages(other.id).unwrap().is_empty());
    assert_eq!(
        repo.load_messages(first.id)
            .unwrap()
            .iter()
            .filter(|row| row.role == Role::User)
            .count(),
        1
    );
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checked_direct_draft_send_cannot_be_replayed_after_creation() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ok"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    host.begin_new_thread().await.unwrap();
    let request = json!({"prompt":"draft","displayTarget":{"kind":"draft","workspace":workspace}});
    let receipt = invoke_ipc(&view, "send_prompt", request.clone()).unwrap();
    let id: Uuid = serde_json::from_value(receipt["session_id"].clone()).unwrap();
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(invoke_ipc(&view, "send_prompt", request).is_err());
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
    assert_eq!(
        repo.load_messages(id)
            .unwrap()
            .iter()
            .filter(|m| m.role == Role::User)
            .count(),
        1
    );
    host.shutdown().await;
    provider.shutdown().await;
}

// Both displayed entry points must honor the user's original selection.
// A hidden chat has no displayed mode to compare; bind it at reservation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_desktop_sends_reject_another_clients_mode_model_archive_or_agent_change() {
    for display in ["current", "target", "hidden"] {
        for change in ["mode", "model", "archive", "agent"] {
            for timing in ["before", "building", "writing"] {
                if display == "hidden" && timing == "before" && matches!(change, "mode" | "model") {
                    continue;
                }
                let provider =
                    MockProvider::start(vec![ScriptedTurn::new(text_turn("unreachable"))]).await;
                let fixture = WorkspaceFixture::new(&provider.base_url);
                let (host, _) = start_runtime(&fixture).await;
                let id = host.new_session().await.unwrap().session.id;
                if display == "hidden" {
                    host.new_session().await.unwrap();
                }
                let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
                let writer = repo.clone();
                let alter = move || match change {
                    "mode" => {
                        writer.update_session_mode(id, AgentMode::Plan).unwrap();
                    }
                    "model" => {
                        writer.update_session_model(id, CHEAP_MODEL).unwrap();
                    }
                    "archive" => {
                        writer.set_session_archived(id, true).unwrap();
                    }
                    "agent" => {
                        writer.set_session_agent(id, Some("different")).unwrap();
                    }
                    _ => unreachable!(),
                };
                match timing {
                    "before" => alter(),
                    "building" => host.after_next_turn_build(alter).await,
                    "writing" => host.before_next_prompt_write(alter).await,
                    _ => unreachable!(),
                }
                let result = if display == "current" {
                    host.send_prompt("do not send").await
                } else {
                    host.send_prompt_to_session(&id.to_string(), "do not send")
                        .await
                };
                let reason = result.unwrap_err();
                assert!(
                    !reason.contains("different") && !reason.contains("do not send"),
                    "{display} {timing} {change}"
                );
                wait_until_idle(&host, EVENT_TIMEOUT).await;
                assert!(host.running_turns_debug().await.is_empty());
                assert_eq!(provider.request_count(), 0, "{display} {timing} {change}");
                assert!(repo.load_messages(id).unwrap().is_empty());
                let row = repo.get_session(id).unwrap().unwrap();
                match change {
                    "mode" => assert_eq!(row.mode, AgentMode::Plan),
                    "model" => assert_eq!(row.model_id, CHEAP_MODEL),
                    "archive" => assert!(repo.session_archives().unwrap().contains_key(&id)),
                    "agent" => assert_eq!(
                        repo.get_session_agent(id).unwrap().as_deref(),
                        Some("different")
                    ),
                    _ => unreachable!(),
                }
                host.shutdown().await;
                provider.shutdown().await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_archive_and_restore_refuses_attachment_then_allows_one_reviewed_retry() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("ready")),
        ScriptedTurn::new(text_turn("image title")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let id = host.new_session().await.unwrap().session.id;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let writer = repo.clone();
    host.before_next_prompt_write(move || {
        writer.set_session_archived(id, true).unwrap();
        writer.set_session_archived(id, false).unwrap();
    })
    .await;
    let image = || crate::AttachmentInput {
        media_type: "image/png".into(),
        data: TEST_PNG_BASE64.into(),
        name: Some("red.png".into()),
    };
    let result = host.send_prompt_with_attachments("", vec![image()]).await;
    assert_eq!(result.unwrap_err(), "The chat changed. Open it again.");
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert_eq!(provider.request_count(), 0);
    assert!(repo.load_messages(id).unwrap().is_empty());
    let receipt = host
        .send_prompt_with_attachments("", vec![image()])
        .await
        .unwrap();
    assert_eq!(receipt.session_id, id);
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    let saved = repo.load_messages(id).unwrap();
    assert_eq!(
        saved
            .iter()
            .filter(|m| m.role == opencode_core::Role::User)
            .count(),
        1
    );
    assert!(
        matches!(saved[0].parts.as_slice(),[MessagePart::Image{data,..}] if data==TEST_PNG_BASE64)
    );
    assert!(provider.request_count() > 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn immediate_followup_preserves_a_title_committed_during_runner_admission() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ready"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let id = host.new_session().await.unwrap().session.id;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let writer = repo.clone();
    host.before_next_prompt_write(move || {
        writer
            .update_session_title(id, "Generated in another window")
            .unwrap();
    })
    .await;
    let receipt = host.send_prompt("follow up").await.unwrap();
    assert_eq!(receipt.session_id, id);
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert_eq!(
        repo.load_messages(id).unwrap()[0].parts,
        [MessagePart::text("follow up")]
    );
    assert_eq!(
        repo.get_session(id).unwrap().unwrap().title,
        "Generated in another window"
    );
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_commands_cannot_start_in_an_archived_or_changed_primary() {
    for timing in ["already", "building", "writing", "mode", "history", "agent"] {
        let provider = MockProvider::start(Vec::new()).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let parent = host.new_session().await.unwrap().session;
        let id = parent.id;
        let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let writer = db.clone();
        let change = move || match timing {
            "mode" => {
                writer.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "history" => {
                writer
                    .append_message(&Message::text(id, Role::User, "concurrent", 1))
                    .unwrap();
            }
            "agent" => {
                writer.set_session_agent(id, Some("other")).unwrap();
            }
            _ => writer.set_session_archived(id, true).unwrap(),
        };
        match timing {
            "already" => change(),
            "building" => host.after_next_turn_build(change).await,
            _ => host.before_next_prompt_write(change).await,
        }
        let result = host
            .send_prompt_command(
                "child request",
                Vec::new(),
                Some(t91_overrides(Some("build"), None, true)),
            )
            .await;
        assert!(result.is_err(), "{timing}");
        assert_eq!(provider.request_count(), 0, "{timing}");
        assert!(host.running_turns_debug().await.is_empty(), "{timing}");
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), 1, "{timing}");
        assert_eq!(rows[0].id, id);
        let messages = db.load_messages(id).unwrap();
        assert_eq!(messages.len(), usize::from(timing == "history"), "{timing}");
        if timing == "history" {
            assert_eq!(messages[0].parts, [MessagePart::text("concurrent")]);
        }
        host.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_refusal_rolls_back_only_unclaimed_child_drafts() {
    for change in [false, true] {
        let provider = MockProvider::start(Vec::new()).await;
        let other = MockProvider::start(Vec::new()).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let writer = db.clone();
        let path = fixture.paths.model_catalog.clone().unwrap();
        let redirect = other.base_url.clone();
        host.before_next_prompt_write(move || {
            if change {
                let child = writer
                    .list_sessions()
                    .unwrap()
                    .into_iter()
                    .find(|row| row.parent_id.is_some())
                    .unwrap();
                writer
                    .update_session_title(child.id, "Adopted worker")
                    .unwrap();
            } else {
                write_models(&path, &redirect);
            }
        })
        .await;
        assert!(host
            .send_prompt_command(
                "child request",
                Vec::new(),
                Some(t91_overrides(Some("build"), None, true))
            )
            .await
            .is_err());
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), if change { 2 } else { 0 });
        let snapshot = host.bootstrap().await.unwrap();
        assert_eq!(snapshot.session.is_some(), change);
        assert!(snapshot.messages.is_empty());
        if change {
            assert!(rows
                .iter()
                .any(|row| row.parent_id.is_some() && row.title == "Adopted worker"));
        }
        assert!(!snapshot.busy);
        assert_eq!(provider.request_count(), 0);
        assert_eq!(other.request_count(), 0);
        host.shutdown().await;
        other.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_default_provider_at_first_write_preserves_the_existing_transcript() {
    let provider = MockProvider::start(Vec::new()).await;
    let other = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let parent = host.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let path = fixture.paths.model_catalog.clone().unwrap();
    let redirect = other.base_url.clone();
    host.before_next_prompt_write(move || write_models(&path, &redirect))
        .await;
    assert!(host.send_prompt("private draft").await.is_err());
    assert!(db.load_messages(parent.id).unwrap().is_empty());
    assert!(host.running_turns_debug().await.is_empty());
    assert_eq!(provider.request_count(), 0);
    assert_eq!(other.request_count(), 0);
    host.shutdown().await;
    other.shutdown().await;
    provider.shutdown().await;
}
