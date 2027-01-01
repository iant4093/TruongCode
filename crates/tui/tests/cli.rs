//! CLI integration tests for T2.E1.
//!
//! Everything here is deterministic and offline:
//!
//! * Clap parsing and exit-code mapping are pure tests;
//! * `run --yes --json` drives the real `opencode-rs` binary against the shared
//!   `MockCassetteServer` replaying `tests/cassettes/e2e/phase1_headless_gate.jsonl`
//!   over loopback, with a custom `models.toml` (via `OPENCODE_RS_MODELS`) and
//!   all XDG roots redirected to private temp directories;
//! * permission-denial, auth, models, sessions and undo tests use temp roots
//!   only, never the real home directory, network or API keys.

mod support;

use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as TokioCommand;
use uuid::Uuid;

use opencode_core::agent::{CustomSubagentTools, TurnOutcome};
use opencode_core::background_shells::BACKGROUND_SHELLS_PROMPT;
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::normalize_path;
use opencode_core::permission::engine::PermissionMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionRequest,
};
use opencode_core::snapshot::SnapshotManager;
use opencode_integrations::config::{
    load_auth_file, ConfigPaths, ConfigScope, CustomAgentMode, CustomAgentToolPolicy,
    BUNDLED_SYSTEM_PROMPT,
};
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use opencode_storage::snapshots::GitSnapshotManager;
use opencode_tui::cli::{
    AuthArgs, AuthCommand, AuthListArgs, Cli, CliMode, Command as CliCommand, McpArgs, McpAuthArgs,
    McpCommand, McpListArgs, McpLogoutArgs, ModelsArgs, OnDenial, RunArgs, RunFormat, SessionsArgs,
    UndoArgs,
};
use opencode_tui::model_prompt::{optimize_system_prompt, META_ADDENDUM, MUSE_EMBER_ADDENDUM};
use opencode_tui::runtime::{
    canonicalize_workspace, compose_system_prompt, exit_code_for, PermissionTracker, Runtime,
    RuntimeOptions,
};

use support::{MockCassetteServer, RecordedRequest};

// ---------------------------------------------------------------------------
// Fixture constants (mirroring tests/cassettes/e2e/phase1_headless_gate.jsonl)
// ---------------------------------------------------------------------------

const TEST_MODEL: &str = "test-model";
const CHEAP_MODEL: &str = "test-cheap";
const TEST_API_KEY: &str = "cli-integration-test-key";
const STORED_API_KEY: &str = "sk-stored-auth-secret";

const FIRST_PROMPT: &str =
    "Read greeting.txt, update its greeting line, run the bash check, then confirm.";
const ORIGINAL_GREETING: &str = "hello e2e\nsecond line\n";
const EDITED_GREETING: &str = "hello edited e2e\nsecond line\n";
const FINAL_TEXT: &str =
    "All done: greeting.txt was read, edited, and the bash check printed e2e-bash-ok.";
const AGENTS_INSTRUCTIONS: &str =
    "CLI end-to-end instruction marker: always confirm before editing.";

const BUILTIN_TOOL_NAMES: [&str; 15] = [
    "read",
    "cd",
    "write",
    "edit",
    "apply_patch",
    "glob",
    "grep",
    "list",
    "bash",
    "bash_output",
    "bash_wait",
    "bash_kill",
    "webfetch",
    "websearch",
    "todowrite",
];

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve the opencode-rs repository root")
}

fn phase1_cassette() -> std::path::PathBuf {
    repo_root().join("tests/cassettes/e2e/phase1_headless_gate.jsonl")
}

/// Write a temp cassette holding only the first four turns of the Phase 1 gate
/// cassette (`read -> edit -> bash -> final answer`), so a one-turn CLI run
/// consumes exactly those lines and a detached title request can never eat a
/// later compaction/follow-up line.
fn one_turn_cassette(env: &TestEnv) -> std::path::PathBuf {
    let source = std::fs::read_to_string(phase1_cassette()).expect("read phase1 cassette");
    let lines: Vec<&str> = source
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(4)
        .collect();
    assert_eq!(
        lines.len(),
        4,
        "phase1 cassette must have four first-turn lines"
    );
    let path = env.root.path().join("one_turn_cassette.jsonl");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write one-turn cassette");
    path
}

// ---------------------------------------------------------------------------
// Temp roots + child-process helpers
// ---------------------------------------------------------------------------

/// Private workspace/config/data/state roots for one CLI invocation family.
struct TestEnv {
    root: TempDir,
    workspace: std::path::PathBuf,
    config_home: std::path::PathBuf,
    data_home: std::path::PathBuf,
    state_home: std::path::PathBuf,
    home: std::path::PathBuf,
    models_path: std::path::PathBuf,
    config_path: std::path::PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace dir");
        let workspace = canonicalize_workspace(&workspace).expect("canonicalize workspace");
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
            config_home,
            data_home,
            state_home,
            home,
            models_path,
            config_path,
        }
    }

    /// Write the custom model catalog pointing both providers at `base_url`.
    fn write_models(&self, base_url: &str) {
        let base = base_url.trim_end_matches('/');
        let catalog = format!(
            "# Custom model catalog for CLI tests.\n\n\
             [[providers]]\n\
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

    /// Extend the custom catalog written by [`TestEnv::write_models`] with one
    /// extra model id on the Anthropic provider (used to exercise model-aware
    /// system prompt optimization over the mock SSE server).
    fn write_models_with_extra_anthropic_model(&self, base_url: &str, model_id: &str) {
        self.write_models(base_url);
        let mut catalog =
            std::fs::read_to_string(&self.models_path).expect("read custom models.toml");
        if !catalog.ends_with('\n') {
            catalog.push('\n');
        }
        catalog.push_str(&format!(
            "\n[[models]]\n\
             id = \"{model_id}\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 2.0\n"
        ));
        std::fs::write(&self.models_path, catalog)
            .expect("write custom models.toml with extra model");
    }

    /// Extend the custom catalog with a dedicated `generalprov` provider
    /// (model `general-model`, its own key env) for T47 General subagent tests.
    fn write_models_with_general_provider(&self, base_url: &str, general_url: &str) {
        self.write_models(base_url);
        let general = general_url.trim_end_matches('/');
        let mut catalog = std::fs::read_to_string(&self.models_path).expect("read models.toml");
        if !catalog.ends_with('\n') {
            catalog.push('\n');
        }
        catalog.push_str(&format!(
            "\n[[providers]]\n\
             id = \"generalprov\"\n\
             kind = \"anthropic\"\n\
             base_url = \"{general}\"\n\
             api_key_env = \"TRUONGCODE_TUI_TEST_GENERAL_API_KEY\"\n\n\
             [[models]]\n\
             id = \"general-model\"\n\
             provider = \"generalprov\"\n\
             context_window = 100000\n\
             max_output = 8192\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 0.2\n\
             output_cost_per_mtok = 0.8\n"
        ));
        std::fs::write(&self.models_path, catalog)
            .expect("write models.toml with general provider");
    }

    /// Write the project `opencode.toml` (test models) and the global
    /// `config.toml` carrying the test permissions.
    ///
    /// Project `[permissions]` rules are narrowing-only since the security
    /// fix, so permission grants for the CLI tests belong to the trusted global
    /// layer; `edit_effect` (`ask`, `deny`, ...) is written there as well.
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

    /// Trusted global config path used by [`Self::write_project_config`].
    fn global_config_path(&self) -> std::path::PathBuf {
        self.config_home.join("opencode-rs").join("config.toml")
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

    fn auth_path(&self) -> std::path::PathBuf {
        self.data_home.join("opencode-rs").join("auth.toml")
    }

    fn db_path(&self) -> std::path::PathBuf {
        self.data_home.join("opencode-rs").join("opencode.db")
    }

    /// Build the `opencode-rs` child command with every state directory
    /// redirected to this environment (no API key is injected by default).
    fn command(&self, args: &[&str]) -> TokioCommand {
        let mut command = TokioCommand::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(args)
            .current_dir(&self.workspace)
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
        let mut command = self.command(args);
        if let Some(key) = api_key {
            command.env("ANTHROPIC_API_KEY", key);
        }
        run_child(command, &args.join(" "), stdin_data).await
    }
}

/// Spawn a configured child, optionally feed its stdin, and wait (bounded).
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

fn short_id(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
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

fn tool_arguments(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .expect("tool definition name")
                .to_owned()
        })
        .collect()
}

/// Built-ins in registration order followed by the primary runner tools.
fn expected_tool_names() -> Vec<String> {
    BUILTIN_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .chain(["models", "subagent"].map(str::to_owned))
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Clap parsing
// ---------------------------------------------------------------------------

#[test]
fn ephemeral_accepts_both_names_and_rejects_persistent_launches() {
    for spelling in ["--ephemeral", "--no-session-persistence"] {
        let run =
            Cli::try_parse_from(["opencode-rs", "run", spelling, "--stdin", "-o", "file"]).unwrap();
        let Some(CliCommand::Run(args)) = run.command else {
            panic!("expected run");
        };
        assert!(args.ephemeral);
        for conflict in [
            &["--continue"][..],
            &["--session", "11111111-2222-3333-4444-555555555555"],
            &["--continue", "--fork"],
            &["--archived"],
            &["--title", "title"],
            &["--worktree=x"],
        ] {
            let mut args = vec!["opencode-rs", "run", spelling, "--stdin"];
            args.extend_from_slice(conflict);
            assert_eq!(
                Cli::try_parse_from(args).unwrap_err().kind(),
                ErrorKind::ArgumentConflict
            );
        }
    }
    let help = Cli::try_parse_from(["opencode-rs", "run", "--help"])
        .unwrap_err()
        .to_string();
    for word in [
        "--ephemeral",
        "--no-session-persistence",
        "undo",
        "Workspace edits",
        "charges",
        "Temporary files",
    ] {
        assert!(help.contains(word), "missing {word} in {help}");
    }
}

#[test]
fn clap_parses_every_subcommand_and_run_flags() {
    let bare = Cli::try_parse_from(["opencode-rs"]).expect("bare invocation parses");
    assert_eq!(bare.command, None, "no subcommand must default to the TUI");
    let session_id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").expect("uuid");

    let tui = Cli::try_parse_from(["opencode-rs", "tui"]).expect("tui parses");
    assert_eq!(tui.command, Some(CliCommand::Tui(Default::default())));

    let run = Cli::try_parse_from([
        "opencode-rs",
        "run",
        "hello",
        "--model",
        "gpt-4.1",
        "--mode",
        "plan",
        "--yes",
        "--json",
    ])
    .expect("run with all flags parses");
    assert_eq!(
        run.command,
        Some(CliCommand::Run(RunArgs {
            ephemeral: false,
            prompt: vec!["hello".to_owned()],
            files: Vec::new(),
            worktree: None,
            stdin: false,
            context_files: Vec::new(),
            excerpts: Vec::new(),
            binary_files: false,
            references: Vec::new(),
            continue_session: false,
            fork: false,
            archived: false,
            title: None,
            session: None,
            model: Some("gpt-4.1".to_owned()),
            mode: Some(CliMode::Plan),
            agent: None,
            max_steps: None,
            timeout: None,
            wait_for_jobs: None,
            yes: true,
            on_denial: OnDenial::Fail,
            format: None,
            retry_interrupted: false,
            thinking: false,
            context_usage: false,
            fast: false,
            json: true,
            output_last_message: None,
            output_schema: None,
        }))
    );

    let default_run = Cli::try_parse_from(["opencode-rs", "run", "--json", "hello"])
        .expect("run with flags before the prompt parses");
    assert_eq!(
        default_run.command,
        Some(CliCommand::Run(RunArgs {
            ephemeral: false,
            prompt: vec!["hello".to_owned()],
            files: Vec::new(),
            worktree: None,
            stdin: false,
            context_files: Vec::new(),
            excerpts: Vec::new(),
            binary_files: false,
            references:Vec::new(),
            continue_session: false,
            fork: false,
            archived: false,
            title: None,
            session: None,
            model: None,
            mode: None,
            agent: None,
            max_steps: None,
            timeout: None,
            wait_for_jobs: None,
            yes: false,
            on_denial: OnDenial::Fail,
            format: None,
            retry_interrupted: false,
            thinking: false,
            context_usage: false,
            fast: false,
            json: true,
            output_last_message: None,
            output_schema:None,
        })),
        "run defaults: no mode override (new sessions use Build), no model/agent override, no --yes, no --json"
    );

    let continue_run = Cli::try_parse_from([
        "opencode-rs",
        "run",
        "follow up",
        "--continue",
        "--agent",
        "coach",
        "--json",
    ])
    .expect("run --continue --agent parses");
    assert_eq!(
        continue_run.command,
        Some(CliCommand::Run(RunArgs {
            ephemeral: false,
            prompt: vec!["follow up".to_owned()],
            files: Vec::new(),
            worktree: None,
            stdin: false,
            context_files: Vec::new(),
            excerpts: Vec::new(),
            binary_files: false,
            references: Vec::new(),
            continue_session: true,
            fork: false,
            archived: false,
            title: None,
            session: None,
            model: None,
            mode: None,
            agent: Some("coach".to_owned()),
            max_steps: None,
            timeout: None,
            wait_for_jobs: None,
            yes: false,
            on_denial: OnDenial::Fail,
            format: None,
            retry_interrupted: false,
            thinking: false,
            context_usage: false,
            fast: false,
            json: true,
            output_last_message: None,
            output_schema: None,
        }))
    );
    let short_continue =
        Cli::try_parse_from(["opencode-rs", "run", "-c", "follow up"]).expect("run -c parses");
    assert_eq!(
        short_continue.command,
        Some(CliCommand::Run(RunArgs {
            ephemeral: false,
            prompt: vec!["follow up".to_owned()],
            files: Vec::new(),
            worktree: None,
            stdin: false,
            context_files: Vec::new(),
            excerpts: Vec::new(),
            binary_files: false,
            references: Vec::new(),
            continue_session: true,
            fork: false,
            archived: false,
            title: None,
            session: None,
            model: None,
            mode: None,
            agent: None,
            max_steps: None,
            timeout: None,
            wait_for_jobs: None,
            yes: false,
            on_denial: OnDenial::Fail,
            format: None,
            retry_interrupted: false,
            thinking: false,
            context_usage: false,
            fast: false,
            json: false,
            output_last_message: None,
            output_schema: None,
        }))
    );
    let session_continue = Cli::try_parse_from([
        "opencode-rs",
        "run",
        "follow up",
        "--session",
        "11111111-2222-3333-4444-555555555555",
        "--mode",
        "build",
        "--model",
        "test-model",
    ])
    .expect("run --session parses");
    assert_eq!(
        session_continue.command,
        Some(CliCommand::Run(RunArgs {
            ephemeral: false,
            prompt: vec!["follow up".to_owned()],
            files: Vec::new(),
            worktree: None,
            stdin: false,
            context_files: Vec::new(),
            excerpts: Vec::new(),
            binary_files: false,
            references: Vec::new(),
            continue_session: false,
            fork: false,
            archived: false,
            title: None,
            session: Some(opencode_tui::cli::LaunchSession::Id(session_id)),
            model: Some("test-model".to_owned()),
            mode: Some(CliMode::Build),
            agent: None,
            max_steps: None,
            timeout: None,
            wait_for_jobs: None,
            yes: false,
            on_denial: OnDenial::Fail,
            format: None,
            retry_interrupted: false,
            thinking: false,
            context_usage: false,
            fast: false,
            json: false,
            output_last_message: None,
            output_schema: None,
        }))
    );

    let sessions = Cli::try_parse_from(["opencode-rs", "sessions"]).expect("sessions parses");
    assert_eq!(
        sessions.command,
        Some(CliCommand::Sessions(SessionsArgs {
            ids: false,
            no_pager: false,
            since: None,
            until: None,
            sort: None,
            archived: false,
            full: false,
            json: false,
            search: None,
            search_offset: None,
            match_offset: None,
            limit: None,
        }))
    );
    let sessions_json =
        Cli::try_parse_from(["opencode-rs", "sessions", "--json"]).expect("sessions --json parses");
    assert_eq!(
        sessions_json.command,
        Some(CliCommand::Sessions(SessionsArgs {
            ids: false,
            no_pager: false,
            since: None,
            until: None,
            sort: None,
            archived: false,
            full: false,
            json: true,
            search: None,
            search_offset: None,
            match_offset: None,
            limit: None,
        }))
    );

    let undo = Cli::try_parse_from(["opencode-rs", "undo"]).expect("undo parses");
    assert_eq!(
        undo.command,
        Some(CliCommand::Undo(UndoArgs {
            session: None,
            json: false,
        }))
    );
    let undo_session = Cli::try_parse_from([
        "opencode-rs",
        "undo",
        "--session",
        "11111111-2222-3333-4444-555555555555",
    ])
    .expect("undo --session parses");
    assert_eq!(
        undo_session.command,
        Some(CliCommand::Undo(UndoArgs {
            session: Some(session_id),
            json: false,
        }))
    );

    let models = Cli::try_parse_from(["opencode-rs", "models"]).expect("models parses");
    assert_eq!(
        models.command,
        Some(CliCommand::Models(ModelsArgs {
            json: false,
            ids: false,
            discover: None,
            available: false,
            add: None,
            yes: false,
            anonymous: false,
            provider: None
        }))
    );

    let auth =
        Cli::try_parse_from(["opencode-rs", "auth", "set", "anthropic"]).expect("auth set parses");
    assert_eq!(
        auth.command,
        Some(CliCommand::Auth(AuthArgs {
            command: AuthCommand::Set {
                provider: "anthropic".to_owned()
            }
        }))
    );
    let auth_list =
        Cli::try_parse_from(["opencode-rs", "auth", "list", "--json"]).expect("auth list parses");
    assert_eq!(
        auth_list.command,
        Some(CliCommand::Auth(AuthArgs {
            command: AuthCommand::List(AuthListArgs {
                connected: false,
                json: true,
                format: None
            })
        }))
    );
    let auth_remove = Cli::try_parse_from(["opencode-rs", "auth", "remove", "anthropic"])
        .expect("auth remove parses");
    assert_eq!(
        auth_remove.command,
        Some(CliCommand::Auth(AuthArgs {
            command: AuthCommand::Remove {
                provider: "anthropic".to_owned()
            }
        }))
    );
    let mcp_list =
        Cli::try_parse_from(["opencode-rs", "mcp", "list", "--json"]).expect("mcp list parses");
    assert_eq!(
        mcp_list.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::List(McpListArgs {
                json: true,
                short: false,
                progress: false
            })
        }))
    );
    for flags in [
        ["--short", "--json"],
        ["--json", "--short"],
        ["--progress", "--json"],
        ["--json", "--progress"],
    ] {
        let err =
            Cli::try_parse_from(["opencode-rs", "mcp", "list", flags[0], flags[1]]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
    for scope in ["auth", "commands", "agents", "secrets"] {
        assert!(Cli::try_parse_from(["opencode-rs", scope, "list", "--short"]).is_err());
    }
    let mcp_auth = Cli::try_parse_from([
        "opencode-rs",
        "mcp",
        "auth",
        "protected",
        "--no-browser",
        "--timeout",
        "12",
    ])
    .expect("mcp auth parses");
    assert_eq!(
        mcp_auth.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Auth(McpAuthArgs {
                server: Some("protected".to_owned()),
                no_browser: true,
                paste_redirect: false,
                timeout: 12,
            })
        }))
    );
    let manual = Cli::try_parse_from([
        "opencode-rs",
        "mcp",
        "auth",
        "protected",
        "--paste-redirect",
    ])
    .unwrap();
    assert_eq!(
        manual.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Auth(McpAuthArgs {
                server: Some("protected".into()),
                no_browser: false,
                paste_redirect: true,
                timeout: 300
            }),
        }))
    );
    assert!(Cli::try_parse_from([
        "opencode-rs",
        "mcp",
        "auth",
        "protected",
        "--paste-redirect=wrong"
    ])
    .is_err());
    let mcp_auth_defaults = Cli::try_parse_from(["opencode-rs", "mcp", "auth", "protected"])
        .expect("mcp auth defaults parse");
    assert_eq!(
        mcp_auth_defaults.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Auth(McpAuthArgs {
                server: Some("protected".to_owned()),
                no_browser: false,
                paste_redirect: false,
                timeout: 300,
            })
        }))
    );
    let mcp_picker = Cli::try_parse_from(["opencode-rs", "mcp", "auth"])
        .expect("a terminal can choose a server at runtime");
    assert_eq!(
        mcp_picker.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Auth(McpAuthArgs {
                server: None,
                no_browser: false,
                paste_redirect: false,
                timeout: 300,
            })
        }))
    );
    let mcp_logout = Cli::try_parse_from(["opencode-rs", "mcp", "logout", "protected"])
        .expect("mcp logout parses");
    assert_eq!(
        mcp_logout.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Logout(McpLogoutArgs {
                server: "protected".to_owned(),
                require_revocation: false,
            })
        }))
    );

    let mut command = Cli::command();
    assert_eq!(command.get_name(), "opencode-rs");
    assert_eq!(command.get_version(), Some(env!("CARGO_PKG_VERSION")));
    let help = command.render_help().to_string();
    command.debug_assert();
    for subcommand in [
        "tui",
        "run",
        "sessions",
        "undo",
        "redo",
        "export",
        "import",
        "review",
        "mcp",
        "agents",
        "commands",
        "doctor",
        "models",
        "auth",
        "references",
    ] {
        assert!(
            help.contains(subcommand),
            "help output must document `{subcommand}`:\n{help}"
        );
    }
    let mut run_help = Cli::command();
    let run_subcommand = run_help
        .find_subcommand_mut("run")
        .expect("run subcommand exists");
    let run_help = run_subcommand.render_long_help().to_string();
    assert!(run_help.contains("--context-file <PATH>"));
    assert!(run_help.contains("--reference <NAME[/PATH]>"));
    assert!(run_help.contains("1 MiB of text across all context files"));
    for needle in [
        "--continue",
        "--session",
        "--agent",
        "--model",
        "--mode",
        "--format",
        "--thinking",
        "--fast",
    ] {
        assert!(
            run_help.contains(needle),
            "run help must document `{needle}`:\n{run_help}"
        );
    }
    let mut mcp_help = Cli::command();
    let mcp_subcommand = mcp_help
        .find_subcommand_mut("mcp")
        .expect("mcp subcommand exists");
    let mcp_help = mcp_subcommand.render_long_help().to_string();
    for needle in ["auth", "logout", "list"] {
        assert!(
            mcp_help.contains(needle),
            "mcp help must document `{needle}`:\n{mcp_help}"
        );
    }
    let mut auth_help = Cli::command();
    let auth_subcommand = auth_help
        .find_subcommand_mut("auth")
        .expect("auth subcommand exists");
    let auth_help = auth_subcommand.render_long_help().to_string();
    for needle in ["set", "list", "remove"] {
        assert!(
            auth_help.contains(needle),
            "auth help must document `{needle}`:\n{auth_help}"
        );
    }

    assert_eq!(CliMode::Build.as_agent_mode(), AgentMode::Build);
    assert_eq!(CliMode::Plan.as_agent_mode(), AgentMode::Plan);
}

#[test]
fn clap_rejects_invalid_args_and_reports_help_or_version() {
    let invalid: Vec<Vec<&str>> = vec![
        vec!["opencode-rs", "bogus"],
        vec!["opencode-rs", "run"],
        vec!["opencode-rs", "run", "hello", "--mode", "explore"],
        vec!["opencode-rs", "run", "hello", "--mode", "bogus"],
        vec!["opencode-rs", "run", "hello", "--unknown-flag"],
        vec![
            "opencode-rs",
            "run",
            "hello",
            "--continue",
            "--session",
            "11111111-2222-3333-4444-555555555555",
        ],
        vec![
            "opencode-rs",
            "run",
            "hello",
            "-c",
            "--session",
            "not-a-uuid",
        ],
        vec!["opencode-rs", "run", "hello", "--session", "not-a-uuid"],
        vec!["opencode-rs", "run", "hello", "--agent"],
        vec!["opencode-rs", "undo", "--session", "not-a-uuid"],
        vec!["opencode-rs", "auth"],
        vec!["opencode-rs", "auth", "set"],
        vec!["opencode-rs", "auth", "delete", "anthropic"],
        vec!["opencode-rs", "auth", "remove"],
        vec!["opencode-rs", "mcp", "auth", "one", "two"],
        vec!["opencode-rs", "mcp", "auth", "srv", "--timeout", "soon"],
        vec!["opencode-rs", "mcp", "logout"],
    ];
    for args in invalid {
        let error = Cli::try_parse_from(args.iter().copied())
            .expect_err("invalid args must be a parse error");
        assert_eq!(
            error.exit_code(),
            2,
            "expected a clap parse error for {args:?}: {error}"
        );
    }

    let mode_error = Cli::try_parse_from(["opencode-rs", "run", "hello", "--mode", "explore"])
        .expect_err("--mode explore must be rejected");
    assert_eq!(
        mode_error.kind(),
        ErrorKind::InvalidValue,
        "invalid mode must be a value error, got: {mode_error}"
    );
    let missing_prompt = Cli::try_parse_from(["opencode-rs", "run"])
        .expect_err("run without a prompt must be rejected");
    assert_eq!(missing_prompt.kind(), ErrorKind::MissingRequiredArgument);
    let conflict = Cli::try_parse_from([
        "opencode-rs",
        "run",
        "hello",
        "--continue",
        "--session",
        "11111111-2222-3333-4444-555555555555",
    ])
    .expect_err("--continue and --session are mutually exclusive");
    assert_eq!(
        conflict.kind(),
        ErrorKind::ArgumentConflict,
        "--continue/--session must be an argument conflict, got: {conflict}"
    );

    let help = Cli::try_parse_from(["opencode-rs", "--help"])
        .expect_err("--help is surfaced as a clap display error");
    assert_eq!(help.kind(), ErrorKind::DisplayHelp);
    assert_eq!(help.exit_code(), 0);
    let version = Cli::try_parse_from(["opencode-rs", "--version"])
        .expect_err("--version is surfaced as a clap display error");
    assert_eq!(version.kind(), ErrorKind::DisplayVersion);
    assert!(version.to_string().contains("opencode-rs"));
}

// ---------------------------------------------------------------------------
// 2. Pure exit-code mapping + tracker
// ---------------------------------------------------------------------------

#[test]
fn exit_code_mapping_covers_turn_reasons_and_permission_denials() {
    let outcome = |reason: TurnStopReason| TurnOutcome {
        session_id: Uuid::new_v4(),
        steps: 1,
        reason,
        final_message_id: None,
        final_text: None,
    };

    assert_eq!(exit_code_for(&outcome(TurnStopReason::Completed), false), 0);
    assert_eq!(exit_code_for(&outcome(TurnStopReason::MaxSteps), false), 0);
    assert_eq!(
        exit_code_for(&outcome(TurnStopReason::Cancelled), false),
        130
    );
    assert_eq!(exit_code_for(&outcome(TurnStopReason::Error), false), 1);

    // Any recorded permission denial turns a completed / max-steps turn into 2.
    assert_eq!(exit_code_for(&outcome(TurnStopReason::Completed), true), 2);
    assert_eq!(exit_code_for(&outcome(TurnStopReason::MaxSteps), true), 2);
    // Cancellation and fatal errors keep their more specific exit codes.
    assert_eq!(
        exit_code_for(&outcome(TurnStopReason::Cancelled), true),
        130
    );
    assert_eq!(exit_code_for(&outcome(TurnStopReason::Error), true), 1);

    assert!(outcome(TurnStopReason::Cancelled).is_cancelled());
    assert!(!outcome(TurnStopReason::Completed).is_cancelled());

    let tracker = PermissionTracker::new();
    assert!(!tracker.is_denied());
    let clone = tracker.clone();
    clone.record_denial();
    assert!(
        tracker.is_denied(),
        "clones share the denial flag with the runtime"
    );
}

// ---------------------------------------------------------------------------
// 3. `run --yes --json` end-to-end against the loopback mock SSE cassette
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_yes_json_end_to_end_against_mock_cassette() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_workspace_file("AGENTS.md", &format!("{AGENTS_INSTRUCTIONS}\n"));

    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run --yes --json");

    // --- stdout is pure NDJSON AgentEvent lines -----------------------------------------
    let stdout = stdout_of(&output);
    assert!(
        stdout.ends_with('\n'),
        "--json output should end with a newline: {stdout:?}"
    );
    let events = parse_events(&stdout);
    let session_id = match &events[0] {
        AgentEvent::SessionCreated {
            session_id,
            parent_id,
            title,
            workspace_path,
            mode,
            model_id,
            ..
        } => {
            assert!(parent_id.is_none());
            assert_eq!(title, "", "a fresh session starts untitled");
            assert_eq!(workspace_path, &normalize_path(&env.workspace));
            assert_eq!(*mode, AgentMode::Build);
            assert_eq!(model_id, TEST_MODEL);
            *session_id
        }
        other => panic!("the first --json event must be SessionCreated, got {other:?}"),
    };

    let started: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallStarted { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec!["read", "edit", "bash"]);

    let completed: Vec<(&str, bool)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted { name, is_error, .. } => {
                Some((name.as_str(), *is_error))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        vec![("read", false), ("edit", false), ("bash", false)],
        "every tool call completes successfully under --yes"
    );

    let step_numbers: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished { step, model_id, .. } => {
                assert_eq!(model_id, TEST_MODEL);
                Some(*step)
            }
            _ => None,
        })
        .collect();
    assert_eq!(step_numbers, vec![1, 2, 3, 4]);

    let deltas: String = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, FINAL_TEXT);

    let finished: Vec<(u32, TurnStopReason)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(finished, vec![(4, TurnStopReason::Completed)]);
    assert!(
        matches!(events.last(), Some(AgentEvent::TurnFinished { .. })),
        "TurnFinished must be the last event of the turn: {events:?}"
    );

    // --- persisted state under the temp XDG dirs ------------------------------------------
    assert_eq!(
        env.read_workspace_file("greeting.txt"),
        EDITED_GREETING,
        "the edit tool changed the workspace file"
    );
    assert!(
        !env.workspace.join(".git").exists(),
        "the CLI must never create a .git directory in the workspace"
    );
    assert!(
        env.state_home
            .join("opencode-rs")
            .join("snapshots")
            .is_dir(),
        "the hidden snapshot directory lives under XDG_STATE_HOME"
    );

    let repository = SqliteRepository::open(env.db_path()).expect("open temp SQLite repository");
    let sessions = repository.list_sessions().expect("list persisted sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, session_id);
    assert_eq!(sessions[0].mode, AgentMode::Build);
    assert_eq!(sessions[0].model_id, TEST_MODEL);
    assert_eq!(
        sessions[0].workspace_path,
        normalize_path(&env.workspace),
        "session workspace is the canonical workspace root"
    );
    let messages = repository
        .load_messages(session_id)
        .expect("load persisted messages");
    assert_eq!(
        messages.len(),
        8,
        "user prompt, three tool-call rounds with results, final assistant reply"
    );
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[7].role, Role::Assistant);
    assert_eq!(message_text(&messages[7]), FINAL_TEXT);
    let snapshots = repository
        .list_snapshots(session_id)
        .expect("list snapshot rows");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].files, vec!["greeting.txt".to_owned()]);

    // --- wire requests: model, system prompt + AGENTS.md, all built-in tools + subagent --
    let requests = server.recorded_requests();
    assert!(
        requests.len() >= 4,
        "expected at least the four turn requests, got {}",
        requests.len()
    );
    assert!(
        server.request_count() >= requests.len(),
        "recorded request counters agree"
    );
    assert_eq!(
        server.remaining_turns(),
        0,
        "every cassette line of the turn was consumed"
    );
    for request in requests.iter().take(4) {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(request.header("x-api-key"), Some(TEST_API_KEY));
    }
    let bodies: Vec<Value> = requests.iter().take(4).map(RecordedRequest::json).collect();
    let agent_path = env.workspace.join("AGENTS.md");
    let expected_instructions = format!(
        "Instructions from: {}\n{}",
        agent_path.display(),
        AGENTS_INSTRUCTIONS
    );
    let expected_tools = expected_tool_names();
    for body in &bodies {
        assert_eq!(body["model"], TEST_MODEL);
        assert_eq!(
            body["tools"].as_array().expect("tools array").len(),
            expected_tools.len()
        );
        assert_eq!(tool_arguments(body), expected_tools);
        let system = body["system"][0]["text"]
            .as_str()
            .expect("system prompt text");
        assert!(
            system.starts_with(BUNDLED_SYSTEM_PROMPT.trim_end()),
            "system prompt must start with the bundled prompt: {system}"
        );
        assert!(
            system.ends_with(&expected_instructions),
            "AGENTS.md instructions must be appended to the system prompt: {system}"
        );
    }
    assert_eq!(
        bodies[0]["messages"][0]["content"][0]["text"], FIRST_PROMPT,
        "the first provider step carries the user prompt"
    );

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 4. Permission denials: NonInteractive Ask -> Deny and explicit Deny under --yes
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_without_yes_denies_ask_exits_2_without_mutation() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(&["run", FIRST_PROMPT, "--json"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&output, 2, "run without --yes on an edit ask");

    // stdout stays pure AgentEvent NDJSON even when denied.
    let events = parse_events(&stdout_of(&output));
    assert!(matches!(
        events.first(),
        Some(AgentEvent::SessionCreated { .. })
    ));
    let edit_completed = events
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
    assert!(edit_completed.0, "denied edit must be an error tool result");
    assert!(
        edit_completed.1.contains("permission denied"),
        "tool result should explain the denial: {}",
        edit_completed.1
    );
    let finished: Vec<(u32, TurnStopReason)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        finished,
        vec![(4, TurnStopReason::Completed)],
        "the turn itself completes; the exit code reflects the denial"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("permission denied"),
        "stderr should explain the denial: {stderr}"
    );

    // The mutation never happened and no snapshot was captured.
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    let repository = SqliteRepository::open(env.db_path()).expect("open temp SQLite repository");
    let sessions = repository.list_sessions().expect("list sessions");
    assert_eq!(sessions.len(), 1);
    let session_id = sessions[0].id;
    assert!(
        repository
            .list_snapshots(session_id)
            .expect("list snapshots")
            .is_empty(),
        "a denied edit must not capture a snapshot"
    );
    assert_eq!(
        repository
            .load_messages(session_id)
            .expect("messages")
            .len(),
        8
    );
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_yes_does_not_override_explicit_deny() {
    let env = TestEnv::new();
    env.write_project_config("deny");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 2, "explicit edit deny must win over --yes");

    let events = parse_events(&stdout_of(&output));
    let edit_error = events.iter().any(|event| {
        matches!(
            event,
            AgentEvent::ToolCallCompleted {
                name,
                is_error: true,
                output,
                ..
            } if name == "edit" && output.contains("permission denied")
        )
    });
    assert!(
        edit_error,
        "the explicit deny must surface as an edit tool error"
    );
    assert!(stderr_of(&output).contains("permission denied"));
    assert_eq!(
        env.read_workspace_file("greeting.txt"),
        ORIGINAL_GREETING,
        "an explicit deny still prevents the mutation under --yes"
    );
    let repository = SqliteRepository::open(env.db_path()).expect("open temp SQLite repository");
    let sessions = repository.list_sessions().expect("list sessions");
    assert!(repository
        .list_snapshots(sessions[0].id)
        .expect("list snapshots")
        .is_empty());
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. auth set, missing-key handling, auth.toml resolution
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_set_saves_key_with_0600_and_run_resolves_auth_toml() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);

    // 1. Missing key: clean, actionable error on stderr, exit 1, nothing on stdout.
    let missing = env
        .run_cli(&["run", "hello", "--yes", "--json"], None, None)
        .await;
    assert_exit(&missing, 1, "run without any API key");
    assert!(
        stdout_of(&missing).is_empty(),
        "missing-key failure must not emit partial events: {}",
        stdout_of(&missing)
    );
    let missing_err = stderr_of(&missing);
    assert!(
        missing_err.contains("opencode-rs auth set anthropic"),
        "stderr must point at `opencode-rs auth set anthropic`: {missing_err}"
    );
    assert!(
        missing_err.contains("ANTHROPIC_API_KEY"),
        "stderr must name the environment variable: {missing_err}"
    );
    assert!(
        !missing_err.contains("panicked"),
        "missing keys must not panic: {missing_err}"
    );

    // 2. Empty stdin is rejected cleanly and does not create auth.toml.
    let empty = env
        .run_cli(&["auth", "set", "anthropic"], None, Some("   \n"))
        .await;
    assert_exit(&empty, 1, "auth set with empty input");
    assert!(
        stderr_of(&empty).contains("empty"),
        "empty input error should be explicit: {}",
        stderr_of(&empty)
    );
    assert!(!env.auth_path().exists());

    // 3. Unknown provider is rejected before reading stdin.
    let unknown = env
        .run_cli(&["auth", "set", "does-not-exist"], None, None)
        .await;
    assert_exit(&unknown, 1, "auth set for an unknown provider");
    assert!(
        stderr_of(&unknown).contains("unknown provider `does-not-exist`"),
        "stderr: {}",
        stderr_of(&unknown)
    );
    assert!(!env.auth_path().exists());

    // 4. Valid key via stdin: trimmed, 0600 on Unix, never echoed.
    let raw_key = format!("  {STORED_API_KEY}  \n");
    let saved = env
        .run_cli(&["auth", "set", "anthropic"], None, Some(&raw_key))
        .await;
    assert_exit(&saved, 0, "auth set anthropic");
    let saved_out = stdout_of(&saved);
    let saved_err = stderr_of(&saved);
    assert!(
        saved_out.contains(env.auth_path().to_string_lossy().as_ref()),
        "success message must print the auth path: {saved_out}"
    );
    for stream in [&saved_out, &saved_err] {
        assert!(
            !stream.contains(STORED_API_KEY),
            "auth set must never echo the API key: {stream}"
        );
    }
    assert!(env.auth_path().is_file(), "auth.toml must be written");
    let auth = load_auth_file(&env.auth_path()).expect("load auth.toml");
    assert_eq!(
        auth.providers
            .get("anthropic")
            .map(|provider| provider.api_key.as_str()),
        Some(STORED_API_KEY),
        "the stored key is trimmed of surrounding whitespace"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(env.auth_path())
            .expect("auth.toml metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "auth.toml must be mode 0600 on Unix");
    }

    // 5. A later `run` without any key in the environment resolves auth.toml.
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(&["run", FIRST_PROMPT, "--yes", "--json"], None, None)
        .await;
    assert_exit(&output, 0, "run using the stored auth.toml key");
    let events = parse_events(&stdout_of(&output));
    assert!(matches!(
        events.first(),
        Some(AgentEvent::SessionCreated { .. })
    ));
    let requests = server.recorded_requests();
    assert!(requests.len() >= 4);
    assert!(
        requests
            .iter()
            .take(4)
            .all(|request| request.header("x-api-key") == Some(STORED_API_KEY)),
        "the provider must receive the key stored by `auth set`"
    );
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 6. `models`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_shows_shortest_fractional_rates_for_custom_and_bundled_models() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("input_cost_per_mtok = 1.0", "input_cost_per_mtok = 0.001")
        .replace(
            "output_cost_per_mtok = 2.0",
            "output_cost_per_mtok = 1.0e-20",
        );
    std::fs::write(&env.models_path, catalog).unwrap();
    let custom = env.run_cli(&["models"], None, None).await;
    assert_exit(&custom, 0, "custom fractional rates");
    let table = stdout_of(&custom);
    let line = table.lines().find(|row| row.contains(TEST_MODEL)).unwrap();
    assert!(
        line.split_whitespace().rev().take(2).eq(["1e-20", "0.001"]),
        "{line}"
    );

    let custom_rates = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("input_cost_per_mtok = 0.001", "input_cost_per_mtok = 0.024")
        .replace(
            "output_cost_per_mtok = 1.0e-20",
            "output_cost_per_mtok = 0.144",
        );
    std::fs::write(&env.models_path, custom_rates).unwrap();
    let custom = env.run_cli(&["models"], None, None).await;
    assert_exit(&custom, 0, "custom three-decimal prices");
    let table = stdout_of(&custom);
    let line = table.lines().find(|row| row.contains(TEST_MODEL)).unwrap();
    assert!(
        line.split_whitespace().rev().take(2).eq(["0.144", "0.024"]),
        "{line}"
    );

    let bundled_env = TestEnv::new();
    let mut command = bundled_env.command(&["models"]);
    command.env_remove("OPENCODE_RS_MODELS");
    let bundled = run_child(command, "bundled fractional rates", None).await;
    assert_exit(&bundled, 0, "bundled fractional rates");
    let table = stdout_of(&bundled);
    let line = table
        .lines()
        .find(|row| row.contains("qwen/qwen4-35b-a3b"))
        .unwrap();
    assert!(
        line.split_whitespace().rev().take(2).eq(["0.36", "0.06"]),
        "{line}"
    );
    let nano = table
        .lines()
        .find(|row| row.contains("mistral-5-nano"))
        .unwrap();
    assert!(
        nano.split_whitespace().rev().take(2).eq(["0.30", "0.105"]),
        "{nano}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_lists_catalog_and_marks_configured_default() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");

    let custom = env.run_cli(&["models"], None, None).await;
    assert_exit(&custom, 0, "models with the custom catalog");
    let out = stdout_of(&custom);
    for header in [
        "DEFAULT",
        "MODEL",
        "PROVIDER",
        "CONTEXT",
        "OUTPUT",
        "THINKING",
        "CACHING",
        "INPUT $/MTOK",
        "OUTPUT $/MTOK",
    ] {
        assert!(
            out.contains(header),
            "models output missing `{header}`:\n{out}"
        );
    }
    let model_line = out
        .lines()
        .find(|line| line.contains(TEST_MODEL))
        .expect("test-model row");
    assert!(
        model_line.trim_start().starts_with('*'),
        "configured default must be marked with *: {model_line}"
    );
    assert_eq!(
        model_line.split_whitespace().collect::<Vec<_>>(),
        vec![
            "*",
            TEST_MODEL,
            "anthropic",
            "200000",
            "16384",
            "no",
            "no",
            "1.00",
            "2.00"
        ],
        "model row shows provider, context/output, flags and input/output cost"
    );
    let cheap_line = out
        .lines()
        .find(|line| line.contains(CHEAP_MODEL))
        .expect("test-cheap row");
    assert!(
        !cheap_line.trim_start().starts_with('*'),
        "non-default model must not be marked: {cheap_line}"
    );
    assert_eq!(
        cheap_line.split_whitespace().collect::<Vec<_>>(),
        vec![
            CHEAP_MODEL,
            "anthropic",
            "100000",
            "8192",
            "no",
            "no",
            "0.50",
            "1.00"
        ]
    );
    assert!(out.contains(&format!("Default for build mode: {TEST_MODEL}")));

    // With OPENCODE_RS_MODELS unset the bundled catalog is listed and marked.
    let bundled_env = TestEnv::new();
    std::fs::write(
        bundled_env.workspace.join("opencode.toml"),
        "default_model = \"gpt-4.1\"\n",
    )
    .expect("write project config");
    let mut command = bundled_env.command(&["models"]);
    command.env_remove("OPENCODE_RS_MODELS");
    let bundled = run_child(command, "models (bundled catalog)", None).await;
    assert_exit(&bundled, 0, "models with the bundled catalog");
    let bundled_out = stdout_of(&bundled);
    assert!(!out.split_whitespace().any(|field| field == "PROMPT"));
    let bundled_header = bundled_out
        .lines()
        .find(|line| line.contains("DEFAULT"))
        .expect("bundled model headers");
    assert_eq!(
        bundled_header.split_whitespace().collect::<Vec<_>>(),
        [
            "DEFAULT", "MODEL", "PROVIDER", "CONTEXT", "PROMPT", "OUTPUT", "THINKING", "CACHING",
            "INPUT", "$/MTOK", "OUTPUT", "$/MTOK"
        ]
    );
    let mini_line = bundled_out
        .lines()
        .find(|line| line.split_whitespace().next() == Some("gpt-5.4-mini"))
        .expect("gpt-5.4-mini row");
    assert_eq!(
        mini_line.split_whitespace().collect::<Vec<_>>(),
        [
            "gpt-5.4-mini",
            "openai",
            "400000",
            "272000",
            "128000",
            "yes",
            "no",
            "0.75",
            "4.50"
        ]
    );
    assert!(bundled_out.contains("claude-sonnet-4-5"));
    assert!(bundled_out.contains("gpt-4.1"));
    assert!(bundled_out.contains("openai"));
    let gpt_line = bundled_out
        .lines()
        .find(|line| line.contains("gpt-4.1"))
        .expect("gpt-4.1 row");
    assert!(
        gpt_line.trim_start().starts_with('*'),
        "bundled catalog must mark the configured default: {gpt_line}"
    );
    assert_eq!(
        gpt_line.split_whitespace().collect::<Vec<_>>(),
        vec!["*", "gpt-4.1", "openai", "1047576", "-", "32768", "no", "no", "2.00", "8.00"]
    );
    let sonnet_line = bundled_out
        .lines()
        .find(|line| line.contains("claude-sonnet-4-5"))
        .expect("claude-sonnet-4-5 row");
    assert!(!sonnet_line.trim_start().starts_with('*'));
}

// ---------------------------------------------------------------------------
// 7. `sessions` and `undo`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_and_undo_work_against_temp_state() {
    let env = TestEnv::new();

    // Empty database: friendly message, exit 0; --json yields an empty array.
    let empty = env.run_cli(&["sessions"], None, None).await;
    assert_exit(&empty, 0, "sessions on an empty database");
    assert!(
        stdout_of(&empty).contains("No sessions yet"),
        "empty sessions should be friendly: {}",
        stdout_of(&empty)
    );
    let empty_json = env.run_cli(&["sessions", "--json"], None, None).await;
    assert_exit(&empty_json, 0, "sessions --json on an empty database");
    assert_eq!(stdout_of(&empty_json).trim(), "[]");

    // --- seed a repository + snapshot exactly like a completed edit turn ------------------
    let db_path = env.db_path();
    let repository = SqliteRepository::open(&db_path).expect("open temp SQLite repository");
    let session_a = repository
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                .with_title("First session")
                .with_mode(AgentMode::Build),
        )
        .expect("create session a");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let snapshot_manager = GitSnapshotManager::new(
        env.workspace.clone(),
        env.state_home.clone(),
        db_path.clone(),
    )
    .expect("build snapshot manager for seeding");
    let snapshot = snapshot_manager
        .snapshot(
            session_a.id,
            Uuid::new_v4(),
            &[std::path::PathBuf::from("greeting.txt")],
        )
        .await
        .expect("capture snapshot");

    // A newer session without any snapshot must be skipped by `undo` (no --session).
    let session_b = repository
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                .with_title("No snapshot session")
                .with_mode(AgentMode::Plan),
        )
        .expect("create session b");
    repository
        .update_session_title(session_b.id, "No snapshot session")
        .expect("bump session b updated_at");

    env.write_workspace_file("greeting.txt", "changed on disk\n");

    // --- sessions table: newest first, short id, mode, model, timestamp, title ------------
    let table = env.run_cli(&["sessions"], None, None).await;
    assert_exit(&table, 0, "sessions table");
    let table_out = stdout_of(&table);
    for header in ["ID", "MODE", "MODEL", "UPDATED", "TITLE"] {
        assert!(
            table_out.contains(header),
            "sessions table missing `{header}`:\n{table_out}"
        );
    }
    for needle in [
        TEST_MODEL,
        "build",
        "plan",
        "First session",
        "No snapshot session",
        "Z",
    ] {
        assert!(
            table_out.contains(needle),
            "sessions table missing `{needle}`:\n{table_out}"
        );
    }
    let pos_a = table_out
        .find(&short_id(session_a.id))
        .expect("session a short id in table");
    let pos_b = table_out
        .find(&short_id(session_b.id))
        .expect("session b short id in table");
    assert!(
        pos_b < pos_a,
        "sessions must be listed newest (updated_at) first:\n{table_out}"
    );
    assert!(
        !table_out.contains(&session_a.id.to_string()),
        "the table uses short ids, not the full uuid"
    );

    let json_output = env.run_cli(&["sessions", "--json"], None, None).await;
    assert_exit(&json_output, 0, "sessions --json");
    let records: Vec<SessionRecord> =
        serde_json::from_str(stdout_of(&json_output).trim()).expect("sessions --json array");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].id, session_b.id);
    assert_eq!(records[1].id, session_a.id);
    assert_eq!(records[1].title, "First session");

    // --- undo (no --session): picks session a, the most recent session WITH a snapshot ----
    let undo = env.run_cli(&["undo"], None, None).await;
    assert_exit(&undo, 0, "undo without --session");
    let undo_out = stdout_of(&undo);
    assert!(
        undo_out.contains("greeting.txt"),
        "undo prints the restored file(s): {undo_out}"
    );
    assert_eq!(
        env.read_workspace_file("greeting.txt"),
        ORIGINAL_GREETING,
        "undo restores the snapshot bytes"
    );
    assert!(
        !env.workspace.join(".git").exists(),
        "undo must never create or touch a workspace .git"
    );
    assert_eq!(
        repository
            .latest_snapshot(session_a.id)
            .expect("latest snapshot row"),
        Some(snapshot.clone()),
        "restore keeps the snapshot row"
    );

    // --- undo --session <a>: explicit session works after another mutation ----------------
    env.write_workspace_file("greeting.txt", "changed again\n");
    let undo_a = env
        .run_cli(
            &["undo", "--session", &session_a.id.to_string()],
            None,
            None,
        )
        .await;
    assert_exit(&undo_a, 0, "undo --session <a>");
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);

    // --- undo --session <b>: session exists but has no snapshot -> clean error exit 1 ------
    env.write_workspace_file("greeting.txt", "left alone\n");
    let undo_b = env
        .run_cli(
            &["undo", "--session", &session_b.id.to_string()],
            None,
            None,
        )
        .await;
    assert_exit(&undo_b, 1, "undo for a session without snapshots");
    assert!(
        stderr_of(&undo_b).contains("no snapshot"),
        "stderr: {}",
        stderr_of(&undo_b)
    );
    assert_eq!(env.read_workspace_file("greeting.txt"), "left alone\n");

    // --- undo on a fresh environment: no snapshots at all -> clean error exit 1 ------------
    let fresh = TestEnv::new();
    let no_snapshots = fresh.run_cli(&["undo"], None, None).await;
    assert_exit(&no_snapshots, 1, "undo with no snapshots");
    assert!(
        stderr_of(&no_snapshots).contains("no snapshot"),
        "stderr: {}",
        stderr_of(&no_snapshots)
    );
}

#[tokio::test]
async fn runtime_fresh_profile_only_admits_native_history_and_preserves_injection() {
    use opencode_tui::runtime::RuntimeError;

    for kind in ["new", "foreign", "damaged", "linked", "detached", "future"] {
        let env = TestEnv::new();
        env.write_project_config("ask");
        env.write_models("http://127.0.0.1:9");
        let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
            .with_model_catalog(&env.models_path);
        paths
            .auth_store()
            .save_api_key("anthropic", TEST_API_KEY)
            .unwrap();
        let options = || {
            RuntimeOptions::new(env.workspace.clone())
                .with_paths(paths.clone())
                .with_state_root(env.state_home.clone())
        };
        let db = env.db_path();
        assert!(!db.exists());
        if kind == "new" {
            let fresh = Runtime::build(options()).await.unwrap();
            assert_eq!(fresh.db_path, db);
            assert_eq!(fresh.snapshot_manager.db_path(), db);
            let chat = fresh
                .repository
                .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
                .unwrap();
            let second = Runtime::build(options()).await.unwrap();
            assert_eq!(second.repository.get_session(chat.id).unwrap(), Some(chat));
            assert_eq!(
                second.snapshot_manager.git_dir(),
                fresh.snapshot_manager.git_dir()
            );
            second.shutdown().await;
            fresh.shutdown().await;
            continue;
        }
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let file = match kind {
            "future" => {
                let database = rusqlite::Connection::open(&db).unwrap();
                database
                    .execute_batch(opencode_storage::migrations::MIGRATION_001_INIT.sql)
                    .unwrap();
                database.execute_batch("PRAGMA user_version=999;").unwrap();
                db.clone()
            }
            "foreign" => {
                rusqlite::Connection::open(&db)
                    .unwrap()
                    .execute_batch("CREATE TABLE private_table(value TEXT);")
                    .unwrap();
                db.clone()
            }
            "linked" => {
                let source = env.root.path().join("private.db");
                SqliteRepository::open(&source).unwrap();
                std::fs::hard_link(&source, &db).unwrap();
                db.clone()
            }
            _ => {
                let file = if kind == "detached" {
                    db.with_file_name("opencode.db-wal")
                } else {
                    db.clone()
                };
                std::fs::write(&file, b"private content").unwrap();
                file
            }
        };
        let before = std::fs::read(&file).unwrap();
        let Err(error @ RuntimeError::Storage(_)) = Runtime::build(options()).await else {
            panic!("{kind} history must fail with a storage error");
        };
        if kind == "future" {
            assert!(matches!(
                error,
                RuntimeError::Storage(
                    opencode_storage::repository::StorageError::UnsupportedSchema {
                        found: 999,
                        ..
                    }
                )
            ));
        }
        let detail = error.to_string();
        assert!(
            !detail.contains("private") && !detail.contains(&*env.root.path().to_string_lossy())
        );
        if kind == "foreign" {
            let repository = SqliteRepository::open_in_memory().unwrap();
            let row = repository
                .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
                .unwrap();
            let manager = GitSnapshotManager::new(
                env.workspace.clone(),
                env.state_home.clone(),
                env.root.path().join("injected.db"),
            )
            .unwrap();
            let injected = Runtime::build(
                options()
                    .with_repository(repository)
                    .with_snapshot_manager(manager.clone()),
            )
            .await
            .unwrap();
            assert_eq!(injected.repository.get_session(row.id).unwrap(), Some(row));
            assert_eq!(injected.snapshot_manager.db_path(), manager.db_path());
            injected.shutdown().await;
        }
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(db.exists(), kind != "detached");
    }
}

// ---------------------------------------------------------------------------
// 8. Runtime seam: AllowAlways approval hook persists and reloads
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_allow_always_persists_approval_and_reloads() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");

    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp auth.toml");

    let interactive = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone())
            .with_permission_mode(PermissionMode::Interactive),
    )
    .await
    .expect("build interactive runtime");
    assert_eq!(
        interactive.permission_engine.mode(),
        PermissionMode::Interactive
    );
    assert_eq!(interactive.model.id, TEST_MODEL);
    assert_eq!(interactive.explore_model.id, CHEAP_MODEL);
    assert!(!interactive.permission_tracker.is_denied());
    assert_eq!(
        interactive.tools.len(),
        BUILTIN_TOOL_NAMES.len(),
        "without MCP servers the runtime registers exactly the built-in tools"
    );

    let mut events = interactive.events.subscribe();
    let session = interactive.create_session().expect("create session");
    let target = normalize_path(&env.workspace.join("greeting.txt"));
    let request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session.id,
        action: PermissionAction::Edit,
        target: target.clone(),
        description: None,
    };
    let requester = interactive.permission_requester.clone();
    let pending = tokio::spawn(async move { requester.request(request).await });

    // Wait for the interactive PermissionRequested event, then answer AllowAlways.
    let mut presented_id = None;
    for _ in 0..16 {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("permission event before timeout")
            .expect("event on the bus");
        if let AgentEvent::PermissionRequested { request } = event {
            presented_id = Some(request.id);
            break;
        }
    }
    let presented_id = presented_id.expect("PermissionRequested event");
    assert!(
        interactive
            .permission_engine
            .respond(presented_id, PermissionDecision::AllowAlways)
            .await,
        "the presented prompt accepts an AllowAlways answer"
    );
    let decision = pending
        .await
        .expect("join pending permission request")
        .expect("permission request resolves");
    assert_eq!(decision, PermissionDecision::AllowAlways);
    assert!(
        !interactive.permission_tracker.is_denied(),
        "AllowAlways is not a denial"
    );

    // The approval hook persisted a project-scoped Allow rule to SQLite.
    let approvals = interactive
        .repository
        .list_approvals(&interactive.workspace_key)
        .expect("list persisted approvals");
    assert_eq!(approvals.len(), 1, "exactly one approval row was persisted");
    assert_eq!(approvals[0].action, PermissionAction::Edit);
    assert_eq!(approvals[0].effect, PermissionEffect::Allow);
    assert_eq!(approvals[0].pattern, target);
    assert_eq!(approvals[0].workspace_path, interactive.workspace_key);

    // The in-memory rule is already effective: the same target resolves Allow.
    let repeat = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session.id,
        action: PermissionAction::Edit,
        target: target.clone(),
        description: None,
    };
    assert_eq!(
        interactive
            .permission_requester
            .request(repeat)
            .await
            .expect("repeat request resolves"),
        PermissionDecision::Allow
    );
    interactive.shutdown().await;

    // A freshly built runtime loads the stored approval: even NonInteractive allows it.
    let reloaded = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone())
            .with_permission_mode(PermissionMode::NonInteractive),
    )
    .await
    .expect("rebuild runtime from the same paths");
    assert_eq!(
        reloaded
            .permission_engine
            .evaluate(PermissionAction::Edit, &target),
        PermissionEffect::Allow,
        "stored project approvals are loaded into the permission engine"
    );
    let sessions = reloaded.repository.list_sessions().expect("sessions");
    assert_eq!(sessions.len(), 1);

    // Function-level cancellation: a pre-cancelled runner returns TurnOutcome
    // { reason: Cancelled, steps: 0 } and maps to exit code 130 without calling
    // the provider or persisting a prompt.
    let runner = reloaded.runner_for(&sessions[0]);
    runner.cancel();
    let cancelled = runner
        .run_turn("this prompt must never reach the provider")
        .await
        .expect("a cancelled turn is Ok(TurnOutcome)");
    assert_eq!(cancelled.reason, TurnStopReason::Cancelled);
    assert_eq!(cancelled.steps, 0);
    assert_eq!(exit_code_for(&cancelled, false), 130);
    assert!(!reloaded.permission_tracker.is_denied());
    assert!(
        reloaded
            .repository
            .load_messages(sessions[0].id)
            .expect("load messages")
            .is_empty(),
        "a pre-cancelled turn persists nothing"
    );

    // A separate workbench can revoke the grant. The already-open CLI
    // session must consult the current row before acting again.
    let desktop = SqliteRepository::open(&reloaded.db_path).expect("separate connection");
    let workspace = &reloaded.workspace_key;
    let review = desktop.review_approvals(workspace).expect("review");
    assert_eq!(
        desktop
            .forget_approvals(workspace, &review, "edit")
            .expect("forget"),
        Some(1)
    );
    assert_eq!(
        reloaded
            .permission_engine
            .evaluate(PermissionAction::Edit, &target),
        PermissionEffect::Ask
    );
    let after = PermissionRequest {
        id: Uuid::new_v4(),
        action: PermissionAction::Edit,
        session_id: session.id,
        target,
        description: None,
    };
    assert_eq!(
        reloaded
            .permission_requester
            .request(after)
            .await
            .expect("revoked"),
        PermissionDecision::Deny
    );
    reloaded.shutdown().await;
}

// ---------------------------------------------------------------------------
// 9. Cancellation: Ctrl+C maps to exit code 130 and SIGTERM to 143
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_cancels_turn_and_exits_130() {
    assert_signal_cancels_turn("-INT", 130, false).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_cancels_turn_and_exits_143() {
    assert_signal_cancels_turn("-TERM", 143, false).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_interrupts_an_active_prompt_while_stdin_is_still_open_and_silent() {
    assert_signal_with_input("-TERM", 143, false, true).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_signals_stop_tools_and_remove_temporary_files_without_an_answer() {
    assert_signal_cancels_turn("-INT", 130, true).await;
    assert_signal_cancels_turn("-TERM", 143, true).await;
}

#[cfg(windows)]
const SIGNAL_PROBE: &str = "TRUONGCODE_SIGNAL_TEST_PROBE";

#[cfg(windows)]
#[tokio::test]
async fn ctrl_break_cancels_turn_and_exits_130() {
    // Windows services and CI runners may not have a console. Run the test
    // inside a separate console and signal only the CLI's own process group.
    const HELPER: &str = "TRUONGCODE_SIGNAL_TEST_CONSOLE";
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    if std::env::var_os(HELPER).is_none() {
        let mut helper = TokioCommand::new(std::env::current_exe().unwrap());
        helper
            .creation_flags(CREATE_NEW_CONSOLE)
            .args([
                "--exact",
                "ctrl_break_cancels_turn_and_exits_130",
                "--nocapture",
            ])
            .env(HELPER, "1")
            .env_remove(SIGNAL_PROBE)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(50), helper.output())
            .await
            .expect("console signal test completed")
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    if std::env::var_os(SIGNAL_PROBE).is_some() {
        // This invocation is the actual shell descendant. Publish the PID
        // atomically so the parent cannot observe a partial process number.
        assert!(std::path::Path::new("signal-probe.cmd").is_file());
        std::fs::write("sleep.pid.tmp", std::process::id().to_string()).unwrap();
        std::fs::rename("sleep.pid.tmp", "sleep.pid").unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
        panic!("the shell descendant was never cancelled");
    }
    assert_signal_cancels_turn("Ctrl+Break", 130, false).await;
    assert_signal_cancels_turn("Ctrl+Break", 130, true).await;
}

#[cfg(windows)]
fn windows_process_running(pid: u32) -> bool {
    let probe = std::process::Command::new("tasklist.exe")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
        .output()
        .expect("probe test shell descendant");
    assert!(probe.status.success(), "{probe:?}");
    String::from_utf8_lossy(&probe.stdout).contains(&format!(",\"{pid}\","))
}

#[cfg(windows)]
fn send_ctrl_break(group: u32) {
    const CTRL_BREAK_EVENT: u32 = 1;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    assert_ne!(group, 0, "never broadcast to the console");
    // SAFETY: targets the process group we just created; no raw pointers.
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, group) };
    assert_ne!(sent, 0, "Ctrl+Break: {}", std::io::Error::last_os_error());
}

async fn assert_signal_cancels_turn(signal: &str, exit_code: i32, ephemeral: bool) {
    assert_signal_with_input(signal, exit_code, ephemeral, false).await;
}

async fn assert_signal_with_input(signal: &str, exit_code: i32, ephemeral: bool, idle_pipe: bool) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let env = TestEnv::new();
    env.write_project_config("ask");
    let cassette = env.root.path().join("signal_sleep_cassette.jsonl");
    write_sleep_tool_cassette(&cassette);
    let server = MockCassetteServer::start(&cassette).await;
    env.write_models(server.base_url());

    let mut command = env.command(&[
        "run",
        "start a slow command",
        "--yes",
        "--json",
        "-o",
        "interrupted.txt",
    ]);
    let scratch = env.root.path().join("scratch");
    if ephemeral {
        std::fs::create_dir(&scratch).unwrap();
        command
            .arg("--ephemeral")
            .env("TMPDIR", &scratch)
            .env("TMP", &scratch)
            .env("TEMP", &scratch);
    }
    command
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .env_remove("TRUONGCODE_SHELL")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        // Avoid PowerShell cold startup and encoded command handling. The
        // short, unquoted batch filename still exercises the real ConPTY path.
        std::fs::write(
            env.workspace.join("signal-probe.cmd"),
            format!("@\"%{SIGNAL_PROBE}%\" --exact ctrl_break_cancels_turn_and_exits_130\r\n"),
        )
        .unwrap();
        command
            .env(SIGNAL_PROBE, std::env::current_exe().unwrap())
            .creation_flags(0x200); // CREATE_NEW_PROCESS_GROUP
    }
    if idle_pipe {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().expect("spawn opencode-rs for signal test");
    // Child::wait would implicitly close stdin. Hold the writer separately
    // until the CLI has exited, without ever writing a byte or sending EOF.
    let writer = child.stdin.take();
    assert_eq!(writer.is_some(), idle_pipe);
    let pid = child.id().expect("child pid");
    let stdout = child.stdout.take().expect("child stdout pipe");
    let mut stderr_pipe = child.stderr.take().expect("child stderr pipe");
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr_pipe.read_to_string(&mut text).await;
        text
    });

    let mut lines = BufReader::new(stdout).lines();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut events = Vec::new();
    let mut shell_pid = None;
    let mut bash_started = false;
    let pid_file = env.workspace.join("sleep.pid");
    loop {
        // ToolCallStarted precedes spawn. Drain CLI events while waiting for
        // the actual descendant, including any error that prevents startup.
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                panic!("{signal} test timed out, shell PID {shell_pid:?}: {events:?}");
            }
            line = lines.next_line() => {
                let Some(line) = line.expect("read CLI event") else { break };
                let event: AgentEvent = serde_json::from_str(&line).unwrap_or_else(|error| {
                    panic!("invalid event JSON during {signal} test: {error}\n{line}")
                });
                if matches!(&event, AgentEvent::ToolCallStarted { name, .. } if name == "bash") {
                    bash_started = true;
                }
                events.push(event);
                continue;
            }
            _ = tokio::time::sleep(Duration::from_millis(10)), if bash_started && shell_pid.is_none() => {}
        }
        if let Some(descendant) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            shell_pid = Some(descendant);
            #[cfg(windows)]
            {
                assert!(
                    windows_process_running(descendant),
                    "descendant exited before Ctrl+Break"
                );
                send_ctrl_break(pid);
            }
            #[cfg(unix)]
            {
                let status = std::process::Command::new("kill")
                    .arg(signal)
                    .arg(pid.to_string())
                    .status()
                    .expect("signal test child");
                assert!(status.success(), "kill {signal} failed for child {pid}");
            }
        }
    }
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .expect("the child must exit promptly after cancellation")
        .expect("wait for opencode-rs child");
    drop(writer);
    let stderr = stderr_task.await.expect("stderr reader task");
    assert!(
        !env.workspace.join("interrupted.txt").exists(),
        "cancelled turn published an answer"
    );
    let shell_pid = shell_pid.unwrap_or_else(|| {
        panic!(
            "missing shell startup before {signal}, status {status}: {events:?}; stderr: {stderr}"
        )
    });
    assert_eq!(
        status.code(),
        Some(exit_code),
        "{signal} must map to exit code {exit_code}; stderr: {stderr}"
    );
    #[cfg(windows)]
    {
        assert!(
            !windows_process_running(shell_pid),
            "shell descendant {shell_pid} survived {signal}"
        );
    }
    #[cfg(unix)]
    {
        let probe = std::process::Command::new("kill")
            .args(["-0", &shell_pid.to_string()])
            .output()
            .expect("probe test sleep process");
        assert!(
            !probe.status.success(),
            "shell {shell_pid} survived {signal}"
        );
    }
    assert_eq!(
        server.request_count(),
        1,
        "a cancelled turn makes no further provider request"
    );
    assert_eq!(server.remaining_turns(), 0);
    assert!(matches!(
        events.first(),
        Some(AgentEvent::SessionCreated { .. })
    ));
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Cancelled,
                ..
            })
        ),
        "the stream must end with TurnFinished {{ reason: Cancelled }}: {events:?}"
    );
    assert!(
        events.iter().any(
            |event| matches!(event, AgentEvent::ToolCallStarted { name, .. } if name == "bash")
        ),
        "the slow tool call started before cancellation"
    );
    if ephemeral {
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
        assert_eq!(std::fs::read_dir(scratch).unwrap().count(), 0);
    }
    server.shutdown().await;
}

/// Build a one-turn Anthropic cassette whose single assistant step calls
/// `bash` with `sleep 30`, so signal tests can interrupt a running tool.
fn write_sleep_tool_cassette(path: &std::path::Path) {
    #[cfg(unix)]
    let command = "echo $$ > sleep.pid; exec sleep 30";
    #[cfg(windows)]
    let command = r".\signal-probe.cmd";
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let frames = vec![
        event(
            "message_start",
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_sigint",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 11, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_cli_sigint",
                    "name": "bash",
                    "input": {}
                }
            }),
        ),
        event(
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": serde_json::json!({"command":command,"timeout_ms":60000}).to_string()
                }
            }),
        ),
        event(
            "content_block_stop",
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 5}
            }),
        ),
        event("message_stop", serde_json::json!({"type": "message_stop"})),
    ];
    let turn = serde_json::json!({"status": 200, "headers": {}, "sse_frames": frames});
    std::fs::write(path, format!("{turn}\n")).expect("write signal cassette");
}

// ---------------------------------------------------------------------------
// 10. `--mode plan` and `--model` override (runtime wiring)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_provider_commands_refuse_changed_catalog_before_new_credentials_can_reach_old_endpoint(
) {
    let env = TestEnv::new();
    let responses = std::fs::read_to_string(
        repo_root().join("tests/cassettes/anthropic/retry_429_then_ok.jsonl"),
    )
    .unwrap();
    let path = env.root.path().join("reply.jsonl");
    std::fs::write(&path, responses.lines().nth(1).unwrap()).unwrap();
    let target = MockCassetteServer::start(&path).await;
    let foreign = MockCassetteServer::start(&path).await;
    env.write_models_with_general_provider("http://127.0.0.1:1", target.base_url());
    env.write_project_config("deny");
    let original = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("ANTHROPIC_API_KEY", "TRUONGCODE_T1099_PRIMARY_KEY");
    std::fs::write(&env.models_path, &original).unwrap();
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    let auth = paths.auth_store();
    auth.save_api_key("anthropic", TEST_API_KEY).unwrap();
    auth.save_api_key("generalprov", "account-before").unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .unwrap();
    let session = runtime
        .repository
        .create_session(
            &NewSession::new(&runtime.workspace_key, TEST_MODEL).with_title("Manual override"),
        )
        .unwrap();
    let runner = || runtime.runner_for_command(&session, None, Some("general-model"));
    let qualified =
        || runtime.runner_for_command(&session, None, Some("generalprov/general-model#default"));
    assert!(runner().is_ok());
    assert!(qualified().is_ok());
    auth.save_api_key("generalprov", "replacement-key").unwrap();
    for changed in [
        original.replace(target.base_url(),foreign.base_url()),
        original.replace("TRUONGCODE_TUI_TEST_GENERAL_API_KEY","PRIVATE_REPLACEMENT_KEY"),
        original.replace("context_window = 100000","context_window = 150000"),
        format!("{original}\n[[providers]]\nid='generalprov'\nkind='openai_compat'\nbase_url='{}'\napi_key_env='REPLACEMENT'\n",foreign.base_url()),
        "[[malformed secret-looking-input".into()
    ]{
        assert_ne!(original,changed);
        std::fs::write(&env.models_path,changed).unwrap();
        let Err(error)=runner() else{panic!("stale provider selected")};
        let Err(also_stale)=qualified() else{panic!("stale qualified provider selected")};
        assert_eq!(also_stale,error);
        assert!(error.contains("Provider settings changed")&&error.contains("reload"));
        for value in [target.base_url(),foreign.base_url(),"replacement-key","PRIVATE_REPLACEMENT_KEY","secret-looking-input"]{
            assert!(!error.contains(value));
        }
    }
    assert_eq!(target.request_count(), 0);
    assert_eq!(foreign.request_count(), 0);
    assert!(runtime
        .repository
        .load_messages(session.id)
        .unwrap()
        .is_empty());
    std::fs::write(&env.models_path, &original).unwrap();
    auth.save_api_key("generalprov", "rotated-key").unwrap();
    let fresh = runner().unwrap();
    fresh.run_turn("Use the configured model").await.unwrap();
    let requests = target.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("x-api-key"), Some("rotated-key"));
    assert_eq!(requests[0].json()["model"], "general-model");
    assert_eq!(foreign.request_count(), 0);
    assert_eq!(
        runtime
            .repository
            .get_session(session.id)
            .unwrap()
            .unwrap()
            .model_id,
        TEST_MODEL
    );
    runtime.shutdown().await;
    foreign.shutdown().await;
    target.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_plan_retry_and_primary_explore_do_not_change_the_next_build_prompt() {
    let env = TestEnv::new();
    let data = std::fs::read_to_string(
        repo_root().join("tests/cassettes/anthropic/retry_429_then_ok.jsonl"),
    )
    .unwrap();
    let response = data.lines().nth(1).unwrap();
    let path = env.root.path().join("live-modes.jsonl");
    std::fs::write(
        &path,
        format!("{}\n{response}\n{response}\n", data.trim_end()),
    )
    .unwrap();
    let server = MockCassetteServer::start(path).await;
    env.write_models(server.base_url());
    env.write_project_config("deny");
    env.write_workspace_file("AGENTS.md", AGENTS_INSTRUCTIONS);
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .unwrap();
    let chat = runtime
        .repository
        .create_session(
            &NewSession::new(&runtime.workspace_key, TEST_MODEL).with_title("local chat"),
        )
        .unwrap();
    let mut command = chat.clone();
    command.mode = AgentMode::Plan;
    let plan = runtime
        .runner_for_command(&command, None, Some(CHEAP_MODEL))
        .unwrap();
    plan.run_turn("Plan the change").await.unwrap();
    assert_eq!(
        runtime
            .repository
            .get_session(chat.id)
            .unwrap()
            .unwrap()
            .mode,
        AgentMode::Build
    );

    let primary = runtime.runner_for(&chat);
    primary.set_mode(AgentMode::Explore);
    primary.run_turn("Investigate").await.unwrap();
    primary.set_mode(AgentMode::Build);
    primary.run_turn("Finish").await.unwrap();

    let requests: Vec<_> = server
        .recorded_requests()
        .iter()
        .map(RecordedRequest::json)
        .collect();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0], requests[1], "retry retains the same step");
    for body in &requests {
        let system = body["system"][0]["text"].as_str().unwrap();
        assert!(system.ends_with(AGENTS_INSTRUCTIONS));
        assert!(!body["messages"].to_string().contains("You are in "));
    }
    for body in &requests[..2] {
        assert_eq!(body["model"], CHEAP_MODEL);
        let system = body["system"][0]["text"].as_str().unwrap();
        assert_eq!(system.matches("You are in Plan mode.").count(), 1);
        assert!(!tool_arguments(body).iter().any(|name| name == "write"));
    }
    let explore = requests[2]["system"][0]["text"].as_str().unwrap();
    assert!(explore.starts_with("You are in Explore mode."));
    assert!(!tool_arguments(&requests[2])
        .iter()
        .any(|name| name == "subagent"));
    assert_eq!(requests[3]["system"][0]["text"], runtime.system_prompt);
    assert!(tool_arguments(&requests[3])
        .iter()
        .any(|name| name == "write"));
    assert_eq!(runtime.repository.load_messages(chat.id).unwrap().len(), 6);
    runtime.shutdown().await;
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_plan_mode_with_model_override_is_read_only() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &[
                "run",
                FIRST_PROMPT,
                "--model",
                CHEAP_MODEL,
                "--mode",
                "plan",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run --mode plan --model test-cheap --json");
    let events = parse_events(&stdout_of(&output));

    match &events[0] {
        AgentEvent::SessionCreated { mode, model_id, .. } => {
            assert_eq!(
                *mode,
                AgentMode::Plan,
                "session records the --mode plan mode"
            );
            assert_eq!(model_id, CHEAP_MODEL, "--model overrides the session model");
        }
        other => panic!("first event must be SessionCreated, got {other:?}"),
    }

    // Plan mode withholds mutating tools: read succeeds, edit/bash are rejected.
    let completed: Vec<(&str, bool)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted { name, is_error, .. } => {
                Some((name.as_str(), *is_error))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        vec![("read", false), ("edit", true), ("bash", true)],
        "Plan mode must reject mutating tool calls without executing them"
    );
    assert_eq!(
        env.read_workspace_file("greeting.txt"),
        ORIGINAL_GREETING,
        "Plan mode never mutates the workspace"
    );
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 4,
            ..
        })
    ));

    let requests = server.recorded_requests();
    assert!(requests.len() >= 4);
    for request in requests.iter().take(4) {
        let body = request.json();
        assert_eq!(
            body["model"], CHEAP_MODEL,
            "--model reaches the provider request"
        );
        assert!(body["system"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("You are in Plan mode."));
        assert_eq!(
            tool_arguments(&body),
            vec![
                "read",
                "cd",
                "glob",
                "grep",
                "list",
                "webfetch",
                "websearch",
                "todowrite",
                "models",
                "subagent"
            ],
            "Plan mode advertises only read-only tools"
        );
    }
    assert_eq!(server.remaining_turns(), 0);

    let repository = SqliteRepository::open(env.db_path()).expect("open temp SQLite repository");
    let sessions = repository.list_sessions().expect("list sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].mode, AgentMode::Plan);
    assert_eq!(sessions[0].model_id, CHEAP_MODEL);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 10b. Model-aware system prompt reaches the provider request (Muse Ember)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_with_muse_ember_sends_the_optimized_system_prompt() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_workspace_file("AGENTS.md", &format!("{AGENTS_INSTRUCTIONS}\n"));
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models_with_extra_anthropic_model(server.base_url(), "muse-ember-1.1");

    let output = env
        .run_cli(
            &[
                "run",
                FIRST_PROMPT,
                "--model",
                "muse-ember-1.1",
                "--yes",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run --model muse-ember-1.1 --yes --json");
    let events = parse_events(&stdout_of(&output));
    match &events[0] {
        AgentEvent::SessionCreated { model_id, .. } => {
            assert_eq!(model_id, "muse-ember-1.1", "--model selects the Muse model");
        }
        other => panic!("first event must be SessionCreated, got {other:?}"),
    }

    let expected_instructions = format!(
        "Instructions from: {}\n{}",
        env.workspace.join("AGENTS.md").display(),
        AGENTS_INSTRUCTIONS
    );
    let optimized_base = optimize_system_prompt(BUNDLED_SYSTEM_PROMPT, "muse-ember-1.1");
    let expected_system = compose_system_prompt(
        &compose_system_prompt(&optimized_base, BACKGROUND_SHELLS_PROMPT),
        &expected_instructions,
    );
    let requests = server.recorded_requests();
    assert!(
        requests.len() >= 4,
        "expected the four turn requests, got {}",
        requests.len()
    );
    for request in requests.iter().take(4) {
        let body = request.json();
        assert_eq!(body["model"], "muse-ember-1.1");
        let system = body["system"][0]["text"]
            .as_str()
            .expect("system prompt text");
        assert_eq!(
            system, expected_system,
            "the provider request must carry the model-optimized prompt with AGENTS.md after the addenda"
        );
        assert_eq!(
            system.matches(MUSE_EMBER_ADDENDUM.trim()).count(),
            1,
            "the Ember addendum must be sent exactly once"
        );
        assert_eq!(
            system.matches(META_ADDENDUM.trim()).count(),
            1,
            "the Meta addendum must be sent exactly once"
        );
        let ember_position = system
            .find(MUSE_EMBER_ADDENDUM.trim())
            .expect("Ember addendum in the request");
        let meta_position = system
            .find(META_ADDENDUM.trim())
            .expect("Meta addendum in the request");
        let instructions_position = system
            .find(&expected_instructions)
            .expect("AGENTS.md instructions in the request");
        assert!(
            ember_position < meta_position && meta_position < instructions_position,
            "order must be Ember addendum, Meta addendum, AGENTS.md instructions"
        );
    }
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 11. Human-readable (non---json) output stream
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn human_retry_warns_once_on_stderr_and_recovers_with_a_single_step() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let cassette = repo_root().join("tests/cassettes/anthropic/retry_429_then_ok.jsonl");
    let server = MockCassetteServer::start(&cassette).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(&["run", "try once more"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&output, 0, "human retry after rate limit");
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    let warnings: Vec<_> = stderr
        .lines()
        .filter(|line| line.starts_with("Retry "))
        .collect();
    assert_eq!(warnings.len(), 1, "{stderr}");
    assert!(
        warnings[0].starts_with("Retry 1 ") && warnings[0].ends_with(" · HTTP 429"),
        "{stderr}"
    );
    assert!(
        !stdout.contains("Retry ") && !stdout.contains("HTTP 429") && !stderr.contains("recovered")
    );
    assert_eq!(stdout.matches("recovered").count(), 1, "{stdout}");
    assert_eq!(
        stdout.matches("| completed | 1 steps |").count(),
        1,
        "{stdout}"
    );
    assert_eq!(server.request_count(), 2);
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// Hold the second HTTP response until the real CLI has flushed its retry
// notice. A successful process exit alone can't establish this ordering.
async fn retry_run(format: &str) -> (String, String, Message) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::sync::oneshot;
    const PROMPT: &str = "PRIVATE_RETRY_PROMPT";
    let env = TestEnv::new();
    env.write_project_config("ask");
    let (entered, retried) = oneshot::channel();
    let (release, pending) = oneshot::channel();
    let server = MockCassetteServer::start_with_gates(
        repo_root().join("tests/cassettes/anthropic/retry_429_then_ok.jsonl"),
        vec![None, Some((entered, pending))],
    )
    .await;
    env.write_models(server.base_url());
    let mut child = env
        .command(&[
            "run",
            "--format",
            format,
            "--title=Retry",
            "--max-steps=1",
            "--output-last-message",
            "answer.txt",
            PROMPT,
        ])
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = tokio::time::timeout(Duration::from_secs(30), async {
        let mut prefix = Vec::new();
        let stream: &mut (dyn tokio::io::AsyncRead + Unpin) = if format == "text" {
            child.stderr.as_mut().unwrap()
        } else {
            child.stdout.as_mut().unwrap()
        };
        let mut reader = BufReader::new(stream);
        let kind = if format == "json" {
            "provider_retry"
        } else {
            "retry"
        };
        loop {
            let start = prefix.len();
            let n = reader.read_until(b'\n', &mut prefix).await.unwrap();
            assert!(
                n > 0 && prefix.len() < 64 * 1024,
                "missing retry for {format}"
            );
            let line = std::str::from_utf8(&prefix[start..]).unwrap();
            let sent = if format == "text" {
                line.starts_with("Retry 1 ")
            } else {
                serde_json::from_str::<Value>(line).unwrap()["type"] == kind
            };
            if sent {
                break;
            }
        }
        prefix.extend_from_slice(reader.buffer());
        retried.await.unwrap();
        assert!(!std::str::from_utf8(&prefix).unwrap().contains("recovered"));
        assert!(child.try_wait().unwrap().is_none());
        assert!(!env.workspace.join("answer.txt").exists());
        release.send(()).unwrap();
        let mut out = child.wait_with_output().await.unwrap();
        if format == "text" {
            out.stderr.splice(..0, prefix);
        } else {
            out.stdout.splice(..0, prefix);
        }
        out
    })
    .await
    .expect("retry finished");
    assert_exit(&out, 0, format);
    let stdout = stdout_of(&out);
    let stderr = stderr_of(&out);
    for hidden in [TEST_API_KEY, PROMPT, "rate_limit_error", "slow down"] {
        assert!(!stdout.contains(hidden) && !stderr.contains(hidden));
    }
    assert_eq!(stdout.matches("recovered").count(), 1);
    assert!(!stderr.contains("recovered"));
    assert_eq!(env.read_workspace_file("answer.txt"), "recovered");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(server.remaining_turns(), 0);
    assert!(
        requests[0].body == requests[1].body,
        "retry changed the request"
    );
    assert!(requests[0].body.contains(PROMPT));
    server.shutdown().await;

    let db = SqliteRepository::open(env.db_path()).unwrap();
    let sessions = db.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    let mut history = db.load_messages(sessions[0].id).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(message_text(&history[0]), PROMPT);
    let reply = history.pop().unwrap();
    assert_eq!(reply.role, Role::Assistant);
    assert_eq!(message_text(&reply), "recovered");
    assert_eq!(reply.parts.len(), 2);
    assert!(reply.parts.iter().any(|part| matches!(part,
        MessagePart::StepMeta { model_id, input_tokens: 14, output_tokens: 2, cost_usd, .. }
        if model_id == TEST_MODEL && (*cost_usd - 0.000018).abs() < 1e-12
    )));
    (stdout, stderr, reply)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_retry_preserves_one_step_with_the_scheduled_delay_and_receipt() {
    let (stdout, stderr, reply) = retry_run("opencode").await;
    assert!(stderr.is_empty());
    let rows: Vec<Value> = stdout
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let kinds: Vec<_> = rows.iter().map(|r| r["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["step_start", "retry", "text", "step_finish"]);
    for row in &rows {
        assert_eq!(row["sessionID"], reply.session_id.to_string());
        let owner = row.get("part").unwrap_or(row);
        assert_eq!(owner["messageID"], reply.id.to_string());
    }
    let retry = &rows[1];
    assert_eq!(retry["attempt"], 1);
    assert_eq!(retry["error"]["type"], "provider");
    assert_eq!(
        retry["error"]["message"],
        "Retrying provider request (HTTP 429)"
    );
    let delay = retry["nextRetryAt"].as_i64().unwrap() - retry["timestamp"].as_i64().unwrap();
    // First backoff plus up to 25% jitter, independent of test throughput.
    assert!((500..=625).contains(&delay));
    assert_eq!(rows[2]["part"]["text"], "recovered");
    let receipt = &rows[3]["part"];
    assert_eq!(receipt["reason"], "stop");
    assert_eq!(receipt["tokens"]["input"], 14);
    assert_eq!(receipt["tokens"]["output"], 2);
    assert!((receipt["cost"].as_f64().unwrap() - 0.000018).abs() < 1e-12);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_retry_keeps_one_assistant_identity_and_step_after_rate_limit() {
    let (stdout, stderr, reply) = retry_run("json").await;
    assert!(stderr.is_empty());
    let events = parse_events(&stdout);
    let mut order = Vec::new();
    for event in &events {
        let (id, message, kind) = match event {
            AgentEvent::ProviderRetry {
                session_id,
                message_id,
                attempt: 1,
                status: Some(429),
                delay_ms,
            } => {
                assert!((500..=625).contains(delay_ms));
                (session_id, message_id, "retry")
            }
            AgentEvent::TextDelta {
                session_id,
                message_id,
                delta,
            } if delta == "recovered" => (session_id, message_id, "text"),
            AgentEvent::StepFinished {
                session_id,
                message_id,
                step: 1,
                usage,
                cost_usd,
                ..
            } => {
                assert_eq!((usage.input_tokens, usage.output_tokens), (14, 2));
                assert!((*cost_usd - 0.000018).abs() < 1e-12);
                (session_id, message_id, "finish")
            }
            AgentEvent::SessionCreated { session_id, .. } if *session_id == reply.session_id => {
                order.push("session");
                continue;
            }
            AgentEvent::ContextEstimated { .. } => continue,
            AgentEvent::TurnFinished {
                session_id,
                steps: 1,
                reason: TurnStopReason::Completed,
            } if *session_id == reply.session_id => {
                order.push("complete");
                continue;
            }
            other => panic!("unexpected retry event: {other:?}"),
        };
        assert_eq!((*id, *message), (reply.session_id, reply.id));
        order.push(kind);
    }
    assert_eq!(order, ["session", "retry", "text", "finish", "complete"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_retry_warns_before_recovery_without_mixing_progress_into_the_answer() {
    let (stdout, stderr, reply) = retry_run("text").await;
    assert_eq!(stdout, "recovered\n");
    assert_eq!(stderr.matches("Retry ").count(), 1);
    let (before, after) = stderr.split_once(" · HTTP 429\n").unwrap();
    assert!(before.lines().last().unwrap().starts_with("Retry 1 after "));
    assert_eq!(
        after,
        format!(
            "session {} | completed | 1 steps | 14 in / 2 out tokens | $0.000018\n",
            reply.session_id
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_human_output_streams_text_and_summary() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(&["run", FIRST_PROMPT, "--yes"], Some(TEST_API_KEY), None)
        .await;
    assert_exit(&output, 0, "run in human-readable mode");
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert!(
        stdout.contains(FINAL_TEXT),
        "human output must stream the assistant text deltas to stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("| completed | 4 steps |"),
        "human output must end with a final summary:\n{stdout}"
    );
    assert!(
        stdout.contains("in / ") && stdout.contains("out tokens"),
        "summary reports token usage:\n{stdout}"
    );
    assert!(
        !stdout.contains("{\"type\":\"session_created\""),
        "human mode must not print NDJSON events:\n{stdout}"
    );
    assert!(
        stderr.contains("tool read ok") && stderr.contains("tool edit ok"),
        "tool progress belongs on stderr:\n{stderr}"
    );
    assert!(
        stdout.contains("edited"),
        "the streamed final answer is visible on stdout"
    );
    assert_eq!(env.read_workspace_file("greeting.txt"), EDITED_GREETING);
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 12. Clean configuration / provider error exits (exit code 1, pure stderr)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_unknown_model_is_a_clean_config_error() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_models("http://127.0.0.1:9");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);

    let output = env
        .run_cli(
            &[
                "run",
                "hello",
                "--model",
                "does-not-exist",
                "--yes",
                "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 1, "run with an unknown --model");
    assert!(
        stdout_of(&output).is_empty(),
        "a config failure happens before any turn event: {}",
        stdout_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("unknown model `does-not-exist`"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_provider_error_exits_1_with_pure_event_stream() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let cassette = repo_root().join("tests/cassettes/anthropic/http_400.jsonl");
    let server = MockCassetteServer::start(&cassette).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &[
                "run",
                "hello",
                "--yes",
                "--json",
                "--output-last-message",
                "failed.txt",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 1, "provider 400 error");
    assert!(!env.workspace.join("failed.txt").exists());

    // stdout stays pure AgentEvent JSON: SessionCreated, Error{fatal}, TurnFinished.
    let events = parse_events(&stdout_of(&output));
    assert!(matches!(
        events.first(),
        Some(AgentEvent::SessionCreated { .. })
    ));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Error { fatal: true, .. })),
        "a provider failure emits a fatal Error event: {events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Error,
                ..
            })
        ),
        "the stream ends with TurnFinished {{ reason: Error }}: {events:?}"
    );
    let stderr = stderr_of(&output);
    assert!(stderr.contains("error:"), "stderr: {stderr}");
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 13. Optional MCP wiring: a failed server warns on stderr and is skipped
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_respects_global_provider_timeouts_once_on_both_adapters() {
    for (stage, frames, openai) in [
        ("headers_ms", 0, true),
        ("headers_ms", 0, false),
        ("stream_idle_ms", 1, false),
    ] {
        let env = TestEnv::new();
        env.write_project_config("ask");
        for (path, limit) in [
            (env.global_config_path(), 500),
            (env.config_path.clone(), 60000),
        ] {
            let original = std::fs::read_to_string(&path).unwrap();
            std::fs::write(
                path,
                format!("{original}\n[provider_timeouts]\n{stage}={limit}\n"),
            )
            .unwrap();
        }
        let (arrived, mut ready) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_frame_gates(
            one_turn_cassette(&env),
            vec![Some((frames, (arrived, gate)))],
        )
        .await;
        env.write_models(server.base_url());
        let mut cmd = env.command(&["run", "hello", "--yes", "--json"]);
        if openai {
            let models = std::fs::read_to_string(&env.models_path).unwrap();
            std::fs::write(
                &env.models_path,
                models.replace("provider = \"anthropic\"", "provider = \"openai\""),
            )
            .unwrap();
            cmd.env("OPENAI_API_KEY", TEST_API_KEY);
        } else {
            cmd.env("ANTHROPIC_API_KEY", TEST_API_KEY);
        }
        let output = tokio::time::timeout(Duration::from_secs(15), run_child(cmd, stage, None))
            .await
            .unwrap();
        assert_exit(&output, 1, stage);
        assert_eq!(ready.try_recv(), Ok(()));
        assert_eq!(server.request_count(), 1);
        let events = parse_events(&stdout_of(&output));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::Error { fatal: true, .. })),
            "{events:?}"
        );
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnStopReason::Error,
                ..
            })
        ));
        let text = format!("{} {}", stdout_of(&output), stderr_of(&output));
        assert!(
            text.contains("Timed out waiting for") && !text.contains(TEST_API_KEY),
            "{stage}: {text}"
        );
        drop(release);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_warns_about_failed_mcp_server_and_still_completes() {
    use std::io::Write as _;

    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    // MCP servers are global-only trust: a broken server must come from the
    // trusted global config to be loaded (project MCP entries are ignored).
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(env.global_config_path())
        .expect("open global config.toml for append");
    writeln!(
        config,
        "\n[mcp.servers.broken]\ntransport = \"stdio\"\ncommand = \"opencode-rs-definitely-missing-mcp-command\"\n"
    )
    .expect("append broken MCP server config");
    drop(config);

    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run with a skipped MCP server");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("warning: MCP server `broken` was skipped"),
        "a failed MCP server must warn on stderr: {stderr}"
    );
    // stdout remains pure event JSON (warnings never leak into --json output).
    let events = parse_events(&stdout_of(&output));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    )));
    let requests = server.recorded_requests();
    assert!(requests.len() >= 4);
    assert_eq!(
        tool_arguments(&requests[0].json()),
        expected_tool_names(),
        "a skipped MCP server contributes no tools"
    );
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// 14. Runtime wiring: explore fallback and runner config knobs
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_explore_fallback_and_runner_config_wiring() {
    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    // No [agents.explore]: the selected model must be the explore fallback.
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\
             compaction_threshold = 0.5\n\
             max_steps_per_turn = 7\n\n\
             [agents.build]\n\
             model = \"{TEST_MODEL}\"\n\n\
             [agents.plan]\n\
             model = \"{TEST_MODEL}\"\n"
        ),
    )
    .expect("write project config without explore model");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp auth.toml");

    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone())
            .with_model(CHEAP_MODEL)
            .with_mode(AgentMode::Plan),
    )
    .await
    .expect("build runtime with --model override");
    assert_eq!(
        runtime.model.id, CHEAP_MODEL,
        "--model overrides the mode model"
    );
    assert_eq!(
        runtime.explore_model.id, CHEAP_MODEL,
        "without a separate explore model the selected model is the explore fallback"
    );
    assert_eq!(runtime.mode, AgentMode::Plan);

    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    assert_eq!(runner.mode(), AgentMode::Plan);
    assert_eq!(runner.config().max_steps_per_turn, 7);
    assert!((runner.config().compaction_threshold - 0.5).abs() < f64::EPSILON);
    assert_eq!(
        runner.config().auto_compaction,
        opencode_core::agent::AutoCompaction::FullContext
    );
    assert!(
        runner.config().subagent.is_some(),
        "the runner registers the explore subagent config"
    );
    assert!(
        runner.config().lsp_client.is_some(),
        "the lazy LSP manager is wired into the runner"
    );
    let runner_tool_names: Vec<&str> = runner
        .config()
        .tools
        .iter()
        .map(|tool| tool.name())
        .collect();
    for builtin in BUILTIN_TOOL_NAMES {
        assert!(
            runner_tool_names.contains(&builtin),
            "runner is missing built-in tool `{builtin}`: {runner_tool_names:?}"
        );
    }
    assert!(runner_tool_names.contains(&"models"));
    assert!(runner_tool_names.contains(&"subagent"));
    runtime.shutdown().await;

    // Without --model the configured default model is selected for explore too.
    let defaulted = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime without --model");
    assert_eq!(defaulted.model.id, TEST_MODEL);
    assert_eq!(defaulted.explore_model.id, TEST_MODEL);
    defaulted.shutdown().await;
}

// ---------------------------------------------------------------------------
// 15. Runtime wiring: General subagent model (T47)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_general_model_wiring_project_override_and_explore_independence() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    paths
        .auth_store()
        .save_api_key("generalprov", "general-test-key")
        .expect("seed temp general provider auth");

    // Global `[agents.general] model` with no project override: the General
    // role uses `general-model` on its own provider, while main, Explore and
    // Automatic titling keep their existing wiring.
    std::fs::create_dir_all(
        env.global_config_path()
            .parent()
            .expect("global config parent"),
    )
    .expect("create global config dir");
    std::fs::write(
        env.global_config_path(),
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.general]\n\
             model = \"general-model\"\n"
        ),
    )
    .expect("write global config with general model");
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.build]\n\
             model = \"{TEST_MODEL}\"\n\n\
             [agents.plan]\n\
             model = \"{TEST_MODEL}\"\n"
        ),
    )
    .expect("write project config without general/explore overrides");

    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime with global general model");
    assert_eq!(runtime.model.id, TEST_MODEL, "main model is unchanged");
    assert_eq!(
        runtime.explore_model.id, CHEAP_MODEL,
        "the global explore override still applies"
    );
    assert_eq!(
        runtime.general_model.id, "general-model",
        "the General role resolves the global [agents.general] model"
    );
    assert!(
        !Arc::ptr_eq(&runtime.general_provider, &runtime.provider),
        "a general model on another provider gets its own adapter with that provider's auth"
    );
    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    assert_eq!(
        runner
            .config()
            .subagent
            .as_ref()
            .map(|subagent| subagent.model.id.as_str()),
        Some(CHEAP_MODEL),
        "Explore wiring is untouched by the general model"
    );
    let general = runner
        .config()
        .general_subagent
        .as_ref()
        .expect("general subagent wiring is registered on the runner");
    assert_eq!(general.model.id, "general-model");
    assert_eq!(
        runner.config().model.id,
        TEST_MODEL,
        "the main runner model stays the chat model"
    );
    assert!(runner
        .config()
        .tools
        .iter()
        .any(|tool| tool.name() == "subagent"));
    runtime.shutdown().await;

    // Project `[agents.general] model` overrides the global value; Explore
    // stays on its own (global) model and the main model is unaffected.
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.build]\n\
             model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.general]\n\
             model = \"{CHEAP_MODEL}\"\n"
        ),
    )
    .expect("write project general override");
    let overridden = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime with project general override");
    assert_eq!(
        overridden.general_model.id, CHEAP_MODEL,
        "the project [agents.general] model wins over the global one"
    );
    assert!(
        Arc::ptr_eq(&overridden.general_provider, &overridden.provider),
        "a general model on the main provider reuses the main adapter"
    );
    assert_eq!(overridden.explore_model.id, CHEAP_MODEL);
    assert_eq!(overridden.model.id, TEST_MODEL);
    overridden.shutdown().await;

    // Automatic: no `[agents.general]` in either layer falls back to the chat
    // model and the main provider.
    std::fs::write(
        env.global_config_path(),
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n[agents.explore]\nmodel = \"{CHEAP_MODEL}\"\n"
        ),
    )
    .expect("rewrite global config without general model");
    std::fs::write(
        &env.config_path,
        format!("default_model = \"{TEST_MODEL}\"\n"),
    )
    .expect("rewrite project config without general model");
    let automatic = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime with Automatic general model");
    assert_eq!(
        automatic.general_model.id, TEST_MODEL,
        "Automatic General follows the selected chat model"
    );
    assert!(
        Arc::ptr_eq(&automatic.general_provider, &automatic.provider),
        "Automatic General reuses the chat provider"
    );
    assert_eq!(automatic.explore_model.id, CHEAP_MODEL);
    automatic.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_general_model_falls_back_on_unknown_model_and_missing_key() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    std::fs::create_dir_all(
        env.global_config_path()
            .parent()
            .expect("global config parent"),
    )
    .expect("create global config dir");
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n"
        ),
    )
    .expect("write project config with explore model");

    // Unknown model: startup logs a warning and falls back to the chat model;
    // Explore keeps its own override and startup is never blocked.
    std::fs::write(
        env.global_config_path(),
        "default_model = \"test-model\"\n\n[agents.general]\nmodel = \"removed-model\"\n",
    )
    .expect("write unknown general model");
    let unknown = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("unknown general model must not block startup");
    assert_eq!(
        unknown.general_model.id, TEST_MODEL,
        "an unknown general model falls back to the chat model"
    );
    assert!(Arc::ptr_eq(&unknown.general_provider, &unknown.provider));
    assert_eq!(
        unknown.explore_model.id, CHEAP_MODEL,
        "the Explore override is unaffected by a bad general model"
    );
    unknown.shutdown().await;

    // Known model whose provider has no key yet: startup succeeds and General
    // falls back to the chat model until that provider is connected.
    std::fs::write(
        env.global_config_path(),
        "default_model = \"test-model\"\n\n[agents.general]\nmodel = \"general-model\"\n",
    )
    .expect("write keyless general model");
    let missing_key = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("missing general provider key must not block startup");
    assert_eq!(
        missing_key.general_model.id, TEST_MODEL,
        "a general model without a provider key falls back to the chat model"
    );
    assert!(Arc::ptr_eq(
        &missing_key.general_provider,
        &missing_key.provider
    ));
    assert_eq!(missing_key.explore_model.id, CHEAP_MODEL);
    missing_key.shutdown().await;
}

// ---------------------------------------------------------------------------
// 16. Runtime wiring: custom subagents (T52)
// ---------------------------------------------------------------------------

fn write_agent_file(dir: &std::path::Path, file_name: &str, content: &str) {
    std::fs::create_dir_all(dir).expect("create agents dir");
    std::fs::write(dir.join(file_name), content).expect("write agent markdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_custom_agents_load_resolve_models_project_override_and_runner_wiring() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    paths
        .auth_store()
        .save_api_key("generalprov", "general-test-key")
        .expect("seed temp general provider auth");

    // Main/Explore/General role models are configured as usual; custom agents
    // must not disturb them.
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.general]\n\
             model = \"general-model\"\n"
        ),
    )
    .expect("write project config");

    let project_agents = env.workspace.join(".opencode").join("agents");
    let project_alias = env.workspace.join(".opencode").join("agent");
    let global_agents = env.config_home.join("opencode-rs").join("agents");

    // Project `reviewer` overrides the global definition of the same name:
    // its prompt body, description, model, tools, temperature and steps win.
    write_agent_file(
        &global_agents,
        "reviewer.md",
        "---\ndescription: Global reviewer\nmodel: test-cheap\ntools: read\n---\nGLOBAL REVIEW PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "reviewer.md",
        "---\ndescription: Project reviewer\nmodel: general-model\ntools: read, glob, grep\ntemperature: 0.3\nsteps: 5\n---\nPROJECT REVIEW PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "plain.md",
        "---\ndescription: Plain automatic agent\n---\nPLAIN PROMPT\n",
    );
    write_agent_file(
        &global_agents,
        "global-only.md",
        "---\ndescription: Global only agent\n---\nGLOBAL ONLY PROMPT\n",
    );
    // The `.opencode/agent/` alias spelling is loaded too.
    write_agent_file(
        &project_alias,
        "alias-only.md",
        "---\ndescription: Alias agent\n---\nALIAS PROMPT\n",
    );

    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime with custom agents");
    assert!(
        runtime.loaded.custom_agent_notices.is_empty(),
        "unexpected notices: {:?}",
        runtime.loaded.custom_agent_notices
    );
    assert_eq!(
        runtime.model.id, TEST_MODEL,
        "custom agents never change the chat model"
    );
    assert_eq!(
        runtime.explore_model.id, CHEAP_MODEL,
        "the Explore role model is unaffected"
    );
    assert_eq!(
        runtime.general_model.id, "general-model",
        "the General role model is unaffected"
    );

    let names: Vec<&str> = runtime
        .custom_agents
        .iter()
        .map(|custom| custom.definition.name.as_str())
        .collect();
    assert_eq!(names, ["alias-only", "global-only", "plain", "reviewer"]);

    let reviewer = runtime
        .custom_agents
        .iter()
        .find(|custom| custom.definition.name == "reviewer")
        .expect("reviewer resolved");
    assert_eq!(reviewer.definition.scope, ConfigScope::Project);
    assert_eq!(reviewer.definition.description, "Project reviewer");
    assert_eq!(reviewer.definition.body, "PROJECT REVIEW PROMPT");
    assert_eq!(reviewer.definition.model.as_deref(), Some("general-model"));
    assert_eq!(
        reviewer.definition.tools,
        CustomAgentToolPolicy::Allow(vec![
            "read".to_owned(),
            "glob".to_owned(),
            "grep".to_owned()
        ])
    );
    assert_eq!(reviewer.definition.temperature, Some(0.3));
    assert_eq!(reviewer.definition.max_steps_per_turn, Some(5));
    assert_eq!(
        reviewer.model.id, "general-model",
        "the custom model override resolves to its catalog model"
    );
    assert!(
        !Arc::ptr_eq(&reviewer.provider, &runtime.provider)
            && !Arc::ptr_eq(&reviewer.provider, &runtime.explore_provider),
        "a custom model on another provider gets its own authenticated adapter"
    );

    let plain = runtime
        .custom_agents
        .iter()
        .find(|custom| custom.definition.name == "plain")
        .expect("plain resolved");
    assert_eq!(
        plain.model.id, TEST_MODEL,
        "missing custom model is Automatic"
    );
    assert!(Arc::ptr_eq(&plain.provider, &runtime.provider));
    assert_eq!(plain.definition.tools, CustomAgentToolPolicy::Inherit);
    assert_eq!(plain.definition.temperature, None);

    let global_only = runtime
        .custom_agents
        .iter()
        .find(|custom| custom.definition.name == "global-only")
        .expect("global-only resolved");
    assert_eq!(global_only.definition.scope, ConfigScope::Global);
    assert_eq!(global_only.model.id, TEST_MODEL);
    assert!(Arc::ptr_eq(&global_only.provider, &runtime.provider));

    let alias_only = runtime
        .custom_agents
        .iter()
        .find(|custom| custom.definition.name == "alias-only")
        .expect("alias-only resolved");
    assert_eq!(alias_only.definition.scope, ConfigScope::Project);

    // The runner gets the custom wiring (prompt body, resolved model, tools,
    // temperature, steps) without disturbing Explore/General.
    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    let subagent = runner.config().subagent.as_ref().expect("explore wiring");
    assert_eq!(subagent.model.id, CHEAP_MODEL);
    let general = runner
        .config()
        .general_subagent
        .as_ref()
        .expect("general wiring");
    assert_eq!(general.model.id, "general-model");
    let wired: Vec<&str> = runner
        .config()
        .custom_subagents
        .iter()
        .map(|custom| custom.name.as_str())
        .collect();
    assert_eq!(wired, ["alias-only", "global-only", "plain", "reviewer"]);
    let wired_reviewer = runner
        .config()
        .custom_subagents
        .iter()
        .find(|custom| custom.name == "reviewer")
        .expect("wired reviewer");
    assert_eq!(wired_reviewer.system_prompt, "PROJECT REVIEW PROMPT");
    assert_eq!(wired_reviewer.model.id, "general-model");
    assert_eq!(
        wired_reviewer.tools,
        CustomSubagentTools::Allow(vec![
            "read".to_owned(),
            "glob".to_owned(),
            "grep".to_owned()
        ])
    );
    assert_eq!(wired_reviewer.temperature, Some(0.3));
    assert_eq!(wired_reviewer.max_steps_per_turn, Some(5));
    let wired_plain = runner
        .config()
        .custom_subagents
        .iter()
        .find(|custom| custom.name == "plain")
        .expect("wired plain");
    assert_eq!(wired_plain.system_prompt, "PLAIN PROMPT");
    assert_eq!(wired_plain.tools, CustomSubagentTools::All);
    assert_eq!(wired_plain.max_steps_per_turn, None);
    assert_eq!(wired_plain.temperature, None);

    // The subagent tool schema advertises both built-ins plus all custom names
    // (sorted) and describes each custom agent for the model.
    let subagent_tool = runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == "subagent")
        .expect("subagent tool registered");
    let definition = subagent_tool.definition();
    assert_eq!(
        definition.parameters["properties"]["agent"]["enum"],
        serde_json::json!([
            "explore",
            "general",
            "alias-only",
            "global-only",
            "plain",
            "reviewer"
        ])
    );
    assert!(
        definition
            .description
            .contains("`reviewer` — Project reviewer"),
        "custom descriptions are listed: {}",
        definition.description
    );
    assert!(definition
        .description
        .contains("`global-only` — Global only agent"));
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_custom_agent_models_fall_back_to_automatic_on_unknown_model_and_missing_key() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    // Only the Anthropic key is available: `generalprov` stays keyless.
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n"
        ),
    )
    .expect("write project config");

    let project_agents = env.workspace.join(".opencode").join("agents");
    write_agent_file(
        &project_agents,
        "unknown.md",
        "---\ndescription: Unknown model\nmodel: removed-model\n---\nUNKNOWN PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "keyless.md",
        "---\ndescription: Keyless provider\nmodel: general-model\n---\nKEYLESS PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "cheap.md",
        "---\ndescription: Cheap model\nmodel: test-cheap\n---\nCHEAP PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "automatic.md",
        "---\ndescription: Automatic\n---\nAUTOMATIC PROMPT\n",
    );

    // Neither a stale model id nor a provider without a key blocks startup.
    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("bad custom models must not block startup");
    let find = |name: &str| {
        runtime
            .custom_agents
            .iter()
            .find(|custom| custom.definition.name == name)
            .unwrap_or_else(|| panic!("custom agent `{name}` loaded"))
    };

    assert_eq!(find("unknown").model.id, TEST_MODEL);
    assert!(
        Arc::ptr_eq(&find("unknown").provider, &runtime.provider),
        "an unknown custom model falls back to Automatic (the chat model/provider)"
    );
    assert_eq!(find("keyless").model.id, TEST_MODEL);
    assert!(
        Arc::ptr_eq(&find("keyless").provider, &runtime.provider),
        "a custom model without a provider key falls back to Automatic"
    );
    assert_eq!(find("cheap").model.id, CHEAP_MODEL);
    assert!(
        Arc::ptr_eq(&find("cheap").provider, &runtime.provider),
        "a known custom model on the chat provider reuses it"
    );
    assert_eq!(find("automatic").model.id, TEST_MODEL);
    assert_eq!(
        runtime.explore_model.id, CHEAP_MODEL,
        "custom model problems never change the Explore role"
    );
    assert_eq!(
        runtime.general_model.id, TEST_MODEL,
        "general stays Automatic without [agents.general]"
    );
    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// 17. Runtime wiring: custom primary agents (T65)
// ---------------------------------------------------------------------------

fn tool_names(runner: &opencode_core::agent::AgentRunner) -> Vec<String> {
    let mut names: Vec<String> = runner
        .config()
        .tools
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_custom_primary_runner_uses_prompt_tools_model_temperature_and_steps() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    paths
        .auth_store()
        .save_api_key("generalprov", "general-test-key")
        .expect("seed temp general provider auth");
    std::fs::write(
        &env.config_path,
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n\
             [agents.explore]\n\
             model = \"{CHEAP_MODEL}\"\n\n\
             [agents.general]\n\
             model = \"general-model\"\n"
        ),
    )
    .expect("write project config");
    // Layered AGENTS.md instructions must stay LAST in the custom primary
    // prompt; a project skill listing must stay in the composition before it.
    std::fs::write(
        env.workspace.join("AGENTS.md"),
        "PROJECT_AGENTS_MARKER_LAST\n",
    )
    .expect("write AGENTS.md");
    let skill_dir = env
        .workspace
        .join(".opencode")
        .join("skills")
        .join("review");
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: Review helper\ndescription: Reviews diffs\n---\nSkill body.\n",
    )
    .expect("write SKILL.md");

    let project_agents = env.workspace.join(".opencode").join("agents");
    write_agent_file(
        &project_agents,
        "coach.md",
        "---\ndescription: Coach\nmode: primary\nmodel: general-model\ntools: read, glob, subagent\ntemperature: 0.4\nsteps: 4\n---\nCOACH PROMPT BODY\n",
    );
    write_agent_file(
        &project_agents,
        "readonly.md",
        "---\ndescription: Read only\nmode: primary\ntools: read, glob\n---\nREADONLY PROMPT BODY\n",
    );
    write_agent_file(
        &project_agents,
        "helper.md",
        "---\ndescription: Helper\nmode: all\n---\nHELPER PROMPT BODY\n",
    );
    write_agent_file(
        &project_agents,
        "reviewer.md",
        "---\ndescription: Reviewer\nmode: subagent\n---\nREVIEWER PROMPT BODY\n",
    );
    write_agent_file(
        &project_agents,
        "deny.md",
        "---\ndescription: Deny tools\nmode: primary\ntools:\n  write: false\n  bash: false\n  subagent: false\n---\nDENY PROMPT BODY\n",
    );

    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build runtime with custom primary agents");
    assert!(runtime.loaded.custom_agent_notices.is_empty());

    // Selectable primary agents: `primary` + `all`, never `subagent`-only. The
    // subagent tool target list is the complement.
    let primaries: Vec<&str> = runtime
        .primary_agents()
        .iter()
        .map(|custom| custom.definition.name.as_str())
        .collect();
    assert_eq!(primaries, ["coach", "deny", "helper", "readonly"]);
    assert!(runtime.custom_primary_agent("coach").is_some());
    assert!(runtime.custom_primary_agent("helper").is_some());
    assert!(
        runtime.custom_primary_agent("reviewer").is_none(),
        "subagent-only definitions are not selectable as main chat agents"
    );
    assert_eq!(
        runtime
            .custom_primary_agent("coach")
            .map(|c| c.definition.mode),
        Some(CustomAgentMode::Primary)
    );
    assert_eq!(
        runtime
            .custom_primary_agent("helper")
            .map(|c| c.definition.mode),
        Some(CustomAgentMode::All)
    );
    assert_eq!(
        runtime.effective_model_for_agent("coach").id,
        "general-model"
    );
    assert_eq!(runtime.effective_model_for_agent("build").id, TEST_MODEL);
    assert_eq!(runtime.effective_model_for_agent("unknown").id, TEST_MODEL);
    assert_eq!(
        runtime.model.id, TEST_MODEL,
        "custom primary definitions never change the Build chat model"
    );

    let session = runtime.create_session().expect("create session");
    let coach = runtime
        .custom_primary_agent("coach")
        .expect("coach resolved")
        .clone();
    let runner = runtime.runner_for_agent(&session, Some("coach"));
    let config = runner.config();
    assert_eq!(
        config.model.id, "general-model",
        "model override is effective"
    );
    assert!(
        Arc::ptr_eq(&config.provider, &coach.provider),
        "the override's dedicated authenticated provider is used"
    );
    assert!(!Arc::ptr_eq(&config.provider, &runtime.provider));
    assert_eq!(config.temperature, Some(0.4));
    assert_eq!(config.max_steps_per_turn, 4);
    assert_eq!(config.mode, AgentMode::Build);
    let names = tool_names(&runner);
    for expected in ["subagent", "read", "glob"] {
        assert!(
            names.iter().any(|name| name == expected),
            "coach keeps `{expected}`: {names:?}"
        );
    }
    for excluded in [
        "write",
        "edit",
        "apply_patch",
        "bash",
        "webfetch",
        "websearch",
        "todowrite",
        "skill",
    ] {
        assert!(
            !names.iter().any(|name| name == excluded),
            "coach allowlist excludes `{excluded}` (skills filter like built-ins): {names:?}"
        );
    }
    // Prompt composition: model-optimized base → skills → custom body → AGENTS last.
    let prompt = &config.system_prompt;
    assert!(prompt.contains("COACH PROMPT BODY"), "custom body present");
    assert!(
        prompt.contains("PROJECT_AGENTS_MARKER_LAST"),
        "AGENTS present"
    );
    assert!(
        prompt.ends_with("PROJECT_AGENTS_MARKER_LAST"),
        "AGENTS stays last: {prompt:?}"
    );
    let base_line = runtime
        .loaded
        .system_prompt
        .content
        .lines()
        .find(|line| !line.trim().is_empty())
        .expect("base prompt line");
    let base_at = prompt.find(base_line).expect("base prompt present");
    let skills_at = prompt
        .find("Available skills")
        .expect("skills listing present");
    assert!(prompt.contains("<id>review</id>"));
    assert!(prompt.contains("<description>Reviews diffs</description>"));
    assert!(prompt.contains("skill loader is unavailable"));
    assert!(!prompt.contains("Always call the `skill` tool"));
    assert!(!prompt.contains("Skill body."));
    let body_at = prompt.find("COACH PROMPT BODY").expect("body present");
    let agents_at = prompt
        .find("PROJECT_AGENTS_MARKER_LAST")
        .expect("AGENTS present");
    assert!(
        base_at < skills_at && skills_at < body_at && body_at < agents_at,
        "prompt order base < skills < custom body < AGENTS (base {base_at}, skills {skills_at}, body {body_at}, agents {agents_at})"
    );
    // Explore/General/custom-subagent wiring is untouched; primary-only
    // definitions are excluded from the subagent tool enum (`subagent` + `all` only).
    assert_eq!(
        config.subagent.as_ref().expect("explore").model.id,
        CHEAP_MODEL
    );
    assert_eq!(
        config.general_subagent.as_ref().expect("general").model.id,
        "general-model"
    );
    let subagents: Vec<&str> = config
        .custom_subagents
        .iter()
        .map(|custom| custom.name.as_str())
        .collect();
    assert_eq!(subagents, ["helper", "reviewer"]);

    // Read-only primary: no subagent tool, allowlisted main tools only, default
    // steps/temperature, while Explore/General/subagent wiring stays configured.
    let readonly = runtime.runner_for_agent(&session, Some("readonly"));
    let readonly_config = readonly.config();
    assert_eq!(readonly_config.model.id, TEST_MODEL);
    assert!(Arc::ptr_eq(&readonly_config.provider, &runtime.provider));
    assert_eq!(readonly_config.temperature, None);
    assert_eq!(
        readonly_config.max_steps_per_turn,
        runtime.loaded.config.max_steps_per_turn
    );
    assert_eq!(tool_names(&readonly), ["glob", "read"]);
    assert!(readonly_config.subagent.is_some());
    assert!(readonly_config.general_subagent.is_some());
    assert_eq!(
        readonly_config.custom_subagents.len(),
        2,
        "subagent wiring still exists even when the main toolset hides the tool"
    );
    assert!(readonly_config
        .system_prompt
        .contains("READONLY PROMPT BODY"));
    assert!(readonly_config
        .system_prompt
        .ends_with("PROJECT_AGENTS_MARKER_LAST"));

    // `all` primary: Automatic model keeps the full main toolset incl. the
    // skill loader (skills loaded) and the subagent tool.
    let helper = runtime.runner_for_agent(&session, Some("helper"));
    assert_eq!(helper.config().model.id, TEST_MODEL);
    assert!(Arc::ptr_eq(&helper.config().provider, &runtime.provider));
    assert!(helper.config().system_prompt.contains("HELPER PROMPT BODY"));
    let helper_tools = tool_names(&helper);
    for expected in [
        "subagent",
        "read",
        "write",
        "edit",
        "bash",
        "todowrite",
        "skill",
    ] {
        assert!(
            helper_tools.iter().any(|name| name == expected),
            "helper keeps `{expected}` (incl. skills and subagent): {helper_tools:?}"
        );
    }

    // Deny-map primary: removes the named tools AND the subagent tool; every
    // other live main tool (including the skill loader) stays advertised and
    // the child wiring for Explore/General/custom subagents stays configured.
    let deny = runtime.runner_for_agent(&session, Some("deny"));
    let deny_tools = tool_names(&deny);
    for excluded in ["write", "bash", "subagent"] {
        assert!(
            !deny_tools.iter().any(|name| name == excluded),
            "deny map removes `{excluded}`: {deny_tools:?}"
        );
    }
    for expected in ["read", "edit", "glob", "grep", "skill"] {
        assert!(
            deny_tools.iter().any(|name| name == expected),
            "deny map keeps `{expected}`: {deny_tools:?}"
        );
    }
    assert!(deny.config().subagent.is_some());
    assert!(deny.config().general_subagent.is_some());
    assert_eq!(deny.config().custom_subagents.len(), 2);
    assert!(deny.config().system_prompt.contains("DENY PROMPT BODY"));
    assert!(deny
        .config()
        .system_prompt
        .ends_with("PROJECT_AGENTS_MARKER_LAST"));

    // Build (`runner_for` / None / a subagent-only id) is unchanged.
    let build = runtime.runner_for(&session);
    assert_eq!(build.config().model.id, TEST_MODEL);
    assert_eq!(build.config().system_prompt, runtime.system_prompt);
    assert_eq!(build.config().temperature, None);
    assert!(Arc::ptr_eq(&build.config().provider, &runtime.provider));
    let as_build = runtime.runner_for_agent(&session, Some("reviewer"));
    assert_eq!(as_build.config().system_prompt, runtime.system_prompt);
    assert_eq!(as_build.config().model.id, TEST_MODEL);
    assert_eq!(
        as_build.config().custom_subagents.len(),
        2,
        "Build advertises only subagent/all definitions"
    );
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_custom_primary_model_override_falls_back_to_automatic_and_stays_selectable() {
    let env = TestEnv::new();
    env.write_models_with_general_provider("http://127.0.0.1:9", "http://127.0.0.1:8");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    // Only the Anthropic key exists: `generalprov` is keyless.
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");
    std::fs::write(
        &env.config_path,
        format!("default_model = \"{TEST_MODEL}\"\n"),
    )
    .expect("write project config");
    let project_agents = env.workspace.join(".opencode").join("agents");
    write_agent_file(
        &project_agents,
        "fallback.md",
        "---\ndescription: Fallback\nmode: primary\nmodel: removed-model\ntools: read\n---\nFALLBACK PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "keyless.md",
        "---\ndescription: Keyless\nmode: primary\nmodel: general-model\n---\nKEYLESS PROMPT\n",
    );
    write_agent_file(
        &project_agents,
        "auto.md",
        "---\ndescription: Auto\nmode: primary\n---\nAUTO PROMPT\n",
    );

    // Unknown model / missing provider key never block startup; primary agents
    // remain selectable and fall back to Automatic (the chat model/provider).
    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("bad custom primary models must not block startup");
    let primaries: Vec<&str> = runtime
        .primary_agents()
        .iter()
        .map(|custom| custom.definition.name.as_str())
        .collect();
    assert_eq!(primaries, ["auto", "fallback", "keyless"]);
    for name in ["fallback", "keyless", "auto"] {
        let resolved = runtime
            .custom_primary_agent(name)
            .unwrap_or_else(|| panic!("`{name}` resolved"));
        assert_eq!(
            resolved.model.id, TEST_MODEL,
            "`{name}` falls back to Automatic"
        );
        assert!(
            Arc::ptr_eq(&resolved.provider, &runtime.provider),
            "`{name}` falls back to the chat provider"
        );
    }
    let session = runtime.create_session().expect("create session");
    let fallback = runtime.runner_for_agent(&session, Some("fallback"));
    assert_eq!(fallback.config().model.id, TEST_MODEL);
    assert!(fallback.config().system_prompt.contains("FALLBACK PROMPT"));
    // A read-only allowlist still hides the subagent tool on the fallback runner.
    assert_eq!(tool_names(&fallback), ["read"]);
    let keyless = runtime.runner_for_agent(&session, Some("keyless"));
    assert!(keyless.config().system_prompt.contains("KEYLESS PROMPT"));
    assert_eq!(keyless.config().model.id, TEST_MODEL);
    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// 17. Runtime wiring: per-agent permission maps (T85)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_custom_agent_permission_maps_apply_to_primary_and_custom_subagent_requesters() {
    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed temp anthropic auth");

    // Base engine: read/shell allowed, edit explicitly denied.
    std::fs::create_dir_all(
        env.global_config_path()
            .parent()
            .expect("global config parent"),
    )
    .expect("create global config dir");
    std::fs::write(
        env.global_config_path(),
        format!(
            "default_model = \"{TEST_MODEL}\"\n\n[permissions]\nread = \"allow\"\nedit = \"deny\"\nshell = \"allow\"\n"
        ),
    )
    .expect("write global config with base permissions");

    let project_agents = env.workspace.join(".opencode").join("agents");
    let global_agents = env.config_home.join("opencode-rs").join("agents");

    // Project primary: `edit: allow` and `echo *: allow` are widening attempts
    // and must be dropped; `rm *: deny` and `*: ask` narrow the base engine.
    write_agent_file(
        &project_agents,
        "narrow.md",
        "---\ndescription: Narrow project agent\nmode: primary\ntools: read, write, bash\npermission:\n  edit: allow\n  bash:\n    \"echo *\": allow\n    \"rm *\": deny\n    \"*\": ask\n---\nNARROW PROMPT\n",
    );
    // Global custom subagent: trusted, may allow edit even though the parent
    // primary's map denies edit.
    write_agent_file(
        &global_agents,
        "helper.md",
        "---\ndescription: Helper subagent\nmode: subagent\ntools: read, write\npermission:\n  edit: allow\n---\nHELPER PROMPT\n",
    );
    // Project custom subagent: edit deny (narrows the base deny further).
    write_agent_file(
        &project_agents,
        "restricted.md",
        "---\ndescription: Restricted subagent\nmode: subagent\ntools: read, write\npermission:\n  edit: deny\n---\nRESTRICTED PROMPT\n",
    );

    let runtime = Runtime::build(
        RuntimeOptions::new(env.workspace.clone())
            .with_paths(paths.clone())
            .with_state_root(env.state_home.clone())
            .with_permission_mode(PermissionMode::Interactive),
    )
    .await
    .expect("build runtime with agent permission maps");
    assert_eq!(
        runtime.loaded.custom_agent_notices.len(),
        2,
        "only the two dropped project-allow notices are expected: {:?}",
        runtime.loaded.custom_agent_notices
    );
    let narrow = runtime
        .custom_agents
        .iter()
        .find(|custom| custom.definition.name == "narrow")
        .expect("narrow resolved");
    assert_eq!(
        narrow
            .definition
            .permissions
            .iter()
            .filter(|rule| rule.effect == PermissionEffect::Allow)
            .count(),
        0,
        "project allows are dropped at load"
    );
    assert!(runtime
        .loaded
        .custom_agent_notices
        .iter()
        .any(|notice| notice.contains("ignored project `permission.edit: allow`")));
    assert!(
        runtime
            .loaded
            .custom_agent_notices
            .iter()
            .any(|notice| notice
                .contains("ignored project `permission.bash` allow rule for `echo *`"))
    );

    let session = runtime.create_session().expect("create session");
    let request = |action: PermissionAction, target: &str| PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session.id,
        action,
        target: target.to_owned(),
        description: None,
    };

    // --- selected custom primary: own map on top of the base engine ---------
    let runner = runtime.runner_for_agent(&session, Some("narrow"));
    let primary_requester = Arc::clone(&runner.config().permission_requester);
    assert!(!runtime.permission_tracker.is_denied(), "fresh tracker");

    // Project `edit: allow` dropped -> base edit deny -> Deny, tracker records.
    assert_eq!(
        primary_requester
            .request(request(PermissionAction::Edit, "src/lib.rs"))
            .await
            .expect("deny resolves"),
        PermissionDecision::Deny
    );
    assert!(
        runtime.permission_tracker.is_denied(),
        "agent-caused denials reach the shared tracker"
    );
    // Project `rm *: deny` -> Deny without a prompt.
    assert_eq!(
        primary_requester
            .request(request(PermissionAction::Shell, "rm -rf target"))
            .await
            .expect("deny resolves"),
        PermissionDecision::Deny
    );
    // No project rule for read -> base allow, no prompt.
    assert_eq!(
        primary_requester
            .request(request(PermissionAction::Read, "README.md"))
            .await
            .expect("allow resolves"),
        PermissionDecision::Allow
    );

    // Project `echo *: allow` dropped, `*: ask` remains -> prompt even though
    // the base shell rule allows. The prompt uses the shared engine queue and
    // is answerable through `runtime.permission_engine.respond`.
    let mut events = runtime.events.subscribe();
    let echo = request(PermissionAction::Shell, "echo hi");
    let echo_id = echo.id;
    let pending = {
        let requester = Arc::clone(&primary_requester);
        tokio::spawn(async move { requester.request(echo).await })
    };
    let shown = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.expect("event") {
                AgentEvent::PermissionRequested { request } => return request,
                _ => continue,
            }
        }
    })
    .await
    .expect("agent ask publishes PermissionRequested");
    assert_eq!(shown.id, echo_id);
    assert_eq!(shown.action, PermissionAction::Shell);
    assert_eq!(shown.target, "echo hi");
    assert!(
        runtime
            .permission_engine
            .respond(echo_id, PermissionDecision::Allow)
            .await,
        "the shared engine accepts the answer"
    );
    assert_eq!(
        pending.await.expect("join").expect("answered"),
        PermissionDecision::Allow
    );

    // --- Build (non-custom) keeps the base requester -------------------------
    let build = runtime.runner_for(&session);
    let build_requester = Arc::clone(&build.config().permission_requester);
    assert_eq!(
        build_requester
            .request(request(PermissionAction::Edit, "src/lib.rs"))
            .await
            .expect("base deny"),
        PermissionDecision::Deny
    );
    assert_eq!(
        build_requester
            .request(request(PermissionAction::Shell, "echo base"))
            .await
            .expect("base shell allow"),
        PermissionDecision::Allow,
        "Build has no agent map: base shell allow stays silent"
    );

    // --- custom subagents carry their own requester --------------------------
    let helper = runner
        .config()
        .custom_subagents
        .iter()
        .find(|custom| custom.name == "helper")
        .expect("helper wired");
    let helper_requester = helper
        .permission_requester
        .clone()
        .expect("helper has its own per-agent requester");
    // Parent `narrow` denies edit, but the child helper's own map allows edit:
    // the child must use its own map, not the parent's.
    assert_eq!(
        helper_requester
            .request(request(PermissionAction::Edit, "child.txt"))
            .await
            .expect("child allow"),
        PermissionDecision::Allow
    );
    // No helper rule for shell -> base shell allow.
    assert_eq!(
        helper_requester
            .request(request(PermissionAction::Shell, "echo child"))
            .await
            .expect("child base allow"),
        PermissionDecision::Allow
    );
    let restricted = runner
        .config()
        .custom_subagents
        .iter()
        .find(|custom| custom.name == "restricted")
        .expect("restricted wired");
    let restricted_requester = restricted
        .permission_requester
        .clone()
        .expect("restricted has its own per-agent requester");
    assert_eq!(
        restricted_requester
            .request(request(PermissionAction::Edit, "child.txt"))
            .await
            .expect("child deny"),
        PermissionDecision::Deny
    );
    // The child requesters are distinct from the parent's requester (not the
    // selected primary's map).
    assert!(
        !Arc::ptr_eq(&helper_requester, &primary_requester),
        "custom subagent requester is not the parent primary requester"
    );

    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// T101: headless `run --json` never exposes the interactive `question` tool
// ---------------------------------------------------------------------------

/// Two-turn cassette: the model calls the TUI-only `question` tool, then (after
/// the ordinary unknown-tool error result) answers in text.
fn write_question_headless_cassette(path: &std::path::Path) {
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let tool_frames = vec![
        event(
            "message_start",
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_question",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 20, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_cli_question",
                    "name": "question",
                    "input": {}
                }
            }),
        ),
        event(
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": "{\"questions\":[{\"question\":\"Pick one?\",\"header\":\"Pick\",\"options\":[{\"label\":\"A\"}]}]}"
                }
            }),
        ),
        event(
            "content_block_stop",
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 9}
            }),
        ),
        event("message_stop", serde_json::json!({"type": "message_stop"})),
    ];
    let text_frames = vec![
        event(
            "message_start",
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_question_final",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 30, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ),
        event(
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "Headless continued without a question UI."}
            }),
        ),
        event(
            "content_block_stop",
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 5}
            }),
        ),
        event("message_stop", serde_json::json!({"type": "message_stop"})),
    ];
    let tool_turn = serde_json::json!({"status": 200, "headers": {}, "sse_frames": tool_frames});
    let text_turn = serde_json::json!({"status": 200, "headers": {}, "sse_frames": text_frames});
    std::fs::write(path, format!("{tool_turn}\n{text_turn}\n"))
        .expect("write headless question cassette");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_json_headless_never_registers_the_question_tool() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let cassette = env.root.path().join("question_headless_cassette.jsonl");
    write_question_headless_cassette(&cassette);
    let server = MockCassetteServer::start(&cassette).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &["run", "ask me a question", "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run --json with a scripted question call");

    // The headless request never advertises the interactive question tool.
    // A detached title-generation call may race the assertion (T19) and is not
    // part of the turn; only the scripted turn requests are inspected here.
    let all_requests = server.recorded_requests();
    let requests: Vec<&support::RecordedRequest> = all_requests
        .iter()
        .filter(|request| !request.body.contains("You create short titles"))
        .collect();
    assert_eq!(
        requests.len(),
        2,
        "scripted question call + final text step (no hang, no UI wait)"
    );
    for request in &requests {
        let body = request.json();
        let names: Vec<&str> = body["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(
            !names.contains(&"question"),
            "headless run must not advertise question: {names:?}"
        );
    }

    // The scripted call is the ordinary unknown-tool error; the turn completes.
    let events = parse_events(&stdout_of(&output));
    let completed: Vec<(String, bool, String)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                call_id,
                name,
                output,
                is_error,
                ..
            } if name == "question" => Some((call_id.clone(), *is_error, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed.len(),
        1,
        "one question tool call completed: {events:?}"
    );
    assert_eq!(completed[0].0, "toolu_cli_question");
    assert!(completed[0].1, "headless question call is an error result");
    assert!(
        completed[0].2.contains("Unknown tool: question"),
        "{}",
        completed[0].2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    )));
    let second = &requests[1].body;
    assert!(
        second.contains("Unknown tool: question"),
        "second request missing the unknown-tool result: {second}"
    );
    assert!(!second.contains("User has answered your questions"));
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// T111: headless `run --json` never exposes the interactive `request_secret` tool
// ---------------------------------------------------------------------------

/// Two-turn cassette: the model calls the interactive-only `request_secret`
/// tool, then (after the ordinary unknown-tool error result) answers in text.
fn write_request_secret_headless_cassette(path: &std::path::Path) {
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let tool_frames = vec![
        event(
            "message_start",
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_secret",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 20, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_cli_secret",
                    "name": "request_secret",
                    "input": {}
                }
            }),
        ),
        event(
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": "{\"name\":\"T111_HEADLESS_TOKEN\",\"reason\":\"needed for the headless check\",\"scope\":\"project\"}"
                }
            }),
        ),
        event(
            "content_block_stop",
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 9}
            }),
        ),
        event("message_stop", serde_json::json!({"type": "message_stop"})),
    ];
    let text_frames = vec![
        event(
            "message_start",
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_cli_secret_final",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 30, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            serde_json::json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ),
        event(
            "content_block_delta",
            serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "Headless continued without a secret prompt."}
            }),
        ),
        event(
            "content_block_stop",
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 5}
            }),
        ),
        event("message_stop", serde_json::json!({"type": "message_stop"})),
    ];
    let tool_turn = serde_json::json!({"status": 200, "headers": {}, "sse_frames": tool_frames});
    let text_turn = serde_json::json!({"status": 200, "headers": {}, "sse_frames": text_frames});
    std::fs::write(path, format!("{tool_turn}\n{text_turn}\n"))
        .expect("write headless request_secret cassette");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_json_headless_never_registers_the_request_secret_tool() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let cassette = env
        .root
        .path()
        .join("request_secret_headless_cassette.jsonl");
    write_request_secret_headless_cassette(&cassette);
    let server = MockCassetteServer::start(&cassette).await;
    env.write_models(server.base_url());

    let output = env
        .run_cli(
            &["run", "ask me for a secret", "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "run --json with a scripted request_secret call");

    // The headless request never advertises the interactive tool (neither
    // request_secret nor question); no prompt can block the run. A detached
    // title-generation call may race the assertion (T19) and is not part of
    // the scripted turn; only the turn requests are inspected here.
    let all_requests = server.recorded_requests();
    let requests: Vec<&support::RecordedRequest> = all_requests
        .iter()
        .filter(|request| !request.body.contains("You create short titles"))
        .collect();
    assert_eq!(
        requests.len(),
        2,
        "scripted request_secret call + final text step (no hang, no UI wait)"
    );
    for request in &requests {
        let body = request.json();
        let names: Vec<&str> = body["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(
            !names.contains(&"request_secret"),
            "headless run must not advertise request_secret: {names:?}"
        );
        assert!(
            !names.contains(&"question"),
            "headless run must not advertise question: {names:?}"
        );
    }

    // The scripted call is the ordinary unknown-tool error; the turn completes.
    let events = parse_events(&stdout_of(&output));
    let completed: Vec<(String, bool, String)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                call_id,
                name,
                output,
                is_error,
                ..
            } if name == "request_secret" => Some((call_id.clone(), *is_error, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed.len(),
        1,
        "one request_secret tool call completed: {events:?}"
    );
    assert_eq!(completed[0].0, "toolu_cli_secret");
    assert!(
        completed[0].1,
        "headless request_secret call is an error result"
    );
    assert!(
        completed[0].2.contains("Unknown tool: request_secret"),
        "{}",
        completed[0].2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    )));
    let second = &requests[1].body;
    assert!(
        second.contains("Unknown tool: request_secret"),
        "second request missing the unknown-tool result: {second}"
    );
    assert!(!second.contains("The user saved the secret"));
    assert!(!second.contains("User declined to provide the secret"));
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

#[test]
fn run_denial_policy_never_enables_approval() {
    for (name, expected) in [("fail", OnDenial::Fail), ("continue", OnDenial::Continue)] {
        let cli =
            Cli::try_parse_from(["opencode-rs", "run", "--on-denial", name, "hello"]).unwrap();
        let Some(CliCommand::Run(args)) = cli.command else {
            panic!("expected run")
        };
        assert_eq!(args.on_denial, expected);
        assert!(!args.yes);
    }
    let invalid =
        Cli::try_parse_from(["opencode-rs", "run", "--on-denial", "allow", "hello"]).unwrap_err();
    assert_eq!(invalid.kind(), ErrorKind::InvalidValue);
    let help = Cli::try_parse_from(["opencode-rs", "run", "--help"])
        .unwrap_err()
        .to_string();
    assert!(help.contains("--on-denial"));
    assert!(help.contains("The action stays blocked."));
}

#[test]
fn clap_run_formats_are_explicit_and_exclusive() {
    for (name, format) in [
        ("default", RunFormat::Default),
        ("json", RunFormat::Json),
        ("opencode", RunFormat::OpenCode),
        ("opencode-json", RunFormat::OpenCode),
        ("text", RunFormat::Text),
        ("transcript", RunFormat::Transcript),
        ("opencode-text", RunFormat::Transcript),
        ("final", RunFormat::Final),
    ] {
        let cli = Cli::try_parse_from([
            "opencode-rs",
            "run",
            "--format",
            name,
            "--thinking",
            "hello",
        ])
        .unwrap();
        let Some(CliCommand::Run(args)) = cli.command else {
            panic!("run command")
        };
        assert_eq!(args.format, Some(format));
        assert!(args.thinking);
        assert!(!args.json && !args.yes);
        let err = Cli::try_parse_from(["opencode-rs", "run", "hello", "--format", name, "--json"])
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }
    assert_eq!(
        Cli::try_parse_from(["opencode-rs", "run", "--format", "raw", "hello"])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        Cli::try_parse_from(["opencode-rs", "auth", "list", "--format", "opencode"])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidValue
    );
    for operation in ["export", "import"] {
        let mut args = vec!["opencode-rs", "session", operation];
        if operation == "import" {
            args.push("history.json");
        }
        args.push("--json");
        assert!(matches!(
            Cli::try_parse_from(args).unwrap().command,
            Some(CliCommand::Session(_))
        ));
    }
    assert!(Cli::try_parse_from(["opencode-rs", "session", "import"]).is_err());
    assert!(Cli::try_parse_from(["opencode-rs", "session", "export", "bad-uuid"]).is_err());
}

fn parent_worker_dialogue() -> String {
    use serde_json::json;
    let response = |blocks: Vec<Value>, stop: &str| {
        let mut frames = Vec::new();
        for (index, block) in blocks.into_iter().enumerate() {
            let data = json!({"type":"content_block_start","index":index,"content_block":block});
            frames.push(format!("event: content_block_start\ndata: {data}\n\n"));
            let data = json!({"type":"content_block_stop","index":index});
            frames.push(format!("event: content_block_stop\ndata: {data}\n\n"));
        }
        let delta = json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":4}});
        frames.push(format!("event: message_delta\ndata: {delta}\n\n"));
        frames.push("event: message_stop\ndata: {}\n\n".to_owned());
        json!({"status":200,"headers":{},"sse_frames":frames}).to_string()
    };
    [
        response(vec![json!({"type":"tool_use","name":"subagent","id":"child","input":{"prompt":"inspect"}})],"tool_use"),
        response(vec![
            json!({"type":"thinking","thinking":"worker-reasoning","signature":"opaque-worker-signature"}),
            json!({"type":"text","text":"worker-answer"}),
        ],"end_turn"),
        response(vec![
            json!({"type":"thinking","thinking":"parent-reasoning","signature":"opaque-parent-signature"}),
            json!({"type":"text","text":"parent-answer"}),
        ],"end_turn"),
    ].join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_parent_stream_omits_worker_steps_and_gates_reasoning() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let path = env.root.path().join("compat-thinking.jsonl");
    std::fs::write(&path, format!("{}\n", parent_worker_dialogue()).repeat(2)).unwrap();
    let server = MockCassetteServer::start(path).await;
    env.write_models(server.base_url());
    for thinking in [true, false] {
        let mut args = vec!["run", "hello", "--yes", "--format", "opencode"];
        if thinking {
            args.push("--thinking");
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "OpenCode-compatible parent reasoning");
        let text = stdout_of(&output);
        assert!(!text.contains("worker-reasoning") && !text.contains("opaque-"));
        assert_eq!(text.contains("parent-reasoning"), thinking);
        assert!(!stderr_of(&output).contains("reasoning"));
        let events: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let matching = |kind: &str| events.iter().filter(|e| e["type"] == kind).count();
        assert_eq!(matching("step_start"), 2);
        assert_eq!(matching("step_finish"), 2);
        assert_eq!(matching("tool_use"), 1);
        assert_eq!(matching("text"), 1);
        assert_eq!(matching("reasoning"), usize::from(thinking));
        assert_eq!(events[events.len() - 2]["part"]["text"], "parent-answer");
        assert!(events
            .iter()
            .all(|e| e["sessionID"] == events[0]["sessionID"]));
    }
    assert_eq!(server.request_count(), 6);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_parent_failure_is_one_terminal_error_without_a_saved_answer() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server =
        MockCassetteServer::start(repo_root().join("tests/cassettes/anthropic/http_400.jsonl"))
            .await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &["run", "hello", "--format=opencode", "-o", "failed.txt"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 1, "OpenCode provider failure");
    let events: Vec<Value> = stdout_of(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.iter().filter(|e| e["type"] == "error").count(), 1);
    assert!(!events.iter().any(|e| e["type"] == "step_finish"));
    let last = events.last().unwrap();
    assert_eq!(last["error"]["type"], "provider");
    assert!(last["error"]["message"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(!stdout_of(&output).contains(TEST_API_KEY));
    assert!(!env.workspace.join("failed.txt").exists());
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_keeps_worker_prose_signatures_and_prompts_out_of_the_answer() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let path = env.root.path().join("text-thinking.jsonl");
    std::fs::write(&path, format!("{}\n", parent_worker_dialogue()).repeat(2)).unwrap();
    let server = MockCassetteServer::start(path).await;
    env.write_models(server.base_url());
    for thinking in [true, false] {
        let mut args = vec!["run", "--format=text", "--yes", "private-prompt"];
        if thinking {
            args.push("--thinking");
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "parent text stream");
        assert_eq!(output.stdout, b"parent-answer\n");
        let stderr = stderr_of(&output);
        assert_eq!(
            stderr.matches("parent-reasoning").count(),
            usize::from(thinking)
        );
        for private in [
            "worker-answer",
            "worker-reasoning",
            "opaque-",
            "private-prompt",
            "inspect",
            "parent-answer",
        ] {
            assert!(!stderr.contains(private), "{stderr}");
        }
        assert!(stderr.contains("tool subagent started") && stderr.contains("tool subagent ok"));
        let summaries: Vec<_> = stderr
            .lines()
            .filter(|line| line.contains(" | completed | "))
            .collect();
        assert_eq!(summaries.len(), 1, "{stderr}");
        assert!(summaries[0].starts_with("session ") && summaries[0].contains("out tokens | $"));
    }
    assert_eq!(server.request_count(), 6);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_format_and_thinking_keep_parent_and_child_output_separate() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let dialogue = parent_worker_dialogue();
    let path = env.root.path().join("thinking.jsonl");
    std::fs::write(&path, format!("{dialogue}\n").repeat(3)).unwrap();
    let server = MockCassetteServer::start(path).await;
    env.write_models(server.base_url());

    let bad = env
        .run_cli(
            &["run", "hello", "--json", "--format", "default"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&bad, 2, "conflicting output modes");
    assert!(bad.stdout.is_empty());
    assert_eq!(server.request_count(), 0);

    for thinking in [false, true] {
        let mut args = vec!["run", "hello", "--yes", "--format", "default"];
        if thinking {
            args.push("--thinking");
        }
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 0, "human format");
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert!(stdout.contains("parent-answer") && stdout.contains("| completed |"));
        assert!(!stdout.contains("worker-answer") && !stdout.contains("reasoning"));
        assert_eq!(stderr.contains("parent-reasoning"), thinking);
        assert!(!stderr.contains("worker-reasoning"));
        assert!(!stdout.contains("opaque-") && !stderr.contains("opaque-"));
    }
    let output = env
        .run_cli(
            &["run", "hello", "--yes", "--format=json", "--thinking"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "JSON format");
    let events = parse_events(&stdout_of(&output));
    let Some(AgentEvent::SessionCreated {
        session_id: parent, ..
    }) = events.first()
    else {
        panic!("session must be first")
    };
    assert!(
        matches!(events.last(),Some(AgentEvent::TurnFinished{session_id,reason:TurnStopReason::Completed,..}) if session_id==parent)
    );
    for text in ["parent-reasoning", "worker-reasoning"] {
        assert!(events
            .iter()
            .any(|event| matches!(event, AgentEvent::ReasoningDelta{delta,..} if delta==text)));
        assert!(!stderr_of(&output).contains(text));
    }
    assert_eq!(server.request_count(), 9);
    assert_eq!(server.remaining_turns(), 0);
    server.shutdown().await;
}

#[test]
fn run_wait_for_jobs_is_optional_bounded_and_does_not_swallow_a_prompt() {
    for (option, expected) in [
        ("--wait-for-jobs", 300),
        ("--wait-for-jobs=1", 1),
        ("--wait-for-jobs=86400", 86400),
    ] {
        let cli = Cli::try_parse_from([
            "opencode-rs",
            "run",
            option,
            "42",
            "rows",
            "--max-steps",
            "3",
        ])
        .unwrap();
        let Some(CliCommand::Run(args)) = cli.command else {
            panic!("expected run")
        };
        assert_eq!(args.wait_for_jobs, Some(expected));
        assert_eq!(args.max_steps.map(|count| count.get()), Some(3));
        assert_eq!(args.prompt, ["42", "rows"]);
    }
    for invalid in ["", "0", "-1", "1.5", "86401", "4294967296", "none"] {
        assert!(Cli::try_parse_from([
            "opencode-rs",
            "run",
            &format!("--wait-for-jobs={invalid}"),
            "inspect"
        ])
        .is_err());
    }
    assert!(Cli::try_parse_from([
        "opencode-rs",
        "run",
        "--wait-for-jobs",
        "--wait-for-jobs=2",
        "inspect"
    ])
    .is_err());
}

#[test]
fn run_max_steps_accepts_both_spellings_and_requires_a_positive_count() {
    for option in ["--max-steps", "--steps"] {
        let cli = Cli::try_parse_from(["opencode-rs", "run", "inspect", option, "2"]).unwrap();
        let Some(CliCommand::Run(args)) = cli.command else {
            panic!("expected run")
        };
        assert_eq!(args.max_steps.map(|count| count.get()), Some(2));
        for invalid in ["", "0", "-1", "1.5", "4294967296", "none"] {
            assert!(
                Cli::try_parse_from(["opencode-rs", "run", option, invalid, "inspect"]).is_err()
            );
        }
    }
    assert!(Cli::try_parse_from([
        "opencode-rs",
        "run",
        "--max-steps",
        "4",
        "--steps",
        "1",
        "inspect",
    ])
    .is_err());
    let help = Cli::try_parse_from(["opencode-rs", "run", "--help"])
        .unwrap_err()
        .to_string();
    for word in ["--max-steps", "--steps", "parent", "workers", "retries"] {
        assert!(help.contains(word), "missing {word} in {help}");
    }
}

#[test]
fn run_accepts_unquoted_words_and_reference_short_options() {
    let id = Uuid::new_v4();
    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "run",
        "review",
        "this",
        "diff",
        "-m",
        "vendor/model#low",
        "-s",
        &id.to_string(),
        "--thinking",
    ])
    .expect("word sequence");
    let Some(CliCommand::Run(run)) = parsed.command else {
        panic!("expected run")
    };
    assert_eq!(run.prompt.join(" "), "review this diff");
    assert_eq!(run.model.as_deref(), Some("vendor/model#low"));
    assert_eq!(run.session, Some(opencode_tui::cli::LaunchSession::Id(id)));
    assert!(run.thinking);
    let parsed =
        Cli::try_parse_from(["opencode-rs", "run", "-w=fix-1", "--", "check", "--literal"])
            .expect("end of options");
    let Some(CliCommand::Run(run)) = parsed.command else {
        panic!("expected run")
    };
    assert_eq!(run.prompt.join(" "), "check --literal");
    assert_eq!(run.worktree.as_deref(), Some("fix-1"));
}

#[tokio::test]
async fn forced_terminal_colors_never_reach_run_json_events() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let dir = env.data_home.join("opencode-rs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tui-view.json"), r#"{"colors":"always"}"#).unwrap();
    let cassette = env.root.path().join("color.jsonl");
    let body = std::fs::read_to_string(phase1_cassette()).unwrap();
    std::fs::write(&cassette, format!("{}\n", body.lines().nth(3).unwrap())).unwrap();
    let server = MockCassetteServer::start(cassette).await;
    env.write_models(server.base_url());
    let mut command = env.command(&["run", "--json", "hello"]);
    command
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .env("NO_COLOR", "1");
    let output = run_child(command, "headless color isolation", None).await;
    assert_exit(&output, 0, "run --json");
    let stdout = stdout_of(&output);
    assert!(!stdout.contains('\u{1b}'));
    let events = parse_events(&stdout);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished { .. })
    ));
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reserved_final_step_rejects_a_real_edit_even_under_yes_and_retains_its_result() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    env.write_workspace_file("AGENTS.md", &format!("{AGENTS_INSTRUCTIONS}\n"));
    let prior = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(&env.config_path, format!("max_steps_per_turn = 2\n{prior}")).unwrap();
    let server = MockCassetteServer::start(one_turn_cassette(&env)).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &["run", FIRST_PROMPT, "--yes", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 0, "reserved final step");
    let events = parse_events(&stdout_of(&output));
    let session_id = match &events[0] {
        AgentEvent::SessionCreated { session_id, .. } => *session_id,
        other => panic!("missing session: {other:?}"),
    };
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            steps: 2,
            reason: TurnStopReason::MaxSteps,
            ..
        })
    ));
    assert!(events.iter().any(|event| matches!(event, AgentEvent::ToolCallCompleted {name,is_error:false,..} if name == "read")));
    assert!(!events
        .iter()
        .any(|event| matches!(event, AgentEvent::ToolCallStarted {name,..} if name == "edit")));
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    let db = SqliteRepository::open(env.db_path()).unwrap();
    assert!(db.list_snapshots(session_id).unwrap().is_empty());
    let messages = db.load_messages(session_id).unwrap();
    assert!(messages
        .last()
        .unwrap()
        .parts
        .iter()
        .any(|part| matches!(part,
        MessagePart::ToolResult { name, output, is_error:true, .. }
        if name == "edit" && output.contains("reserved for the final response"))));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    let body = requests[1].json();
    let prompt = body["system"][0]["text"].as_str().unwrap();
    assert!(prompt.contains("Tools are disabled") && prompt.ends_with(AGENTS_INSTRUCTIONS));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_primary_and_standalone_command_stores_stop_after_move() {
    let env = TestEnv::new();
    env.write_models("http://127.0.0.1:9");
    let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace)
        .with_model_catalog(&env.models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .unwrap();
    std::fs::write(
        &env.config_path,
        format!("default_model = \"{TEST_MODEL}\"\n[agents.explore]\nmodel = \"{CHEAP_MODEL}\"\n"),
    )
    .unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(&env.workspace)
            .with_paths(paths)
            .with_state_root(&env.state_home),
    )
    .await
    .unwrap();
    let repo = &runtime.repository;
    let primary = repo
        .create_session(&NewSession::new(&runtime.workspace_key, TEST_MODEL))
        .unwrap();
    let child = repo
        .create_session(
            &NewSession::new(&runtime.workspace_key, CHEAP_MODEL)
                .with_parent_id(primary.id)
                .with_mode(AgentMode::Explore),
        )
        .unwrap();
    let runner = runtime.runner_for(&primary);
    let command = runtime
        .command_subtask_runner(&child, "explore", false)
        .unwrap();
    let targets = [(&runner, primary.id), (&command, child.id)];
    for (live, id) in targets {
        assert_eq!(live.config().session_id, id);
        live.config()
            .store
            .save_message(&Message::text(id, Role::User, "initial", 1))
            .unwrap();
    }
    let moved = repo
        .move_session_to_workspace(primary.id, "/different/owner")
        .unwrap();
    assert_eq!(moved.moved_session_ids, vec![primary.id, child.id]);
    for (live, id) in targets {
        let store = &live.config().store;
        assert!(store.load_messages(id).is_err());
        assert!(store
            .save_message(&Message::text(id, Role::Assistant, "stale response", 2))
            .is_err());
        assert_eq!(repo.load_messages(id).unwrap().len(), 1);
    }
    let stale = runtime.runner_for(&moved.session);
    assert!(stale.config().store.load_messages(primary.id).is_err());
    runtime.shutdown().await;
}

#[test]
fn revocation_requirement_never_routes_a_provider_or_picker_to_an_mcp_server() {
    for args in [
        vec!["--require-revocation"],
        vec!["openai", "--require-revocation"],
        vec!["--profile", "work", "--require-revocation"],
        vec!["openai", "work", "--require-revocation"],
        vec!["openai", "--mcp", "openai"],
        vec!["--mcp", "openai", "--profile", "work"],
        vec!["openai", "work", "--mcp", "openai"],
        vec!["--mcp", "one", "--mcp", "two"],
        vec!["--mcp"],
    ] {
        let result = Cli::try_parse_from(
            ["opencode-rs", "auth", "logout"]
                .into_iter()
                .chain(args.iter().copied()),
        );
        assert!(result.is_err(), "{args:?}");
    }
    let strict = Cli::try_parse_from([
        "opencode-rs",
        "mcp",
        "logout",
        "protected",
        "--require-revocation",
    ])
    .unwrap();
    assert_eq!(
        strict.command,
        Some(CliCommand::Mcp(McpArgs {
            command: McpCommand::Logout(McpLogoutArgs {
                server: "protected".to_owned(),
                require_revocation: true
            })
        }))
    );
}

#[test]
fn emoji_detection_is_opt_in_and_incompatible_with_forced_wide_cells() {
    for sub in [None, Some("tui"), Some("mini")] {
        let mut args = vec!["opencode-rs"];
        args.extend(sub);
        args.push("--detect-emoji-width");
        assert!(Cli::try_parse_from(&args).is_ok());
        args.push("--wide-emoji");
        assert!(Cli::try_parse_from(&args).is_err());
    }
}

#[test]
fn run_timeout_limits_only_the_current_turn_and_accepts_whole_seconds() {
    let parse = |flags: &[&str]| {
        Cli::try_parse_from(
            ["opencode-rs", "run", "prompt"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
    };
    for (flags, expected) in [
        (&[][..], None),
        (&["--timeout", "1", "--max-steps", "2"][..], Some(1)),
        (&["--wait-for-jobs=2", "--timeout=86400"][..], Some(86400)),
    ] {
        let Some(CliCommand::Run(args)) = parse(flags).unwrap().command else {
            panic!("expected run")
        };
        assert_eq!(args.timeout, expected);
        assert_eq!(args.prompt, ["prompt"]);
    }
    for value in ["", "0", "-1", "0.5", "86401", "4294967296", "none"] {
        assert!(parse(&[&format!("--timeout={value}")]).is_err());
    }
    assert!(parse(&["--timeout"]).is_err());
    assert!(parse(&["--timeout=1", "--timeout=2"]).is_err());
    let help = parse(&["--help"]).unwrap_err().to_string();
    for token in [
        "--timeout",
        "SECONDS",
        "124",
        "Cleanup",
        "charges",
        "--wait-for-jobs",
    ] {
        assert!(help.contains(token), "{help}");
    }
}
