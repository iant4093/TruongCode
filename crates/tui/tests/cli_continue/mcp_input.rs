//! A local MCP child requests unsolicited input; the simulated model
//! recovers and finishes. The run must still report the unanswered request.
use super::*;
use std::io::{BufRead, Write};

const TRACE: &str = "TRUONGCODE_TEST_UNSOLICITED_FORM_TRACE";
const STATE: &str = "FIXTURE_PRIVATE_REQUEST_STATE";
const PROMPT: &str = "FIXTURE_PRIVATE_REQUEST_TEXT";
const UNANSWERED: &str = "No form response was sent";

#[test]
fn stdio_peer() {
    let Some(path) = std::env::var_os(TRACE) else {
        return;
    };
    let mut trace = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let rpc: Value = serde_json::from_str(&line).unwrap();
        let Some(id) = rpc.get("id") else {
            continue;
        };
        let result = match rpc["method"].as_str() {
            Some("server/discover") => {
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
            }
            Some("tools/list") => json!({"resultType":"complete","tools":[
                {"name":"choose","description":"Select a note","inputSchema":{"type":"object","properties":{}}},
                {"name":"blocked","description":"Restricted","inputSchema":{"type":"object","properties":{}}}
            ]}),
            Some("tools/call") => {
                writeln!(trace, "{}", rpc["params"]).unwrap();
                json!({"resultType":"input_required","requestState":STATE,"inputRequests":{
                    "note":{"method":"elicitation/create","params":{
                        "mode":"form","message":format!("{PROMPT}\u{1b}[2J"),
                        "requestedSchema":{"type":"object","properties":{"answer":{"type":"string","default":"FIXTURE_PRIVATE_DEFAULT"}}}
                    }}
                }})
            }
            _ => json!({"resultType":"complete","isError":true}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
        std::io::stdout().flush().unwrap();
    }
    std::process::exit(0);
}

fn setup(policy: &str, mixed: bool) -> (TestEnv, PathBuf) {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let log = env.root.path().join("calls");
    std::fs::write(&log, "").unwrap();
    let global = env.config_home.join("opencode-rs/config.toml");
    let (_, module) = module_path!().split_once("::").unwrap();
    std::fs::write(
        global,
        format!(
            r#"
[permissions.mcp]
calendar_choose="{policy}"
calendar_blocked="deny"

[mcp.servers.calendar]
protocol="2026-07-28"
transport="stdio"
command={}
args=["--exact","{module}::stdio_peer","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers.calendar.env]
{TRACE}={}
"#,
            json!(std::env::current_exe().unwrap()),
            json!(log)
        ),
    )
    .unwrap();
    let mut turns = vec![tool_use_turn("call_1", "calendar_choose", &json!({}))];
    if mixed {
        turns.push(tool_use_turn("call_2", "calendar_blocked", &json!({})))
    }
    turns.push(text_turn("Final text"));
    let script = write_cassette(&env, "mcp-input", &turns);
    (env, script)
}

async fn fixture(policy: &str, mixed: bool) -> (TestEnv, MockCassetteServer) {
    let (env, script) = setup(policy, mixed);
    let provider = MockCassetteServer::start(script).await;
    env.write_models(provider.base_url());
    (env, provider)
}

fn assert_no_answers(env: &TestEnv, provider: &MockCassetteServer, out: &Output, calls: usize) {
    let trace = std::fs::read_to_string(env.root.path().join("calls")).unwrap();
    assert_eq!(trace.lines().count(), calls);
    for line in trace.lines() {
        let params: Value = serde_json::from_str(line).unwrap();
        assert_eq!(params["name"], "choose");
        assert!(
            params["_meta"]["io.modelcontextprotocol/clientCapabilities"]
                .get("elicitation")
                .is_none()
        );
        assert!(params.get("inputResponses").is_none() && params.get("requestState").is_none());
    }
    let requests = provider.recorded_requests();
    let debug =
        std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log")).unwrap_or_default();
    for private in [STATE, PROMPT, "FIXTURE_PRIVATE_DEFAULT", "\u{1b}[2J"] {
        assert!(!stdout_of(out).contains(private) && !stderr_of(out).contains(private));
        assert!(!trace.contains(private) && !debug.contains(private));
        assert!(requests.iter().all(|r| !r.body.contains(private)));
    }
}

#[tokio::test]
async fn unanswered_form_fails_after_the_completed_turn_in_all_output_formats() {
    for flags in [
        &["--yes"][..],
        &["--auto", "--json"],
        &["--yes", "--format=json", "--ephemeral"],
        &["--yes", "--format=opencode"],
        &["--auto", "--format=opencode-json"],
    ] {
        let (env, provider) = fixture("ask", false).await;
        let mut args = [
            &["run", "Choose", "--max-steps", "3", "-o", "answer.txt"][..],
            flags,
        ]
        .concat();
        let existing = flags
            .contains(&"--format=opencode-json")
            .then(|| directory_session(&env).to_string());
        if let Some(id) = &existing {
            args.extend(["--session", id.as_str()]);
        }
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "unanswered MCP input");
        assert!(stderr_of(&out).contains(UNANSWERED), "{out:?}");
        assert_no_answers(&env, &provider, &out, 1);
        assert!(!env.workspace.join("answer.txt").exists());
        assert_eq!(provider.request_count(), 2);
        assert!(provider.recorded_requests()[1]
            .body
            .contains("unsupported additional interaction"));
        let body = stdout_of(&out);
        if flags.iter().any(|flag| flag.contains("opencode")) {
            let rows: Vec<Value> = body
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let sessions = env.repository().list_sessions().unwrap();
            assert_eq!(sessions.len(), 1);
            let id = sessions[0].id;
            if let Some(existing) = existing {
                assert_eq!(existing, id.to_string());
            }
            assert!(rows.iter().all(|r| r["sessionID"] == json!(id)));
            assert_eq!(rows.iter().filter(|r| r["type"] == "error").count(), 1);
            assert_eq!(
                rows.iter().filter(|r| r["type"] == "step_finish").count(),
                2
            );
            assert_eq!(rows[rows.len() - 2]["type"], "step_finish");
            let error = rows.last().unwrap();
            assert_eq!(error["type"], "error");
            assert!(error["error"]["message"]
                .as_str()
                .unwrap()
                .contains(UNANSWERED));
        } else if flags.iter().any(|flag| flag.contains("json")) {
            assert!(matches!(
                parse_events(&body).last(),
                Some(AgentEvent::TurnFinished {
                    reason: TurnStopReason::Completed,
                    ..
                })
            ));
            assert!(!body.contains(UNANSWERED));
        } else {
            assert!(
                body.contains("Final text") && body.contains("input required"),
                "{body:?}"
            );
        }
        if flags.contains(&"--ephemeral") {
            assert!(!env.db_path().exists());
        }
        provider.shutdown().await;
    }
}

#[tokio::test]
async fn denial_precedes_unsupported_input_and_never_calls_a_restricted_tool() {
    for (policy, mixed) in [("deny", false), ("allow", true)] {
        let (env, provider) = fixture(policy, mixed).await;
        let out = env
            .run_cli(
                &[
                    "run",
                    "Choose",
                    "--format=opencode",
                    "--yes",
                    "-o",
                    "answer.txt",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 2, "denied MCP input");
        assert_no_answers(&env, &provider, &out, usize::from(mixed));
        assert_eq!(provider.request_count(), if mixed { 3 } else { 2 });
        assert!(!env.workspace.join("answer.txt").exists());
        let body = stdout_of(&out);
        assert!(!body.contains(UNANSWERED));
        let errors: Vec<Value> = body
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .filter(|row| row["type"] == "error")
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["error"]["type"], "permission");
        provider.shutdown().await;
    }
}

#[tokio::test]
async fn continue_after_denial_does_not_clear_an_unanswered_form() {
    let (env, provider) = fixture("allow", true).await;
    let out = env
        .run_cli(
            &[
                "run",
                "Choose",
                "--format=opencode",
                "--on-denial=continue",
                "--yes",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 2, "the reply cannot answer the pending MCP form");
    assert_no_answers(&env, &provider, &out, 1);
    assert_eq!(provider.request_count(), 3);
    let rows: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows.iter().any(|row| row["part"]["text"] == "Final text"));
    assert_eq!(rows.last().unwrap()["error"]["type"], "permission");
    assert!(!stderr_of(&out).contains("warning: permission denied"));
    provider.shutdown().await;
}

#[tokio::test]
async fn closed_progress_cannot_publish_the_answer_after_an_unanswered_form() {
    let (env, provider) = fixture("allow", false).await;
    let mut child = env
        .command_in(
            &env.workspace,
            &["run", "Choose", "--json", "-o", "answer.txt"],
        )
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_exit(&output, 1, "closed progress with unanswered MCP input");
    assert_no_answers(&env, &provider, &output, 1);
    assert!(stderr_of(&output).contains(UNANSWERED));
    assert!(!env.workspace.join("answer.txt").exists());
    assert_eq!(provider.request_count(), 2);
    provider.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn interruption_after_rejection_preserves_the_signal_status() {
    // Wait for the exact follow-up before signalling our isolated process.
    let (env, script) = setup("allow", false);
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, hold) = tokio::sync::oneshot::channel();
    let provider =
        MockCassetteServer::start_with_gates(script, vec![None, Some((arrived, hold))]).await;
    env.write_models(provider.base_url());
    let child = env
        .command_in(
            &env.workspace,
            &["run", "Choose", "--json", "-o", "answer.txt"],
        )
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), ready)
        .await
        .unwrap()
        .unwrap();
    let pid = child.id().unwrap();
    assert!(pid > 1);
    assert!(std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap()
        .success());
    let out = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    drop(release);
    assert_exit(&out, 143, "interrupted after MCP rejection");
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        })
    ));
    assert!(!stderr_of(&out).contains(UNANSWERED));
    assert_no_answers(&env, &provider, &out, 1);
    assert!(!env.workspace.join("answer.txt").exists());
    provider.shutdown().await;
}

#[tokio::test]
async fn withheld_mcp_tools_stay_private_and_only_a_known_denial_changes_the_exit_status() {
    for (name, expected) in [("calendar_blocked", 2), ("calendar_unknown", 0)] {
        let (env, _) = setup("allow", false);
        let turns = [
            tool_use_turn("call_1", name, &json!({})),
            text_turn("Final text"),
        ];
        let script = write_cassette(&env, "mcp-missing", &turns);
        let provider = MockCassetteServer::start(script).await;
        env.write_models(provider.base_url());
        let out = env
            .run_cli(
                &["run", "Choose", "--format=opencode", "--yes"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, expected, "denied and unknown MCP dispatch");
        assert_no_answers(&env, &provider, &out, 0);
        let requests = provider.recorded_requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let tools = body["tools"].as_array().unwrap();
            assert!(tools.iter().any(|t| t["name"] == "calendar_choose"));
            assert!(!tools.iter().any(|t| t["name"] == "calendar_blocked"));
            assert!(!request.body.contains("Restricted"));
        }
        let body = stdout_of(&out);
        if expected == 2 {
            assert!(!body.contains("Unknown tool: calendar_blocked"));
            assert!(body
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|event| event["error"]["type"] == "permission"));
        } else {
            assert!(body.contains("Unknown tool: calendar_unknown"));
        }
        provider.shutdown().await;
    }
}
