//! T93 — CLI continuation and custom-primary-agent integration tests.
//!
//! Every test drives the real `opencode-rs` binary against private temp
//! workspace/config/data/state roots, a custom model catalog pointing at a
//! loopback `MockCassetteServer` (no network, no real API keys) and a real
//! SQLite database. Coverage:
//!
//! * `run --continue` / `-c` picks the most recently updated top-level session
//!   of the current workspace, sends the prior user/assistant/tool history,
//!   persists the new turn, keeps the existing title (no titling request) and
//!   advances `updated_at`;
//! * `run --session <uuid>` targets a specific session, refuses unknown ids and
//!   cross-workspace sessions cleanly, and `--continue` with no sessions is a
//!   clean error;
//! * `--model` / `--mode` overrides apply and persist on the continued session;
//!   omitting them preserves the recorded model/mode;
//! * `--agent <name>` selects a custom primary agent (prompt, tool allowlist,
//!   permission map, model override precedence), persists the `session_agents`
//!   sidecar, is reused by later `--continue`s and cleared by `--agent build`;
//!   unknown/subagent-only/blank names fail before creating a session;
//! * `--json` stays pure NDJSON for continued runs (the continued session is
//!   re-announced as the first `session_created` event; every event carries
//!   the continued id) and a provider failure exits `1` with a clean error.
//! * T100: `run --json` on a workspace PNG asks the scripted model to call
//!   `read`, then checks the live `tool_call_completed` image, the persisted
//!   `ToolResult.images`, and the image block in the next Anthropic request.

mod support;

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as TokioCommand;
use uuid::Uuid;

use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::normalize_path;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use opencode_tui::runtime::canonicalize_workspace;

use support::MockCassetteServer;

const TEST_MODEL: &str = "test-model";
const CHEAP_MODEL: &str = "test-cheap";
const TEST_API_KEY: &str = "cli-continue-test-key";
const ORIGINAL_GREETING: &str = "hello e2e\nsecond line\n";
const EDITED_GREETING: &str = "hello edited e2e\nsecond line\n";
const FIRST_PROMPT: &str =
    "Read greeting.txt, update its greeting line, run the bash check, then confirm.";
const FIRST_FINAL_TEXT: &str =
    "All done: greeting.txt was read, edited, and the bash check printed e2e-bash-ok.";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve the opencode-rs repository root")
}

/// First four turns of the shared Phase 1 cassette: read -> edit -> bash -> final answer.
fn phase1_tool_turn_lines() -> Vec<String> {
    let source =
        std::fs::read_to_string(repo_root().join("tests/cassettes/e2e/phase1_headless_gate.jsonl"))
            .expect("read the phase1 cassette");
    let lines: Vec<String> = source
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(4)
        .map(str::to_owned)
        .collect();
    assert_eq!(
        lines.len(),
        4,
        "the phase1 cassette must hold four first-turn lines"
    );
    lines
}

/// One Anthropic Messages SSE turn that answers with plain text.
fn text_turn(text: &str) -> String {
    let frames = vec![
        format!(
            "event: message_start\ndata: {}\n\n",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_continue",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 24, "output_tokens": 1}
                }
            })
        ),
        format!(
            "event: content_block_start\ndata: {}\n\n",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        ),
        format!(
            "event: content_block_delta\ndata: {}\n\n",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})
        ),
        format!(
            "event: content_block_stop\ndata: {}\n\n",
            json!({"type": "content_block_stop", "index": 0})
        ),
        format!(
            "event: message_delta\ndata: {}\n\n",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 7}
            })
        ),
        format!(
            "event: message_stop\ndata: {}\n\n",
            json!({"type": "message_stop"})
        ),
    ];
    serde_json::to_string(&json!({"status": 200, "headers": {}, "sse_frames": frames}))
        .expect("serialize cassette turn")
}

/// One Anthropic Messages SSE turn that calls a tool with `input`.
fn tool_use_turn(call_id: &str, tool_name: &str, input: &Value) -> String {
    let frames = vec![
        format!(
            "event: message_start\ndata: {}\n\n",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_read_image",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 24, "output_tokens": 1}
                }
            })
        ),
        format!(
            "event: content_block_start\ndata: {}\n\n",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "tool_use", "id": call_id, "name": tool_name, "input": {}}
            })
        ),
        format!(
            "event: content_block_delta\ndata: {}\n\n",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": input.to_string()}
            })
        ),
        format!(
            "event: content_block_stop\ndata: {}\n\n",
            json!({"type": "content_block_stop", "index": 0})
        ),
        format!(
            "event: message_delta\ndata: {}\n\n",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 12}
            })
        ),
        format!(
            "event: message_stop\ndata: {}\n\n",
            json!({"type": "message_stop"})
        ),
    ];
    serde_json::to_string(&json!({"status": 200, "headers": {}, "sse_frames": frames}))
        .expect("serialize tool-use cassette turn")
}

fn write_cassette(env: &TestEnv, name: &str, lines: &[String]) -> PathBuf {
    let path = env.root.path().join(format!("{name}.jsonl"));
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write cassette");
    path
}

fn one_text_cassette(env: &TestEnv, name: &str, text: &str) -> PathBuf {
    write_cassette(env, name, &[text_turn(text)])
}

// ---------------------------------------------------------------------------
// Temp roots + child-process helpers
// ---------------------------------------------------------------------------

struct TestEnv {
    root: TempDir,
    workspace: PathBuf,
    other_workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
    models_path: PathBuf,
    config_path: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        let other_workspace = root.path().join("other-workspace");
        for dir in [&workspace, &other_workspace] {
            std::fs::create_dir_all(dir).expect("create workspace dir");
        }
        let workspace = canonicalize_workspace(&workspace).expect("canonicalize workspace");
        let other_workspace =
            canonicalize_workspace(&other_workspace).expect("canonicalize other workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_home = root.path().join("state-home");
        let home = root.path().join("home");
        for dir in [&config_home, &data_home, &state_home, &home] {
            std::fs::create_dir_all(dir).expect("create temp root subdirectory");
        }
        let models_path = root.path().join("models.toml");
        let config_path = workspace.join("opencode.toml");
        Self {
            root,
            workspace,
            other_workspace,
            config_home,
            data_home,
            state_home,
            home,
            models_path,
            config_path,
        }
    }

    fn write_models(&self, base_url: &str) {
        let base = base_url.trim_end_matches('/');
        let catalog = format!(
            "[[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"{base}\"\n\
             api_key_env = \"ANTHROPIC_API_KEY\"\n\n\
             [[providers]]\n\
             id = \"openai\"\n\
             kind = \"openai_compat\"\n\
             base_url = \"{base}/v1\"\n\
             api_key_env = \"OPENAI_API_KEY\"\n\n\
             [[models]]\n\
             id = \"{TEST_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 2.0\n\n\
             [[models]]\n\
             id = \"{CHEAP_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 100000\n\
             max_output = 8192\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 0.5\n\
             output_cost_per_mtok = 1.0\n"
        );
        std::fs::write(&self.models_path, catalog).expect("write custom models.toml");
    }

    fn write_project_config(&self, edit_effect: &str) {
        let content = format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.build]\n\
             model = \"{TEST_MODEL}\"\n\n\
             [agents.plan]\n\
             model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n"
        );
        std::fs::write(&self.config_path, content).expect("write project opencode.toml");
        let global_dir = self.config_home.join("opencode-rs");
        std::fs::create_dir_all(&global_dir).expect("create global config dir");
        let global = format!(
            "[permissions]\nread = \"allow\"\nedit = \"{edit_effect}\"\nbash = \"allow\"\n"
        );
        std::fs::write(global_dir.join("config.toml"), global).expect("write global config.toml");
    }

    fn write_workspace_file(&self, relative: &str, content: &str) {
        let path = self.workspace.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create workspace file parent");
        }
        std::fs::write(path, content).expect("write workspace file");
    }

    fn read_workspace_file(&self, relative: &str) -> String {
        std::fs::read_to_string(self.workspace.join(relative)).expect("read workspace file")
    }

    fn write_project_agent(&self, name: &str, content: &str) {
        let dir = self.workspace.join(".opencode").join("agents");
        std::fs::create_dir_all(&dir).expect("create project agents dir");
        std::fs::write(dir.join(format!("{name}.md")), content).expect("write project agent");
    }

    fn write_global_agent(&self, name: &str, content: &str) {
        let dir = self.config_home.join("opencode-rs").join("agents");
        std::fs::create_dir_all(&dir).expect("create global agents dir");
        std::fs::write(dir.join(format!("{name}.md")), content).expect("write global agent");
    }

    fn db_path(&self) -> PathBuf {
        self.data_home.join("opencode-rs").join("opencode.db")
    }

    fn repository(&self) -> SqliteRepository {
        SqliteRepository::open(self.db_path()).expect("open temp SQLite repository")
    }

    fn command_in(&self, cwd: &Path, args: &[&str]) -> TokioCommand {
        let mut command = TokioCommand::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(args)
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_DATA_HOME", &self.data_home)
            .env("XDG_STATE_HOME", &self.state_home)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", &self.config_home)
            .env("LOCALAPPDATA", &self.data_home)
            .env("OPENCODE_RS_MODELS", &self.models_path)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run_cli(
        &self,
        args: &[&str],
        api_key: Option<&str>,
        stdin_data: Option<&str>,
    ) -> Output {
        self.run_cli_in(&self.workspace, args, api_key, stdin_data)
            .await
    }

    async fn run_cli_in(
        &self,
        cwd: &Path,
        args: &[&str],
        api_key: Option<&str>,
        stdin_data: Option<&str>,
    ) -> Output {
        let mut command = self.command_in(cwd, args);
        if let Some(key) = api_key {
            command.env("ANTHROPIC_API_KEY", key);
        }
        run_child(command, &args.join(" "), stdin_data).await
    }
}

async fn run_child(mut command: TokioCommand, label: &str, stdin_data: Option<&str>) -> Output {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("spawn opencode-rs for `{label}`: {error}"));
    if let Some(data) = stdin_data {
        let mut stdin = child.stdin.take().expect("child stdin pipe");
        match stdin.write_all(data.as_bytes()).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(error) => panic!("write stdin for `{label}`: {error}"),
        }
        let _ = stdin.shutdown().await;
    }
    match tokio::time::timeout(Duration::from_secs(30), child.wait()).await {
        Ok(status) => {
            let status =
                status.unwrap_or_else(|error| panic!("wait for opencode-rs `{label}`: {error}"));
            let stdout = read_stream(child.stdout.take(), Duration::from_secs(5)).await;
            let stderr = read_stream(child.stderr.take(), Duration::from_secs(5)).await;
            Output {
                status,
                stdout,
                stderr,
            }
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let stdout = read_stream(child.stdout.take(), Duration::from_secs(2)).await;
            let stderr = read_stream(child.stderr.take(), Duration::from_secs(2)).await;
            panic!(
                "opencode-rs `{label}` did not finish within 30s\npartial stdout:\n{}\npartial stderr:\n{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
        }
    }
}

async fn read_stream<R: tokio::io::AsyncRead + Unpin>(
    stream: Option<R>,
    timeout: Duration,
) -> Vec<u8> {
    let Some(mut stream) = stream else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(timeout, stream.read_to_end(&mut bytes)).await;
    bytes
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_exit(output: &Output, expected: i32, context: &str) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{context}: expected exit code {expected}, got {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout_of(output),
        stderr_of(output)
    );
}

fn parse_events(stdout: &str) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    for (index, line) in stdout.lines().enumerate() {
        assert!(
            !line.trim().is_empty(),
            "--json stdout must not contain blank lines (line {})",
            index + 1
        );
        let event: AgentEvent = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!(
                "--json stdout line {} is not a valid AgentEvent: {error}\nline: {line}",
                index + 1
            )
        });
        events.push(event);
    }
    assert!(!events.is_empty(), "expected at least one AgentEvent");
    events
}

fn first_session_id(events: &[AgentEvent]) -> Uuid {
    match events.first() {
        Some(AgentEvent::SessionCreated { session_id, .. }) => *session_id,
        other => panic!("the first --json event must be SessionCreated, got {other:?}"),
    }
}

fn event_session_id(event: &AgentEvent) -> Option<Uuid> {
    match event {
        AgentEvent::SessionCreated { session_id, .. }
        | AgentEvent::SessionUpdated { session_id, .. }
        | AgentEvent::TextDelta { session_id, .. }
        | AgentEvent::ReasoningDelta { session_id, .. }
        | AgentEvent::ToolCallStarted { session_id, .. }
        | AgentEvent::ToolCallProgress { session_id, .. }
        | AgentEvent::ToolCallCompleted { session_id, .. }
        | AgentEvent::DiagnosticsUpdated { session_id, .. }
        | AgentEvent::ContextCompacted { session_id, .. }
        | AgentEvent::TodoListUpdated { session_id, .. }
        | AgentEvent::SteerInjected { session_id, .. }
        | AgentEvent::StepFinished { session_id, .. }
        | AgentEvent::TurnFinished { session_id, .. } => Some(*session_id),
        AgentEvent::PermissionRequested { request } => Some(request.session_id),
        AgentEvent::PermissionResolved { .. } => None,
        AgentEvent::Error { session_id, .. } => *session_id,
    }
}

fn message_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn system_text(body: &Value) -> String {
    match &body["system"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn sorted_tool_names(body: &Value) -> Vec<String> {
    let mut names: Vec<String> = body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .expect("tool definition name")
                .to_owned()
        })
        .collect();
    names.sort();
    names
}

fn session_record(env: &TestEnv, id: Uuid) -> SessionRecord {
    env.repository()
        .get_session(id)
        .expect("read session")
        .expect("session row exists")
}

/// Give a session a non-empty title so no detached title-generation request
/// can race the assertion on the next run's provider request count.
fn set_title(env: &TestEnv, id: Uuid, title: &str) {
    env.repository()
        .update_session_title(id, title)
        .expect("set session title");
}

// ---------------------------------------------------------------------------
// 1. `run --continue`: real history, persisted turn, title kept, --json pure
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_reuses_latest_workspace_session_with_history_and_keeps_title() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);

    // --- Turn 1: the shared read -> edit -> bash -> final-answer cassette ----
    let server1 =
        MockCassetteServer::start(write_cassette(&env, "turn1", &phase1_tool_turn_lines())).await;
    env.write_models(server1.base_url());
    let first = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "first run");
    let first_events = parse_events(&stdout_of(&first));
    let session_id = first_session_id(&first_events);
    let repository = env.repository();
    let record = repository
        .get_session(session_id)
        .expect("get session")
        .expect("session row");
    let updated_before = record.updated_at;
    assert_eq!(
        repository
            .load_messages(session_id)
            .expect("messages")
            .len(),
        8,
        "turn 1 persists user, three tool rounds and the final answer"
    );
    // A fresh CLI session starts untitled and the detached title task may store
    // its first-prompt fallback before exit; either way we now set a known title
    // so continuation can prove it is not regenerated.
    assert!(
        record.title.is_empty() || record.title.starts_with("Read greeting.txt"),
        "unexpected fresh-session title: {:?}",
        record.title
    );
    let titled = repository
        .update_session_title(session_id, "Phase 1 original title")
        .expect("set title");
    let updated_before = updated_before.max(titled.updated_at);
    drop(repository);
    server1.shutdown().await;

    // --- Turn 2: `run --continue` on a fresh loopback server ----------------
    // (A fresh server keeps any detached title request from turn 1 away from
    // this cassette line.)
    let server2 =
        MockCassetteServer::start(one_text_cassette(&env, "turn2", "The code word is AMBER."))
            .await;
    env.write_models(server2.base_url());
    let second = env
        .run_cli(
            &[
                "run",
                "What is the code word?",
                "--continue",
                "--yes",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&second, 0, "run --continue");
    let stdout = stdout_of(&second);
    assert!(stdout.ends_with('\n'), "--json output ends with a newline");
    let events = parse_events(&stdout);

    // The continued session is re-announced as the first NDJSON event.
    match &events[0] {
        AgentEvent::SessionCreated {
            session_id: id,
            parent_id,
            title,
            workspace_path,
            mode,
            model_id,
            ..
        } => {
            assert_eq!(*id, session_id, "the continued session id is revealed");
            assert!(parent_id.is_none());
            assert_eq!(title, "Phase 1 original title");
            assert_eq!(workspace_path, &normalize_path(&env.workspace));
            assert_eq!(*mode, AgentMode::Build);
            assert_eq!(model_id, TEST_MODEL);
        }
        other => panic!("first --json event must be SessionCreated, got {other:?}"),
    }
    for event in &events {
        if let Some(id) = event_session_id(event) {
            assert_eq!(
                id, session_id,
                "every continued event carries the resumed id: {event:?}"
            );
        }
    }
    let finished: Vec<(u32, TurnStopReason)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(finished, vec![(1, TurnStopReason::Completed)]);
    assert!(
        matches!(events.last(), Some(AgentEvent::TurnFinished { .. })),
        "TurnFinished stays the last --json event: {events:?}"
    );

    // Human first line: `Continuing session <id> ...` on stderr, no logs/panics.
    let stderr = stderr_of(&second);
    assert!(
        stderr.contains(&format!("Continuing session {session_id}")),
        "stderr should announce the resumed session: {stderr}"
    );
    assert!(
        stderr.contains("agent build"),
        "stderr names the agent: {stderr}"
    );
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");

    // Provider wire: exactly one request for the continuation turn, carrying
    // the complete prior history plus the new user prompt.
    let requests = server2.recorded_requests();
    assert_eq!(
        server2.request_count(),
        1,
        "exactly one provider request reached the server"
    );
    assert_eq!(
        requests.len(),
        1,
        "a titled session must not trigger a title-generation request: {requests:#?}"
    );
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/v1/messages");
    assert_eq!(requests[0].header("x-api-key"), Some(TEST_API_KEY));
    let body = requests[0].json();
    assert_eq!(body["model"], TEST_MODEL);
    let messages = body["messages"].as_array().expect("messages array");
    let history_json = serde_json::to_string(messages).expect("serialize messages");
    assert!(
        history_json.contains(FIRST_PROMPT),
        "prior user prompt must be replayed: {history_json}"
    );
    assert!(
        history_json.contains("toolu_e2e_read"),
        "prior tool calls must be replayed: {history_json}"
    );
    assert!(
        history_json.contains("toolu_e2e_edit") && history_json.contains("toolu_e2e_bash"),
        "all prior tool calls must be replayed: {history_json}"
    );
    assert!(
        history_json.contains(FIRST_FINAL_TEXT),
        "prior assistant answer must be replayed: {history_json}"
    );
    assert!(
        history_json.contains("What is the code word?"),
        "the new prompt must be appended: {history_json}"
    );
    assert!(
        messages.len() >= 8,
        "the continuation request carries the full stored transcript: {} messages",
        messages.len()
    );
    let last = messages.last().expect("last message");
    assert_eq!(last["role"], "user");
    assert!(last.to_string().contains("What is the code word?"));

    // Persisted state: one session, same title/model/mode, new messages, newer
    // updated_at, no new snapshot (the continuation did not mutate a file).
    let repository = env.repository();
    let sessions = repository.list_sessions().expect("list sessions");
    assert_eq!(
        sessions.len(),
        1,
        "continuation must not create another session"
    );
    let record = session_record(&env, session_id);
    assert_eq!(record.title, "Phase 1 original title");
    assert_eq!(record.model_id, TEST_MODEL);
    assert_eq!(record.mode, AgentMode::Build);
    assert!(
        record.updated_at > updated_before,
        "updated_at must advance ({} > {})",
        record.updated_at,
        updated_before
    );
    let messages = repository.load_messages(session_id).expect("messages");
    assert_eq!(
        messages.len(),
        10,
        "8 seed messages + user prompt + assistant answer"
    );
    assert_eq!(messages[8].role, Role::User);
    assert_eq!(message_text(&messages[8]), "What is the code word?");
    assert_eq!(messages[9].role, Role::Assistant);
    assert_eq!(message_text(&messages[9]), "The code word is AMBER.");
    assert_eq!(
        repository
            .list_snapshots(session_id)
            .expect("snapshots")
            .len(),
        1,
        "a read-only continuation adds no snapshot"
    );
    assert_eq!(env.read_workspace_file("greeting.txt"), EDITED_GREETING);
    server2.shutdown().await;
}

// ---------------------------------------------------------------------------
// 2. Selection: `--continue` picks the newest updated; `--session` is specific
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_picks_most_recently_updated_and_session_targets_specific() {
    let env = TestEnv::new();
    env.write_project_config("allow");

    // Session A.
    let server_a = MockCassetteServer::start(one_text_cassette(&env, "a", "A reply")).await;
    env.write_models(server_a.base_url());
    let run_a = env
        .run_cli(
            &["run", "first prompt A", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&run_a, 0, "session A");
    let id_a = first_session_id(&parse_events(&stdout_of(&run_a)));
    set_title(&env, id_a, "Session A");
    server_a.shutdown().await;
    tokio::time::sleep(Duration::from_millis(5)).await;

    // Session B is created later, so it is the most recently updated.
    let server_b = MockCassetteServer::start(one_text_cassette(&env, "b", "B reply")).await;
    env.write_models(server_b.base_url());
    let run_b = env
        .run_cli(
            &["run", "first prompt B", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&run_b, 0, "session B");
    let id_b = first_session_id(&parse_events(&stdout_of(&run_b)));
    set_title(&env, id_b, "Session B");
    assert_ne!(id_a, id_b);
    assert!(
        session_record(&env, id_b).updated_at > session_record(&env, id_a).updated_at,
        "B must be newer than A"
    );
    server_b.shutdown().await;
    tokio::time::sleep(Duration::from_millis(5)).await;

    // `--continue` picks B and replays only B's history.
    let server_c = MockCassetteServer::start(one_text_cassette(&env, "c", "B continued")).await;
    env.write_models(server_c.base_url());
    let run_c = env
        .run_cli(
            &["run", "follow up B", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&run_c, 0, "--continue picks B");
    let events_c = parse_events(&stdout_of(&run_c));
    assert_eq!(
        first_session_id(&events_c),
        id_b,
        "--continue picks the latest-updated session B"
    );
    let requests_c = server_c.recorded_requests();
    assert_eq!(
        requests_c.len(),
        1,
        "only the continuation turn is requested"
    );
    let body_c = requests_c[0].json();
    let text_c = body_c["messages"].to_string();
    assert!(
        text_c.contains("first prompt B"),
        "B history is replayed: {text_c}"
    );
    assert!(
        text_c.contains("B reply"),
        "B assistant answer is replayed: {text_c}"
    );
    assert!(text_c.contains("follow up B"));
    assert!(
        !text_c.contains("first prompt A"),
        "A history must not leak into B: {text_c}"
    );
    server_c.shutdown().await;
    tokio::time::sleep(Duration::from_millis(5)).await;

    // `--session A` targets A explicitly even though B is newer.
    let server_d = MockCassetteServer::start(one_text_cassette(&env, "d", "A continued")).await;
    env.write_models(server_d.base_url());
    let run_d = env
        .run_cli(
            &[
                "run",
                "follow up A",
                "--session",
                &id_a.to_string(),
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&run_d, 0, "--session targets A");
    let events_d = parse_events(&stdout_of(&run_d));
    assert_eq!(
        first_session_id(&events_d),
        id_a,
        "--session targets the requested session A"
    );
    let requests_d = server_d.recorded_requests();
    assert_eq!(requests_d.len(), 1);
    let text_d = requests_d[0].json()["messages"].to_string();
    assert!(
        text_d.contains("first prompt A"),
        "A history is replayed: {text_d}"
    );
    assert!(text_d.contains("A reply"));
    assert!(text_d.contains("follow up A"));
    assert!(
        !text_d.contains("first prompt B"),
        "B history must not leak into A: {text_d}"
    );
    server_d.shutdown().await;
    tokio::time::sleep(Duration::from_millis(5)).await;

    // Continuing A advanced A's updated_at, so `--continue` now picks A again.
    assert!(
        session_record(&env, id_a).updated_at > session_record(&env, id_b).updated_at,
        "continuing A must make it the most recently updated session"
    );
    let server_e = MockCassetteServer::start(one_text_cassette(&env, "e", "A latest")).await;
    env.write_models(server_e.base_url());
    let run_e = env
        .run_cli(
            &["run", "latest follow up", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&run_e, 0, "--continue picks A after its touch");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&run_e))),
        id_a,
        "the just-continued session is now the most recently updated"
    );
    server_e.shutdown().await;

    // Each session keeps its own isolated transcript.
    let repository = env.repository();
    let a_messages = repository.load_messages(id_a).expect("A messages");
    let b_messages = repository.load_messages(id_b).expect("B messages");
    assert_eq!(
        a_messages.len(),
        6,
        "A: initial turn + --session turn + --continue turn"
    );
    assert_eq!(b_messages.len(), 4, "B: initial turn + --continue turn");
    assert_eq!(message_text(a_messages.last().expect("A last")), "A latest");
    assert_eq!(
        message_text(b_messages.last().expect("B last")),
        "B continued"
    );
    for message in &a_messages {
        assert!(
            !message_text(message).contains("first prompt B"),
            "A must stay isolated from B"
        );
    }
    for message in &b_messages {
        assert!(
            !message_text(message).contains("first prompt A"),
            "B must stay isolated from A"
        );
    }
}

// ---------------------------------------------------------------------------
// 3. Model and mode: preserved unless explicitly overridden (and persisted)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_preserves_model_and_mode_and_persists_explicit_overrides() {
    let env = TestEnv::new();
    env.write_project_config("allow");

    // Turn 1: default build mode on test-model.
    let s1 = MockCassetteServer::start(one_text_cassette(&env, "m1", "one")).await;
    env.write_models(s1.base_url());
    let out = env
        .run_cli(&["run", "turn one", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&out, 0, "turn one");
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    set_title(&env, id, "Model and mode session");
    s1.shutdown().await;

    // Turn 2: explicit --model test-cheap reaches the provider and persists.
    let s2 = MockCassetteServer::start(one_text_cassette(&env, "m2", "two")).await;
    env.write_models(s2.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "turn two",
                "--continue",
                "--model",
                CHEAP_MODEL,
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "turn two --model");
    let requests = s2.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].json()["model"], CHEAP_MODEL);
    assert_eq!(
        session_record(&env, id).model_id,
        CHEAP_MODEL,
        "--model override persists on the session"
    );
    assert_eq!(session_record(&env, id).mode, AgentMode::Build);
    s2.shutdown().await;

    // Turn 3: no --model -> the session's recorded model is preserved.
    let s3 = MockCassetteServer::start(one_text_cassette(&env, "m3", "three")).await;
    env.write_models(s3.base_url());
    let out = env
        .run_cli(
            &["run", "turn three", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "turn three");
    let requests = s3.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json();
    assert_eq!(
        body["model"], CHEAP_MODEL,
        "a continued session keeps its recorded model"
    );
    assert!(
        body["messages"].to_string().contains("turn one"),
        "history spans the --model override"
    );
    s3.shutdown().await;

    // Turn 4: explicit --mode plan switches the session and restricts the toolset.
    let s4 = MockCassetteServer::start(one_text_cassette(&env, "m4", "four")).await;
    env.write_models(s4.base_url());
    let out = env
        .run_cli(
            &["run", "plan this", "--continue", "--mode", "plan", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "turn four --mode plan");
    let body = s4.recorded_requests()[0].json();
    let tools = sorted_tool_names(&body);
    for expected in [
        "read",
        "glob",
        "grep",
        "list",
        "webfetch",
        "websearch",
        "subagent",
    ] {
        assert!(
            tools.iter().any(|name| name == expected),
            "plan mode keeps read-only tool `{expected}`: {tools:?}"
        );
    }
    for excluded in [
        "write",
        "edit",
        "apply_patch",
        "bash",
        "bash_output",
        "bash_wait",
    ] {
        assert!(
            !tools.iter().any(|name| name == excluded),
            "plan mode must not advertise mutating tool `{excluded}`: {tools:?}"
        );
    }
    assert_eq!(
        session_record(&env, id).mode,
        AgentMode::Plan,
        "--mode plan persists on the session"
    );
    s4.shutdown().await;

    // Turn 5: no --mode -> Plan is preserved for the continued session.
    let s5 = MockCassetteServer::start(one_text_cassette(&env, "m5", "five")).await;
    env.write_models(s5.base_url());
    let out = env
        .run_cli(
            &["run", "still planning", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "turn five");
    let body = s5.recorded_requests()[0].json();
    let tools = sorted_tool_names(&body);
    assert!(
        !tools.iter().any(|name| name == "write" || name == "bash"),
        "continued session keeps Plan's read-only toolset: {tools:?}"
    );
    assert_eq!(
        session_record(&env, id).mode,
        AgentMode::Plan,
        "a continued session keeps its recorded mode"
    );
    s5.shutdown().await;

    // Turn 6: --mode build switches back and persists.
    let s6 = MockCassetteServer::start(one_text_cassette(&env, "m6", "six")).await;
    env.write_models(s6.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "back to build",
                "--continue",
                "--mode",
                "build",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "turn six --mode build");
    let tools = sorted_tool_names(&s6.recorded_requests()[0].json());
    for expected in ["write", "edit", "bash", "subagent"] {
        assert!(
            tools.iter().any(|name| name == expected),
            "build mode restores tool `{expected}`: {tools:?}"
        );
    }
    assert_eq!(session_record(&env, id).mode, AgentMode::Build);
    s6.shutdown().await;
}

// ---------------------------------------------------------------------------
// 4. `--agent`: prompt, tool policy, sidecar persistence and validation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_agent_selects_custom_primary_applies_prompt_tools_and_persists_sidecar() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read, glob\n---\nCOACH PROMPT BODY MARKER\n",
    );
    env.write_project_agent(
        "reviewer",
        "---\ndescription: Reviewer\nmode: subagent\n---\nREVIEWER BODY\n",
    );

    // --- New session with --agent coach -------------------------------------
    let s1 = MockCassetteServer::start(one_text_cassette(&env, "agent1", "coach reply")).await;
    env.write_models(s1.base_url());
    let out = env
        .run_cli(
            &["run", "hello coach", "--agent", "coach", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "run --agent coach");
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    set_title(&env, id, "Coach chat");
    let requests = s1.recorded_requests();
    assert!(!requests.is_empty());
    assert!(
        requests.len() <= 2,
        "one turn request plus at most one detached title request: {requests:#?}"
    );
    let body = requests[0].json();
    let system = system_text(&body);
    assert!(
        system.contains("COACH PROMPT BODY MARKER"),
        "the custom primary prompt body is applied: {system}"
    );
    assert_eq!(
        sorted_tool_names(&body),
        vec!["glob".to_owned(), "read".to_owned()],
        "the agent allowlist removes every other tool (and withholds subagent)"
    );
    assert_eq!(
        env.repository()
            .get_session_agent(id)
            .expect("session agent"),
        Some("coach".to_owned()),
        "the selection is persisted in the session_agents sidecar"
    );
    let record = session_record(&env, id);
    assert_eq!(
        record.model_id, TEST_MODEL,
        "the session chat model is unchanged by an agent with Automatic model"
    );
    s1.shutdown().await;

    // --- `--continue` without --agent reuses the persisted sidecar ----------
    let s2 = MockCassetteServer::start(one_text_cassette(&env, "agent2", "coach follow up")).await;
    env.write_models(s2.base_url());
    let out = env
        .run_cli(
            &["run", "again", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "continue with persisted agent");
    let body = s2.recorded_requests()[0].json();
    assert!(
        system_text(&body).contains("COACH PROMPT BODY MARKER"),
        "a continued session reuses its persisted primary agent"
    );
    assert_eq!(
        sorted_tool_names(&body),
        vec!["glob".to_owned(), "read".to_owned()],
        "the persisted agent's tool policy still applies"
    );
    let stderr = stderr_of(&out);
    assert!(stderr.contains("Continuing session"), "stderr: {stderr}");
    assert!(
        stderr.contains("agent coach"),
        "stderr names the active agent: {stderr}"
    );
    s2.shutdown().await;

    // --- `--agent build` clears the sidecar and restores Build --------------
    let s3 = MockCassetteServer::start(one_text_cassette(&env, "agent3", "build again")).await;
    env.write_models(s3.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "back to build",
                "--continue",
                "--agent",
                "build",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "--agent build");
    let body = s3.recorded_requests()[0].json();
    let system = system_text(&body);
    assert!(
        !system.contains("COACH PROMPT BODY MARKER"),
        "Build uses the default prompt, not the custom body"
    );
    let tools = sorted_tool_names(&body);
    for expected in ["write", "edit", "bash", "subagent", "read"] {
        assert!(
            tools.iter().any(|name| name == expected),
            "Build advertises `{expected}` again: {tools:?}"
        );
    }
    assert_eq!(
        env.repository()
            .get_session_agent(id)
            .expect("session agent"),
        None,
        "--agent build clears the persisted selection"
    );
    s3.shutdown().await;

    // --- Invalid agent names fail before creating a session or calling a provider.
    let repository = env.repository();
    let sessions_before = repository.list_sessions().expect("list sessions").len();
    for (agent, needle) in [
        ("nope", "unknown agent `nope`"),
        ("reviewer", "is a subagent"),
        ("   ", "must not be empty"),
    ] {
        let bad = env
            .run_cli(
                &["run", "x", "--agent", agent, "--json"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&bad, 1, "invalid --agent");
        assert!(
            stdout_of(&bad).is_empty(),
            "an invalid agent emits no events: {}",
            stdout_of(&bad)
        );
        let err = stderr_of(&bad);
        assert!(err.contains(needle), "stderr for `{agent}`: {err}");
        assert!(!err.contains("panicked"), "stderr: {err}");
    }
    assert_eq!(
        repository.list_sessions().expect("list sessions").len(),
        sessions_before,
        "invalid --agent must not create a session"
    );
}

// ---------------------------------------------------------------------------
// 5. `--agent`: permission map and model-override precedence
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_agent_permission_map_denies_edit_even_with_yes() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_global_agent(
        "locked",
        "---\ndescription: Locked editor\nmode: primary\ntools: read, edit, bash\npermission:\n  edit: deny\n---\nLOCKED AGENT BODY\n",
    );

    let server =
        MockCassetteServer::start(write_cassette(&env, "locked", &phase1_tool_turn_lines())).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--agent", "locked", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 2, "the global agent permission deny wins over --yes");
    let events = parse_events(&stdout_of(&out));
    let edit = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                name,
                is_error,
                output,
                ..
            } if name == "edit" => Some((*is_error, output.clone())),
            _ => None,
        })
        .expect("the edit tool call completes with an error result");
    assert!(
        edit.0 && edit.1.contains("permission denied"),
        "the agent's permission map must deny the edit: {edit:?}"
    );
    assert_eq!(
        env.read_workspace_file("greeting.txt"),
        ORIGINAL_GREETING,
        "the denied edit must not mutate the workspace"
    );
    let stderr = stderr_of(&out);
    assert!(stderr.contains("permission denied"), "stderr: {stderr}");
    let repository = env.repository();
    let sessions = repository.list_sessions().expect("list sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        repository.get_session_agent(sessions[0].id).expect("agent"),
        Some("locked".to_owned())
    );
    assert!(
        repository
            .list_snapshots(sessions[0].id)
            .expect("snapshots")
            .is_empty(),
        "a denied edit captures no snapshot"
    );
    assert_eq!(
        server.remaining_turns(),
        0,
        "the whole turn ran to completion"
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_agent_model_override_beats_model_flag_and_warns() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach with a model\nmode: primary\nmodel: test-cheap\n---\nCOACH MODEL BODY\n",
    );
    let server = MockCassetteServer::start(one_text_cassette(&env, "agent-model", "ok")).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "hello",
                "--agent",
                "coach",
                "--model",
                "test-model",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "agent with a model override");
    let requests = server.recorded_requests();
    assert!(!requests.is_empty(), "the turn reached the provider");
    assert!(
        requests.len() <= 2,
        "one turn request plus at most one detached title request: {requests:#?}"
    );
    assert_eq!(
        requests[0].json()["model"],
        CHEAP_MODEL,
        "the custom primary agent's configured model wins for its turn"
    );
    assert!(
        system_text(&requests[0].json()).contains("COACH MODEL BODY"),
        "the first request is the custom-agent turn"
    );
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    let record = session_record(&env, id);
    assert_eq!(
        record.model_id, TEST_MODEL,
        "--model still selects the session's chat model (desktop T65 semantics)"
    );
    assert_eq!(
        env.repository().get_session_agent(id).expect("agent"),
        Some("coach".to_owned())
    );
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("takes precedence over --model"),
        "the model-precedence warning is explicit: {stderr}"
    );
    assert!(
        stderr.contains("agent `coach` defines model `test-cheap`"),
        "the warning names the agent and its model: {stderr}"
    );
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 6. Clean errors: no sessions, unknown/cross-workspace session, failures
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_falls_back_when_the_recorded_model_left_the_catalog() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let s1 = MockCassetteServer::start(one_text_cassette(&env, "fb1", "first")).await;
    env.write_models(s1.base_url());
    let first = env
        .run_cli(&["run", "turn one", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&first, 0, "first turn");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    set_title(&env, id, "Fallback chat");
    s1.shutdown().await;

    // Remove `test-model` from the catalog and make `test-cheap` the mode model.
    let s2 = MockCassetteServer::start(one_text_cassette(&env, "fb2", "second")).await;
    let reduced = format!(
        "[[providers]]\n\
         id = \"anthropic\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{}\"\n\
         api_key_env = \"ANTHROPIC_API_KEY\"\n\n\
         [[models]]\n\
         id = \"{CHEAP_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.5\n\
         output_cost_per_mtok = 1.0\n",
        s2.base_url()
    );
    std::fs::write(&env.models_path, reduced).expect("write reduced models.toml");
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{CHEAP_MODEL}\"\n\n\
             [agents.build]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.plan]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n"
        ),
    )
    .expect("write project config for the reduced catalog");

    let out = env
        .run_cli(
            &["run", "what model now?", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "continue with a removed recorded model");
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("no longer in the model catalog"),
        "stderr warns about the removed model: {stderr}"
    );
    assert!(
        stderr.contains(TEST_MODEL) && stderr.contains(CHEAP_MODEL),
        "the warning names both the recorded and the fallback model: {stderr}"
    );
    let events = parse_events(&stdout_of(&out));
    assert_eq!(first_session_id(&events), id);
    let requests = s2.recorded_requests();
    assert_eq!(
        requests.len(),
        1,
        "one continuation request (the title is kept)"
    );
    assert_eq!(
        requests[0].json()["model"],
        CHEAP_MODEL,
        "the configured mode model is used as the fallback"
    );
    let record = session_record(&env, id);
    assert_eq!(
        record.model_id, CHEAP_MODEL,
        "the session row records the model actually used"
    );
    assert_eq!(record.title, "Fallback chat");
    s2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_clears_a_stale_agent_sidecar_and_falls_back_to_build() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read, glob\n---\nCOACH STALE BODY\n",
    );
    let s1 = MockCassetteServer::start(one_text_cassette(&env, "stale1", "coach first")).await;
    env.write_models(s1.base_url());
    let first = env
        .run_cli(
            &["run", "hello coach", "--agent", "coach", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "agent turn");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    set_title(&env, id, "Stale agent chat");
    assert_eq!(
        env.repository().get_session_agent(id).expect("agent"),
        Some("coach".to_owned())
    );
    std::fs::remove_file(env.workspace.join(".opencode/agents/coach.md"))
        .expect("remove the coach agent definition");
    s1.shutdown().await;

    let s2 = MockCassetteServer::start(one_text_cassette(&env, "stale2", "build fallback")).await;
    env.write_models(s2.base_url());
    let out = env
        .run_cli(
            &["run", "still there?", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "continue after the agent definition was removed");
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("was using agent `coach`, which is no longer loaded"),
        "stderr warns about the stale sidecar: {stderr}"
    );
    let body = s2.recorded_requests()[0].json();
    assert!(
        !system_text(&body).contains("COACH STALE BODY"),
        "the removed agent's prompt is not applied"
    );
    let tools = sorted_tool_names(&body);
    for expected in ["write", "edit", "bash", "subagent", "read"] {
        assert!(
            tools.iter().any(|name| name == expected),
            "the Build toolset is restored (`{expected}`): {tools:?}"
        );
    }
    assert_eq!(
        env.repository().get_session_agent(id).expect("agent"),
        None,
        "the stale sidecar row is cleared"
    );
    assert_eq!(session_record(&env, id).title, "Stale agent chat");
    s2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_after_import_replays_the_imported_history() {
    // Source lab: one real turn, then export the session to a T20 JSON file.
    let source = TestEnv::new();
    source.write_project_config("allow");
    let s1 = MockCassetteServer::start(one_text_cassette(&source, "imp1", "Noted VIOLET.")).await;
    source.write_models(s1.base_url());
    let turn = source
        .run_cli(
            &["run", "Remember the imported code is VIOLET.", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&turn, 0, "source turn");
    let source_id = first_session_id(&parse_events(&stdout_of(&turn)));
    let export_path = source.root.path().join("session-export.json");
    let export = source
        .run_cli(
            &[
                "export",
                &source_id.to_string(),
                "-o",
                export_path.to_str().expect("UTF-8 export path"),
                "--json",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&export, 0, "export the source session");
    assert!(export_path.is_file(), "export file was written");
    s1.shutdown().await;

    // Fresh destination lab: import, then continue the imported session.
    let dest = TestEnv::new();
    dest.write_project_config("allow");
    let s2 = MockCassetteServer::start(one_text_cassette(
        &dest,
        "imp2",
        "The imported code is VIOLET.",
    ))
    .await;
    dest.write_models(s2.base_url());
    let import = dest
        .run_cli(
            &[
                "import",
                export_path.to_str().expect("UTF-8 export path"),
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&import, 0, "import into the destination workspace");
    let imported: Value =
        serde_json::from_str(stdout_of(&import).trim()).expect("import JSON summary");
    let imported_id = Uuid::parse_str(
        imported["session_id"]
            .as_str()
            .expect("imported session id"),
    )
    .expect("imported UUID");
    assert_ne!(imported_id, source_id, "import creates fresh ids");
    // A non-empty title keeps the detached title task from racing the request count.
    set_title(&dest, imported_id, "Imported chat");

    let out = dest
        .run_cli(
            &["run", "What is the imported code?", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "continue the imported session");
    let events = parse_events(&stdout_of(&out));
    assert_eq!(
        first_session_id(&events),
        imported_id,
        "--continue resumes the imported session"
    );
    let requests = s2.recorded_requests();
    assert_eq!(requests.len(), 1, "exactly one continuation request");
    let history = requests[0].json()["messages"].to_string();
    assert!(
        history.contains("Remember the imported code is VIOLET."),
        "the imported user prompt is replayed: {history}"
    );
    assert!(
        history.contains("Noted VIOLET."),
        "the imported assistant answer is replayed: {history}"
    );
    assert!(
        history.contains("What is the imported code?"),
        "the new prompt is appended: {history}"
    );
    let repository = dest.repository();
    let messages = repository.load_messages(imported_id).expect("messages");
    assert_eq!(
        messages.len(),
        4,
        "2 imported messages + user prompt + assistant answer"
    );
    assert_eq!(message_text(&messages[2]), "What is the imported code?");
    assert_eq!(message_text(&messages[3]), "The imported code is VIOLET.");
    assert_eq!(repository.list_sessions().expect("sessions").len(), 1);
    s2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_and_session_errors_are_clean_and_do_not_start_a_turn() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_models("http://127.0.0.1:9");

    // 1. No sessions yet: --continue is a clean, helpful error (no events).
    let none = env
        .run_cli(&["run", "hello", "--continue", "--json"], None, None)
        .await;
    assert_exit(&none, 1, "run --continue with no sessions");
    assert!(
        stdout_of(&none).is_empty(),
        "--continue error must not emit events"
    );
    let err = stderr_of(&none);
    assert!(
        err.contains("no sessions to continue in this workspace"),
        "stderr: {err}"
    );
    assert!(
        err.contains("opencode-rs run"),
        "the error should explain how to start a session: {err}"
    );
    assert!(!err.contains("panicked"), "stderr: {err}");

    // 2. Unknown --session UUID: clean not-found.
    let unknown_id = Uuid::parse_str("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").expect("uuid");
    let unknown = env
        .run_cli(
            &[
                "run",
                "hello",
                "--session",
                &unknown_id.to_string(),
                "--json",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&unknown, 1, "unknown --session");
    assert!(stdout_of(&unknown).is_empty());
    assert!(
        stderr_of(&unknown).contains(&format!("session `{unknown_id}` was not found")),
        "stderr: {}",
        stderr_of(&unknown)
    );

    // 3. Seed one session in workspace A.
    let server = MockCassetteServer::start(one_text_cassette(&env, "ws", "ok")).await;
    env.write_models(server.base_url());
    let seeded = env
        .run_cli(&["run", "hello", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&seeded, 0, "seed session in workspace A");
    let id = first_session_id(&parse_events(&stdout_of(&seeded)));
    server.shutdown().await;

    // 4. `--session` from another workspace is refused with both paths named.
    let other = env
        .run_cli_in(
            &env.other_workspace,
            &["run", "hello", "--session", &id.to_string(), "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&other, 1, "cross-workspace --session");
    assert!(stdout_of(&other).is_empty());
    let err = stderr_of(&other);
    assert!(
        err.contains("belongs to a different workspace"),
        "stderr: {err}"
    );
    assert!(
        err.contains(&id.to_string()),
        "stderr names the session: {err}"
    );
    assert!(
        err.contains(&normalize_path(&env.workspace)),
        "stderr names the owning workspace: {err}"
    );
    assert!(
        err.contains(&normalize_path(&env.other_workspace)),
        "stderr names the current workspace: {err}"
    );
    assert!(!err.contains("panicked"), "stderr: {err}");

    // 5. `--continue` from the other workspace finds nothing to continue, even
    //    when a subagent child session exists there (`parent_id` is not a
    //    top-level chat and must be skipped).
    let child = env
        .repository()
        .create_session(
            &NewSession::new(normalize_path(&env.other_workspace), TEST_MODEL).with_parent_id(id),
        )
        .expect("seed subagent child session in the other workspace");
    assert_eq!(child.parent_id, Some(id));
    let other_continue = env
        .run_cli_in(
            &env.other_workspace,
            &["run", "hello", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&other_continue, 1, "cross-workspace --continue");
    assert!(stdout_of(&other_continue).is_empty());
    assert!(
        stderr_of(&other_continue).contains("no sessions to continue in this workspace"),
        "stderr: {}",
        stderr_of(&other_continue)
    );

    // 6. The refusal never touched the seeded session.
    let repository = env.repository();
    let messages = repository.load_messages(id).expect("messages");
    assert_eq!(messages.len(), 2, "refused continuations add no messages");
    assert_eq!(
        repository.list_sessions().expect("sessions").len(),
        2,
        "the seeded session plus its subagent child in the other workspace"
    );
    assert_eq!(
        repository
            .load_messages(child.id)
            .expect("child messages")
            .len(),
        0,
        "the child session was never continued or written to"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_continue_provider_failure_keeps_ndjson_pure_exits_1_and_touches_session() {
    let env = TestEnv::new();
    env.write_project_config("allow");

    let s1 = MockCassetteServer::start(one_text_cassette(&env, "ok", "first answer")).await;
    env.write_models(s1.base_url());
    let ok = env
        .run_cli(
            &["run", "remember AMBER", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&ok, 0, "first turn");
    let id = first_session_id(&parse_events(&stdout_of(&ok)));
    s1.shutdown().await;
    let before = session_record(&env, id).updated_at;

    // A non-retryable 400 so the failed continuation is deterministic and fast.
    let error_line = serde_json::to_string(&json!({
        "status": 400,
        "headers": {},
        "sse_frames": ["{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"bad continuation request\"}}"],
    }))
    .expect("serialize error cassette");
    let s2 = MockCassetteServer::start(write_cassette(&env, "fail", &[error_line])).await;
    env.write_models(s2.base_url());
    let bad = env
        .run_cli(
            &["run", "next question", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&bad, 1, "provider failure on a continued turn");

    // stdout stays pure NDJSON: every line is a valid AgentEvent for the
    // continued session and the turn ends with an `error` TurnFinished.
    let stdout = stdout_of(&bad);
    let events = parse_events(&stdout);
    for event in &events {
        if let Some(event_id) = event_session_id(event) {
            assert_eq!(
                event_id, id,
                "failed continuation events carry the resumed id: {event:?}"
            );
        }
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::Error {
                session_id: Some(event_id),
                fatal: true,
                ..
            } if *event_id == id
        )),
        "the provider failure is a fatal Error event: {events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Error,
                ..
            })
        ),
        "TurnFinished(error) is last: {events:?}"
    );
    let err = stderr_of(&bad);
    assert!(err.contains("error:"), "stderr: {err}");
    assert!(
        err.contains("bad continuation request"),
        "the provider diagnostic reaches stderr: {err}"
    );
    assert!(err.contains("Continuing session"), "stderr: {err}");
    assert!(!err.contains("panicked"), "stderr: {err}");

    // The user prompt of the failed turn was persisted before the provider
    // call, and the session was still touched so `--continue` keeps targeting it.
    let repository = env.repository();
    let messages = repository.load_messages(id).expect("messages");
    assert_eq!(
        messages.len(),
        3,
        "first user+assistant + the failed turn's user prompt"
    );
    assert_eq!(messages[2].role, Role::User);
    assert_eq!(message_text(&messages[2]), "next question");
    assert!(
        session_record(&env, id).updated_at > before,
        "a failed continuation still advances updated_at"
    );
    assert_eq!(
        repository.list_sessions().expect("sessions").len(),
        1,
        "no orphan session is created"
    );
    s2.shutdown().await;
}

// ---------------------------------------------------------------------------
// T100 — `read` returns an image as tool-result media through `run --json`
// ---------------------------------------------------------------------------

/// Real 2×2 red PNG (Pillow-generated, 75 bytes) used as a read-image fixture.
const RED_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGN8oKDAwMDAxAAGAA5qASS8MdRUAAAAAElFTkSuQmCC";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_json_read_image_turn_attaches_media_persists_and_forwards_it() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let bytes = opencode_core::decode_base64(RED_PNG_B64).expect("decode red png fixture");
    assert!(
        bytes.contains(&0),
        "PNG bytes contain NUL; read must sniff first"
    );
    std::fs::write(env.workspace.join("red.png"), &bytes).expect("write red.png fixture");
    let target = normalize_path(&env.workspace.join("red.png"));
    let expected_output = format!(
        "Read image successfully: {target} (image/png, {} bytes)",
        bytes.len()
    );
    let expected_image = ToolResultImage::new("image/png", RED_PNG_B64, Some("red.png".to_owned()));

    // Turn 1: the scripted model calls `read {"path":"red.png"}`.
    // Turn 2: it sees the attached image and answers the color question.
    let lines = vec![
        tool_use_turn("toolu_read_image", "read", &json!({"path": "red.png"})),
        text_turn("The square is red."),
        // A detached session-title request may race the two turn steps and
        // consume a cassette line; it gets the same harmless text answer.
        text_turn("The square is red."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "read-image", &lines)).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &[
                "run",
                "Read red.png and tell me what color the square is.",
                "--yes",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "read image run");
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(
        !stdout.contains("is a binary file"),
        "a valid image must never produce the NUL binary error: {stdout}"
    );
    assert!(
        !stdout.contains("is not valid UTF-8 text"),
        "a valid image must never produce the UTF-8 error: {stdout}"
    );

    // 1. Live NDJSON event: read's ToolCallCompleted carries the validated image.
    let events = parse_events(&stdout);
    let session_id = first_session_id(&events);
    let completed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                call_id,
                name,
                output,
                is_error,
                images,
                ..
            } if call_id == "toolu_read_image" => {
                Some((name.clone(), output.clone(), *is_error, images.clone()))
            }
            _ => None,
        })
        .expect("tool_call_completed for the read call");
    assert_eq!(completed.0, "read");
    assert_eq!(completed.1, expected_output);
    assert!(!completed.2, "image read is not an error");
    assert_eq!(completed.3, vec![expected_image.clone()]);
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 2,
                ..
            })
        ),
        "turn finishes completed in 2 steps: {events:?}"
    );

    // 2. Persisted: the ToolResult part in SQLite carries the same image payload.
    let repository = env.repository();
    let messages = repository
        .load_messages(session_id)
        .expect("load persisted messages");
    assert_eq!(messages.len(), 4, "user, tool call, tool result, answer");
    assert_eq!(
        messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
    let tool_message = &messages[2];
    let persisted = tool_message
        .parts
        .iter()
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error,
                images,
                ..
            } if call_id == "toolu_read_image" => {
                Some((name.clone(), output.clone(), *is_error, images.clone()))
            }
            _ => None,
        })
        .expect("persisted read tool result");
    assert_eq!(persisted.0, "read");
    assert_eq!(persisted.1, expected_output);
    assert!(!persisted.2);
    assert_eq!(persisted.3, vec![expected_image.clone()]);
    assert_eq!(message_text(&messages[3]), "The square is red.");
    drop(repository);

    // 3. The next provider request (step 2) carries the image as an Anthropic
    // `tool_result` content block after the text block.
    let requests = server.recorded_requests();
    assert!(requests.len() >= 2, "read step + answer step");
    let bodies: Vec<Value> = requests.iter().map(|request| request.json()).collect();
    // Detached titling is spawned after TurnFinished, so body 0 is the request
    // that produced the read tool call.
    let first_body = bodies.first().expect("first provider request");
    assert!(first_body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .any(|tool| tool["name"] == "read"));
    let read_definition = first_body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|tool| tool["name"] == "read")
        .expect("read tool definition is sent to the model");
    assert!(
        read_definition["description"]
            .as_str()
            .expect("read description")
            .starts_with("Read a file: text, images and PDFs."),
        "read description: {}",
        read_definition["description"]
    );

    let second_body = bodies
        .iter()
        .find(|body| {
            body["messages"].as_array().is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| {
                            block["type"] == "tool_result"
                                && block["tool_use_id"] == "toolu_read_image"
                        })
                    })
                })
            })
        })
        .expect("request that carries the read tool result");
    let tool_result = second_body["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "toolu_read_image")
        .expect("tool_result block in the answer request");
    assert_eq!(tool_result["is_error"], json!(false));
    let content = tool_result["content"]
        .as_array()
        .expect("image tool results use an ordered content-block array");
    assert_eq!(content[0], json!({"type": "text", "text": expected_output}));
    assert_eq!(
        content[1],
        json!({
            "type": "image",
            "source": {"type": "base64", "media_type": "image/png", "data": RED_PNG_B64}
        })
    );
    assert_eq!(content.len(), 2, "one text block + one image block");
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// T108 — `read` extracts bounded PDF text through `run --json`
// ---------------------------------------------------------------------------

/// zlib stream made of DEFLATE stored blocks (no compression crate needed).
fn pdf_zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65_535).peekable();
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        while let Some(chunk) = chunks.next() {
            let last = chunks.peek().is_none();
            out.push(if last { 0x01 } else { 0x00 });
            let length = chunk.len() as u16;
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(&(!length).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&(((b << 16) | a).to_be_bytes()));
    out
}

/// Build a real multi-page Helvetica PDF in the test (ASCII fixture text,
/// FlateDecode content streams, valid xref/trailer) so the CLI test carries no
/// binary fixture.
fn pdf_read_fixture(pages: &[&[&str]]) -> Vec<u8> {
    let mut next_id = 4usize;
    let mut page_ids = Vec::new();
    let mut content_ids = Vec::new();
    for _ in 0..pages.len() {
        page_ids.push(next_id);
        content_ids.push(next_id + 1);
        next_id += 2;
    }
    let mut objects: Vec<Vec<u8>> = vec![Vec::new(); next_id];
    objects[1] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[2] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()).into_bytes();
    objects[3] =
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec();
    for (index, lines) in pages.iter().enumerate() {
        let page_id = page_ids[index];
        let content_id = content_ids[index];
        objects[page_id] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        )
        .into_bytes();
        let mut content: Vec<u8> = b"BT /F1 12 Tf\n".to_vec();
        for (line_index, line) in lines.iter().enumerate() {
            let y = 720 - (line_index as i32) * 16;
            let escaped = line
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            content.extend_from_slice(format!("1 0 0 1 72 {y} Tm ({escaped}) Tj\n").as_bytes());
        }
        content.extend_from_slice(b"ET");
        let data = pdf_zlib_stored(&content);
        let mut stream = format!(
            "<< /Length {} /Filter /FlateDecode >>\nstream\n",
            data.len()
        )
        .into_bytes();
        stream.extend_from_slice(&data);
        stream.extend_from_slice(b"\nendstream");
        objects[content_id] = stream;
    }
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = vec![0usize; next_id];
    for id in 1..next_id {
        offsets[id] = out.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(&objects[id]);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {next_id}\n").as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {next_id} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_json_read_pdf_turn_extracts_text_persists_and_forwards_it() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let bytes = pdf_read_fixture(&[
        &["T108_PDF_MARKER_7Q", "Report page one"],
        &["T108_PAGE_TWO_MARKER_9X", "Report page two"],
    ]);
    std::fs::write(env.workspace.join("report.pdf"), &bytes).expect("write report.pdf fixture");
    let expected_output =
        "--- Page 1 ---\nT108_PDF_MARKER_7Q\nReport page one\n\n--- Page 2 ---\nT108_PAGE_TWO_MARKER_9X\nReport page two\n";

    // Turn 1: the scripted model calls `read {"path":"report.pdf"}`.
    // Turn 2: it sees the extracted page text and answers the marker question.
    let lines = vec![
        tool_use_turn("toolu_read_pdf", "read", &json!({"path": "report.pdf"})),
        text_turn("The page 2 marker is T108_PAGE_TWO_MARKER_9X."),
        // A detached session-title request may race the two turn steps and
        // consume a cassette line; it gets the same harmless text answer.
        text_turn("The page 2 marker is T108_PAGE_TWO_MARKER_9X."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "read-pdf", &lines)).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &[
                "run",
                "Use read on report.pdf and tell me the exact marker on page 2.",
                "--yes",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "read pdf run");
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(
        !stdout.contains("is a binary file"),
        "a valid PDF must never produce the NUL binary error: {stdout}"
    );
    assert!(
        !stdout.contains("is not valid UTF-8 text"),
        "a valid PDF must never produce the UTF-8 error: {stdout}"
    );
    assert!(
        stdout.contains("T108_PAGE_TWO_MARKER_9X"),
        "the live tool result must carry page 2 text: {stdout}"
    );

    // 1. Live NDJSON event: the read tool result is the extracted page text.
    let events = parse_events(&stdout);
    let session_id = first_session_id(&events);
    let completed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                call_id,
                name,
                output,
                is_error,
                truncated,
                images,
                ..
            } if call_id == "toolu_read_pdf" => Some((
                name.clone(),
                output.clone(),
                *is_error,
                *truncated,
                images.clone(),
            )),
            _ => None,
        })
        .expect("tool_call_completed for the read PDF call");
    assert_eq!(completed.0, "read");
    assert_eq!(completed.1, expected_output);
    assert!(!completed.2, "PDF read is not an error");
    assert!(!completed.3, "two short pages are not truncated");
    assert!(completed.4.is_empty(), "PDF text is not tool-result media");
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 2,
                ..
            })
        ),
        "turn finishes completed in 2 steps: {events:?}"
    );

    // 2. Persisted: the ToolResult part in SQLite carries the extracted text
    // (and no images), and the assistant answered from it.
    let repository = env.repository();
    let messages = repository
        .load_messages(session_id)
        .expect("load persisted messages");
    assert_eq!(messages.len(), 4, "user, tool call, tool result, answer");
    assert_eq!(
        messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
    let tool_message = &messages[2];
    let persisted = tool_message
        .parts
        .iter()
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error,
                images,
                ..
            } if call_id == "toolu_read_pdf" => {
                Some((name.clone(), output.clone(), *is_error, images.clone()))
            }
            _ => None,
        })
        .expect("persisted read PDF tool result");
    assert_eq!(persisted.0, "read");
    assert_eq!(persisted.1, expected_output);
    assert!(!persisted.2);
    assert!(persisted.3.is_empty());
    assert_eq!(
        message_text(&messages[3]),
        "The page 2 marker is T108_PAGE_TWO_MARKER_9X."
    );
    drop(repository);

    // 3. The next provider request (step 2) carries the extracted text as a
    // text-only `tool_result`; the first request advertises the PDF-aware
    // `read` description.
    let requests = server.recorded_requests();
    assert!(requests.len() >= 2, "read step + answer step");
    let bodies: Vec<Value> = requests.iter().map(|request| request.json()).collect();
    let first_body = bodies.first().expect("first provider request");
    let read_definition = first_body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|tool| tool["name"] == "read")
        .expect("read tool definition is sent to the model");
    let read_description = read_definition["description"]
        .as_str()
        .expect("read description");
    assert!(
        read_description.starts_with("Read a file: text, images and PDFs."),
        "read description: {read_description}"
    );
    assert!(
        read_description.contains("%PDF- header"),
        "read description: {read_description}"
    );

    let second_body = bodies
        .iter()
        .find(|body| {
            body["messages"].as_array().is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| {
                            block["type"] == "tool_result"
                                && block["tool_use_id"] == "toolu_read_pdf"
                        })
                    })
                })
            })
        })
        .expect("request that carries the read tool result");
    let tool_result = second_body["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "toolu_read_pdf")
        .expect("tool_result block in the answer request");
    assert_eq!(tool_result["is_error"], json!(false));
    assert_eq!(
        tool_result["content"],
        json!(expected_output),
        "text-only tool results keep the historical string content shape"
    );
    let forwarded = tool_result["content"].as_str().expect("text tool result");
    assert!(
        forwarded.contains("--- Page 1 ---"),
        "forwarded: {forwarded}"
    );
    assert!(forwarded.contains("T108_PDF_MARKER_7Q"));
    assert!(forwarded.contains("--- Page 2 ---"));
    assert!(forwarded.contains("T108_PAGE_TWO_MARKER_9X"));
    assert!(
        second_body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .all(|block| {
                block["type"] != "tool_result"
                    || block["tool_use_id"] != "toolu_read_pdf"
                    || block["content"].is_string()
            }),
        "no image content blocks for a PDF read"
    );
    assert!(
        !stdout.contains("image/png"),
        "a PDF read never attaches an image: {stdout}"
    );
    server.shutdown().await;
}
