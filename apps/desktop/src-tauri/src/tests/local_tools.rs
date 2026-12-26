//! Exercise the complete desktop inventory on the actual compatible wire.
use super::*;

const EXTRA: &str = "browser_network";

fn calls(pairs: &[(&str, &str, Value)]) -> ScriptedTurn {
    let calls = pairs
        .iter()
        .enumerate()
        .map(|(index, (id, name, args))| {
            json!({
                "index":index,"id":id,"type":"function",
                "function":{"name":name,"arguments":args.to_string()}
            })
        })
        .collect::<Vec<_>>();
    let frame = |delta: Value, end: Value| {
        format!(
            "data: {}\n\n",
            json!({
                "id":"chatcmpl-tools","object":"chat.completion.chunk","created":1734134400,
                "model":TEST_MODEL,"choices":[{"index":0,"delta":delta,"finish_reason":end}]
            })
        )
    };
    ScriptedTurn::new(vec![
        frame(json!({"role":"assistant","tool_calls":calls}), Value::Null),
        frame(json!({}), json!("tool_calls")),
        "data: [DONE]\n\n".into(),
    ])
}

fn desktop(base: &str, window: u32) -> WorkspaceFixture {
    let fixture = WorkspaceFixture::new(&format!("{base}/v1"));
    let path = fixture._root.path().join("models.toml");
    let catalog = std::fs::read_to_string(&path)
        .unwrap()
        .replace("kind = \"anthropic\"", "kind = \"openai_compat\"")
        .replace(
            "context_window = 200000",
            &format!("context_window = {window}"),
        )
        .replace("max_output = 16384", "max_output = 1024");
    std::fs::write(path, catalog).unwrap();
    let project = fixture.workspace.join("opencode.toml");
    let mut config = std::fs::read_to_string(&project).unwrap();
    config.push_str("\n[permissions]\nbrowser = \"deny\"\n");
    std::fs::write(project, config).unwrap();
    fixture
}

fn offered<'a>(request: &'a Value, name: &str) -> Option<&'a Value> {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["function"])
        .find(|t| t["name"] == name)
}

fn outcome(snapshot: &WorkspaceSnapshot, id: &str, error: bool) -> String {
    let (is_error, text) = snapshot
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id,
                output,
                is_error,
                ..
            } if call_id == id => Some((*is_error, output.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing receipt for {id}"));
    assert_eq!(is_error, error, "{text}");
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn small_desktop_reveals_browser_tools_only_on_a_fresh_step_and_keeps_project_denials() {
    let provider = MockProvider::start(vec![
        calls(&[
            ("pick", "select_tools", json!({"names":[EXTRA]})),
            ("premature", EXTRA, json!({})),
        ]),
        calls(&[("actual", EXTRA, json!({"failed_only":true}))]),
        ScriptedTurn::new(openai_text_turn("Respected the project.")),
        ScriptedTurn::new(openai_text_turn("New task.")),
    ])
    .await;
    let fixture = desktop(&provider.base_url, 4096);
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_browser(Arc::new(crate::browser::BrowserManager::detached())),
        Arc::new(RecordingSink::new()),
    )
    .await;
    assert!(runtime.active_tool_names().await.iter().any(|n| n == EXTRA));
    runtime.send_prompt("Check requests.").await.unwrap();
    let done = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let turns = non_title_requests(&provider);
    let wire: Vec<Value> = turns
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(wire.len(), 3);
    assert!(offered(&wire[0], "select_tools").is_some());
    assert!(offered(&wire[0], "read").is_some());
    assert!(offered(&wire[0], EXTRA).is_none());
    assert!(outcome(&done, "pick", false).contains(EXTRA));
    assert!(outcome(&done, "premature", true).contains("select_tools"));
    let selected = offered(&wire[1], EXTRA).unwrap();
    assert_eq!(
        selected["parameters"]["properties"]["failed_only"]["type"],
        "boolean"
    );
    let error = outcome(&done, "actual", true);
    assert!(error.to_ascii_lowercase().contains("denied"), "{error}");
    for request in &wire {
        assert!(request["max_tokens"].as_u64().unwrap() >= 512);
        // A regression to all desktop schemas is larger than this entire window.
        assert!(request.to_string().len() < 4 * 4096);
    }
    runtime.send_prompt("New task").await.unwrap();
    let _ = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let turns = non_title_requests(&provider);
    assert_eq!(turns.len(), 4);
    assert!(offered(&serde_json::from_str(&turns[3]).unwrap(), EXTRA).is_none());
    runtime.shutdown().await;
    provider.shutdown().await;
}

async fn first_payload(window: u32, mode: AgentMode) -> Value {
    let provider = MockProvider::start(vec![ScriptedTurn::new(openai_text_turn("Ready."))]).await;
    let fixture = desktop(&provider.base_url, window);
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_mode(mode)
            .with_browser(Arc::new(crate::browser::BrowserManager::detached())),
        Arc::new(RecordingSink::new()),
    )
    .await;
    runtime.send_prompt("Inspect files").await.unwrap();
    let done = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(done.mode, mode);
    let turns = non_title_requests(&provider);
    assert_eq!(turns.len(), 1);
    let request: Value = serde_json::from_str(&turns[0]).unwrap();
    runtime.shutdown().await;
    provider.shutdown().await;
    request
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_context_projection_keeps_real_read_and_normal_large_context_behavior() {
    for window in [2048, 4096, 8192, 32768] {
        let request = first_payload(window, AgentMode::Build).await;
        assert!(offered(&request, "read").is_some(), "{window}");
        assert!(request["max_tokens"].as_u64().unwrap() >= u64::from(window / 8).min(1024));
        if window == 8192 {
            assert!(offered(&request, "select_tools").is_some());
            assert!(request.to_string().len() < (window as usize - 1024) * 4);
        }
        if window == 32768 {
            assert!(offered(&request, "select_tools").is_none());
            assert!(offered(&request, EXTRA).is_some());
            assert!(request["tools"].as_array().unwrap().len() >= 35);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_plan_cannot_select_a_hidden_browser_mutation() {
    let provider = MockProvider::start(vec![
        calls(&[("pick", "select_tools", json!({"names":[EXTRA]}))]),
        ScriptedTurn::new(openai_text_turn("Only reading.")),
    ])
    .await;
    let fixture = desktop(&provider.base_url, 2048);
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_mode(AgentMode::Plan)
            .with_browser(Arc::new(crate::browser::BrowserManager::detached())),
        Arc::new(RecordingSink::new()),
    )
    .await;
    runtime.send_prompt("Investigate.").await.unwrap();
    let done = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(done.mode, AgentMode::Plan);
    let turns = non_title_requests(&provider);
    assert_eq!(turns.len(), 2);
    for turn in &turns {
        let wire: Value = serde_json::from_str(turn).unwrap();
        assert!(offered(&wire, "read").is_some());
        assert!(offered(&wire, "select_tools").is_some());
        assert!(offered(&wire, EXTRA).is_none());
        assert!(offered(&wire, "edit").is_none());
        assert!(offered(&wire, "bash").is_none());
        assert!(wire["max_tokens"].as_u64().unwrap() >= 256);
    }
    assert!(outcome(&done, "pick", true).contains("Unknown tool in this mode"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn intermediate_desktop_models_have_room_for_a_reply_after_all_browser_schemas() {
    let mut probes = Vec::new();
    for window in [12289, 14336, 16384, 24576] {
        let request = first_payload(window, AgentMode::Build).await;
        let reply = request["max_tokens"].as_u64().unwrap();
        assert!(offered(&request, "read").is_some());
        let count = request["tools"].as_array().unwrap().len();
        assert!(offered(&request, EXTRA).is_some());
        assert!(offered(&request, "select_tools").is_none());
        assert!(count >= 35);
        probes.push((window, count, request.to_string().len(), reply));
    }
    assert!(probes.iter().all(|p| p.3 == 1024), "{probes:?}");
    assert!(probes[0].2 < probes[3].2);
    assert!(probes.iter().all(|p| p.1 == probes[3].1));
}

fn local_reply(text: &str, used: bool) -> ScriptedTurn {
    let mut frames = openai_text_turn(text);
    if used {
        frames.insert(frames.len()-1,format!("data: {}\n\n",json!({
            "id":"chatcmpl-test","object":"chat.completion.chunk","created":1_734_134_400u64,"model":"custom-model",
            "choices":[],"usage":{"prompt_tokens":2510,"completion_tokens":410,"total_tokens":2920}
        })));
    }
    ScriptedTurn::new(frames)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn small_desktop_retains_older_answers_and_a_useful_reply_in_a_longer_conversation() {
    for measured in [false, true] {
        let answers = (1..=4)
            .map(|n| {
                format!(
                    "Review finding {n}. {}",
                    "Read contracts and check project tests. ".repeat(39)
                )
            })
            .collect::<Vec<_>>();
        let provider = MockProvider::start(
            answers
                .iter()
                .enumerate()
                .map(|(i, text)| local_reply(text, measured && i == 0))
                .collect(),
        )
        .await;
        let fixture = desktop(&provider.base_url, 4096);
        let runtime = AppRuntime::start(
            fixture
                .options()
                .with_browser(Arc::new(crate::browser::BrowserManager::detached())),
            Arc::new(RecordingSink::new()),
        )
        .await;
        for n in 1..=4 {
            runtime.send_prompt(&format!("Review module {n} and explain its important interfaces. Check the local conventions.")).await.unwrap();
            let _ = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
        }
        let turns = non_title_requests(&provider);
        assert_eq!(turns.len(), 4);
        let mut stats = Vec::new();
        for (index, turn) in turns.iter().enumerate() {
            let wire: Value = serde_json::from_str(turn).unwrap();
            let tools = wire["tools"].as_array().unwrap();
            assert!(offered(&wire, "read").is_some() && offered(&wire, "select_tools").is_some());
            for text in &answers[..index] {
                assert!(wire["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["role"] == "assistant" && m["content"] == *text));
            }
            stats.push((
                tools.len(),
                wire["max_tokens"].as_u64().unwrap(),
                turn.len(),
            ));
        }
        assert!(
            stats.iter().all(|p| p.1 >= 512),
            "usage={measured} {stats:?}"
        );
        assert!(stats[3].0 < stats[0].0, "usage={measured} {stats:?}");
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausted_desktop_inventory_warns_once_and_cannot_invoke_unadvertised_actions() {
    let baseline = first_payload(4096, AgentMode::Build).await;
    let system = baseline["messages"][0]["content"]
        .as_str()
        .unwrap()
        .encode_utf16()
        .count()
        / 4;
    let prompt = "Inspect item. ".repeat((4096 - system - 400) * 4 / 14);
    let provider = MockProvider::start(vec![
        calls(&[
            ("stale", "read", json!({"path":"unread.txt"})),
            ("menu", "select_tools", json!({"names":["read"]})),
        ]),
        ScriptedTurn::new(openai_text_turn("No tools available.")),
    ])
    .await;
    let fixture = desktop(&provider.base_url, 4096);
    std::fs::write(fixture.workspace.join("unread.txt"), "unread-content").unwrap();
    let sink = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_browser(Arc::new(crate::browser::BrowserManager::detached())),
        sink.clone(),
    )
    .await;
    runtime.send_prompt(&prompt).await.unwrap();
    let done = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let turns = non_title_requests(&provider);
    assert_eq!(turns.len(), 2);
    for turn in &turns {
        let wire: Value = serde_json::from_str(turn).unwrap();
        assert!(wire["tools"].is_null() || wire["tools"] == json!([]));
        assert!(!turn.contains("unread-content"));
        assert!(turn.contains(&prompt));
    }
    assert!(outcome(&done, "menu", true).contains("Unknown tool"));
    assert!(outcome(&done, "stale", true).contains("unavailable"));
    assert_eq!(sink.events().iter().filter(|e|matches!(e,opencode_core::AgentEvent::Error{message,fatal:false,..} if message.starts_with("No tools fit"))).count(),1);
    runtime.shutdown().await;
    provider.shutdown().await;
}
