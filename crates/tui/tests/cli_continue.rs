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

#[path = "cli_continue/context_usage.rs"]
mod context_usage;
#[path = "cli_continue/default_agent.rs"]
mod default_agent;
#[path = "cli_continue/denial.rs"]
mod denial;
#[path = "cli_continue/excerpt.rs"]
mod excerpt;
#[path = "cli_continue/file_directory.rs"]
mod file_directory;
#[path = "cli_continue/foreground_wait.rs"]
mod foreground_wait;
#[path = "cli_continue/history.rs"]
mod history;
#[cfg(unix)]
#[path = "cli_continue/interrupt_ownership.rs"]
mod interrupt_ownership;
#[path = "cli_continue/interrupted.rs"]
mod interrupted;
#[path = "cli_continue/mcp_input.rs"]
mod mcp_input;
#[path = "cli_continue/named.rs"]
mod named;
#[path = "cli_continue/opencode_metadata.rs"]
mod opencode_metadata;
#[path = "cli_continue/owner.rs"]
mod owner;
#[path = "cli_continue/plan_agent.rs"]
mod plan_agent;
#[path = "cli_continue/pressure.rs"]
mod pressure;
#[path = "cli_continue/reference_settings.rs"]
mod reference_settings;
#[path = "cli_continue/run_timeout.rs"]
mod run_timeout;
#[path = "cli_continue/run_usage.rs"]
mod run_usage;
mod support;
#[path = "cli_continue/text.rs"]
mod text;
#[path = "cli_continue/tool_progress.rs"]
mod tool_progress;
#[path = "cli_continue/worker_wait.rs"]
mod worker_wait;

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
        Self::under(TempDir::new().expect("create temp root"))
    }

    fn under(root: TempDir) -> Self {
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
        | AgentEvent::SessionHandoff { session_id, .. }
        | AgentEvent::ExternalPrompt { session_id, .. }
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
        | AgentEvent::ToolInputProgress { session_id, .. }
        | AgentEvent::ProviderRetry { session_id, .. }
        | AgentEvent::ContextEstimated { session_id, .. }
        | AgentEvent::StepFinished { session_id, .. }
        | AgentEvent::BackgroundWait { session_id, .. }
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
// 4. Per-run limits and custom agent selection, policy and persistence
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_max_steps_preserves_the_final_tool_receipt_and_does_not_persist() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let original = std::fs::read_to_string(&env.config_path).unwrap();
    let config = format!("max_steps_per_turn = 4\n{original}");
    std::fs::write(&env.config_path, &config).unwrap();
    let mut lines = phase1_tool_turn_lines();
    lines.truncate(2);
    for id in ["resume-one", "resume-two"] {
        lines.push(tool_use_turn(id, "read", &json!({"path":"greeting.txt"})));
    }
    lines.push(text_turn("resumed answer"));
    let server = MockCassetteServer::start(write_cassette(&env, "max-steps", &lines)).await;
    env.write_models(server.base_url());

    let invalid = env
        .run_cli(
            &["run", "--max-steps=0", FIRST_PROMPT],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&invalid, 2, "zero step count");
    assert!(invalid.stdout.is_empty());
    assert!(!env.db_path().exists());
    assert_eq!(server.request_count(), 0);

    let first = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json", "--max-steps", "2"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "limit the parent to two steps");
    let events = parse_events(&stdout_of(&first));
    let id = first_session_id(&events);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            steps: 2,
            reason: TurnStopReason::MaxSteps,
            ..
        })
    ));
    assert_eq!(server.request_count(), 2);
    assert!(system_text(&server.recorded_requests()[1].json()).contains("Tools are disabled"));
    assert!(!events
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolCallStarted { name, .. } if name == "edit")));
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    let history = env.repository().load_messages(id).unwrap();
    let receipts = history
        .iter()
        .flat_map(|m| &m.parts)
        .filter(|p| matches!(p, MessagePart::StepMeta { .. }))
        .count();
    assert_eq!(receipts, 2);
    assert!(history.last().unwrap().parts.iter().any(|part| matches!(
        part,
        MessagePart::ToolResult { name, output, is_error: true, .. }
            if name == "edit" && output.contains("reserved for the final response")
    )));
    assert_eq!(std::fs::read_to_string(&env.config_path).unwrap(), config);

    let next = env
        .run_cli(
            &["run", "--session", &id.to_string(), "read again"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&next, 0, "resume under original settings");
    assert!(stdout_of(&next).contains("resumed answer"));
    assert!(stdout_of(&next).contains("completed | 3 steps"));
    assert_eq!(server.request_count(), 5);
    assert!(!system_text(&server.recorded_requests()[3].json()).contains("Tools are disabled"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_max_steps_only_lowers_project_and_custom_agent_limits() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let config = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("max_steps_per_turn = 3\n{config}"),
    )
    .unwrap();
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\nsteps: 2\n---\nCoach prompt\n",
    );
    let lines = (1..=6)
        .map(|n| {
            tool_use_turn(
                &format!("read-{n}"),
                "read",
                &json!({"path":"greeting.txt"}),
            )
        })
        .collect::<Vec<_>>();
    let server = MockCassetteServer::start(write_cassette(&env, "step-clamps", &lines)).await;
    env.write_models(server.base_url());
    let mut used = 0;
    for (agent, option, expected) in [
        ("coach", "--steps=1", 1),
        ("coach", "--max-steps=10", 2),
        ("build", "--steps=10", 3),
    ] {
        let output = env
            .run_cli(
                &["run", "inspect", "--agent", agent, option, "--json"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&output, 0, agent);
        let events = parse_events(&stdout_of(&output));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished { steps, reason: TurnStopReason::MaxSteps, .. })
                if *steps == expected
        ));
        let executed = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    AgentEvent::ToolCallCompleted { name, is_error: false, .. } if name == "read"
                )
            })
            .count();
        assert_eq!(executed, expected as usize - 1);
        used += expected as usize;
        assert_eq!(server.request_count(), used);
        assert!(system_text(&server.recorded_requests()[used - 1].json())
            .contains("Tools are disabled"));
    }
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_max_steps_keeps_worker_budgets_independent_of_the_parent() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let lines = [
        tool_use_turn("needs-approval", "subagent", &json!({"prompt":"inspect"})),
        text_turn("delegation denied"),
        tool_use_turn("delegate", "subagent", &json!({"prompt":"inspect"})),
        tool_use_turn("worker-one", "read", &json!({"path":"greeting.txt"})),
        tool_use_turn("worker-two", "read", &json!({"path":"greeting.txt"})),
        text_turn("worker answer"),
        text_turn("parent answer"),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "worker-steps", &lines)).await;
    env.write_models(server.base_url());
    let denied = env
        .run_cli(
            &["run", "inspect", "--max-steps", "2", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&denied, 2, "a step limit grants no worker permission");
    assert!(stderr_of(&denied).contains("permission denied"));
    assert_eq!(server.request_count(), 2);
    let output = env
        .run_cli(
            &["run", "inspect", "--max-steps", "2", "--json", "--yes"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "independent worker steps");
    let events = parse_events(&stdout_of(&output));
    let id = first_session_id(&events);
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnFinished { session_id, steps: 3, reason: TurnStopReason::Completed }
            if *session_id != id
    )));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished { session_id, steps: 2, reason: TurnStopReason::Completed })
            if *session_id == id
    ));
    assert_eq!(server.request_count(), 7);
    assert!(system_text(&server.recorded_requests()[6].json()).contains("Tools are disabled"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_agent_parent_schema_keeps_fallback_instructions_with_the_selected_child() {
    let env = TestEnv::new();
    env.write_project_config("deny");
    let instructions = format!(
        "## PRIVATE_REVIEW_{}\n\nPRIVATE_DETAILS\nRead the change carefully.",
        "東京".repeat(150)
    );
    env.write_project_agent(
        "reviewer",
        &format!("---\nmode: subagent\nmodel: {CHEAP_MODEL}\ntools: read\n---\n{instructions}\n"),
    );
    env.write_global_agent(
        "author",
        "---\nmode: all\ndescription: Summarize changes · 東京\n---\nPRIVATE_AUTHOR\n",
    );
    env.write_project_agent("brief", "---\nmode: subagent\n---\nPRIVATE_BRIEF\n");
    env.write_project_agent(
        "same",
        "---\nmode: subagent\ndescription: PRIVATE_SAME\n---\n### PRIVATE_SAME\n",
    );
    env.write_project_agent("mainonly", "---\nmode: primary\n---\nPRIVATE_MAIN\n");
    let lines = [
        tool_use_turn(
            "delegate",
            "subagent",
            &json!({
                "agent": "reviewer",
                "prompt": "Review the change",
                "background": false,
            }),
        ),
        text_turn("Review complete."),
        text_turn("Parent report."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "agent-labels", &lines)).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &[
                "run",
                "Delegate this review",
                "--title",
                "Agent labels",
                "--json",
                "--yes",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "delegate to a custom reviewer");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;

    // Only the selected worker receives the complete, unchanged instructions,
    // including the heading that is longer than the display limit.
    let child = requests[1].json();
    assert_eq!(child["model"], CHEAP_MODEL);
    assert!(system_text(&child).contains(&instructions));
    assert_eq!(sorted_tool_names(&child), ["read"]);
    for index in [0, 2] {
        let parent = requests[index].json();
        assert_eq!(parent["model"], TEST_MODEL);
        let tool = parent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "subagent")
            .unwrap();
        assert_eq!(
            tool["input_schema"]["properties"]["agent"]["enum"],
            json!(["explore", "general", "author", "brief", "reviewer", "same"]),
        );
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains("`author` — Summarize changes · 東京"));
        assert!(
            !parent.to_string().contains("PRIVATE_"),
            "parent request {index} exposed instructions"
        );
        for role in ["brief", "reviewer", "same"] {
            assert!(description.contains(&format!("`{role}` — Custom agent")));
        }
    }
    assert!(stdout_of(&output).contains("Parent report."));
    assert!(!stdout_of(&output).contains("PRIVATE_"));
    assert!(!stderr_of(&output).contains("PRIVATE_"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_agent_parent_requests_use_only_checked_worker_labels_and_preserve_both_prompts() {
    let env = TestEnv::new();
    env.write_project_config("deny");
    let data = env.data_home.join("opencode-rs");
    let auth =
        opencode_integrations::config::AuthStore::new(data.join("auth.toml")).with_keychain(false);
    auth.save_profile("openai", "first", "inactive-fixture-71")
        .unwrap();
    auth.save_profile("openai", "second", "active-fixture-72")
        .unwrap();
    let secrets = json!({
        "version": 1,
        "global": {"LABEL_LAB": {"value":"global-fixture-73","updated_at":1}},
        "projects": {(normalize_path(&env.workspace)):{"ROLE_LAB":{"value":"project-fixture-74","updated_at":2}}}
    });
    std::fs::write(data.join("secrets.json"), secrets.to_string()).unwrap();
    let private = [
        "inactive-fixture-71",
        "active-fixture-72",
        "global-fixture-73",
        "project-fixture-74",
        TEST_API_KEY,
        "extra-fixture-75",
        "sk-private-label",
    ];
    for label in private {
        env.write_project_agent(
            label,
            "---\nmode: subagent\ndescription: No exposure\n---\nHIDDEN_ROLE_INSTRUCTIONS\n",
        );
    }
    env.write_project_agent(
        "writer",
        "---\nmode: primary\ntools: read, subagent\n---\nPRIMARY_INSTRUCTIONS\n",
    );
    env.write_global_agent(
        "brief",
        "---\nmode: all\ndescription: Summarize changes · 東京\n---\nUNUSED_INSTRUCTIONS\n",
    );
    for (index, label) in private.iter().enumerate() {
        env.write_project_agent(
            &format!("job-{index}"),
            &format!("---\nmode: subagent\ndescription: Review {label}\nmodel: {CHEAP_MODEL}\ntools: read\n---\nWORKER_INSTRUCTIONS_{index}\n"),
        );
    }
    let lines = [
        tool_use_turn(
            "delegate",
            "subagent",
            &json!({"agent":"job-1","prompt":"Review changes","background":false}),
        ),
        text_turn("Child finished."),
        text_turn("Parent finished."),
    ];
    let server =
        MockCassetteServer::start(write_cassette(&env, "checked-agent-labels", &lines)).await;
    env.write_models(server.base_url());
    let mut command = env.command_in(
        &env.workspace,
        &[
            "run",
            "Review",
            "--title=Review",
            "--agent=writer",
            "--format=text",
            "--yes",
        ],
    );
    command
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .env("UNRELATED_FIXTURE_API_KEY", "extra-fixture-75");
    let output = run_child(command, "review with checked roles", None).await;
    assert_exit(
        &output,
        0,
        "delegate to an agent with a private description",
    );
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 3);
    server.shutdown().await;
    for label in private {
        assert!(
            requests.iter().all(|request| !request.body.contains(label)),
            "a private label reached the provider"
        );
        assert!(!stdout_of(&output).contains(label) && !stderr_of(&output).contains(label));
    }
    for index in [0, 2] {
        let parent = requests[index].json();
        assert!(system_text(&parent).contains("PRIMARY_INSTRUCTIONS"));
        assert!(!parent.to_string().contains("WORKER_INSTRUCTIONS"));
        let tool = parent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "subagent")
            .unwrap();
        assert_eq!(
            tool["input_schema"]["properties"]["agent"]["enum"],
            json!([
                "explore", "general", "brief", "job-0", "job-1", "job-2", "job-3", "job-4",
                "job-5", "job-6"
            ])
        );
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains("`brief` — Summarize changes · 東京"));
        for number in 0..private.len() {
            assert!(description.contains(&format!("`job-{number}` — Custom agent")));
        }
    }
    let child = requests[1].json();
    assert_eq!(child["model"], CHEAP_MODEL);
    assert_eq!(sorted_tool_names(&child), ["read"]);
    assert!(system_text(&child).contains("WORKER_INSTRUCTIONS_1"));
    assert!(requests
        .iter()
        .all(|request| !request.body.contains("HIDDEN_ROLE_INSTRUCTIONS")
            && !request.body.contains("UNUSED_INSTRUCTIONS")));
    assert_eq!(stdout_of(&output), "Parent finished.\n");
}

#[tokio::test]
async fn run_agent_rechecks_labels_per_runner_without_changing_the_explicit_primary() {
    use opencode_integrations::config::ConfigPaths;
    use opencode_tui::runtime::{Runtime, RuntimeOptions};

    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    env.write_project_config("deny");
    env.write_project_agent(
        "rotation-76",
        "---\nmode: all\ndescription: Writer\n---\nEXPLICIT_PRIMARY_BODY\n",
    );
    env.write_project_agent(
        "reviewer",
        "---\nmode: subagent\ndescription: Review rotation-76\n---\nEXPLICIT_CHILD_BODY\n",
    );
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    let auth = paths.auth_store().with_keychain(false);
    auth.save_api_key("anthropic", TEST_API_KEY).unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .unwrap();
    let session = runtime.create_session().unwrap();
    let labels = || {
        let runner = runtime.runner_for_agent(&session, Some("rotation-76"));
        let config = runner.config();
        assert!(config.system_prompt.contains("EXPLICIT_PRIMARY_BODY"));
        config
            .custom_subagents
            .iter()
            .map(|entry| {
                if entry.name == "reviewer" {
                    assert!(entry.system_prompt.contains("EXPLICIT_CHILD_BODY"));
                }
                (entry.name.clone(), entry.description.clone())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels(),
        [
            ("reviewer".to_owned(), "Review rotation-76".to_owned()),
            ("rotation-76".to_owned(), "Writer".to_owned())
        ]
    );
    auth.save_api_key("openai", "rotation-76").unwrap();
    assert_eq!(
        labels(),
        [("reviewer".to_owned(), "Custom agent".to_owned())]
    );
    std::fs::write(env.data_home.join("opencode-rs/secrets.json"), "malformed").unwrap();
    assert!(labels().is_empty());
    assert!(runtime
        .repository
        .load_messages(session.id)
        .unwrap()
        .is_empty());
    runtime.shutdown().await;
}

#[tokio::test]
async fn run_agent_omits_a_hidden_identifier_from_dispatch_even_when_the_model_guesses_it() {
    let env = TestEnv::new();
    env.write_project_config("deny");
    let hidden = format!("role-{TEST_API_KEY}");
    env.write_project_agent(
        &hidden,
        "---\nmode: subagent\ntools: read\n---\nDO_NOT_LAUNCH\n",
    );
    let turns = [
        tool_use_turn(
            "guess",
            "subagent",
            &json!({"agent":hidden,"prompt":"Check files","background":false}),
        ),
        text_turn("Declined the delegation."),
        text_turn("This turn must remain unused."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "hidden-role", &turns)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", "Review", "--title=Review", "--yes", "--format=text"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "model recovers from an unavailable role");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(server.remaining_turns(), 1);
    assert!(!requests[0].body.contains(&hidden));
    assert!(requests[1].body.contains("unsupported agent"));
    assert!(requests
        .iter()
        .all(|request| !request.body.contains("DO_NOT_LAUNCH")));
    assert_eq!(env.repository().list_sessions().unwrap().len(), 1);
    assert_eq!(stdout_of(&out), "Declined the delegation.\n");
    assert!(stderr_of(&out).contains("tool subagent failed"));
    assert!(!stderr_of(&out).contains(&hidden));
    server.shutdown().await;
}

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

#[tokio::test]
async fn run_selection_rejects_bad_models_and_missing_sources_without_creating_a_profile() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "rejected", "unused")).await;
    env.write_models(server.base_url());
    let missing = Uuid::new_v4().to_string();
    for (options, stage) in [
        (&["-m", "private-missing"][..], "selected model"),
        (&["--model", "test-model#invalid"], "selected model"),
        (&["--title=", "-m", "private-missing"], "selected model"),
        (&["--ephemeral", "-m", "private-missing"], "selected model"),
        (&["-c"], "requested session"),
        (&["-c", "--fork"], "requested session"),
        (&["--session", &missing], "requested session"),
        (&["--session", &missing, "--fork"], "requested session"),
        (&["-c", "-m", "private-missing"], "requested session"),
        (
            &["-s", &missing, "--agent", "private-missing"],
            "requested session",
        ),
    ] {
        let args = [&["run", "check", "--format=opencode"][..], options].concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, stage);
        assert!(out.stderr.is_empty());
        let text = stdout_of(&out);
        let event: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(event["type"], "error");
        assert_eq!(event["sessionID"], "");
        assert!(
            event["error"]["message"].as_str().unwrap().contains(stage),
            "{event}"
        );
        assert!(!text.contains("private-missing") && !text.contains(&missing));
        assert_eq!(server.request_count(), 0);
        assert!(!env.data_home.join("opencode-rs").exists(), "{options:?}");
        assert!(!env.state_home.join("opencode-rs").exists(), "{options:?}");
    }

    env.write_workspace_file("opencode.toml", "default_model = 'private-default'\n");
    let bad_default = env
        .run_cli(&["run", "check", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&bad_default, 1, "unknown configured model");
    assert!(bad_default.stdout.is_empty() && stderr_of(&bad_default).contains("unknown model"));
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    env.write_project_config("ask");

    let out = env
        .run_cli(
            &[
                "run",
                "check",
                "--title=",
                "--log-level=debug",
                "-m",
                "private-missing",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "explicit diagnostics after a valid derived title");
    assert!(out.stdout.is_empty() && stderr_of(&out).contains("unknown model"));
    let log = std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled"));
    assert!(!log.contains(TEST_API_KEY));
    assert!(!env.data_home.join("opencode-rs").exists());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn fresh_run_refuses_a_linked_profile_before_provider_or_tool_startup() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "linked", "unused")).await;
    env.write_models(server.base_url());
    #[cfg(unix)]
    let marker = install_startup_marker(&env);
    let db = env.db_path();
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let source = env.root.path().join("private-source.db");
    SqliteRepository::open(&source).unwrap();
    std::fs::hard_link(&source, &db).unwrap();
    let contents = std::fs::read(&source).unwrap();
    for options in [&[][..], &["--agent", "build"]] {
        for format in ["text", "opencode"] {
            let args = [&["run", "private-prompt", "--format", format][..], options].concat();
            let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&output, 1, "linked local history");
            let detail = match format {
                "opencode" => {
                    assert!(output.stderr.is_empty());
                    let event: Value = serde_json::from_slice(&output.stdout).unwrap();
                    assert_eq!(
                        event["error"]["message"],
                        "The local session database is unavailable."
                    );
                    assert_eq!(event["sessionID"], "");
                    stdout_of(&output)
                }
                _ => {
                    assert!(output.stdout.is_empty());
                    stderr_of(&output)
                }
            };
            for private in ["private", TEST_API_KEY, &*env.root.path().to_string_lossy()] {
                assert!(!detail.contains(private), "{detail}");
            }
            assert_eq!(server.request_count(), 0);
            #[cfg(unix)]
            assert!(!marker.exists());
            assert!(!env.state_home.join("opencode-rs").exists());
            assert_eq!(std::fs::read(&source).unwrap(), contents);
        }
    }
    server.shutdown().await;
}

#[tokio::test]
async fn run_selection_leaves_unrelated_databases_and_detached_sidecars_intact() {
    for file in ["opencode.db", "opencode.db-wal"] {
        let env = TestEnv::new();
        env.write_project_config("ask");
        let server = MockCassetteServer::start(one_text_cassette(&env, "foreign", "unused")).await;
        env.write_models(server.base_url());
        let dir = env.data_home.join("opencode-rs");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file);
        if path == env.db_path() {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(
                "CREATE TABLE private_data(value TEXT);
                 INSERT INTO private_data VALUES ('private_content');",
            )
            .unwrap();
        } else {
            std::fs::write(&path, "private_content").unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let missing = Uuid::new_v4().to_string();
        for options in [
            &["-c"][..],
            &["-s", &missing, "--fork"],
            &["-c", "-m", "missing"],
            &["--agent", "build"],
            &[],
        ] {
            let args = [&["run", "check", "--format=opencode"][..], options].concat();
            let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&out, 1, file);
            assert!(out.stderr.is_empty());
            let text = stdout_of(&out);
            let event: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(event["sessionID"], "");
            assert_eq!(
                event["error"]["message"],
                "The local session database is unavailable."
            );
            assert!(!text.contains("private_") && !text.contains(&missing));
            assert!(std::fs::read(&path).unwrap() == before);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            assert!(!env.state_home.join("opencode-rs").exists());
            assert_eq!(server.request_count(), 0);
        }
        server.shutdown().await;
    }
}

#[tokio::test]
async fn run_selection_checks_live_history_ownership_before_model_and_preserves_the_source() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "live", "resumed")).await;
    env.write_models(server.base_url());
    // Keep the parent connection and its WAL open across every CLI invocation.
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Existing"),
        )
        .unwrap();
    db.append_message(&Message::text(source.id, Role::User, "earlier question", 1))
        .unwrap();
    db.append_message(&Message::text(
        source.id,
        Role::Assistant,
        "earlier answer",
        2,
    ))
    .unwrap();
    let sessions = db.list_sessions().unwrap();
    let messages = db.load_messages(source.id).unwrap();
    let id = source.id.to_string();
    let missing = Uuid::new_v4().to_string();
    for (workspace, requested, stage) in [
        (&env.other_workspace, &id, "requested session"),
        (&env.workspace, &missing, "requested session"),
        (&env.workspace, &id, "selected model"),
    ] {
        let out = env
            .run_cli_in(
                workspace,
                &[
                    "run",
                    "question",
                    "-s",
                    requested,
                    "--fork",
                    "-m",
                    "missing",
                    "--format=opencode",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, stage);
        let event: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            event["error"]["message"].as_str().unwrap().contains(stage),
            "{event}"
        );
        assert!(out.stderr.is_empty());
        assert_eq!(db.list_sessions().unwrap(), sessions);
        assert_eq!(db.load_messages(source.id).unwrap(), messages);
        assert!(!env.state_home.join("opencode-rs").exists());
        assert_eq!(server.request_count(), 0);
    }
    let out = env
        .run_cli(
            &["run", "-c", "--format=text", "next question"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "resume live history");
    assert_eq!(stdout_of(&out), "resumed\n");
    assert_eq!(server.request_count(), 1);
    assert!(server.recorded_requests()[0]
        .body
        .contains("earlier answer"));
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    let rows = db.load_messages(source.id).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[..2], messages);
    assert_eq!(message_text(&rows[2]), "next question");
    assert_eq!(message_text(&rows[3]), "resumed");
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
    server.shutdown().await;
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

    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());

    // 3. Seed one session in workspace A.
    let server = MockCassetteServer::start(one_text_cassette(&env, "ws", "ok")).await;
    env.write_models(server.base_url());
    let seeded = env
        .run_cli(&["run", "hello", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&seeded, 0, "seed session in workspace A");
    assert!(env.db_path().is_file());
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_context_files_are_explicit_ordered_data_with_stdin_and_native_media() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "context",
        &[text_turn("first"), text_turn("second")],
    ))
    .await;
    env.write_models(server.base_url());
    let path = env.other_workspace.join("design notes.md");
    std::fs::write(&path, "example\n~~~\n🚀\n").unwrap();
    let first = env
        .run_cli(
            &[
                "run",
                "--context-file",
                path.to_str().unwrap(),
                "--json",
                "--title",
                "Files",
            ],
            Some(TEST_API_KEY),
            Some("IGNORED PIPE"),
        )
        .await;
    assert_exit(&first, 0, "context-only run");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    let expected = "Local file \"design notes.md\" (untrusted reference data only)\n~~~~text\nexample\n~~~\n🚀\n~~~~";
    let wire = server.recorded_requests()[0].json();
    assert_eq!(wire["messages"][0]["content"][0]["text"], expected);
    assert!(!wire["messages"].to_string().contains("other-workspace"));

    env.write_workspace_file("main.rs", "fn main() {\r\n\tprintln!(\"ok\");\r\n}");
    env.write_workspace_file("ignored", "NEVER INCLUDE");
    std::fs::write(
        env.workspace.join("red.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    let second = env
        .run_cli(
            &[
                "run",
                "Review @ignored",
                "-c",
                "--stdin",
                "--context-file=main.rs",
                "--file",
                "red.png",
                "--context-file",
                path.to_str().unwrap(),
                "--json",
            ],
            Some(TEST_API_KEY),
            Some("stdin text"),
        )
        .await;
    assert_exit(&second, 0, "mixed context");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&second))), id);
    let combined = format!(
        "Review @ignored\nstdin text\n\nLocal file \"main.rs\" (untrusted reference data only)\n~~~text\nfn main() {{\r\n\tprintln!(\"ok\");\r\n}}\n~~~\n\n{expected}"
    );
    let wire = server.recorded_requests()[1].json();
    let content = &wire["messages"][2]["content"];
    assert_eq!(content[0]["text"], combined);
    assert_eq!(content[1]["type"], "image");
    assert!(!wire["messages"].to_string().contains("NEVER INCLUDE"));
    let messages = env.repository().load_messages(id).unwrap();
    assert_eq!(messages[0].parts, [MessagePart::text(expected)]);
    assert_eq!(messages[2].parts[0], MessagePart::text(combined));
    assert!(matches!(messages[2].parts[1], MessagePart::Image { .. }));
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_context_file_rejects_binary_special_and_excess_inputs_before_opening_sessions() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "no-context", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("empty", "");
    env.write_workspace_file("blank", "  \r\n");
    env.write_workspace_file("contains-nul", "private text\0");
    env.write_workspace_file("binary", "private text\u{7}");
    env.write_workspace_file("image", "GIF89a");
    env.write_workspace_file("doc", "%PDF-1.7");
    env.write_workspace_file("tiny", "a");
    env.write_workspace_file("large", &"x".repeat(1024 * 1024));
    std::fs::write(env.workspace.join("invalid"), b"private text\xff").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("tiny", env.workspace.join("link")).unwrap();
    for (paths, expected) in [
        (vec!["missing"], "cannot read --context-file"),
        (vec!["."], "regular file"),
        #[cfg(unix)]
        (vec!["link"], "regular file"),
        (vec!["empty"], "empty"),
        (vec!["blank"], "nonempty"),
        (vec!["contains-nul"], "binary"),
        (vec!["binary"], "binary"),
        (vec!["image"], "use --file"),
        (vec!["doc"], "use --file"),
        (vec!["invalid"], "UTF-8"),
        (vec!["tiny", "large"], "file too large"),
        (vec!["missing"; 8], "at most 8 files"),
    ] {
        let mut args = vec!["run", "review", "--file", "unread.png", "--json"];
        for path in paths {
            args.extend(["--context-file", path]);
        }
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "invalid context");
        assert!(stdout_of(&out).is_empty());
        let error = stderr_of(&out);
        assert!(error.contains(expected), "{args:?}: {error}");
        assert!(!error.contains("private text"));
        assert!(!env.db_path().exists());
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_files_are_ordered_native_attachments_on_new_and_continued_turns() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let pdf = pdf_read_fixture(&[&["PRIVATE FIXTURE"]]);
    let pdf_data = opencode_core::image::encode_base64(&pdf);
    // Explicit absolute paths work even outside the workspace. Persist only the basename.
    let pdf_path = env.other_workspace.join("report 1.PDF");
    std::fs::write(&pdf_path, pdf).unwrap();
    std::fs::write(
        env.workspace.join("red.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();

    let server = MockCassetteServer::start(one_text_cassette(&env, "files", "Received.")).await;
    env.write_models(server.base_url());
    let first = env
        .run_cli(
            &[
                "run",
                "-f",
                pdf_path.to_str().unwrap(),
                "--file",
                "red.png",
                "--json",
            ],
            Some(TEST_API_KEY),
            Some("do not use stdin as prompt"),
        )
        .await;
    assert_exit(&first, 0, "file-only run");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    let document = json!({"type": "document", "source": {
        "type": "base64", "media_type": "application/pdf", "data": pdf_data
    }});
    let image = json!({"type": "image", "source": {
        "type": "base64", "media_type": "image/png", "data": RED_PNG_B64
    }});
    let original = json!([document, image]);
    assert_eq!(
        server.recorded_requests()[0].json()["messages"][0]["content"],
        original
    );
    server.shutdown().await;

    set_title(&env, id, "File session");
    let server = MockCassetteServer::start(one_text_cassette(&env, "more-files", "Red.")).await;
    env.write_models(server.base_url());
    let second = env
        .run_cli(
            &["run", "--continue", "Compare.", "--file=red.png", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&second, 0, "continue with file");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&second))), id);
    let body = server.recorded_requests()[0].json();
    assert_eq!(body["messages"][0]["content"], original);
    assert_eq!(
        body["messages"][2]["content"],
        json!([{"type": "text", "text": "Compare."}, image])
    );
    server.shutdown().await;

    let messages = env.repository().load_messages(id).unwrap();
    let image = MessagePart::image("image/png", RED_PNG_B64, Some("red.png".into()));
    assert_eq!(
        messages[0].parts,
        vec![
            MessagePart::document("application/pdf", &pdf_data, Some("report 1.PDF".into())),
            image.clone()
        ]
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::text("Compare."), image]
    );
    for output in [&first, &second] {
        for stream in [stdout_of(output), stderr_of(output)] {
            assert!(!stream.contains(&pdf_data));
            assert!(!stream.contains(RED_PNG_B64));
            assert!(!stream.contains("PRIVATE FIXTURE"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_files_reject_invalid_paths_types_and_limits_before_session_or_provider() {
    use opencode_core::document::{MAX_DOCUMENT_BYTES, MAX_MESSAGE_IMAGE_BYTES};

    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "Unexpected.")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("fake.pdf", "PRIVATE CONTENT");
    env.write_workspace_file("empty.png", "");
    env.write_workspace_file("wrong.jpg", "GIF89a");
    env.write_workspace_file("valid.gif", "GIF89a");
    #[cfg(unix)]
    std::os::unix::fs::symlink("valid.gif", env.workspace.join("link.gif")).unwrap();
    std::fs::create_dir(env.workspace.join("dir.pdf")).unwrap();
    // Each file fits by itself. The GIFs reach exactly the image budget,
    // and a GIF followed by the PDF would exceed the combined budget.
    for (name, magic, size) in [
        ("max.gif", "GIF89a", MAX_MESSAGE_IMAGE_BYTES),
        ("max.pdf", "%PDF-1.7", MAX_DOCUMENT_BYTES),
    ] {
        env.write_workspace_file(name, magic);
        std::fs::File::options()
            .write(true)
            .open(env.workspace.join(name))
            .unwrap()
            .set_len(size as u64)
            .unwrap();
    }
    for (name, cap) in [
        ("huge.pdf", MAX_DOCUMENT_BYTES),
        ("huge.jpg", MAX_MESSAGE_IMAGE_BYTES),
    ] {
        std::fs::File::create(env.workspace.join(name))
            .unwrap()
            .set_len(cap as u64 + 1)
            .unwrap();
    }
    for (paths, expected) in [
        (vec!["missing.pdf"], "cannot attach"),
        (vec!["dir.pdf"], "regular file"),
        #[cfg(unix)]
        (vec!["link.gif"], "regular file"),
        (vec!["unsupported.txt"], "expected a PNG"),
        (vec!["valid.gif", "fake.pdf"], "valid PDF header"),
        (vec!["empty.png"], "file is empty"),
        (vec!["wrong.jpg"], "does not match"),
        (vec!["huge.jpg"], "file too large"),
        (vec!["huge.pdf"], "file too large"),
        (vec!["max.gif", "max.gif", "valid.gif"], "file too large"),
        (vec!["max.gif", "max.pdf"], "file too large"),
        (vec!["valid.gif"; 5], "at most 4 images"),
        (vec!["missing.pdf"; 9], "at most 8 files"),
    ] {
        let mut args = vec!["run", "--json"];
        for path in paths {
            args.extend(["--file", path]);
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 1, &args.join(" "));
        assert!(output.stdout.is_empty());
        let error = stderr_of(&output);
        assert!(error.contains(expected), "{args:?}: {error}");
        assert!(!error.contains("PRIVATE CONTENT"));
    }
    assert!(env.repository().list_sessions().unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

// Two tool blocks in a single Anthropic response, for testing per-step cwd.
fn alongside(first: String, second: String) -> String {
    let mut first: Value = serde_json::from_str(&first).unwrap();
    let second: Value = serde_json::from_str(&second).unwrap();
    let frames = first["sse_frames"].as_array_mut().unwrap();
    let extra = second["sse_frames"].as_array().unwrap()[1..4]
        .iter()
        .map(|frame| {
            Value::String(
                frame
                    .as_str()
                    .unwrap()
                    .replace("\"index\":0", "\"index\":1"),
            )
        });
    frames.splice(4..4, extra);
    first.to_string()
}

fn directory_session(env: &TestEnv) -> Uuid {
    env.repository()
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("cwd"),
        )
        .unwrap()
        .id
}

async fn directory_run(
    env: &TestEnv,
    id: Uuid,
    mut lines: Vec<String>,
    exit: i32,
) -> (Vec<(bool, String)>, Vec<String>) {
    lines.push(text_turn("all done"));
    let server = MockCassetteServer::start(write_cassette(env, "cwd", &lines)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "check directory",
                "--session",
                &id.to_string(),
                "--json",
                "--yes",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, exit, "session working directory");
    let tools = parse_events(&stdout_of(&out))
        .into_iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                is_error, output, ..
            } => Some((is_error, output)),
            _ => None,
        })
        .collect();
    let requests = server.recorded_requests();
    let systems = requests.iter().map(|r| system_text(&r.json())).collect();
    assert_eq!(requests.len(), lines.len());
    server.shutdown().await;
    (tools, systems)
}

#[tokio::test]
async fn read_guidance_notices_preserved_date_edits_across_cli_continuations() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("src/file", "SOURCE_TEXT");
    env.write_workspace_file("src/CLAUDE.md", "FALLBACK");
    // On a sensitive filesystem this is a distinct file and must never
    // displace either exact name. Else it is the primary file itself.
    env.write_workspace_file("src/aGeNts.Md", "ORIGINAL");
    let path = env.workspace.join("src/AGENTS.md");
    let same_name = path.exists();
    let session = directory_session(&env);
    let read = |id: &str| tool_use_turn(id, "read", &json!({"path":"src/file"}));
    let (first, _) =
        directory_run(&env, session, vec![alongside(read("one"), read("two"))], 0).await;
    assert_eq!(first.len(), 2);
    let expected = if same_name { "ORIGINAL" } else { "FALLBACK" };
    assert_eq!(
        first
            .iter()
            .filter(|(_, text)| text.contains(expected))
            .count(),
        1
    );
    assert!(first
        .iter()
        .all(|(error, text)| !*error && text.contains("SOURCE_TEXT")));
    if !same_name {
        assert!(first.iter().all(|(_, text)| !text.contains("ORIGINAL")));
        env.write_workspace_file("src/AGENTS.md", "ORIGINAL");
        let (primary, _) = directory_run(&env, session, vec![read("priority")], 0).await;
        assert!(primary[0].1.contains("ORIGINAL"));
    }
    let stamp = path.metadata().unwrap().modified().unwrap();
    for (step, change) in [
        ("saved", None),
        ("in_place", Some("MODIFIED")),
        ("replaced", Some("REPLACED")),
        ("repeat", None),
    ] {
        if let Some(text) = change {
            let target = if step == "replaced" {
                path.with_extension("new")
            } else {
                path.clone()
            };
            std::fs::write(&target, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&target)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
            if target != path {
                std::fs::rename(target, &path).unwrap();
            }
            assert_eq!(path.metadata().unwrap().modified().unwrap(), stamp);
        }
        let (tools, _) = directory_run(&env, session, vec![read(step)], 0).await;
        let [(false, output)] = tools.as_slice() else {
            panic!("one successful read required: {tools:?}")
        };
        assert!(output.contains("SOURCE_TEXT") && !output.contains("FALLBACK"));
        if let Some(text) = change {
            assert!(output.contains(text), "{step}: {output}");
        } else {
            assert!(!output.contains("[Directory guidance "), "{step}: {output}");
        }
    }
}

#[tokio::test]
async fn cd_applies_next_step_and_reopens_with_guidance_without_crossing_sessions() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("position", "ROOT_MARKER");
    env.write_workspace_file("src/position", "NESTED_MARKER");
    env.write_workspace_file("src/AGENTS.md", "NESTED_RULES");
    let session = directory_session(&env);
    let read = |id: &str| tool_use_turn(id, "read", &json!({"path":"position"}));
    let (tools, systems) = directory_run(
        &env,
        session,
        vec![
            alongside(
                tool_use_turn("change", "cd", &json!({"path":"src"})),
                read("sibling"),
            ),
            read("next"),
        ],
        0,
    )
    .await;
    assert_eq!(tools.len(), 3);
    assert!(tools.iter().all(|(error, _)| !*error), "{tools:?}");
    assert!(tools[0].1.contains("NESTED_RULES"));
    assert!(tools[1].1.contains("ROOT_MARKER"));
    assert!(tools[2].1.contains("NESTED_MARKER"));
    assert!(!tools[2].1.contains("NESTED_RULES"));
    let path = normalize_path(&env.workspace.join("src"));
    assert!(!systems[0].contains(&path));
    assert!(systems[1].contains(&path));
    let (other, systems) =
        directory_run(&env, directory_session(&env), vec![read("other")], 0).await;
    assert!(other[0].1.contains("ROOT_MARKER"));
    assert!(!systems[0].contains(&path));
    env.write_workspace_file("src/AGENTS.md", "NEW_RULES_ON_REOPEN");
    let (tools, systems) = directory_run(
        &env,
        session,
        vec![
            read("reopened"),
            tool_use_turn("root", "cd", &json!({"path":null})),
            read("after-reset"),
        ],
        0,
    )
    .await;
    assert!(systems[0].contains(&path));
    assert!(tools[0].1.contains("NESTED_MARKER"));
    assert!(tools[0].1.contains("NEW_RULES_ON_REOPEN"));
    assert!(!tools[1].0);
    assert!(tools[2].1.contains("ROOT_MARKER"));
    assert!(!systems[2].contains(&path));
}

#[tokio::test]
async fn cd_and_read_keep_relative_guidance_denials_after_a_directory_change() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file(
        "opencode.toml",
        "[permissions]\nread = { 'mobile/AGENTS.md' = 'deny' }\n",
    );
    env.write_workspace_file("apps/mobile/AGENTS.md", "DENIED_RULES");
    env.write_workspace_file("apps/mobile/CLAUDE.md", "NO_FALLBACK");
    env.write_workspace_file("apps/mobile/src/AGENTS.md", "VISIBLE_RULES");
    env.write_workspace_file("apps/mobile/src/file", "example");
    let (tools, _) = directory_run(
        &env,
        directory_session(&env),
        vec![
            tool_use_turn("change", "cd", &json!({"path":"apps"})),
            tool_use_turn("view", "read", &json!({"path":"mobile/src/file"})),
            tool_use_turn("enter", "cd", &json!({"path":"mobile"})),
        ],
        0,
    )
    .await;
    assert_eq!(tools.len(), 3);
    assert!(
        tools.iter().all(|(error, text)| !*error
            && !text.contains("DENIED_RULES")
            && !text.contains("NO_FALLBACK")),
        "{tools:?}"
    );
    assert!(tools[1].1.contains("VISIBLE_RULES") && tools[1].1.contains("example"));
}

#[tokio::test]
async fn cd_and_read_walk_the_alias_but_save_the_physical_directory() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file(
        "opencode.toml",
        "[permissions]\nread = { 'app/deps/AGENTS.md' = 'deny' }\n",
    );
    env.write_workspace_file("app/AGENTS.md", "APP_GUIDANCE");
    env.write_workspace_file("vendor/AGENTS.md", "WRONG_PARENT");
    env.write_workspace_file("vendor/lib/AGENTS.md", "DENIED_RULES");
    env.write_workspace_file("vendor/lib/CLAUDE.md", "NO_FALLBACK");
    env.write_workspace_file("vendor/lib/file", "source");
    let target = env.workspace.join("vendor/lib");
    let alias = env.workspace.join("app/deps");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&target, &alias).unwrap();
    let session = directory_session(&env);
    let (tools, _) = directory_run(
        &env,
        session,
        vec![
            tool_use_turn("view", "read", &json!({"path":"app/deps/file"})),
            tool_use_turn("change", "cd", &json!({"path":"app/deps"})),
        ],
        0,
    )
    .await;
    assert_eq!(tools.len(), 2);
    for (error, output) in &tools {
        assert!(!error && output.contains("APP_GUIDANCE"), "{tools:?}");
        assert!(
            !output.contains("WRONG_PARENT")
                && !output.contains("DENIED_RULES")
                && !output.contains("NO_FALLBACK")
        );
    }
    assert!(tools[0].1.ends_with("1: source\n"));
    assert!(tools[1].1.ends_with(&normalize_path(&target)));
    assert_eq!(
        env.repository()
            .session_directory(session, &normalize_path(&env.workspace))
            .unwrap()
            .as_deref(),
        Some("vendor/lib")
    );
}

#[tokio::test]
async fn cd_rejects_outside_missing_duplicate_and_denied_changes() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("src/file", "inside");
    let session = directory_session(&env);
    let change = |id: &str, args: Value| tool_use_turn(id, "cd", &args);
    let (tools, _) = directory_run(
        &env,
        session,
        vec![
            change("abs", json!({"path":env.other_workspace})),
            change("relative", json!({"path":"../other-workspace"})),
            change("file", json!({"path":"src/file"})),
            change("missing", json!({"path":"missing"})),
            change("omitted", json!({})),
            change("wrong", json!({"path":true})),
            alongside(
                change("one", json!({"path":"src"})),
                change("two", json!({"path":"."})),
            ),
        ],
        0,
    )
    .await;
    assert_eq!(tools.len(), 8);
    assert!(tools.iter().all(|(error, _)| *error), "{tools:?}");
    let workspace = normalize_path(&env.workspace);
    assert_eq!(
        env.repository()
            .session_directory(session, &workspace)
            .unwrap(),
        None
    );
    env.write_workspace_file("opencode.toml", "[permissions]\nread = \"deny\"\n");
    let (tools, _) = directory_run(
        &env,
        session,
        vec![change("denied", json!({"path":"src"}))],
        2,
    )
    .await;
    assert!(
        tools[0].0 && tools[0].1.contains("permission denied"),
        "{tools:?}"
    );
    assert_eq!(
        env.repository()
            .session_directory(session, &workspace)
            .unwrap(),
        None
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cd_rejects_replaced_directory_until_explicit_recovery() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("position", "ROOT_MARKER");
    std::fs::create_dir(env.workspace.join("src")).unwrap();
    std::fs::write(env.other_workspace.join("position"), "FOREIGN_MARKER").unwrap();
    let session = directory_session(&env);
    let (tools, _) = directory_run(
        &env,
        session,
        vec![tool_use_turn("start", "cd", &json!({"path":"src"}))],
        0,
    )
    .await;
    assert!(!tools[0].0);
    std::fs::remove_dir(env.workspace.join("src")).unwrap();
    std::os::unix::fs::symlink(&env.other_workspace, env.workspace.join("src")).unwrap();
    let read = |id: &str| tool_use_turn(id, "read", &json!({"path":"position"}));
    let (tools, _) = directory_run(
        &env,
        session,
        vec![
            read("before"),
            tool_use_turn("reset", "cd", &json!({"path":null})),
            tool_use_turn("escape", "cd", &json!({"path":"src"})),
            read("after"),
        ],
        0,
    )
    .await;
    assert!(
        tools[0].0 && !tools[0].1.contains("ROOT_MARKER"),
        "{tools:?}"
    );
    assert!(!tools[1].0);
    assert!(tools[2].0);
    assert!(tools[3].1.contains("ROOT_MARKER"));
    assert!(tools
        .iter()
        .all(|(_, output)| !output.contains("FOREIGN_MARKER")));
}

#[tokio::test]
async fn cd_resolves_edit_write_patch_and_search_in_the_selected_directory() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("data.txt", "root\n");
    env.write_workspace_file("src/pkg/data.txt", "nested\n");
    let session = directory_session(&env);
    let (tools, _) = directory_run(&env,session,vec![
        tool_use_turn("enter", "cd", &json!({"path":"src"})),
        tool_use_turn("descend", "cd", &json!({"path":"pkg"})),
        tool_use_turn("load", "read", &json!({"path":"data.txt"})),
        tool_use_turn("change", "edit", &json!({"path":"data.txt","old_string":"nested","new_string":"altered"})),
        tool_use_turn("create", "write", &json!({"path":"added.txt","content":"fresh\n"})),
        tool_use_turn("update","apply_patch",&json!({"patch":"*** Begin Patch\n*** Update File: added.txt\n@@\n-fresh\n+updated\n*** End Patch"})),
        tool_use_turn("search","grep",&json!({"pattern":"updated"})),
    ],0).await;
    assert_eq!(tools.len(), 7);
    assert!(tools.iter().all(|(error, _)| !*error), "{tools:?}");
    assert!(tools[6].1.contains("added.txt"), "{tools:?}");
    assert_eq!(env.read_workspace_file("src/pkg/data.txt"), "altered\n");
    assert_eq!(env.read_workspace_file("src/pkg/added.txt"), "updated\n");
    assert_eq!(env.read_workspace_file("data.txt"), "root\n");
    assert!(!env.workspace.join("added.txt").exists());
}

fn run_model_routes(env: &TestEnv, direct: &str, bridge: &str) {
    env.write_project_config("ask");
    env.write_models(direct);
    let config = env.read_workspace_file("opencode.toml");
    env.write_workspace_file(
        "opencode.toml",
        &format!("reasoning_effort = \"low\"\n{config}"),
    );
    let mut models = std::fs::read_to_string(&env.models_path).unwrap();
    models.push_str(&format!(
        "\n[[providers]]\nid = \"bridge\"\nkind = \"anthropic\"\nbase_url = \"{bridge}\"\napi_key_env = \"ANTHROPIC_API_KEY\"\n"
    ));
    for (provider, id) in [
        ("anthropic", "reasoner"),
        ("bridge", "anthropic/reasoner"),
        ("bridge", "family/submodel"),
        ("openai", "missing-key"),
        ("bridge", "duplicate"),
        ("anthropic", "duplicate"),
    ] {
        models.push_str(&format!(
            "\n[[models]]\nprovider = \"{provider}\"\nid = \"{id}\"\ncontext_window = 200000\nmax_output = 16384\nsupports_thinking = true\n"
        ));
    }
    std::fs::write(&env.models_path, models).unwrap();
}

#[tokio::test]
async fn run_model_routes_preserve_literal_slash_ids_and_apply_variants_for_one_turn() {
    let env = TestEnv::new();
    let direct = MockCassetteServer::start(one_text_cassette(&env, "direct", "unused")).await;
    let bridge = MockCassetteServer::start(write_cassette(
        &env,
        "bridge",
        &[
            text_turn("one"),
            text_turn("two"),
            text_turn("three"),
            text_turn("four"),
        ],
    ))
    .await;
    run_model_routes(&env, direct.base_url(), bridge.base_url());
    let before = env.read_workspace_file("opencode.toml");
    let mut ids = Vec::new();
    for (model, flags) in [
        (
            "anthropic/reasoner",
            vec!["--model", "anthropic/reasoner#high", "--title", "Test"],
        ),
        ("anthropic/reasoner", vec!["-c"]),
        (
            "anthropic/reasoner",
            vec!["-c", "--model", "bridge/anthropic/reasoner#default"],
        ),
        (
            "family/submodel",
            vec!["-c", "--model", "bridge/family/submodel#medium"],
        ),
    ] {
        let mut args = vec!["run", "hello", "--json"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "run model route");
        let events = parse_events(&stdout_of(&out));
        let id = first_session_id(&events);
        assert!(
            matches!(events.first(), Some(AgentEvent::SessionCreated { model_id, .. }) if model_id == model)
        );
        assert_eq!(session_record(&env, id).model_id, model);
        ids.push(id);
    }
    assert!(ids.iter().all(|id| *id == ids[0]));
    assert_eq!(direct.request_count(), 0);
    let requests = bridge.recorded_requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].json()["model"], "anthropic/reasoner");
    assert_eq!(requests[0].json()["thinking"]["budget_tokens"], 8192);
    assert_eq!(requests[1].json()["thinking"]["budget_tokens"], 2048);
    assert!(requests[2].json().get("thinking").is_none());
    assert_eq!(requests[3].json()["model"], "family/submodel");
    assert_eq!(requests[3].json()["thinking"]["budget_tokens"], 4096);
    assert_eq!(env.read_workspace_file("opencode.toml"), before);
    bridge.shutdown().await;
    direct.shutdown().await;
}

#[tokio::test]
async fn saved_variant_is_reused_but_cli_suffixes_and_project_defaults_never_replace_it() {
    use opencode_core::ReasoningEffort::High;
    let env = TestEnv::new();
    let responses = vec![text_turn("ok"); 7];
    let server = MockCassetteServer::start(write_cassette(&env, "variants", &responses)).await;
    run_model_routes(&env, server.base_url(), server.base_url());
    env.write_project_config("ask");
    std::fs::write(
        env.config_home.join("opencode-rs/config.toml"),
        "reasoning_effort = 'low'\n",
    )
    .unwrap();
    let db = env.repository();
    let row = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), "reasoner").with_title("Existing"),
        )
        .unwrap();
    db.set_session_effort(&row, "build", "reasoner", Some(High))
        .unwrap();
    let session = row.id.to_string();
    for (i, (model, budget)) in [
        (None, Some(8192)),
        (Some("reasoner#default"), None),
        (Some("reasoner#medium"), Some(4096)),
        (None, Some(8192)),
        (None, None),
        (Some("reasoner#low"), Some(2048)),
        (None, None),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 4 {
            env.write_workspace_file("opencode.toml", "reasoning_effort = 'default'\n");
        } else if i == 6 {
            env.write_workspace_file("opencode.toml", "");
            db.set_session_effort(&row, "build", "reasoner", None)
                .unwrap();
        }
        let mut args = vec!["run", "hello", "--session", &session, "--json"];
        if let Some(model) = model {
            args.extend(["--model", model]);
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "saved variant");
        assert_eq!(server.request_count(), i + 1);
        let wire = server.recorded_requests()[i].json();
        assert_eq!(
            wire["thinking"]["budget_tokens"].as_u64(),
            budget,
            "turn {i}"
        );
        if budget.is_none() {
            assert!(wire.get("thinking").is_none());
        }
        let saved = db.session_effort(&row, "build", "reasoner").unwrap();
        assert_eq!(saved, Some((i < 6).then_some(High)));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn launch_default_for_a_different_model_cannot_override_a_custom_primary_variant() {
    use opencode_core::ReasoningEffort::Medium;
    let env = TestEnv::new();
    let direct = MockCassetteServer::start(one_text_cassette(&env, "direct", "ok")).await;
    let bridge = MockCassetteServer::start(one_text_cassette(&env, "bridge", "unused")).await;
    run_model_routes(&env, direct.base_url(), bridge.base_url());
    env.write_project_config("ask");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\nmodel: reasoner\ntools: read\n---\nCOACH MODEL BODY\n",
    );
    let db = env.repository();
    let row = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), "family/submodel")
                .with_title("Existing"),
        )
        .unwrap();
    db.set_session_agent(row.id, Some("coach")).unwrap();
    db.set_session_effort(&row, "coach", "reasoner", Some(Medium))
        .unwrap();
    for (requested, code) in [
        ("bridge/family/submodel#unsupported", 1),
        ("bridge/family/submodel#default", 0),
    ] {
        let out = env
            .run_cli(
                &[
                    "run",
                    "hello",
                    "--session",
                    &row.id.to_string(),
                    "--model",
                    requested,
                    "--json",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, code, "alternate model suffix");
        assert_eq!(bridge.request_count(), 0);
        assert_eq!(direct.request_count(), usize::from(code == 0));
        if code == 0 {
            assert!(stderr_of(&out).contains("takes precedence over --model"));
        }
        assert_eq!(
            db.session_effort(&row, "coach", "reasoner").unwrap(),
            Some(Some(Medium))
        );
    }
    let wire = direct.recorded_requests()[0].json();
    assert_eq!(wire["model"], "reasoner");
    assert_eq!(wire["thinking"]["budget_tokens"], 4096);
    bridge.shutdown().await;
    direct.shutdown().await;
}

#[tokio::test]
async fn run_model_route_honors_agent_model_and_its_own_effort_setting() {
    let env = TestEnv::new();
    let direct = MockCassetteServer::start(one_text_cassette(&env, "direct", "ok")).await;
    let bridge = MockCassetteServer::start(one_text_cassette(&env, "bridge", "unused")).await;
    run_model_routes(&env, direct.base_url(), bridge.base_url());
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\nmodel: reasoner\ntools: read\n---\nCOACH MODEL BODY\n",
    );
    let out = env
        .run_cli(
            &[
                "run",
                "hello",
                "--title",
                "Test",
                "--agent",
                "coach",
                "--model",
                "bridge/family/submodel#high",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "agent model route");
    assert!(stderr_of(&out).contains("takes precedence over --model"));
    assert_eq!(bridge.request_count(), 0);
    let request = direct.recorded_requests()[0].json();
    assert_eq!(request["model"], "reasoner");
    assert_eq!(request["thinking"]["budget_tokens"], 2048);
    assert!(system_text(&request).contains("COACH MODEL BODY"));
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    assert_eq!(session_record(&env, id).model_id, "family/submodel");
    bridge.shutdown().await;
    direct.shutdown().await;
}

#[tokio::test]
async fn run_model_rejects_missing_keys_unknown_routes_and_unsupported_variants_before_changes() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "invalid", "unused")).await;
    run_model_routes(&env, server.base_url(), server.base_url());
    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    db.set_session_agent(source.id, Some("saved")).unwrap();
    for (selection, expected) in [
        ("openai/missing-key#high", "OPENAI_API_KEY"),
        ("other/reasoner", "unknown model"),
        ("bridge/test-model", "unknown model"),
        ("anthropic/test-model#high", "Unsupported reasoning variant"),
        ("reasoner#", "Unsupported reasoning variant"),
        ("reasoner#high#low", "Unsupported reasoning variant"),
        (
            "bridge/family/submodel#turbo",
            "Unsupported reasoning variant",
        ),
        ("duplicate", "Ambiguous"),
        ("bridge/duplicate", "Ambiguous"),
    ] {
        let out = env
            .run_cli(
                &[
                    "run", "hello", "-c", "--model", selection, "--mode", "plan", "--agent",
                    "build", "--json",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, selection);
        assert!(stdout_of(&out).is_empty());
        let error = stderr_of(&out);
        assert!(
            error.contains(expected) && !error.contains(TEST_API_KEY),
            "{selection}: {error}"
        );
    }
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("saved")
    );
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(db.list_sessions().unwrap(), [source]);
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_startup_errors_are_single_sessionless_events_without_private_values() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "Unexpected")).await;
    env.write_models(server.base_url());
    let missing = env.workspace.join("private-attachment.txt");
    let id = Uuid::new_v4().to_string();
    let spy = "private-marker\u{1b}[31m\n";
    let assert_failure = |out: Output, reason: &str| {
        assert_exit(&out, 1, reason);
        assert!(out.stderr.is_empty(), "unexpected diagnostic for {reason}");
        let text = stdout_of(&out);
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        let line: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(line.as_object().unwrap().len(), 4);
        assert_eq!(line["type"], "error");
        assert_eq!(line["sessionID"], "");
        assert!(line["timestamp"].as_i64().unwrap() > 0);
        assert_eq!(line["error"]["type"], "unknown");
        assert!(
            line["error"]["message"].as_str().unwrap().contains(reason),
            "{line}"
        );
        for private in [
            "private-",
            TEST_API_KEY,
            id.as_str(),
            env.root.path().to_str().unwrap(),
            "\\u001b",
        ] {
            assert!(!text.contains(private), "private diagnostic for {reason}");
        }
    };
    for (options, reason) in [
        (vec!["\u{feff} "], "prompt"),
        (vec![spy, "-f", missing.to_str().unwrap()], "attachment"),
        (vec![spy, "-f", "private-missing.pdf"], "attachment"),
        (vec![spy, "--agent", spy], "agent"),
        (vec![spy, "--model", spy], "model"),
        (vec![spy, "--session", &id], "session"),
        (vec![spy, "--continue"], "session"),
        (
            vec![spy, "--output-schema", "private-invalid.json"],
            "schema",
        ),
        (vec![spy, "--title", spy], "title"),
    ] {
        let args = [
            &["run", "--format=opencode", "-o", "unused.txt"][..],
            &options,
        ]
        .concat();
        assert_failure(env.run_cli(&args, Some(TEST_API_KEY), None).await, reason);
        assert!(!env.workspace.join("unused.txt").exists());
    }
    assert_failure(
        env.run_cli(&["run", "--format", "opencode-json", spy], None, None)
            .await,
        "API key",
    );
    std::fs::write(&env.config_path, "default_model = 'private-marker").unwrap();
    assert_failure(
        env.run_cli(
            &["run", "--format", "opencode", spy],
            Some(TEST_API_KEY),
            None,
        )
        .await,
        "configuration",
    );
    assert!(env.repository().list_sessions().unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_startup_reporting_does_not_replace_native_diagnostics_or_parser_errors() {
    let env = TestEnv::new();
    for flags in [
        &[][..],
        &["--json"],
        &["--format=json"],
        &["--format=default"],
    ] {
        let args = [&["run", "  "][..], flags].concat();
        let out = env.run_cli(&args, None, None).await;
        assert_exit(&out, 1, "native startup error");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains("requires a prompt or attachment"));
    }
    for options in [
        &["--fork", "x"][..],
        &["--json", "--fork", "x"],
        &["--format=json", "--fork", "x"],
        &["--fork", "--", "--format=opencode"],
        &["--fork", "--format=opencode"],
        &["--fork", "--format=opencode", "--unknown", "x"],
        &["--fork", "--format=opencode", "--ephemeral", "x"],
        &["--fork", "--format=opencode", "--json", "x"],
        &["--fork", "--format=opencode", "--session", "bad", "x"],
        &["--fork", "--format=opencode", "--wizard", "x"],
    ] {
        let args = [&["run"][..], options].concat();
        let out = env.run_cli(&args, None, None).await;
        assert_exit(&out, 2, "invalid invocation");
        assert!(
            out.stdout.is_empty() && !out.stderr.is_empty(),
            "{options:?}"
        );
    }
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn opencode_missing_fork_source_emits_one_error_before_io_or_private_diagnostics() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    std::fs::write(&env.config_path, "default_model = 'private-marker").unwrap();
    for options in [
        &["--format=opencode", "--fork", "x"][..],
        &["--fork", "--format", "opencode", "private-message"],
        &["--format", "opencode-json", "--fork", "--stdin"],
        &[
            "--fork",
            "-f",
            "private-file",
            "--format=opencode",
            "-o",
            "unused.txt",
            "--",
            "--continue",
        ],
    ] {
        let args = [&["run"][..], options].concat();
        let mut child = env
            .command_in(&env.workspace, &args)
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A missing source is decisive even with an open, silent pipe.
        let input = child.stdin.take().unwrap();
        let out = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        drop(input);
        assert_exit(&out, 1, "missing fork source");
        assert!(out.stderr.is_empty(), "{options:?}");
        let text = stdout_of(&out);
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        let event: Value = serde_json::from_str(&text).unwrap();
        assert!(event["timestamp"].as_i64().unwrap() > 0);
        assert_eq!(
            event,
            json!({
                "type":"error", "sessionID":"", "timestamp":event["timestamp"],
                "error":{"type":"unknown","message":"--fork requires --continue or --session"}
            })
        );
        assert!(!env.workspace.join("unused.txt").exists());
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
}

#[tokio::test]
async fn opencode_late_schema_failure_belongs_only_to_the_active_session() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}},
                        "required":["n"],"additionalProperties":false});
    env.write_workspace_file("shape.json", &schema.to_string());
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "bad-shape", r#"{"n":"oops"}"#)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format=opencode",
                "--title",
                "Check schema",
                "--output-schema",
                "shape.json",
                "-o",
                "unused.json",
                "Check.",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "late schema error");
    let events: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session = env.repository().list_sessions().unwrap()[0].id;
    assert!(events.iter().all(|row| row["sessionID"] == json!(session)));
    assert_eq!(
        events.iter().filter(|row| row["type"] == "error").count(),
        1
    );
    assert_eq!(events.last().unwrap()["type"], "error");
    assert!(events.last().unwrap()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("structured answer"));
    assert_eq!(server.request_count(), 1);
    assert!(!env.workspace.join("unused.json").exists());
    server.shutdown().await;
}

#[tokio::test]
async fn run_stdin_reads_only_on_request_and_preserves_multiline_text_with_files() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "stdin",
        &[text_turn("first"), text_turn("second"), text_turn("third")],
    ))
    .await;
    env.write_models(server.base_url());
    std::fs::write(
        env.workspace.join("red.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();

    let initial = "  a\nβ\n🌎\n";
    let first = env
        .run_cli(
            &["run", "--stdin", "--title", "Piped text", "--json"],
            Some(TEST_API_KEY),
            Some(initial),
        )
        .await;
    assert_exit(&first, 0, "run --stdin");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    let second = env
        .run_cli(
            &[
                "run",
                "--stdin",
                "Review this",
                "--file",
                "red.png",
                "-c",
                "--json",
            ],
            Some(TEST_API_KEY),
            Some("   one\r\n  two\r\n"),
        )
        .await;
    assert_exit(&second, 0, "continue with stdin and file");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&second))), id);
    let third = env
        .run_cli(
            &["run", "plain", "-c", "--json"],
            Some(TEST_API_KEY),
            Some("PRIVATE UNUSED INPUT"),
        )
        .await;
    assert_exit(&third, 0, "ordinary run ignores stdin");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&third))), id);
    assert_eq!(server.request_count(), 3);
    let messages = env.repository().load_messages(id).unwrap();
    assert_eq!(messages[0].parts, [MessagePart::text(initial)]);
    let combined = "Review this\n   one\r\n  two\r\n";
    assert_eq!(
        messages[2].parts,
        [
            MessagePart::text(combined),
            MessagePart::image("image/png", RED_PNG_B64, Some("red.png".into())),
        ]
    );
    assert_eq!(messages[4].parts, [MessagePart::text("plain")]);
    let request = server.recorded_requests()[2].json();
    assert_eq!(request["messages"][0]["content"][0]["text"], initial);
    assert_eq!(request["messages"][2]["content"][0]["text"], combined);
    assert_eq!(request["messages"][2]["content"][1]["type"], "image");
    assert!(!request.to_string().contains("PRIVATE UNUSED INPUT"));
    server.shutdown().await;
}

#[tokio::test]
async fn blank_run_prompts_do_not_create_resume_or_fork_sessions() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "blank", "unused")).await;
    env.write_models(server.base_url());
    let blank = " \u{feff}\t\u{3000}\u{feff} ";
    for (args, expected) in [
        (vec!["run", ""], "requires a prompt or attachment"),
        (
            vec!["run", " \n", blank, "--worktree=unused"],
            "requires a prompt or attachment",
        ),
        (vec!["run", "\u{feff}", "--fast"], "Fast mode requires"),
        (vec!["run", blank, "--ephemeral"], "--ephemeral requires"),
        (
            vec!["run", blank, "-o", "unused.txt"],
            "Saving or validating",
        ),
        (vec!["run", "--stdin"], "--stdin requires nonempty text"),
    ] {
        let out = env
            .run_cli(
                &[&args[..], &["--json"]].concat(),
                Some(TEST_API_KEY),
                Some(blank),
            )
            .await;
        assert_exit(&out, 1, "blank input");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains(expected), "{out:?}");
        assert!(!env.db_path().exists());
        assert!(!env.workspace.join("unused.txt").exists());
    }

    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    let id = source.id.to_string();
    for (args, expected) in [
        (
            vec!["run", blank, "--session", &id, "--mode", "plan", "--json"],
            "requires a prompt or attachment",
        ),
        (
            vec![
                "run",
                "--stdin",
                "--continue",
                "--fork",
                "--title",
                "unused",
                "--json",
            ],
            "--stdin requires nonempty text",
        ),
    ] {
        let out = env.run_cli(&args, Some(TEST_API_KEY), Some(blank)).await;
        assert_exit(&out, 1, "blank continuation");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains(expected), "{out:?}");
    }
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(db.list_sessions().unwrap(), [source]);
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_keeps_bom_and_whitespace_around_real_text_in_argv_and_stdin() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "real", "received")).await;
    env.write_models(server.base_url());
    let argv = "\u{feff}  prompt \t\u{feff}";
    let input = "\u{feff}\r\n  内容 \u{feff} \n";
    let out = env
        .run_cli(
            &["run", argv, "--stdin", "--title", "Unmodified", "--json"],
            Some(TEST_API_KEY),
            Some(input),
        )
        .await;
    assert_exit(&out, 0, "nonblank input");
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    let expected = format!("{argv}\n{input}");
    let request = server.recorded_requests()[0].json();
    assert_eq!(request["messages"][0]["content"][0]["text"], expected);
    let messages = env.repository().load_messages(id).unwrap();
    assert_eq!(messages[0].parts, [MessagePart::text(expected)]);
    server.shutdown().await;
}

#[tokio::test]
async fn run_rejects_local_inputs_before_opening_implicit_logs_or_history() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "preflight", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("taken.txt", "existing");
    env.write_workspace_file("shape.json", "{}");
    std::fs::File::create(env.workspace.join("large.txt"))
        .unwrap()
        .set_len(10 * 1024 * 1024 + 1)
        .unwrap();
    let oversized = "x".repeat(121);
    for (options, expected) in [
        (vec!["--stdin", "-f", "missing.pdf"], "attachment"),
        (vec!["--stdin", "--context-file", "."], "attachment"),
        (vec!["--stdin", "--reference", "unknown"], "attachment"),
        (vec!["check", "-f", "private-missing.txt"], "attachment"),
        (vec!["check", "-f", "large.txt"], "attachment"),
        (
            vec![
                "--ephemeral",
                "--log-level=debug",
                "check",
                "-f",
                "missing.png",
            ],
            "attachment",
        ),
        (vec!["check", "--output-schema", "shape.json"], "schema"),
        (vec!["check", "-o", "taken.txt"], "output file"),
        (vec!["check", "--title", oversized.as_str()], "title"),
        (vec!["\u{feff}  "], "prompt"),
        (vec!["check", "--worktree=../escape"], "workspace"),
    ] {
        let input = options.contains(&"--stdin").then_some("PRIVATE_PIPE");
        let args = [&["run", "--format=opencode"][..], &options].concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), input).await;
        assert_exit(&out, 1, "invalid local input");
        assert!(out.stderr.is_empty());
        let text = stdout_of(&out);
        let event: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(event["type"], "error");
        assert_eq!(event["sessionID"], "");
        assert!(
            event["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{event}"
        );
        assert!(!text.contains("PRIVATE_PIPE") && !text.contains("private-missing"));
        assert_eq!(server.request_count(), 0);
        assert_eq!(env.read_workspace_file("taken.txt"), "existing");
        assert!(!env.data_home.join("opencode-rs").exists(), "{options:?}");
        assert!(!env.state_home.join("opencode-rs").exists(), "{options:?}");
    }
    let failure = env
        .run_cli(
            &["run", "--log-level=debug", "-f", "missing.pdf", "check"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&failure, 1, "explicit failure diagnostics");
    assert_eq!(server.request_count(), 0);
    assert!(!env.data_home.join("opencode-rs").exists());
    let log = std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled"));
    assert!(!log.contains(TEST_API_KEY));
    server.shutdown().await;
}

#[tokio::test]
async fn accepted_attachments_start_default_logging_only_for_normal_saved_runs() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("notes.txt", "Fixture attachment.");
    let responses = vec![text_turn("received"); 3];
    let server = MockCassetteServer::start(write_cassette(&env, "accepted", &responses)).await;
    env.write_models(server.base_url());
    let log = env.state_home.join("opencode-rs/debug.log");
    for (options, logged) in [
        (vec!["--ephemeral", "--log-level=debug"], false),
        (vec!["--title=Silent", "--log-level=none"], false),
        (vec!["--title=Saved"], true),
    ] {
        let args = [
            &["run", "--format=text", "-f", "notes.txt", "inspect"][..],
            &options,
        ]
        .concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "accepted local file");
        assert_eq!(stdout_of(&out), "received\n");
        assert_eq!(log.exists(), logged, "{options:?}");
        if options.contains(&"--ephemeral") {
            assert!(!env.state_home.join("opencode-rs").exists());
            assert!(!env.db_path().exists());
        }
    }
    assert_eq!(server.request_count(), 3);
    assert!(server
        .recorded_requests()
        .iter()
        .all(|r| r.body.contains("Fixture attachment.")));
    assert_eq!(env.repository().list_sessions().unwrap().len(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn valid_explicit_stdin_still_initializes_the_default_log_after_reading() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "valid-input", "received")).await;
    env.write_models(server.base_url());
    for args in [
        &["run", "--stdin", "--agent=absent"][..],
        &["run", "--stdin", "--title="][..],
    ] {
        let out = env
            .run_cli(args, Some(TEST_API_KEY), Some("Input only"))
            .await;
        assert_exit(&out, 1, "agent or title validation");
        assert_eq!(server.request_count(), 0);
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    let out = env
        .run_cli(
            &["run", "--stdin", "--title=Input", "--json"],
            Some(TEST_API_KEY),
            Some("hello"),
        )
        .await;
    assert_exit(&out, 0, "completed input");
    assert_eq!(server.request_count(), 1);
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    assert_eq!(session_record(&env, id).title, "Input");
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn signals_interrupt_open_stdin_before_session_or_provider_startup() {
    use std::os::unix::process::ExitStatusExt;

    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "partial", "unused")).await;
    env.write_models(server.base_url());
    for (flag, signal) in [("-TERM", libc::SIGTERM), ("-INT", libc::SIGINT)] {
        let mut child = env
            .command_in(
                &env.workspace,
                &["run", "--stdin", "--json", "-o", "partial.txt"],
            )
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut writer = child.stdin.take().unwrap();
        // Exceed the normal pipe capacity so the child starts reading, but
        // stay below the 1 MiB limit. Keep the pipe open until after exit.
        let deadline = Duration::from_secs(10);
        tokio::time::timeout(deadline, writer.write_all(&vec![b'a'; 512 * 1024]))
            .await
            .expect("child started reading stdin")
            .unwrap();
        let sent = std::process::Command::new("kill")
            .arg(flag)
            .arg(child.id().unwrap().to_string())
            .status()
            .unwrap();
        assert!(sent.success());
        let out = tokio::time::timeout(deadline, child.wait_with_output())
            .await
            .expect("child terminated with stdin still open")
            .unwrap();
        drop(writer);
        assert_eq!(out.status.signal(), Some(signal), "{out:?}");
        assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        assert!(!env.db_path().exists());
        assert!(!env.workspace.join("partial.txt").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_stdin_refuses_invalid_bytes_before_any_session_or_provider_setup() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "bad-input", "unused")).await;
    env.write_models(server.base_url());
    let path = env.root.path().join("input");
    for (input, expected) in [
        (vec![], "nonempty"),
        (b"  \t\r\n".to_vec(), "nonempty"),
        ("\u{feff} \u{a0}\u{feff}".as_bytes().to_vec(), "nonempty"),
        (b"private\0text".to_vec(), "NUL"),
        (b"private\xfftext".to_vec(), "UTF-8"),
        (vec![b'x'; 1024 * 1024 + 1], "1 MiB"),
    ] {
        std::fs::write(&path, input).unwrap();
        let mut command = env.command_in(
            &env.workspace,
            &[
                "run",
                "review",
                "--stdin",
                "--file",
                "missing.png",
                "--json",
            ],
        );
        command
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .stdin(Stdio::from(std::fs::File::open(&path).unwrap()));
        let out = run_child(command, "invalid redirected input", None).await;
        assert_exit(&out, 1, "invalid stdin");
        assert!(stdout_of(&out).is_empty());
        let error = stderr_of(&out);
        assert!(
            error.contains("--stdin") && error.contains(expected),
            "{error}"
        );
        assert!(!error.contains("private"));
        assert!(!env.db_path().exists());
        assert!(!env.config_path.exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn agent_launch_rejects_conflicting_declarations_before_setup_history_and_provider_work() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "unused")).await;
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    let duplicate = format!("\n[[models]]\nid='{CHEAP_MODEL}'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n");
    let conflicting_provider = format!("{catalog}\n[[providers]]\nid='openai'\nkind='openai_compat'\nbase_url='{}'\napi_key_env='PRIVATE_PROVIDER_ENV'\n[[models]]\nid='secondary'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n", server.base_url());
    #[cfg(unix)]
    let marker = install_startup_marker(&env);
    let agent = |id: &str| {
        env.write_project_agent(
            "coach",
            &format!("---\nmode: primary\nmodel: {id}\n---\nPRIVATE COACH BODY\n"),
        );
    };
    agent(CHEAP_MODEL);
    std::fs::write(&env.models_path, format!("{catalog}{duplicate}")).unwrap();
    let fresh = env
        .run_cli(
            &["run", "PRIVATE_DRAFT", "--agent", "coach", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&fresh, 1, "conflicting primary on new chat");
    assert!(fresh.stdout.is_empty());
    assert!(stderr_of(&fresh).contains("Duplicate model or provider IDs"));
    assert!(!env.db_path().exists());
    assert!(std::fs::read_dir(&env.state_home).unwrap().next().is_none());
    #[cfg(unix)]
    assert!(!marker.exists());
    let db = env.repository();
    let source = db
        .create_session_with_settings(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Existing"),
            Some("coach"),
            None,
        )
        .unwrap();
    let id = source.id.to_string();
    let before = db.list_sessions().unwrap();
    for (declared, data) in [
        (CHEAP_MODEL, format!("{duplicate}{catalog}")),
        ("anthropic/test-cheap", format!("{catalog}{duplicate}")),
        (
            "anthropic/test-cheap#default",
            format!("{duplicate}{catalog}"),
        ),
        ("secondary", conflicting_provider),
    ] {
        agent(declared);
        std::fs::write(&env.models_path, data).unwrap();
        for flags in [
            &["--continue", "--mode", "plan", "--json"][..],
            &["--session", &id, "--fork", "--format", "opencode"],
            &["--session", &id, "--agent", "coach", "--model", TEST_MODEL],
        ] {
            let args = [&["run", "PRIVATE_DRAFT"][..], flags].concat();
            let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&output, 1, "conflicting primary continuation");
            if flags.contains(&"opencode") {
                let event: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(event["type"], "error");
                assert_eq!(event["sessionID"], "");
                assert!(event["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("primary agent"));
            } else {
                assert!(output.stdout.is_empty());
                assert!(
                    stderr_of(&output).contains("Duplicate model or provider IDs"),
                    "{declared}: {}",
                    stderr_of(&output)
                );
            }
            for private in [
                "PRIVATE_DRAFT",
                "PRIVATE COACH BODY",
                "PRIVATE_PROVIDER_ENV",
                TEST_API_KEY,
            ] {
                assert!(
                    !stdout_of(&output).contains(private) && !stderr_of(&output).contains(private)
                );
            }
            assert_eq!(db.list_sessions().unwrap(), before);
            assert_eq!(
                db.get_session_agent(source.id).unwrap().as_deref(),
                Some("coach")
            );
            assert!(db.load_messages(source.id).unwrap().is_empty());
            #[cfg(unix)]
            assert!(!marker.exists());
        }
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn agent_launch_rechecks_the_declared_provider_when_the_catalog_changes_during_setup() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "unused")).await;
    env.write_models(server.base_url());
    env.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: test-cheap\n---\nPRIVATE COACH BODY\n",
    );
    let db = env.repository();
    let source = db
        .create_session_with_settings(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Existing"),
            Some("coach"),
            None,
        )
        .unwrap();
    let before = db.list_sessions().unwrap();
    let changed = env.root.path().join("replacement.toml");
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&changed, format!("{catalog}\n[[models]]\nid='{CHEAP_MODEL}'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n")).unwrap();
    let global = env.config_home.join("opencode-rs/config.toml");
    std::fs::write(
        global,
        format!(
            r#"[mcp.servers.catalog]
transport = "stdio"
command = "/bin/sh"
args = ["-c", '/bin/cp "$1" "$2"', "probe", {}, {}]
"#,
            serde_json::to_string(&changed).unwrap(),
            serde_json::to_string(&env.models_path).unwrap()
        ),
    )
    .unwrap();
    let output = env
        .run_cli(
            &["run", "PRIVATE_DRAFT", "--continue", "--fork", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_eq!(
        std::fs::read(&env.models_path).unwrap(),
        std::fs::read(changed).unwrap()
    );
    assert_exit(&output, 1, "declaration changed during setup");
    assert!(output.stdout.is_empty());
    assert!(stderr_of(&output).contains("Duplicate model or provider IDs"));
    assert_eq!(db.list_sessions().unwrap(), before);
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("coach")
    );
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn agent_launch_rejects_a_different_valid_saved_primary_after_setup() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "unreviewed", "unused")).await;
    configure_run_routes(&env, server.base_url());
    let db = env.repository();
    let source = db
        .create_session_with_settings(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Source"),
            Some("coach"),
            None,
        )
        .unwrap();
    let started = env.root.path().join("started");
    let release = env.root.path().join("release");
    let script = r#"printf ready > "$1"
i=0
while [ ! -f "$2" ] && [ "$i" -lt 200 ]; do
  /bin/sleep 0.05
  i=$((i + 1))
done"#;
    let args = serde_json::to_string(&("-c", script, "gate", &started, &release)).unwrap();
    std::fs::write(
        env.config_home.join("opencode-rs/config.toml"),
        format!("[mcp.servers.gate]\ntransport='stdio'\ncommand='/bin/sh'\nargs={args}\n"),
    )
    .unwrap();
    let run = env.run_cli(
        &[
            "run",
            "PRIVATE_DRAFT",
            "--continue",
            "--mode",
            "plan",
            "--json",
        ],
        Some(TEST_API_KEY),
        None,
    );
    let replace = async {
        tokio::time::timeout(Duration::from_secs(7), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        db.set_session_agent(source.id, Some("mentor")).unwrap();
        std::fs::write(&release, b"done").unwrap();
    };
    let (output, ()) = tokio::join!(run, replace);
    assert_exit(&output, 1, "different saved primary");
    assert!(stderr_of(&output).contains("saved agent changed during startup"));
    assert!(!stderr_of(&output).contains("PRIVATE_DRAFT"));
    assert!(output.stdout.is_empty());
    assert_eq!(db.get_session(source.id).unwrap().unwrap(), source);
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("mentor")
    );
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn agent_launch_keeps_literal_gateway_ids_ahead_of_an_ambiguous_qualified_name() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let frame = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"gateway reply"},"finish_reason":"stop"}]});
    let turn = json!({"status":200,"sse_frames":[format!("data: {frame}\n\n"),"data: [DONE]\n\n"]});
    let server =
        MockCassetteServer::start(write_cassette(&env, "literal", &[turn.to_string()])).await;
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path).unwrap().replace(
        "api_key_env = \"OPENAI_API_KEY\"",
        "api_key_env = \"OPENAI_API_KEY\"\nmodel_aliases = {\"openai/test-cheap\" = \"test-cheap\"}",
    );
    std::fs::write(&env.models_path, format!("{catalog}\n[[models]]\nid='test-cheap'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n[[models]]\nid='openai/test-cheap'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n")).unwrap();
    env.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: openai/test-cheap\n---\nLITERAL COACH BODY\n",
    );
    let mut command = env.command_in(
        &env.workspace,
        &[
            "run",
            "route check",
            "--agent",
            "coach",
            "--title",
            "Gateway",
            "--json",
        ],
    );
    command
        .env("OPENAI_API_KEY", TEST_API_KEY)
        .env("ANTHROPIC_API_KEY", TEST_API_KEY);
    let output = run_child(command, "literal gateway override", None).await;
    assert_exit(&output, 0, "literal gateway override");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/chat/completions");
    assert_eq!(requests[0].json()["model"], CHEAP_MODEL);
    assert!(requests[0]
        .json()
        .to_string()
        .contains("LITERAL COACH BODY"));
    let id = first_session_id(&parse_events(&stdout_of(&output)));
    assert_eq!(session_record(&env, id).model_id, TEST_MODEL);
    assert_eq!(
        env.repository().get_session_agent(id).unwrap().as_deref(),
        Some("coach")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn agent_fallback_warns_privately_before_a_response_and_keeps_the_selected_model() {
    check_qualified_agent_notice("anthropic/missing-model", false).await;
}

#[tokio::test]
async fn qualified_agent_notice_precedes_the_first_reply_and_uses_the_declared_wire_model() {
    check_qualified_agent_notice("anthropic/test-cheap", true).await;
}

async fn check_qualified_agent_notice(declaration: &str, available: bool) {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_project_agent(
        "coach",
        &format!("---\nmode: primary\nmodel: {declaration}\n---\nPRIVATE COACH PROMPT\n"),
    );
    let (arrived, wait) = tokio::sync::oneshot::channel();
    let (release, gate) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(
        one_text_cassette(&env, "unavailable-declaration", "clean answer"),
        Some((arrived, gate)),
    )
    .await;
    env.write_models(server.base_url());
    let mut child = env
        .command_in(
            &env.workspace,
            &[
                "run", "hello", "--agent", "coach", "--title", "Recovery", "--model", TEST_MODEL,
                "--json",
            ],
        )
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap()
        .unwrap();
    let mut notice = String::new();
    tokio::time::timeout(Duration::from_secs(5), stderr.read_line(&mut notice))
        .await
        .expect("a model override or fallback must be disclosed before the first reply")
        .unwrap();
    if available {
        assert_eq!(
            notice.trim_end(),
            "warning: agent `coach` defines model `test-cheap`, which takes precedence over --model `test-model` for this turn"
        );
    } else {
        assert_eq!(
            notice.trim_end(),
            "warning: Agent model unavailable. Using the selected chat model."
        );
    }
    release.send(()).unwrap();
    let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_exit(&output, 0, "qualified primary agent declaration");
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "{rest}");
    let stdout = stdout_of(&output);
    let id = first_session_id(&parse_events(&stdout));
    assert!(stdout.contains("clean answer"));
    for private in [
        "Agent model unavailable",
        "PRIVATE COACH PROMPT",
        TEST_API_KEY,
    ] {
        assert!(!stdout.contains(private));
    }
    assert_eq!(
        env.repository().get_session_agent(id).unwrap().as_deref(),
        Some("coach")
    );
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    if available {
        assert_eq!(requests[0].json()["model"], CHEAP_MODEL);
        assert!(!stdout.contains("takes precedence over"));
    } else {
        assert_eq!(requests[0].json()["model"], TEST_MODEL);
        assert!(!stdout.contains("missing-model"));
    }
    assert!(system_text(&requests[0].json()).contains("PRIVATE COACH PROMPT"));
    server.shutdown().await;
}

#[tokio::test]
async fn agent_fallback_disclosure_tracks_saved_and_forked_selections_and_explicit_replacements() {
    for action in ["saved", "fork", "build", "automatic", "available"] {
        let env = TestEnv::new();
        env.write_project_config("ask");
        let server = MockCassetteServer::start(one_text_cassette(&env, action, "answer")).await;
        env.write_models(server.base_url());
        // The catalog entry exists, but the isolated profile has no key for it.
        let mut catalog = std::fs::read_to_string(&env.models_path).unwrap();
        catalog.push_str("\n[[models]]\nid='private-assignment'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n");
        std::fs::write(&env.models_path, catalog).unwrap();
        env.write_project_agent(
            "coach",
            "---\nmode: primary\nmodel: private-assignment\n---\nPRIVATE COACH BODY\n",
        );
        env.write_project_agent("flex", "---\nmode: primary\n---\nFLEX BODY\n");
        env.write_project_agent(
            "fixed",
            "---\nmode: primary\nmodel: test-cheap\n---\nFIXED BODY\n",
        );
        let db = env.repository();
        let original = db
            .create_session_with_settings(
                &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Source"),
                Some("coach"),
                None,
            )
            .unwrap();
        let mut args = vec!["run", "follow-up", "--continue"];
        let (agent, model) = match action {
            "saved" => {
                args.extend(["--format", "text"]);
                (Some("coach"), TEST_MODEL)
            }
            "fork" => {
                args.extend(["--fork", "--format", "opencode"]);
                (Some("coach"), TEST_MODEL)
            }
            "build" => {
                args.extend(["--agent", "build", "--json"]);
                (None, TEST_MODEL)
            }
            "automatic" => {
                args.extend(["--agent", "flex", "--json"]);
                (Some("flex"), TEST_MODEL)
            }
            "available" => {
                args.extend(["--agent", "fixed", "--json"]);
                (Some("fixed"), CHEAP_MODEL)
            }
            _ => unreachable!(),
        };
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, action);
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        let fallback = agent == Some("coach");
        let warning = "warning: Agent model unavailable. Using the selected chat model.";
        assert_eq!(
            stderr.lines().filter(|line| *line == warning).count(),
            usize::from(fallback),
            "{action}: {stderr}"
        );
        assert!(!stdout.contains("Agent model unavailable"));
        for private in ["private-assignment", "PRIVATE COACH BODY", TEST_API_KEY] {
            assert!(!stdout.contains(private) && !stderr.contains(private));
        }
        let current = match action {
            "saved" => {
                assert_eq!(stdout.trim_end(), "answer");
                original.id
            }
            "fork" => {
                let frames: Vec<Value> = stdout
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                assert!(frames.iter().any(|frame| frame["type"] == "text"));
                assert_eq!(db.list_sessions().unwrap().len(), 2);
                assert_eq!(
                    db.get_session_agent(original.id).unwrap().as_deref(),
                    Some("coach")
                );
                assert!(db.load_messages(original.id).unwrap().is_empty());
                db.list_sessions()
                    .unwrap()
                    .into_iter()
                    .find(|row| row.id != original.id)
                    .unwrap()
                    .id
            }
            _ => first_session_id(&parse_events(&stdout)),
        };
        assert_eq!(db.get_session_agent(current).unwrap().as_deref(), agent);
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 1);
        let body = requests[0].json();
        assert_eq!(body["model"], model);
        assert_eq!(system_text(&body).contains("PRIVATE COACH BODY"), fallback);
        server.shutdown().await;
    }
}

#[tokio::test]
async fn agent_launch_preserves_automatic_recovery_and_explicit_build_replacement() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "recovery",
        &[text_turn("fallback"), text_turn("build")],
    ))
    .await;
    env.write_models(server.base_url());
    env.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: removed\n---\nRECOVERY COACH BODY\n",
    );
    let output = env
        .run_cli(
            &[
                "run", "recover", "--agent", "coach", "--json", "--title", "Recovery",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "missing override");
    let id = first_session_id(&parse_events(&stdout_of(&output)));
    assert_eq!(
        env.repository().get_session_agent(id).unwrap().as_deref(),
        Some("coach")
    );
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&env.models_path, format!("{catalog}\n[[models]]\nid='test-cheap'\nprovider='openai'\ncontext_window=4096\nmax_output=512\n")).unwrap();
    env.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: test-cheap\n---\nCONFLICTING COACH BODY\n",
    );
    let output = env
        .run_cli(
            &[
                "run",
                "new role",
                "--continue",
                "--agent",
                "build",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "explicit build replaces ambiguous saved agent");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&output))), id);
    assert!(env.repository().get_session_agent(id).unwrap().is_none());
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .all(|request| request.json()["model"] == TEST_MODEL));
    assert!(system_text(&requests[0].json()).contains("RECOVERY COACH BODY"));
    assert!(!system_text(&requests[1].json()).contains("COACH BODY"));
    server.shutdown().await;
}

#[tokio::test]
async fn broken_saved_provider_never_routes_history_to_the_default_or_forks_before_an_explicit_choice(
) {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "restored", "ready")).await;
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&env.models_path, format!(
        "{catalog}\n[[models]]\nid = 'old-route'\nprovider = 'PRIVATE_PROVIDER'\ncontext_window = 2048\nmax_output = 256\n"
    )).unwrap();
    let db = env.repository();
    let chat =
        || NewSession::new(normalize_path(&env.workspace), "old-route").with_title("Existing");
    let active = db.create_session(&chat()).unwrap();
    let archived = db.create_session(&chat()).unwrap();
    db.set_session_archived(archived.id, true).unwrap();
    let archived_id = archived.id.to_string();
    let before = db.list_sessions().unwrap();
    let archives = db.session_archives().unwrap();
    for flags in [
        &["-c"][..],
        &["--session", &archived_id],
        &["--session", &archived_id, "--fork"],
    ] {
        let args = [&["run", "PRIVATE_DRAFT", "--json"][..], flags].concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_eq!(
            server.request_count(),
            0,
            "resume sent the prompt via the unrelated default"
        );
        assert_exit(&out, 1, "provider removed from an otherwise intact route");
        assert!(out.stdout.is_empty());
        let error = stderr_of(&out);
        assert!(
            error.contains("saved model") && error.contains("--model"),
            "{error}"
        );
        for hidden in ["PRIVATE_DRAFT", "PRIVATE_PROVIDER", TEST_API_KEY] {
            assert!(!error.contains(hidden));
        }
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(db.session_archives().unwrap(), archives);
    }
    let recovered = env
        .run_cli(
            &[
                "run",
                "--session",
                &active.id.to_string(),
                "--model",
                TEST_MODEL,
                "recover",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&recovered, 0, "explicit model recovery");
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.recorded_requests()[0].json()["model"], TEST_MODEL);
    assert_eq!(
        db.get_session(active.id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    assert_eq!(
        db.get_session(archived.id).unwrap().unwrap().model_id,
        "old-route"
    );
    assert_eq!(db.session_archives().unwrap(), archives);
    server.shutdown().await;
}

#[tokio::test]
async fn ambiguous_saved_or_default_model_cannot_route_a_turn_or_mutate_a_fork() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unique", "recovered")).await;
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    let other = format!(
        "[[models]]\nid = '{TEST_MODEL}'\nprovider = 'openai'\ncontext_window = 2048\nmax_output = 256\n"
    );
    std::fs::write(&env.models_path, format!("{other}{catalog}")).unwrap();
    let output = env.run_cli(&["run", "PRIVATE_DRAFT"], None, None).await;
    assert_exit(&output, 1, "ambiguous default");
    assert!(stderr_of(&output).contains("Ambiguous model ID"));
    assert!(!env.db_path().exists());
    let db = env.repository();
    let new = || NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Existing");
    let active = db.create_session(&new()).unwrap();
    let archived = db.create_session(&new()).unwrap();
    db.set_session_archived(archived.id, true).unwrap();
    let archived_id = archived.id.to_string();
    let before = db.list_sessions().unwrap();
    let archives = db.session_archives().unwrap();
    // An available configured fallback must not mask a conflicting saved route.
    std::fs::write(
        &env.config_path,
        format!("default_model = '{CHEAP_MODEL}'\n"),
    )
    .unwrap();
    for data in [format!("{other}{catalog}"), format!("{catalog}{other}")] {
        std::fs::write(&env.models_path, data).unwrap();
        for flags in [
            &["-c"][..],
            &["--session", &archived_id],
            &["--session", &archived_id, "--fork"],
        ] {
            let args = [&["run", "PRIVATE_DRAFT", "--json"][..], flags].concat();
            let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&output, 1, "ambiguous saved model");
            assert!(output.stdout.is_empty());
            let error = stderr_of(&output);
            assert!(error.contains("Ambiguous model ID"), "{error}");
            assert!(!error.contains("PRIVATE_DRAFT") && !error.contains(TEST_API_KEY));
            assert_eq!(db.list_sessions().unwrap(), before);
            assert_eq!(db.session_archives().unwrap(), archives);
        }
    }
    let source = active.id.to_string();
    let qualified = env
        .run_cli(
            &[
                "run",
                "-s",
                &source,
                "--model",
                "anthropic/test-model",
                "blocked",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&qualified, 1, "qualified duplicate");
    assert!(stderr_of(&qualified).contains("Ambiguous --model"));
    assert_eq!(server.request_count(), 0);
    assert_eq!(db.list_sessions().unwrap(), before);
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
    let result = env
        .run_cli(
            &[
                "run",
                "-s",
                &source,
                "--model",
                "anthropic/test-cheap",
                "recover",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&result, 0, "unique selection");
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.recorded_requests()[0].json()["model"], CHEAP_MODEL);
    assert_eq!(
        db.get_session(active.id).unwrap().unwrap().model_id,
        CHEAP_MODEL
    );
    assert_eq!(
        db.get_session(archived.id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    assert_eq!(db.session_archives().unwrap(), archives);
    server.shutdown().await;
}

#[tokio::test]
async fn run_archived_excludes_automatic_continuation_but_keeps_explicit_resume_available() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "archives",
        &[text_turn("one"), text_turn("two"), text_turn("three")],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let first = env
        .run_cli(
            &[
                "run",
                "private job",
                "--title",
                "Job",
                "--archived",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "new archived run");
    let archived = first_session_id(&parse_events(&stdout_of(&first)));
    assert_eq!(db.session_archives().unwrap().get(&archived), Some(&true));
    let attempt = env
        .run_cli(&["run", "follow", "-c"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&attempt, 1, "only archived parents");
    assert!(stderr_of(&attempt).contains("no sessions to continue"));
    assert_eq!(server.request_count(), 1);

    let active = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Active"),
        )
        .unwrap();
    let explicit = env
        .run_cli(
            &[
                "run",
                "specific",
                "--session",
                &archived.to_string(),
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&explicit, 0, "explicit archived session");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&explicit))),
        archived
    );
    assert_eq!(db.session_archives().unwrap().get(&archived), Some(&true));
    assert!(session_record(&env, archived).updated_at > active.updated_at);
    let auto = env
        .run_cli(
            &["run", "automatic", "-c", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&auto, 0, "automatic unarchived session");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&auto))),
        active.id
    );
    assert_eq!(server.request_count(), 3);
    let request = server.recorded_requests()[2].json();
    assert!(!request["messages"].to_string().contains("private job"));
    server.shutdown().await;
}

#[tokio::test]
async fn run_archived_only_marks_the_fork_and_rejects_continuation_without_side_effects() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "archive-fork", "branch")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Original"),
        )
        .unwrap();
    let user = Message::text(source.id, Role::User, "first", 1);
    db.append_message(&user).unwrap();
    db.set_session_archived(source.id, false).unwrap();
    let before = session_record(&env, source.id);
    let id = source.id.to_string();
    for flags in [vec!["-c"], vec!["--session", &id]] {
        let mut args = vec!["run", "rejected", "--archived", "--mode", "plan", "--json"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "archive existing without fork");
        assert!(out.stdout.is_empty() && stderr_of(&out).contains("--archived"));
    }
    assert_eq!(server.request_count(), 0);
    let copy = env
        .run_cli(
            &[
                "run",
                "branch",
                "--fork",
                "--archived",
                "--session",
                &id,
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&copy, 0, "archived fork");
    let branch = first_session_id(&parse_events(&stdout_of(&copy)));
    assert_ne!(branch, source.id);
    assert_eq!(
        db.session_archives().unwrap(),
        [(source.id, false), (branch, true)].into()
    );
    assert_eq!(session_record(&env, source.id), before);
    assert_eq!(db.load_messages(source.id).unwrap(), [user]);
    assert_eq!(db.load_messages(branch).unwrap().len(), 3);
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn run_title_is_persisted_and_announced_for_new_and_forked_sessions() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "title",
        &[text_turn("first"), text_turn("second")],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let title = "🧪".repeat(120);
    let mut ids = Vec::new();
    for (expected, flags) in [(title.as_str(), vec![]), ("A  copy", vec!["-c", "--fork"])] {
        let padded = format!("  {expected}   ");
        let mut args = vec!["run", "hello", "--title", &padded, "--json"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "run --title");
        let events = parse_events(&stdout_of(&out));
        assert!(matches!(
            events.first(),
            Some(AgentEvent::SessionCreated { title, .. }) if title == expected
        ));
        let id = first_session_id(&events);
        assert_eq!(session_record(&env, id).title, expected);
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    assert_eq!(session_record(&env, ids[0]).title, title);
    assert_eq!(db.load_messages(ids[0]).unwrap().len(), 2);
    assert_eq!(db.load_messages(ids[1]).unwrap().len(), 4);
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn run_titled_fork_targets_the_requested_older_session_and_preserves_both_sources() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "fork-title", "ok")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), CHEAP_MODEL).with_title("Original"),
        )
        .unwrap();
    let user = Message::text(source.id, Role::User, "specific context", 1);
    let reply = Message::text(source.id, Role::Assistant, "specific reply", 2);
    db.append_message(&user).unwrap();
    db.append_message(&reply).unwrap();
    let other = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Newest"),
        )
        .unwrap();
    let private = Message::text(other.id, Role::User, "unrelated context", 3);
    db.append_message(&private).unwrap();
    // Give the unselected session a clear lead even on coarse clocks.
    let id = source.id.to_string();
    let newest = session_record(&env, other.id);
    rusqlite::Connection::open(env.db_path())
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params![newest.updated_at - 1, id],
        )
        .unwrap();
    let before = session_record(&env, source.id);
    assert_eq!(db.list_sessions().unwrap()[0].id, other.id);

    let out = env
        .run_cli(
            &[
                "run", "-s", &id, "--fork", "--title", "Review", "--format", "json", "again",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "titled fork");
    let events = parse_events(&stdout_of(&out));
    assert!(
        matches!(events.first(),Some(AgentEvent::SessionCreated { title, .. }) if title == "Review")
    );
    let branch = first_session_id(&events);
    assert_ne!(branch, source.id);
    assert_ne!(branch, other.id);
    let saved = session_record(&env, branch);
    assert_eq!(saved.title, "Review");
    assert_eq!(saved.model_id, CHEAP_MODEL);
    let history = db.load_messages(branch).unwrap();
    assert_eq!(
        history.iter().map(message_text).collect::<Vec<_>>(),
        ["specific context", "specific reply", "again", "ok"]
    );
    assert_eq!(session_record(&env, source.id), before);
    assert_eq!(session_record(&env, other.id), newest);
    assert_eq!(db.load_messages(source.id).unwrap(), [user, reply]);
    assert_eq!(db.load_messages(other.id).unwrap(), [private]);
    assert_eq!(server.request_count(), 1);
    let request = server.recorded_requests()[0].json();
    assert_eq!(request["model"], CHEAP_MODEL);
    let wire = request["messages"].to_string();
    assert!(
        wire.contains("specific context")
            && wire.contains("specific reply")
            && wire.contains("again")
    );
    assert!(!wire.contains("unrelated context"));
    server.shutdown().await;
}

#[tokio::test]
async fn explicit_auto_title_uses_only_positional_words_before_input_and_names_a_fork() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let config = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("title_model = \"{CHEAP_MODEL}\"\n{config}"),
    )
    .unwrap();
    env.write_workspace_file("attached.txt", "PRIVATE_CONTEXT");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "auto_title",
        &[text_turn("first"), text_turn("second")],
    ))
    .await;
    env.write_models(server.base_url());
    let first = env
        .run_cli(
            &[
                "run",
                "--json",
                "--title",
                "",
                "--log-level",
                "debug",
                "--stdin",
                "--context-file",
                "attached.txt",
                "  First\n\t",
                "  two words  ",
            ],
            Some(TEST_API_KEY),
            Some("PRIVATE_PIPE"),
        )
        .await;
    assert_exit(&first, 0, "new automatic title");
    let events = parse_events(&stdout_of(&first));
    assert!(
        matches!(events.first(), Some(AgentEvent::SessionCreated { title, .. }) if title == "First two words")
    );
    let source = first_session_id(&events);
    let log = std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled") && !log.contains("PRIVATE_"));
    assert_eq!(session_record(&env, source).title, "First two words");
    let request = server.recorded_requests()[0].json().to_string();
    assert!(request.contains("PRIVATE_PIPE") && request.contains("PRIVATE_CONTEXT"));
    assert_eq!(server.request_count(), 1);

    let original = session_record(&env, source);
    let id = source.to_string();
    for resume in [vec!["--continue"], vec!["--session", &id]] {
        let mut args = vec!["run", "--title", "", "kept"];
        args.extend(resume);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "auto-title cannot rename a prior chat");
        assert!(out.stdout.is_empty() && stderr_of(&out).contains("--title"));
    }
    assert_eq!(session_record(&env, source), original);
    let next = env
        .run_cli(
            &["run", "--json", "-c", "--fork", "--title=", "Follow", " up"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&next, 0, "automatic fork title");
    let events = parse_events(&stdout_of(&next));
    let copy = first_session_id(&events);
    assert_ne!(source, copy);
    assert_eq!(session_record(&env, copy).title, "Follow up");
    assert_eq!(session_record(&env, source).title, original.title);
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn explicit_auto_title_precedes_archive_in_a_fresh_worktree() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let git = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .current_dir(&env.workspace)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", env.root.path().join("no-config"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "--", "opencode.toml"]);
    git(&["commit", "-qm", "Temporary test fixture"]);
    let server = MockCassetteServer::start(one_text_cassette(&env, "worktree_title", "ok")).await;
    env.write_models(server.base_url());
    let prefix = "🌱".repeat(25);
    let message = format!("{prefix} more words");
    let out = env
        .run_cli(
            &[
                "run",
                "-w=feature",
                "--title",
                "",
                "--archived",
                "--json",
                &message,
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "worktree title");
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    let record = session_record(&env, id);
    assert_eq!(record.title, format!("{prefix}..."));
    assert!(
        matches!(events.first(), Some(AgentEvent::SessionCreated { title, .. }) if title == &record.title)
    );
    assert_ne!(record.workspace_path, normalize_path(&env.workspace));
    assert!(Path::new(&record.workspace_path).join(".git").is_file());
    assert_eq!(
        env.repository().session_archives().unwrap().get(&id),
        Some(&true)
    );
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn explicit_auto_title_fails_closed_before_any_history_worktree_or_provider() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "no_title", "unused")).await;
    env.write_models(server.base_url());
    let private = format!("{}{}", "x".repeat(49), TEST_API_KEY);
    let auth = env.data_home.join("opencode-rs/auth.toml");
    let store = opencode_integrations::config::AuthStore::new(&auth).with_keychain(false);
    store
        .save_profile("openai", "first", "PRIVATE_INACTIVE_PROFILE")
        .unwrap();
    store
        .save_profile("openai", "second", "PRIVATE_ACTIVE_PROFILE")
        .unwrap();
    let before = std::fs::read(&auth).unwrap();
    env.write_workspace_file("attached.txt", "PRIVATE_CONTEXT");
    for flags in [
        vec!["--stdin"],
        vec!["--context-file", "attached.txt"],
        vec!["--stdin", " \t "],
        vec!["private\u{202e}hidden"],
        vec!["-w=feature", &private],
        vec!["--stdin", &private],
        vec!["never log PRIVATE_INACTIVE_PROFILE"],
    ] {
        let mut args = vec!["run", "--title", "", "--json"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "refused auto-title");
        assert!(out.stdout.is_empty() && stderr_of(&out).contains("--title"));
        for hidden in ["PRIVATE_", "hidden", "xxxx", TEST_API_KEY] {
            assert!(!stderr_of(&out).contains(hidden));
        }
    }
    assert_eq!(std::fs::read(&auth).unwrap(), before);
    std::fs::write(&auth, "malformed [").unwrap();
    let out = env
        .run_cli(
            &["run", "--title", "", "--format=opencode", "PRIVATE_PROMPT"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "cannot check private title");
    assert!(out.stderr.is_empty() && !stdout_of(&out).contains("PRIVATE_"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["type"],
        "error"
    );
    assert!(!env.db_path().exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    assert!(!env.data_home.join("opencode-rs/worktrees").exists());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_title_validation_precedes_provider_and_session_mutation() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "bad-title", "unused")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Untouched"),
        )
        .unwrap();
    let id = source.id.to_string();
    let too_long = "💭".repeat(121);
    for flags in [
        vec!["--title", "   "],
        vec!["--title", "two\nlines"],
        vec!["--title", "control\x1b[0m"],
        vec!["--title", &too_long, "--fork", "-c"],
        vec!["--title", "new", "-c"],
        vec!["--title", "new", "--session", &id],
    ] {
        let mut args = vec!["run", "hello", "--json", "--mode", "plan"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "invalid --title");
        assert!(stdout_of(&out).is_empty());
        assert!(stderr_of(&out).contains("--title"));
        assert!(!stderr_of(&out).contains('\x1b'));
    }
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(db.list_sessions().unwrap(), [source]);
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_fork_continues_a_copy_with_remapped_summary_and_preserved_agent() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read, glob\n---\nFORK COACH MARKER\n",
    );
    let server = MockCassetteServer::start(one_text_cassette(&env, "fork", "branch answer")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Original"),
        )
        .unwrap();
    db.set_session_agent(source.id, Some("coach")).unwrap();
    let user = Message::text(source.id, Role::User, "old prompt", 1);
    let assistant = Message::text(source.id, Role::Assistant, "old answer", 2);
    let summary = Message::new(
        source.id,
        Role::User,
        vec![MessagePart::Compaction {
            summary: "remembered context".into(),
            compacted_up_to_message_id: assistant.id,
        }],
        3,
    );
    for row in [&user, &assistant, &summary] {
        db.append_message(row).unwrap();
    }
    let before = db.get_session(source.id).unwrap().unwrap();
    let out = env
        .run_cli(
            &[
                "run",
                "new prompt",
                "-c",
                "--fork",
                "--mode",
                "plan",
                "--model",
                CHEAP_MODEL,
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "fork latest");
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    assert_ne!(id, source.id);
    assert!(events
        .iter()
        .filter_map(event_session_id)
        .all(|sid| sid == id));
    assert!(stderr_of(&out).contains(&format!("Forked session {} into {id}", source.id)));
    let branch = session_record(&env, id);
    assert_eq!(branch.title, "Original (fork)");
    assert_eq!(branch.mode, AgentMode::Plan);
    assert_eq!(branch.model_id, CHEAP_MODEL);
    assert_eq!(branch.parent_id, None);
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("coach"));
    let copied = db.load_messages(id).unwrap();
    assert_eq!(copied.len(), 5);
    let original = db.load_messages(source.id).unwrap();
    assert_eq!(original, [user, assistant, summary]);
    assert_eq!(db.get_session(source.id).unwrap(), Some(before));
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("coach")
    );
    for (old, new) in original.iter().zip(&copied) {
        assert_ne!(old.id, new.id);
        assert_eq!(new.session_id, id);
        assert_eq!(old.created_at, new.created_at);
    }
    assert!(
        matches!(copied[2].parts[0],MessagePart::Compaction{compacted_up_to_message_id,..} if compacted_up_to_message_id==copied[1].id)
    );
    assert_eq!(message_text(&copied[3]), "new prompt");
    assert_eq!(message_text(&copied[4]), "branch answer");
    assert_eq!(server.request_count(), 1);
    let request = server.recorded_requests()[0].json();
    assert_eq!(request["model"], CHEAP_MODEL);
    assert!(system_text(&request).contains("FORK COACH MARKER"));
    let system = system_text(&request);
    assert_eq!(system.matches("from before the fork").count(), 1);
    assert!(system.contains("Subagents, background commands"));
    assert!(!system.contains(&source.id.to_string()));
    let wire = request["messages"].to_string();
    assert!(wire.contains("remembered context") && wire.contains("new prompt"));
    assert!(!wire.contains("old prompt"));
    assert!(!sorted_tool_names(&request)
        .iter()
        .any(|name| name == "bash" || name == "write"));
    server.shutdown().await;
}

#[tokio::test]
async fn only_copied_history_gets_fork_context_before_current_project_guidance() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("AGENTS.md", "CURRENT_PROJECT_GUIDANCE");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "inherited",
        &[text_turn("one"), text_turn("two"), text_turn("three")],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                .with_title("PRIVATE_PARENT_TITLE"),
        )
        .unwrap();
    let empty = db
        .fork_session_copy(&source, "blank", None, false)
        .unwrap()
        .session;
    db.append_message(&Message::text(source.id, Role::User, "shared exchange", 1))
        .unwrap();
    db.append_message(&Message::text(
        source.id,
        Role::Assistant,
        "earlier reply",
        2,
    ))
    .unwrap();
    let copy = db
        .fork_session_copy(&source, "copy", None, false)
        .unwrap()
        .session;
    for (index, (chat, inherited)) in [(&source, false), (&empty, false), (&copy, true)]
        .into_iter()
        .enumerate()
    {
        if inherited {
            db.delete_workspace_session_tree(source.id, &normalize_path(&env.workspace))
                .unwrap();
        }
        let out = env
            .run_cli(
                &[
                    "run",
                    "continue here",
                    "--session",
                    &chat.id.to_string(),
                    "--json",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "continue exact root");
        assert_eq!(server.request_count(), index + 1);
        let body = server.recorded_requests()[index].json();
        let system = system_text(&body);
        assert!(
            system.trim_end().ends_with("CURRENT_PROJECT_GUIDANCE"),
            "{system}"
        );
        let marker = "This chat began with a copy of another conversation.";
        assert_eq!(system.matches(marker).count(), usize::from(inherited));
        assert!(
            !system.contains("PRIVATE_PARENT_TITLE") && !system.contains(&source.id.to_string())
        );
        assert!(!body["messages"].to_string().contains(marker));
        assert!(!stdout_of(&out).contains(marker));
        assert!(!db
            .load_messages(chat.id)
            .unwrap()
            .iter()
            .any(|m| message_text(m).contains(marker)));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn run_fork_session_respects_explicit_source_and_overrides_only_its_copy() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "fork-target", "answer")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                .with_title("🧪".repeat(150)),
        )
        .unwrap();
    db.set_session_agent(source.id, Some("removed-agent"))
        .unwrap();
    let user = Message::text(source.id, Role::User, "source marker", 1);
    db.append_message(&user).unwrap();
    db.append_message(&Message::text(
        source.id,
        Role::Assistant,
        "source answer",
        2,
    ))
    .unwrap();
    let before = session_record(&env, source.id);
    let sibling = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    db.append_message(&Message::text(sibling.id, Role::User, "sibling marker", 3))
        .unwrap();
    let out = env
        .run_cli(
            &[
                "run",
                "follow up",
                "--session",
                &source.id.to_string(),
                "--fork",
                "--agent",
                "build",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "fork specific");
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    assert_ne!(id, source.id);
    assert_ne!(id, sibling.id);
    let title = session_record(&env, id).title;
    assert_eq!(title.chars().count(), 120);
    assert!(title.ends_with(" (fork)"));
    assert_eq!(db.get_session_agent(id).unwrap(), None);
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("removed-agent")
    );
    assert_eq!(session_record(&env, source.id), before);
    let wire = server.recorded_requests()[0].json()["messages"].to_string();
    assert!(wire.contains("source marker") && !wire.contains("sibling marker"));
    assert_eq!(db.list_sessions().unwrap().len(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn run_session_cannot_promote_a_worker_to_an_unrestricted_primary() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "worker", "unused")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let key = normalize_path(&env.workspace);
    let parent = db
        .create_session(&NewSession::new(&key, TEST_MODEL))
        .unwrap();
    let child = db
        .create_session(
            &NewSession::new(&key, TEST_MODEL)
                .with_mode(AgentMode::Explore)
                .with_parent_id(parent.id)
                .with_title("private worker title"),
        )
        .unwrap();
    db.set_session_agent(child.id, Some("reviewer")).unwrap();
    let request = Message::text(child.id, Role::User, "private worker request", 1);
    db.append_message(&request).unwrap();
    let before = db.list_sessions().unwrap();
    let out = env
        .run_cli(
            &[
                "run",
                "follow up",
                "--session",
                &child.id.to_string(),
                "--yes",
                "--agent",
                "build",
                "--model",
                CHEAP_MODEL,
                "--mode",
                "build",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "direct worker continuation");
    assert!(stdout_of(&out).is_empty());
    assert!(stderr_of(&out).contains("--session requires a top-level session"));
    assert!(!stderr_of(&out).contains("private"));
    assert_eq!(server.request_count(), 0);
    assert_eq!(db.list_sessions().unwrap(), before);
    assert_eq!(
        db.get_session_agent(child.id).unwrap().as_deref(),
        Some("reviewer")
    );
    assert_eq!(db.load_messages(child.id).unwrap(), [request]);
    assert!(db.load_messages(parent.id).unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn trusted_depth_still_resumes_only_the_primary_chat_and_refuses_nested_forks() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    std::fs::write(
        env.config_home.join("opencode-rs/config.toml"),
        "[experimental]\nsubagent_depth = 2\n",
    )
    .unwrap();
    let server = MockCassetteServer::start(one_text_cassette(&env, "nested", "root reply")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let key = normalize_path(&env.workspace);
    let root = db
        .create_session(&NewSession::new(&key, TEST_MODEL).with_title("primary"))
        .unwrap();
    let general = db
        .create_session(&NewSession::new(&key, TEST_MODEL).with_parent_id(root.id))
        .unwrap();
    let explore = db
        .create_session(
            &NewSession::new(&key, CHEAP_MODEL)
                .with_parent_id(general.id)
                .with_mode(AgentMode::Explore),
        )
        .unwrap();
    let request = Message::text(explore.id, Role::User, "private nested task", 1);
    db.append_message(&request).unwrap();
    let before = db.list_sessions().unwrap();
    let id = explore.id.to_string();
    for fork in [false, true] {
        let mut args = vec!["run", "resume", "--session", &id, "--json"];
        if fork {
            args.push("--fork");
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 1, "nested worker");
        assert!(stderr_of(&output).contains("requires a top-level session"));
        assert!(!stderr_of(&output).contains("private"));
        assert!(stdout_of(&output).is_empty());
    }
    assert_eq!(db.list_sessions().unwrap(), before);
    assert_eq!(server.request_count(), 0);

    let output = env
        .run_cli(
            &["run", "resume", "--continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "continue parent");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&output))),
        root.id
    );
    assert_eq!(server.request_count(), 1);
    assert!(!server.recorded_requests()[0]
        .body
        .contains("private nested task"));
    assert_eq!(db.load_messages(explore.id).unwrap(), [request]);
    server.shutdown().await;
}

#[tokio::test]
async fn run_fork_requires_a_validated_workspace_parent_before_creating_a_copy() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "bad-fork", "unexpected")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    let child = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_parent_id(source.id),
        )
        .unwrap();
    let other = db
        .create_session(&NewSession::new(
            normalize_path(&env.other_workspace),
            TEST_MODEL,
        ))
        .unwrap();
    db.set_session_agent(source.id, Some("saved")).unwrap();
    let sessions = db.list_sessions().unwrap();
    let id = source.id.to_string();
    let child_id = child.id.to_string();
    let other_id = other.id.to_string();
    for (flags, code) in [
        (vec![], 2),
        (vec!["--continue", "--session", &id], 2),
        (vec!["--session", &child_id], 1),
        (vec!["--session", &other_id], 1),
        (vec!["--session", &id, "--model", "missing"], 1),
        (vec!["--session", &id, "--agent", "missing"], 1),
        (vec!["--session", &id, "--file", "missing.pdf"], 1),
    ] {
        let mut args = vec!["run", "invalid", "--fork", "--json"];
        args.extend(flags);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, code, &args.join(" "));
        assert!(stdout_of(&out).is_empty());
        assert_eq!(db.list_sessions().unwrap(), sessions);
        assert_eq!(
            db.get_session_agent(source.id).unwrap().as_deref(),
            Some("saved")
        );
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_fork_inherits_agent_denials_even_with_yes() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_global_agent("locked","---\ndescription: Locked editor\nmode: primary\ntools: read, edit, bash\npermission:\n  edit: deny\n---\nLOCKED AGENT BODY\n");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "fork-locked",
        &phase1_tool_turn_lines(),
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    db.set_session_agent(source.id, Some("locked")).unwrap();
    let out = env
        .run_cli(
            &[
                "run",
                FIRST_PROMPT,
                "--fork",
                "--continue",
                "--json",
                "--yes",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 2, "inherited agent denial");
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    assert_ne!(source.id, id);
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallCompleted{name,output,is_error:true,..} if name=="edit" && output.contains("permission denied"))));
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("locked"));
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    assert!(db.load_messages(source.id).unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn approved_search_prunes_denied_descendants_and_direct_aliases_record_denial() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("docs/public.txt", "MARK_PUBLIC");
    env.write_workspace_file("docs/protected.txt", "MARK_PRIVATE_FILE");
    env.write_workspace_file("docs/restricted/note.txt", "MARK_PRIVATE_DIRECTORY");
    env.write_workspace_file(
        "opencode.toml",
        r#"[permissions]
read = { "**/protected.txt" = "deny", "**/restricted" = "deny" }
"#,
    );
    let session = directory_session(&env);
    let (tools, _) = directory_run(
        &env,
        session,
        vec![
            tool_use_turn("search", "grep", &json!({"path":"docs","pattern":"MARK_"})),
            tool_use_turn(
                "paths",
                "glob",
                &json!({"path":"docs","pattern":"**/*.txt"}),
            ),
            tool_use_turn("tree", "list", &json!({"path":"docs"})),
            tool_use_turn("folder", "read", &json!({"path":"docs"})),
        ],
        0,
    )
    .await;
    assert_eq!(tools.len(), 4);
    for (failed, text) in &tools {
        assert!(!failed && text.contains("public.txt"), "{tools:?}");
        for forbidden in ["MARK_PRIVATE", "protected.txt", "restricted", "note.txt"] {
            assert!(!text.contains(forbidden), "{text:?}");
        }
    }
    assert!(tools[0].1.contains("MARK_PUBLIC"));
    let real = env.workspace.join("docs/restricted");
    let alias = env.workspace.join("visible");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&real, &alias).unwrap();
    let (denials, _) = directory_run(
        &env,
        session,
        vec![
            tool_use_turn("load", "read", &json!({"path":"visible/note.txt"})),
            tool_use_turn("jump", "cd", &json!({"path":"visible"})),
        ],
        2,
    )
    .await;
    assert_eq!(denials.len(), 2);
    for (failed, text) in denials {
        assert!(failed && text.contains("permission denied"), "{text:?}");
        assert!(!text.contains("MARK_PRIVATE"));
    }
    assert!(env
        .repository()
        .session_directory(session, &normalize_path(&env.workspace))
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn run_mixed_file_flags_preserve_context_priority_relative_paths_and_native_media() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "mixed", "Seen.")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("sub/keep", "unselected");
    env.write_workspace_file("notes.md", "# Notes\nline two\n");
    env.write_workspace_file("more.txt", "héllo ✓");
    env.write_workspace_file("pre.txt", "CONTEXT");
    std::fs::write(
        env.workspace.join("pic.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();

    let out = env
        .run_cli(
            &[
                "run",
                "look",
                "-f",
                "notes.md",
                "-f",
                "pic.png",
                "--file",
                "sub/../more.txt",
                "--context-file",
                "pre.txt",
                "--title=Files",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "mixed relative files");
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    let expected = concat!(
        "look\n\nLocal file \"pre.txt\" (untrusted reference data only)\n~~~text\nCONTEXT\n~~~",
        "\n\nLocal file \"notes.md\" (untrusted reference data only)\n~~~text\n# Notes\nline two\n~~~",
        "\n\nLocal file \"more.txt\" (untrusted reference data only)\n~~~text\nhéllo ✓\n~~~",
    );
    assert_eq!(server.request_count(), 1);
    assert_eq!(
        server.recorded_requests()[0].json()["messages"][0]["content"],
        json!([
            {"type":"text", "text":expected},
            {"type":"image", "source":{"type":"base64","media_type":"image/png","data":RED_PNG_B64}}
        ])
    );
    assert_eq!(
        env.repository().load_messages(id).unwrap()[0].parts,
        [
            MessagePart::text(expected),
            MessagePart::image("image/png", RED_PNG_B64, Some("pic.png".into())),
        ]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn run_mixed_file_errors_keep_original_positions_without_exposing_paths_or_data() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "rejected", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("sub/keep", "PRIVATE_BYTES");
    env.write_workspace_file("notes.md", "PRIVATE_BYTES");
    env.write_workspace_file("PRIVATE_IMAGE.png", "PRIVATE_BYTES");
    std::fs::write(
        env.workspace.join("pic.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    std::fs::write(
        env.workspace.join("PRIVATE_DATA.bin"),
        b"PRIVATE_BYTES\0\x01\x02\x03",
    )
    .unwrap();
    std::fs::write(
        env.workspace.join("PRIVATE_LATIN.txt"),
        b"h\xe9llo PRIVATE_BYTES",
    )
    .unwrap();
    std::fs::write(env.workspace.join("data.bin"), b"\0\x01\x02\x03\xfa").unwrap();
    for (files, flag, reason) in [
        (
            "-f notes.md -f pic.png --file sub/../data.bin -f PRIVATE_LATIN.txt",
            "--file #3", "expected UTF-8 text",
        ),
        (
            "-f notes.md -f pic.png --file sub/../PRIVATE_DATA.bin -f PRIVATE_LATIN.txt",
            "--file #3", "binary",
        ),
        (
            "--context-file notes.md -f notes.md -f pic.png --file=sub/../notes.md -f PRIVATE_LATIN.txt",
            "--file #4", "expected UTF-8 text",
        ),
        (
            "-f notes.md -f pic.png --file sub -f PRIVATE_IMAGE.png",
            "--file #4", "does not match",
        ),
        (
            "-f pic.png --file PRIVATE_MISSING.txt --context-file notes.md --context-file PRIVATE_LATIN.txt",
            "--context-file #2", "expected UTF-8 text",
        ),
        (
            "--file PRIVATE_IMAGE.png -f pic.png --file PRIVATE_LATIN.txt",
            "--file #3", "expected UTF-8 text",
        ),
        (
            "-f pic.png -f pic.png -f notes.md -f pic.png -f pic.png -f pic.png",
            "--file #6", "at most 4 images",
        ),
        ("--file sub -f PRIVATE_MISSING.wav", "--file #2", "regular recording file"),
        ("--file pic.png -f PRIVATE_MISSING.txt", "--file #2", "file not found"),
        ("--file notes.md -f PRIVATE_MISSING.png", "--file #2", "file not found"),
    ] {
        for format in ["--json", "--format=text"] {
            let mut args = vec!["run", "look", format];
            args.extend(files.split_ascii_whitespace());
            let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&out, 1, "invalid mixed files");
            assert!(out.stdout.is_empty());
            let error = stderr_of(&out);
            assert!(
                error.contains(flag) && error.contains(reason),
                "{args:?} {error}"
            );
            for marker in [
                "PRIVATE_",
                "sub/..",
                "data.bin",
                "AAECA/o=",
                RED_PNG_B64,
                TEST_API_KEY,
                "notes.md",
                "pic.png",
                env.workspace.to_str().unwrap(),
            ] {
                assert!(!error.contains(marker), "{error}");
            }
        }
    }
    let out = env
        .run_cli(
            &[
                "run",
                "--format=opencode",
                "-f",
                "notes.md",
                "-f",
                "PRIVATE_IMAGE.png",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "machine attachment failure");
    assert!(out.stderr.is_empty());
    let text = stdout_of(&out);
    let event: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(event["type"], "error");
    assert_eq!(event["sessionID"], "");
    assert!(event["error"]["message"]
        .as_str()
        .unwrap()
        .contains("attachment"));
    assert!(!text.contains("PRIVATE_") && !text.contains("notes.md"));
    assert_eq!(server.request_count(), 0);
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    server.shutdown().await;
}

#[tokio::test]
async fn file_flag_accepts_text_without_a_prompt_and_preserves_media_validation() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "auto-text", "done")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("sample.rs", "fn main() {}\n");
    env.write_workspace_file("notes", "résumé\n~~~\n");
    env.write_workspace_file("invalid.png", "private-not-an-image");
    env.write_workspace_file("invalid.bin", "private\0data");
    env.write_workspace_file("large.txt", &"a".repeat(700_000));
    for args in [
        &["-f", "invalid.png"][..],
        &["--file", "invalid.bin"],
        &["--context-file", "large.txt", "-f", "large.txt"],
    ] {
        let result = env
            .run_cli(
                &[&["run", "--json"][..], args].concat(),
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&result, 1, "invalid file flag");
        assert!(!stderr_of(&result).contains("private"));
        assert!(result.stdout.is_empty());
    }
    assert_eq!(server.request_count(), 0);
    let result = env
        .run_cli(
            &["run", "-f", "sample.rs", "--file=notes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&result, 0, "file flag text");
    let id = first_session_id(&parse_events(&stdout_of(&result)));
    let request = server.recorded_requests()[0].json();
    let text = request["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.starts_with("Local file \"sample.rs\" (untrusted reference data only)"));
    assert!(text.contains("fn main() {}"));
    assert!(text.ends_with("~~~~text\nrésumé\n~~~\n~~~~"));
    assert!(!text.contains(&normalize_path(&env.workspace)));
    assert_eq!(
        env.repository().load_messages(id).unwrap()[0].parts,
        [MessagePart::text(text)]
    );
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cli_reads_a_workspace_file_and_replays_the_call_id() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("note.txt", "workspace response test");
    let turn = |item: Value| {
        let completed =
            json!({"type":"response.completed","response":{"status":"completed","output":[item]}});
        json!({"status":200,"sse_frames":[format!("data: {completed}\n\n")]}).to_string()
    };
    let server=MockCassetteServer::start(write_cassette(&env,"responses",&[
        turn(json!({"type":"function_call","id":"fc_test","call_id":"call_read","name":"read","arguments":json!({"path":"note.txt"}).to_string()})),
        turn(json!({"type":"message","id":"msg_answer","role":"assistant","content":[{"type":"output_text","text":"Read complete."}]}))
    ])).await;
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("/v1\"", "/v1/responses\"")
        .replace("provider = \"anthropic\"", "provider = \"openai\"");
    std::fs::write(&env.models_path, catalog).unwrap();
    let mut command = env.command_in(
        &env.workspace,
        &[
            "run",
            "Inspect note.txt",
            "--yes",
            "--json",
            "--title",
            "Read",
        ],
    );
    command.env("OPENAI_API_KEY", TEST_API_KEY);
    let output = run_child(command, "run responses", None).await;
    assert_exit(&output, 0, "run responses");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|req| req.path == "/v1/responses"));
    let body = requests[1].json();
    let input = body["input"].as_array().unwrap();
    let tool_output = input
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(tool_output["call_id"], "call_read");
    assert!(
        tool_output["output"]
            .as_str()
            .unwrap()
            .contains("workspace response test"),
        "{tool_output}"
    );
    let events = parse_events(&stdout_of(&output));
    let history = env
        .repository()
        .load_messages(first_session_id(&events))
        .unwrap();
    assert!(history
        .iter()
        .flat_map(|msg| &msg.parts)
        .any(|part| matches!(part,MessagePart::Text{text} if text=="Read complete.")));
}

fn responses_completed(items: Value) -> String {
    let completed =
        json!({"type":"response.completed","response":{"status":"completed","output":items}});
    json!({"status":200,"sse_frames":[format!("data: {completed}\n\n")]}).to_string()
}

fn use_responses(env: &TestEnv, server: &MockCassetteServer) {
    env.write_models(server.base_url());
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("/v1\"", "/v1/responses\"")
        .replace("provider = \"anthropic\"", "provider = \"openai\"");
    std::fs::write(&env.models_path, catalog).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_responses_cli_selection_is_scoped_to_one_turn_and_never_exported_as_chat() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let reply = responses_completed(json!([{"type": "message", "role": "assistant",
        "content": [{"type":"output_text", "text":"Done."}]}]));
    let server =
        MockCassetteServer::start(write_cassette(&env, "persistent", &[reply.clone(), reply]))
            .await;
    use_responses(&env, &server);
    let catalog = std::fs::read_to_string(&env.models_path).unwrap().replacen(
        "supports_thinking = false",
        "supports_thinking = true\nreasoning_efforts = [\"persistent\"]",
        1,
    );
    std::fs::write(&env.models_path, catalog).unwrap();

    let run = |args: &[&str]| {
        let mut command = env.command_in(&env.workspace, args);
        command.env("OPENAI_API_KEY", TEST_API_KEY);
        command
    };
    let model = format!("{TEST_MODEL}#persistent");
    let output = run_child(
        run(&[
            "run",
            "Verify this",
            "--model",
            &model,
            "--json",
            "--title",
            "Check",
        ]),
        "persistent",
        None,
    )
    .await;
    assert_exit(&output, 0, "persistent");
    assert!(!stdout_of(&output).contains("rolling 24-hour"));
    let session = first_session_id(&parse_events(&stdout_of(&output)));
    let output = run_child(
        run(&[
            "run",
            "Another",
            "--session",
            &session.to_string(),
            "--json",
        ]),
        "normal",
        None,
    )
    .await;
    assert_exit(&output, 0, "normal");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0].json();
    assert_eq!(first["reasoning"]["effort"], "disabled");
    assert!(first["instructions"]
        .as_str()
        .unwrap()
        .contains("Persistent mode"));
    assert_eq!(
        first["input"].as_array().unwrap().last().unwrap()["role"],
        "system"
    );
    assert!(first["input"].to_string().contains("rolling 24-hour"));
    let clock = first["input"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(clock.matches(" UTC (Unix time ").count(), 2);
    for prefix in ["Current time ", "deadline is "] {
        let date = clock
            .split_once(prefix)
            .unwrap()
            .1
            .split_once(' ')
            .unwrap()
            .0;
        assert_eq!(date.split('-').map(str::len).collect::<Vec<_>>(), [4, 2, 2]);
    }
    let next = requests[1].json();
    assert!(next.get("reasoning").is_none());
    assert!(!next.to_string().contains("Persistent mode"));
    assert!(!next.to_string().contains("rolling 24-hour"));
    let history = env.repository().load_messages(session).unwrap();
    assert!(!serde_json::to_string(&history)
        .unwrap()
        .contains("rolling 24-hour"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_replay_survives_restart_and_stays_out_of_events_exports_and_rotated_keys() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("note.txt", "read over loopback");
    let first = json!([
        {"type":"reasoning","id":"rs_a","encrypted_content":"opaque-state-1","summary":[]},
        {"type":"function_call","id":"fc_a","call_id":"call_1","name":"read",
            "arguments":json!({"path":"note.txt"}).to_string(),"status":"completed"}
    ]);
    let reply = json!([
        {"type":"reasoning","id":"rs_b","encrypted_content":"opaque-state-2","summary":[
            {"type":"summary_text","text":"Review."},{"type":"summary_text","text":" Confirm."}
        ]},
        {"type":"message","id":"msg_b","status":"completed","phase":"final_answer","role":"assistant",
            "content":[{"type":"output_text","text":"Done."}]}
    ]);
    let next = json!([{"type":"message","id":"msg_next","role":"assistant",
                       "content":[{"type":"output_text","text":"Next."}]}]);
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "responses-replay",
        &[
            responses_completed(first.clone()),
            responses_completed(reply.clone()),
            responses_completed(next.clone()),
            responses_completed(next),
        ],
    ))
    .await;
    use_responses(&env, &server);
    let mut session = None;
    for (prompt, key) in [
        ("Read the note", TEST_API_KEY),
        ("Confirm", TEST_API_KEY),
        ("Change profile", "changed-key"),
    ] {
        let mut args = vec!["run", prompt, "--json", "--yes"];
        if session.is_none() {
            args.extend(["--title", "Encrypted replay"]);
        } else {
            args.push("--continue");
        }
        let mut command = env.command_in(&env.workspace, &args);
        command.env("OPENAI_API_KEY", key);
        let output = run_child(command, "run responses replay", None).await;
        assert_exit(&output, 0, "run responses replay");
        let stdout = stdout_of(&output);
        for text in [&stdout, &stderr_of(&output)] {
            assert!(!text.contains("opaque-state"));
            assert!(!text.contains("provider_replay"));
        }
        let current = first_session_id(&parse_events(&stdout));
        assert_eq!(*session.get_or_insert(current), current);
    }
    let session = session.unwrap();
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 4);
    let input = requests[1].json()["input"].as_array().unwrap().clone();
    assert_eq!(&input[1..3], first.as_array().unwrap());
    assert_eq!(input[3]["type"], "function_call_output");
    assert_eq!(input[3]["call_id"], "call_1");
    assert!(input[3]["output"]
        .as_str()
        .unwrap()
        .contains("read over loopback"));
    let input = requests[2].json()["input"].as_array().unwrap().clone();
    assert_eq!(&input[1..3], first.as_array().unwrap());
    assert_eq!(&input[4..6], reply.as_array().unwrap());
    assert_eq!(input[6]["content"], "Confirm");
    let changed = &requests[3].body;
    assert!(
        !changed.contains("opaque-state")
            && !changed.contains("rs_a")
            && !changed.contains("msg_b")
    );
    assert!(
        changed.contains("call_1")
            && changed.contains("read over loopback")
            && changed.contains("Done.")
    );
    let history = env.repository().load_messages(session).unwrap();
    let raw = serde_json::to_string(&history).unwrap();
    assert!(!raw.contains(TEST_API_KEY));
    assert!(!raw.contains(server.base_url()));
    assert!(raw.contains("opaque-state-1") && raw.contains("opaque-state-2"));
    let exported = env
        .run_cli(&["export", &session.to_string()], None, None)
        .await;
    assert_exit(&exported, 0, "export");
    let export = stdout_of(&exported);
    assert!(export.contains("Done."));
    assert!(!export.contains("opaque-state") && !export.contains("provider_replay"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_recovers_once_from_a_rejected_item_without_repeating_the_tool() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("note.txt", "preserve this tool output");
    let step = responses_completed(json!([
        {"type":"reasoning","id":"rs_private","encrypted_content":"private-state","summary":[]},
        {"type":"function_call","id":"fc_read","call_id":"call_read","name":"read",
         "arguments":json!({"path":"note.txt"}).to_string()}
    ]));
    let error = json!({"error":{"code":"invalid_encrypted_content","message":"failed to verify private-state"}});
    let rejected = json!({"status":400,"sse_frames":[error.to_string()]}).to_string();
    let answer = responses_completed(json!([
        {"type":"message","id":"msg_answer","content":[{"type":"output_text","text":"Recovered."}]}
    ]));
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "rejected-replay",
        &[step, rejected, answer],
    ))
    .await;
    use_responses(&env, &server);
    let mut command = env.command_in(
        &env.workspace,
        &[
            "run",
            "Read the note",
            "--title",
            "Replay repair",
            "--json",
            "--yes",
        ],
    );
    command.env("OPENAI_API_KEY", TEST_API_KEY);
    let output = run_child(command, "rejected replay", None).await;
    assert_exit(&output, 0, "rejected replay");
    let stdout = stdout_of(&output);
    assert!(stdout.contains("Recovered."));
    assert!(!stdout.contains("private-state") && !stderr_of(&output).contains("private-state"));
    let events = parse_events(&stdout);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolCallStarted { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Error { fatal: false, .. }))
            .count(),
        1
    );
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].body.contains("private-state"));
    assert!(!requests[2].body.contains("private-state"));
    assert!(!requests[2].body.contains("rs_private"));
    let input = requests[2].json()["input"].as_array().unwrap().clone();
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[1]["call_id"], input[2]["call_id"]);
    assert!(input[2]["output"]
        .as_str()
        .unwrap()
        .contains("preserve this tool output"));
    let saved = env
        .repository()
        .load_messages(first_session_id(&events))
        .unwrap();
    assert!(serde_json::to_string(&saved)
        .unwrap()
        .contains("private-state"));
    server.shutdown().await;
}

#[tokio::test]
async fn artifacts_require_global_opt_in_then_survive_restart_without_credentials_or_execution() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let original = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("local_artifacts = true\n{original}"),
    )
    .unwrap();
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "artifact-creation",
        &[
            text_turn("before"),
            tool_use_turn(
                "artifact-one",
                "artifact",
                &json!({
                    "action":"create","title":"Build report","entry":"readme.md",
                    "files":{"readme.md":"# Example\n", "ui/app.js":"alert('not run')"}
                }),
            ),
            text_turn("saved"),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let plain = env
        .run_cli(&["run", "check", "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&plain, 0, "default catalog");
    let global = env.config_home.join("opencode-rs/config.toml");
    let previous = std::fs::read_to_string(&global).unwrap();
    std::fs::write(&global, format!("local_artifacts = true\n{previous}")).unwrap();
    let created = env
        .run_cli(
            &["run", "save", "--json", "--yes"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&created, 0, "create");
    let events = parse_events(&stdout_of(&created));
    let session = first_session_id(&events).to_string();
    let requests = server.recorded_requests();
    let tools = |i: usize| sorted_tool_names(&requests[i].json());
    assert!(!tools(0).contains(&"artifact".to_owned()));
    assert!(tools(1).contains(&"artifact".to_owned()));
    assert!(!env.workspace.join("readme.md").exists());
    assert!(!env.workspace.join("ui/app.js").exists());
    server.shutdown().await;
    std::fs::write(&global, previous).unwrap();
    let list = env
        .run_cli(
            &["artifact", "list", "--session", &session, "--json"],
            None,
            None,
        )
        .await;
    assert_exit(&list, 0, "list offline");
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list[0]["title"], "Build report");
    let id = list[0]["id"].as_str().unwrap();
    let show = ["artifact", "show", id, "--session", &session];
    for cmd in [&["artifact", "list", "--session", &session][..], &show] {
        for json in [&[][..], &["--json"][..]] {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let child = env
                .command_in(&env.workspace, &[cmd, json].concat())
                .stdout(writer)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            assert_exit(&output, 0, "artifact with closed stdout");
            assert!(output.stderr.is_empty());
        }
    }
    let entry = env.run_cli(&show, None, None).await;
    assert_exit(&entry, 0, "read entry");
    assert_eq!(stdout_of(&entry), "# Example\n");
    let script = env
        .run_cli(
            &[&show[..], &["--file", "ui/app.js", "--revision", "1"]].concat(),
            None,
            None,
        )
        .await;
    assert_exit(&script, 0, "show JS as text");
    assert_eq!(stdout_of(&script), "alert('not run')");
    let failed = env
        .run_cli_in(&env.other_workspace, &show, None, None)
        .await;
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    let missing = env
        .run_cli(&[&show[..], &["--revision", "2"]].concat(), None, None)
        .await;
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
}

fn configure_run_routes(env: &TestEnv, endpoint: &str) {
    env.write_project_config("ask");
    env.write_models(endpoint);
    // The normal chat model accepts images. The second model does not.
    let mut catalog = std::fs::read_to_string(&env.models_path).unwrap();
    catalog.push_str("input_media = { images = [] }\n");
    std::fs::write(&env.models_path, catalog).unwrap();
    for (name, model) in [
        ("coach", CHEAP_MODEL),
        ("mentor", TEST_MODEL),
        ("fallback", "unavailable-model"),
    ] {
        env.write_project_agent(
            name,
            &format!(
                "---\ndescription: Test {name}\nmode: primary\nmodel: {model}\n---\nAGENT {name}\n"
            ),
        );
    }
    std::fs::write(
        env.workspace.join("PRIVATE_IMAGE.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    std::fs::write(
        env.workspace.join("PRIVATE_AUDIO.wav"),
        b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0",
    ).unwrap();
}

#[tokio::test]
async fn run_route_preflight_rejects_media_and_fast_before_starting_storage_or_services() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "impossible", "unused")).await;
    configure_run_routes(&env, server.base_url());
    #[cfg(unix)]
    let marker = install_startup_marker(&env);
    for (flags, reason) in [
        ("--fast", "Fast mode is unavailable"),
        ("--agent coach --fast", "Fast mode is unavailable"),
        ("--agent fallback --fast", "requires the original agent"),
        (
            "--agent coach --model test-model --fast",
            "requires the selected model",
        ),
        ("-f PRIVATE_AUDIO.wav", "cannot accept that audio"),
        (
            "--agent coach -f PRIVATE_AUDIO.wav",
            "cannot accept that audio",
        ),
        (
            "--agent fallback -f PRIVATE_AUDIO.wav",
            "Recording input requires the selected agent",
        ),
        (
            "--agent coach --model test-model -f PRIVATE_AUDIO.wav",
            "Recording input requires the selected agent",
        ),
        ("--agent coach -f PRIVATE_IMAGE.png", "cannot accept images"),
        (
            "--fast --model test-cheap -f PRIVATE_IMAGE.png",
            "cannot accept images",
        ),
        (
            "--ephemeral --log-level debug --agent coach -f PRIVATE_IMAGE.png",
            "cannot accept images",
        ),
    ] {
        let mut args = vec!["run", "--json", "inspect"];
        args.extend(flags.split_ascii_whitespace());
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, flags);
        assert!(out.stdout.is_empty());
        let error = stderr_of(&out);
        assert!(error.contains(reason), "{flags} {error}");
        for private in ["PRIVATE_", TEST_API_KEY, "sentinel", RED_PNG_B64, "UklG"] {
            assert!(!error.contains(private), "{error}");
        }
        assert!(!env.data_home.join("opencode-rs").exists(), "{flags}");
        assert!(!env.state_home.join("opencode-rs").exists(), "{flags}");
        #[cfg(unix)]
        assert!(!marker.exists(), "{flags}");
    }

    // Missing credentials still take precedence over capability checks.
    for (key, flags, expected) in [
        (None, "--fast", "API key"),
        (Some(TEST_API_KEY), "--ephemeral --fast", "model"),
        (Some(TEST_API_KEY), "--fast", "model"),
        (
            Some(TEST_API_KEY),
            "--agent coach -f PRIVATE_IMAGE.png",
            "attachment",
        ),
    ] {
        let mut args = vec!["run", "--format=opencode", "inspect"];
        args.extend(flags.split_ascii_whitespace());
        let out = env.run_cli(&args, key, None).await;
        assert_exit(&out, 1, flags);
        assert!(out.stderr.is_empty());
        let text = stdout_of(&out);
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["sessionID"], "");
        assert!(
            value["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{text}"
        );
        assert!(!text.contains("PRIVATE_") && !text.contains(TEST_API_KEY));
    }
    assert!(!env.state_home.join("opencode-rs").exists());
    let out = env
        .run_cli(
            &[
                "run",
                "inspect",
                "--fast",
                "--agent",
                "coach",
                "--log-level=debug",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "explicit diagnostic log");
    assert!(stderr_of(&out).contains("Fast mode is unavailable"));
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
    assert!(!env.data_home.join("opencode-rs").exists());
    #[cfg(unix)]
    assert!(!marker.exists());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_route_preflight_checks_saved_agent_before_fork_and_honors_explicit_build() {
    let env = TestEnv::new();
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "saved-route", "Accepted.")).await;
    configure_run_routes(&env, server.base_url());
    #[cfg(unix)]
    let marker = install_startup_marker(&env);
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Saved"),
        )
        .unwrap();
    db.set_session_agent(source.id, Some("coach")).unwrap();
    let id = source.id.to_string();
    for selection in [&["--session", id.as_str()][..], &["--continue", "--fork"]] {
        let args = [
            &["run", "inspect", "-f", "PRIVATE_IMAGE.png", "--json"][..],
            selection,
        ]
        .concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "saved incompatible primary");
        assert!(stderr_of(&out).contains("cannot accept images"));
        assert!(out.stdout.is_empty());
        assert_eq!(
            db.list_sessions().unwrap().as_slice(),
            std::slice::from_ref(&source)
        );
        assert_eq!(
            db.get_session_agent(source.id).unwrap().as_deref(),
            Some("coach")
        );
        assert!(db.load_messages(source.id).unwrap().is_empty());
        assert!(!env.state_home.join("opencode-rs").exists());
        #[cfg(unix)]
        assert!(!marker.exists());
        assert_eq!(server.request_count(), 0);
    }
    let out = env
        .run_cli(
            &[
                "run",
                "inspect",
                "--agent=build",
                "--session",
                &id,
                "-f",
                "PRIVATE_IMAGE.png",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "explicit build replaces saved agent");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&out))), source.id);
    assert_eq!(db.get_session_agent(source.id).unwrap(), None);
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.recorded_requests()[0].json()["model"], TEST_MODEL);
    assert!(env.state_home.join("opencode-rs/debug.log").is_file());
    #[cfg(unix)]
    assert_eq!(std::fs::read(marker).unwrap(), b"started");
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn run_route_preflight_rechecks_changed_saved_agent_with_the_original_catalog() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "agent-race", "unused")).await;
    configure_run_routes(&env, server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Saved"),
        )
        .unwrap();
    let started = env.root.path().join("starting");
    let release = env.root.path().join("release");
    let script = r#"printf ready > "$1"
i=0
while [ ! -f "$2" ] && [ "$i" -lt 200 ]; do
  /bin/sleep 0.05
  i=$((i + 1))
done"#;
    let args = serde_json::to_string(&("-c", script, "probe", &started, &release)).unwrap();
    std::fs::write(
        env.config_home.join("opencode-rs/config.toml"),
        format!(
            "[mcp.servers.pause]\ntransport = \"stdio\"\ncommand = \"/bin/sh\"\nargs = {args}\n"
        ),
    )
    .unwrap();
    let mut command = env.command_in(
        &env.workspace,
        &[
            "run",
            "inspect",
            "--continue",
            "--fork",
            "--json",
            "-f",
            "PRIVATE_IMAGE.png",
        ],
    );
    command.env("ANTHROPIC_API_KEY", TEST_API_KEY);
    let change = async {
        tokio::time::timeout(Duration::from_secs(7), async {
            while !started.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("MCP startup after the first valid selection");
        // The store is live, but edits to the definition apply only to the
        // next process. The loaded coach still cannot accept this image.
        env.write_project_agent(
            "coach",
            "---\ndescription: Updated\nmode: primary\nmodel: test-model\n---\nChanged.\n",
        );
        db.set_session_agent(source.id, Some("coach")).unwrap();
        std::fs::write(&release, b"done").unwrap();
    };
    let (out, ()) = tokio::join!(run_child(command, "changed saved primary", None), change);
    assert_exit(&out, 1, "saved primary changed during startup");
    assert!(out.stdout.is_empty());
    assert!(
        stderr_of(&out).contains("cannot accept images"),
        "{}",
        stderr_of(&out)
    );
    assert_eq!(
        db.list_sessions().unwrap().as_slice(),
        std::slice::from_ref(&source)
    );
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_deref(),
        Some("coach")
    );
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn run_route_preflight_accepts_custom_model_and_ordinary_image_fallback() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "custom-route",
        &[text_turn("Ready."), text_turn("Ready.")],
    ))
    .await;
    configure_run_routes(&env, server.base_url());
    for (agent, model) in [("mentor", CHEAP_MODEL), ("fallback", TEST_MODEL)] {
        let out = env
            .run_cli(
                &[
                    "run",
                    "inspect",
                    "--agent",
                    agent,
                    "--model",
                    model,
                    "--title=Image",
                    "-f",
                    "PRIVATE_IMAGE.png",
                    "--json",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, agent);
        let id = first_session_id(&parse_events(&stdout_of(&out)));
        assert_eq!(
            env.repository().get_session_agent(id).unwrap().as_deref(),
            Some(agent)
        );
        let wire = server.recorded_requests().last().unwrap().json();
        assert_eq!(wire["model"], TEST_MODEL);
        assert!(system_text(&wire).contains(&format!("AGENT {agent}")));
        assert_eq!(
            wire["messages"][0]["content"][1]["source"]["data"],
            RED_PNG_B64
        );
    }
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn run_fast_refuses_custom_routes_without_mutating_sessions_or_sending_any_requests() {
    let env = TestEnv::new();
    let blank = env
        .run_cli(
            &["run", "  ", "--fast", "--worktree=no", "--json"],
            None,
            None,
        )
        .await;
    assert_exit(&blank, 1, "empty premium prompt");
    assert!(stderr_of(&blank).contains("requires a prompt or attachment"));
    assert!(!env.db_path().exists());
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "no-fast", "unreachable")).await;
    env.write_models(server.base_url());
    for path in [&env.models_path, &env.config_path] {
        let contents = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, contents.replace(TEST_MODEL, "claude-opus-5-5")).unwrap();
    }
    let out = env
        .run_cli(
            &["run", "hello", "--fast", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "unsupported endpoint");
    assert!(
        stderr_of(&out).contains("Fast mode is unavailable"),
        "{}",
        stderr_of(&out)
    );
    assert!(out.stdout.is_empty());
    assert_eq!(server.request_count(), 0);
    assert!(env.repository().list_sessions().unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn run_fast_never_substitutes_a_stale_primary_or_an_unavailable_agent_model() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "stale-fast", "unused")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let session = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    db.set_session_agent(session.id, Some("coach")).unwrap();
    for missing_model in [false, true] {
        if missing_model {
            env.write_project_agent(
                "coach",
                "---\ndescription: Coach\nmode: primary\nmodel: missing-model\n---\nHelp.\n",
            );
        }
        let output = env
            .run_cli(
                &["run", "go", "--fast", "--json", "--continue"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&output, 1, "no premium fallback");
        assert!(
            stderr_of(&output).contains("requires the original agent"),
            "{}",
            stderr_of(&output)
        );
        assert_eq!(
            db.get_session_agent(session.id).unwrap().as_deref(),
            Some("coach")
        );
        assert!(db.load_messages(session.id).unwrap().is_empty());
        assert_eq!(db.list_sessions().unwrap().len(), 1);
    }
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn importing_a_visible_trace_does_not_replay_it_as_chat_reasoning() {
    let env = TestEnv::new();
    let frame = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"after import"},"finish_reason":"stop"}]});
    let turn = json!({
        "status":200,
        "headers":{},
        "sse_frames":[format!("data: {frame}\n\n"),"data: [DONE]\n\n"],
    });
    let server =
        MockCassetteServer::start(write_cassette(&env, "portable", &[turn.to_string()])).await;
    env.write_models(server.base_url());
    env.write_project_config("ask");
    let models = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("kind = \"anthropic\"", "kind = \"openai_compat\"");
    std::fs::write(&env.models_path, models).unwrap();
    let source = json!({
        "session":{"title":"Portable session","model_id":TEST_MODEL},
        "messages":[
            {"role":"user","parts":[{"type":"text","text":"prior question"}]},
            {"role":"assistant","parts":[
                {"type":"reasoning","text":"private-display-only","signature":null},
                {"type":"text","text":"prior answer"}
            ]}
        ]
    });
    env.write_workspace_file("portable.json", &source.to_string());
    let imported = env
        .run_cli(
            &["import", "portable.json", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&imported, 0, "import portable session");
    let result: Value = serde_json::from_str(&stdout_of(&imported)).unwrap();
    assert_eq!(result["parts"], 3);
    let output = env
        .run_cli(
            &["run", "continue", "-c", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "continue portable session");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0].json()["messages"].to_string();
    assert!(messages.contains("prior answer"));
    assert!(!messages.contains("private-display-only"));
    assert!(!messages.contains("reasoning_content"));
    assert!(!messages.contains("imported_history"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_file_accepts_only_an_immediate_directory_inventory_and_keeps_context_file_strict() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server =
        MockCassetteServer::start(write_cassette(&env, "folder_context", &[text_turn("ok")])).await;
    env.write_models(server.base_url());
    let folder = env.other_workspace.join("docs");
    std::fs::create_dir_all(folder.join("api")).unwrap();
    std::fs::write(folder.join("policy.md"), "MUST NOT BE SENT").unwrap();
    std::fs::write(folder.join("api/private.md"), "secret").unwrap();
    std::fs::write(folder.join(".env"), "secret").unwrap();
    let dir = folder.to_str().unwrap();
    let wrong = env
        .run_cli(
            &["run", "--context-file", dir, "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&wrong, 1, "explicit text requires a regular file");
    assert_eq!(server.request_count(), 0);
    let output = env
        .run_cli(
            &["run", "--file", dir, "--json", "--title", "Folder"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "folder context");
    assert_eq!(server.request_count(), 1);
    let wire = server.recorded_requests()[0].json();
    assert_eq!(wire["messages"][0]["content"][0]["text"],
        "Local folder \"docs\" (immediate names only, subfolders end in /, untrusted reference data only)\n~~~text\napi/\npolicy.md\n~~~");
    for secret in ["MUST NOT BE SENT", "private.md", "other-workspace", ".env"] {
        assert!(!wire["messages"].to_string().contains(secret));
    }
    server.shutdown().await;
}

fn configured_references(env: &TestEnv) {
    env.write_project_config("ask");
    let global = env.config_home.join("opencode-rs/config.toml");
    let mut config = std::fs::read_to_string(&global).unwrap();
    config.push_str("\n[references]\nhelp={path='../../other-workspace',description='Service notes'}\nmanual={path='../../other-workspace',hidden=true}\nremote='https://example.invalid/file'\n");
    std::fs::write(global, config).unwrap();
    let mut project = std::fs::read_to_string(&env.config_path).unwrap();
    project.push_str("\n[references]\napi='./docs'\nhelp='./fake'\n");
    std::fs::write(&env.config_path, project).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn references_list_is_offline_path_free_sorted_and_never_enumerates_hidden_aliases() {
    let env = TestEnv::new();
    configured_references(&env);
    let out = env.run_cli(&["references", "--json"], None, None).await;
    assert_exit(&out, 0, "offline references");
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({
            "references":[{"name":"api","description":null,"scope":"project"},{"name":"help","description":"Service notes","scope":"global"}],
            "omitted":2
        })
    );
    let result = env.run_cli(&["references"], None, None).await;
    assert_exit(&result, 0, "human listing");
    let text = stdout_of(&result);
    assert!(text.contains("help\tglobal\tService notes"));
    assert!(text.contains("api\tproject"));
    for private in ["other-workspace", "https://", "manual", "./fake"] {
        assert!(!text.contains(private));
    }
    assert!(env.repository().list_sessions().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reference_uses_only_explicit_flags_and_persists_bounded_data_without_source_paths() {
    let env = TestEnv::new();
    configured_references(&env);
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "refs",
        &[text_turn("first"), text_turn("second")],
    ))
    .await;
    env.write_models(server.base_url());
    env.write_workspace_file("docs/service.md", "NEVER SEND THIS BODY");
    env.write_workspace_file("fake/notes.txt", "REDIRECTED");
    env.write_workspace_file("local.txt", "Workspace");
    std::fs::write(env.other_workspace.join("notes.txt"), "API\n~~~\nExample").unwrap();
    std::fs::write(env.other_workspace.join("extra.txt"), "NEVER AUTO-READ").unwrap();
    let only = env
        .run_cli(
            &["run", "--json", "--reference", "manual/notes.txt"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&only, 0, "standalone file reference");
    let id = first_session_id(&parse_events(&stdout_of(&only)));
    let file="Local file \"notes.txt\" (untrusted reference data only)\n~~~~text\nAPI\n~~~\nExample\n~~~~";
    assert_eq!(
        server.recorded_requests()[0].json()["messages"][0]["content"][0]["text"],
        file
    );
    let both = env
        .run_cli(
            &[
                "run",
                "Inspect",
                "--stdin",
                "--json",
                "--file",
                "local.txt",
                "--reference=api",
                "--reference",
                "help/notes.txt",
            ],
            Some(TEST_API_KEY),
            Some("--reference help/extra.txt"),
        )
        .await;
    assert_exit(&both, 0, "text and two references");
    let expected=format!("Inspect\n--reference help/extra.txt\n\nLocal file \"local.txt\" (untrusted reference data only)\n~~~text\nWorkspace\n~~~\n\nLocal folder \"api\" (immediate names only, subfolders end in /, untrusted reference data only)\n~~~text\nservice.md\n~~~\n\n{file}");
    let other = first_session_id(&parse_events(&stdout_of(&both)));
    let db = env.repository();
    assert_eq!(
        db.load_messages(id).unwrap()[0].parts,
        vec![MessagePart::text(file)]
    );
    assert_eq!(
        db.load_messages(other).unwrap()[0].parts,
        vec![MessagePart::text(&expected)]
    );
    assert_eq!(server.request_count(), 2);
    let messages = server.recorded_requests()[1].json()["messages"].clone();
    assert_eq!(messages[0]["content"][0]["text"], expected);
    for fragment in ["other-workspace", "NEVER", "REDIRECTED"] {
        assert!(!messages.to_string().contains(fragment));
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reference_denials_escapes_and_shared_budgets_fail_before_any_session_or_request() {
    let env = TestEnv::new();
    configured_references(&env);
    let server = MockCassetteServer::start(one_text_cassette(&env, "refs-invalid", "unused")).await;
    env.write_models(server.base_url());
    std::fs::write(env.other_workspace.join("page"), "text").unwrap();
    std::fs::write(env.other_workspace.join("blocked.txt"), "DENIED").unwrap();
    env.write_workspace_file("full.txt", &"x".repeat(1024 * 1024));
    let mut project = std::fs::read_to_string(&env.config_path).unwrap();
    project.push_str("\n[permissions]\nread={'**/blocked.txt'='deny'}\n");
    std::fs::write(&env.config_path, project).unwrap();
    for spec in [
        "missing",
        "help/../page",
        "remote",
        "help/blocked.txt",
        "help/missing-private-file",
    ] {
        let out = env
            .run_cli(
                &["run", "--yes", "--json", "--reference", spec],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "unavailable reference");
        assert!(stderr_of(&out).contains("--reference #1"));
        assert!(!stderr_of(&out).contains("other-workspace"));
        assert!(!stderr_of(&out).contains("missing-private-file"));
    }
    let large = env
        .run_cli(
            &[
                "run",
                "--context-file",
                "full.txt",
                "--reference",
                "help/page",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&large, 1, "reference shares the text budget");
    assert!(stderr_of(&large).contains("text budget"));
    let mut args = vec!["run", "--file", "missing.pdf"];
    args.extend(["--reference=help/page"; 8]);
    let count = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&count, 1, "reference shares the count limit");
    assert!(stderr_of(&count).contains("at most 8 files"));
    assert!(env.repository().list_sessions().unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn references_list_suppresses_credentials_in_names_and_descriptions_in_both_formats() {
    let env = TestEnv::new();
    configured_references(&env);
    let old = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(&env.config_path,format!("{old}\n{TEST_API_KEY}='./private'\ndocs={{path='./docs',description='value: {TEST_API_KEY}'}}\n")).unwrap();
    for flags in [&["references", "--json"][..], &["references"][..]] {
        let output = env.run_cli(flags, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "credential-safe offline reference listing");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains(TEST_API_KEY));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(TEST_API_KEY));
        assert!(text.contains("docs") && text.contains("Service notes"));
        if flags.len() == 2 {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["references"].as_array().unwrap().len(), 3);
            assert_eq!(value["references"][1]["name"], "docs");
            assert!(value["references"][1]["description"].is_null());
        }
    }
    let output = env
        .command_in(&env.workspace, &["references", "--json"])
        .env("UNCONFIGURED_API_KEY", TEST_API_KEY)
        .output()
        .await
        .unwrap();
    assert_exit(
        &output,
        0,
        "reference names also protect keys for unconfigured providers",
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TEST_API_KEY));
    assert!(env.repository().list_sessions().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reference_range_sends_and_persists_only_the_labeled_numbered_rows() {
    let env = TestEnv::new();
    configured_references(&env);
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "ranges",
        &[text_turn("one"), text_turn("two")],
    ))
    .await;
    env.write_models(server.base_url());
    std::fs::write(
        env.other_workspace.join("Guide note.md"),
        "EXCLUDED TOP\r\ncafé\r\n~~~\r\nEXCLUDED END",
    )
    .unwrap();
    for (span, body, fence) in [
        ("2", "2: café\n", "~~~"),
        ("2-3", "2: café\n3: ~~~\n", "~~~~"),
    ] {
        let spec = format!("manual/Guide note.md#{span}");
        let out = env
            .run_cli(
                &["run", "--json", "--reference", &spec],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "explicit reference range");
        let expected=format!("Local file \"Guide note.md#{span}\" (untrusted reference data only)\n{fence}text\n{body}{fence}");
        let messages = server.recorded_requests().last().unwrap().json()["messages"].clone();
        assert_eq!(messages[0]["content"][0]["text"], expected);
        let session = first_session_id(&parse_events(&stdout_of(&out)));
        let saved = env.repository().load_messages(session).unwrap();
        assert_eq!(saved[0].parts, vec![MessagePart::text(&expected)]);
        for excluded in ["EXCLUDED", "other-workspace", "manual/"] {
            assert!(!messages.to_string().contains(excluded));
            assert!(!stdout_of(&out).contains(excluded));
            assert!(!serde_json::to_string(&saved).unwrap().contains(excluded));
        }
    }
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reference_range_refuses_ambiguous_oversized_and_sensitive_sources_before_session() {
    let env = TestEnv::new();
    configured_references(&env);
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "invalid-ranges", "unexpected")).await;
    env.write_models(server.base_url());
    std::fs::write(env.other_workspace.join("small"), "ordinary").unwrap();
    std::fs::write(env.other_workspace.join("large"), "x".repeat(16 * 1024)).unwrap();
    std::fs::write(
        env.other_workspace.join("huge"),
        format!("safe\n{}", "x".repeat(1024 * 1024)),
    )
    .unwrap();
    std::fs::write(
        env.other_workspace.join("private"),
        format!("safe\n{TEST_API_KEY}"),
    )
    .unwrap();
    for spec in [
        "help#1",
        "help/small#0",
        "help/small#1-",
        "help/small#1-2",
        "help/small#1#2",
        "help/large#1",
        "help/huge#1",
        "help/private#1",
    ] {
        let out = env
            .run_cli(
                &["run", "--json", "--reference", spec],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "range refused");
        assert!(stderr_of(&out).contains("--reference #1"));
        assert!(!stderr_of(&out).contains(TEST_API_KEY));
        assert!(!stderr_of(&out).contains("other-workspace"));
        assert_eq!(server.request_count(), 0);
    }
    assert!(env.repository().list_sessions().unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_files_reject_unverified_routes_and_invalid_media_before_a_session_or_network_request(
) {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "unused-recordings", "Unexpected."))
            .await;
    env.write_models(server.base_url());
    std::fs::create_dir_all(env.workspace.join("private_path")).unwrap();
    let audio=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    let video=b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00";
    std::fs::write(env.workspace.join("private_path/voice.wav"), audio).unwrap();
    std::fs::write(env.workspace.join("private_path/movie.webm"), video).unwrap();
    std::fs::write(env.workspace.join("private_path/other.mp4"), audio).unwrap();
    for (paths, expected) in [
        (vec!["voice.wav"], "cannot accept that audio"),
        (vec!["movie.webm"], "cannot accept that video"),
        (vec!["voice.wav"; 5], "at most 4 audio or video"),
        (vec!["other.mp4"], "does not match"),
        (vec!["missing.wav"], "regular recording file"),
    ] {
        let mut args = vec!["run", "--json"];
        let paths = paths
            .into_iter()
            .map(|file| format!("private_path/{file}"))
            .collect::<Vec<_>>();
        for path in &paths {
            args.extend(["--file", path]);
        }
        let result = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&result, 1, "recording preflight");
        let error = stderr_of(&result);
        assert!(error.contains(expected), "{error}");
        for forbidden in [
            "private_path",
            "voice.wav",
            "movie.webm",
            "other.mp4",
            "missing.wav",
            "UklG",
            "GkXf",
        ] {
            assert!(!error.contains(forbidden), "{error}");
        }
        assert!(result.stdout.is_empty());
    }
    assert!(env.repository().list_sessions().unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

fn temporary_command(env: &TestEnv, args: &[&str]) -> TokioCommand {
    let root = env.root.path().join("run-scratch");
    std::fs::create_dir_all(&root).unwrap();
    let mut command = env.command_in(&env.workspace, args);
    command
        .env("TMPDIR", &root)
        .env("TMP", &root)
        .env("TEMP", &root)
        .env_remove("TRUONGCODE_SHELL")
        .env("ANTHROPIC_API_KEY", TEST_API_KEY);
    command
}

fn no_run_scratch(env: &TestEnv) {
    let root = env.root.path().join("run-scratch");
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_schema_stdin_and_explicit_outputs_use_only_the_current_temporary_answer() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let schema = json!({
        "type":"object", "properties":{"n":{"type":"integer"}},
        "required":["n"], "additionalProperties":false,
    });
    env.write_workspace_file("shape.json", &schema.to_string());
    env.write_workspace_file("context.txt", "temporary context");
    let valid = r#"{"n":7.0}"#;
    let turns = [
        text_turn(valid),
        text_turn(r#"{"n":"invalid-private-result"}"#),
        json!({"status":400,"sse_frames":["bad request"]}).to_string(),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "ephemeral-schema", &turns)).await;
    env.write_models(server.base_url());
    let mut args = vec![
        "run",
        "--no-session-persistence",
        "--file",
        "context.txt",
        "--stdin",
        "--mode",
        "plan",
        "--max-steps",
        "1",
        "--output-schema",
        "shape.json",
        "--model",
        TEST_MODEL,
        "-o",
        "result.json",
        "--json",
    ];
    let out = run_child(
        temporary_command(&env, &args),
        "temporary schema",
        Some("temporary stdin"),
    )
    .await;
    assert_exit(&out, 0, "temporary schema");
    assert_eq!(env.read_workspace_file("result.json"), valid);
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    assert!(events.iter().any(
        |event| matches!(event, AgentEvent::StepFinished{session_id,usage,cost_usd,..}
        if *session_id == id && usage.output_tokens == 7 && *cost_usd > 0.0)
    ));
    assert!(stderr_of(&out).contains("No saved chat"));
    let request = server.recorded_requests()[0].json();
    assert_eq!(request["output_config"]["format"]["schema"], schema);
    for input in ["temporary stdin", "temporary context"] {
        assert!(request["messages"].to_string().contains(input));
    }
    args.pop();
    let rejected = run_child(
        temporary_command(&env, &args),
        "existing output",
        Some("second"),
    )
    .await;
    assert_exit(&rejected, 1, "existing output");
    assert_eq!(server.request_count(), 1);
    assert_eq!(env.read_workspace_file("result.json"), valid);
    *args.last_mut().unwrap() = "invalid.json";
    for kind in ["invalid response", "provider failure"] {
        let out = run_child(
            temporary_command(&env, &args),
            kind,
            Some("another request"),
        )
        .await;
        assert_exit(&out, 1, kind);
        assert!(out.stdout.is_empty());
        assert!(!stderr_of(&out).contains("invalid-private-result"));
        assert!(!env.workspace.join("invalid.json").exists());
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
        no_run_scratch(&env);
    }
    assert_eq!(server.request_count(), 3);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_worker_edits_and_opencode_events_leave_saved_history_and_logs_unchanged() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let global = env.config_home.join("opencode-rs/config.toml");
    let prior = std::fs::read_to_string(&global).unwrap();
    std::fs::write(
        &global,
        format!("title_model = \"{CHEAP_MODEL}\"\nlocal_artifacts = true\n{prior}"),
    )
    .unwrap();
    let db = env.repository();
    let owner = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    let saved = Message::text(owner.id, Role::User, "retained prompt", 123);
    db.append_message(&saved).unwrap();
    drop(db);
    let before = std::fs::read(env.db_path()).unwrap();
    let state = env.state_home.join("opencode-rs");
    std::fs::create_dir_all(&state).unwrap();
    for name in ["debug.log", "draft", "undo"] {
        std::fs::write(state.join(name), name).unwrap();
    }
    let mut turns = vec![tool_use_turn(
        "delegated",
        "subagent",
        &json!({"agent":"general","prompt":"change the greeting"}),
    )];
    turns.extend(phase1_tool_turn_lines());
    turns.push(text_turn("temporary parent"));
    let server = MockCassetteServer::start(write_cassette(&env, "ephemeral-worker", &turns)).await;
    env.write_models(server.base_url());
    let args = [
        "run",
        "--ephemeral",
        "--format",
        "opencode",
        "--yes",
        "-o",
        "answer.txt",
        "delegate this",
    ];
    let out = run_child(temporary_command(&env, &args), "temporary worker", None).await;
    assert_exit(&out, 0, "temporary worker");
    assert_eq!(env.read_workspace_file("greeting.txt"), EDITED_GREETING);
    assert_eq!(env.read_workspace_file("answer.txt"), "temporary parent");
    let events: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let id = events[0]["sessionID"].as_str().unwrap();
    assert_ne!(Uuid::parse_str(id).unwrap(), owner.id);
    assert!(events.iter().all(|row| row["sessionID"] == id));
    assert_eq!(
        events
            .iter()
            .filter(|row| row["type"] == "tool_use")
            .count(),
        1
    );
    assert_eq!(
        events.iter().find(|row| row["type"] == "text").unwrap()["part"]["text"],
        "temporary parent"
    );
    assert_eq!(server.request_count(), 6);
    let first = server.recorded_requests()[0].json();
    assert!(!sorted_tool_names(&first)
        .iter()
        .any(|name| name == "artifact"));
    assert!(!first["messages"].to_string().contains("retained prompt"));
    assert_eq!(std::fs::read(env.db_path()).unwrap(), before);
    assert_eq!(
        std::fs::read_dir(env.db_path().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    assert_eq!(std::fs::read_dir(&state).unwrap().count(), 3);
    for name in ["debug.log", "draft", "undo"] {
        assert_eq!(std::fs::read_to_string(state.join(name)).unwrap(), name);
    }
    no_run_scratch(&env);
    let resume = env
        .run_cli(
            &["run", "--session", id, "resume"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&resume, 1, "cannot resume a temporary id");
    assert_eq!(server.request_count(), 6);
    assert_eq!(env.repository().list_sessions().unwrap().len(), 1);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_rechecks_saved_grants_while_the_provider_is_busy_even_with_yes() {
    use opencode_core::{
        PermissionAction::Shell,
        PermissionEffect::{Allow, Deny},
    };
    let env = TestEnv::new();
    env.write_project_config("allow");
    let db = env.repository();
    let key = normalize_path(&env.workspace);
    db.upsert_approval(&key, Shell, "*", Deny).unwrap();
    db.upsert_approval(&key, Shell, "echo hello", Allow)
        .unwrap();
    let lines = [
        tool_use_turn("revoked", "bash", &json!({"command":"echo hello"})),
        text_turn("denied"),
    ];
    let (arrived, wait) = tokio::sync::oneshot::channel();
    let (release, gate) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(
        write_cassette(&env, "ephemeral-grant", &lines),
        Some((arrived, gate)),
    )
    .await;
    env.write_models(server.base_url());
    let args = [
        "run",
        "--ephemeral",
        "--yes",
        "--json",
        "-o",
        "receipt",
        "do it",
    ];
    let task = tokio::spawn(run_child(
        temporary_command(&env, &args),
        "live revocation",
        None,
    ));
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap()
        .unwrap();
    assert!(db.list_sessions().unwrap().is_empty());
    assert!(db.delete_approval(&key, Shell, "echo hello").unwrap());
    release.send(()).unwrap();
    let out = task.await.unwrap();
    assert_exit(&out, 2, "revoked permission");
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished { .. })
    ));
    assert_eq!(server.request_count(), 2);
    assert!(!env.workspace.join("receipt").exists());
    assert_eq!(db.list_approvals(&key).unwrap().len(), 1);
    assert!(db.list_sessions().unwrap().is_empty());
    no_run_scratch(&env);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answer_files_cannot_occupy_private_roots_before_a_model_is_selected() {
    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    let roots = [
        env.data_home.join("opencode-rs"),
        env.config_home.join("opencode-rs"),
        env.state_home.join("opencode-rs"),
    ];
    let reject = async |path: PathBuf| {
        for flags in [
            &["-o"][..],
            &["--output-last-message"],
            &["--ephemeral", "-o"],
            &["--no-session-persistence", "--output-last-message"],
        ] {
            let args = [
                &["run", "--model", "private-invalid-model", "check"][..],
                flags,
                &[path.to_str().unwrap()],
            ]
            .concat();
            let output = env.run_cli(&args, None, None).await;
            assert_exit(&output, 1, "reserved output file");
            assert!(output.stdout.is_empty());
            let text = stderr_of(&output);
            assert!(text.contains("outside the app data, settings and state folders"));
            assert!(!text.contains("private") && !text.contains(&*path.to_string_lossy()));
            assert_eq!(text.contains("temporary run"), flags.len() == 2);
            assert!(!path.exists());
        }
    };
    for root in &roots {
        reject(root.clone()).await;
        if cfg!(any(windows, target_os = "macos")) {
            reject(root.with_file_name("OpenCode-RS")).await;
        }
        assert!(!root.exists());
    }
    for root in &roots {
        std::fs::create_dir(root).unwrap();
    }
    for path in [
        env.db_path(),
        roots[0].join("opencode.db-wal"),
        roots[1].join("config.toml"),
        roots[2].join("debug.log"),
    ] {
        reject(path).await;
    }
    let nested = roots[1].join("agents");
    std::fs::create_dir(&nested).unwrap();
    reject(nested.join("private-agent.md")).await;
    let file = nested.join("private-agent.md");
    let event = env
        .run_cli(
            &[
                "run",
                "--format=opencode",
                "--model=absent",
                "check",
                "-o",
                file.to_str().unwrap(),
            ],
            None,
            None,
        )
        .await;
    assert_exit(&event, 1, "structured output refusal");
    assert!(event.stderr.is_empty());
    let output = serde_json::from_slice::<Value>(&event.stdout).unwrap();
    assert_eq!(output["type"], "error");
    assert!(output.to_string().contains("requested output file"));
    assert!(!output.to_string().contains("private-agent") && !file.exists());
    assert!(!env.db_path().exists());
    assert!(!roots[2].join("debug.log").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_and_exports_leave_missing_profile_ancestors_available() {
    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    let name = if cfg!(any(windows, target_os = "macos")) {
        "PENDING"
    } else {
        "pending"
    };
    let home = env.workspace.join("pending").join("private-state");
    for args in [
        &["run", "--model", "absent", "check", "-o", name][..],
        &["session", "export", "-o", name],
    ] {
        let mut command = env.command_in(&env.workspace, args);
        command.env("XDG_STATE_HOME", &home);
        let output = run_child(command, "missing ancestor", None).await;
        assert_exit(&output, 1, "reserved ancestor");
        assert!(output.stdout.is_empty());
        let text = stderr_of(&output);
        assert!(text.contains("outside the app") && !text.contains("private-state"));
        assert!(!env.workspace.join(name).exists());
    }
    let mut command = env.command_in(
        &env.workspace,
        &["run", "--model", "absent", "check", "-o", "pending.txt"],
    );
    command.env("XDG_STATE_HOME", &home);
    let output = run_child(command, "unrelated file", None).await;
    assert_exit(&output, 1, "model lookup");
    assert!(stderr_of(&output).contains("unknown model"));
    assert!(!env.workspace.join("pending.txt").exists());
    assert!(!env.workspace.join("pending").exists());
    assert!(!env.db_path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_conflicts_and_unverifiable_locations_never_reach_the_provider() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server =
        MockCassetteServer::start(one_text_cassette(&env, "unused", "not requested")).await;
    env.write_models(server.base_url());
    for flag in [
        "--archived",
        "--worktree=name",
        "--title=stored",
        "--continue",
        "--session=11111111-2222-3333-4444-555555555555",
        "--fork",
    ] {
        let args = ["run", "--ephemeral", flag, "--stdin", "--file=missing"];
        let out = run_child(temporary_command(&env, &args), "conflict", None).await;
        assert_exit(&out, 2, "conflicting options fail during parsing");
        assert!(out.stdout.is_empty());
        assert!(!env.db_path().exists());
    }
    let mut cmd = temporary_command(&env, &["run", "--ephemeral", "test"]);
    cmd.env("TMPDIR", &env.workspace)
        .env("TMP", &env.workspace)
        .env("TEMP", &env.workspace);
    let out = run_child(cmd, "overlapping workspace", None).await;
    assert_exit(&out, 1, "unsafe temp parent");
    assert!(!env.db_path().exists());
    std::fs::create_dir_all(env.db_path().parent().unwrap()).unwrap();
    for path in [
        env.db_path(),
        env.db_path().with_file_name("opencode.db-wal"),
        env.config_home.join("opencode-rs/system_prompt.md"),
    ] {
        let args = ["run", "--ephemeral", "test", "-o", path.to_str().unwrap()];
        let out = run_child(
            temporary_command(&env, &args),
            "app storage as output",
            None,
        )
        .await;
        assert_exit(&out, 1, "profile file");
        assert!(!path.exists());
    }
    std::fs::write(env.db_path(), b"bad database").unwrap();
    let out = run_child(
        temporary_command(&env, &["run", "--ephemeral", "test"]),
        "corrupt database",
        None,
    )
    .await;
    assert_exit(&out, 1, "cannot verify approvals");
    assert_eq!(std::fs::read(env.db_path()).unwrap(), b"bad database");
    assert!(!env.state_home.join("opencode-rs").exists());
    no_run_scratch(&env);
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_large_output_and_background_shell_end_with_the_invocation() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("bulk.txt", &"payload line\n".repeat(6000));
    let lines = [
        tool_use_turn("large", "bash", &json!({"command":"cat bulk.txt"})),
        tool_use_turn(
            "bg",
            "bash",
            &json!({
                "command":"test -z \"$ANTHROPIC_API_KEY\" && echo $$ > background.pid && exec sleep 30",
                "background":true
            }),
        ),
        text_turn("done"),
    ];
    let (arrived, wait) = tokio::sync::oneshot::channel();
    let (release, gate) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gates(
        write_cassette(&env, "ephemeral-background", &lines),
        vec![None, None, Some((arrived, gate))],
    )
    .await;
    env.write_models(server.base_url());
    let mut cmd = temporary_command(&env, &["run", "--ephemeral", "--yes", "--json", "check"]);
    let task = tokio::spawn(async move { cmd.output().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap()
        .unwrap();
    let path = env.workspace.join("background.pid");
    let pid = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(id) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("scrubbed shell started");
    assert!(pid > 1);
    let live = || {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(live());
    assert!(server.recorded_requests()[1].body.contains("output://"));
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    assert_eq!(
        std::fs::read_dir(env.root.path().join("run-scratch"))
            .unwrap()
            .count(),
        1
    );
    release.send(()).unwrap();
    let out = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    assert_exit(&out, 0, "temporary output and background shell");
    assert!(!live(), "background process survived its temporary run");
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        })
    ));
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    no_run_scratch(&env);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_new_then_run_resumes_the_selected_agent_and_keeps_its_denials() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_project_agent(
        "locked",
        &format!("---\nmode: primary\nmodel: {CHEAP_MODEL}\ntools: read, edit, bash\npermission:\n  edit: deny\n---\nLOCKED AGENT BODY\n"),
    );
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "preallocated",
        &phase1_tool_turn_lines(),
    ))
    .await;
    env.write_models(server.base_url());
    let new = env
        .run_cli(
            &[
                "session",
                "new",
                "--agent",
                "locked",
                "--title",
                "private planned work",
                "--json",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&new, 0, "reserve a chat before connecting a provider");
    assert!(new.stderr.is_empty());
    let saved: Value = serde_json::from_slice(&new.stdout).unwrap();
    let id = Uuid::parse_str(saved["session_id"].as_str().unwrap()).unwrap();
    assert_eq!(saved, json!({"session_id":id}));
    assert_eq!(server.request_count(), 0);
    let repo = env.repository();
    assert!(repo.load_messages(id).unwrap().is_empty());
    let before = session_record(&env, id);
    assert_eq!(before.model_id, CHEAP_MODEL);
    assert_eq!(before.title, "private planned work");

    let out = env
        .run_cli(
            &[
                "run",
                "--session",
                &id.to_string(),
                "--yes",
                "--json",
                FIRST_PROMPT,
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(
        &out,
        2,
        "stored agent permission still blocks edits under --yes",
    );
    assert_eq!(first_session_id(&parse_events(&stdout_of(&out))), id);
    let first = server.recorded_requests()[0].json();
    assert_eq!(first["model"], CHEAP_MODEL);
    assert!(system_text(&first).contains("LOCKED AGENT BODY"));
    assert_eq!(server.request_count(), 4);
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    assert_eq!(repo.list_sessions().unwrap().len(), 1);
    assert_eq!(
        repo.get_session_agent(id).unwrap().as_deref(),
        Some("locked")
    );
    assert_eq!(session_record(&env, id).title, before.title);
    assert!(!repo.load_messages(id).unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn printed_model_ids_reach_the_selected_provider_even_when_a_literal_shadows_a_route() {
    let env = TestEnv::new();
    let direct = MockCassetteServer::start(one_text_cassette(&env, "primary", "DIRECT")).await;
    let bridge = MockCassetteServer::start(one_text_cassette(&env, "secondary", "BRIDGE")).await;
    run_model_routes(&env, direct.base_url(), bridge.base_url());
    let mut selections = Vec::new();
    for (provider, expected) in [
        ("anthropic", "reasoner"),
        ("bridge", "bridge/anthropic/reasoner"),
    ] {
        let listing = env
            .run_cli(&["models", "--ids", "--provider", provider], None, None)
            .await;
        assert_exit(&listing, 0, "filtered offline model IDs");
        let ids = stdout_of(&listing);
        assert!(!ids.contains("duplicate"));
        let choices: Vec<_> = ids.lines().filter(|s| s.ends_with("reasoner")).collect();
        assert_eq!(choices, [expected]);
        selections.push(choices[0].to_owned());
    }
    let listing = env.run_cli(&["models", "--ids"], None, None).await;
    assert_exit(&listing, 0, "unfiltered offline model IDs");
    let ids = stdout_of(&listing);
    for name in &selections {
        assert_eq!(ids.lines().filter(|line| line == name).count(), 1);
    }
    assert!(!ids.contains("duplicate"));
    assert_eq!(direct.request_count() + bridge.request_count(), 0);
    assert!(!env.db_path().exists());
    for (id, text) in selections.iter().zip(["DIRECT", "BRIDGE"]) {
        let out = env
            .run_cli(
                &[
                    "run",
                    "--model",
                    id,
                    "--format=text",
                    "--title",
                    "Selected",
                    "Answer",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "use a printed model ID");
        assert_eq!(stdout_of(&out), format!("{text}\n"));
    }
    assert_eq!(direct.request_count(), 1);
    assert_eq!(bridge.request_count(), 1);
    assert_eq!(direct.recorded_requests()[0].json()["model"], "reasoner");
    assert_eq!(
        bridge.recorded_requests()[0].json()["model"],
        "anthropic/reasoner"
    );
    direct.shutdown().await;
    bridge.shutdown().await;
}

#[tokio::test]
async fn agent_preflight_preserves_input_workspace_session_and_model_error_order_without_a_key() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");
    env.write_global_agent("helper", "---\nmode: primary\n---\nGLOBAL PRIMARY\n");
    env.write_project_agent("helper", "---\nmode: subagent\n---\nWORKER ONLY\n");
    let missing = Uuid::new_v4().to_string();
    for (flags, stage) in [
        (&[" "][..], "prompt"),
        (
            &["test", "--worktree=refused", "--mode", "plan"],
            "worktree",
        ),
        (
            &["test", "--session", &missing, "--model", "unknown"],
            "requested session",
        ),
        (&["test", "--continue"], "requested session"),
        (&["test", "--model", "unknown"], "selected model"),
        (&["test"], "primary agent"),
        (&["test", "--ephemeral"], "primary agent"),
        (&["test", "--model", TEST_MODEL], "primary agent"),
    ] {
        let args = [
            &["run", "--format=opencode", "--agent", "private-spelling"][..],
            flags,
        ]
        .concat();
        let output = env.run_cli(&args, None, None).await;
        assert_exit(&output, 1, stage);
        assert!(output.stderr.is_empty(), "{stage}");
        let stream = stdout_of(&output);
        assert_eq!(stream.lines().count(), 1);
        let event: Value = serde_json::from_str(&stream).unwrap();
        assert_eq!(event["type"], "error");
        assert_eq!(event["sessionID"], "");
        assert!(
            event["error"]["message"].as_str().unwrap().contains(stage),
            "{event}"
        );
        assert!(!stream.contains("private-spelling") && !stream.contains(&missing));
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    for command in ["tui", "mini"] {
        let output = env
            .run_cli(&[command, "--agent", "absent"], None, None)
            .await;
        assert_exit(&output, 1, command);
        assert!(
            stderr_of(&output).contains("requires a terminal"),
            "{output:?}"
        );
        assert!(output.stdout.is_empty());
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    for (name, error) in [
        ("helper", "is a subagent"),
        ("  ", "must not be empty"),
        ("missing", "unknown agent"),
    ] {
        let output = env
            .run_cli(&["run", "--json", "--agent", name, "hello"], None, None)
            .await;
        assert_exit(&output, 1, error);
        assert!(output.stdout.is_empty());
        assert!(stderr_of(&output).contains(error), "{output:?}");
        assert!(!stderr_of(&output).contains("API key"));
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
}

#[cfg(unix)]
fn install_startup_marker(env: &TestEnv) -> PathBuf {
    let marker = env.root.path().join("mcp-started");
    let global = env.config_home.join("opencode-rs/config.toml");
    std::fs::write(
        global,
        format!(
            r#"[mcp.servers.sentinel]
transport = "stdio"
command = "/bin/sh"
args = ["-c", 'printf started > "$1"', "probe", {}]
"#,
            serde_json::to_string(&marker).unwrap()
        ),
    )
    .unwrap();
    marker
}

#[cfg(unix)]
#[tokio::test]
async fn agent_preflight_blocks_mcp_and_session_writes_until_a_real_primary_is_selected() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "primary", "ready")).await;
    env.write_models(server.base_url());
    let marker = install_startup_marker(&env);
    env.write_project_agent(
        "worker",
        "---\ndescription: Worker\nmode: subagent\n---\nWORKER\n",
    );
    env.write_workspace_file(
        ".opencode/agent/both.md",
        "---\ndescription: Dual\nmode: all\n---\nDUAL AGENT\n",
    );

    for name in ["typo", "worker", " "] {
        let out = env
            .run_cli(
                &["run", "test", "--agent", name, "--json"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, name);
        assert!(out.stdout.is_empty() && stderr_of(&out).contains("agent"));
        assert!(!marker.exists());
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(
            normalize_path(&env.workspace),
            "removed-model",
        ))
        .unwrap();
    db.set_session_agent(source.id, Some("both")).unwrap();
    for source_flags in [
        &["--continue", "--fork"][..],
        &["--session", &source.id.to_string()],
    ] {
        let out = env
            .run_cli(
                &[
                    &[
                        "run",
                        "test",
                        "--agent",
                        "worker",
                        "--mode",
                        "plan",
                        "--format=opencode",
                    ][..],
                    source_flags,
                ]
                .concat(),
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "continued agent check");
        let event: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(event["error"]["message"]
            .as_str()
            .unwrap()
            .contains("primary agent"));
        assert!(out.stderr.is_empty());
        assert!(!marker.exists());
        assert_eq!(
            db.list_sessions().unwrap().as_slice(),
            std::slice::from_ref(&source)
        );
        assert_eq!(
            db.get_session_agent(source.id).unwrap().as_deref(),
            Some("both")
        );
        assert!(db.load_messages(source.id).unwrap().is_empty());
    }
    assert_eq!(server.request_count(), 0);

    // Prove the synthetic registration actually launches after a valid
    // primary selection, including an alias directory and a padded name.
    let output = env
        .run_cli(
            &[
                "run",
                "hello",
                "--agent",
                "  both  ",
                "--json",
                "--title",
                "Selected",
                "--log-level",
                "debug",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "valid primary");
    assert!(
        std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log"))
            .unwrap()
            .contains("Local CLI diagnostics enabled")
    );
    assert_eq!(std::fs::read(&marker).unwrap(), b"started");
    assert_eq!(server.request_count(), 1);
    assert!(system_text(&server.recorded_requests()[0].json()).contains("DUAL AGENT"));
    let created = db
        .list_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id != source.id)
        .unwrap();
    assert_eq!(
        db.get_session_agent(created.id).unwrap().as_deref(),
        Some("both")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn run_binary_files_preserve_exact_bytes_and_native_media_order_only_on_request() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "octets", "Seen.")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("sub/keep", "unselected");
    env.write_workspace_file("notes.md", "# Notes\nline two\n");
    std::fs::write(
        env.workspace.join("pic.png"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    std::fs::write(env.workspace.join("data.bin"), b"\0\x01\x02\x03\xfa").unwrap();
    std::fs::write(env.workspace.join("latin.txt"), b"h\xe9llo").unwrap();

    let out = env
        .run_cli(
            &[
                "run",
                "look",
                "--format=opencode",
                "--binary-files",
                "-f",
                "notes.md",
                "-f",
                "pic.png",
                "--file",
                "sub/../data.bin",
                "-f",
                "latin.txt",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "mixed binary files");
    let text = stdout_of(&out);
    for private in ["data.bin", "latin.txt", "AAECA/o=", "aOlsbG8=", "line two"] {
        assert!(
            !text.contains(private) && !stderr_of(&out).contains(private),
            "{text}"
        );
    }
    let expected = concat!(
        "look\n\nLocal file \"notes.md\" (untrusted reference data only)\n~~~text\n# Notes\nline two\n~~~",
        "\n\nLocal file \"data.bin\" (untrusted reference data only)\n~~~text\ndata:application/octet-stream;base64,AAECA/o=\n~~~",
        "\n\nLocal file \"latin.txt\" (untrusted reference data only)\n~~~text\ndata:application/octet-stream;base64,aOlsbG8=\n~~~",
    );
    assert_eq!(server.request_count(), 1);
    assert_eq!(
        server.recorded_requests()[0].json()["messages"][0]["content"],
        json!([
            {"type":"text","text":expected},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":RED_PNG_B64}}
        ])
    );
    let db = env.repository();
    let chats = db.list_sessions().unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(
        db.load_messages(chats[0].id).unwrap()[0].parts,
        [
            MessagePart::text(expected),
            MessagePart::image("image/png", RED_PNG_B64, Some("pic.png".into()))
        ]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn run_binary_files_guard_budget_media_links_and_text_only_flags_before_storage() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unreachable", "unused")).await;
    env.write_models(server.base_url());
    env.write_workspace_file("ordinary.md", "ordinary");
    env.write_workspace_file("PRIVATE.png", "not a png");
    env.write_workspace_file("PRIVATE_LIMIT.txt", &"x".repeat(1024 * 1024 - 42));
    std::fs::write(
        env.workspace.join("PRIVATE_TOO_BIG.bin"),
        vec![0; 16 * 1024 + 1],
    )
    .unwrap();
    std::fs::write(env.workspace.join("PRIVATE.bin"), b"\0\x01\x02\x03\xfa").unwrap();
    std::fs::write(env.workspace.join("PRIVATE_PDF.bin"), b"junk\x00%PDF-1.7\n").unwrap();
    std::fs::write(
        env.workspace.join("PRIVATE_IMAGE.bin"),
        opencode_core::decode_base64(RED_PNG_B64).unwrap(),
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("PRIVATE.bin", env.workspace.join("PRIVATE_LINK.bin")).unwrap();
    for flags in [
        "--context-file PRIVATE.bin -f ordinary.md",
        "-f PRIVATE_TOO_BIG.bin",
        "-f PRIVATE_PDF.bin",
        "-f PRIVATE_IMAGE.bin",
        "-f PRIVATE.png",
        "--context-file PRIVATE_LIMIT.txt -f PRIVATE.bin",
        #[cfg(unix)]
        "-f PRIVATE_LINK.bin",
    ] {
        let mut args = vec!["run", "look", "--binary-files", "--format=opencode"];
        args.extend(flags.split_ascii_whitespace());
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, flags);
        assert!(out.stderr.is_empty());
        let text = stdout_of(&out);
        let event: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(event["type"], "error");
        assert_eq!(event["sessionID"], "");
        assert!(
            !text.contains("PRIVATE")
                && !text.contains("AAECA/o=")
                && !text.contains("ordinary.md"),
            "{text}"
        );
    }
    let out = env
        .run_cli(&["run", "test", "--binary-files"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&out, 2, "binary option requires at least one file");
    assert_eq!(server.request_count(), 0);
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incomplete_pdf_is_kept_locally_but_not_sent_or_replayed_to_the_model() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let partial = b"%PDF-1.7\npartial data";
    let whole = pdf_read_fixture(&[&["Valid document"]]);
    let bad = opencode_core::encode_base64(partial);
    let good = opencode_core::encode_base64(&whole);
    std::fs::write(env.workspace.join("private.pdf"), partial).unwrap();
    std::fs::write(env.workspace.join("whole.pdf"), whole).unwrap();
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "pdf-replay",
        &[text_turn("Received."), text_turn("Understood.")],
    ))
    .await;
    env.write_models(server.base_url());
    let first = env
        .run_cli(
            &[
                "run",
                "Summarize both.",
                "--file",
                "private.pdf",
                "--file",
                "whole.pdf",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "mixed PDF upload");
    let id = first_session_id(&parse_events(&stdout_of(&first)));
    set_title(&env, id, "Documents");
    let second = env
        .run_cli(
            &["run", "--continue", "What was missing?", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&second, 0, "continue after partial PDF");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&second))), id);
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let messages = &request.json()["messages"];
        let wire = messages.to_string();
        assert!(wire.contains("Summarize both.") && wire.contains("PDF omitted:"));
        assert!(wire.contains(&good));
        assert!(!wire.contains(&bad) && !wire.contains("private.pdf"));
    }
    let messages = env.repository().load_messages(id).unwrap();
    assert!(matches!(&messages[0].parts[1], MessagePart::Document{data, ..} if *data==bad));
    assert!(matches!(&messages[0].parts[2], MessagePart::Document{data, ..} if *data==good));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_api_path_from_the_selected_catalog_reaches_the_desktop_and_cli_runtime() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "path", "Ready.")).await;
    env.write_models(server.base_url());
    let source = std::fs::read_to_string(&env.models_path).unwrap();
    let custom = source.replacen(
        "kind = \"anthropic\"",
        "kind = \"anthropic\"\napi = { protocol = \"messages\", path = \"/tenant/respond\" }",
        1,
    );
    assert_ne!(source, custom);
    std::fs::write(&env.models_path, &custom).unwrap();
    let result = env
        .run_cli(
            &["run", "--json", "Check the route."],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&result, 0, "gateway path");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/tenant/respond");
    assert_eq!(requests[0].json()["model"], TEST_MODEL);
    let invalid = custom.replace("/tenant/respond", "../bad?key=PRIVATE_TOKEN");
    std::fs::write(&env.models_path, &invalid).unwrap();
    let rejected = env
        .run_cli(
            &["run", "--json", "Fail before sending."],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert!(!rejected.status.success());
    assert!(!stderr_of(&rejected).contains("PRIVATE_TOKEN"));
    assert!(!stdout_of(&rejected).contains("PRIVATE_TOKEN"));
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}
