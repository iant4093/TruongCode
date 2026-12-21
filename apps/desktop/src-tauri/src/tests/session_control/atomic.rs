use super::*;

type InterveningWrite = Box<dyn FnOnce(Uuid) + Send>;

// AppRuntime refreshes the accepted destination after its last synchronous
// preflight and before spawning the runner. Commit a competing transaction
// from another client there, without racing the clock or changing the host.
#[derive(Default)]
struct Interleaved {
    events: RecordingSink,
    pending: std::sync::Mutex<Option<InterveningWrite>>,
}

impl Interleaved {
    fn before_start(&self, run: impl FnOnce(Uuid) + Send + 'static) {
        *self.pending.lock().unwrap() = Some(Box::new(run));
    }

    fn verify_rejection(&self) {
        assert!(self.pending.lock().unwrap().is_none());
        assert!(!self.events.events().iter().any(|event| matches!(
            event,
            AgentEvent::SessionHandoff { .. } | AgentEvent::ExternalPrompt { .. }
        )));
    }
}

impl EventSink for Interleaved {
    fn emit(&self, event: &AgentEvent) {
        self.events.emit(event);
    }

    fn refresh_session(&self, id: Uuid) {
        if let Some(write) = self.pending.lock().unwrap().take() {
            write(id);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn window_commit_rechecks_history_route_directory_and_lifetime_before_receipt() {
    for case in ["message", "agent", "directory", "closed"] {
        let provider = MockProvider::start(vec![]).await;
        let f = WorkspaceFixture::new(&provider.base_url);
        let sink = Arc::new(Interleaved::default());
        let app = AppRuntime::start(f.options(), sink.clone()).await;
        let row = app.new_session().await.unwrap().session;
        let owner = crate::chat_window::Owner {
            id: row.id,
            workspace: workspace_key(&f.workspace),
            created_at: row.created_at,
        };
        let db = repo(&f);
        let initial = Message::text(row.id, Role::User, "reviewed", 12);
        db.append_message(&initial).unwrap();
        let (_, review) = app.chat_window_snapshot(&owner, None).await.unwrap();
        let lifetime = Arc::new(());
        let weak = Arc::downgrade(&lifetime);
        let close = (case == "closed").then(|| lifetime.clone());
        let live = (case != "closed").then_some(lifetime);
        let other = repo(&f);
        let mut rewrite = initial.clone();
        let workspace = owner.workspace.clone();
        sink.before_start(move |id| {
            assert_eq!(id, row.id);
            match case {
                "message" => {
                    rewrite.role = Role::Assistant;
                    rewrite.parts = vec![MessagePart::text("changed")];
                    other.save_message(&rewrite).unwrap();
                }
                "agent" => {
                    other.set_session_agent(id, Some("helper")).unwrap();
                    other.set_session_agent(id, None).unwrap();
                }
                "directory" => assert!(other.set_manual_directory(id, &workspace, "src").unwrap()),
                _ => drop(close),
            }
        });
        let result = app
            .send_window_prompt(review.unwrap(), weak, "only if current".into())
            .await;
        assert_eq!(
            result.unwrap_err(),
            crate::chat_window::UNAVAILABLE,
            "{case}"
        );
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        drop(live);
        app.shutdown().await;
        sink.verify_rejection();
        assert_eq!(provider.request_count(), 0, "{case}");
        let history = db.load_messages(row.id).unwrap();
        assert_eq!(history.len(), 1, "{case}");
        assert_eq!(history[0].id, initial.id);
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_rejects_late_writes_to_named_new_or_existing_chats_without_ack_or_wire() {
    for case in ["created", "history", "opt-out"] {
        let provider = MockProvider::start(vec![]).await;
        let f = enabled(&provider);
        let sink = Arc::new(Interleaved::default());
        let app = AppRuntime::start(f.options(), sink.clone()).await;
        let db = repo(&f);
        let action = if case == "created" {
            json!({"action":"create","title":"Named target","prompt":"send if current"})
        } else {
            let target = app.new_session().await.unwrap().session.id;
            db.append_message(&Message::text(target, Role::User, "prior", 5))
                .unwrap();
            json!({"action":"prompt","session_id":target,"text":"send if current"})
        };
        let source = app.new_session().await.unwrap().session.id;
        script(&provider, vec![tool(action), answer()]);
        app.send_prompt("Ask for review").await.unwrap();
        let request = approval(&sink.events, source).await;
        let other = repo(&f);
        let config = f.paths.global_config.clone();
        sink.before_start(move |id| {
            assert_ne!(id, source);
            match case {
                "created" => {
                    let hidden = Message::new(
                        id,
                        Role::Assistant,
                        vec![MessagePart::reasoning("hidden", None)],
                        10,
                    );
                    other.append_message(&hidden).unwrap();
                }
                "history" => {
                    let mut prior = other.load_messages(id).unwrap().remove(0);
                    prior.parts = vec![MessagePart::text("replaced")];
                    other.save_message(&prior).unwrap();
                }
                _ => std::fs::write(config, "session_control = false\n").unwrap(),
            }
        });
        allow(&app, &request).await;
        wait_for_turn_finished(&sink.events, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        app.shutdown().await;
        sink.verify_rejection();
        let target = db
            .list_sessions()
            .unwrap()
            .into_iter()
            .find(|row| row.id != source)
            .unwrap();
        let history = db.load_messages(target.id).unwrap();
        assert_eq!(history.len(), 1, "{case}");
        let wire = non_title_requests(&provider);
        assert_eq!(wire.len(), 2, "{case}");
        let body: Value = serde_json::from_str(&wire[1]).unwrap();
        let result = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| item["content"].as_array().into_iter().flatten())
            .find(|block| block["type"] == "tool_result")
            .unwrap();
        assert_eq!(result["is_error"], true);
        let message = result["content"].to_string();
        assert!(message.contains(if case == "created" {
            "could not start its initial turn"
        } else {
            "No prompt was sent."
        }));
        assert!(!message.contains("replaced"));
        assert!(!message.contains("hidden"));
        assert!(!message.contains(f.workspace.to_string_lossy().as_ref()));
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn approval_rejects_rewrites_with_identical_ids_and_times_even_after_the_reviewed_job_ends() {
    for queued in [false, true] {
        let provider = MockProvider::start(vec![]).await;
        let f = enabled(&provider);
        let (app, sink) = start_runtime(&f).await;
        let target = app.new_session().await.unwrap().session.id;
        let source = app.new_session().await.unwrap().session.id;
        let db = repo(&f);
        db.update_session_title(target, "Reviewed target").unwrap();
        let (gated, release) = ScriptedTurn::gated(text_turn("First result"));
        if queued {
            script(&provider, vec![gated]);
            app.send_prompt_to_session(&target.to_string(), "Original job")
                .await
                .unwrap();
            wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
        } else {
            db.append_message(&Message::text(target, Role::User, "Original job", 16))
                .unwrap();
        }
        script(
            &provider,
            vec![
                tool(
                    json!({"action":"prompt","session_id":target,"text":"Review after completion","queue":queued}),
                ),
                answer(),
            ],
        );
        app.send_prompt("Request handoff").await.unwrap();
        let request = approval(&sink, source).await;
        if queued {
            release.send(()).unwrap();
            wait_for_turn_finished(&sink, target, EVENT_TIMEOUT).await;
            tokio::time::timeout(EVENT_TIMEOUT, async {
                while app
                    .running_turns_debug()
                    .await
                    .iter()
                    .any(|(id, ..)| *id == target)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        let before = db.get_session(target).unwrap().unwrap();
        let mut first = db.load_messages(target).unwrap().remove(0);
        first.parts = vec![MessagePart::text("competing revision")];
        db.save_message(&first).unwrap();
        assert_eq!(db.get_session(target).unwrap(), Some(before));
        let baseline = db.load_messages(target).unwrap();
        allow(&app, &request).await;
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        app.shutdown().await;
        assert_eq!(db.load_messages(target).unwrap(), baseline);
        assert!(!sink
            .events()
            .iter()
            .any(|e| matches!(e, AgentEvent::SessionHandoff { .. })));
        assert_eq!(
            non_title_requests(&provider).len(),
            if queued { 3 } else { 2 }
        );
        provider.shutdown().await;
    }
}
