use super::*;

fn lookup(call: &str, args: Value) -> ScriptedTurn {
    ScriptedTurn::new(tool_use_turn(call, "lookup", &args))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lookup_ipc_has_separate_single_use_decisions_no_hidden_requests_and_three_source_limit() {
    let provider = MockProvider::start(vec![
        lookup("call1", json!({"kind":"read","target":"demo.rs"})),
        lookup(
            "call2",
            json!({"kind":"glob","target":".","pattern":"*.rs"}),
        ),
        lookup(
            "call3",
            json!({"kind":"grep","target":".","pattern":"fn demo"}),
        ),
        ScriptedTurn::new(text_turn("Check the demo function.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::write(fixture.workspace.join("demo.rs"), "fn demo() {}\n").unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let row = db.get_session(id).unwrap().unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let request = Uuid::new_v4();
    let args = json!({"requestId":request,"target":target(&snapshot),"question":"Which function?",
        "includeContext":false,"thread":{"kind":"new"}});
    assert!(invoke_ipc(&other, "prepare_aside_lookup", args.clone()).is_err());
    let mut review = invoke_ipc(&view, "prepare_aside_lookup", args).unwrap();
    assert!(provider.requests().is_empty());
    assert_eq!(review["lookups"]["sources"], json!([]));
    assert_eq!(review["body"], "Side question: \"Which function?\"");
    for (step, name) in ["read", "glob", "grep"].iter().enumerate() {
        let choices = review["lookups"]["choices"].as_array().unwrap();
        assert!(choices.contains(&json!(name)));
        assert!(!choices.contains(&json!("bash")));
        assert!(!choices.contains(&json!("edit")));
        let ask = json!({"requestId":request,"reviewId":review["review_id"]});
        assert!(invoke_ipc(&view, "ask_aside", ask.clone()).is_err());
        assert!(invoke_ipc(&other, "ask_aside_lookup", ask.clone()).is_err());
        assert_eq!(provider.requests().len(), step);
        let proposed = invoke_ipc(&view, "ask_aside_lookup", ask.clone()).unwrap();
        assert_eq!(proposed["kind"], "lookup");
        let details = proposed["description"].as_str().unwrap();
        assert!(details.contains(name));
        assert!(details.contains("\nResolved: "));
        assert!(!details.contains("fn demo() {}"));
        assert!(!details.contains("desktop-test-key"));
        assert!(invoke_ipc(&view, "ask_aside_lookup", ask.clone()).is_err());
        let wire: Value = serde_json::from_str(&provider.requests()[step]).unwrap();
        assert_eq!(wire["messages"][0]["content"][0]["text"], review["body"]);
        assert_eq!(wire["max_tokens"], review["output_limit"]);
        assert_eq!(
            request_tool_names(&provider.requests()[step]),
            ["lookup", "handoff"]
        );
        let approve = json!({"requestId":request,"approvalId":proposed["approval_id"]});
        assert!(invoke_ipc(&other, "approve_aside_lookup", approve.clone()).is_err());
        assert!(invoke_ipc(
            &view,
            "approve_aside_lookup",
            json!({"requestId":request,"approvalId":review["review_id"]})
        )
        .is_err());
        let next = invoke_ipc(&view, "approve_aside_lookup", approve.clone()).unwrap();
        assert!(invoke_ipc(&view, "approve_aside_lookup", approve).is_err());
        assert!(invoke_ipc(&view, "ask_aside_lookup", ask).is_err());
        assert_eq!(provider.requests().len(), step + 1);
        assert_ne!(review["review_id"], next["review_id"]);
        let sources = next["lookups"]["sources"].as_array().unwrap();
        assert_eq!(sources.len(), step + 1);
        assert_eq!(
            next["body"],
            format!(
                "{}{}",
                review["body"].as_str().unwrap(),
                sources[step].as_str().unwrap()
            )
        );
        assert!(next["body"].as_str().unwrap().contains("fn demo() {}"));
        assert!(!next["body"].as_str().unwrap().contains(&row.workspace_path));
        assert!(db.load_messages(id).unwrap().is_empty());
        review = next;
    }
    assert_eq!(review["lookups"]["choices"], json!([]));
    let last = invoke_ipc(
        &view,
        "ask_aside_lookup",
        json!({"requestId":request,"reviewId":review["review_id"]}),
    )
    .unwrap();
    assert_eq!(
        last,
        json!({"kind":"answer","answer":"Check the demo function."})
    );
    assert_eq!(provider.requests().len(), 4);
    let wire: Value = serde_json::from_str(&provider.requests()[3]).unwrap();
    assert_eq!(wire["messages"][0]["content"][0]["text"], review["body"]);
    assert!(wire.get("tools").is_none_or(|value| value == &json!([])));
    assert!(db.side_threads(&row).unwrap().is_empty());
    let source = json!({"kind":"follow","request_id":request,"review_id":review["review_id"]});
    invoke_ipc(
        &view,
        "save_aside_thread",
        json!({"target":target(&snapshot),"source":source,"previous":null}),
    )
    .unwrap();
    let thread = db.side_threads(&row).unwrap().remove(0);
    let pairs = db.open_side_thread(&row, thread.key).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].0.as_str(), "Which function?");
    assert_eq!(pairs[0].1.as_str(), "Check the demo function.");
    assert!(runtime.cancel_aside(request).await);
    assert!(db.load_messages(id).unwrap().is_empty());
    let mut stats = target(&snapshot);
    let obj = stats.as_object_mut().unwrap();
    obj.remove("base_model");
    obj.remove("provider");
    let stats_id = invoke_ipc(&view, "open_workspace_stats", json!({"target":stats})).unwrap();
    let report = invoke_ipc(
        &view,
        "read_workspace_stats",
        json!({"id":stats_id,"revision":1,"period":"all"}),
    )
    .unwrap();
    assert_eq!(report["usage"]["asides"], 4);
    assert!(!report.to_string().contains("fn demo()"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn side_lookups_recheck_live_privacy_and_policy_even_after_approval() {
    use crate::app::aside::{LookupReply, ThreadRequest};
    use opencode_core::{PermissionAction, PermissionEffect};
    for case in ["cancel", "document", "history", "after", "before", "unsafe"] {
        let provider = MockProvider::start(vec![lookup(
            "first",
            json!({"kind":"read","target":"item.rs"}),
        )])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::write(
            fixture.workspace.join("item.rs"),
            if case == "unsafe" {
                "Authorization: do not expose"
            } else {
                "plain"
            },
        )
        .unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        let id = runtime.new_session().await.unwrap().session.id;
        let snapshot = runtime.bootstrap().await.unwrap();
        let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        let request = Uuid::new_v4();
        let preview = runtime
            .prepare_aside_lookup(
                request,
                owner(&snapshot),
                "Check item?".into(),
                false,
                ThreadRequest::New {},
            )
            .await
            .unwrap();
        let LookupReply::Lookup { approval_id, .. } = runtime
            .ask_aside_lookup(request, preview.review_id)
            .await
            .unwrap()
        else {
            panic!()
        };
        let deny = || {
            db.upsert_approval(
                &row.workspace_path,
                PermissionAction::Read,
                "*",
                PermissionEffect::Deny,
            )
            .unwrap();
        };
        match case {
            "cancel" => assert!(runtime.cancel_aside(request).await),
            "document" => runtime.disconnect_aside(),
            "history" => {
                db.append_message(&Message::text(id, Role::User, "New question", 1))
                    .unwrap();
            }
            "before" => deny(),
            _ => {}
        }
        let result = runtime.approve_aside_lookup(request, approval_id).await;
        if case == "after" {
            let next = result.unwrap();
            assert!(next.body.contains("plain"));
            deny();
            assert!(runtime
                .ask_aside_lookup(request, next.review_id)
                .await
                .is_err());
        } else {
            let message = result.err().unwrap();
            assert!(!message.contains("do not expose"));
            assert!(!message.contains("desktop-test-key"));
        }
        assert_eq!(provider.requests().len(), 1);
        assert!(db.side_threads(&row).unwrap().is_empty());
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_lookup_grant_for_default_review_and_no_model_selected_writes() {
    use crate::app::aside::ThreadRequest;
    let provider = MockProvider::start(vec![
        lookup("a", json!({"kind":"read","target":"test.rs"})),
        ScriptedTurn::new(tool_use_turn(
            "b",
            "write",
            &json!({"path":"test.rs","content":"wrong"}),
        )),
        lookup("c", json!({"kind":"bash","target":"invalid"})),
        ScriptedTurn::new(tool_use_turn(
            "d",
            "handoff",
            &json!({"message":"Review that function."}),
        )),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let snapshot = runtime.bootstrap().await.unwrap();
    let (req, nonce) = prepare(&runtime, &snapshot, "Ordinary?").await;
    assert!(runtime.ask_aside_lookup(req, nonce).await.is_err());
    assert!(runtime.ask_aside(req, nonce).await.is_err());
    for i in 1..=3 {
        let request = Uuid::new_v4();
        let preview = runtime
            .prepare_aside_lookup(
                request,
                owner(&snapshot),
                "Investigate?".into(),
                false,
                ThreadRequest::New {},
            )
            .await
            .unwrap();
        let reply = runtime.ask_aside_lookup(request, preview.review_id).await;
        if i == 3 {
            let answer = serde_json::to_value(reply.unwrap()).unwrap();
            assert_eq!(answer["kind"], "answer");
            assert!(answer["answer"]
                .as_str()
                .unwrap()
                .contains("Suggested handoff"));
        } else {
            assert!(reply.is_err())
        }
    }
    assert!(!fixture.workspace.join("test.rs").exists());
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(db.load_messages(id).unwrap().is_empty());
    assert_eq!(provider.requests().len(), 4);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_pending_web_lookup_frees_the_slot_and_never_forwards_the_result() {
    use crate::app::aside::{LookupReply, ThreadRequest};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/guide", listener.local_addr().unwrap());
    let provider = MockProvider::start(vec![
        lookup("fetch", json!({"kind":"webfetch","target":url})),
        ScriptedTurn::new(text_turn("Independent reply")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let snapshot = runtime.bootstrap().await.unwrap();
    let req = Uuid::new_v4();
    let paid = runtime
        .prepare_aside_lookup(
            req,
            owner(&snapshot),
            "What is in the guide?".into(),
            false,
            ThreadRequest::New {},
        )
        .await
        .unwrap();
    let LookupReply::Lookup {
        approval_id,
        description,
    } = runtime.ask_aside_lookup(req, paid.review_id).await.unwrap()
    else {
        panic!()
    };
    assert!(description.contains(&url));
    let app = runtime.clone();
    let pending = tokio::spawn(async move { app.approve_aside_lookup(req, approval_id).await });
    let (stream, _) = tokio::time::timeout(EVENT_TIMEOUT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut client = BufReader::new(stream);
    let mut headers = String::new();
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(client.read_line(&mut headers).await.unwrap(), 0);
            assert!(headers.len() < 16384);
        }
    })
    .await
    .unwrap();
    assert!(headers.starts_with("GET /guide HTTP/"));
    assert!(!headers.contains("desktop-test-key"));
    assert!(runtime
        .approve_aside_lookup(req, approval_id)
        .await
        .is_err());
    assert!(runtime.cancel_aside(req).await);
    assert!(tokio::time::timeout(EVENT_TIMEOUT, pending)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    let mut buf = [0u8; 1];
    let closed = tokio::time::timeout(EVENT_TIMEOUT, client.read(&mut buf))
        .await
        .unwrap();
    assert!(
        matches!(closed, Ok(0))
            || closed.is_err_and(|e| matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ))
    );
    assert_eq!(provider.requests().len(), 1);
    let (request, review) = prepare(&runtime, &snapshot, "Another question").await;
    assert_eq!(
        runtime.ask_aside(request, review).await.unwrap(),
        "Independent reply"
    );
    assert_eq!(provider.requests().len(), 2);
    assert!(!provider.requests()[1].contains("guide"));
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(db.load_messages(id).unwrap().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lookup_reviews_survive_primary_settlement_without_new_main_context() {
    use crate::app::aside::{LookupReply, ThreadRequest};
    for settle_before_read in [false, true] {
        let (main, release) = ScriptedTurn::gated(text_turn("Unreviewed main answer"));
        let provider = MockProvider::start(vec![
            main,
            lookup("call", json!({"kind":"read","target":"demo.rs"})),
            ScriptedTurn::new(text_turn("Side explanation")),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::write(fixture.workspace.join("demo.rs"), "fn demo() {}\n").unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        let id = runtime
            .send_prompt("Starting message")
            .await
            .unwrap()
            .session_id;
        wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
        let snapshot = runtime.bootstrap().await.unwrap();
        let request = Uuid::new_v4();
        let first = runtime
            .prepare_aside_lookup(
                request,
                owner(&snapshot),
                "Explain demo".into(),
                true,
                ThreadRequest::New {},
            )
            .await
            .unwrap();
        assert_eq!(first.excerpts, 1);
        assert!(first.body.contains("Starting message"));
        let LookupReply::Lookup { approval_id, .. } = runtime
            .ask_aside_lookup(request, first.review_id)
            .await
            .unwrap()
        else {
            panic!()
        };
        let finish = async {
            release.send(()).unwrap();
            assert_eq!(
                wait_until_idle(&runtime, EVENT_TIMEOUT)
                    .await
                    .session
                    .unwrap()
                    .id,
                id
            );
        };
        let read = runtime.approve_aside_lookup(request, approval_id);
        let second = if settle_before_read {
            finish.await;
            read.await.unwrap()
        } else {
            let second = read.await.unwrap();
            finish.await;
            second
        };
        assert_ne!(second.review_id, first.review_id);
        assert!(second.body.starts_with(&first.body));
        assert!(second.body.contains("fn demo()"));
        assert!(!second.body.contains("Unreviewed main answer"));
        let LookupReply::Answer { answer } = runtime
            .ask_aside_lookup(request, second.review_id)
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(answer, "Side explanation");
        // Completing the first main turn also makes a detached title request.
        wait_for_requests(&provider, 4, EVENT_TIMEOUT).await;
        assert_eq!(provider.request_count(), 4);
        let titles = title_requests(&provider);
        assert_eq!(titles.len(), 1);
        assert!(titles[0].contains("Starting message"));
        assert!(!titles[0].contains("Explain demo") && !titles[0].contains("fn demo()"));
        let turns = non_title_requests(&provider);
        assert_eq!(turns.len(), 3);
        let initial: Value = serde_json::from_str(&turns[1]).unwrap();
        assert_eq!(initial["messages"][0]["content"][0]["text"], first.body);
        let last: Value = serde_json::from_str(&turns[2]).unwrap();
        assert_eq!(last["messages"][0]["content"][0]["text"], second.body);
        let transcript = runtime.load_session(&id.to_string()).await.unwrap();
        let text = serde_json::to_string(&transcript.messages).unwrap();
        assert!(text.contains("Unreviewed main answer"));
        assert!(!text.contains("fn demo()") && !text.contains("Side explanation"));
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}
