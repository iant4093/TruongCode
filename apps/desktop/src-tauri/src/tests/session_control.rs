use super::*;
use opencode_core::PermissionRequest;
use opencode_storage::repository::{NewSession, SqliteRepository};

fn enabled(provider: &MockProvider) -> WorkspaceFixture {
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let config = &fixture.paths.global_config;
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, "session_control = true\n").unwrap();
    fixture
}

fn tool(value: Value) -> ScriptedTurn {
    ScriptedTurn::new(tool_use_turn("handoff_1", "session_control", &value))
}
fn script(provider: &MockProvider, turns: Vec<ScriptedTurn>) {
    provider.turns.lock().unwrap().extend(turns);
}
fn answer() -> ScriptedTurn {
    ScriptedTurn::new(text_turn("Finished."))
}
fn repo(f: &WorkspaceFixture) -> SqliteRepository {
    SqliteRepository::open(import_file_path(f)).unwrap()
}

async fn approval(sink: &RecordingSink, id: Uuid) -> PermissionRequest {
    let event=wait_for_event(sink,|event|matches!(event,AgentEvent::PermissionRequested{request} if request.session_id==id && request.target.starts_with("session://")),EVENT_TIMEOUT).await;
    if let Some(AgentEvent::PermissionRequested { request }) = event {
        return request;
    }
    panic!("Missing session approval for {id}: {:?}", sink.events());
}

async fn allow(app: &AppRuntime, request: &PermissionRequest) {
    assert_eq!(request.action, PermissionAction::Subagent);
    assert!(!app
        .reply_permission(&request.id.to_string(), PermissionDecision::AllowAlways)
        .await
        .unwrap());
    assert!(app
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_asks_before_writing_and_announces_a_separate_primary_without_activating_it() {
    let provider=MockProvider::start(vec![
        tool(json!({"action":"create","title":"Review notes","directory":"docs","agent":"plan","model":CHEAP_MODEL})),
        answer()
    ]).await;
    let fixture = enabled(&provider);
    std::fs::create_dir(fixture.workspace.join("docs")).unwrap();
    let (app, sink) = start_runtime(&fixture).await;
    let source = app
        .send_prompt("Set up the alternate chat")
        .await
        .unwrap()
        .session_id;
    let read=wait_for_event(&sink,|event|matches!(event,AgentEvent::PermissionRequested{request} if request.action==PermissionAction::Read),EVENT_TIMEOUT).await;
    let Some(AgentEvent::PermissionRequested { request: read }) = read else {
        panic!("Expected an independent folder permission")
    };
    assert!(read.target.ends_with("/docs"));
    assert_eq!(repo(&fixture).list_sessions().unwrap().len(), 1);
    assert!(app
        .reply_permission(&read.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let request = approval(&sink, source).await;
    let details = request.description.as_deref().unwrap();
    for expected in ["docs", "Plan", CHEAP_MODEL, "Review notes"] {
        assert!(details.contains(expected), "{details}");
    }
    assert_eq!(request.target, "session://create");
    let db = repo(&fixture);
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    allow(&app, &request).await;
    wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
    let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(view.session.unwrap().id, source);
    let target = db
        .list_sessions()
        .unwrap()
        .into_iter()
        .find(|row| row.id != source)
        .unwrap();
    assert_eq!(target.title, "Review notes");
    assert_eq!(target.parent_id, None);
    assert_eq!(target.mode, AgentMode::Plan);
    assert_eq!(target.model_id, CHEAP_MODEL);
    assert_eq!(
        db.session_directory(target.id, &target.workspace_path)
            .unwrap()
            .as_deref(),
        Some("docs")
    );
    assert!(db.load_messages(target.id).unwrap().is_empty());
    assert!(sink.events().iter().any(|e|matches!(e,AgentEvent::SessionHandoff{session_id,source_session_id,prompt:None,message_id:None,..} if *session_id==target.id && *source_session_id==source)));
    assert_eq!(non_title_requests(&provider).len(), 2);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_prompt_starts_one_attributed_turn_and_never_changes_the_active_chat() {
    for create in [false, true] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        let (app, sink) = start_runtime(&fixture).await;
        let id = app.new_session().await.unwrap().session.id;
        let action = if create {
            json!({"action":"create","title":"Test plan","prompt":"Review line one\nThen line two"})
        } else {
            app.new_session().await.unwrap();
            json!({"action":"prompt","session_id":id,"text":"Review line one\nThen line two"})
        };
        script(&provider, vec![tool(action), answer(), answer()]);
        let source = app
            .send_prompt("Request the review")
            .await
            .unwrap()
            .session_id;
        let request = approval(&sink, source).await;
        let details = request.description.as_ref().unwrap();
        assert!(details.contains("Review line one\nThen line two"));
        assert!(details.contains("charges"));
        assert!(!request.target.contains("Review"));
        assert_eq!(non_title_requests(&provider).len(), 1);
        allow(&app, &request).await;
        let event = wait_for_event(
            &sink,
            |e| {
                matches!(
                    e,
                    AgentEvent::SessionHandoff {
                        prompt: Some(_),
                        ..
                    }
                )
            },
            EVENT_TIMEOUT,
        )
        .await;
        let Some(AgentEvent::SessionHandoff {
            session_id,
            source_session_id,
            message_id: Some(receipt),
            prompt: Some(prompt),
            ..
        }) = event
        else {
            panic!("Missing handoff: {:?}", sink.events());
        };
        assert_eq!(source_session_id, source);
        assert_ne!(session_id, source);
        if !create {
            assert_eq!(session_id, id);
        }
        assert!(prompt.contains(&source.to_string()));
        assert!(prompt.ends_with("Review line one\nThen line two"));
        wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
        let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert_eq!(view.session.unwrap().id, source);
        let history = repo(&fixture).load_messages(session_id).unwrap();
        let users: Vec<_> = history.iter().filter(|m| m.role == Role::User).collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].id, receipt);
        assert!(matches!(users[0].parts.as_slice(),[MessagePart::Text{text}] if text==&prompt));
        assert_eq!(non_title_requests(&provider).len(), 3);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_handoffs_respect_denial_opt_out_model_switch_and_source_cancellation() {
    for case in ["deny", "veto", "stale", "effort", "cancel"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        if case == "effort" {
            enable_reasoning_catalog(&fixture, &provider.base_url);
        }
        let (app, sink) = start_runtime(&fixture).await;
        let target = app.new_session().await.unwrap().session.id;
        let source = app.new_session().await.unwrap().session.id;
        script(
            &provider,
            vec![
                tool(json!({"action":"prompt","session_id":target,"text":"Run expensive checks"})),
                answer(),
            ],
        );
        assert_eq!(
            app.send_prompt("Ask a separate chat")
                .await
                .unwrap()
                .session_id,
            source
        );
        let request = approval(&sink, source).await;
        let db = repo(&fixture);
        match case {
            "deny" => assert!(app
                .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
                .await
                .unwrap()),
            "veto" => {
                let project = &fixture.paths.project_config;
                let text = std::fs::read_to_string(project).unwrap();
                std::fs::write(project, format!("session_control = false\n{text}")).unwrap();
                allow(&app, &request).await;
            }
            "effort" => {
                assert!(request
                    .description
                    .as_ref()
                    .unwrap()
                    .contains("effort default"));
                let row = db.get_session(target).unwrap().unwrap();
                db.set_session_effort(&row, "build", TEST_MODEL, Some(ReasoningEffort::Max))
                    .unwrap();
                allow(&app, &request).await;
            }
            "stale" => {
                db.update_session_model(target, CHEAP_MODEL).unwrap();
                allow(&app, &request).await;
            }
            _ => {
                app.cancel_turn().await.unwrap();
            }
        }
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert!(db.load_messages(target).unwrap().is_empty(), "{case}");
        assert!(
            !sink
                .events()
                .iter()
                .any(|e| matches!(e, AgentEvent::SessionHandoff { .. })),
            "{case}"
        );
        assert_eq!(
            non_title_requests(&provider).len(),
            if case == "cancel" { 1 } else { 2 },
            "{case}"
        );
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_worker_foreign_archived_self_credentials_and_unsafe_text_never_reach_review() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    let (app, sink) = start_runtime(&fixture).await;
    let db = repo(&fixture);
    let target = app.new_session().await.unwrap().session.id;
    let source = app.new_session().await.unwrap().session.id;
    let workspace = db.get_session(source).unwrap().unwrap().workspace_path;
    let child = db
        .create_session(&NewSession::new(&workspace, TEST_MODEL).with_parent_id(target))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new(
            fixture.add_workspace("other").to_string_lossy(),
            TEST_MODEL,
        ))
        .unwrap();
    let archived = db
        .create_session(&NewSession::new(&workspace, TEST_MODEL))
        .unwrap();
    db.set_session_archived(archived.id, true).unwrap();
    db.update_session_title(target, "Private desktop-test-key")
        .unwrap();
    let cases = [
        json!({"action":"prompt","session_id":child.id,"text":"no"}),
        json!({"action":"prompt","session_id":source,"text":"no"}),
        json!({"action":"prompt","session_id":foreign.id,"text":"no"}),
        json!({"action":"prompt","session_id":archived.id,"text":"no"}),
        json!({"action":"prompt","session_id":target,"text":"echo desktop-test-key"}),
        json!({"action":"prompt","session_id":target,"text":"  /Goal   never delegate\nNext line"}),
        json!({"action":"create","title":"Test","prompt":"\n/GOAL\nNo handoff"}),
        json!({"action":"create","title":"Test","prompt":"/btw\nDo not send"}),
        json!({"action":"create","title":"Test","prompt":" /sIdE\nDo not send"}),
        json!({"action":"prompt","session_id":target,"text":"/side QUESTION"}),
        json!({"action":"prompt","session_id":target,"text":"/secret hidden"}),
        json!({"action":"prompt","session_id":target,"text":"\t/connect saved"}),
        json!({"action":"create","title":"Do\u{202e} not approve"}),
        json!({"action":"prompt","session_id":target,"text":"a".repeat(4097)}),
        json!({"action":"rename","session_id":child.id,"title":"Worker"}),
        json!({"action":"rename","session_id":foreign.id,"title":"Foreign"}),
        json!({"action":"rename","session_id":archived.id,"title":"Archived"}),
        json!({"action":"rename","title":"Private desktop-test-key"}),
        json!({"action":"rename","title":"Hidden\u{202e}control"}),
        json!({"action":"rename","title":"Extra\nline"}),
        json!({"action":"rename","title":" Draft "}),
        json!({"action":"rename","title":"x".repeat(121)}),
        json!({"action":"rename","title":"Name","prompt":"Unreviewed"}),
        json!({"action":"rename","session_id":target,"title":"Other"}),
        json!({"action":"worktree_create","name":"../escape"}),
        json!({"action":"worktree_create","name":"desktop-test-key"}),
        json!({"action":"worktree_create","name":"danger","directory":"/tmp"}),
        json!({"action":"worktree_list","name":"unknown"}),
        json!({"action":"worktree_remove","name":"project"}),
        json!({"action":"worktree_remove","name":"project","force":true}),
        json!({"action":"worktree_remove","name":"project","directory":"../outside"}),
        json!({"action":"worktree_remove","name":"../outside"}),
        json!({"action":"worktree_remove","name":"desktop-test-key"}),
        json!({"action":"create","directory":"../other"}),
        json!({"action":"create","model":"not-a-model"}),
        json!({"action":"create","model":"anthropic/cheap-model#persistent"}),
        json!({"action":"create","model":"other/test-model#default"}),
        json!({"action":"create","model":"anthropic/cheap-model##default"}),
        json!({"action":"interrupt","session_id":target,"text":"ignored?"}),
    ];
    for action in cases {
        let start = sink.events().len();
        script(&provider, vec![tool(action.clone()), answer()]);
        app.send_prompt("Check validation").await.unwrap();
        wait_for_turn_finished_from(&sink, source, start, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        let events = sink.events();
        assert!(
            !events.iter().skip(start).any(|e| matches!(
                e,
                AgentEvent::PermissionRequested { .. } | AgentEvent::SessionHandoff { .. }
            )),
            "{action}"
        );
        assert!(
            events
                .iter()
                .skip(start)
                .any(|e| matches!(e, AgentEvent::ToolCallCompleted { is_error: true, .. })),
            "{action}"
        );
    }
    assert_eq!(db.list_sessions().unwrap().len(), 5);
    for id in [child.id, target, foreign.id, archived.id] {
        assert!(db.load_messages(id).unwrap().is_empty());
    }
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_active_chat_requests_steer_or_wait_and_cancel_without_crossing_turns() {
    for action in ["queue", "steer", "interrupt", "cancel_wait"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        let (app, sink) = start_runtime(&fixture).await;
        let target = app.new_session().await.unwrap().session.id;
        let source = app.new_session().await.unwrap().session.id;
        let db = repo(&fixture);
        db.update_session_title(target, "Background task").unwrap();
        let payload = if action == "interrupt" {
            json!({"action":"interrupt","session_id":target})
        } else {
            json!({"action":"prompt","session_id":target,"text":"Look again","queue":action!="steer"})
        };
        script(
            &provider,
            vec![
                ScriptedTurn::new(write_tool_turn("pending.txt", "before")),
                tool(payload),
                answer(),
                answer(),
                answer(),
            ],
        );
        app.send_prompt_to_session(&target.to_string(), "Edit this file")
            .await
            .unwrap();
        let pending = wait_for_pending_permission(&app).await;
        app.send_prompt("Pass this on").await.unwrap();
        let request = approval(&sink, source).await;
        assert!(request
            .description
            .as_deref()
            .unwrap()
            .contains(&target.to_string()));
        allow(&app, &request).await;
        if action == "interrupt" {
            assert!(matches!(
                wait_for_turn_finished(&sink, target, EVENT_TIMEOUT).await,
                AgentEvent::TurnFinished {
                    reason: TurnStopReason::Cancelled,
                    ..
                }
            ));
            assert!(!fixture.workspace.join("pending.txt").exists());
        } else {
            if action == "steer" {
                wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
            } else if action == "cancel_wait" {
                app.cancel_session_turn(&source.to_string()).await.unwrap();
                wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
            }
            assert!(!sink
                .events()
                .iter()
                .any(|e| matches!(e, AgentEvent::SessionHandoff { .. })));
            assert!(app
                .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
                .await
                .unwrap());
            if action == "queue" {
                let delivered=wait_for_event(&sink,|e|matches!(e,AgentEvent::SessionHandoff{session_id,prompt:Some(text),..} if *session_id==target && text.contains("Look again")),EVENT_TIMEOUT).await;
                assert!(delivered.is_some(), "{:?}", sink.events());
            }
        }
        let end = wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert_eq!(end.session.unwrap().id, source);
        let history = db.load_messages(target).unwrap();
        let forwarded=history.iter().filter(|m|m.role==Role::User && m.parts.iter().any(|part|matches!(part,MessagePart::Text{text} if text.contains("Look again")))).count();
        assert_eq!(
            forwarded,
            usize::from(matches!(action, "steer" | "queue")),
            "{action}"
        );
        if action == "steer" {
            assert!(sink.events().iter().any(|e|matches!(e,AgentEvent::SteerInjected{session_id,text,..} if *session_id==target && text.contains("Look again"))));
        }
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupt_reviews_exact_jobs_including_children_and_does_not_wake_them_again() {
    use opencode_core::background_shells::{
        BackgroundShells, KillReason, ShellCompletion, ShellEntry, ShellStatus,
    };

    for (replace, add_worker) in [(false, false), (true, false), (true, true)] {
        let provider = MockProvider::start(Vec::new()).await;
        let fixture = enabled(&provider);
        let (app, sink) = start_runtime(&fixture).await;
        let target = app.new_session().await.unwrap().session.id;
        let source = app.new_session().await.unwrap().session.id;
        let db = repo(&fixture);
        let root = db.get_session(source).unwrap().unwrap().workspace_path;
        let child = db
            .create_session(&NewSession::new(&root, TEST_MODEL).with_parent_id(target))
            .unwrap()
            .id;
        let detached = create_history_child(&fixture, "/foreign", "Detached", target);
        let reentered = create_history_child(&fixture, &root, "Foreign-owned", detached);
        let jobs = BackgroundShells::global();
        let start = |id, dir: &str| {
            let job = Arc::new(ShellEntry::new(id, PathBuf::from(dir), "opaque job", None));
            jobs.register(job.clone()).unwrap();
            job
        };
        let parent_job = start(target, &root);
        let child_job = start(child, &root);
        let other_job = start(source, &root);
        let foreign = start(target, "/not-the-active-workspace");
        let foreign_worker = start(reentered, &root);
        script(
            &provider,
            vec![
                tool(json!({"action":"interrupt","session_id":target})),
                answer(),
            ],
        );
        app.send_prompt("Stop the background tasks in the other chat")
            .await
            .unwrap();
        let request = approval(&sink, source).await;
        assert!(request
            .description
            .as_ref()
            .unwrap()
            .contains("2 running background"));
        assert!(!request.description.as_ref().unwrap().contains("opaque job"));
        assert_eq!(child_job.kill_reason(), None);
        let mut extra = None;
        if add_worker {
            create_history_child(&fixture, &root, "Late worker", target);
        } else if replace {
            extra = Some(start(target, &root));
        }
        allow(&app, &request).await;
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        for job in [&parent_job, &child_job] {
            assert_eq!(job.kill_reason(), (!replace).then_some(KillReason::Killed));
            assert_eq!(
                job.claim_notice(),
                replace,
                "only actually stopped jobs consume their notices"
            );
        }
        if let Some(job) = &extra {
            assert_eq!(job.kill_reason(), None);
        }
        assert_eq!(other_job.kill_reason(), None);
        assert_eq!(foreign.kill_reason(), None);
        assert_eq!(foreign_worker.kill_reason(), None);
        for job in [parent_job, child_job, other_job, foreign, foreign_worker]
            .into_iter()
            .chain(extra)
        {
            job.claim_notice();
            job.finish(ShellCompletion {
                status: ShellStatus::Killed,
                exit_code: None,
                signal: None,
                completed_at: opencode_core::now_millis(),
            });
        }
        for id in [target, child, source] {
            assert_eq!(jobs.pending_notice_count(id), 0);
            jobs.remove_finished(id);
        }
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handoff_tool_requires_global_consent_and_build_mode_on_the_actual_wire() {
    for (enabled_in_host, mode, expected) in [
        (false, AgentMode::Build, false),
        (true, AgentMode::Plan, false),
        (true, AgentMode::Explore, false),
        (true, AgentMode::Build, true),
    ] {
        let provider = MockProvider::start(vec![answer()]).await;
        let fixture = if enabled_in_host {
            enabled(&provider)
        } else {
            WorkspaceFixture::new(&provider.base_url)
        };
        let (app, sink) = start_runtime(&fixture).await;
        let source = app.new_session().await.unwrap().session.id;
        app.switch_mode(mode).await.unwrap();
        app.send_prompt("Check available tools").await.unwrap();
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        let requests = non_title_requests(&provider);
        assert_eq!(requests.len(), 1);
        let body: Value = serde_json::from_str(&requests[0]).unwrap();
        let count = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["name"] == "session_control")
            .count();
        assert_eq!(
            count,
            usize::from(expected),
            "host={enabled_in_host} mode={mode:?}"
        );
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_reviews_both_titles_before_updating_current_or_background_chat() {
    for own in [true, false] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        let (app, sink) = start_runtime(&fixture).await;
        let db = repo(&fixture);
        let target = app.new_session().await.unwrap().session.id;
        let source = if own {
            app.rename_session("Start \"here\"").await.unwrap();
            target
        } else {
            let id = app.new_session().await.unwrap().session.id;
            app.rename_session("Keep me active").await.unwrap();
            id
        };
        let title = "Shared Δ notes";
        let mut action = json!({"action":"rename","title":title});
        if !own {
            action["session_id"] = json!(target);
        }
        script(&provider, vec![tool(action), answer()]);
        assert_eq!(
            app.send_prompt("Rename the chat").await.unwrap().session_id,
            source
        );
        let request = approval(&sink, source).await;
        let original = db.get_session(target).unwrap().unwrap();
        assert_eq!(original.title, if own { "Start \"here\"" } else { "" });
        assert_eq!(request.target, format!("session://rename/{target}"));
        let current = if own {
            json!(original.title)
        } else {
            Value::Null
        };
        assert_eq!(
            request.description,
            Some(format!(
                "Workspace {}\nRename chat {target}\nCurrent title: {current}\nNew title: {}",
                original.workspace_path,
                json!(title)
            ))
        );
        allow(&app, &request).await;
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        let displayed = wait_until_idle(&app, EVENT_TIMEOUT).await.session.unwrap();
        assert_eq!(displayed.id, source);
        assert_eq!(displayed.title, if own { title } else { "Keep me active" });
        let saved = db.get_session(target).unwrap().unwrap();
        assert_eq!(saved.title, title);
        assert!(saved.updated_at > original.updated_at);
        if !own {
            assert!(db.load_messages(target).unwrap().is_empty());
        }
        assert!(sink.events().iter().any(|e| matches!(
            e, AgentEvent::SessionUpdated{session_id, title:Some(updated),..}
                if *session_id==target && updated==title
        )));
        assert!(!sink
            .events()
            .iter()
            .any(|e| matches!(e, AgentEvent::SessionHandoff { .. })));
        assert_eq!(non_title_requests(&provider).len(), 2);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_rename_cannot_overwrite_a_manual_title_or_outlive_review() {
    for case in ["deny", "rename", "archive", "cancel"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        let (app, sink) = start_runtime(&fixture).await;
        let db = repo(&fixture);
        let target = app.new_session().await.unwrap().session.id;
        app.rename_session("Original").await.unwrap();
        let source = app.new_session().await.unwrap().session.id;
        app.rename_session("Source").await.unwrap();
        script(
            &provider,
            vec![
                tool(json!({"action":"rename","session_id":target,"title":"Requested"})),
                answer(),
            ],
        );
        app.send_prompt("Rename another chat").await.unwrap();
        let request = approval(&sink, source).await;
        match case {
            "deny" => assert!(app
                .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
                .await
                .unwrap()),
            "rename" => {
                db.update_session_title(target, "Edited by hand").unwrap();
                allow(&app, &request).await;
            }
            "archive" => {
                db.set_session_archived(target, true).unwrap();
                allow(&app, &request).await;
            }
            _ => {
                app.cancel_turn().await.unwrap();
            }
        }
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        let row = db.get_session(target).unwrap().unwrap();
        assert_eq!(
            row.title,
            if case == "rename" {
                "Edited by hand"
            } else {
                "Original"
            }
        );
        assert!(!sink
            .events()
            .iter()
            .any(|e| matches!(e,AgentEvent::SessionUpdated{session_id,..} if *session_id==target)));
        assert!(db.load_messages(target).unwrap().is_empty());
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_create_and_list_each_need_review_and_never_switch_or_send_paths() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    let project = &fixture.paths.project_config;
    let body = std::fs::read_to_string(project).unwrap();
    std::fs::write(
        project,
        format!("{body}\n[worktree]\nstartup = 'echo unsafe > started.txt'\n"),
    )
    .unwrap();
    init_git_workspace(&fixture.workspace);
    std::fs::write(
        fixture.workspace.join("untracked.txt"),
        "private uncommitted data",
    )
    .unwrap();
    let (app, sink) = start_runtime(&fixture).await;
    let start = app.list_worktrees().await.unwrap();
    let head = start.worktrees[0].head.clone().unwrap();
    let destination = Path::new(&start.worktrees_dir).join("delta");
    let first = app.new_session().await.unwrap().session.id;
    app.rename_session("Create").await.unwrap();
    script(
        &provider,
        vec![
            tool(json!({"action":"worktree_create","name":"delta"})),
            answer(),
        ],
    );
    app.send_prompt("Prepare a checkout").await.unwrap();
    let request = approval(&sink, first).await;
    assert_eq!(request.target, "session://worktree_create/delta");
    let preview = request.description.as_deref().unwrap();
    for expected in [
        head.as_str(),
        "truongcode/delta",
        "Destination",
        "No startup script",
    ] {
        assert!(preview.contains(expected), "{preview}");
    }
    assert!(!destination.exists());
    assert_eq!(app.list_worktrees().await.unwrap().worktrees.len(), 1);
    allow(&app, &request).await;
    wait_for_turn_finished(&sink, first, EVENT_TIMEOUT).await;
    let before = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(before.session.unwrap().id, first);
    assert!(destination.join("opencode.toml").is_file());
    assert!(!destination.join("untracked.txt").exists());
    assert!(!destination.join("started.txt").exists());
    let rows = app.list_worktrees().await.unwrap();
    assert_eq!(rows.worktrees.len(), 2);
    assert_eq!(rows.worktrees[1].head.as_deref(), Some(head.as_str()));
    assert!(!rows.worktrees[1].is_current);
    let second = app.new_session().await.unwrap().session.id;
    app.rename_session("List").await.unwrap();
    script(
        &provider,
        vec![tool(json!({"action":"worktree_list"})), answer()],
    );
    app.send_prompt("List checkouts").await.unwrap();
    let request = approval(&sink, second).await;
    assert_eq!(request.target, "session://worktree_list");
    let preview = request.description.as_deref().unwrap();
    assert!(
        preview.contains("truongcode/delta") && preview.contains(&head),
        "{preview}"
    );
    assert!(!preview.contains(&rows.worktrees_dir));
    allow(&app, &request).await;
    wait_for_turn_finished(&sink, second, EVENT_TIMEOUT).await;
    let after = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(after.session.unwrap().id, second);
    assert_eq!(after.workspace_path, before.workspace_path);
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 4);
    for body in [&requests[1], &requests[3]] {
        assert!(body.contains("truongcode/delta") && body.contains(&head));
        assert!(!body.contains(&rows.worktrees_dir));
        assert!(!body.contains("private uncommitted data"));
    }
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declined_or_invalidated_worktree_approval_never_creates_a_checkout_or_branch() {
    for outcome in ["deny", "changed", "cancel", "race"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        init_git_workspace(&fixture.workspace);
        let (app, sink) = start_runtime(&fixture).await;
        let first = app.new_session().await.unwrap().session.id;
        app.rename_session("Prepare").await.unwrap();
        let start = app.list_worktrees().await.unwrap();
        let dest = Path::new(&start.worktrees_dir).join("review");
        script(
            &provider,
            vec![
                tool(json!({"action":"worktree_create","name":"review"})),
                answer(),
            ],
        );
        app.send_prompt("Prepare a checkout").await.unwrap();
        let request = approval(&sink, first).await;
        assert!(!dest.exists());
        match outcome {
            "deny" => assert!(app
                .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
                .await
                .unwrap()),
            "cancel" => assert!(app.cancel_turn().await.unwrap()),
            "race" => {
                std::fs::create_dir_all(&dest).unwrap();
                std::fs::write(dest.join("existing"), "keep").unwrap();
                allow(&app, &request).await;
            }
            _ => {
                std::fs::write(&fixture.paths.global_config, "session_control = false\n").unwrap();
                allow(&app, &request).await;
            }
        }
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        let rows = app.list_worktrees().await.unwrap();
        assert_eq!(rows.worktrees.len(), 1);
        assert_eq!(rows.branches, start.branches);
        if outcome == "race" {
            assert_eq!(
                std::fs::read_to_string(dest.join("existing")).unwrap(),
                "keep"
            );
            assert!(!dest.join(".git").exists());
        } else {
            assert!(!dest.exists());
        }
        app.shutdown().await;
        provider.shutdown().await;
    }
}

mod atomic;
mod move_chat;
mod worktree_remove;

#[tokio::test]
async fn create_resolves_provider_and_variant_before_review_and_persists_the_exact_effort() {
    for (suffix, effort) in [("high", Some(ReasoningEffort::High)), ("default", None)] {
        let provider=MockProvider::start(vec![tool(json!({"action":"create","title":"Exact variant","model":format!("anthropic/{CHEAP_MODEL}#{suffix}")})), answer()]).await;
        let f = enabled(&provider);
        let path = f.paths.model_catalog.as_ref().unwrap();
        let models = std::fs::read_to_string(path).unwrap();
        std::fs::write(
            path,
            models.replace("supports_thinking = false", "supports_thinking = true"),
        )
        .unwrap();
        std::fs::write(
            &f.paths.global_config,
            "session_control = true\nreasoning_effort = \"medium\"\n",
        )
        .unwrap();
        let (app, sink) = start_runtime(&f).await;
        let source = app
            .send_prompt("Set up another chat")
            .await
            .unwrap()
            .session_id;
        let review = approval(&sink, source).await;
        let description = review.description.as_deref().unwrap();
        assert!(
            description.contains(&format!("anthropic/{CHEAP_MODEL} · effort {suffix}")),
            "{description}"
        );
        allow(&app, &review).await;
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        let db = repo(&f);
        let new = db
            .list_sessions()
            .unwrap()
            .into_iter()
            .find(|row| row.id != source)
            .unwrap();
        assert_eq!(new.title, "Exact variant");
        assert_eq!(new.model_id, CHEAP_MODEL);
        assert_eq!(
            db.session_effort(&new, "build", CHEAP_MODEL).unwrap(),
            Some(effort)
        );
        assert!(db.load_messages(new.id).unwrap().is_empty());
        assert_eq!(non_title_requests(&provider).len(), 2);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test]
async fn changed_provider_catalog_or_credentials_revokes_a_desktop_handoff() {
    for change in ["route", "credential"] {
        let provider=MockProvider::start(vec![
            tool(json!({"action":"create","title":"Must not appear","model":"anthropic/cheap-model#default","prompt":"New receiver"})),
            answer(),
        ]).await;
        let f = enabled(&provider);
        let (app, sink) = start_runtime(&f).await;
        let source = app.send_prompt("Ask first").await.unwrap().session_id;
        let review = approval(&sink, source).await;
        if change == "route" {
            let path = f.paths.model_catalog.as_ref().unwrap();
            let before = std::fs::read_to_string(path).unwrap();
            let after = before.replace("max_output = 8192", "max_output = 12288");
            assert_ne!(after, before);
            std::fs::write(path, after).unwrap();
        } else {
            f.paths
                .auth_store()
                .save_api_key("anthropic", "rotated-outside-review")
                .unwrap();
        }
        allow(&app, &review).await;
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert_eq!(repo(&f).list_sessions().unwrap().len(), 1);
        assert!(sink
            .events()
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallCompleted { is_error: true, .. })));
        assert!(!sink
            .events()
            .iter()
            .any(|e| matches!(e, AgentEvent::SessionHandoff { .. })));
        assert_eq!(non_title_requests(&provider).len(), 2);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_agent_checks_project_root_and_absolute_git_edit_rules_before_review() {
    for suffix in [
        "",
        "/.git/worktrees/delta",
        "/.git/refs/heads/truongcode/delta",
    ] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        init_git_workspace(&fixture.workspace);
        let denied = format!("{}{suffix}", workspace_key(&fixture.workspace));
        std::fs::write(&fixture.paths.global_config,
            format!("session_control = true\n[permissions]\nsubagent='allow'\nedit = {{ {} = 'deny' }}\n",json!(denied))).unwrap();
        let (app, sink) = start_runtime(&fixture).await;
        let source = app.new_session().await.unwrap().session.id;
        app.rename_session("Prepare").await.unwrap();
        let before = app.list_worktrees().await.unwrap();
        let offset = sink.events().len();
        script(
            &provider,
            vec![
                tool(json!({"action":"worktree_create","name":"delta"})),
                answer(),
            ],
        );
        app.send_prompt("Prepare the checkout").await.unwrap();
        wait_for_turn_finished_from(&sink, source, offset, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert!(!sink
            .events()
            .iter()
            .skip(offset)
            .any(|e| matches!(e, AgentEvent::PermissionRequested { .. })));
        let after = app.list_worktrees().await.unwrap();
        assert_eq!(after.worktrees.len(), 1);
        assert_eq!(after.branches, before.branches);
        assert!(!Path::new(&before.worktrees_dir).join("delta").exists());
        app.shutdown().await;
        provider.shutdown().await;
    }
}
