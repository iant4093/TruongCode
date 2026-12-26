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
        frame(json!({"index":0,"delta":{"role":"assistant","content":"finished local turn"},"finish_reason":"stop"})),
        "data: [DONE]\n\n"
    ]});
    fs::write(&cassette, format!("{first}\n{next}\n")).unwrap();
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
