//! Real provider mock, tool inventory, loopback MCP transport and Tauri IPC.
//! Only the main workbench may read or answer a pending server question.

use super::*;

const STATE: &str = "only-on-the-mcp-wire";
const SECRET_ANSWER: &str = "private-example-answer";
const PROMPT: &str = "Private scheduling choice";
const IMAGE: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const WAIT: Duration = Duration::from_secs(20);

async fn reply(mut stream: TcpStream, calls: Arc<Mutex<Vec<Value>>>) -> std::io::Result<()> {
    let Some(req) = read_mock_http_request(&mut stream).await? else {
        return Ok(());
    };
    let method = req.body["method"].as_str().unwrap_or_default();
    let params = &req.body["params"];
    let result = match method {
        "server/discover" => {
            json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
        }
        "tools/list" => {
            json!({"resultType":"complete","tools":[{"name":"book","description":"Book a slot","inputSchema":{"type":"object","properties":{"day":{"type":"string"}}}}]})
        }
        "tools/call" => {
            calls.lock().unwrap().push(req.body.clone());
            if params.get("inputResponses").is_some() {
                json!({"resultType":"complete","content":[
                    {"type":"text","text":"Slot request processed."},
                    {"type":"image","mimeType":"image/png","data":IMAGE},
                    {"type":"resource","resource":{"uri":"ui://private/report","mimeType":"image/png","blob":IMAGE}},
                    {"type":"text","text":"user-only-mcp-label","annotations":{"audience":["user"]}}
                ]})
            } else {
                json!({"resultType":"input_required","requestState":STATE,
                    "inputRequests":{"booking":{"method":"elicitation/create","params":{
                        "message":PROMPT, "requestedSchema":{"type":"object","properties":{
                            "count":{"type":"integer","minimum":1,"maximum":4},
                            "note":{"type":"string","minLength":2}
                        },"required":["count","note"]}
                    }}}
                })
            }
        }
        _ => json!({"resultType":"complete"}),
    };
    let response = json!({"jsonrpc":"2.0","id":req.body["id"],"result":result});
    write_mock_http(
        &mut stream,
        200,
        "OK",
        None,
        &serde_json::to_vec(&response).unwrap(),
    )
    .await
}

enum Action {
    Share,
    Skip,
    Cancel,
}

async fn exercise(action: Action) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn({
        let calls = calls.clone();
        async move {
            while let Ok((stream, _)) = listener.accept().await {
                let calls = calls.clone();
                tokio::spawn(async move {
                    let _ = reply(stream, calls).await;
                });
            }
        }
    });
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(tool_use_turn(
            "book-call",
            "schedule_book",
            &json!({"day":"Monday"}),
        )),
        ScriptedTurn::new(text_turn("Finished scheduling.")),
        ScriptedTurn::new(text_turn("Schedule")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.paths.global_config.parent().unwrap()).unwrap();
    std::fs::write(&fixture.paths.global_config,format!(
        "[permissions]\nmcp = \"allow\"\n[mcp.servers.schedule]\ntransport = \"streamable_http\"\nprotocol = \"2026-07-28\"\nurl = \"http://{addr}/mcp\"\nenabled = true\n")).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(sink.clone()));
    let (runtime, events) = start_runtime_with_questions(&fixture, broker).await;
    app.manage(runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = runtime.send_prompt("Book a slot").await.unwrap().session_id;
    let asked = wait_for_question_asked(&sink, 1, WAIT).await;
    let pending = invoke_ipc(&main, "pending_questions", json!({})).unwrap();
    assert_eq!(pending, json!(asked));
    let row = &pending[0];
    let id = row["id"].as_str().unwrap();
    assert_eq!(row["session_id"], json!(session));
    assert_eq!(row["call_id"], "book-call");
    assert_eq!(
        row["mcp"],
        json!({"server":"schedule","tool":"book","transport":"streamable_http"})
    );
    assert_eq!(row["questions"][0]["header"], "count");
    assert_eq!(row["questions"][1]["header"], "note");
    assert_eq!(row["questions"][2]["options"][0]["label"], "Decline");
    assert_eq!(
        row["questions"][2]["options"][1]["label"],
        "Send to schedule"
    );
    assert!(pending.to_string().contains(PROMPT));
    assert!(!pending.to_string().contains(STATE));
    let input = |count: &str, note: &str| json!({"questionId":id,"answers":[{"custom":count},{"custom":note},{"selected":[1]}]});
    let valid = input("3", SECRET_ANSWER);
    for label in ["settings", "chat-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
        let child = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        assert!(invoke_ipc(&child, "pending_questions", json!({})).is_err());
        assert!(invoke_ipc(&child, "answer_question", valid.clone()).is_err());
        assert!(invoke_ipc(&child, "skip_question", json!({"questionId":id})).is_err());
    }
    for bad in [input("5", SECRET_ANSWER), input("1", "sk-private-material")] {
        let error = invoke_ipc(&main, "answer_question", bad).unwrap_err();
        let error = error.as_str().unwrap();
        assert!(
            error.contains("invalid answer")
                && !error.contains(SECRET_ANSWER)
                && !error.contains("sk-private")
        );
        assert_eq!(
            invoke_ipc(&main, "pending_questions", json!({})).unwrap(),
            pending
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(non_title_requests(&provider).len(), 1);
    }
    let status = match action {
        Action::Share => {
            invoke_ipc(&main, "answer_question", valid.clone()).unwrap();
            QuestionResolution::Answered
        }
        Action::Skip => {
            invoke_ipc(&main, "skip_question", json!({"questionId":id})).unwrap();
            QuestionResolution::Skipped
        }
        Action::Cancel => {
            assert!(runtime.cancel_turn().await.unwrap());
            QuestionResolution::Cancelled
        }
    };
    let resolved = wait_for_question_resolved(&sink, 1, WAIT).await;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].id.to_string(), id);
    assert_eq!(resolved[0].status, status);
    let snapshot = wait_until_idle(&runtime, WAIT).await;
    assert!(runtime.pending_questions().is_empty());
    assert!(invoke_ipc(&main, "answer_question", valid).is_err());
    let wire = calls.lock().unwrap().clone();
    assert_eq!(
        wire[0]["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"],
        json!({"form":{}})
    );
    assert_eq!(
        wire.len(),
        if matches!(action, Action::Cancel) {
            1
        } else {
            2
        }
    );
    if let Some(sent) = wire.get(1) {
        let params = &sent["params"];
        assert_eq!(params["requestState"], STATE);
        assert_eq!(params["arguments"], json!({"day":"Monday"}));
        let value = if matches!(action, Action::Share) {
            json!({"action":"accept","content":{"count":3,"note":SECRET_ANSWER}})
        } else {
            json!({"action":"decline"})
        };
        assert_eq!(params["inputResponses"], json!({"booking":value}));
        assert_eq!(non_title_requests(&provider).len(), 2);
        assert!(non_title_requests(&provider)[1].contains("Slot request processed."));
        let recorded = events.events();
        let images = recorded
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolCallCompleted {
                    images,
                    name,
                    output,
                    ..
                } if name == "schedule_book" => {
                    assert!(!output.contains(IMAGE));
                    Some(images)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        let raw = &images[0].data;
        let request: Value = serde_json::from_str(&non_title_requests(&provider)[1]).unwrap();
        let content = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_array())
            .flatten()
            .find(|part| part["type"] == "tool_result" && part["tool_use_id"] == "book-call")
            .and_then(|part| part["content"].as_array())
            .unwrap();
        let images = content
            .iter()
            .filter(|part| part["type"] == "image")
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0]["source"]["media_type"], "image/png");
        assert_eq!(images[0]["source"]["data"].as_str(), Some(raw.as_str()));
        assert!(serde_json::to_string(&snapshot).unwrap().contains(raw));
    }
    let public = serde_json::to_string(&snapshot).unwrap();
    let log = serde_json::to_string(&events.events()).unwrap();
    for hidden in [
        SECRET_ANSWER,
        STATE,
        PROMPT,
        "user-only-mcp-label",
        "ui://private/report",
    ] {
        assert!(!public.contains(hidden) && !log.contains(hidden));
        for request in provider.requests() {
            assert!(!request.contains(hidden));
        }
    }
    runtime.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_forms_require_the_main_webview_validate_before_resolution_and_keep_answers_off_the_provider_wire(
) {
    exercise(Action::Share).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_forms_send_only_decline_on_skip_and_no_followup_after_cancel() {
    exercise(Action::Skip).await;
    exercise(Action::Cancel).await;
}
