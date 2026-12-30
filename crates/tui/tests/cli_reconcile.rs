//! The in-process runner always publishes the parent step before returning.
//! A provider can nevertheless deliver every part only in its final snapshot.
//! Exercise the real decoder, tool dispatch, storage and CLI output together.
mod support;

use opencode_core::message::MessagePart;
use opencode_core::ProviderKind;
use opencode_storage::repository::SqliteRepository;
use serde_json::{json, Value};
use std::{fs, process::Stdio, time::Duration};
use support::MockCassetteServer;
use tempfile::TempDir;
use tokio::process::Command;

const THOUGHT: &str = "Inspect the project.";
const TEXT: &str = "From the list. ";
const ANSWER: &str = "Two matches.";
const HIDDEN: &str = "opaque-state-do-not-render";
const KEY: &str = "loopback-fixture-key";

fn message(id: &str, text: &str) -> Value {
    json!({"type":"message","id":id,"role":"assistant","content":[{"type":"output_text","text":text}]})
}

fn completed(items: Value, input: u64, output: u64) -> Value {
    json!({"type":"response.completed","response":{"status":"completed","output":items,
        "usage":{"input_tokens":input,"output_tokens":output}}})
}

fn turn(events: Vec<Value>) -> String {
    let frames = events
        .into_iter()
        .map(|e| format!("data: {e}\n\n"))
        .collect::<Vec<_>>();
    json!({"status":200,"sse_frames":frames}).to_string()
}

fn success(overlap: bool) -> Vec<String> {
    let thought = json!({"type":"reasoning","id":"rs_1","encrypted_content":HIDDEN,
        "summary":[{"type":"summary_text","text":THOUGHT}]});
    let text = message("msg_1", TEXT);
    let tool = json!({"type":"function_call","id":"fc_9","call_id":"call_9","name":"glob",
        "arguments":json!({"pattern":"*.ts"}).to_string()});
    let mut frames = Vec::new();
    if overlap {
        // The indexed snapshots repeat what the provider already streamed.
        // Only the suffix and one final tool may reach the caller.
        frames.extend([
            json!({"type":"response.output_item.done","output_index":0,"item":thought}),
            json!({"type":"response.output_text.delta","output_index":1,"item_id":"msg_1","delta":"From the "}),
            json!({"type":"response.output_item.done","output_index":2,"item":tool}),
        ]);
    }
    frames.push(completed(json!([thought, text, tool]), 5, 7));
    vec![
        turn(frames),
        turn(vec![completed(json!([message("msg_2", ANSWER)]), 11, 3)]),
    ]
}

struct Run {
    root: TempDir,
    out: String,
    err: String,
    requests: Vec<Value>,
}

impl Run {
    fn rows(&self) -> Vec<Value> {
        self.out
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn verified_tool(&self) {
        assert_eq!(self.requests.len(), 2);
        let input = self.requests[1]["input"].as_array().unwrap();
        let results = input
            .iter()
            .filter(|r| r["type"] == "function_call_output")
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["call_id"], "call_9");
        let output = results[0]["output"].as_str().unwrap();
        for file in ["a.ts", "b.ts"] {
            assert_eq!(output.matches(file).count(), 1, "{output}");
        }
        assert_eq!(
            fs::read_to_string(self.root.path().join("project/answer.txt")).unwrap(),
            ANSWER
        );
    }
}

async fn run(turns: Vec<String>, args: &[&str], status: i32) -> Run {
    run_with_adapter(ProviderKind::OpenAiCompat, turns, args, status).await
}

async fn run_with_adapter(
    kind: ProviderKind,
    turns: Vec<String>,
    args: &[&str],
    status: i32,
) -> Run {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let project = path.join("project");
    let config = path.join("config/opencode-rs");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&config).unwrap();
    for file in ["a.ts", "b.ts"] {
        fs::write(project.join(file), "example\n").unwrap();
    }
    fs::write(
        config.join("config.toml"),
        "default_model = 'test-model'\n[permissions]\nread = 'allow'\nglob = 'allow'\n",
    )
    .unwrap();
    let cassette = path.join("responses.jsonl");
    fs::write(&cassette, turns.join("\n")).unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let (provider, adapter, suffix, key, endpoint) = match kind {
        ProviderKind::OpenAiCompat => (
            "openai",
            "openai_compat",
            "/v1/responses",
            "OPENAI_API_KEY",
            "/v1/responses",
        ),
        ProviderKind::Anthropic => (
            "anthropic",
            "anthropic",
            "",
            "ANTHROPIC_API_KEY",
            "/v1/messages",
        ),
    };
    let models = path.join("models.toml");
    fs::write(
        &models,
        format!(
            r#"[[providers]]
id = "{provider}"
kind = "{adapter}"
base_url = "{}{suffix}"
api_key_env = "{key}"

[[models]]
id = "test-model"
provider = "{provider}"
context_window = 200000
max_output = 16384
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 1.0
output_cost_per_mtok = 2.0
"#,
            server.base_url()
        ),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
    let ephemeral = args.contains(&"--ephemeral");
    command
        .current_dir(&project)
        .args(["run", "private-prompt-marker", "--yes", "-o", "answer.txt"])
        .args(args)
        .env_clear()
        .env("HOME", path)
        .env("USERPROFILE", path)
        .env("XDG_CONFIG_HOME", path.join("config"))
        .env("XDG_DATA_HOME", path.join("data"))
        .env("XDG_STATE_HOME", path.join("state"))
        .env("APPDATA", path.join("config"))
        .env("LOCALAPPDATA", path.join("data"))
        .env("OPENCODE_RS_MODELS", models)
        .env(key, KEY)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for name in ["PATH", "SYSTEMROOT", "TEMP", "TMP", "TMPDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if !ephemeral {
        command.args(["--title", "Fixture"]);
    }
    let output = tokio::time::timeout(Duration::from_secs(25), command.output())
        .await
        .unwrap()
        .unwrap();
    let out = String::from_utf8(output.stdout).unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(status), "{out}\n{err}");
    assert_eq!(server.request_count(), turns.len());
    assert_eq!(server.remaining_turns(), 0);
    let requests = server
        .recorded_requests()
        .iter()
        .map(|req| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.path, endpoint);
            assert!(req
                .header("content-type")
                .unwrap()
                .starts_with("application/json"));
            req.json()
        })
        .collect();
    server.shutdown().await;
    for hidden in [KEY, HIDDEN, "private-prompt-marker", "provider_replay"] {
        assert!(!out.contains(hidden) && !err.contains(hidden));
    }
    assert_eq!(
        path.join("data/opencode-rs/opencode.db").exists(),
        !ephemeral
    );
    Run {
        root,
        out,
        err,
        requests,
    }
}

fn cached_turn(kind: ProviderKind, input: u32, read: u32, write: u32) -> String {
    if kind == ProviderKind::OpenAiCompat {
        let mut response = completed(json!([message("msg_1", ANSWER)]), input.into(), 20);
        if input == 0 {
            // Some gateways send a cache breakdown without a prompt total.
            response["response"]["usage"]
                .as_object_mut()
                .unwrap()
                .remove("input_tokens");
        }
        response["response"]["usage"]["input_tokens_details"] =
            json!({"cached_tokens":read, "cache_write_tokens":write});
        return turn(vec![response]);
    }
    let events = [
        json!({"type":"message_start","message":{"id":"msg_1","model":"test-model","role":"assistant",
            "usage":{"input_tokens":input,"cache_read_input_tokens":read,"cache_creation_input_tokens":write}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":ANSWER}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}}),
        json!({"type":"message_stop"}),
    ];
    let frames = events.map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()));
    json!({"status":200,"sse_frames":frames}).to_string()
}

#[tokio::test]
async fn compatibility_cache_buckets_reconcile_with_native_receipts_for_the_same_model_label() {
    for (kind, input, read, write, expected_input, expected_read, expected_write, total) in [
        (ProviderKind::Anthropic, 100, 60, 25, 100, 60, 25, 205),
        (ProviderKind::OpenAiCompat, 100, 60, 25, 15, 60, 25, 120),
        (ProviderKind::OpenAiCompat, 100, 60, 40, 0, 60, 40, 120),
        (ProviderKind::OpenAiCompat, 0, 60, 25, 0, 60, 25, 105),
        (ProviderKind::OpenAiCompat, 10, 60, 25, 10, 0, 0, 30),
        (
            ProviderKind::OpenAiCompat,
            u32::MAX,
            u32::MAX,
            1,
            u32::MAX,
            0,
            0,
            u64::from(u32::MAX) + 20,
        ),
    ] {
        let mut frames = vec![cached_turn(kind, input, read, write)];
        if input == u32::MAX {
            // The extreme prompt also crosses the automatic summary trigger.
            // Its auxiliary receipt must not replace the parent step.
            frames.push(turn(vec![completed(
                json!([message("msg_summary", "Summarized fixture")]),
                8,
                4,
            )]));
        }
        let native = run_with_adapter(kind, frames.clone(), &["--json", "--ephemeral"], 0).await;
        let native_rows = native.rows();
        let step = native_rows
            .iter()
            .find(|r| r["type"] == "step_finished")
            .unwrap();
        assert_eq!(step["model_id"], "test-model");
        assert_eq!(step["usage"]["input_tokens"], input);
        assert_eq!(step["usage"]["cache_read_tokens"], read);
        assert_eq!(step["usage"]["cache_write_tokens"], write);
        assert_eq!(step["usage"]["output_tokens"], 20);

        let compat = run_with_adapter(kind, frames, &["--format=opencode"], 0).await;
        let db = SqliteRepository::open_existing(
            compat.root.path().join("data/opencode-rs/opencode.db"),
        )
        .unwrap()
        .unwrap();
        let session = db.list_sessions().unwrap().remove(0);
        let messages = db.load_messages(session.id).unwrap();
        assert!(messages[1].parts.iter().any(|part| matches!(part,
            MessagePart::StepMeta { input_tokens, cache_read_tokens, cache_write_tokens, output_tokens: 20, .. }
              if (*input_tokens, *cache_read_tokens, *cache_write_tokens) == (input, read, write))));
        let rows = compat.rows();
        assert_eq!(
            rows.iter().filter(|r| r["type"] == "step_finish").count(),
            1
        );
        let part = &rows.last().unwrap()["part"];
        assert_eq!(part["sessionID"], json!(session.id));
        assert_eq!(part["cost"], step["cost_usd"]);
        let tokens = &part["tokens"];
        assert_eq!(
            tokens,
            &json!({"input":expected_input,"output":20,"reasoning":0,
            "cache":{"read":expected_read,"write":expected_write}}),
            "{kind:?} {input}/{read}/{write}"
        );
        let downstream: u64 = [
            &tokens["input"],
            &tokens["output"],
            &tokens["reasoning"],
            &tokens["cache"]["read"],
            &tokens["cache"]["write"],
        ]
        .into_iter()
        .map(|n| n.as_u64().unwrap())
        .sum();
        assert_eq!(downstream, total);
    }
}

#[tokio::test]
async fn terminal_only_responses_reach_both_human_formats_once_without_hidden_reasoning() {
    for (format, overlap) in [
        ("--format=default", false),
        ("--format=text", false),
        ("--format=default", true),
        ("--format=text", true),
    ] {
        let run = run(success(overlap), &[format, "--ephemeral"], 0).await;
        run.verified_tool();
        let summary = "| completed | 2 steps | 16 in / 10 out tokens | $0.000036";
        let answer = format!("{TEXT}{ANSWER}\n");
        assert!(!run.out.contains(THOUGHT) && !run.err.contains(THOUGHT));
        assert_eq!(run.err.matches("tool glob ok").count(), 1);
        if format == "--format=text" {
            assert_eq!(run.out, answer);
            assert_eq!(run.err.matches(summary).count(), 1);
            assert_eq!(run.err.matches("tool glob started").count(), 1);
        } else {
            assert!(run.out.starts_with(&answer));
            assert_eq!(run.out.matches(TEXT).count(), 1);
            assert_eq!(run.out.matches(ANSWER).count(), 1);
            assert_eq!(run.out.matches(summary).count(), 1);
        }
    }
}

#[tokio::test]
async fn terminal_snapshots_and_partial_updates_share_one_parent_step_per_response() {
    for overlap in [false, true] {
        let run = run(success(overlap), &["--format=opencode", "--thinking"], 0).await;
        run.verified_tool();
        let rows = run.rows();
        let kinds = rows
            .iter()
            .map(|r| r["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "step_start",
                "reasoning",
                "text",
                "tool_use",
                "step_finish",
                "step_start",
                "text",
                "step_finish"
            ]
        );
        assert_eq!(rows[1]["part"]["text"], THOUGHT);
        assert_eq!(rows[2]["part"]["text"], TEXT);
        assert_eq!(rows[3]["part"]["id"], "call_9");
        assert_eq!(rows[3]["part"]["tool"], "glob");
        assert_eq!(rows[3]["part"]["state"]["status"], "completed");
        assert_eq!(rows[3]["part"]["state"]["input"], json!({"pattern":"*.ts"}));
        assert_eq!(rows[4]["part"]["reason"], "tool-calls");
        assert_eq!(rows[6]["part"]["text"], ANSWER);
        assert_eq!(rows[7]["part"]["reason"], "stop");
        for (index, input, output, cost) in [(4, 5, 7, 0.000019), (7, 11, 3, 0.000017)] {
            let part = &rows[index]["part"];
            assert_eq!(part["tokens"]["input"], input);
            assert_eq!(part["tokens"]["output"], output);
            assert!((part["cost"].as_f64().unwrap() - cost).abs() < 1e-12);
        }
        let db =
            SqliteRepository::open_existing(run.root.path().join("data/opencode-rs/opencode.db"))
                .unwrap()
                .unwrap();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        let id = sessions[0].id;
        let saved = db.load_messages(id).unwrap();
        assert_eq!(saved.len(), 4);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["sessionID"], json!(id));
            assert_eq!(
                row["part"]["messageID"],
                json!(saved[if i < 5 { 1 } else { 3 }].id)
            );
        }
        let calls = saved[1]
            .parts
            .iter()
            .filter(|p| matches!(p,MessagePart::ToolCall{call_id,..} if call_id=="call_9"))
            .count();
        assert_eq!(calls, 1);
        assert!(
            matches!(saved[2].parts.as_slice(),[MessagePart::ToolResult{call_id,is_error:false,..}] if call_id=="call_9")
        );
    }
}

#[tokio::test]
async fn terminal_reasoning_stays_hidden_without_opt_in_in_an_ephemeral_opencode_run() {
    let run = run(success(false), &["--format=opencode", "--ephemeral"], 0).await;
    run.verified_tool();
    assert!(!run.out.contains(THOUGHT) && !run.err.contains(THOUGHT));
    let rows = run.rows();
    let kinds = rows
        .iter()
        .map(|row| row["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "step_start",
            "text",
            "tool_use",
            "step_finish",
            "step_start",
            "text",
            "step_finish"
        ]
    );
    assert_eq!(rows[1]["part"]["text"], TEXT);
    assert_eq!(rows[5]["part"]["text"], ANSWER);
    assert_eq!(rows[2]["part"]["id"], "call_9");
    assert_eq!(rows[2]["part"]["state"]["status"], "completed");
    for file in ["a.ts", "b.ts"] {
        assert_eq!(
            rows[2]["part"]["state"]["output"]
                .as_str()
                .unwrap()
                .matches(file)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn native_json_emits_each_reconciled_delta_and_usage_receipt_once() {
    let run = run(success(true), &["--json", "--ephemeral"], 0).await;
    run.verified_tool();
    let rows = run.rows();
    let by_kind = |kind: &str| {
        rows.iter()
            .filter(|r| r["type"] == kind)
            .collect::<Vec<_>>()
    };
    let text = by_kind("text_delta")
        .iter()
        .map(|r| r["delta"].as_str().unwrap())
        .collect::<String>();
    assert_eq!(text, format!("{TEXT}{ANSWER}"));
    let starts = by_kind("tool_call_started");
    let ends = by_kind("tool_call_completed");
    assert_eq!((starts.len(), ends.len()), (1, 1));
    assert_eq!(starts[0]["call_id"], "call_9");
    assert_eq!(ends[0]["call_id"], "call_9");
    assert_eq!(ends[0]["is_error"], false);
    let steps = by_kind("step_finished");
    assert_eq!(steps.len(), 2);
    assert!(steps[0]["message_id"].is_string());
    assert_ne!(steps[0]["message_id"], steps[1]["message_id"]);
    for row in [starts[0], ends[0]] {
        assert_eq!(row["message_id"], steps[0]["message_id"]);
        assert_eq!(row["session_id"], steps[0]["session_id"]);
    }
    assert_eq!(steps[1]["session_id"], steps[0]["session_id"]);
    for (i, input, output) in [(0, 5, 7), (1, 11, 3)] {
        assert_eq!(steps[i]["step"], i + 1);
        assert_eq!(steps[i]["usage"]["input_tokens"], input);
        assert_eq!(steps[i]["usage"]["output_tokens"], output);
    }
    assert_eq!(by_kind("turn_finished").len(), 1);
    assert_eq!(rows.last().unwrap()["reason"], "completed");
}

#[tokio::test]
async fn conflicting_or_duplicate_snapshots_never_dispatch_or_publish_a_success() {
    let call = |id: &str| {
        json!({"type":"function_call","id":id,"call_id":"same_call","name":"write",
        "arguments":json!({"path":"unexpected.txt","content":"never-written"}).to_string()})
    };
    let cases = [
        vec![completed(json!([call("fc_1"), call("fc_2")]), 5, 7)],
        vec![
            json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"delta":"Visible prefix"}),
            completed(
                json!([
                    message("msg_1", "conflicting hidden replacement"),
                    call("fc_1")
                ]),
                5,
                7,
            ),
        ],
        vec![completed(
            json!([call("fc_1"),{"type":"function_call","id":"fc_2","call_id":"different_call","name":"write"}]),
            5,
            7,
        )],
    ];
    for (index, events) in cases.into_iter().enumerate() {
        let run = run(vec![turn(events)], &["--format=opencode", "--ephemeral"], 1).await;
        let rows = run.rows();
        assert_eq!(rows.iter().filter(|row| row["type"] == "error").count(), 1);
        assert_eq!(rows.last().unwrap()["type"], "error");
        let partial = rows
            .iter()
            .filter(|row| row["type"] == "text")
            .map(|row| row["part"]["text"].as_str().unwrap())
            .collect::<String>();
        assert_eq!(partial, if index == 1 { "Visible prefix" } else { "" });
        assert!(!rows
            .iter()
            .any(|row| row["type"] == "tool_use" || row["type"] == "step_finish"));
        assert!(!run.root.path().join("project/answer.txt").exists());
        assert!(!run.root.path().join("project/unexpected.txt").exists());
        for hidden in ["never-written", "conflicting hidden replacement"] {
            assert!(!run.out.contains(hidden) && !run.err.contains(hidden));
        }
    }
}
