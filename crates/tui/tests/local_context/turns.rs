//! Real local setup, request building and read → reply turns. The cassette
//! omits usage so a second request must still fit by local estimates alone.
use super::{stderr_of, stdout_of, support::MockCassetteServer, CliEnv};
use opencode_integrations::config::AuthStore;
use serde_json::{json, Value};
use std::fs;

fn frame(choice: Value) -> String {
    format!("data: {}\n\n", json!({"choices":[choice]}))
}

async fn interactive_turn(env: &CliEnv) {
    use opencode_integrations::{config::ConfigPaths, env_secrets::EnvSecretStore};
    use opencode_tui::{
        questions::{ChannelQuestionSink, QuestionBroker},
        runtime::{Runtime, RuntimeOptions},
        secrets::{ChannelSecretRequestSink, SecretRequestBroker},
    };
    use std::sync::Arc;
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace);
    let store = EnvSecretStore::from_paths(&paths);
    let mut runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .unwrap();
    let (ask, mut questions) = tokio::sync::mpsc::unbounded_channel();
    runtime.attach_question_tool(Arc::new(QuestionBroker::new(Arc::new(
        ChannelQuestionSink::new(ask),
    ))));
    let (masked, mut secrets) = tokio::sync::mpsc::unbounded_channel();
    runtime.attach_request_secret_tool(
        Arc::new(SecretRequestBroker::new(Arc::new(
            ChannelSecretRequestSink::new(masked),
        ))),
        store,
    );
    let session = env.seed_session("local turn", "local-fixture/qwen3:8b");
    let runner = runtime.runner_for(&session);
    let result = runner.run_turn("Read demo.txt.").await.unwrap();
    assert_eq!(result.reason, opencode_core::TurnStopReason::Completed);
    assert!(questions.try_recv().is_err() && secrets.try_recv().is_err());
}

async fn local_project(window: u32, denied: bool) -> (CliEnv, MockCassetteServer, String, String) {
    local_with_answer(window, denied, "finished local turn").await
}

async fn local_with_answer(
    window: u32,
    denied: bool,
    answer: &str,
) -> (CliEnv, MockCassetteServer, String, String) {
    local_script(window, denied, answer, None).await
}

async fn local_script(
    window: u32,
    denied: bool,
    answer: &str,
    script: Option<String>,
) -> (CliEnv, MockCassetteServer, String, String) {
    let env = CliEnv::new();
    let cassette = env.root.path().join("local.jsonl");
    let first = json!({"status":200,"sse_frames":[
        frame(json!({"index":0,"delta":{"role":"assistant","tool_calls":[{
            "index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"path\":"}
        }]}})),
        frame(json!({"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"demo.txt\"}"}}]},
            "finish_reason":"tool_calls"})),
        "data: [DONE]\n\n"
    ]});
    let next = json!({"status":200,"sse_frames":[
        frame(json!({"index":0,"delta":{"role":"assistant","content":answer},"finish_reason":"stop"})),
        "data: [DONE]\n\n"
    ]});
    fs::write(
        &cassette,
        script.unwrap_or_else(|| format!("{first}\n{next}\n")),
    )
    .unwrap();
    let server = MockCassetteServer::start(&cassette).await;
    // The user catalog and local setup placeholder exercise the same route
    // resolution as desktop onboarding. The real key store is never opened.
    let key_name = format!("LOCAL_FIXTURE_{}_API_KEY", uuid::Uuid::new_v4().simple());
    let catalog = format!(
        r#"[[providers]]
id = "local-fixture"
kind = "openai_compat"
base_url = "{}/v1"
api_key_env = "{key_name}"
model_aliases = {{ "local-fixture/qwen3:8b" = "qwen3:8b" }}
[[models]]
id = "local-fixture/qwen3:8b"
provider = "local-fixture"
context_window = {window}
max_output = 1024
supports_tools = true
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
"#,
        server.base_url()
    );
    let config = env.global_config_path();
    fs::write(config.with_file_name("models.toml"), &catalog).unwrap();
    AuthStore::new(env.data_home.join("opencode-rs/auth.toml"))
        .save_api_key("local-fixture", "local-no-key")
        .unwrap();
    env.set_global_config(
        "default_model = \"local-fixture/qwen3:8b\"\n[permissions]\nread = \"allow\"\n",
    );
    fs::write(
        env.workspace.join("AGENTS.md"),
        "Preserve this exact project instruction.",
    )
    .unwrap();
    fs::write(env.workspace.join("demo.txt"), "read-result-marker").unwrap();
    if denied {
        fs::write(
            env.workspace.join("opencode.toml"),
            "[permissions]\nread = \"deny\"\n",
        )
        .unwrap();
    }
    (env, server, key_name, catalog)
}

async fn requests(window: u32, mode: &str, denied: bool) -> Vec<Value> {
    let (env, server, key_name, catalog) = local_project(window, denied).await;
    let config = env.global_config_path();
    if mode == "interactive" {
        interactive_turn(&env).await;
    } else {
        let output = env
            .command(&[
                "run",
                "--json",
                "--mode",
                mode,
                "--title",
                "local turn",
                "Read demo.txt.",
            ])
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(key_name)
            .output()
            .await
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if denied { 2 } else { 0 }),
            "{}",
            stderr_of(&output)
        );
        assert!(stdout_of(&output).contains("finished local turn"));
    }
    assert_eq!(server.request_count(), 2);
    assert_eq!(server.remaining_turns(), 0);
    let records = server.recorded_requests();
    server.shutdown().await;
    assert_eq!(
        fs::read_to_string(config.with_file_name("models.toml")).unwrap(),
        catalog
    );
    let requests = records
        .iter()
        .map(|request| {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/v1/chat/completions");
            assert!(request.header("authorization").is_none());
            let body = request.json();
            assert_eq!(body["model"], "qwen3:8b");
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(messages[0]["role"], "system");
            let system = messages[0]["content"].as_str().unwrap();
            assert_eq!(
                system
                    .matches("Preserve this exact project instruction.")
                    .count(),
                1
            );
            assert_eq!(messages[1]["content"], "Read demo.txt.");
            let max = body["max_tokens"].as_u64().unwrap();
            assert!(
                (512..=1024).contains(&max),
                "{window} {mode} only allowed {max} output tokens"
            );
            body
        })
        .collect::<Vec<_>>();
    assert_eq!(requests[0]["tools"], requests[1]["tools"]);
    let replay = requests[1]["messages"].as_array().unwrap();
    assert_eq!(replay[2]["role"], "assistant");
    assert_eq!(replay[2]["tool_calls"][0]["id"], "call_1");
    assert_eq!(replay[3]["role"], "tool");
    assert_eq!(replay[3]["tool_call_id"], "call_1");
    assert_eq!(
        replay[3]["content"]
            .as_str()
            .unwrap()
            .contains("read-result-marker"),
        !denied
    );
    requests
}

fn tools(request: &Value) -> Vec<&str> {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect()
}

fn argument_contract(request: &Value) -> Value {
    let mut definitions = request["tools"].clone();
    for tool in definitions.as_array_mut().unwrap() {
        let function = tool["function"].as_object_mut().unwrap();
        function.remove("description");
        for field in function.get_mut("parameters").unwrap()["properties"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            field.as_object_mut().unwrap().remove("description");
        }
    }
    definitions
}

#[tokio::test]
async fn small_local_models_can_read_and_reply_with_the_full_build_inventory() {
    let regular = requests(16_384, "build", false).await;
    let small = requests(4_096, "build", false).await;
    assert_eq!(tools(&small[0]), tools(&regular[0]));
    assert_eq!(argument_contract(&small[0]), argument_contract(&regular[0]));
    for name in [
        "read",
        "edit",
        "write",
        "apply_patch",
        "grep",
        "bash",
        "subagent",
    ] {
        assert!(tools(&small[0]).contains(&name));
    }
    let bytes = |request: &Value| serde_json::to_vec(&request["tools"]).unwrap().len();
    assert!(bytes(&small[0]) < bytes(&regular[0]) / 2);
}

#[tokio::test]
async fn small_local_interactive_turn_keeps_questions_and_masked_secrets() {
    let requests = requests(4_096, "interactive", false).await;
    let list = requests[0]["tools"].as_array().unwrap();
    let help = |name: &str| {
        list.iter()
            .map(|t| &t["function"])
            .find(|t| t["name"] == name)
            .unwrap()
    };
    let secret = help("request_secret");
    assert!(secret["description"]
        .as_str()
        .unwrap()
        .contains("write-only"));
    assert_eq!(
        secret["parameters"]["properties"]["scope"]["enum"],
        json!(["project", "global"])
    );
    let question = help("question");
    assert_eq!(
        question["parameters"]["properties"]["questions"]["items"]["properties"]["options"]
            ["items"]["properties"]["description"]["maxLength"],
        200
    );
}

#[tokio::test]
async fn small_local_models_keep_plan_and_project_denials() {
    let plan = requests(4_096, "plan", true).await;
    assert!(tools(&plan[0]).contains(&"read"));
    for name in ["edit", "write", "apply_patch", "bash"] {
        assert!(!tools(&plan[0]).contains(&name));
    }
}

#[path = "oversize.rs"]
mod oversize;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_message_is_just_the_final_answer_even_in_a_json_tool_turn() {
    for (flag, denied, json) in [
        ("-o", false, true),
        ("--output-last-message", false, false),
        ("-o", true, true),
    ] {
        let (env, server, key, _) = local_project(4096, denied).await;
        let file = "answer résumé 例.txt";
        let mut args = vec!["run", "--title", "local turn", flag, file];
        if json {
            args.push("--json");
        }
        args.push("Read demo.txt.");
        let output = env
            .command(&args)
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if denied { 2 } else { 0 }),
            "{}",
            stderr_of(&output)
        );
        let stdout = stdout_of(&output);
        if json {
            let events: Vec<opencode_core::AgentEvent> = stdout
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            assert!(events
                .iter()
                .any(|e| matches!(e, opencode_core::AgentEvent::TurnFinished { .. })));
        }
        assert!(stdout.contains("finished local turn"));
        let path = env.workspace.join(file);
        if denied {
            assert!(!path.exists());
        } else {
            assert_eq!(fs::read_to_string(&path).unwrap(), "finished local turn");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
            }
        }
        assert_eq!(server.request_count(), 2);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_message_checks_the_destination_before_the_first_request() {
    let (env, server, key, _) = local_project(4096, false).await;
    for file in [
        "demo.txt",
        "gone/answer",
        "demo.txt/",
        "demo.txt:stream",
        ".",
    ] {
        let output = env
            .command(&["run", "--json", "-o", file, "read the file"])
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success(), "{file}");
        assert!(stdout_of(&output).is_empty(), "{file}");
        assert!(
            stderr_of(&output).contains("--output-last-message"),
            "{}",
            stderr_of(&output)
        );
    }
    assert_eq!(server.request_count(), 0);
    assert_eq!(env.read_workspace_file("demo.txt"), "read-result-marker");
    server.shutdown().await;
}

#[test]
fn last_message_scopes_the_answer_to_one_completed_assistant_row() {
    use opencode_core::{MessagePart as Part, Role};
    let env = CliEnv::new();
    let s = env.seed_session("original", "local");
    let other = env.seed_session("different", "local");
    let repo = env.open_repository();
    let answer = env.seed_message(
        s.id,
        Role::Assistant,
        vec![
            Part::text("  café"),
            Part::reasoning("private", None),
            Part::text("\nβ\n"),
            Part::step_meta("model", 3, 7, 0, 0, 0.0),
        ],
        1,
    );
    let read = |owner, id| repo.assistant_answer(owner, id).unwrap();
    assert_eq!(read(other.id, answer.id), None);
    assert_eq!(read(s.id, other.id), None);
    for (role, parts) in [
        (Role::User, vec![Part::text("request")]),
        (
            Role::Assistant,
            vec![Part::text("plan"), Part::tool_call("id", "read", json!({}))],
        ),
        (
            Role::Assistant,
            vec![
                Part::text("private"),
                Part::compaction("summary", answer.id),
            ],
        ),
        (
            Role::Assistant,
            vec![Part::reasoning("secret", None), Part::text(" ")],
        ),
    ] {
        let row = env.seed_message(s.id, role, parts, 2);
        assert_eq!(read(s.id, row.id), None);
    }
    env.seed_message(s.id, Role::Assistant, vec![Part::text("newer")], 3);
    assert_eq!(read(s.id, answer.id).as_deref(), Some("  café\nβ\n"));
}

fn answer_schema() -> Value {
    json!({"type":"object","properties":{"result":{"type":"integer","description":"schema-only field"}},"required":["result"],"additionalProperties":false})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn structured_output_on_a_local_route_preserves_steps_and_publishes_only_valid_answers() {
    for (events, valid) in [(false, true), (false, false), (true, true), (true, false)] {
        let answer = if valid {
            r#"{"result":3.00}"#
        } else {
            r#"{"result":3,"other":"unexpected-detail"}"#
        };
        let (env, server, key, _) = local_with_answer(4096, false, answer).await;
        env.write_workspace_file("shape.json", &answer_schema().to_string());
        let mut args = vec![
            "run",
            "--output-schema",
            "shape.json",
            "-o",
            "answer.json",
            "--title",
            "local turn",
        ];
        if events {
            args.push("--json");
        }
        args.push("Read demo.txt.");
        let out = env
            .command(&args)
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert_eq!(out.status.success(), valid, "{}", stderr_of(&out));
        let stdout = stdout_of(&out);
        if events {
            let parsed = stdout
                .lines()
                .map(|line| serde_json::from_str::<opencode_core::AgentEvent>(line).unwrap())
                .collect::<Vec<_>>();
            assert!(parsed
                .iter()
                .any(|e| matches!(e, opencode_core::AgentEvent::TurnFinished { .. })));
        } else if valid {
            assert_eq!(stdout, format!("{answer}\n"));
        } else {
            assert!(stdout.is_empty());
        }
        assert!(!stderr_of(&out).contains("unexpected-detail"));
        if valid {
            assert_eq!(env.read_workspace_file("answer.json"), answer);
        } else {
            assert!(!env.workspace.join("answer.json").exists());
            assert!(stderr_of(&out).contains("Invalid structured answer"));
        }
        assert_eq!(server.request_count(), 2);
        for turn in server.recorded_requests() {
            let body = turn.json();
            assert_eq!(body["model"], "qwen3:8b");
            assert_eq!(
                body["response_format"]["json_schema"]["schema"],
                answer_schema()
            );
            assert!(!body["messages"].to_string().contains("schema-only field"));
            assert!(tools(&body).contains(&"read"));
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn structured_output_preflights_malformed_unreadable_and_oversized_schemas() {
    let (env, server, key, _) = local_project(4096, false).await;
    env.write_workspace_file(
        "broken.json",
        r#"{"type":"object","$ref":"https://unused.invalid/secret"}"#,
    );
    env.write_workspace_file(
        "oversize.json",
        &format!("{}{}", answer_schema(), " ".repeat(32768)),
    );
    for file in ["missing", "broken.json", "oversize.json", "."] {
        let out = env
            .command(&["run", "--output-schema", file, "Inspect this."])
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(stdout_of(&out).is_empty());
        assert!(
            stderr_of(&out).contains("--output-schema"),
            "{}",
            stderr_of(&out)
        );
        assert!(!stderr_of(&out).contains("unused.invalid"));
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

fn answer_turn(body: &str, finish: &str) -> String {
    let row = json!({"status":200,"sse_frames":[frame(json!({"index":0,"delta":{"role":"assistant","content":body},"finish_reason":finish})),"data: [DONE]\n\n"]});
    format!("{row}\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_message_spans_output_limited_steps_but_a_structured_turn_cannot_concatenate_roots() {
    for structured in [false, true] {
        let script = answer_turn(
            if structured {
                r#"{"result":3}"#
            } else {
                "First line.\n"
            },
            "length",
        ) + &answer_turn("Second line.", "stop");
        let (env, server, key, _) = local_script(4096, false, "unused", Some(script)).await;
        env.write_workspace_file("schema.json", &answer_schema().to_string());
        let mut args = vec!["run", "--title", "limited", "-o", "answer.txt"];
        if structured {
            args.extend(["--output-schema", "schema.json"]);
        }
        args.push("Explain.");
        let output = env
            .command(&args)
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        if structured {
            assert!(!output.status.success());
            assert!(stdout_of(&output).is_empty());
            assert!(!env.workspace.join("answer.txt").exists());
            assert_eq!(server.request_count(), 1);
        } else {
            assert!(output.status.success(), "{}", stderr_of(&output));
            assert_eq!(
                env.read_workspace_file("answer.txt"),
                "First line.\nSecond line."
            );
            assert_eq!(server.request_count(), 2);
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn structured_output_applies_only_to_an_explicit_turn_even_when_the_session_continues() {
    let script = answer_turn(r#"{"result":1}"#, "stop") + &answer_turn("ordinary", "stop");
    let (env, server, key, _) = local_script(4096, false, "unused", Some(script)).await;
    env.write_workspace_file("shape.json", &answer_schema().to_string());
    for args in [
        vec![
            "run",
            "--output-schema",
            "shape.json",
            "--title",
            "answer",
            "Give the first number.",
        ],
        vec![
            "run",
            "--continue",
            "-o",
            "continued.txt",
            "Now respond normally.",
        ],
    ] {
        let out = env
            .command(&args)
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "{}", stderr_of(&out));
    }
    let records = server.recorded_requests();
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].json()["response_format"]["json_schema"]["schema"],
        answer_schema()
    );
    let next = records[1].json();
    assert!(next.get("response_format").is_none());
    assert!(!next.to_string().contains("schema-only field"));
    assert!(next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["content"] == r#"{"result":1}"#));
    assert_eq!(env.read_workspace_file("continued.txt"), "ordinary");
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_run_events_bind_tools_to_steps_and_keep_the_resumed_session() {
    for denied in [false, true] {
        let (env, server, key, _) = local_project(4096, denied).await;
        let output = env
            .command(&[
                "run",
                "--format=opencode-json",
                "--title",
                "local turn",
                "-o",
                "receipt.txt",
                "Read demo.txt.",
            ])
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if denied { 2 } else { 0 }),
            "{}",
            stderr_of(&output)
        );
        let events: Vec<Value> = stdout_of(&output)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let mut kinds = vec![
            "step_start",
            "tool_use",
            "step_finish",
            "step_start",
            "text",
            "step_finish",
        ];
        if denied {
            kinds.push("error");
        }
        assert_eq!(
            events
                .iter()
                .map(|e| e["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            kinds
        );
        let session = events[0]["sessionID"].as_str().unwrap();
        uuid::Uuid::parse_str(session).unwrap();
        for (index, row) in events.iter().take(6).enumerate() {
            assert_eq!(row["sessionID"], session);
            assert!(row["timestamp"].as_i64().unwrap() > 0);
            assert_eq!(row["part"]["sessionID"], session);
            assert_eq!(
                row["part"]["messageID"],
                events[if index < 3 { 0 } else { 3 }]["part"]["messageID"]
            );
        }
        assert_ne!(
            events[0]["part"]["messageID"],
            events[3]["part"]["messageID"]
        );
        assert_eq!(events[1]["part"]["type"], "tool");
        assert_eq!(events[1]["part"]["id"], "call_1");
        assert_eq!(events[1]["part"]["tool"], "read");
        let state = &events[1]["part"]["state"];
        assert_eq!(state["input"]["path"], "demo.txt");
        assert_eq!(events[2]["part"]["reason"], "tool-calls");
        assert_eq!(events[4]["part"]["text"], "finished local turn");
        assert_eq!(events[5]["part"]["reason"], "stop");
        if denied {
            assert_eq!(state["status"], "error");
            assert!(state["error"].is_string() && state.get("output").is_none());
            assert!(!env.workspace.join("receipt.txt").exists());
        } else {
            assert_eq!(state["status"], "completed");
            assert!(state["output"]
                .as_str()
                .unwrap()
                .contains("read-result-marker"));
            assert_eq!(
                fs::read_to_string(env.workspace.join("receipt.txt")).unwrap(),
                "finished local turn"
            );
        }
        assert_eq!(server.request_count(), 2);
        server.shutdown().await;
    }
    let script = format!(
        "{}{}",
        answer_turn("initial", "stop"),
        answer_turn("second", "stop")
    );
    let (env, server, key, _) = local_script(4096, false, "", Some(script)).await;
    let mut id = String::new();
    for expected in ["initial", "second"] {
        let mut args = vec!["run", "--format", "opencode", "Say it."];
        if id.is_empty() {
            args.extend(["--title", "continued"]);
        } else {
            args.extend(["--session", &id]);
        }
        let output = env
            .command(&args)
            .env_remove("OPENCODE_RS_MODELS")
            .env_remove(&key)
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
        let events: Vec<Value> = stdout_of(&output)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 3);
        if id.is_empty() {
            id = events[0]["sessionID"].as_str().unwrap().to_owned();
        }
        assert!(events.iter().all(|e| e["sessionID"] == id));
        assert_eq!(events[1]["part"]["text"], expected);
    }
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}
