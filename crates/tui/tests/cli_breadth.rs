//! T84 — CLI breadth integration tests.
//!
//! Every test runs the real `opencode-rs` binary against private temp
//! workspace/config/data/state roots and never touches the real home directory,
//! the network or provider API keys. The mock MCP server is this same test
//! binary re-executed (`cli_breadth_mcp_stdio_entrypoint`).
//!
//! Coverage: `redo` + durable `undo` history, `export`/`import` (T20/T58 wire
//! format), `review` (session snapshots, uncommitted work, branch, errors,
//! read-only), `mcp list` (connected / disabled / failed), `agents list`,
//! `commands list`, `models --json`, `sessions --search`/`--limit`, help and
//! Clap parsing.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use clap::{CommandFactory, Parser};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::process::Command as TokioCommand;
use uuid::Uuid;

use opencode_core::image::encode_base64;
use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::normalize_path;
use opencode_core::snapshot::{SnapshotManager, SnapshotRecord};
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use opencode_storage::snapshots::{workspace_hash, GitSnapshotManager};
use opencode_tui::cli::{
    AgentsArgs, AgentsCommand, Cli, CliReviewSource, Command as CliCommand, CommandsArgs,
    CommandsCommand, DoctorArgs, ExportArgs, ImportArgs, ListArgs, McpArgs, McpCommand,
    McpListArgs, ModelsArgs, ReviewArgs, SessionsArgs, UndoArgs,
};
use opencode_tui::runtime::canonicalize_workspace;

#[path = "cli_breadth/doctor.rs"]
mod doctor;
#[path = "local_context/turns.rs"]
mod local_context;
mod support;

#[path = "cli_breadth/inspection.rs"]
mod inspection;
#[path = "cli_breadth/offline_logging.rs"]
mod offline_logging;

const TEST_MODEL: &str = "test-model";
const EXPORTED_MODEL: &str = "test-exported";
const MCP_MODE_ENV: &str = "OPENCODE_TUI_CLI_BREADTH_MCP_MODE";

const DEFAULT_GLOBAL_CONFIG: &str =
    "default_model = \"test-model\"\n\n[agents.explore]\nmodel = \"test-cheap\"\n";

// ---------------------------------------------------------------------------
// Mock stdio MCP server (this test binary re-executed)
// ---------------------------------------------------------------------------

/// When `OPENCODE_TUI_CLI_BREADTH_MCP_MODE` is set this test becomes a
/// newline-delimited JSON-RPC MCP server; otherwise it is a no-op test.
#[test]
fn cli_breadth_mcp_stdio_entrypoint() {
    if std::env::var(MCP_MODE_ENV).is_err() {
        return;
    }
    run_mock_mcp_server();
    std::process::exit(0);
}

fn run_mock_mcp_server() {
    use std::io::BufRead as _;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let Some(id) = message.get("id").cloned() else {
            // Notification (for example `notifications/initialized`).
            continue;
        };
        if method == "initialize" && std::env::var(MCP_MODE_ENV).as_deref() == Ok("list-gate") {
            // Keep this test server live while the parent changes its isolated
            // configuration. An unexpected second connection cannot reuse the gate.
            std::fs::create_dir("listing-started").unwrap();
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !Path::new("listing-resume").is_dir() {
                assert!(std::time::Instant::now() < limit);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "cli-breadth-mock", "version": "0.1.0" },
            }),
            "tools/list" => json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping the demo MCP server.",
                    "inputSchema": { "type": "object", "properties": {} }
                }]
            }),
            "prompts/list" => json!({
                "prompts": [{
                    "name": "review",
                    "description": "Review a topic with the demo server",
                    "arguments": [{ "name": "topic", "required": true }]
                }]
            }),
            "resources/list" => json!({
                "resources": [{
                    "uri": "file:///demo.txt",
                    "name": "demo",
                    "mimeType": "text/plain"
                }]
            }),
            "resources/templates/list" => json!({ "resourceTemplates": [] }),
            other => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("unknown method: {other}") }
                });
                let _ = writeln!(out, "{response}");
                let _ = out.flush();
                continue;
            }
        };
        let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let _ = writeln!(out, "{response}");
        let _ = out.flush();
    }
}

// ---------------------------------------------------------------------------
// Temp environment + process helpers
// ---------------------------------------------------------------------------

struct CliEnv {
    root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
    models_path: PathBuf,
}

impl CliEnv {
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
        let env = Self {
            root,
            workspace,
            config_home,
            data_home,
            state_home,
            home,
            models_path,
        };
        env.write_models();
        env.set_global_config(DEFAULT_GLOBAL_CONFIG);
        env
    }

    fn write_models(&self) {
        let catalog = "\
# Custom model catalog for CLI breadth tests.

[[providers]]
id = \"test\"
kind = \"anthropic\"
base_url = \"http://127.0.0.1:9\"
api_key_env = \"TEST_API_KEY\"

[[models]]
id = \"test-model\"
provider = \"test\"
context_window = 200000
max_output = 16384
supports_thinking = true
supports_caching = true
input_cost_per_mtok = 1.5
output_cost_per_mtok = 3.0

[[models]]
id = \"test-cheap\"
provider = \"test\"
context_window = 100000
max_output = 8192
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 0.25
output_cost_per_mtok = 0.5

[[models]]
id = \"test-exported\"
provider = \"test\"
context_window = 64000
max_output = 4096
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
";
        std::fs::write(&self.models_path, catalog).expect("write custom models.toml");
    }

    fn global_config_path(&self) -> PathBuf {
        self.config_home.join("opencode-rs").join("config.toml")
    }

    fn set_global_config(&self, text: &str) {
        if let Some(parent) = self.global_config_path().parent() {
            std::fs::create_dir_all(parent).expect("create global config dir");
        }
        std::fs::write(self.global_config_path(), text).expect("write global config.toml");
    }

    fn db_path(&self) -> PathBuf {
        self.data_home.join("opencode-rs").join("opencode.db")
    }

    fn open_repository(&self) -> SqliteRepository {
        SqliteRepository::open(self.db_path()).expect("open temp SQLite repository")
    }

    fn snapshot_manager(&self) -> GitSnapshotManager {
        GitSnapshotManager::new(
            self.workspace.clone(),
            self.state_home.clone(),
            self.db_path(),
        )
        .expect("build snapshot manager")
    }

    async fn seed_snapshot(&self, session_id: Uuid, files: &[&str]) -> SnapshotRecord {
        let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        self.snapshot_manager()
            .snapshot(session_id, Uuid::new_v4(), &paths)
            .await
            .expect("capture snapshot")
    }

    fn seed_session(&self, title: &str, model: &str) -> SessionRecord {
        self.seed_session_in(title, model, &normalize_path(&self.workspace))
    }

    fn seed_session_in(&self, title: &str, model: &str, workspace: &str) -> SessionRecord {
        self.open_repository()
            .create_session(
                &NewSession::new(workspace, model)
                    .with_title(title)
                    .with_mode(AgentMode::Build),
            )
            .expect("create seeded session")
    }

    fn seed_message(
        &self,
        session_id: Uuid,
        role: Role,
        parts: Vec<MessagePart>,
        created_at: i64,
    ) -> Message {
        let message = Message::new(session_id, role, parts, created_at);
        self.open_repository()
            .append_message(&message)
            .expect("append seeded message");
        message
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

    fn sidecar_path(&self) -> PathBuf {
        // The snapshot store hashes the native canonical path, including the Windows verbatim prefix.
        let hash = workspace_hash(
            &self
                .workspace
                .canonicalize()
                .expect("native workspace path"),
        );
        self.state_home
            .join("opencode-rs")
            .join("cli-history")
            .join(format!("{hash}.json"))
    }

    fn command(&self, args: &[&str]) -> TokioCommand {
        self.fixture_program(env!("CARGO_BIN_EXE_opencode-rs"), args)
    }

    fn fixture_program(&self, binary: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> TokioCommand {
        let mut command = TokioCommand::new(binary);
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
            .env("NO_COLOR", "1")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("TEST_API_KEY")
            .env_remove("OPENCODE_RS_LOG")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        for (key, value) in extra_env {
            command.env(*key, *value);
        }
        command.output().await.expect("run opencode-rs binary")
    }

    async fn run_json(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Value {
        let output = self.run(args, extra_env).await;
        assert_eq!(
            output.status.code(),
            Some(0),
            "expected success for {args:?}\nstdout: {}\nstderr: {}",
            stdout_of(&output),
            stderr_of(&output)
        );
        serde_json::from_str(stdout_of(&output).trim())
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}):\n{}", stdout_of(&output)))
    }
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output, what: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{what} must succeed\nstdout: {}\nstderr: {}",
        stdout_of(output),
        stderr_of(output)
    );
}

fn assert_clean_failure(output: &Output, what: &str, needle: &str) {
    assert_eq!(
        output.status.code(),
        Some(1),
        "{what} must exit 1\nstdout: {}\nstderr: {}",
        stdout_of(output),
        stderr_of(output)
    );
    let stderr = stderr_of(output);
    assert!(
        stderr.starts_with("error: "),
        "{what} must print a clean `error:` line on stderr: {stderr}"
    );
    assert!(
        stderr.to_lowercase().contains(&needle.to_lowercase()),
        "{what} stderr must contain `{needle}`: {stderr}"
    );
    assert!(
        stdout_of(output).trim().is_empty(),
        "{what} must keep stdout clean on error: {}",
        stdout_of(output)
    );
}

fn short_id(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

fn escape_toml(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn git(workspace: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(workspace)
        .env("GIT_AUTHOR_NAME", "CLI Breadth Test")
        .env("GIT_AUTHOR_EMAIL", "cli-breadth@example.invalid")
        .env("GIT_COMMITTER_NAME", "CLI Breadth Test")
        .env("GIT_COMMITTER_EMAIL", "cli-breadth@example.invalid")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn find_file<'a>(review: &'a Value, path: &str) -> &'a Value {
    review
        .get("files")
        .and_then(Value::as_array)
        .and_then(|files| {
            files
                .iter()
                .find(|file| file.get("path").and_then(Value::as_str) == Some(path))
        })
        .unwrap_or_else(|| panic!("review is missing file `{path}`: {review}"))
}

// ---------------------------------------------------------------------------
// 1. Help + Clap parsing
// ---------------------------------------------------------------------------

#[test]
fn help_and_parse_cover_every_new_subcommand() {
    let help = Cli::command().render_help().to_string();
    for subcommand in [
        "tui", "run", "sessions", "undo", "redo", "export", "import", "review", "mcp", "agents",
        "commands", "doctor", "models", "auth",
    ] {
        assert!(
            help.contains(subcommand),
            "top-level help must document `{subcommand}`:\n{help}"
        );
    }
    Cli::command().debug_assert();

    for parent in ["mcp", "agents", "commands"] {
        let mut command = Cli::command();
        let sub = command
            .find_subcommand_mut(parent)
            .unwrap_or_else(|| panic!("`{parent}` subcommand exists"));
        let parent_help = sub.render_help().to_string();
        assert!(
            parent_help.contains("list"),
            "`{parent} --help` must document the `list` subcommand:\n{parent_help}"
        );
        let list = sub
            .find_subcommand_mut("list")
            .unwrap_or_else(|| panic!("`{parent} list` exists"));
        let list_help = list.render_help().to_string();
        assert!(
            list_help.contains("--json"),
            "`{parent} list --help` must document `--json`:\n{list_help}"
        );
    }

    let session_id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").expect("uuid");
    let parsed = Cli::try_parse_from(["opencode-rs", "redo", "--session", &session_id.to_string()])
        .expect("redo --session parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Redo(UndoArgs {
            session: Some(session_id),
            json: false,
        }))
    );
    let parsed =
        Cli::try_parse_from(["opencode-rs", "redo", "--json"]).expect("redo --json parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Redo(UndoArgs {
            session: None,
            json: true,
        }))
    );

    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "export",
        &session_id.to_string(),
        "-o",
        "session.json",
        "--json",
    ])
    .expect("export parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Export(ExportArgs {
            pick: false,
            sanitize: false,
            to_opencode: false,
            include_recordings: false,
            session_flag: None,
            session: Some(opencode_tui::cli::LaunchSession::Id(session_id)),
            output: Some(PathBuf::from("session.json")),
            json: true,
        }))
    );

    let parsed =
        Cli::try_parse_from(["opencode-rs", "import", "in.json", "--json"]).expect("import parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Import(ImportArgs {
            directory: None,
            from_opencode: false,
            include_media: false,
            skip_existing: false,
            file: PathBuf::from("in.json"),
            json: true,
        }))
    );

    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "review",
        &session_id.to_string(),
        "--source",
        "branch",
        "--base",
        "main",
        "--json",
    ])
    .expect("review parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Review(ReviewArgs {
            session: Some(session_id),
            source: CliReviewSource::Branch,
            base: Some("main".to_owned()),
            path: None,
            ignore_whitespace: false,
            json: true,
        }))
    );
    let default_review = Cli::try_parse_from(["opencode-rs", "review"]).expect("review defaults");
    assert_eq!(
        default_review.command,
        Some(CliCommand::Review(ReviewArgs {
            session: None,
            source: CliReviewSource::Session,
            base: None,
            path: None,
            ignore_whitespace: false,
            json: false,
        }))
    );

    for (args, expected) in [
        (
            vec!["opencode-rs", "mcp", "list", "--json"],
            CliCommand::Mcp(McpArgs {
                command: McpCommand::List(McpListArgs {
                    json: true,
                    short: false,
                    progress: false,
                }),
            }),
        ),
        (
            vec!["opencode-rs", "mcp", "list", "--progress"],
            CliCommand::Mcp(McpArgs {
                command: McpCommand::List(McpListArgs {
                    json: false,
                    short: false,
                    progress: true,
                }),
            }),
        ),
        (
            vec!["opencode-rs", "mcp", "list", "--short"],
            CliCommand::Mcp(McpArgs {
                command: McpCommand::List(McpListArgs {
                    json: false,
                    short: true,
                    progress: false,
                }),
            }),
        ),
        (
            vec!["opencode-rs", "agents", "list"],
            CliCommand::Agents(AgentsArgs {
                command: AgentsCommand::List(ListArgs { json: false }),
            }),
        ),
        (
            vec!["opencode-rs", "commands", "list", "--json"],
            CliCommand::Commands(CommandsArgs {
                command: CommandsCommand::List(ListArgs { json: true }),
            }),
        ),
        (
            vec!["opencode-rs", "doctor", "--json"],
            CliCommand::Doctor(DoctorArgs { json: true }),
        ),
        (
            vec!["opencode-rs", "models", "--json"],
            CliCommand::Models(ModelsArgs {
                json: true,
                ids: false,
                discover: None,
                available: false,
                add: None,
                yes: false,
                anonymous: false,
                provider: None,
            }),
        ),
    ] {
        let parsed = Cli::try_parse_from(args.iter().copied()).expect("list command parses");
        assert_eq!(parsed.command, Some(expected));
    }

    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "sessions",
        "--search",
        "login bug",
        "--limit",
        "5",
        "--json",
    ])
    .expect("sessions --search parses");
    assert_eq!(
        parsed.command,
        Some(CliCommand::Sessions(SessionsArgs {
            ids: false,
            no_pager: false,
            since: None,
            until: None,
            sort: None,
            archived: false,
            json: true,
            full: false,
            search: Some("login bug".to_owned()),
            search_offset: None,
            match_offset: None,
            limit: Some(5),
        }))
    );

    for args in [
        vec!["opencode-rs", "review", "--source", "bogus"],
        vec!["opencode-rs", "export", "-o"],
        vec!["opencode-rs", "import"],
        vec!["opencode-rs", "redo", "--session", "not-a-uuid"],
        vec!["opencode-rs", "mcp"],
        vec!["opencode-rs", "agents", "bogus"],
        vec!["opencode-rs", "commands", "list", "--bogus"],
        vec!["opencode-rs", "sessions", "--limit", "many"],
    ] {
        let error = Cli::try_parse_from(args.iter().copied())
            .expect_err("invalid invocation must be a Clap parse error");
        assert_eq!(error.exit_code(), 2, "expected parse error for {args:?}");
    }
}

// ---------------------------------------------------------------------------
// 2. `models --json`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn models_on_a_proxy_show_only_prices_declared_for_that_proxy() {
    let env = CliEnv::new();
    env.set_global_config("default_model = 'gpt-5.4-mini'\n");
    std::fs::write(
        env.global_config_path().with_file_name("models.toml"),
        r#"
[[providers]]
id = "openai"
kind = "openai_compat"
base_url = "https://example.invalid/v1"
api_key_env = "TEST_API_KEY"

[[models]]
id = "gpt-4.1"
provider = "openai"
context_window = 64000
max_output = 4096
input_cost_per_mtok = 0
output_cost_per_mtok = 3
"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut command = env.command(args);
        command.env_remove("OPENCODE_RS_MODELS");
        command
    };
    let json = run(&["models", "--provider", "openai", "--json"])
        .output()
        .await
        .unwrap();
    assert_success(&json, "models --json");
    let payload: Value = serde_json::from_slice(&json.stdout).unwrap();
    let rows = payload["models"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|m| m["id"] == id).unwrap();
    let inherited = row("gpt-5.4-mini");
    assert_eq!(inherited["is_default"], true);
    assert_eq!(inherited["pricing_unknown"], true);
    assert_eq!(inherited["input_cost_per_mtok"], 0.0);
    assert_eq!(inherited["output_cost_per_mtok"], 0.0);
    let declared = row("gpt-4.1");
    assert!(declared.get("pricing_unknown").is_none());
    assert_eq!(declared["input_cost_per_mtok"], 0.0);
    assert_eq!(declared["output_cost_per_mtok"], 3.0);

    let table = run(&["models", "--provider", "openai"])
        .output()
        .await
        .unwrap();
    assert_success(&table, "models");
    let text = stdout_of(&table);
    let rates = |id: &str| {
        text.lines()
            .find(|line| line.split_whitespace().any(|word| word == id))
            .unwrap()
            .split_whitespace()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
    };
    assert_eq!(rates("gpt-5.4-mini"), ["unknown", "unknown"]);
    assert_eq!(rates("gpt-4.1"), ["3.00", "0.00"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_distinguishes_chat_only_routes_and_unspecified_gateway_prices() {
    let env = CliEnv::new();
    let mut catalog = std::fs::read_to_string(&env.models_path).unwrap();
    catalog.push_str("\nsupports_tools = false\n");
    std::fs::write(&env.models_path, catalog).unwrap();
    let payload = env.run_json(&["models", "--json"], &[]).await;
    let rows = payload["models"].as_array().unwrap();
    let exported = rows
        .iter()
        .find(|model| model["id"] == "test-exported")
        .unwrap();
    assert_eq!(exported["supports_tools"], false);
    assert_eq!(exported["pricing_unknown"], true);
    assert!(rows[0].get("pricing_unknown").is_none());
    assert!(rows[0].get("supports_tools").is_none());
    let out = env.run(&["models"], &[]).await;
    assert_success(&out, "models");
    let table = stdout_of(&out);
    let header = table.lines().find(|line| line.contains("MODEL")).unwrap();
    let columns = header.split_whitespace().collect::<Vec<_>>();
    let index = columns.iter().position(|item| *item == "TOOLS").unwrap();
    let route = table
        .lines()
        .find(|line| line.contains("test-exported"))
        .unwrap();
    let fields = route.split_whitespace().collect::<Vec<_>>();
    assert!(fields[index - 1].eq_ignore_ascii_case("no"));
    assert!(route.contains("unknown"));
    assert!(!route.contains("0.00"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_catalog_ignores_terminal_hint_and_keeps_precise_rates() {
    let env = CliEnv::new();
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&env.models_path, catalog.replace("1.5", "0.0001234567")).unwrap();
    for args in [
        &["models"][..],
        &["models", "--ids"],
        &["models", "--json"],
        &["agents", "list"],
        &["commands", "list"],
    ] {
        let plain = env.run(args, &[]).await;
        let hinted = env.run(args, &[("COLUMNS", "14")]).await;
        assert_success(&plain, args[0]);
        assert_success(&hinted, args[0]);
        assert_eq!(hinted.stderr, plain.stderr);
        assert_eq!(hinted.stdout, plain.stdout);
        if args == ["models"] {
            let text = stdout_of(&plain);
            assert!(text.starts_with("DEFAULT "));
            assert!(text
                .lines()
                .any(|line| line.contains(TEST_MODEL) && line.contains("0.0001234567")));
            assert!(text.ends_with("Default for build mode: test-model\n"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_show_an_independent_prompt_column_only_for_catalogs_that_declare_it() {
    let env = CliEnv::new();
    let baseline = env.run(&["models"], &[]).await;
    assert_success(&baseline, "models");
    assert!(!stdout_of(&baseline).contains("PROMPT"));
    let source = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(
        &env.models_path,
        source.replace(
            "context_window = 200000",
            "context_window = 200000\nmax_input = 129000",
        ),
    )
    .unwrap();
    let table = env.run(&["models"], &[]).await;
    assert_success(&table, "models");
    let text = stdout_of(&table);
    for (needle, expected) in [
        ("PROVIDER", ["CONTEXT", "PROMPT", "OUTPUT"]),
        ("test-model", ["200000", "129000", "16384"]),
        ("test-cheap", ["100000", "-", "8192"]),
    ] {
        let fields = text
            .lines()
            .find(|line| line.contains(needle))
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        assert!(fields.windows(3).any(|w| w == expected), "{text}");
    }
    let data = env.run_json(&["models", "--json"], &[]).await;
    assert_eq!(data["models"][0]["max_input"], 129000);
    assert!(data["models"][1].get("max_input").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_json_lists_catalog_costs_caps_default_and_providers() {
    let env = CliEnv::new();
    let payload = env
        .run_json(
            &["models", "--json"],
            &[("TEST_API_KEY", "super-secret-model-key")],
        )
        .await;
    assert_eq!(payload["default_model"], json!(TEST_MODEL));
    let models = payload["models"].as_array().expect("models array");
    assert_eq!(models.len(), 3);
    let primary = models
        .iter()
        .find(|model| model["id"] == json!(TEST_MODEL))
        .expect("test-model present");
    assert_eq!(primary["provider"], json!("test"));
    assert_eq!(primary["context_window"], json!(200_000));
    assert_eq!(primary["max_output"], json!(16_384));
    assert_eq!(primary["supports_thinking"], json!(true));
    assert_eq!(primary["supports_caching"], json!(true));
    assert_eq!(primary["input_cost_per_mtok"], json!(1.5));
    assert_eq!(primary["output_cost_per_mtok"], json!(3.0));
    assert_eq!(primary["is_default"], json!(true));
    let cheap = models
        .iter()
        .find(|model| model["id"] == json!("test-cheap"))
        .expect("test-cheap present");
    assert_eq!(cheap["is_default"], json!(false));
    assert_eq!(cheap["supports_thinking"], json!(false));

    let providers = payload["providers"].as_array().expect("providers array");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["id"], json!("test"));
    assert_eq!(providers[0]["kind"], json!("anthropic"));
    assert_eq!(providers[0]["api_key_env"], json!("TEST_API_KEY"));
    let raw = payload.to_string();
    assert!(
        !raw.contains("super-secret-model-key"),
        "models --json must never print API key values: {raw}"
    );

    // Human output stays table-shaped and marks the default.
    let human = env.run(&["models"], &[]).await;
    assert_success(&human, "models");
    let out = stdout_of(&human);
    for needle in [
        "MODEL",
        "PROVIDER",
        TEST_MODEL,
        "test-cheap",
        "Default for build mode: test-model",
    ] {
        assert!(
            out.contains(needle),
            "models table missing `{needle}`:\n{out}"
        );
    }
    assert!(!out.contains("super-secret-model-key"));
}

// ---------------------------------------------------------------------------
// 3. `agents list` + `commands list`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn debug_opencode_config_lists_checked_local_documents_by_priority_without_private_fields() {
    let env = CliEnv::new();
    env.set_global_config(
        r#"
max_steps_per_turn = 60
default_model = "PRIVATE_MODEL"
auto_compaction = false
[provider_timeouts]
stream_idle_ms = 1200
[permissions]
bash = { "*" = "ask", "git PRIVATE_STATUS" = "allow" }
[mcp.servers.PRIVATE_SERVER]
transport = "streamable_http"
url = "https://example.invalid/PRIVATE_PATH"
headers = { Authorization = "Bearer PRIVATE_KEY", PRIVATE_HEADER = "opaque" }
"#,
    );
    env.write_workspace_file(
        "opencode.toml",
        r#"
max_steps_per_turn = 4
background_compaction = false
[permissions]
edit = { "PRIVATE_GLOB" = "deny" }
read = "allow"
[mcp.servers.PRIVATE_PROJECT]
command = "PRIVATE_COMMAND"
[provider_timeouts]
error_body_ms = 77
"#,
    );
    let pretty = env
        .run(&["debug", "config", "--format", "opencode"], &[])
        .await;
    let line = env
        .run(&["debug", "config", "--format=opencode", "--json"], &[])
        .await;
    for out in [&pretty, &line] {
        assert_success(out, "config array");
        assert!(out.stderr.is_empty());
        assert!(!stdout_of(out).contains("PRIVATE"));
    }
    assert!(stdout_of(&pretty).starts_with("[\n"));
    assert_eq!(stdout_of(&line).lines().count(), 1);
    let expected = serde_json::json!([
        {"type":"document","path":"opencode.toml","scope":"project","redacted":true,"info":{
            "max_steps_per_turn":4,"background_compaction":false,
            "permissions":[{"action":"edit","effect":"deny","scope":"project","resource":"filtered"}]
        }},
        {"type":"document","path":"config.toml","scope":"global","redacted":true,"info":{
            "max_steps_per_turn":60,"auto_compaction":false,
            "permissions":[
                {"action":"shell","effect":"ask","scope":"global","resource":"catch_all"},
                {"action":"shell","effect":"allow","scope":"global","resource":"filtered"}
            ],
            "mcp_server_count":1,"provider_timeouts":{"stream_idle_ms":1200}
        }},
        {"type":"default","info":{}}
    ]);
    assert_eq!(
        serde_json::from_slice::<Value>(&line.stdout).unwrap(),
        expected
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&pretty.stdout).unwrap(),
        expected
    );
    assert!(!env.db_path().exists());
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
}

#[tokio::test]
async fn debug_opencode_config_distinguishes_absent_and_empty_layers_and_validates_before_output() {
    let env = CliEnv::new();
    std::fs::remove_file(env.global_config_path()).unwrap();
    let args = ["debug", "config", "--format", "opencode"];
    let absent = env.run(&args, &[]).await;
    assert_success(&absent, "missing settings");
    assert_eq!(
        serde_json::from_slice::<Value>(&absent.stdout).unwrap(),
        serde_json::json!([{"type":"default","info":{}}])
    );
    env.write_workspace_file("opencode.toml", "");
    let empty = env.run(&args, &[]).await;
    assert_success(&empty, "empty document");
    assert_eq!(
        serde_json::from_slice::<Value>(&empty.stdout).unwrap(),
        serde_json::json!([
            {"type":"document","path":"opencode.toml","scope":"project","redacted":true,"info":{}},
            {"type":"default","info":{}}
        ])
    );
    let mut conflict = args.to_vec();
    conflict.push("--permissions");
    let usage = env.run(&conflict, &[]).await;
    assert_eq!(usage.status.code(), Some(2));
    assert!(usage.stdout.is_empty());
    for (text, details) in [
        (
            "[permissions]\nread = { 'PRIVATE_[' = 'deny' }\n",
            "global permission filter for read",
        ),
        (
            "[mcp.servers.PRIVATE]\ntransport='invalid'\n",
            "global config.toml",
        ),
    ] {
        env.set_global_config(text);
        let failure = env.run(&args, &[]).await;
        assert_eq!(failure.status.code(), Some(1));
        assert!(failure.stdout.is_empty());
        assert!(
            stderr_of(&failure).contains(details),
            "{}",
            stderr_of(&failure)
        );
        assert!(!stderr_of(&failure).contains("PRIVATE"));
    }
    assert!(!env
        .global_config_path()
        .with_file_name("auth.json")
        .exists());
    assert!(!env.db_path().exists());
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
}

#[tokio::test]
async fn debug_opencode_agents_orders_effective_entries_and_never_serializes_prompts_or_notices() {
    let env = CliEnv::new();
    let global = env.config_home.join("opencode-rs/agents");
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(
        global.join("alpha.md"),
        "---\nmode: subagent\ndescription: OLD_DESCRIPTION\n---\nPRIVATE_GLOBAL\n",
    )
    .unwrap();
    env.write_workspace_file(".opencode/agents/alpha.md",
        "---\nmode: all\ndescription: Diagnose changes · 東京\nmodel: vendor/analysis\ntools: read, glob\n---\nPRIVATE_BODY\n");
    env.write_workspace_file(
        ".opencode/agents/zz.md",
        "---\nmode: primary\n---\nPRIVATE_IMPLICIT_LABEL\n",
    );
    env.write_workspace_file(".opencode/agents/invalid key.md", "PRIVATE_NOTICE\n");
    let pretty = env
        .run(&["debug", "agents", "--format", "opencode"], &[])
        .await;
    assert_success(&pretty, "agent array");
    let text = stdout_of(&pretty);
    assert!(text.starts_with("[\n  {\n    \"id\": \"alpha\","), "{text}");
    assert!(pretty.stderr.is_empty());
    let compact = env
        .run(&["debug", "agents", "--format=opencode", "--json"], &[])
        .await;
    assert_success(&compact, "compact agent array");
    assert!(compact.stderr.is_empty());
    assert_eq!(stdout_of(&compact).lines().count(), 1);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value,
        serde_json::from_slice::<Value>(&compact.stdout).unwrap()
    );
    let rows = value.as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha", "build", "explore", "general", "zz"]
    );
    assert_eq!(rows[0]["name"], "alpha");
    assert_eq!(rows[0]["mode"], "all");
    assert_eq!(rows[0]["scope"], "project");
    assert_eq!(rows[0]["description"], "Diagnose changes · 東京");
    assert_eq!(rows[0]["model"], "vendor/analysis");
    assert!(rows[0]["tool_summary"].as_str().unwrap().contains("read"));
    assert_eq!(rows[1]["built_in"], true);
    assert!(rows[1].get("model").is_none());
    assert_eq!(rows[4]["description"], "Custom agent");
    for hidden in [
        "OLD_DESCRIPTION",
        "PRIVATE_",
        "invalid key",
        "notices",
        "prompt",
        env.workspace.to_str().unwrap(),
    ] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    let summary = env.run_json(&["debug", "agents", "--json"], &[]).await;
    assert_eq!(
        summary,
        env.run_json(&["debug", "agents", "--format=summary"], &[])
            .await
    );
    assert!(
        summary["agents"][0].get("description").is_none()
            && !summary.to_string().contains("vendor/analysis")
    );
    assert!(!env.db_path().exists() && !env.state_home.join("opencode-rs").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_inventory_never_uses_a_prompt_line_as_a_public_description() {
    let env = CliEnv::new();
    for (name, metadata, line) in [
        ("short", "", "PRIVATE_SHORT".to_owned()),
        ("long", "", format!("PRIVATE_LONG{}", "東京".repeat(150))),
        (
            "same",
            "description: PRIVATE_SAME\n",
            "PRIVATE_SAME".to_owned(),
        ),
        (
            "public",
            "description: Review changes · 東京\n",
            "PRIVATE_BODY".to_owned(),
        ),
    ] {
        env.write_workspace_file(
            &format!(".opencode/agents/{name}.md"),
            &format!("---\nmode: primary\n{metadata}---\n\n##\n   ### {line}  \nPRIVATE_SECOND\n"),
        );
    }
    let value = env.run_json(&["agents", "list", "--json"], &[]).await;
    let rows = value["agents"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    for role in ["short", "long", "same", "public"] {
        let row = rows.iter().find(|row| row["name"] == role).unwrap();
        assert_eq!(
            row["description"],
            if role == "public" {
                "Review changes · 東京"
            } else {
                "Custom agent"
            }
        );
    }
    assert!(!value.to_string().contains("PRIVATE_"));
    let output = env.run(&["agents", "list"], &[]).await;
    assert_success(&output, "agent descriptions");
    assert!(output.stderr.is_empty());
    let table = stdout_of(&output);
    assert!(table.contains("Review changes · 東京") && !table.contains("PRIVATE_"));
    assert_eq!(table.matches("Custom agent").count(), 3);
    assert!(!env.db_path().exists() && !env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn agent_inventory_recognizes_prefixes_without_hiding_safe_role_ids() {
    let env = CliEnv::new();
    let add = |name: &str| {
        env.write_workspace_file(
            &format!(".opencode/agents/{name}.md"),
            "---\nmode: primary\n---\nPRIVATE_BODY\n",
        );
    };
    add("task-guide");
    add("tokenizer");
    let commands: &[&[&str]] = &[
        &["agents", "list"],
        &["agents", "list", "--json"],
        &["debug", "agents"],
        &["debug", "agents", "--json"],
    ];
    for &args in commands {
        let safe = env.run(args, &[]).await;
        assert_success(&safe, "safe role names");
        assert!(stdout_of(&safe).contains("task-guide") && stdout_of(&safe).contains("tokenizer"));
    }
    add("sk-synthetic-hidden");
    for &args in commands {
        let output = env.run(args, &[]).await;
        assert_clean_failure(
            &output,
            "credential prefix",
            "Cannot safely display agent labels",
        );
        assert!(output.stdout.is_empty() && !stderr_of(&output).contains("synthetic-hidden"));
    }
}

#[tokio::test]
async fn agent_inventory_checks_every_visible_field_before_printing_any_rows() {
    let value = "demo-private-41";
    for field in ["name", "model", "description", "tools", "builtin", "notice"] {
        let env = CliEnv::new();
        env.write_workspace_file(
            ".opencode/agents/a.md",
            "---\ndescription: Safe role\n---\nBODY",
        );
        let name = match field {
            "name" => format!("guide-{value}"),
            "notice" => format!("Invalid {value}"),
            _ => "guide".to_owned(),
        };
        let mut metadata = "mode: primary\n".to_owned();
        match field {
            "builtin" => {
                env.set_global_config(&format!("[agents.explore]\nmodel = 'vendor/{value}'\n"))
            }
            "model" => metadata.push_str(&format!("model: vendor/{value}\n")),
            "tools" => metadata.push_str(&format!("tools: read, mcp-{value}\n")),
            "description" => metadata.push_str(&format!("description: Review {value}\n")),
            _ => {}
        }
        env.write_workspace_file(
            &format!(".opencode/agents/{name}.md"),
            &format!("---\n{metadata}---\nPRIVATE_INSTRUCTIONS\n"),
        );
        for args in [
            &["agents", "list"][..],
            &["agents", "list", "--json"],
            &["debug", "agents", "--format=opencode"],
            &["debug", "agents", "--format", "opencode", "--json"],
        ] {
            let output = env.run(args, &[("TEST_API_KEY", value)]).await;
            assert_clean_failure(&output, field, "Cannot safely display agent labels");
            assert!(output.stdout.is_empty());
            let error = stderr_of(&output);
            assert!(!error.contains(value) && !error.contains("PRIVATE_"));
            assert!(!error.contains(&*env.workspace.to_string_lossy()));
        }
        assert!(!env.db_path().exists() && !env.state_home.join("opencode-rs").exists());
    }
}

#[tokio::test]
async fn agent_inventory_keeps_provider_and_local_store_labels_private_without_repairs() {
    let env = CliEnv::new();
    let data = env.data_home.join("opencode-rs");
    std::fs::create_dir_all(&data).unwrap();
    let auth = data.join("auth.toml");
    let secrets = data.join("secrets.json");
    let profiles = "[providers.test]\napi_key='active-41'\n[providers.test.inactive_profiles]\nwork='other-42'\n";
    let stored = json!({
        "version": 1,
        "global": {"PICKER_LAB": {"value":"global-43","updated_at":1}},
        "projects":{ (normalize_path(&env.workspace.canonicalize().unwrap())): {"PICKER_LAB":{"value":"project-44","updated_at":2}} }
    }).to_string();
    let configured = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("TEST_API_KEY", "AGENT_TEST_BINDING");
    std::fs::write(&env.models_path, configured).unwrap();
    let extra = [
        ("AGENT_TEST_BINDING", "custom-45"),
        ("OTHER_LAB_API_KEY", "extra-46"),
    ];
    let config = std::fs::read(env.global_config_path()).unwrap();
    for (auth_text, secret_text, healthy) in [
        (profiles, stored.as_str(), true),
        ("not-an-auth-file [", stored.as_str(), false),
        (profiles, "invalid-json", false),
    ] {
        for (path, text) in [(&auth, auth_text), (&secrets, secret_text)] {
            std::fs::write(path, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o640)).unwrap();
            }
        }
        let modes = [&auth, &secrets].map(|p| p.metadata().unwrap().permissions());
        let ordinary = env.run(&["agents", "list"], &extra).await;
        if healthy {
            assert_success(&ordinary, "ordinary labels");
            for value in [
                "active-41",
                "other-42",
                "global-43",
                "project-44",
                "custom-45",
                "extra-46",
            ] {
                let relative = format!(".opencode/agents/coach-{value}.md");
                env.write_workspace_file(&relative, "---\nmode: primary\n---\nPRIVATE_BODY\n");
                for args in [
                    &["agents", "list"][..],
                    &["agents", "list", "--json"],
                    &["debug", "agents"],
                    &["debug", "agents", "--json"],
                ] {
                    let output = env.run(args, &extra).await;
                    assert_clean_failure(
                        &output,
                        "private labels",
                        "Cannot safely display agent labels",
                    );
                    assert!(output.stdout.is_empty() && !stderr_of(&output).contains(value));
                }
                std::fs::remove_file(env.workspace.join(relative)).unwrap();
            }
        } else {
            assert_clean_failure(
                &ordinary,
                "unreadable data",
                "Cannot safely display agent labels",
            );
        }
        assert_eq!(
            modes,
            [&auth, &secrets].map(|p| p.metadata().unwrap().permissions())
        );
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), auth_text);
        assert_eq!(std::fs::read_to_string(&secrets).unwrap(), secret_text);
        assert_eq!(std::fs::read(env.global_config_path()).unwrap(), config);
    }
    assert!(!env.db_path().exists() && !env.state_home.join("opencode-rs").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_inspection_explains_plan_from_the_effective_scan_without_an_extra_role() {
    let env = CliEnv::new();
    let global = env.config_home.join("opencode-rs/agents");
    let project = env.workspace.join(".opencode/agents");
    // Advance one workspace through the built-in alias, inactive files,
    // global primary and two project overrides, including a child-only role.
    for (directory, setting, expected, guidance, mode) in [
        (
            &global,
            "",
            "builtin_alias",
            "uses the built-in build agent",
            None,
        ),
        (
            &global,
            "disabled: true",
            "unavailable",
            "is unavailable",
            None,
        ),
        (
            &global,
            "mode: invalid",
            "unavailable",
            "is unavailable",
            None,
        ),
        (
            &global,
            "mode: primary",
            "custom_primary",
            "uses the custom plan agent",
            Some("primary"),
        ),
        (
            &project,
            "mode: subagent",
            "unavailable",
            "is unavailable",
            Some("subagent"),
        ),
        (
            &project,
            "mode: all",
            "custom_primary",
            "uses the custom plan agent",
            Some("all"),
        ),
    ] {
        if !setting.is_empty() {
            std::fs::create_dir_all(directory).unwrap();
            std::fs::write(
                directory.join("plan.md"),
                format!("---\n{setting}\ndescription: PRIVATE_DESCRIPTION\n---\nPRIVATE_PROMPT\n"),
            )
            .unwrap();
        }
        let text = env.run(&["agents", "list"], &[]).await;
        assert_success(&text, "inspect Plan selection");
        let human = stdout_of(&text);
        assert!(
            human.contains(&format!("--agent plan {guidance}")),
            "{human}"
        );
        assert!(human.contains("read-only"));
        assert!(!human.contains("PRIVATE_PROMPT"));
        if expected == "unavailable" {
            assert!(human.contains("--agent build --mode plan"));
        }
        let list = env.run_json(&["agents", "list", "--json"], &[]).await;
        assert_eq!(list.as_object().unwrap().len(), 2);
        assert!(list["notices"].is_array());
        let report = env.run_json(&["debug", "agents", "--json"], &[]).await;
        assert_eq!(report, env.run_json(&["debug", "agents"], &[]).await);
        assert_eq!(report["plan_selection"], expected);
        assert_eq!(
            report["notice_count"],
            list["notices"].as_array().unwrap().len()
        );
        assert!(!report.to_string().contains("PRIVATE_"));
        for output in [&list, &report] {
            let rows = output["agents"].as_array().unwrap();
            assert_eq!(rows.len(), 3 + usize::from(mode.is_some()));
            assert_eq!(
                rows.iter()
                    .filter(|agent| agent["built_in"] == true)
                    .count(),
                3
            );
            let plan = rows.iter().find(|agent| agent["name"] == "plan");
            assert_eq!(plan.map(|row| row["mode"].as_str().unwrap()), mode);
            if let Some(row) = plan {
                assert_eq!(row["built_in"], false);
                assert_eq!(
                    row["scope"],
                    if directory == &project {
                        "project"
                    } else {
                        "global"
                    }
                );
            }
        }
        assert!(!env.db_path().exists() && !env.state_home.join("opencode-rs").exists());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_and_commands_list_builtins_custom_scopes_templates_and_notices() {
    let env = CliEnv::new();

    // Project agents (one overrides a global definition, one skipped with a notice).
    let project_agents = env.workspace.join(".opencode").join("agents");
    std::fs::create_dir_all(&project_agents).expect("project agents dir");
    std::fs::write(
        project_agents.join("reviewer.md"),
        "---\ndescription: Project reviewer agent\nmode: primary\nmodel: test-exported\ntools: read, glob, grep\ntemperature: 0.2\n---\nPROJECT REVIEWER BODY\n",
    )
    .expect("write project reviewer");
    std::fs::write(
        project_agents.join("Bad Name.md"),
        "---\ndescription: invalid name\n---\nSKIPPED\n",
    )
    .expect("write invalid agent");
    let global_agents = env.config_home.join("opencode-rs").join("agents");
    std::fs::create_dir_all(&global_agents).expect("global agents dir");
    std::fs::write(
        global_agents.join("reviewer.md"),
        "---\ndescription: Global reviewer agent\nmode: subagent\n---\nGLOBAL REVIEWER BODY\n",
    )
    .expect("write global reviewer");
    std::fs::write(
        global_agents.join("planner.md"),
        "---\ndescription: Global planner\nmode: all\ntools: read\n---\nPLANNER BODY\n",
    )
    .expect("write global planner");

    let agents = env.run_json(&["agents", "list", "--json"], &[]).await;
    let rows = agents["agents"].as_array().expect("agents array");
    let names: Vec<&str> = rows
        .iter()
        .map(|row| row["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        vec!["build", "explore", "general", "planner", "reviewer"],
        "built-ins first, then customs by name"
    );
    let build = &rows[0];
    assert_eq!(build["mode"], json!("primary"));
    assert_eq!(build["scope"], json!("builtin"));
    assert_eq!(build["built_in"], json!(true));
    assert_eq!(build["model"], Value::Null);
    let explore = &rows[1];
    assert_eq!(explore["mode"], json!("subagent"));
    assert_eq!(explore["built_in"], json!(true));
    assert_eq!(
        explore["model"],
        json!("test-cheap"),
        "built-in Explore shows the configured [agents.explore] model"
    );
    assert_ne!(explore["model"], Value::Null);
    let general = &rows[2];
    assert_eq!(general["mode"], json!("subagent"));
    assert_eq!(general["model"], Value::Null);
    assert!(general["tools"]
        .as_str()
        .unwrap_or_default()
        .contains("except subagent"));

    let planner = rows
        .iter()
        .find(|row| row["name"] == json!("planner"))
        .expect("planner row");
    assert_eq!(planner["scope"], json!("global"));
    assert_eq!(planner["mode"], json!("all"));
    assert_eq!(planner["built_in"], json!(false));
    assert_eq!(planner["tools"], json!("Only: read"));
    assert_eq!(planner["description"], json!("Global planner"));

    let reviewer = rows
        .iter()
        .find(|row| row["name"] == json!("reviewer"))
        .expect("reviewer row");
    assert_eq!(
        reviewer["scope"],
        json!("project"),
        "project overrides global"
    );
    assert_eq!(reviewer["mode"], json!("primary"));
    assert_eq!(reviewer["model"], json!(EXPORTED_MODEL));
    assert_eq!(reviewer["tools"], json!("Only: read, glob, grep"));
    assert_eq!(reviewer["description"], json!("Project reviewer agent"));

    let notices = agents["notices"].to_string();
    assert!(
        notices.contains("Bad Name") || notices.contains("invalid"),
        "invalid agent must surface a loader notice: {notices}"
    );
    // Templates/bodies must not leak into the agent inventory.
    let raw_agents = agents.to_string();
    assert!(!raw_agents.contains("PROJECT REVIEWER BODY"));
    assert!(!raw_agents.contains("GLOBAL REVIEWER BODY"));

    // Human listing: table + loader notice on stderr, clean stdout.
    let human_agents = env.run(&["agents", "list"], &[]).await;
    assert_success(&human_agents, "agents list");
    let out = stdout_of(&human_agents);
    for needle in [
        "NAME",
        "MODE",
        "SCOPE",
        "reviewer",
        "planner",
        "explore",
        "automatic",
    ] {
        assert!(
            out.contains(needle),
            "agents table missing `{needle}`:\n{out}"
        );
    }
    assert!(
        stderr_of(&human_agents).contains("warning: skipped"),
        "agent notices must go to stderr: {}",
        stderr_of(&human_agents)
    );

    // Commands: project release-notes overrides a shadowed global file; global
    // helper stays; one malformed file is skipped with a notice.
    let project_commands = env.workspace.join(".opencode").join("commands");
    std::fs::create_dir_all(&project_commands).expect("project commands dir");
    std::fs::write(
        project_commands.join("release-notes.md"),
        "---\ndescription: Draft release notes\nargument-hint: <version>\n---\nProject template for $ARGUMENTS\n",
    )
    .expect("write project release-notes");
    std::fs::write(
        project_commands.join("broken.md"),
        "---\ndescription: [unterminated\n---\nbody\n",
    )
    .expect("write malformed command");
    let global_commands = env.config_home.join("opencode-rs").join("commands");
    std::fs::create_dir_all(&global_commands).expect("global commands dir");
    std::fs::write(
        global_commands.join("release-notes.md"),
        "---\ndescription: Global release notes\n---\nGlobal template\n",
    )
    .expect("write global release-notes");
    std::fs::write(
        global_commands.join("ship.md"),
        "---\ndescription: Ship it\nagent: reviewer2\nmodel: muse-ember-1.1\nsubtask: true\n---\nShip template body\n",
    )
    .expect("write global ship");

    let commands = env.run_json(&["commands", "list", "--json"], &[]).await;
    let rows = commands["commands"].as_array().expect("commands array");
    let builtin_names: Vec<&str> = rows
        .iter()
        .filter(|row| row["built_in"] == json!(true))
        .map(|row| row["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        builtin_names,
        vec!["plan", "build", "compact", "undo", "redo", "clear", "model", "sessions"]
    );
    let release_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| row["name"] == json!("release-notes"))
        .collect();
    assert_eq!(
        release_rows.len(),
        2,
        "both project and shadowed global files are listed"
    );
    assert_eq!(release_rows[0]["scope"], json!("project"));
    assert_eq!(release_rows[0]["overrides_global"], json!(true));
    assert_eq!(release_rows[0]["shadowed"], json!(false));
    assert_eq!(release_rows[0]["hint"], json!("<version>"));
    assert_eq!(release_rows[0]["description"], json!("Draft release notes"));
    // T91: commands without execution fields omit the optional keys.
    assert_eq!(release_rows[0]["agent"], Value::Null);
    assert_eq!(release_rows[0]["model"], Value::Null);
    assert_eq!(release_rows[0]["subtask"], Value::Null);
    assert_eq!(
        release_rows[0]["template"],
        json!("Project template for $ARGUMENTS")
    );
    assert_eq!(release_rows[1]["scope"], json!("global"));
    assert_eq!(release_rows[1]["shadowed"], json!(true));
    assert_eq!(release_rows[1]["overrides_global"], json!(false));
    assert_eq!(release_rows[1]["template"], json!("Global template"));
    let ship = rows
        .iter()
        .find(|row| row["name"] == json!("ship"))
        .expect("ship command");
    assert_eq!(ship["scope"], json!("global"));
    assert_eq!(ship["built_in"], json!(false));
    assert_eq!(ship["template"], json!("Ship template body"));
    // T91: execution frontmatter is reported by `commands list --json`.
    assert_eq!(ship["agent"], json!("reviewer2"));
    assert_eq!(ship["model"], json!("muse-ember-1.1"));
    assert_eq!(ship["subtask"], json!(true));
    assert!(
        commands["notices"].to_string().contains("broken"),
        "malformed command must be reported in notices: {}",
        commands["notices"]
    );
    assert!(!rows.iter().any(|row| row["name"] == json!("broken")));

    let human_commands = env.run(&["commands", "list"], &[]).await;
    assert_success(&human_commands, "commands list");
    let out = stdout_of(&human_commands);
    for needle in [
        "NAME",
        "release-notes",
        "project (overrides global)",
        "global (shadowed)",
        "<version>",
        "ship",
        "plan",
    ] {
        assert!(
            out.contains(needle),
            "commands table missing `{needle}`:\n{out}"
        );
    }
    assert!(
        stderr_of(&human_commands).contains("warning: skipped"),
        "command notices must go to stderr: {}",
        stderr_of(&human_commands)
    );
    // `--json` output stays pure JSON on stdout even with notices.
    assert!(stderr_of(&env.run(&["commands", "list", "--json"], &[]).await).is_empty());
    assert!(stderr_of(&env.run(&["agents", "list", "--json"], &[]).await).is_empty());
}

// ---------------------------------------------------------------------------
// 4. Durable undo/redo history
// ---------------------------------------------------------------------------

#[tokio::test]
async fn history_closed_receipts_report_one_applied_step_without_replaying_or_leaking() {
    let env = CliEnv::new();
    let session = env.seed_session("private history title", TEST_MODEL);
    let path = "private-history.txt";
    env.write_workspace_file(path, "first");
    let first = env.seed_snapshot(session.id, &[path]).await;
    env.write_workspace_file(path, "second");
    let second = env.seed_snapshot(session.id, &[path]).await;
    env.write_workspace_file(path, "latest");
    let id = session.id.to_string();

    for (step, (action, json, expected)) in [
        ("undo", false, "second"),
        ("undo", true, "first"),
        ("redo", true, "second"),
        ("redo", false, "latest"),
    ]
    .into_iter()
    .enumerate()
    {
        let args = if json {
            vec![action, "--session", &id, "--json"]
        } else {
            vec![action]
        };
        let result = output_without_reader(&env, &args).await;
        assert_eq!(env.read_workspace_file(path), expected, "{args:?}");
        let state: Value =
            serde_json::from_slice(&std::fs::read(env.sidecar_path()).unwrap()).unwrap();
        assert_eq!(state["next_seq"], step + 1, "one durable step per command");
        assert_clean_failure(&result, action, "was applied but printing failed");
        let applied = if action == "undo" { "Undo" } else { "Redo" };
        assert_eq!(
            stderr_of(&result).trim_end(),
            format!("error: {applied} was applied but printing failed. Check the workspace before retrying.")
        );
    }

    let nothing = output_without_reader(&env, &["redo", "--json"]).await;
    assert_clean_failure(&nothing, "redo with an empty stack", "nothing to redo");
    assert!(!stderr_of(&nothing).contains("was applied"));
    assert_eq!(env.read_workspace_file(path), "latest");

    // Fresh readers see both original snapshots and the exact inverse chain.
    for (snapshot, text, remaining) in [(second.id, "second", 1), (first.id, "first", 0)] {
        let receipt = env.run_json(&["undo", "--json"], &[]).await;
        assert_eq!(receipt["snapshot_id"], json!(snapshot));
        assert_eq!(receipt["undo_available"], remaining);
        assert_eq!(receipt["redo_available"], 2 - remaining);
        assert_eq!(env.read_workspace_file(path), text);
    }
    for (text, remaining) in [("second", 1), ("latest", 0)] {
        let receipt = env.run_json(&["redo", "--json"], &[]).await;
        assert_eq!(receipt["redo_available"], remaining);
        assert_eq!(receipt["undo_available"], 2 - remaining);
        assert_eq!(env.read_workspace_file(path), text);
    }
    assert_eq!(
        env.open_repository()
            .list_snapshots(session.id)
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_redo_are_durable_across_processes_and_clear_on_new_edit() {
    let env = CliEnv::new();
    let session = env.seed_session("History session", TEST_MODEL);

    env.write_workspace_file("note.txt", "v0\n");
    let first = env.seed_snapshot(session.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "v1\n");
    let second = env.seed_snapshot(session.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "v2\n");

    // First undo: restores the newest snapshot (v1) and keeps the pre-undo
    // state (v2) as a hidden-Git redo point — no snapshots row is added.
    let undo_one = env.run(&["undo"], &[]).await;
    assert_success(&undo_one, "undo");
    let out = stdout_of(&undo_one);
    assert!(
        out.contains(&format!(
            "Restored snapshot {} for session {}",
            short_id(second.id),
            short_id(session.id)
        )),
        "undo output: {out}"
    );
    assert!(out.contains("note.txt"), "undo lists restored files: {out}");
    assert_eq!(env.read_workspace_file("note.txt"), "v1\n");
    let snapshot_ids = |env: &CliEnv| -> Vec<Uuid> {
        let mut rows = env
            .open_repository()
            .list_snapshots(session.id)
            .expect("list snapshot rows");
        rows.reverse();
        rows.into_iter().map(|snapshot| snapshot.id).collect()
    };
    assert_eq!(
        snapshot_ids(&env),
        vec![first.id, second.id],
        "undo/redo redo points never become persisted snapshot rows"
    );
    let sidecar = env.sidecar_path();
    assert!(
        sidecar.is_file(),
        "durable history sidecar must exist: {}",
        sidecar.display()
    );
    let sidecar_text = std::fs::read_to_string(&sidecar).expect("read history sidecar");
    for content in ["v0", "v1", "v2"] {
        assert!(
            !sidecar_text.contains(&format!("\"{content}")),
            "history sidecar must hold metadata only, never file contents: {sidecar_text}"
        );
    }

    // Second undo (JSON): walks back to the older snapshot (v0).
    let undo_two = env.run_json(&["undo", "--json"], &[]).await;
    assert_eq!(undo_two["action"], json!("undo"));
    assert_eq!(undo_two["session_id"], json!(session.id));
    assert_eq!(undo_two["snapshot_id"], json!(first.id));
    assert_eq!(undo_two["restored_files"], json!(["note.txt"]));
    assert_eq!(undo_two["undo_available"], json!(0));
    assert_eq!(undo_two["redo_available"], json!(2));
    assert_eq!(env.read_workspace_file("note.txt"), "v0\n");

    // Repeated undo at the bottom re-restores idempotently (T58).
    let undo_bottom = env
        .run(&["undo", "--session", &session.id.to_string()], &[])
        .await;
    assert_success(&undo_bottom, "bottom undo");
    assert!(stdout_of(&undo_bottom).contains("Restored snapshot"));
    assert_eq!(env.read_workspace_file("note.txt"), "v0\n");
    assert_eq!(snapshot_ids(&env), vec![first.id, second.id]);

    // Redo across processes: v1 first, then v2; snapshot rows remain untouched.
    let redo_one = env.run_json(&["redo", "--json"], &[]).await;
    assert_eq!(redo_one["action"], json!("redo"));
    assert_eq!(redo_one["session_id"], json!(session.id));
    assert_eq!(redo_one["restored_files"], json!(["note.txt"]));
    assert_eq!(redo_one["undo_available"], json!(1));
    assert_eq!(redo_one["redo_available"], json!(1));
    assert_eq!(env.read_workspace_file("note.txt"), "v1\n");
    assert_eq!(snapshot_ids(&env), vec![first.id, second.id]);

    let redo_two = env.run(&["redo"], &[]).await;
    assert_success(&redo_two, "second redo");
    assert!(stdout_of(&redo_two).starts_with("Redid snapshot "));
    assert!(stdout_of(&redo_two).contains("note.txt"));
    assert_eq!(env.read_workspace_file("note.txt"), "v2\n");
    assert_eq!(snapshot_ids(&env), vec![first.id, second.id]);

    let redo_none = env.run(&["redo"], &[]).await;
    assert_clean_failure(&redo_none, "redo with nothing to redo", "nothing to redo");
    assert_eq!(env.read_workspace_file("note.txt"), "v2\n");
    let redo_json_none = env.run(&["redo", "--json"], &[]).await;
    assert_clean_failure(
        &redo_json_none,
        "redo --json with nothing to redo",
        "nothing to redo",
    );

    // Undo → redo → undo keeps cycling through the same snapshots.
    assert_success(&env.run(&["undo"], &[]).await, "undo before cycle");
    assert_eq!(env.read_workspace_file("note.txt"), "v1\n");
    assert_success(&env.run(&["redo"], &[]).await, "redo in cycle");
    assert_eq!(env.read_workspace_file("note.txt"), "v2\n");
    let cycle = env.run_json(&["undo", "--json"], &[]).await;
    assert_eq!(cycle["redo_available"], json!(1));
    assert_eq!(env.read_workspace_file("note.txt"), "v1\n");

    // A new persisted snapshot (a new edit/turn) invalidates redo and joins the
    // undo branch. It is intentionally NOT a redo point row, so the history
    // sidecar only had one point; the new row triggers redo invalidation.
    env.write_workspace_file("note.txt", "v1.5\n");
    let third = env.seed_snapshot(session.id, &["note.txt"]).await;
    let invalidated = env.run(&["redo"], &[]).await;
    assert_clean_failure(&invalidated, "redo after a new edit", "nothing to redo");
    assert_eq!(env.read_workspace_file("note.txt"), "v1.5\n");
    let after_edit = env.run(&["undo"], &[]).await;
    assert_success(&after_edit, "undo after new edit");
    assert!(stdout_of(&after_edit).contains(&short_id(third.id)));
    assert_eq!(
        env.read_workspace_file("note.txt"),
        "v1.5\n",
        "undoing the new edit restores its pre-edit snapshot"
    );
    let undo_now = env.run_json(&["undo", "--json"], &[]).await;
    assert_eq!(undo_now["snapshot_id"], json!(first.id));
    assert_eq!(undo_now["redo_available"], json!(2));
    assert_eq!(env.read_workspace_file("note.txt"), "v0\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_redo_session_selection_and_clean_errors() {
    let env = CliEnv::new();

    // Fresh environment: clean errors, never a panic or stdout noise.
    let fresh_undo = env.run(&["undo"], &[]).await;
    assert_clean_failure(&fresh_undo, "undo on a fresh workspace", "no snapshot");
    let fresh_redo = env.run(&["redo"], &[]).await;
    assert_clean_failure(&fresh_redo, "redo on a fresh workspace", "nothing to redo");

    // Session A and B each have a snapshot and an undo point.
    let a = env.seed_session("Session A", TEST_MODEL);
    env.write_workspace_file("a.txt", "a0\n");
    env.seed_snapshot(a.id, &["a.txt"]).await;
    env.write_workspace_file("a.txt", "a1\n");
    let b = env.seed_session("Session B", TEST_MODEL);
    env.write_workspace_file("b.txt", "b0\n");
    env.seed_snapshot(b.id, &["b.txt"]).await;
    env.write_workspace_file("b.txt", "b1\n");
    // Session C has no snapshots: undo --session C must say "no snapshot".
    let c = env.seed_session("Session C", TEST_MODEL);

    // No --session picks the most recently updated session with a snapshot: B.
    let undo_b = env.run_json(&["undo", "--json"], &[]).await;
    assert_eq!(undo_b["session_id"], json!(b.id));
    assert_eq!(env.read_workspace_file("b.txt"), "b0\n");

    // Explicit session A undo.
    let undo_a = env
        .run_json(&["undo", "--session", &a.id.to_string(), "--json"], &[])
        .await;
    assert_eq!(undo_a["session_id"], json!(a.id));
    assert_eq!(undo_a["redo_available"], json!(1));
    assert_eq!(env.read_workspace_file("a.txt"), "a0\n");

    // Without --session, redo picks the most recently undone session: A was
    // undone after B, so A is redone first; then B.
    let redo_a = env.run_json(&["redo", "--json"], &[]).await;
    assert_eq!(redo_a["session_id"], json!(a.id));
    assert_eq!(env.read_workspace_file("a.txt"), "a1\n");
    let redo_b = env.run_json(&["redo", "--json"], &[]).await;
    assert_eq!(redo_b["session_id"], json!(b.id));
    assert_eq!(env.read_workspace_file("b.txt"), "b1\n");
    assert_clean_failure(
        &env.run(&["redo"], &[]).await,
        "redo exhausted",
        "nothing to redo",
    );

    // Explicit unknown session ids and no-snapshot/no-redo sessions are clean.
    let unknown = Uuid::new_v4();
    assert_clean_failure(
        &env.run(&["undo", "--session", &unknown.to_string()], &[])
            .await,
        "undo unknown session",
        "was not found",
    );
    assert_clean_failure(
        &env.run(&["redo", "--session", &unknown.to_string()], &[])
            .await,
        "redo unknown session",
        "was not found",
    );
    assert_clean_failure(
        &env.run(&["undo", "--session", &c.id.to_string()], &[])
            .await,
        "undo session without snapshots",
        "no snapshot",
    );
    assert_clean_failure(
        &env.run(&["redo", "--session", &c.id.to_string()], &[])
            .await,
        "redo session without any undo",
        "nothing to redo",
    );

    // Unknown session is rejected even if a valid session exists.
    assert_clean_failure(
        &env.run(&["undo", "--session", &unknown.to_string()], &[])
            .await,
        "undo unknown session while others exist",
        "was not found",
    );
}

async fn other_workspace_snapshot(env: &CliEnv) -> (SessionRecord, SnapshotRecord) {
    let other = env.root.path().join("other-workspace");
    std::fs::create_dir(&other).unwrap();
    let other = canonicalize_workspace(&other).unwrap();
    let session = env.seed_session_in("foreign-private-title", TEST_MODEL, &normalize_path(&other));
    std::fs::write(other.join("note.txt"), "before\n").unwrap();
    let snapshot = GitSnapshotManager::new(other, env.state_home.clone(), env.db_path())
        .unwrap()
        .snapshot(session.id, Uuid::new_v4(), &[PathBuf::from("note.txt")])
        .await
        .unwrap();
    (session, snapshot)
}

#[tokio::test]
async fn undo_redo_reject_foreign_sessions_even_with_an_identical_local_tree() {
    let env = CliEnv::new();
    env.write_workspace_file("note.txt", "before\n");
    let local = env.seed_session("local", TEST_MODEL);
    let saved = env.seed_snapshot(local.id, &["note.txt"]).await;
    let (foreign, foreign_snapshot) = other_workspace_snapshot(&env).await;
    // Absence of an object in this workspace's hidden Git store cannot
    // protect the file. Both sessions really can resolve this tree.
    assert_eq!(saved.git_tree_oid, foreign_snapshot.git_tree_oid);
    env.write_workspace_file("note.txt", "after\n");

    for action in ["undo", "redo"] {
        let output = env
            .run(
                &[action, "--session", &foreign.id.to_string(), "--json"],
                &[],
            )
            .await;
        assert_clean_failure(&output, "foreign session", "was not found");
        assert!(!stderr_of(&output).contains("foreign-private-title"));
        assert!(!stderr_of(&output).contains("note.txt"));
        assert_eq!(env.read_workspace_file("note.txt"), "after\n");
        assert!(!env.sidecar_path().exists());
    }

    let undo = env.run_json(&["undo", "--json"], &[]).await;
    assert_eq!(undo["session_id"], json!(local.id));
    assert_eq!(undo["snapshot_id"], json!(saved.id));
    assert_eq!(env.read_workspace_file("note.txt"), "before\n");
    let sidecar = env.sidecar_path();
    let own = std::fs::read(&sidecar).unwrap();
    assert_clean_failure(
        &env.run(&["redo", "--session", &foreign.id.to_string()], &[])
            .await,
        "foreign redo",
        "was not found",
    );
    assert_eq!(std::fs::read(&sidecar).unwrap(), own);
    let redo = env.run_json(&["redo", "--json"], &[]).await;
    assert_eq!(redo["session_id"], json!(local.id));
    assert_eq!(env.read_workspace_file("note.txt"), "after\n");
    assert!(!std::fs::read_to_string(&sidecar)
        .unwrap()
        .contains(&foreign.id.to_string()));
    assert_eq!(
        env.open_repository().list_snapshots(foreign.id).unwrap(),
        [foreign_snapshot]
    );
    assert_eq!(
        env.open_repository().list_snapshots(local.id).unwrap(),
        [saved]
    );
}

#[tokio::test]
async fn undo_redo_leave_no_history_or_logs_when_absent_unrelated_or_only_foreign() {
    let env = CliEnv::new();
    let id = Uuid::new_v4().to_string();
    for (action, expected) in [("undo", "no snapshots"), ("redo", "nothing to redo")] {
        assert_clean_failure(&env.run(&[action], &[]).await, action, expected);
        assert_clean_failure(
            &env.run(&[action, "--session", &id], &[]).await,
            action,
            "was not found",
        );
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }

    let database = env.db_path();
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch("CREATE TABLE private_other_store(note TEXT);")
        .unwrap();
    let before = std::fs::read(&database).unwrap();
    for action in ["undo", "redo"] {
        let output = env.run(&[action], &[]).await;
        assert_clean_failure(&output, action, "cannot open local session history");
        assert!(!stderr_of(&output).contains("private_other_store"));
        assert_eq!(std::fs::read(&database).unwrap(), before);
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    std::fs::remove_file(&database).unwrap();
    let detached = database.with_file_name("opencode.db-wal");
    std::fs::write(&detached, b"detached").unwrap();
    for action in ["undo", "redo"] {
        assert_clean_failure(
            &env.run(&[action], &[]).await,
            action,
            "cannot open local session history",
        );
        assert_eq!(std::fs::read(&detached).unwrap(), b"detached");
        assert!(!database.exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    std::fs::remove_file(&detached).unwrap();
    let (other, _) = other_workspace_snapshot(&env).await;
    for (action, expected) in [("undo", "no snapshots"), ("redo", "nothing to redo")] {
        let output = env.run(&[action], &[]).await;
        assert_clean_failure(&output, action, expected);
        assert!(!stderr_of(&output).contains(&other.id.to_string()));
        assert!(!env.snapshot_manager().git_dir().exists());
        assert!(!env.sidecar_path().exists());
    }
    let log = env.state_home.join("opencode-rs/debug.log");
    assert!(!log.exists());
    let explicit = env.run(&["--log-level", "debug", "undo"], &[]).await;
    assert_clean_failure(&explicit, "undo with logging", "no snapshots");
    assert!(log.is_file());
}

#[tokio::test]
async fn implicit_redo_ignores_a_newer_foreign_stack_even_when_both_trees_are_present() {
    let mut env = CliEnv::new();
    let local = env.seed_session("local", TEST_MODEL);
    env.write_workspace_file("note.txt", "before\n");
    env.seed_snapshot(local.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "after\n");
    let (foreign, _) = other_workspace_snapshot(&env).await;
    let mut other = canonicalize_workspace(&env.root.path().join("other-workspace")).unwrap();
    for session in [local.id, foreign.id] {
        if session == foreign.id {
            std::mem::swap(&mut env.workspace, &mut other);
            env.write_workspace_file("note.txt", "after\n");
        }
        let undo = env.run_json(&["undo", "--json"], &[]).await;
        assert_eq!(undo["session_id"], json!(session));
    }
    let original = std::fs::read(env.sidecar_path()).unwrap();
    let mut older_cli: Value = serde_json::from_slice(&original).unwrap();
    std::mem::swap(&mut env.workspace, &mut other);
    let sidecar = env.sidecar_path();
    let mut mixed: Value = serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    let other_id = foreign.id.to_string();
    let other_stack = &mut older_cli["sessions"][&other_id];
    assert_eq!(
        other_stack["redo"][0]["snapshot"]["git_tree_oid"],
        mixed["sessions"][local.id.to_string()]["redo"][0]["snapshot"]["git_tree_oid"]
    );
    other_stack["touched"] = json!(100);
    mixed["sessions"][&other_id] = other_stack.take();
    std::fs::write(&sidecar, serde_json::to_vec(&mixed).unwrap()).unwrap();
    let redo = env.run_json(&["redo", "--json"], &[]).await;
    assert_eq!(redo["session_id"], json!(local.id));
    assert_eq!(env.read_workspace_file("note.txt"), "after\n");
    let unchanged = std::fs::read(&sidecar).unwrap();
    assert_clean_failure(
        &env.run(&["redo"], &[]).await,
        "only foreign point",
        "nothing to redo",
    );
    assert_eq!(std::fs::read(&sidecar).unwrap(), unchanged);
    env.workspace = other;
    assert_eq!(env.read_workspace_file("note.txt"), "before\n");
    assert_eq!(std::fs::read(env.sidecar_path()).unwrap(), original);
}

#[tokio::test]
async fn undo_redo_refuse_relinked_history_without_touching_a_session() {
    let env = CliEnv::new();
    let local = env.seed_session("local", TEST_MODEL);
    env.write_workspace_file("note.txt", "before\n");
    env.seed_snapshot(local.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "after\n");
    let database = env.db_path();
    let linked = env.root.path().join("other.db");
    std::fs::hard_link(&database, &linked).unwrap();
    let bytes = std::fs::read(&linked).unwrap();
    for action in ["undo", "redo"] {
        let result = env
            .run(&[action, "--session", &local.id.to_string()], &[])
            .await;
        assert_clean_failure(&result, action, "cannot open local session history");
        assert_eq!(std::fs::read(&database).unwrap(), bytes);
        assert_eq!(env.read_workspace_file("note.txt"), "after\n");
        assert!(!env.sidecar_path().exists());
    }
}

#[tokio::test]
async fn redo_requires_its_own_session_snapshot_message_scope_and_unused_id() {
    let env = CliEnv::new();
    let local = env.seed_session("local", TEST_MODEL);
    env.write_workspace_file("note.txt", "before\n");
    let saved = env.seed_snapshot(local.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "after\n");
    let (foreign, other) = other_workspace_snapshot(&env).await;
    let id = local.id.to_string();
    env.run_json(&["undo", "--session", &id, "--json"], &[])
        .await;
    env.write_workspace_file("private-file", "protected\n");
    let sidecar = env.sidecar_path();
    let valid: Value = serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    for (key, value) in [
        ("session_id", json!(foreign.id)),
        ("message_id", json!(Uuid::new_v4())),
        ("files", json!(["private-file"])),
        ("files", json!(["note.txt", "note.txt"])),
        ("id", json!(other.id)),
        ("id", json!(saved.id)),
        ("undo_snapshot_id", json!(other.id)),
        ("origin", Value::Null),
        ("origin", json!({"tree": saved.git_tree_oid})),
        (
            "origin",
            json!({"tree": saved.git_tree_oid, "session_created_at": local.created_at + 1, "snapshot_created_at": saved.created_at}),
        ),
    ] {
        let mut corrupt = valid.clone();
        let point = &mut corrupt["sessions"][&id]["redo"][0];
        if matches!(key, "undo_snapshot_id" | "origin") {
            point[key] = value;
        } else {
            point["snapshot"][key] = value;
        }
        let invalid = serde_json::to_vec(&corrupt).unwrap();
        std::fs::write(&sidecar, &invalid).unwrap();
        for args in [&["redo", "--session", &id][..], &["redo"][..]] {
            let output = env.run(args, &[]).await;
            assert_clean_failure(&output, key, "nothing to redo");
            assert!(!stderr_of(&output).contains("private-file"));
            assert_eq!(env.read_workspace_file("note.txt"), "before\n");
            assert_eq!(env.read_workspace_file("private-file"), "protected\n");
            assert_eq!(std::fs::read(&sidecar).unwrap(), invalid);
            assert_eq!(
                env.open_repository().list_snapshots(foreign.id).unwrap(),
                std::slice::from_ref(&other)
            );
            assert_eq!(
                env.open_repository().list_snapshots(local.id).unwrap(),
                std::slice::from_ref(&saved)
            );
        }
    }
    std::fs::write(&sidecar, serde_json::to_vec(&valid).unwrap()).unwrap();
    let repo = env.open_repository();
    let mut replaced = saved.clone();
    replaced.created_at += 1;
    assert!(repo.delete_snapshot(saved.id).unwrap());
    repo.insert_snapshot(&replaced).unwrap();
    let output = env.run(&["redo"], &[]).await;
    assert_clean_failure(&output, "replaced original", "nothing to redo");
    assert_eq!(env.read_workspace_file("note.txt"), "before\n");
    assert!(repo.delete_snapshot(saved.id).unwrap());
    repo.insert_snapshot(&saved).unwrap();
    let mut legacy = valid;
    legacy["sessions"][&id]["redo"][0]
        .as_object_mut()
        .unwrap()
        .remove("origin");
    std::fs::write(&sidecar, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_success(&env.run(&["redo"], &[]).await, "original v1 redo");
    assert_eq!(env.read_workspace_file("note.txt"), "after\n");
}

#[tokio::test]
async fn runtime_undo_uses_existing_history_and_only_the_current_workspace() {
    use opencode_tui::runtime::{self, RuntimeError};

    // Isolate runtime::undo's environment from other tests, even when run
    // in parallel. The child sees only the synthetic profile created here.
    const ROOT: &str = "TRUONGCODE_TEST_RUNTIME_UNDO_ROOT";
    let Some(root) = std::env::var_os(ROOT) else {
        let env = CliEnv::new();
        let mut command = env.fixture_program(
            std::env::current_exe().unwrap(),
            &[
                "--exact",
                "runtime_undo_uses_existing_history_and_only_the_current_workspace",
            ],
        );
        let output = command.env(ROOT, &env.workspace).output().await.unwrap();
        assert_success(&output, "runtime undo child");
        assert!(stdout_of(&output).contains("1 passed"));
        return;
    };
    let root = PathBuf::from(root);
    assert_eq!(canonicalize_workspace(Path::new(".")).unwrap(), root);
    let paths = runtime::config_paths(&root).unwrap();
    let db = runtime::database_path(&paths);
    assert!(!paths.data_dir.exists());
    let unknown = Uuid::new_v4();
    assert!(matches!(
        runtime::undo(&root, None).await,
        Err(RuntimeError::NoSnapshots)
    ));
    assert!(
        matches!(runtime::undo(&root, Some(unknown)).await, Err(RuntimeError::SessionNotFound(id)) if id == unknown)
    );
    assert!(!paths.data_dir.exists());
    std::fs::create_dir(&paths.data_dir).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE other_app_private_store(x);")
        .unwrap();
    let before = std::fs::read(&db).unwrap();
    let error = runtime::undo(&root, None).await.unwrap_err().to_string();
    assert!(!error.contains("other_app_private_store"));
    assert_eq!(std::fs::read(&db).unwrap(), before);
    std::fs::remove_file(&db).unwrap();

    let repository = SqliteRepository::open(&db).unwrap();
    let file = root.join("note.txt");
    let mut records = Vec::new();
    for directory in [&root, &root.with_file_name("other-workspace")] {
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(directory.join("note.txt"), "before\n").unwrap();
        let session = repository
            .create_session(&NewSession::new(normalize_path(directory), TEST_MODEL))
            .unwrap();
        let manager =
            GitSnapshotManager::with_default_state_dir(directory.clone(), db.clone()).unwrap();
        records.push(
            manager
                .snapshot(session.id, Uuid::new_v4(), &[PathBuf::from("note.txt")])
                .await
                .unwrap(),
        );
    }
    let local = &records[0];
    let foreign = &records[1];
    assert_eq!(local.git_tree_oid, foreign.git_tree_oid);
    std::fs::write(&file, "after\n").unwrap();
    assert!(
        matches!(runtime::undo(&root, Some(foreign.session_id)).await,
        Err(RuntimeError::SessionNotFound(id)) if id == foreign.session_id)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "after\n");
    for requested in [None, Some(local.session_id)] {
        std::fs::write(&file, "after\n").unwrap();
        let restored = runtime::undo(&root, requested).await.unwrap();
        assert_eq!(&restored.snapshot, local);
        assert_eq!(restored.restored_files, ["note.txt"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n");
    }
    assert!(repository.delete_snapshot(local.id).unwrap());
    std::fs::write(&file, "after\n").unwrap();
    assert!(matches!(
        runtime::undo(&root, None).await,
        Err(RuntimeError::NoSnapshots)
    ));
    assert!(
        matches!(runtime::undo(&root, Some(local.session_id)).await, Err(RuntimeError::NoSnapshot(id)) if id == local.session_id)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "after\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_or_foreign_history_sidecar_never_blocks_undo() {
    let env = CliEnv::new();
    let session = env.seed_session("Corrupt sidecar", TEST_MODEL);
    env.write_workspace_file("note.txt", "v0\n");
    env.seed_snapshot(session.id, &["note.txt"]).await;
    env.write_workspace_file("note.txt", "v1\n");

    // A corrupt sidecar is ignored: undo still works and rewrites valid JSON.
    let sidecar = env.sidecar_path();
    std::fs::create_dir_all(sidecar.parent().expect("sidecar parent")).expect("sidecar dir");
    std::fs::write(&sidecar, "{ this is not json").expect("write corrupt sidecar");
    let undo = env.run(&["undo"], &[]).await;
    assert_success(&undo, "undo with corrupt sidecar");
    assert_eq!(env.read_workspace_file("note.txt"), "v0\n");
    let rewritten: Value =
        serde_json::from_str(&std::fs::read_to_string(&sidecar).expect("read sidecar"))
            .expect("sidecar rewritten as valid JSON");
    assert_eq!(rewritten["version"], json!(1));

    // A sidecar with an unknown version is also ignored (fresh redo stack).
    std::fs::write(&sidecar, r#"{"version": 999, "sessions": {}}"#).expect("write future sidecar");
    let redo = env.run(&["redo"], &[]).await;
    assert_clean_failure(&redo, "redo with ignored future sidecar", "nothing to redo");
}

// ---------------------------------------------------------------------------
// 5. export / import
// ---------------------------------------------------------------------------

fn png_bytes() -> Vec<u8> {
    // Only the PNG signature is required by the core MIME/magic validation.
    vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]
}

fn rich_session(env: &CliEnv) -> (SessionRecord, Vec<Message>) {
    let session = env.seed_session("  Export\tRoundtrip  ", EXPORTED_MODEL);
    let image_data = encode_base64(&png_bytes());
    let m1 = env.seed_message(
        session.id,
        Role::User,
        vec![
            MessagePart::Text {
                text: "hello export".to_owned(),
            },
            MessagePart::Image {
                media_type: "image/png".to_owned(),
                data: image_data.clone(),
                name: Some("../pic.png".to_owned()),
            },
        ],
        1_700_000_000_001,
    );
    let m2 = env.seed_message(
        session.id,
        Role::Assistant,
        vec![
            MessagePart::Reasoning {
                text: "thinking about it".to_owned(),
                signature: Some("sig-123".to_owned()),
            },
            MessagePart::ToolCall {
                call_id: "call_1".to_owned(),
                name: "read".to_owned(),
                arguments: json!({ "path": "note.txt" }),
            },
            MessagePart::StepMeta {
                model_id: EXPORTED_MODEL.to_owned(),
                input_tokens: 10,
                output_tokens: 20,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: 0.0125,
            },
        ],
        1_700_000_000_002,
    );
    let m3 = env.seed_message(
        session.id,
        Role::Tool,
        vec![MessagePart::ToolResult {
            call_id: "call_1".to_owned(),
            name: "read".to_owned(),
            output: "file body".to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: vec![ToolResultImage::new(
                "image/png",
                image_data.clone(),
                Some("shot.png".to_owned()),
            )],
        }],
        1_700_000_000_003,
    );
    let m4 = env.seed_message(
        session.id,
        Role::Assistant,
        vec![MessagePart::Compaction {
            summary: "compacted summary".to_owned(),
            compacted_up_to_message_id: m2.id,
        }],
        1_700_000_000_004,
    );
    let m5 = env.seed_message(
        session.id,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "done".to_owned(),
        }],
        1_700_000_000_005,
    );
    (session, vec![m1, m2, m3, m4, m5])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_import_roundtrip_preserves_parts_and_creates_fresh_session() {
    let env = CliEnv::new();
    let (source, source_messages) = rich_session(&env);

    // Default export (no args) picks the most recent session in the workspace
    // and writes the deterministic T20 payload to stdout.
    let first = env.run(&["export"], &[]).await;
    assert_success(&first, "export default");
    let first_payload: Value = serde_json::from_str(stdout_of(&first).trim()).expect("export JSON");
    assert_eq!(
        first_payload["session"]["id"],
        json!(source.id),
        "default export picks the newest workspace session"
    );
    assert_eq!(
        first_payload["workspace_path"],
        json!(normalize_path(&env.workspace))
    );
    assert_eq!(
        first_payload["session"]["title"],
        json!("  Export\tRoundtrip  ")
    );
    assert_eq!(first_payload["session"]["model_id"], json!(EXPORTED_MODEL));
    assert_eq!(first_payload["session"]["mode"], json!("build"));
    assert_eq!(
        first_payload["messages"]
            .as_array()
            .expect("messages")
            .len(),
        5
    );
    let export_keys: Vec<&str> = first_payload
        .as_object()
        .expect("export object")
        .keys()
        .map(String::as_str)
        .collect();
    for key in ["session", "workspace_path", "messages"] {
        assert!(
            export_keys.contains(&key),
            "export missing `{key}`: {export_keys:?}"
        );
    }
    for key in [
        "id",
        "parent_id",
        "title",
        "mode",
        "model_id",
        "created_at",
        "updated_at",
    ] {
        assert!(
            first_payload["session"].get(key).is_some(),
            "export session missing `{key}`"
        );
    }
    assert_eq!(
        first_payload["messages"][0]["parts"][1]["type"],
        json!("image")
    );
    assert_eq!(
        first_payload["messages"][1]["parts"][1]["type"],
        json!("tool_call")
    );
    assert_eq!(
        first_payload["messages"][2]["parts"][0]["images"][0]["name"],
        json!("shot.png")
    );
    assert_eq!(
        first_payload["messages"][3]["parts"][0]["type"],
        json!("compaction")
    );

    // Deterministic: exporting the same session twice is byte-identical.
    let second = env.run(&["export", &source.id.to_string()], &[]).await;
    assert_success(&second, "export explicit session");
    assert_eq!(
        stdout_of(&first),
        stdout_of(&second),
        "export must be deterministic"
    );
    // `--json` without -o still prints the export payload itself.
    let with_json_flag = env
        .run(&["export", &source.id.to_string(), "--json"], &[])
        .await;
    assert_success(&with_json_flag, "export --json to stdout");
    assert_eq!(stdout_of(&first), stdout_of(&with_json_flag));

    // Export to a file (human confirmation + --json summary).
    let out_path = env.root.path().join("exported.json");
    let out_path_str = out_path.to_string_lossy().into_owned();
    let to_file = env
        .run(
            &["export", &source.id.to_string(), "-o", &out_path_str],
            &[],
        )
        .await;
    assert_success(&to_file, "export -o");
    assert!(stdout_of(&to_file).contains("Exported session"));
    assert!(stdout_of(&to_file).contains(&out_path_str));
    assert!(stdout_of(&to_file).contains("5 messages"));
    let file_payload = std::fs::read_to_string(&out_path).expect("read exported file");
    assert_eq!(file_payload, stdout_of(&first));
    // No temp files remain beside the destination.
    let leftovers: Vec<String> = std::fs::read_dir(env.root.path())
        .expect("read root")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic export left temp files: {leftovers:?}"
    );

    let summary_path = env.root.path().join("exported2.json");
    let summary_path_str = summary_path.to_string_lossy().into_owned();
    let summary = env
        .run_json(
            &[
                "export",
                &source.id.to_string(),
                "-o",
                &summary_path_str,
                "--json",
            ],
            &[],
        )
        .await;
    assert_eq!(summary["session_id"], json!(source.id));
    assert_eq!(summary["messages"], json!(5));
    assert_eq!(summary["title"], json!("  Export\tRoundtrip  "));
    assert_eq!(
        summary["bytes"],
        json!(std::fs::read_to_string(&summary_path).expect("read").len())
    );
    assert_eq!(summary["path"], json!(summary_path_str));

    // --- import: hash the source's title/workspace to prove what is ignored. ---
    let mut payload = first_payload.clone();
    payload["workspace_path"] = json!("/somewhere/else/project");
    payload["session"]["id"] = json!(Uuid::new_v4());
    payload["session"]["title"] = json!("  My\tImported\nTitle  ");
    let import_path = env.root.path().join("to-import.json");
    std::fs::write(
        &import_path,
        serde_json::to_string_pretty(&payload).expect("serialize"),
    )
    .expect("write import file");

    // Without a provider key the exported model is unavailable: falls back to
    // the configured current model. `--json` reports the result.
    let imported = env
        .run_json(&["import", &import_path.to_string_lossy(), "--json"], &[])
        .await;
    let imported_id = Uuid::parse_str(imported["session_id"].as_str().expect("session id"))
        .expect("imported uuid");
    assert_ne!(imported_id, source.id);
    assert_eq!(imported["title"], json!("My Imported Title"));
    assert_eq!(imported["messages"], json!(5));
    assert_eq!(imported["parts"], json!(8));
    assert_eq!(imported["mode"], json!("build"));
    assert_eq!(
        imported["model_id"],
        json!(TEST_MODEL),
        "missing key → current model"
    );
    assert_eq!(
        imported["workspace_path"],
        json!(normalize_path(&env.workspace)),
        "source workspace is ignored; import targets the current workspace"
    );
    assert_ne!(imported["workspace_path"], json!("/somewhere/else/project"));

    let repository = env.open_repository();
    assert_eq!(repository.list_sessions().expect("sessions").len(), 2);
    let stored = repository
        .get_session(imported_id)
        .expect("get imported session")
        .expect("imported session row");
    assert_eq!(stored.title, "My Imported Title");
    assert_eq!(stored.workspace_path, normalize_path(&env.workspace));
    assert_eq!(stored.model_id, TEST_MODEL);
    let messages = repository
        .load_messages(imported_id)
        .expect("load imported messages");
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages[0].created_at, 1_700_000_000_001,
        "message timestamps preserved"
    );
    assert_eq!(messages[4].created_at, 1_700_000_000_005);
    // Fresh ids, order and parts preserved; source session/message ids never reused.
    for message in &messages {
        assert_ne!(message.id, source_messages[0].id);
        assert_eq!(message.session_id, imported_id);
        for original in &source_messages {
            assert_ne!(message.id, original.id);
        }
    }
    assert_eq!(
        messages[0].parts,
        source_messages[0]
            .parts
            .clone()
            .into_iter()
            .map(|part| match part {
                MessagePart::Image {
                    media_type,
                    data,
                    name: _,
                } => MessagePart::Image {
                    media_type,
                    data,
                    name: Some("pic.png".to_owned()),
                },
                other => other,
            })
            .collect::<Vec<_>>(),
        "text and image parts round-trip (display name sanitized to a basename)"
    );
    assert_eq!(messages[1].parts[0], source_messages[1].parts[0]);
    assert_eq!(messages[1].parts[1], source_messages[1].parts[1]);
    assert_eq!(messages[1].parts[2], source_messages[1].parts[2]);
    assert_eq!(messages[2].parts[0], source_messages[2].parts[0]);
    assert_eq!(
        messages[2].parts[0],
        MessagePart::ToolResult {
            call_id: "call_1".to_owned(),
            name: "read".to_owned(),
            output: "file body".to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: vec![ToolResultImage::new(
                "image/png",
                encode_base64(&png_bytes()),
                Some("shot.png".to_owned())
            )],
        }
    );
    assert_eq!(
        messages[3].parts[0],
        MessagePart::Compaction {
            summary: "compacted summary".to_owned(),
            compacted_up_to_message_id: messages[1].id,
        },
        "compaction pointer must be remapped to the imported message id"
    );
    assert_eq!(messages[4].parts, source_messages[4].parts);

    // With a usable provider key, the exported model id is preserved instead.
    let imported_with_key = env
        .run_json(
            &["import", &import_path.to_string_lossy(), "--json"],
            &[("TEST_API_KEY", "super-secret-import-key")],
        )
        .await;
    assert_eq!(imported_with_key["model_id"], json!(EXPORTED_MODEL));
    assert_ne!(imported_with_key["session_id"], imported["session_id"]);
    let raw = imported_with_key.to_string();
    assert!(!raw.contains("super-secret-import-key"));
    assert_eq!(
        env.open_repository()
            .list_sessions()
            .expect("sessions")
            .len(),
        3
    );

    // Human import output includes the full id, title and message count.
    let human_import = env
        .run(&["import", &import_path.to_string_lossy()], &[])
        .await;
    assert_success(&human_import, "import human");
    let out = stdout_of(&human_import);
    assert!(out.contains("Imported session "), "import output: {out}");
    assert!(out.contains("My Imported Title"));
    assert!(out.contains("messages: 5 (8 parts)"));
    assert_eq!(
        env.open_repository()
            .list_sessions()
            .expect("sessions")
            .len(),
        4
    );
    assert!(
        !out.contains("super-secret"),
        "import must never print provider secrets: {out}"
    );

    // Re-exporting the imported session round-trips the parts and the new ids.
    let reexport = env
        .run(&["export", imported_id.to_string().as_str()], &[])
        .await;
    assert_success(&reexport, "re-export imported");
    let reexport_payload: Value =
        serde_json::from_str(stdout_of(&reexport).trim()).expect("re-export JSON");
    assert_eq!(reexport_payload["session"]["id"], json!(imported_id));
    assert_eq!(
        reexport_payload["session"]["title"],
        json!("My Imported Title")
    );
    assert_eq!(
        reexport_payload["messages"]
            .as_array()
            .expect("messages")
            .len(),
        5
    );
    assert_eq!(
        reexport_payload["messages"][3]["parts"][0]["compacted_up_to_message_id"],
        json!(messages[1].id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_and_import_validate_inputs_and_leave_no_partial_state() {
    let env = CliEnv::new();
    let session = env.seed_session("Only session", TEST_MODEL);
    env.seed_message(
        session.id,
        Role::User,
        vec![MessagePart::Text {
            text: "hi".to_owned(),
        }],
        1_700_000_000_001,
    );
    env.seed_message(
        session.id,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "hello".to_owned(),
        }],
        1_700_000_000_002,
    );
    let exported = env.run(&["export"], &[]).await;
    assert_success(&exported, "seed export");
    let base: Value = serde_json::from_str(stdout_of(&exported).trim()).expect("export JSON");

    // --- export errors ------------------------------------------------------
    assert_clean_failure(
        &env.run(&["export", &Uuid::new_v4().to_string()], &[]).await,
        "export unknown session",
        "was not found",
    );
    let directory = env.root.path().join("a-directory");
    std::fs::create_dir_all(&directory).expect("create dir");
    assert_clean_failure(
        &env.run(&["export", "-o", &directory.to_string_lossy()], &[])
            .await,
        "export to a directory",
        "is a directory",
    );
    let missing_parent = env.root.path().join("missing").join("out.json");
    assert_clean_failure(
        &env.run(&["export", "-o", &missing_parent.to_string_lossy()], &[])
            .await,
        "export with missing parent dir",
        "parent directory",
    );
    let empty_env = CliEnv::new();
    assert_clean_failure(
        &empty_env.run(&["export"], &[]).await,
        "export with no sessions",
        "no sessions in this workspace",
    );

    // --- import errors: all validated before any row is created -------------
    let sessions_before = env
        .open_repository()
        .list_sessions()
        .expect("sessions")
        .len();
    assert_eq!(sessions_before, 1);

    let missing = env.root.path().join("nope.json");
    assert_clean_failure(
        &env.run(&["import", &missing.to_string_lossy()], &[]).await,
        "import missing file",
        "was not found",
    );

    let directory_json = env.root.path().join("folder.json");
    std::fs::create_dir_all(&directory_json).expect("create .json dir");
    assert_clean_failure(
        &env.run(&["import", &directory_json.to_string_lossy()], &[])
            .await,
        "import directory",
        "directory",
    );

    let not_json = env.root.path().join("session.txt");
    std::fs::write(&not_json, "{}").expect("write txt");
    assert_clean_failure(
        &env.run(&["import", &not_json.to_string_lossy()], &[]).await,
        "import non-.json file",
        ".json",
    );

    let write_file = |name: &str, content: &str| -> PathBuf {
        let path = env.root.path().join(name);
        std::fs::write(&path, content).expect("write invalid import");
        path
    };

    let empty = write_file("empty.json", "   \n");
    assert_clean_failure(
        &env.run(&["import", &empty.to_string_lossy()], &[]).await,
        "import empty file",
        "empty",
    );
    let bad_json = write_file("bad.json", "{ not json");
    assert_clean_failure(
        &env.run(&["import", &bad_json.to_string_lossy()], &[]).await,
        "import malformed JSON",
        "not valid JSON",
    );
    let wrong_shape = write_file("shape.json", r#"{"session": {}, "messages": "nope"}"#);
    assert_clean_failure(
        &env.run(&["import", &wrong_shape.to_string_lossy()], &[])
            .await,
        "import wrong shape",
        "not a valid TruongCode session export",
    );

    let mut duplicate = base.clone();
    duplicate["messages"][0]["id"] = duplicate["messages"][1]["id"].clone();
    let duplicate_path = write_file("duplicate.json", &duplicate.to_string());
    assert_clean_failure(
        &env.run(&["import", &duplicate_path.to_string_lossy()], &[])
            .await,
        "import duplicate message ids",
        "duplicate message ids",
    );

    let mut bad_role = base.clone();
    bad_role["messages"][0]["role"] = json!("overlord");
    let bad_role_path = write_file("role.json", &bad_role.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_role_path.to_string_lossy()], &[])
            .await,
        "import invalid role",
        "not a valid TruongCode session export",
    );

    let mut bad_time = base.clone();
    bad_time["messages"][0]["created_at"] = json!(-5);
    let bad_time_path = write_file("time.json", &bad_time.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_time_path.to_string_lossy()], &[])
            .await,
        "import negative message timestamp",
        "invalid timestamp",
    );

    let mut bad_session_time = base.clone();
    bad_session_time["session"]["created_at"] = json!(-1);
    let bad_session_time_path = write_file("session-time.json", &bad_session_time.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_session_time_path.to_string_lossy()], &[])
            .await,
        "import negative session timestamp",
        "invalid session timestamp",
    );

    let mut bad_call = base.clone();
    bad_call["messages"][0]["parts"] = json!([{
        "type": "tool_call",
        "call_id": "  ",
        "name": "read",
        "arguments": {}
    }]);
    let bad_call_path = write_file("call.json", &bad_call.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_call_path.to_string_lossy()], &[])
            .await,
        "import empty tool call id",
        "empty tool call id",
    );

    let mut bad_image = base.clone();
    bad_image["messages"][0]["parts"] = json!([{
        "type": "image",
        "media_type": "image/png",
        "data": encode_base64(b"GIF89a-not-a-png"),
        "name": "mismatch.png"
    }]);
    let bad_image_path = write_file("image.json", &bad_image.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_image_path.to_string_lossy()], &[])
            .await,
        "import MIME-mismatched image",
        "invalid image attachment",
    );

    let mut too_many_images = base.clone();
    let image_part = json!({
        "type": "image",
        "media_type": "image/png",
        "data": encode_base64(&png_bytes()),
        "name": "a.png"
    });
    too_many_images["messages"][0]["parts"] = Value::Array(vec![image_part; 5]);
    let too_many_path = write_file("many-images.json", &too_many_images.to_string());
    assert_clean_failure(
        &env.run(&["import", &too_many_path.to_string_lossy()], &[])
            .await,
        "import too many images",
        "too many images",
    );

    let mut bad_tool_image = base.clone();
    bad_tool_image["messages"][0]["role"] = json!("tool");
    bad_tool_image["messages"][0]["parts"] = json!([{
        "type": "tool_result",
        "call_id": "c1",
        "name": "browser_screenshot",
        "output": "shot",
        "images": [{ "media_type": "image/png", "data": "not base64", "name": "x.png" }]
    }]);
    let bad_tool_image_path = write_file("tool-image.json", &bad_tool_image.to_string());
    assert_clean_failure(
        &env.run(&["import", &bad_tool_image_path.to_string_lossy()], &[])
            .await,
        "import invalid tool-result image",
        "invalid tool-result image",
    );

    let mut too_many_messages = base.clone();
    let one_message = json!({
        "role": "user",
        "parts": [{ "type": "text", "text": "x" }]
    });
    too_many_messages["messages"] = Value::Array(vec![one_message; 10_001]);
    let too_many_messages_path = write_file("many-messages.json", &too_many_messages.to_string());
    assert_clean_failure(
        &env.run(&["import", &too_many_messages_path.to_string_lossy()], &[])
            .await,
        "import too many messages",
        "too many messages",
    );

    // No invalid import created a session (or a partial message row).
    let repository = env.open_repository();
    assert_eq!(repository.list_sessions().expect("sessions").len(), 1);
    assert_eq!(
        repository
            .load_messages(session.id)
            .expect("messages")
            .len(),
        2
    );

    // Valid import still works afterwards (atomic failure left no residue).
    let valid_path = env.root.path().join("valid.json");
    std::fs::write(&valid_path, base.to_string()).expect("write valid import");
    let valid = env
        .run(&["import", &valid_path.to_string_lossy()], &[])
        .await;
    assert_success(&valid, "valid import after rejected imports");
    assert_eq!(
        env.open_repository()
            .list_sessions()
            .expect("sessions")
            .len(),
        2
    );
}

// ---------------------------------------------------------------------------
// 6. review
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_session_source_lists_changed_files_with_counts_and_baseline() {
    let env = CliEnv::new();
    let session = env.seed_session("Review session", TEST_MODEL);

    env.write_workspace_file("tracked.txt", "line one\nline two\n");
    env.seed_snapshot(session.id, &["tracked.txt"]).await;
    env.write_workspace_file("tracked.txt", "line one\nline two changed\n");
    // Created after the baseline snapshot and never snapshotted: NOT in scope.
    env.write_workspace_file("unrelated.txt", "not touched by the session\n");

    let review = env
        .run_json(&["review", &session.id.to_string(), "--json"], &[])
        .await;
    assert_eq!(review["source"], json!("session"));
    assert_eq!(review["session_id"], json!(session.id));
    assert_eq!(review["baseline"]["snapshots"], json!(1));
    assert!(review["baseline"]["snapshot_id"].is_string());
    let files = review["files"].as_array().expect("files");
    assert_eq!(
        files.len(),
        1,
        "only session snapshot paths are reviewed: {review}"
    );
    let file = &files[0];
    assert_eq!(file["path"], json!("tracked.txt"));
    assert_eq!(file["status"], json!("modified"));
    assert_eq!(file["additions"], json!(1));
    assert_eq!(file["deletions"], json!(1));
    assert_eq!(file["binary"], json!(false));
    assert_eq!(file["truncated"], json!(false));
    let diff = file["diff"].as_str().expect("diff");
    assert!(diff.contains("-line two"), "diff: {diff}");
    assert!(diff.contains("+line two changed"), "diff: {diff}");
    assert_eq!(review["totals"]["files"], json!(1));
    assert_eq!(review["totals"]["additions"], json!(1));
    assert_eq!(review["totals"]["deletions"], json!(1));
    assert_eq!(review["totals"]["truncated"], json!(false));

    // Human summary: baseline, file row with status + counts, totals, no diff.
    let human = env.run(&["review", &session.id.to_string()], &[]).await;
    assert_success(&human, "review session human");
    let out = stdout_of(&human);
    for needle in [
        "Review source: session",
        "Baseline: snapshot",
        "STATUS",
        "ADDED",
        "DELETED",
        "modified",
        "+1",
        "-1",
        "tracked.txt",
        "Totals: 1 file, +1 -1",
        "Unified diffs are omitted here",
    ] {
        assert!(
            out.contains(needle),
            "review summary missing `{needle}`:\n{out}"
        );
    }
    assert!(
        !out.contains("unrelated.txt"),
        "out-of-scope file leaked: {out}"
    );
    assert!(
        !out.contains("@@"),
        "human review summary must not dump the diff: {out}"
    );

    // No --session: picks the most recent workspace session with a snapshot.
    let implicit = env.run_json(&["review", "--json"], &[]).await;
    assert_eq!(implicit["session_id"], json!(session.id));

    // A session with no snapshots is a valid empty review (exit 0) when passed
    // explicitly; `--source session` human output explains the missing baseline.
    let empty_session = env.seed_session("Empty session", TEST_MODEL);
    let empty = env
        .run(&["review", &empty_session.id.to_string()], &[])
        .await;
    assert_success(&empty, "review session without snapshots");
    let out = stdout_of(&empty);
    assert!(out.contains("Baseline: none"), "empty review output: {out}");
    assert!(out.contains("No changes."), "empty review output: {out}");
    assert!(
        out.contains("Totals: 0 files, +0 -0"),
        "empty review output: {out}"
    );
}

#[tokio::test]
async fn review_git_honors_checkout_crlf_without_running_global_filters() {
    let env = CliEnv::new();
    git(&env.workspace, &["init", "-q", "-b", "main"]);
    env.write_workspace_file(".gitattributes", "*.txt filter=never\n");
    env.write_workspace_file("original.txt", "first\nsecond\n");
    env.write_workspace_file("modified.txt", "before\n");
    git(&env.workspace, &["-c", "core.autocrlf=false", "add", "-A"]);
    git(&env.workspace, &["commit", "-q", "-m", "initial"]);
    // Simulate a Windows checkout under a user-scope line-ending policy.
    // The policy must survive isolation, but a user filter must not run.
    std::fs::write(env.home.join(".gitconfig"),"[core]\n autocrlf = true\n[filter \"never\"]\n clean = echo unsafe > filter-ran\n required = true\n").unwrap();
    env.write_workspace_file("original.txt", "first\r\nsecond\r\n");
    env.write_workspace_file("modified.txt", "after\r\n");
    let review = env
        .run_json(&["review", "--source", "uncommitted", "--json"], &[])
        .await;
    assert_eq!(review["files"].as_array().unwrap().len(), 1, "{review}");
    let changed = find_file(&review, "modified.txt");
    assert_eq!(changed["additions"], 1);
    assert_eq!(changed["deletions"], 1);
    assert!(!env.workspace.join("filter-ran").exists());
    assert_eq!(
        std::fs::read(env.workspace.join("original.txt")).unwrap(),
        b"first\r\nsecond\r\n"
    );

    // The repository's own explicit false has priority over the host.
    git(&env.workspace, &["config", "core.autocrlf", "false"]);
    let literal = env
        .run_json(&["review", "--source", "uncommitted", "--json"], &[])
        .await;
    assert_eq!(find_file(&literal, "original.txt")["status"], "modified");
    assert!(!env.workspace.join("filter-ran").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_git_uncommitted_and_branch_sources_are_real_and_read_only() {
    let env = CliEnv::new();
    git(&env.workspace, &["init", "-q", "-b", "main"]);
    env.write_workspace_file("base.txt", "line one\nline two\n");
    git(&env.workspace, &["add", "base.txt"]);
    git(&env.workspace, &["commit", "-q", "-m", "initial"]);
    git(&env.workspace, &["checkout", "-q", "-b", "feature"]);
    env.write_workspace_file("base.txt", "line one\nline two feature\n");
    env.write_workspace_file("src.txt", "brand new tracked file\n");
    git(&env.workspace, &["add", "base.txt", "src.txt"]);
    git(&env.workspace, &["commit", "-q", "-m", "feature work"]);

    // Session snapshot change + uncommitted/untracked work on top.
    let session = env.seed_session("Git review session", TEST_MODEL);
    env.write_workspace_file("session.txt", "before\n");
    env.seed_snapshot(session.id, &["session.txt"]).await;
    env.write_workspace_file("session.txt", "after\n");
    env.write_workspace_file("base.txt", "line one\nline two uncommitted\n");
    env.write_workspace_file("new.txt", "untracked text\n");
    std::fs::write(env.workspace.join("blob.bin"), [0u8, 1, 2, 3, 0, 5]).expect("write binary");

    let status_before = git(&env.workspace, &["status", "--porcelain=v1"]);
    let head_before = git(&env.workspace, &["rev-parse", "HEAD"]);
    let index_before = git(&env.workspace, &["diff", "--cached", "--name-only"]);
    assert!(
        status_before.contains("new.txt"),
        "fixture status: {status_before}"
    );

    // --- uncommitted source -------------------------------------------------
    let uncommitted = env
        .run_json(&["review", "--source", "uncommitted", "--json"], &[])
        .await;
    assert_eq!(uncommitted["source"], json!("uncommitted"));
    assert_eq!(uncommitted["is_git"], json!(true));
    assert_eq!(uncommitted["current_branch"], json!("feature"));
    assert_eq!(uncommitted["label"], json!("Working tree"));
    assert_eq!(uncommitted["base"], Value::Null);
    let base_file = find_file(&uncommitted, "base.txt");
    assert_eq!(base_file["status"], json!("modified"));
    assert_eq!(base_file["additions"], json!(1));
    assert_eq!(base_file["deletions"], json!(1));
    assert!(base_file["diff"]
        .as_str()
        .unwrap_or_default()
        .contains("line two uncommitted"));
    let new_file = find_file(&uncommitted, "new.txt");
    assert_eq!(new_file["status"], json!("added"));
    assert!(new_file["diff"]
        .as_str()
        .unwrap_or_default()
        .contains("+untracked text"));
    let session_file = find_file(&uncommitted, "session.txt");
    assert_eq!(session_file["status"], json!("added"));
    let blob = find_file(&uncommitted, "blob.bin");
    assert_eq!(blob["status"], json!("added"));
    assert_eq!(
        blob["binary"],
        json!(true),
        "binary file reported without a patch: {blob}"
    );
    assert_eq!(blob["diff"], json!(""));
    assert!(
        uncommitted["files"]
            .as_array()
            .expect("files")
            .iter()
            .all(|file| file["path"] != json!("src.txt")),
        "committed feature file must not appear in uncommitted review"
    );

    let human_uncommitted = env.run(&["review", "--source", "uncommitted"], &[]).await;
    assert_success(&human_uncommitted, "review uncommitted human");
    let out = stdout_of(&human_uncommitted);
    for needle in [
        "Review source: uncommitted",
        "Working tree",
        "branch feature",
        "modified",
        "added",
        "binary",
        "base.txt",
        "new.txt",
        "blob.bin",
        "Totals:",
    ] {
        assert!(
            out.contains(needle),
            "uncommitted summary missing `{needle}`:\n{out}"
        );
    }

    // --- branch source (auto base = local main) -----------------------------
    let branch = env
        .run_json(&["review", "--source", "branch", "--json"], &[])
        .await;
    assert_eq!(branch["source"], json!("branch"));
    assert_eq!(branch["is_git"], json!(true));
    assert_eq!(branch["base"], json!("main"));
    assert_eq!(branch["label"], json!("vs main"));
    assert_eq!(branch["current_branch"], json!("feature"));
    assert!(branch["bases"]
        .as_array()
        .expect("bases")
        .iter()
        .any(|base| base == "main"));
    let src_file = find_file(&branch, "src.txt");
    assert_eq!(src_file["status"], json!("added"));
    assert!(src_file["diff"]
        .as_str()
        .unwrap_or_default()
        .contains("+brand new tracked file"));
    let base_branch_file = find_file(&branch, "base.txt");
    assert_eq!(base_branch_file["status"], json!("modified"));
    assert!(base_branch_file["diff"]
        .as_str()
        .unwrap_or_default()
        .contains("line two uncommitted"));
    assert_eq!(find_file(&branch, "new.txt")["status"], json!("added"));
    assert_eq!(find_file(&branch, "session.txt")["status"], json!("added"));

    // Explicit --base main behaves the same; human output names base + branch.
    let explicit_base = env
        .run_json(
            &["review", "--source", "branch", "--base", "main", "--json"],
            &[],
        )
        .await;
    assert_eq!(explicit_base["files"], branch["files"]);
    assert_eq!(explicit_base["base"], json!("main"));
    let human_branch = env
        .run(&["review", "--source", "branch", "--base", "main"], &[])
        .await;
    assert_success(&human_branch, "review branch human");
    let out = stdout_of(&human_branch);
    for needle in [
        "Review source: branch",
        "vs main",
        "branch feature",
        "base main",
        "src.txt",
        "Totals:",
    ] {
        assert!(
            out.contains(needle),
            "branch summary missing `{needle}`:\n{out}"
        );
    }

    // A session id passed to a git source is carried into the JSON.
    let with_session = env
        .run_json(
            &[
                "review",
                &session.id.to_string(),
                "--source",
                "branch",
                "--json",
            ],
            &[],
        )
        .await;
    assert_eq!(with_session["session_id"], json!(session.id));

    // --- clean errors -------------------------------------------------------
    assert_clean_failure(
        &env.run(&["review", "--source", "session", "--base", "main"], &[])
            .await,
        "review --base without branch",
        "only be used with `--source branch`",
    );
    assert_clean_failure(
        &env.run(&["review", "--source", "branch", "--base", "  "], &[])
            .await,
        "review --base empty",
        "must not be empty",
    );
    assert_clean_failure(
        &env.run(
            &["review", "--source", "branch", "--base", "no-such-ref"],
            &[],
        )
        .await,
        "review unknown base ref",
        "error:",
    );
    assert_clean_failure(
        &env.run(&["review", &Uuid::new_v4().to_string()], &[]).await,
        "review unknown session",
        "was not found",
    );

    // Read-only: reviews never change the checkout, index, refs or snapshots.
    assert_eq!(
        git(&env.workspace, &["status", "--porcelain=v1"]),
        status_before
    );
    assert_eq!(git(&env.workspace, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        git(&env.workspace, &["diff", "--cached", "--name-only"]),
        index_before
    );
    assert_eq!(
        env.open_repository()
            .list_snapshots(session.id)
            .expect("snapshots")
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_handles_non_git_empty_repos_and_cross_workspace_sessions_cleanly() {
    // --- non-git workspace --------------------------------------------------
    let env = CliEnv::new();
    assert_clean_failure(
        &env.run(&["review", "--source", "uncommitted"], &[]).await,
        "uncommitted review outside git",
        "Not a git repository",
    );
    assert_clean_failure(
        &env.run(&["review", "--source", "branch"], &[]).await,
        "branch review outside git",
        "Not a git repository",
    );
    assert_clean_failure(
        &env.run(&["review"], &[]).await,
        "session review with no sessions",
        "no session with a snapshot",
    );

    let session = env.seed_session("Snapshot session", TEST_MODEL);
    env.write_workspace_file("file.txt", "before\n");
    env.seed_snapshot(session.id, &["file.txt"]).await;
    env.write_workspace_file("file.txt", "after\n");
    let human = env.run(&["review"], &[]).await;
    assert_success(&human, "session review outside git works");
    assert!(stdout_of(&human).contains("Review source: session"));
    assert!(stdout_of(&human).contains("file.txt"));
    assert!(stdout_of(&human).contains("modified"));

    // A session belonging to another workspace is refused cleanly.
    let foreign = env.seed_session_in("Foreign session", TEST_MODEL, "/tmp/some-other-workspace");
    assert_clean_failure(
        &env.run(&["review", &foreign.id.to_string()], &[]).await,
        "cross-workspace review",
        "belongs to a different workspace",
    );

    // --- empty Git repository (no commits yet) ------------------------------
    let empty_repo = CliEnv::new();
    git(&empty_repo.workspace, &["init", "-q", "-b", "main"]);
    let clean = empty_repo
        .run(&["review", "--source", "uncommitted"], &[])
        .await;
    assert_success(&clean, "uncommitted review in an unborn repo with no files");
    assert!(
        stdout_of(&clean).contains("No changes."),
        "{}",
        stdout_of(&clean)
    );
    assert!(stdout_of(&clean).contains("Totals: 0 files, +0 -0"));
    assert_clean_failure(
        &empty_repo.run(&["review", "--source", "branch"], &[]).await,
        "branch review in an unborn repo",
        "No commits yet",
    );
}

// ---------------------------------------------------------------------------
// 7. `sessions --search` / `--limit`
// ---------------------------------------------------------------------------

async fn output_without_reader(env: &CliEnv, args: &[&str]) -> Output {
    // Drop the read handle before spawning so even a single-line result
    // encounters the closed pipe. No shell and no timing dependence.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let child = env
        .command(args)
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

async fn closed_stdout(env: &CliEnv, args: &[&str]) {
    let result = output_without_reader(env, args).await;
    assert_eq!(
        result.status.code(),
        Some(0),
        "{args:?} {}",
        stderr_of(&result)
    );
    assert!(result.stderr.is_empty(), "{args:?} {}", stderr_of(&result));
}

#[tokio::test]
async fn export_handles_closed_stdout_after_reading_or_saving_the_requested_bytes() {
    let env = CliEnv::new();
    let (source, _) = rich_session(&env);
    let id = source.id.to_string();
    for (suffix, flag) in [("full", &[][..]), ("summary", &["--sanitize"][..])] {
        let args = [&["session", "export", &id][..], flag].concat();
        let expected = env.run(&args, &[]).await;
        assert_success(&expected, "export payload");
        closed_stdout(&env, &args).await;
        for (name, extra) in [("text", &[][..]), ("json", &["--json"][..])] {
            let path = format!("{suffix}-{name}.json");
            closed_stdout(&env, &[&["export", "-o", &path][..], flag, extra].concat()).await;
            assert_eq!(
                std::fs::read(env.workspace.join(path)).unwrap(),
                expected.stdout
            );
        }
    }
    let failed =
        output_without_reader(&env, &["session", "export", "-o", "missing/out.json"]).await;
    assert_clean_failure(&failed, "export to missing folder", "parent directory");
}

#[tokio::test]
async fn export_filters_only_the_human_confirmation_and_preserves_the_real_path() {
    let env = CliEnv::new();
    let title = "hello\nline\t\u{1b}red\u{202e}end";
    env.seed_session(title, TEST_MODEL);
    let path = "report\u{202e}name.json";
    let original = env.run(&["export"], &[]).await;
    assert_success(&original, "original payload");
    let result = env.run(&["session", "export", "-o", path], &[]).await;
    assert_success(&result, "human confirmation");
    let shown = stdout_of(&result);
    assert_eq!(shown.lines().count(), 1);
    assert!(shown.contains("hello line  red end") && shown.contains("report name.json"));
    assert_eq!(
        std::fs::read(env.workspace.join(path)).unwrap(),
        original.stdout
    );
    let duplicate = env.run(&["export", "-o", path, "--json"], &[]).await;
    assert_clean_failure(&duplicate, "repeated export", "already exists");
    assert!(!stderr_of(&duplicate).contains("report") && !stderr_of(&duplicate).contains("hello"));
    assert_eq!(
        std::fs::read(env.workspace.join(path)).unwrap(),
        original.stdout
    );
    std::fs::remove_file(env.workspace.join(path)).unwrap();
    let json = env.run_json(&["export", "-o", path, "--json"], &[]).await;
    assert_eq!(json["title"], title);
    assert_eq!(json["path"], path);
    assert_eq!(
        std::fs::read(env.workspace.join(path)).unwrap(),
        original.stdout
    );
}

#[tokio::test]
async fn read_only_inventories_handle_early_pipe_exit_without_changing_output_or_state() {
    let env = CliEnv::new();
    let row = env.seed_session("unchanged", TEST_MODEL);
    let id = row.id.to_string();
    for args in [
        &["models"][..],
        &["models", "--ids"],
        &["models", "--json"],
        &["agents", "list"],
        &["agents", "list", "--json"],
        &["commands", "list"],
        &["commands", "list", "--json"],
        &["debug", "paths"],
        &["debug", "paths", "db"],
        &["debug", "paths", "--json"],
        &["debug", "config"],
        &["debug", "config", "--json"],
        &["debug", "agents"],
        &["debug", "agents", "--json"],
        &["references"],
        &["references", "--json"],
        &["stats"],
        &["stats", "--json"],
        &["session", "lineage", &id],
        &["session", "lineage", &id, "--json"],
    ] {
        closed_stdout(&env, args).await;
    }
    let ids = env.run(&["models", "--ids"], &[]).await;
    assert!(ids.status.success());
    assert_eq!(
        stdout_of(&ids),
        "test/test-cheap\ntest/test-exported\ntest/test-model\n"
    );
    for report in ["agents", "config"] {
        let pretty = env.run(&["debug", report], &[]).await;
        assert!(pretty.status.success());
        assert!(pretty.stdout.starts_with(b"{\n") && pretty.stdout.ends_with(b"}\n"));
        assert_eq!(
            serde_json::from_slice::<Value>(&pretty.stdout).unwrap(),
            env.run_json(&["debug", report, "--json"], &[]).await
        );
    }
    let inventory = env.open_repository().list_sessions().unwrap();
    assert_eq!(inventory, [row]);
}

#[tokio::test]
async fn offline_reports_handle_closed_stdout_after_successful_reads() {
    let env = CliEnv::new();
    let row = env.seed_session("unchanged", TEST_MODEL);
    let id = row.id.to_string();
    git(&env.workspace, &["init", "-q", "-b", "main"]);
    git(&env.workspace, &["commit", "--allow-empty", "-qm", "main"]);
    env.write_workspace_file("file.txt", "changes\n");
    for json in [&[][..], &["--json"][..]] {
        for args in [
            &["auth", "list"][..],
            &["secrets", "list"],
            &["worktree", "list"],
            &["review", "--source", "uncommitted"],
            &["review", &id],
            &["artifact", "list", "--session", &id],
            &["doctor"],
            &["mcp", "list"],
        ] {
            closed_stdout(&env, &[args, json].concat()).await;
        }
    }
    env.set_global_config(
        "[mcp.servers.off]\ntransport = \"stdio\"\ncommand = \"never-launched\"\nenabled = false\n",
    );
    closed_stdout(&env, &["mcp", "list"]).await;
    closed_stdout(&env, &["mcp", "list", "--json"]).await;
    assert_eq!(env.open_repository().list_sessions().unwrap(), [row]);
    assert_eq!(env.read_workspace_file("file.txt"), "changes\n");
}

#[tokio::test]
async fn offline_reports_preserve_errors_and_doctor_exit_on_closed_stdout() {
    let env = CliEnv::new();
    let missing = Uuid::new_v4().to_string();
    env.set_global_config("invalid = [\n");
    for json in [&[][..], &["--json"][..]] {
        let args = [&["doctor"][..], json].concat();
        let normal = env.run(&args, &[]).await;
        assert_eq!(normal.status.code(), Some(1));
        assert!(!normal.stdout.is_empty());
        let closed = output_without_reader(&env, &args).await;
        assert_eq!(closed.status.code(), Some(1));
        assert!(closed.stderr.is_empty(), "{}", stderr_of(&closed));

        for cmd in [
            &["review", "--source", "uncommitted"][..],
            &["review", &missing],
            &["artifact", "list", "--session", &missing],
            &["mcp", "list"],
        ] {
            let args = [cmd, json].concat();
            let normal = env.run(&args, &[]).await;
            assert_clean_failure(&normal, &args.join(" "), "error:");
            let closed = output_without_reader(&env, &args).await;
            assert_eq!(closed.status.code(), normal.status.code());
            assert_eq!(closed.stderr, normal.stderr);
        }
    }
}

#[tokio::test]
async fn offline_reports_filter_human_paths_but_preserve_json_strings() {
    let mut env = CliEnv::new();
    env.data_home = env.data_home.join("safe\u{202e}name");
    std::fs::create_dir_all(&env.data_home).unwrap();
    for (args, field) in [
        (&["auth", "list"][..], "/auth_path"),
        (&["secrets", "list"], "/store_path"),
        (&["doctor"], "/paths/auth_file"),
    ] {
        let text = env.run(args, &[]).await;
        assert_success(&text, "human report");
        assert!(stdout_of(&text).contains("safe name"));
        assert!(!stdout_of(&text).contains('\u{202e}'));
        let json = env.run_json(&[args, &["--json"]].concat(), &[]).await;
        let path = json.pointer(field).and_then(Value::as_str).unwrap();
        assert!(path.contains("safe\u{202e}name"));
    }
}

#[tokio::test]
async fn inventory_pipe_exit_preserves_configuration_errors_and_warnings() {
    let env = CliEnv::new();
    let args = ["models", "--provider", "absent"];
    let closed = output_without_reader(&env, &args).await;
    let normal = env.run(&args, &[]).await;
    assert_eq!(closed.status.code(), Some(1));
    assert_eq!(closed.stderr, normal.stderr);
    assert!(stderr_of(&closed).contains("Unknown catalog provider"));
    env.write_workspace_file(
        ".opencode/agents/Bad Name.md",
        "---\ndescription: invalid name\n---\nNOT_FOR_STDERR\n",
    );
    let args = ["agents", "list"];
    let closed = output_without_reader(&env, &args).await;
    let normal = env.run(&args, &[]).await;
    assert!(closed.status.success() && normal.status.success());
    assert_eq!(closed.stderr, normal.stderr);
    let warnings = stderr_of(&closed);
    assert!(warnings.contains("warning:") && !warnings.contains("NOT_FOR_STDERR"));
}

#[tokio::test]
async fn opencode_startup_failure_preserves_exit_one_after_a_closed_pipe() {
    let env = CliEnv::new();
    let result = output_without_reader(
        &env,
        &[
            "run",
            "--format=opencode",
            "-f",
            "private-missing.txt",
            "review",
        ],
    )
    .await;
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stderr.is_empty());
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn session_listing_still_reports_storage_errors_to_a_pipeline() {
    let env = CliEnv::new();
    std::fs::create_dir_all(env.db_path()).unwrap();
    let result = output_without_reader(&env, &["session", "list", "--format", "json"]).await;
    assert_eq!(result.status.code(), Some(1));
    let error = stderr_of(&result);
    assert!(
        error.contains("error: ") && !error.contains("panicked"),
        "{error}"
    );
}

#[tokio::test]
async fn session_listing_survives_an_early_reader_exit_with_or_without_results() {
    let env = CliEnv::new();
    for args in [
        &["sessions"][..],
        &["session", "list", "--format", "json"],
        &["session", "list", "--archived"],
        &["sessions", "--search", "missing"],
        &["sessions", "--search", "x"],
    ] {
        closed_stdout(&env, args).await;
    }
    let row = env.seed_session("Saved café", TEST_MODEL);
    env.seed_message(
        row.id,
        Role::User,
        vec![MessagePart::text("review me")],
        1_700_000_000_000,
    );
    let repository = env.open_repository();
    let before = repository.load_messages(row.id).unwrap();
    for args in [
        &["sessions", "--json"][..],
        &["session", "list", "-n", "1", "--full"],
        &["session", "list", "--limit", "0"],
        &["sessions", "--search", "review"],
        &["session", "list", "--format", "json", "--search", "café"],
    ] {
        closed_stdout(&env, args).await;
    }
    assert_eq!(repository.load_messages(row.id).unwrap(), before);
    let direct = env.run(&["sessions", "--full"], &[]).await;
    let scoped = env
        .run(&["session", "list", "--format", "table", "--full"], &[])
        .await;
    assert!(direct.status.success() && scoped.status.success());
    assert_eq!(direct.stdout, scoped.stdout);
    assert!(stdout_of(&direct).contains("Saved café") && direct.stdout.ends_with(b"\n"));
    let alias = env.run(&["sessions", "--json"], &[]).await;
    let json = env.run(&["session", "list", "--format", "json"], &[]).await;
    assert!(alias.status.success() && json.status.success());
    assert_eq!(alias.stdout, json.stdout);
    assert_eq!(
        serde_json::from_slice::<Value>(&json.stdout).unwrap()[0]["id"],
        row.id.to_string()
    );
    assert!(json.stdout.ends_with(b"]\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_dates_apply_to_updates_or_individual_matches_before_sort_and_limit() {
    let env = CliEnv::new();
    let older = env.seed_session("alpha title", TEST_MODEL);
    let add = |id, ms, text: &str| {
        env.seed_message(
            id,
            Role::User,
            vec![MessagePart::Text { text: text.into() }],
            ms,
        );
    };
    add(older.id, 86_399_999, "alpha too early");
    add(older.id, 86_400_000, "alpha begin");
    add(older.id, 172_799_999, "alpha end");
    add(older.id, 172_800_000, "alpha too late");
    let base = [
        "--since",
        "1970-01-01T19:00:00-05:00",
        "--until",
        "1970-01-02",
    ];
    let list = env
        .run_json(&[&["sessions", "--json"][..], &base].concat(), &[])
        .await;
    assert_eq!(list, json!([]), "lists use activity time");
    let newer = env.seed_session("newer", TEST_MODEL);
    add(newer.id, 100_000_000, "alpha next");
    let remote = env.seed_session_in("elsewhere", TEST_MODEL, "elsewhere");
    add(remote.id, 100_000_000, "alpha outside");
    let command = [
        &["session", "list", "--search", "alpha", "--format", "json"][..],
        &base,
    ]
    .concat();
    let results = env.run_json(&command, &[]).await;
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert_eq!(results[0]["id"], json!(older.id));
    assert_eq!(results[0]["match_count"], json!(2));
    assert_eq!(results[0]["title_matches"], json!(0));
    let snippets = results[0]["snippets"].to_string();
    assert!(
        snippets.contains("alpha begin")
            && snippets.contains("alpha end")
            && !snippets.contains("too")
    );
    let sorted = env
        .run_json(
            &[command.as_slice(), &["--sort", "updated", "-n", "1"]].concat(),
            &[],
        )
        .await;
    assert_eq!(sorted, json!([results[1]]));
    assert_eq!(sorted[0]["id"], json!(newer.id));
    env.open_repository()
        .set_session_archived(newer.id, true)
        .unwrap();
    let active = env.run_json(&command, &[]).await;
    assert_eq!(active, json!([results[0]]));
    let archived = env
        .run_json(&[command.as_slice(), &["--archived"]].concat(), &[])
        .await;
    assert_eq!(archived, sorted);
    let all = env
        .run_json(
            &[
                &[
                    "sessions",
                    "--json",
                    "--search",
                    "alpha",
                    "--sort",
                    "relevance",
                ][..],
                &base,
            ]
            .concat(),
            &[],
        )
        .await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert!(all
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"] == json!(remote.id)));
    let title = env
        .run_json(
            &[
                "sessions",
                "--json",
                "--search",
                "alpha",
                "--since",
                "2000-01-01",
            ],
            &[],
        )
        .await;
    assert_eq!(title.as_array().unwrap().len(), 1);
    assert_eq!(title[0]["title_matches"], json!(1));
    assert_eq!(title[0]["message_matches"], json!(0));
    for (flags, why) in [
        (vec!["sessions", "--until", "2023-02-29"], "ISO 8601"),
        (
            vec![
                "session",
                "list",
                "--since",
                "2025-02-02",
                "--until",
                "2025-01-31",
            ],
            "no later",
        ),
        (vec!["sessions", "--sort", "relevance"], "requires --search"),
    ] {
        assert_clean_failure(&env.run(&flags, &[]).await, "invalid session filters", why);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_search_ranks_titles_filters_transcripts_and_limits() {
    let env = CliEnv::new();

    // s1: message-only matches (title has no "login"), including tool content.
    let s1 = env.seed_session("Fix auth bug", TEST_MODEL);
    env.seed_message(
        s1.id,
        Role::User,
        vec![MessagePart::Text {
            text: "The login page crashes when clicking submit".to_owned(),
        }],
        1_700_000_000_001,
    );
    env.seed_message(
        s1.id,
        Role::Assistant,
        vec![
            MessagePart::Text {
                text: "I will fix the login validation.".to_owned(),
            },
            MessagePart::ToolCall {
                call_id: "c1".to_owned(),
                name: "grep".to_owned(),
                arguments: json!({ "pattern": "login_token" }),
            },
        ],
        1_700_000_000_002,
    );
    env.seed_message(
        s1.id,
        Role::Tool,
        vec![MessagePart::ToolResult {
            call_id: "c1".to_owned(),
            name: "grep".to_owned(),
            output: "src/login_token.go:42".to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        }],
        1_700_000_000_003,
    );

    // s2: "login" only inside system prompt, reasoning and step telemetry —
    // none of which are searchable.
    let s2 = env.seed_session("Unrelated work", TEST_MODEL);
    env.seed_message(
        s2.id,
        Role::System,
        vec![MessagePart::Text {
            text: "system prompt mentions login".to_owned(),
        }],
        1_700_000_000_010,
    );
    env.seed_message(
        s2.id,
        Role::Assistant,
        vec![
            MessagePart::Reasoning {
                text: "hidden reasoning about login".to_owned(),
                signature: None,
            },
            MessagePart::StepMeta {
                model_id: "login-model".to_owned(),
                input_tokens: 1,
                output_tokens: 2,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_usd: 0.1,
            },
            MessagePart::Text {
                text: "nothing relevant here".to_owned(),
            },
        ],
        1_700_000_000_011,
    );

    // s3: child session (parent_id set) with a matching title is excluded.
    let s3 = env
        .open_repository()
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                .with_title("login child session")
                .with_parent_id(s1.id),
        )
        .expect("create child session");

    // s4: title-only match, newer than s1 so it should rank first by title tier.
    let s4 = env.seed_session("Login guide", TEST_MODEL);
    let _ = s4;

    // --- JSON search --------------------------------------------------------
    let hits = env
        .run_json(&["sessions", "--search", "login", "--json"], &[])
        .await;
    let hits = hits.as_array().expect("hits array");
    let ids: Vec<&str> = hits
        .iter()
        .map(|hit| hit["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        ids,
        vec![s4.id.to_string(), s1.id.to_string()],
        "title match ranks first; child/irrelevant excluded"
    );
    assert!(
        !ids.contains(&s2.id.to_string().as_str()),
        "system prompt/reasoning/step telemetry must not match"
    );
    assert!(
        !ids.contains(&s3.id.to_string().as_str()),
        "child sessions are excluded"
    );

    let title_hit = &hits[0];
    assert_eq!(title_hit["title_matches"], json!(1));
    assert_eq!(title_hit["message_matches"], json!(0));
    assert_eq!(title_hit["tool_matches"], json!(0));
    assert_eq!(title_hit["match_count"], json!(1));
    assert_eq!(title_hit["score"], json!(1_000_000 + 10 + 1));
    assert_eq!(title_hit["title"], json!("Login guide"));
    assert!(!title_hit["snippets"]
        .as_array()
        .expect("snippets")
        .is_empty());
    assert_eq!(title_hit["snippets"][0]["source"], json!("title"));
    assert!(title_hit["snippets"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .contains("Login guide"));
    assert!(title_hit["workspace_path"].is_string());
    assert_eq!(title_hit["mode"], json!("build"));

    let message_hit = &hits[1];
    assert_eq!(message_hit["title_matches"], json!(0));
    let message_matches = message_hit["message_matches"]
        .as_u64()
        .expect("message matches");
    let tool_matches = message_hit["tool_matches"].as_u64().expect("tool matches");
    assert!(message_matches >= 2, "message text matches: {message_hit}");
    assert!(tool_matches >= 2, "tool call/result matches: {message_hit}");
    assert_eq!(
        message_hit["match_count"],
        json!(message_matches + tool_matches)
    );
    assert_eq!(
        message_hit["score"],
        json!(message_matches * 10 + tool_matches * 10)
    );
    let snippets = message_hit["snippets"].as_array().expect("snippets");
    assert!(!snippets.is_empty());
    assert!(snippets.len() <= 2);
    let all_snippets: String = snippets
        .iter()
        .map(|snippet| snippet["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_snippets.to_lowercase().contains("login"),
        "snippets must contain match context: {all_snippets}"
    );
    for snippet in snippets {
        assert!(snippet["source"].is_string());
        assert!(snippet["text"].as_str().unwrap_or_default().chars().count() <= 160);
    }

    // Case-insensitive and literal: "LOGIN" finds the same hits.
    let upper = env
        .run_json(&["sessions", "--search", "LOGIN", "--json"], &[])
        .await;
    assert_eq!(upper, Value::Array(hits.to_vec()));
    // Literal underscore is not a SQL wildcard: "login_" matches tool content
    // (`login_token`) but not every message containing "login".
    let literal = env
        .run_json(&["sessions", "--search", "login_", "--json"], &[])
        .await;
    let literal_ids: Vec<&str> = literal
        .as_array()
        .expect("literal hits")
        .iter()
        .map(|hit| hit["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(literal_ids, vec![s1.id.to_string()]);

    // --- limit + ordering ---------------------------------------------------
    let limited = env
        .run_json(
            &["sessions", "--search", "login", "--limit", "1", "--json"],
            &[],
        )
        .await;
    assert_eq!(limited.as_array().expect("limited").len(), 1);
    assert_eq!(limited[0]["id"], json!(s4.id));

    // --- human output + short/no-result queries ------------------------------
    let human = env.run(&["sessions", "--search", "login"], &[]).await;
    assert_success(&human, "sessions --search human");
    let out = stdout_of(&human);
    for needle in [
        short_id(s4.id).as_str(),
        short_id(s1.id).as_str(),
        "Login guide",
        "1 match",
        "matches",
        "[title]",
        "[message]",
        "workspace",
    ] {
        assert!(
            out.contains(needle),
            "search output missing `{needle}`:\n{out}"
        );
    }
    let human_limited = env
        .run(&["sessions", "--search", "login", "--limit", "1"], &[])
        .await;
    assert_success(&human_limited, "sessions --search limited human");
    assert!(!stdout_of(&human_limited).contains(&short_id(s1.id)));

    let short = env.run(&["sessions", "--search", "a"], &[]).await;
    assert_success(&short, "short search query");
    assert!(stdout_of(&short).contains("at least 2 characters"));
    let short_json = env.run(&["sessions", "--search", "a", "--json"], &[]).await;
    assert_success(&short_json, "short search query JSON");
    assert_eq!(stdout_of(&short_json).trim(), "[]");

    let none = env
        .run(&["sessions", "--search", "zzz-no-match"], &[])
        .await;
    assert_success(&none, "empty search result");
    assert!(stdout_of(&none).contains("No sessions matched"));
    let none_json = env
        .run(&["sessions", "--search", "zzz-no-match", "--json"], &[])
        .await;
    assert_success(&none_json, "empty search result JSON");
    assert_eq!(stdout_of(&none_json).trim(), "[]");

    // --- plain listing + --limit still behave as before -----------------------
    let plain = env.run_json(&["sessions", "--json"], &[]).await;
    assert_eq!(plain.as_array().expect("plain sessions").len(), 4);
    let limited_plain = env
        .run_json(&["sessions", "--limit", "2", "--json"], &[])
        .await;
    let limited_plain = limited_plain.as_array().expect("limited plain sessions");
    assert_eq!(limited_plain.len(), 2);
    assert_eq!(limited_plain[0]["id"], json!(s4.id), "newest first");
}

// ---------------------------------------------------------------------------
// 8. `mcp list`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_list_rechecks_full_registrations_behind_both_outputs_after_startup() {
    use std::{fs, time::Duration};

    for (flag, prior, changed) in [
        (None, "PRIVATE_EAST", "PRIVATE_WEST"),
        (Some("--json"), "PRIVATE_EAST", "PRIVATE_WEST"),
        (Some("--json"), "PRIVATE_HEADER_1", "PRIVATE_HEADER_2"),
        (Some("--short"), "PRIVATE_HEADER_1", "PRIVATE_HEADER_2"),
        (Some("--json"), TEST_MODEL, "test-cheap"),
    ] {
        let env = CliEnv::new();
        let command = std::env::current_exe().unwrap();
        let original = format!(
            r#"default_model = "{TEST_MODEL}"
[mcp.servers.demo]
transport = "stdio"
command = "{}"
args = ["--exact", "cli_breadth_mcp_stdio_entrypoint", "--nocapture", "--format", "terse", "--test-threads=1"]
cwd = "{}"
[mcp.servers.demo.env]
{MCP_MODE_ENV} = "list-gate"
LOCATION = "PRIVATE_EAST"
[mcp.servers.off]
enabled = false
transport = "streamable_http"
url = "https://example.invalid/PRIVATE_NEVER_CONNECT"
headers = {{ "X-Label" = "PRIVATE_HEADER_1" }}
"#,
            escape_toml(command.to_str().unwrap()),
            escape_toml(env.workspace.to_str().unwrap())
        );
        env.set_global_config(&original);
        let revised = original.replacen(prior, changed, 1);
        assert_ne!(original, revised);
        assert_eq!(original.len(), revised.len());
        let modified = fs::metadata(env.global_config_path())
            .unwrap()
            .modified()
            .unwrap();
        let mut args = vec!["mcp", "list"];
        args.extend(flag);
        let output = tokio::time::timeout(Duration::from_secs(20), async {
            let change = async {
                let started = env.workspace.join("listing-started");
                while !started.is_dir() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                env.set_global_config(&revised);
                fs::File::options()
                    .write(true)
                    .open(env.global_config_path())
                    .unwrap()
                    .set_times(fs::FileTimes::new().set_modified(modified))
                    .unwrap();
                fs::create_dir(env.workspace.join("listing-resume")).unwrap();
            };
            tokio::join!(env.run(&args, &[]), change).0
        })
        .await
        .unwrap();
        assert_eq!(
            fs::read_to_string(env.global_config_path()).unwrap(),
            revised
        );
        assert!(
            !stdout_of(&output).contains("PRIVATE_") && !stderr_of(&output).contains("PRIVATE_")
        );
        if prior == TEST_MODEL {
            assert_success(&output, "unrelated configuration change");
            let list: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(list["servers"][0]["status"], "connected");
            assert_eq!(list["servers"][1]["status"], "disabled");
        } else {
            assert_clean_failure(&output, "changed registration", "same global MCP settings");
            assert!(output.stdout.is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registered_mcp_stdio_reports_phase_overrides_and_inherited_defaults() {
    let env = CliEnv::new();
    env.set_global_config("[mcp.timeout]\nstartup=20500\ncatalog=20600\nexecution=20700\n");
    let executable = std::env::current_exe().unwrap();
    let mode = format!("{MCP_MODE_ENV}=extras");
    let registered = env
        .run(
            &[
                "mcp",
                "add",
                "phases",
                "--global",
                "--startup-timeout-ms",
                "31000",
                "--execution-timeout-ms",
                "91000",
                "--env",
                &mode,
                "--",
                executable.to_str().unwrap(),
                "--exact",
                "cli_breadth_mcp_stdio_entrypoint",
                "--nocapture",
                "--format",
                "terse",
                "--test-threads=1",
            ],
            &[],
        )
        .await;
    assert_success(&registered, "register local MCP with phase timeouts");
    let listed = env.run_json(&["mcp", "list", "--json"], &[]).await;
    assert_eq!(listed["servers"].as_array().unwrap().len(), 1);
    let row = &listed["servers"][0];
    assert_eq!(row["name"], "phases");
    assert_eq!(row["status"], "connected");
    assert_eq!(
        row["timeout_ms"],
        json!({"startup":31000,"catalog":20600,"execution":91000})
    );
    assert!(!row.to_string().contains(MCP_MODE_ENV));
    let output = env.run(&["mcp", "list"], &[]).await;
    assert_success(&output, "report local server timeouts");
    let human = stdout_of(&output);
    assert!(
        human.lines().any(|line| line
            .split_whitespace()
            .eq(["phases", "31000", "20600", "91000"])),
        "{human}"
    );
    assert!(!human.contains("10s startup timeout each"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_list_hides_cross_registration_credentials_and_refuses_ambiguous_json() {
    let env = CliEnv::new();
    let source = r#"
[mcp.servers.blueMarble44]
transport="stdio"
command="never-launched"
enabled=false

[mcp.servers.paperBoat11]
transport="stdio"
command="never-launched"
enabled=false

[mcp.servers.violetField99]
transport="stdio"
command="never-launched"
enabled=false

[mcp.servers.oakTree55]
transport="stdio"
command="never-launched"
enabled=false

[mcp.servers."orchid\nstone"]
transport="stdio"
command="never-launched"
enabled=false

[mcp.servers.papers]
transport="stdio"
command="never-launched"
enabled=false
[mcp.servers.papers.env]
API_TOKEN="blueMarble44"
OTHER_VALUE="orchid stone"
"#;
    env.set_global_config(source);
    let models = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(
        &env.models_path,
        models.replace("TEST_API_KEY", "SYNTHETIC_CUSTOM_ALIAS"),
    )
    .unwrap();
    let keys = [
        ("TEST_API_KEY", "paperBoat11"),
        ("UNLISTED_API_KEY", "violetField99"),
        ("SYNTHETIC_CUSTOM_ALIAS", "oakTree55"),
    ];
    for args in [
        &["mcp", "list"][..],
        &["mcp", "list", "--short"],
        &["mcp", "list", "--progress"],
        &["mcp", "list", "--json"],
    ] {
        let output = env.run(args, &keys).await;
        let text = stdout_of(&output);
        for value in [
            "blueMarble44",
            "paperBoat11",
            "violetField99",
            "oakTree55",
            "orchid",
            "never-launched",
        ] {
            assert!(
                !text.contains(value) && !stderr_of(&output).contains(value),
                "{args:?}"
            );
        }
        if args.contains(&"--json") {
            assert_clean_failure(&output, "private MCP identities", "cannot be shown safely");
            assert!(output.stdout.is_empty());
        } else {
            assert_success(&output, "private MCP identities");
            assert!(text.contains("papers") && text.contains("disabled"));
            assert!(text.matches("[hidden]").count() >= 5);
        }
    }
    // A registration error may quote the rejected key before any rows exist.
    env.set_global_config("[mcp.servers.blueMarble44]\nenabled=false\n");
    for args in [&["mcp", "list"][..], &["mcp", "list", "--json"]] {
        let output = env.run(args, &keys).await;
        assert_clean_failure(
            &output,
            "malformed global MCP settings",
            "Check config.toml",
        );
        assert!(output.stdout.is_empty());
        assert!(!stderr_of(&output).contains("blueMarble44"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_list_reports_connected_disabled_and_failed_servers_without_secrets() {
    let env = CliEnv::new();
    let executable = std::env::current_exe().expect("current test executable");
    let global_config = format!(
        "default_model = \"{TEST_MODEL}\"\n\n\
         [mcp.servers.demo]\n\
         transport = \"stdio\"\n\
         command = \"{}\"\n\
         args = [\"--exact\", \"cli_breadth_mcp_stdio_entrypoint\", \"--nocapture\", \"--format\", \"terse\", \"--test-threads=1\"]\n\n\
         [mcp.servers.demo.env]\n\
         {MCP_MODE_ENV} = \"extras\"\n\
         DEMO_SECRET_TOKEN = \"super-secret-mcp-token\"\n\n\
         [mcp.servers.off]\n\
         transport = \"stdio\"\n\
         command = \"definitely-not-a-real-cli-breadth-binary\"\n\
         enabled = false\n\n\
         [mcp.servers.broken]\n\
         transport = \"stdio\"\n\
         command = \"definitely-not-a-real-cli-breadth-binary\"\n",
        escape_toml(&executable.display().to_string())
    );
    env.set_global_config(&global_config);
    // Project-scoped MCP servers must never be loaded or spawned.
    std::fs::write(
        env.workspace.join("opencode.toml"),
        "[mcp.servers.project]\ncommand = \"definitely-not-a-real-project-binary\"\n",
    )
    .expect("write project opencode.toml");

    let list = env
        .run_json(
            &["mcp", "list", "--json"],
            &[("DEMO_SECRET_TOKEN", "super-secret-mcp-token")],
        )
        .await;
    let servers = list["servers"].as_array().expect("servers array");
    let names: Vec<&str> = servers
        .iter()
        .map(|server| server["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        vec!["broken", "demo", "off"],
        "configured servers in name order; project-scoped servers are ignored"
    );

    for row in servers {
        assert_eq!(
            row["timeout_ms"],
            json!({"startup":10000,"catalog":30000,"execution":30000})
        );
    }
    let demo = servers
        .iter()
        .find(|server| server["name"] == json!("demo"))
        .expect("demo row");
    assert_eq!(demo["transport"], json!("stdio"));
    assert_eq!(demo["enabled"], json!(true));
    assert_eq!(demo["connected"], json!(true));
    assert_eq!(demo["status"], json!("connected"));
    assert_eq!(demo["tools"], json!(1));
    assert_eq!(demo["prompts"], json!(1));
    assert_eq!(demo["resources"], json!(1));
    assert_eq!(demo["resource_templates"], json!(0));
    assert_eq!(demo["auth"]["state"], json!("none"));
    assert!(demo.get("error").is_none());

    let off = servers
        .iter()
        .find(|server| server["name"] == json!("off"))
        .expect("off row");
    assert_eq!(off["enabled"], json!(false));
    assert_eq!(off["connected"], json!(false));
    assert_eq!(off["status"], json!("disabled"));
    assert_eq!(off["tools"], json!(0));

    let broken = servers
        .iter()
        .find(|server| server["name"] == json!("broken"))
        .expect("broken row");
    assert_eq!(broken["enabled"], json!(true));
    assert_eq!(broken["connected"], json!(false));
    assert_eq!(broken["status"], json!("failed"));
    assert!(
        broken["error"]
            .as_str()
            .unwrap_or_default()
            .contains("broken"),
        "failed server must carry a clean diagnostic: {broken}"
    );

    let raw = list.to_string();
    assert!(
        !raw.contains("super-secret-mcp-token"),
        "secret leaked: {raw}"
    );
    assert!(!raw.contains("DEMO_SECRET_TOKEN"), "env key leaked: {raw}");
    assert!(!raw.contains("project"), "project MCP server leaked: {raw}");

    // Human output: table + errors section + OAuth sign-in/out hint.
    let human = env.run(&["mcp", "list"], &[]).await;
    assert_success(&human, "mcp list human");
    let out = stdout_of(&human);
    for needle in [
        "NAME",
        "TRANSPORT",
        "ENABLED",
        "CONNECTED",
        "AUTH",
        "TOOLS",
        "PROMPTS",
        "RESOURCES",
        "TEMPLATES",
        "Timeouts in milliseconds",
        "STARTUP",
        "CATALOG",
        "EXECUTION",
        "demo",
        "off",
        "broken",
        "connected",
        "disabled",
        "failed",
        "Errors:",
        "mcp auth",
        "mcp logout",
    ] {
        assert!(
            out.contains(needle),
            "mcp list output missing `{needle}`:\n{out}"
        );
    }
    assert!(!out.contains("super-secret-mcp-token"));
    assert!(!out.contains("DEMO_SECRET_TOKEN"));
    assert!(
        !stderr_of(&human).contains("super-secret-mcp-token"),
        "secret leaked to stderr: {}",
        stderr_of(&human)
    );

    let short = env.run(&["mcp", "list", "--short"], &[]).await;
    assert_success(&short, "mcp list --short");
    assert!(short.stderr.is_empty());
    assert_eq!(
        stdout_of(&short),
        "✗ broken  failed\n✓ demo    connected\n○ off     disabled\n"
    );
    closed_stdout(&env, &["mcp", "list", "--short"]).await;

    // Empty config: friendly human message; JSON is an empty array.
    let empty_env = CliEnv::new();
    let empty_human = empty_env.run(&["mcp", "list"], &[]).await;
    assert_success(&empty_human, "mcp list empty");
    assert!(stdout_of(&empty_human).contains("No MCP servers configured"));
    let empty_json = empty_env.run_json(&["mcp", "list", "--json"], &[]).await;
    assert_eq!(empty_json, json!({ "servers": [] }));
    let brief = empty_env.run(&["mcp", "list", "--short"], &[]).await;
    assert_success(&brief, "empty mcp list --short");
    assert_eq!(stdout_of(&brief), "No MCP servers configured\n");

    empty_env.set_global_config("[mcp.servers.'https://example.invalid/PRIVATE']\nenabled=false\n");
    let invalid = empty_env.run(&["mcp", "list", "--short"], &[]).await;
    assert_clean_failure(&invalid, "invalid mcp list --short", "Check config.toml");
    assert!(invalid.stdout.is_empty());
    assert!(!stderr_of(&invalid).contains("PRIVATE") && !stderr_of(&invalid).contains("://"));
}

// ---------------------------------------------------------------------------
// 9. `doctor`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_reports_offline_configuration_without_secrets_or_spawning_mcp() {
    let env = CliEnv::new();
    let session = env.seed_session("Doctor session", TEST_MODEL);
    env.write_workspace_file("file.txt", "v0\n");
    env.seed_snapshot(session.id, &["file.txt"]).await;

    // Custom project agent + command, and a broken MCP server that doctor must
    // never spawn (it only counts config; `mcp list` connects).
    let agents_dir = env.workspace.join(".opencode").join("agents");
    std::fs::create_dir_all(&agents_dir).expect("agents dir");
    std::fs::write(
        agents_dir.join("helper.md"),
        "---\ndescription: Doctor helper\nmode: subagent\n---\nHELPER BODY\n",
    )
    .expect("write helper agent");
    let commands_dir = env.workspace.join(".opencode").join("commands");
    std::fs::create_dir_all(&commands_dir).expect("commands dir");
    std::fs::write(
        commands_dir.join("tidy.md"),
        "---\ndescription: Tidy up\n---\nTIDY BODY\n",
    )
    .expect("write tidy command");
    env.set_global_config(
        "default_model = \"test-model\"\n\n\
         [agents.explore]\n\
         model = \"test-cheap\"\n\n\
         [mcp.servers.never-spawned]\n\
         transport = \"stdio\"\n\
         command = \"definitely-not-a-real-doctor-binary\"\n\n\
         [mcp.servers.never-spawned.env]\n\
         DOCTOR_SECRET_TOKEN = \"super-secret-doctor-mcp-token\"\n",
    );

    // --- no API key: warning, still exit 0 ----------------------------------
    let doctor = env.run(&["doctor", "--json"], &[]).await;
    assert_success(&doctor, "doctor --json without key");
    let report: Value = serde_json::from_str(stdout_of(&doctor).trim()).expect("doctor JSON");
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(
        report["workspace_root"],
        json!(normalize_path(&env.workspace))
    );
    assert_eq!(
        report["workspace_key"],
        json!(normalize_path(&env.workspace))
    );
    assert_eq!(report["paths"]["global_config_exists"], json!(true));
    assert_eq!(report["paths"]["project_config_exists"], json!(false));
    assert_eq!(report["paths"]["database_exists"], json!(true));
    assert_eq!(report["paths"]["auth_file_exists"], json!(false));
    assert_eq!(report["paths"]["models_catalog_overridden"], json!(true));
    assert_eq!(
        report["paths"]["models_catalog"],
        json!(env.models_path.to_string_lossy())
    );
    assert_eq!(report["model"]["default"], json!(TEST_MODEL));
    assert_eq!(report["model"]["catalog_models"], json!(3));
    assert_eq!(report["model"]["provider"], json!("test"));
    assert_eq!(report["model"]["provider_kind"], json!("anthropic"));
    assert_eq!(report["model"]["api_key_env"], json!("TEST_API_KEY"));
    assert_eq!(report["model"]["api_key"], json!("missing"));
    assert_eq!(report["counts"]["sessions"], json!(1));
    assert_eq!(report["counts"]["snapshots"], json!(1));
    assert_eq!(report["counts"]["custom_agents"], json!(1));
    assert_eq!(report["counts"]["custom_commands"], json!(1));
    assert_eq!(report["counts"]["mcp_servers"], json!(1));
    assert_eq!(report["counts"]["mcp_enabled"], json!(1));
    assert_eq!(
        report["mcp"],
        json!([{ "name": "never-spawned", "transport": "stdio", "enabled": true }])
    );
    let checks = report["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|check| check["name"] == json!("model") && check["level"] == json!("warning")),
        "missing key must be a warning check: {checks:?}"
    );
    assert!(
        checks.iter().any(|check| check["name"] == json!("mcp")
            && check["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("not connected")),
        "doctor must state MCP is not connected: {checks:?}"
    );
    assert!(
        checks.iter().all(|check| check["level"] != json!("error")),
        "healthy config must have no error checks: {checks:?}"
    );
    let raw = report.to_string();
    assert!(
        !raw.contains("super-secret-doctor-mcp-token"),
        "secret leaked: {raw}"
    );
    assert!(
        !raw.contains("DOCTOR_SECRET_TOKEN"),
        "env key leaked: {raw}"
    );
    assert!(
        !raw.contains("definitely-not-a-real-doctor-binary"),
        "MCP command must not be printed: {raw}"
    );
    assert!(
        !raw.contains("failed to start") && !raw.contains("failed to spawn"),
        "doctor must not spawn MCP servers: {raw}"
    );

    // Human report: readable summary, warning check, result line, no secrets.
    let human = env.run(&["doctor"], &[]).await;
    assert_success(&human, "doctor human");
    let out = stdout_of(&human);
    for needle in [
        "TruongCode doctor (opencode-rs ",
        "Workspace:",
        "Global config:",
        "Project config:",
        "Model: test-model",
        "API key: missing",
        "catalog: 3 models",
        "Counts: 1 session",
        "Checks:",
        "[ok] config",
        "[warning] model",
        "Result: ok",
    ] {
        assert!(
            out.contains(needle),
            "doctor human output missing `{needle}`:\n{out}"
        );
    }
    assert!(!out.contains("super-secret-doctor-mcp-token"));

    // --- with an API key: available, never printed ---------------------------
    let with_key = env
        .run_json(
            &["doctor", "--json"],
            &[("TEST_API_KEY", "super-secret-doctor-key")],
        )
        .await;
    assert_eq!(with_key["model"]["api_key"], json!("available"));
    assert_eq!(with_key["ok"], json!(true));
    let raw = with_key.to_string();
    assert!(
        !raw.contains("super-secret-doctor-key"),
        "secret leaked: {raw}"
    );

    // --- unknown default model is an error check → exit 1 with a report ------
    env.set_global_config("default_model = \"no-such-model\"\n");
    let broken = env.run(&["doctor", "--json"], &[]).await;
    assert_eq!(
        broken.status.code(),
        Some(1),
        "unknown default model must fail doctor"
    );
    let report: Value = serde_json::from_str(stdout_of(&broken).trim()).expect("doctor JSON");
    assert_eq!(report["ok"], json!(false));
    assert_eq!(report["model"]["default"], json!("no-such-model"));
    assert_eq!(report["model"]["api_key"], json!("unknown"));
    let checks = report["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|check| check["name"] == json!("model") && check["level"] == json!("error")),
        "unknown model must be an error check: {checks:?}"
    );
    assert!(
        stderr_of(&broken).is_empty(),
        "doctor reports failures on stdout, not as a runtime error: {}",
        stderr_of(&broken)
    );

    // --- invalid config: error check, exit 1, report still rendered ----------
    env.set_global_config("this is not = [valid toml\n");
    let invalid = env.run(&["doctor"], &[]).await;
    assert_eq!(
        invalid.status.code(),
        Some(1),
        "invalid config must fail doctor"
    );
    let out = stdout_of(&invalid);
    assert!(
        out.contains("Checks:"),
        "doctor still prints the report: {out}"
    );
    assert!(
        out.contains("[error] config"),
        "config error check missing:\n{out}"
    );
    assert!(
        out.contains("Result: failed"),
        "doctor result missing:\n{out}"
    );
    assert!(
        !out.contains("super-secret"),
        "doctor must never print secrets: {out}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pdf_session_transfer_preserves_mixed_parts_and_rejects_invalid_documents_atomically() {
    let env = CliEnv::new();
    let path = env.root.path().join("pdf.json");
    let file = path.to_string_lossy();
    let data = encode_base64(b"%PDF-1.4\nprivate content\n%%EOF\n");
    let pdf = json!({"type":"document","media_type":"application/pdf","name":"../report.pdf","data":data});
    let image = json!({"type":"image","media_type":"image/png","name":"pic.png","data":encode_base64(&png_bytes())});
    let mut payload = json!({
        "session":{"title":"PDF docs"},
        "messages":[{"role":"user","parts":[pdf, image, {"type":"text","text":"check"}]}]
    });
    std::fs::write(&path, payload.to_string()).unwrap();
    let imported = env.run_json(&["import", &file, "--json"], &[]).await;
    let id = imported["session_id"].as_str().unwrap();
    let exported = env.run_json(&["export", id, "--json"], &[]).await;
    payload["messages"][0]["parts"][0]["name"] = json!("report.pdf");
    let expected = &payload["messages"][0]["parts"];
    assert_eq!(&exported["messages"][0]["parts"], expected);
    let stored = env
        .open_repository()
        .load_messages(Uuid::parse_str(id).unwrap())
        .unwrap();
    assert_eq!(&json!(stored[0].parts), expected);

    let mut mislabeled = image.clone();
    mislabeled["type"] = json!("document");
    let mut bad_magic = pdf.clone();
    bad_magic["data"] = image["data"].clone();
    for (role, parts, error) in [
        ("assistant", json!([pdf]), "only user messages"),
        ("tool", json!([pdf]), "only user messages"),
        ("user", json!([mislabeled]), "invalid PDF attachment"),
        ("user", json!([pdf, bad_magic]), "invalid PDF attachment"),
        ("user", Value::Array(vec![pdf; 9]), "too many attachments"),
    ] {
        payload["messages"][0] = json!({"role":role,"parts":parts});
        std::fs::write(&path, payload.to_string()).unwrap();
        let output = env.run(&["import", &file], &[]).await;
        assert_clean_failure(&output, "PDF import", error);
        assert!(!stderr_of(&output).contains(&data));
        assert!(!stdout_of(&output).contains(&data));
    }
    assert_eq!(env.open_repository().list_sessions().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_transfer_aliases_preserve_json_and_validation() {
    let env = CliEnv::new();
    let (source, messages) = rich_session(&env);
    let id = source.id.to_string();
    let direct = env.run(&["export", &id, "--json"], &[]).await;
    let nested = env.run(&["session", "export", &id, "--json"], &[]).await;
    assert_success(&direct, "direct export");
    assert_success(&nested, "session export");
    assert_eq!(nested.stdout, direct.stdout);
    assert_eq!(nested.stderr, direct.stderr);

    let path = env.root.path().join("session.json");
    let name = path.to_str().unwrap();
    let summary = env
        .run_json(&["session", "export", "-o", name, "--json"], &[])
        .await;
    assert_eq!(summary["session_id"], json!(source.id));
    assert_eq!(summary["messages"], json!(messages.len()));
    assert_eq!(std::fs::read(&path).unwrap(), direct.stdout);
    let imported = env
        .run_json(&["session", "import", name, "--json"], &[])
        .await;
    assert_ne!(imported["session_id"], json!(source.id));
    assert_eq!(
        imported["workspace_path"],
        json!(normalize_path(&env.workspace))
    );
    assert_eq!(imported["messages"], json!(messages.len()));
    let repository = env.open_repository();
    let before = repository.list_sessions().unwrap();
    assert_eq!(before.len(), 2);
    std::fs::write(&path, "{invalid").unwrap();
    let bad = env.run(&["session", "import", name, "--json"], &[]).await;
    let direct_bad = env.run(&["import", name, "--json"], &[]).await;
    assert_eq!(bad.status.code(), Some(1));
    assert!(bad.stdout.is_empty());
    assert_eq!(bad.stderr, direct_bad.stderr);
    assert_eq!(repository.list_sessions().unwrap(), before);
}

async fn discovery_oracle(
    args: &[&str],
    status: u16,
    body: &str,
    base_suffix: &str,
) -> (Output, String) {
    discovery_with_catalog(args, status, body, base_suffix, "").await
}

async fn discovery_with_catalog(
    args: &[&str],
    status: u16,
    body: &str,
    base_suffix: &str,
    routes: &str,
) -> (Output, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let env = CliEnv::new();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let empty = if routes.is_empty() { "models = []" } else { "" };
    let catalog = format!(
        r#"{empty}

[[providers]]
id="proxy"
kind="openai_compat"
base_url="http://{address}/org/v1{base_suffix}"
api_key_env="TEST_API_KEY"
{routes}"#
    );
    std::fs::write(&env.models_path, &catalog).unwrap();
    let response=format!("HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    let serve = tokio::spawn(async move {
        let (mut socket, _) =
            tokio::time::timeout(std::time::Duration::from_secs(15), listener.accept())
                .await
                .unwrap()
                .unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            let mut bytes = [0; 2048];
            let n = socket.read(&mut bytes).await.unwrap();
            assert_ne!(n, 0);
            buf.extend_from_slice(&bytes[..n]);
            assert!(buf.len() < 8192);
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(buf).unwrap()
    });
    let output = env
        .run(args, &[("TEST_API_KEY", "local-test-credential")])
        .await;
    for text in [stdout_of(&output), stderr_of(&output)] {
        assert!(!text.contains("local-test-credential") && !text.contains("raw-proxy-secret"));
    }
    assert_eq!(std::fs::read_to_string(&env.models_path).unwrap(), catalog);
    assert!(!env.db_path().exists());
    (output, serve.await.unwrap())
}

#[tokio::test]
async fn model_discovery_lmstudio_is_explicit_read_only_and_preserves_the_selected_origin() {
    let list = r#"{"models":[{"type":"llm","key":"org/coder","display_name":"raw-proxy-secret","loaded_instances":[{"config":{"context_length":4096}}],"max_context_length":65536,"capabilities":{"vision":false,"trained_for_tool_use":true}},{"type":"embedding","key":"hidden"}]}"#;
    let (output, request) = discovery_oracle(
        &[
            "models",
            "--provider",
            "proxy",
            "--discover",
            "lmstudio",
            "--json",
        ],
        200,
        list,
        "/",
    )
    .await;
    assert!(output.status.success(), "{}", stderr_of(&output));
    assert!(request.starts_with("GET /org/api/v1/models HTTP/1.1"));
    assert!(request
        .to_ascii_lowercase()
        .contains("authorization: bearer local-test-credential\r\n"));
    let result: Value = serde_json::from_str(&stdout_of(&output)).unwrap();
    assert_eq!(result["source"], "lmstudio");
    assert_eq!(result["omitted"], 1);
    assert_eq!(result["models"][0]["id"], "org/coder");
    assert_eq!(result["models"][0]["contextWindow"], 4096);
    assert!(result["models"][0].get("maxInput").is_none());
    assert_eq!(result["models"][0]["vision"], false);
    assert_eq!(result["models"][0]["tools"], true);
    let (ids, request) = discovery_oracle(
        &[
            "models",
            "--provider",
            "proxy",
            "--discover",
            "lmstudio",
            "--anonymous",
            "--ids",
        ],
        200,
        list,
        "",
    )
    .await;
    assert!(ids.status.success(), "{}", stderr_of(&ids));
    assert_eq!(stdout_of(&ids), "proxy/org/coder\n");
    assert!(!request.to_ascii_lowercase().contains("authorization:"));
}

#[tokio::test]
async fn model_discovery_ollama_is_anonymous_and_reports_context_and_omissions() {
    // Even an entry with normal installed metadata must not start a lookup
    // for a cloud model. discovery_oracle only serves the initial inventory.
    let tags = r#"{"models":[{"name":"coder:cloud","model":"coder:cloud","size":256,"digest":"raw-proxy-secret"}]}"#;
    let args = ["models", "--provider", "proxy", "--discover", "ollama"];
    let (table, request) = discovery_oracle(&args, 200, tags, "/").await;
    assert!(table.status.success(), "{}", stderr_of(&table));
    assert!(request.starts_with("GET /org/api/tags HTTP/1.1"));
    assert!(!request.to_ascii_lowercase().contains("authorization"));
    let text = stdout_of(&table);
    assert!(text.contains("Ollama context is estimated") && text.contains("4,096"));
    assert!(text.contains("Omitted 1.") && text.contains("up to 32 distinct local models"));
    assert!(!text.contains("coder:cloud"));

    let (output, request) =
        discovery_oracle(&[&args[..], &["--json"]].concat(), 200, tags, "").await;
    assert!(output.status.success(), "{}", stderr_of(&output));
    assert!(!request.to_ascii_lowercase().contains("authorization"));
    let data: Value = serde_json::from_str(&stdout_of(&output)).unwrap();
    assert_eq!(
        data,
        serde_json::json!({"provider":"proxy","source":"ollama","omitted":1,"models":[]})
    );
}

#[tokio::test]
async fn model_discovery_uses_only_the_configured_origin_and_never_saves_remote_aliases() {
    let (output,request)=discovery_oracle(
        &["models","--provider","proxy","--discover","litellm","--json"],200,
        r#"{"data":[{"model_name":"fast","litellm_params":{"api_key":"raw-proxy-secret","model":"upstream/code"},"model_info":{"max_input_tokens":64000,"supports_function_calling":true}},{"model_name":"embed","model_info":{"mode":"embedding"}}]}"#,
        "/chat/completions"
    ).await;
    assert!(output.status.success(), "{}", stderr_of(&output));
    let listing: Value = serde_json::from_str(&stdout_of(&output)).unwrap();
    assert_eq!(listing["provider"], "proxy");
    assert_eq!(listing["source"], "model_info");
    assert_eq!(listing["omitted"], 1);
    assert_eq!(listing["models"][0]["id"], "fast");
    assert_eq!(listing["models"][0]["contextWindow"], 64000);
    assert_eq!(listing["models"][0]["maxInput"], 64000);
    assert_eq!(listing["models"][0]["upstream"], "upstream/code");
    assert!(request.starts_with("GET /org/v1/model/info HTTP/1.1"));
    assert!(request
        .to_lowercase()
        .contains("authorization: bearer local-test-credential\r\n"));
}

#[tokio::test]
async fn model_discovery_keeps_prompt_capacity_distinct_in_json_and_plain_text() {
    let list = r#"{"data":[
        {"model_name":"capped","max_input_tokens":1,"model_info":{"context_length":131072,
            "max_input_tokens":8192,"max_output_tokens":16384,"private":"raw-proxy-secret"}},
        {"model_name":"legacy","model_info":{"context_length":32768,
            "max_input_tokens":"invalid","max_output_tokens":4096}}
    ]}"#;
    let mut args = vec![
        "models",
        "--provider",
        "proxy",
        "--discover",
        "litellm",
        "--anonymous",
    ];
    let (table, request) = discovery_oracle(&args, 200, list, "").await;
    assert!(table.status.success(), "{}", stderr_of(&table));
    assert!(request.starts_with("GET /org/v1/model/info HTTP/1.1"));
    assert!(!request.to_ascii_lowercase().contains("authorization:"));
    let text = stdout_of(&table);
    assert!(text
        .lines()
        .any(|row| row.trim() == "proxy/capped  context 131072  input 8192  output 16384"));
    assert!(text
        .lines()
        .any(|row| row.trim() == "proxy/legacy  context 32768  output 4096"));
    args.push("--json");
    let (json, _) = discovery_oracle(&args, 200, list, "").await;
    assert!(json.status.success(), "{}", stderr_of(&json));
    let data: Value = serde_json::from_slice(&json.stdout).unwrap();
    let models = &data["models"];
    assert_eq!(models[0]["contextWindow"], 131072);
    assert_eq!(models[0]["maxInput"], 8192);
    assert_eq!(models[0]["maxOutput"], 16384);
    assert!(models[1].get("maxInput").is_none());
    assert_eq!(models[1]["id"], "legacy");
}

#[tokio::test]
async fn model_ids_order_qualified_routes_by_the_entire_spelling_before_breaking_case_ties() {
    let env = CliEnv::new();
    let mut catalog = String::new();
    for (provider, ids) in [
        ("openai", &["gpt-5"][..]),
        ("OpenAI", &["b"]),
        ("openai-x", &["a"]),
        (
            "anthropic",
            &[
                "claude-sonnet-5-5",
                "claude-opus-5-5",
                "Claude_10",
                "claude.9",
            ],
        ),
    ] {
        catalog.push_str(&format!(
            r#"
[[providers]]
id="{provider}"
kind="openai_compat"
base_url="http://127.0.0.1:9"
api_key_env="TEST_API_KEY"
"#
        ));
        for id in ids {
            catalog.push_str(&format!(
                r#"
[[models]]
id="{id}"
provider="{provider}"
context_window=4096
max_output=512
"#
            ));
        }
    }
    std::fs::write(&env.models_path, catalog).unwrap();
    for (args, expected) in [
        (
            &["models", "--ids"][..],
            concat!(
                "anthropic/Claude_10\nanthropic/claude-opus-5-5\nanthropic/claude-sonnet-5-5\n",
                "anthropic/claude.9\nopenai-x/a\nOpenAI/b\nopenai/gpt-5\n"
            ),
        ),
        (
            &["models", "--ids", "--provider", "openai"],
            "openai/gpt-5\n",
        ),
        (&["models", "--ids", "--provider", "OpenAI"], "OpenAI/b\n"),
    ] {
        let out = env.run(args, &[]).await;
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stdout_of(&out), expected);
        assert!(out.stderr.is_empty());
    }
}

#[tokio::test]
async fn model_discovery_ids_use_the_same_full_route_order_as_offline_choices() {
    let (ids, request) = discovery_oracle(
        &[
            "models",
            "--provider",
            "proxy",
            "--discover",
            "--ids",
            "--anonymous",
        ],
        200,
        r#"{"data":[{"id":"beta.2"},{"id":"Beta-1"},{"id":"Beta_3"},{"id":"beta-1"}]}"#,
        "/responses",
    )
    .await;
    assert!(ids.status.success(), "{ids:?}");
    assert_eq!(
        stdout_of(&ids),
        "proxy/Beta_3\nproxy/beta-1\nproxy/Beta-1\nproxy/beta.2\n"
    );
    assert!(ids.stderr.is_empty());
    assert!(!request.to_ascii_lowercase().contains("authorization:"));
}

#[tokio::test]
async fn model_discovery_supports_anonymous_ids_safe_errors_and_readable_table() {
    let (ids, request) = discovery_oracle(
        &[
            "models",
            "--provider",
            "proxy",
            "--discover",
            "--ids",
            "--anonymous",
        ],
        200,
        r#"{"data":[{"id":"test/small"},{"id":"beta"},{"id":"beta"}]}"#,
        "/responses",
    )
    .await;
    assert!(ids.status.success(), "{}", stderr_of(&ids));
    assert_eq!(stdout_of(&ids), "proxy/beta\nproxy/test/small\n");
    assert!(request.starts_with("GET /org/v1/models HTTP/1.1"));
    assert!(!request.to_lowercase().contains("authorization:"));
    let (table,_)=discovery_oracle(
        &["models","--provider","proxy","--discover","openai"],200,
        r#"{"data":[{"id":"team","model":"vendor/large","supports_function_calling":false,"context_length":4096}]}"#,
        ""
    ).await;
    assert!(table.status.success(), "{}", stderr_of(&table));
    for text in [
        "preview only",
        "proxy/team",
        "vendor/large",
        "no tools",
        "context 4096",
    ] {
        assert!(stdout_of(&table).contains(text));
    }
    let (denied, _) = discovery_oracle(
        &["models", "--provider", "proxy", "--discover"],
        401,
        "raw-proxy-secret local-test-credential",
        "",
    )
    .await;
    assert!(!denied.status.success());
    assert!(stdout_of(&denied).is_empty());
    assert!(stderr_of(&denied).contains("401"));
}

#[tokio::test]
async fn model_discovery_ids_preserve_new_choices_but_never_redirect_to_a_shadow_or_alias() {
    let mut routes = String::from(
        r#"model_aliases={"proxy/wire"="wire"}

[[providers]]
id="foreign"
kind="openai_compat"
base_url="http://127.0.0.1:1"
api_key_env="UNUSED_API_KEY"
"#,
    );
    for (owner, id) in [
        ("proxy", "good"),
        ("proxy", "proxy/wire"),
        ("proxy", "proxy/direct"),
        ("proxy", "shadow"),
        ("foreign", "proxy/shadow"),
        ("foreign", "other"),
        ("proxy", "ambiguous"),
        ("foreign", "ambiguous"),
        ("proxy", "retired"),
    ] {
        routes.push_str(&format!(
            r#"
[[models]]
provider="{owner}"
id="{id}"
context_window=4096
max_output=512
"#
        ));
    }
    routes.push_str("retired_replacement=\"PRIVATE_REPLACEMENT\"\n");
    // A qualified literal may select another provider or send the whole
    // literal over the same transport. An alias does the reverse, removing
    // the prefix even when it is part of the discovered remote name.
    let ids = [
        "ambiguous",
        "direct",
        "fresh/nested",
        "good",
        "other",
        "proxy/direct",
        "proxy/wire",
        "retired",
        "shadow",
        "wire",
    ];
    let body = json!({"data": ids.map(|id| json!({"id": id}))}).to_string();
    let args = [
        "models",
        "--provider",
        "proxy",
        "--discover",
        "openai",
        "--anonymous",
    ];
    for output_mode in [&["--ids"][..], &["--json"], &[]] {
        let (output, request) = discovery_with_catalog(
            &[args.as_slice(), output_mode].concat(),
            200,
            &body,
            "",
            &routes,
        )
        .await;
        assert!(output.status.success(), "{output:?}");
        assert!(request.starts_with("GET /org/v1/models HTTP/1.1"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        let out = stdout_of(&output);
        let err = stderr_of(&output);
        match output_mode {
            ["--ids"] => {
                assert_eq!(
                    out,
                    "proxy/fresh/nested\nproxy/good\nproxy/other\nproxy/proxy/direct\nproxy/wire\n"
                );
                assert_eq!(err.lines().count(), 1);
                assert!(err.contains("Skipped 5 preview IDs"));
                assert!(
                    !err.contains("foreign") && !err.contains("PRIVATE") && !err.contains("shadow")
                );
            }
            ["--json"] => {
                let value: Value = serde_json::from_str(&out).unwrap();
                assert_eq!(value["omitted"], 0);
                let rows = value["models"].as_array().unwrap();
                assert_eq!(rows.len(), ids.len());
                for (row, id) in rows.iter().zip(ids) {
                    assert_eq!(row["id"], id);
                }
                assert!(err.is_empty());
            }
            _ => {
                assert!(err.is_empty() && out.contains("10 model(s)"));
                for id in ids {
                    assert!(
                        out.lines().any(|line| line.trim() == format!("proxy/{id}")),
                        "{out}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn model_discovery_ids_do_not_offer_an_unknown_route_for_duplicate_providers() {
    let duplicate = r#"
[[providers]]
id="proxy"
kind="openai_compat"
base_url="http://127.0.0.1:1"
api_key_env="UNUSED_API_KEY"

[[models]]
provider="proxy"
id="existing"
context_window=4096
max_output=512
"#;
    let (output, _) = discovery_with_catalog(
        &[
            "models",
            "--provider",
            "proxy",
            "--discover",
            "--anonymous",
            "--ids",
        ],
        200,
        r#"{"data":[{"id":"fresh"}]}"#,
        "",
        duplicate,
    )
    .await;
    assert!(output.status.success() && output.stdout.is_empty());
    assert!(stderr_of(&output).contains("Skipped 1 preview ID "));
}

#[tokio::test]
async fn model_discovery_never_happens_from_a_normal_listing_or_an_unselected_provider() {
    let env = CliEnv::new();
    let output = env.run(&["models", "--ids"], &[]).await;
    assert!(output.status.success());
    assert!(stdout_of(&output).contains("test/test-model"));
    for args in [
        vec!["models", "--discover"],
        vec!["models", "--anonymous", "--provider", "test"],
        vec!["models", "--discover", "--provider", "unknown"],
        vec!["models", "--discover", "--provider", "test"],
        vec![
            "models",
            "--discover",
            "openai",
            "--provider",
            "test",
            "--url",
            "http://example.com",
        ],
    ] {
        let output = env.run(&args, &[]).await;
        assert!(!output.status.success(), "{args:?}");
        assert!(stdout_of(&output).is_empty());
        assert!(!stderr_of(&output).contains("Could not reach"));
    }
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn gateway_aliases_list_once_and_invalid_config_never_falls_back() {
    let env = CliEnv::new();
    let catalog = r#"
[[providers]]
id="local"
kind="openai_compat"
base_url="http://localhost:1/v1"
api_key_env="TEST_API_KEY"
model_aliases={"local/meta/muse"="meta/muse"}
[[models]]
id="local/meta/muse"
provider="local"
context_window=4096
max_output=512
[[models]]
id="local/literal"
provider="local"
context_window=4096
max_output=512
"#;
    std::fs::write(&env.models_path, catalog).unwrap();
    let ids = env.run(&["models", "--ids"], &[]).await;
    assert!(ids.status.success(), "{ids:?}");
    assert_eq!(
        String::from_utf8(ids.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["local/local/literal", "local/meta/muse"]
    );
    for broken in [
        catalog.replace(r#"="meta/muse""#, r#"="other""#),
        catalog.replace("openai_compat", "anthropic"),
        catalog.replace(r#"id="local/meta/muse""#, r#"id="other""#),
        catalog.replace(r#"provider="local""#, r#"provider="other""#),
    ] {
        std::fs::write(&env.models_path, broken).unwrap();
        let ids = env.run(&["models", "--ids"], &[]).await;
        assert!(!ids.status.success());
        assert!(ids.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&ids.stderr).contains("Invalid gateway model mapping"),
            "{ids:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_session_transfer_preserves_order_and_search_never_sees_payloads_or_directories()
{
    let env = CliEnv::new();
    let path = env.root.path().join("recording.json");
    let file = path.to_string_lossy();
    let data=encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0");
    let clip=encode_base64(b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00");
    let audio = json!({"type":"recording","media_type":"audio/wav","name":"../PRIVATE_PATH/meeting.wav","data":data});
    let pdf = json!({"type":"document","media_type":"application/pdf","name":"notes.pdf","data":"JVBERi0xLjcK"});
    let video = json!({"type":"recording","media_type":"video/webm","name":"https://PRIVATE_PATH/clip?token=never","data":clip});
    let mut payload = json!({"session":{"title":"Discussion"},"messages":[{"role":"user","parts":[audio,pdf,video,{"type":"text","text":"inspect"}]}]});
    std::fs::write(&path, payload.to_string()).unwrap();
    let imported = env.run_json(&["import", &file, "--json"], &[]).await;
    let id = imported["session_id"].as_str().unwrap();
    let destination = env.root.path().join("PRIVATE_EXPORT.json");
    let output = destination.to_str().unwrap();
    for args in [
        vec!["export"],
        vec!["export", id, "--json"],
        vec!["export", "--session", id, "-o", output],
        vec!["session", "export", "--session", id, "--json"],
    ] {
        let result = env.run(&args, &[]).await;
        assert_clean_failure(&result, "ordinary recording export", "--include-recordings");
        for hidden in [
            &data[..],
            &clip,
            "PRIVATE_EXPORT",
            "Discussion",
            "inspect",
            "meeting.wav",
        ] {
            assert!(!stderr_of(&result).contains(hidden));
        }
        assert!(!destination.exists());
    }
    let implicit = env
        .run(&["export", "--include-recordings", "-o", output], &[])
        .await;
    assert_clean_failure(&implicit, "implicit recording export", "session ID");
    assert!(!destination.exists());
    let summary = env.run_json(&["export", id, "--sanitize"], &[]).await;
    assert_eq!(
        summary["messages"][0]["parts"][0],
        json!({"type":"recording"})
    );
    for hidden in [
        &data[..],
        &clip,
        "Discussion",
        "inspect",
        "meeting.wav",
        "video.webm",
    ] {
        assert!(!summary.to_string().contains(hidden));
    }
    let flags = [
        "export",
        "--session",
        id,
        "--include-recordings",
        "-o",
        output,
        "--json",
    ];
    let status = env.run_json(&flags, &[]).await;
    let saved = std::fs::read(&destination).unwrap();
    assert_eq!(
        status,
        json!({"recordings":true,"messages":1,"bytes":saved.len()})
    );
    assert_eq!(saved.last(), Some(&b'\n'));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            destination.metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    let duplicate = env.run(&flags, &[]).await;
    assert_clean_failure(&duplicate, "existing recording backup", "new local .json");
    assert!(!stderr_of(&duplicate).contains("PRIVATE_EXPORT"));
    assert_eq!(std::fs::read(&destination).unwrap(), saved);
    let exported: Value = serde_json::from_slice(&saved).unwrap();
    let restored = CliEnv::new();
    let reimported = restored.run_json(&["import", output, "--json"], &[]).await;
    let restored_id = reimported["session_id"].as_str().unwrap().parse().unwrap();
    let rows = restored
        .open_repository()
        .load_messages(restored_id)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        serde_json::to_value(&rows[0].parts).unwrap(),
        exported["messages"][0]["parts"]
    );
    payload["messages"][0]["parts"][0]["name"] = json!("meeting.wav");
    payload["messages"][0]["parts"][2]["name"] = json!("video.webm");
    assert_eq!(
        exported["messages"][0]["parts"],
        payload["messages"][0]["parts"]
    );
    for query in ["meeting.wav", "video.webm"] {
        let hits = env
            .run_json(&["sessions", "--search", query, "--json"], &[])
            .await;
        assert_eq!(hits[0]["id"], json!(id));
        assert_eq!(hits[0]["message_matches"], json!(1));
        assert!(hits[0]["snippets"].to_string().contains(query));
        assert!(!hits.to_string().contains("PRIVATE_PATH"));
    }
    for query in ["PRIVATE_PATH", "UklGR", "GkXf", "token=never"] {
        assert_eq!(
            env.run_json(&["sessions", "--search", query, "--json"], &[])
                .await,
            json!([])
        );
    }
    let mut wrong = video.clone();
    wrong["data"] = json!(data);
    let mut bad = audio.clone();
    bad["data"] = json!("data:audio/wav;base64,never");
    for (role, parts, error) in [
        ("assistant", json!([audio]), "only user messages"),
        ("tool", json!([video]), "only user messages"),
        ("user", json!([pdf, wrong]), "invalid recording attachment"),
        ("user", json!([bad]), "invalid recording attachment"),
        ("user", json!(vec![audio.clone(); 5]), "too many recordings"),
        (
            "user",
            json!([pdf, pdf, pdf, pdf, pdf, pdf, pdf, video, audio]),
            "too many attachments",
        ),
    ] {
        payload["messages"][0] = json!({"role":role,"parts":parts});
        std::fs::write(&path, payload.to_string()).unwrap();
        let result = env.run(&["import", &file], &[]).await;
        assert_clean_failure(&result, "recording import", error);
        for hidden in [
            &data[..],
            &clip,
            "PRIVATE_PATH",
            "token=never",
            "data:audio/wav",
        ] {
            assert!(!stderr_of(&result).contains(hidden));
            assert!(!stdout_of(&result).contains(hidden));
        }
    }
    assert_eq!(env.open_repository().list_sessions().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_export_requires_exact_scope_and_valid_media() {
    let env = CliEnv::new();
    for args in [
        vec!["export", "--include-recordings", "--pick"],
        vec![
            "export",
            "--include-recordings",
            "--pick",
            "--sanitize",
            "-o",
            "out.json",
        ],
        vec![
            "export",
            "--include-recordings",
            "--session",
            "a027bd38-cb77-4422-87a8-5aa7cba5d2dd",
        ],
    ] {
        assert!(Cli::try_parse_from(std::iter::once("opencode-rs").chain(args)).is_err());
    }
    let ordinary = env.seed_session("PRIVATE_TITLE", "model");
    let other = env.seed_session_in("PRIVATE_TITLE", "model", "other-workspace");
    let broken = env.seed_session("PRIVATE_TITLE", "model");
    env.seed_message(
        broken.id,
        Role::User,
        vec![MessagePart::recording(
            "video/webm",
            "PRIVATE_BYTES",
            Some("PRIVATE_NAME.webm".into()),
        )],
        10,
    );
    let target = env.workspace.join("private-export.json");
    for (id, error) in [
        (ordinary.id, "has no recordings"),
        (other.id, "current workspace"),
        (broken.id, "stored attachment is invalid"),
    ] {
        let result = env
            .run(
                &[
                    "export",
                    &id.to_string(),
                    "--include-recordings",
                    "-o",
                    "private-export.json",
                ],
                &[],
            )
            .await;
        assert_clean_failure(&result, "invalid recording export", error);
        assert!(!stderr_of(&result).contains("PRIVATE"));
        assert!(!target.exists());
    }
    assert_clean_failure(
        &env.run(
            &[
                "export",
                "--include-recordings",
                "--pick",
                "-o",
                "private-export.json",
            ],
            &[],
        )
        .await,
        "non-interactive recording export",
        "needs interactive",
    );
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(&env.workspace).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_existing_import_compares_the_complete_normalized_history_not_source_ids() {
    let env = CliEnv::new();
    let (source, original) = rich_session(&env);
    let mut payload = env.run_json(&["export", &source.id.to_string()], &[]).await;
    payload["session"]["title"] = json!("  Imported\t  history ");
    payload["messages"][0]
        .as_object_mut()
        .unwrap()
        .remove("created_at");
    env.write_workspace_file("copy.json", &payload.to_string());
    let args = &["import", "copy.json", "--skip-existing", "--json"];
    let created = env.run_json(args, &[]).await;
    assert_eq!(created["skipped"], false);
    assert_eq!(created["title"], "Imported history");
    assert_ne!(created["session_id"], json!(source.id));
    assert!(created.get("warning").is_none());
    let repo = env.open_repository();
    let before = repo.list_sessions().unwrap();

    // Equivalent sanitized names, new wire IDs and remapped compaction
    // pointers still describe the same conversation.
    payload["session"]["id"] = json!(Uuid::new_v4());
    payload["session"]["title"] = json!("Imported history");
    payload["messages"][0]["parts"][1]["name"] = json!("pic.png");
    payload["workspace_path"] = json!("ignored");
    let new_target = Uuid::new_v4();
    payload["messages"][1]["id"] = json!(new_target);
    payload["messages"][3]["parts"][0]["compacted_up_to_message_id"] = json!(new_target);
    env.write_workspace_file("copy.json", &payload.to_string());
    let match_result = env
        .run_json(
            &[
                "session",
                "import",
                "copy.json",
                "--skip-existing",
                "--json",
            ],
            &[],
        )
        .await;
    assert_eq!(match_result, json!({"skipped":true}));
    let human = env
        .run(&["import", "copy.json", "--skip-existing"], &[])
        .await;
    assert_success(&human, "skip identical");
    assert!(human.stdout.is_empty());
    assert!(stderr_of(&human).contains("Session already exists"));
    for forbidden in [
        created["session_id"].as_str().unwrap(),
        "Imported history",
        "pic.png",
        "file body",
    ] {
        assert!(!stderr_of(&human).contains(forbidden));
    }
    assert_eq!(repo.list_sessions().unwrap(), before);
    let default = env.run_json(&["import", "copy.json", "--json"], &[]).await;
    assert_ne!(default["session_id"], created["session_id"]);
    assert!(default.get("skipped").is_none());

    // A supplied matching owner can never override a mismatch in any part.
    payload["session"]["id"] = created["session_id"].clone();
    payload["messages"][3]["parts"][0]["compacted_up_to_message_id"] =
        payload["messages"][0]["id"].clone();
    env.write_workspace_file("copy.json", &payload.to_string());
    assert_eq!(env.run_json(args, &[]).await["skipped"], false);
    payload["messages"][1]["created_at"] = json!(1_700_000_000_847_i64);
    env.write_workspace_file("copy.json", &payload.to_string());
    assert_eq!(env.run_json(args, &[]).await["skipped"], false);
    payload["messages"][2]["parts"][0]["output"] = json!("changed tool result");
    env.write_workspace_file("copy.json", &payload.to_string());
    assert_eq!(env.run_json(args, &[]).await["skipped"], false);
    payload["messages"][3]["parts"][0]["compacted_up_to_message_id"] = json!(Uuid::new_v4());
    env.write_workspace_file("copy.json", &payload.to_string());
    let incomplete = env.run_json(args, &[]).await;
    assert_eq!(incomplete["skipped"], false);
    assert!(incomplete["warning"]
        .as_str()
        .unwrap()
        .contains("fresh session"));
    assert!(!incomplete.to_string().contains("changed tool result"));
    assert_eq!(repo.load_messages(source.id).unwrap(), original);
}

#[tokio::test]
async fn bundled_model_ids_do_not_send_direct_choices_to_a_gateway() {
    let env = CliEnv::new();
    for (provider, bare, gateway) in [
        ("openai", "gpt-6.3-astra", "openrouter"),
        ("google", "gemini-4-neon", "openrouter"),
        ("meta", "muse-ember-1.1", "vercel"),
        ("mistral", "mistral-large-4", "vercel"),
    ] {
        let shadow = format!("{provider}/{bare}");
        for (selected, expected) in [
            (provider, bare.to_owned()),
            (gateway, format!("{gateway}/{shadow}")),
        ] {
            let out = env
                .command(&["models", "--ids", "--provider", selected])
                .env_remove("OPENCODE_RS_MODELS")
                .output()
                .await
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let ids = stdout_of(&out);
            assert!(
                ids.lines().any(|s| s == expected),
                "{selected} needs {expected}"
            );
            assert!(!ids.lines().any(|s| s == shadow));
        }
    }
}

#[tokio::test]
async fn model_ids_omit_unusable_routes_without_rewriting_literals_or_echoing_unsafe_names() {
    let env = CliEnv::new();
    let provider = |name: &str| {
        format!(
            r#"
[[providers]]
id="{name}"
kind="anthropic"
base_url="http://127.0.0.1:1"
api_key_env="TEST_API_KEY"
"#
        )
    };
    let mut catalog = [
        provider("local"),
        provider("ambiguous"),
        provider("ambiguous"),
    ]
    .concat();
    for (name, id) in [
        ("local", "ordinary"),
        ("local", "ordinary#high"),
        ("local", r"PRIVATE\u001bunsafe"),
        ("local", "PRIVATE_DUPLICATE"),
        ("local", "PRIVATE_DUPLICATE"),
        ("ambiguous", "PRIVATE_PROVIDER"),
        ("missing", "PRIVATE_MISSING"),
    ] {
        catalog.push_str(&format!(
            r#"
[[models]]
provider="{name}"
id="{id}"
context_window=4096
max_output=512
"#
        ));
    }
    // A retired literal still shadows an active qualified name during
    // explicit resolution, even when its provider is filtered from the list.
    catalog.push_str(&provider("older"));
    catalog.push_str(
        r#"
[[models]]
provider="older"
id="local/ordinary"
context_window=4096
max_output=512
retired_replacement="ordinary"
"#,
    );
    std::fs::write(&env.models_path, &catalog).unwrap();
    for (args, skipped) in [
        (vec!["models", "--ids"], 5),
        (vec!["models", "--ids", "--provider", "local"], 3),
    ] {
        let out = env.run(&args, &[]).await;
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stdout_of(&out), "ordinary\nordinary#high\n");
        let err = stderr_of(&out);
        assert_eq!(err.lines().count(), 1);
        assert!(err.contains(&format!("Skipped {skipped} model entries")));
        assert!(!err.contains("PRIVATE") && !err.contains('\x1b'));
    }
    let json = env
        .run_json(&["models", "--json", "--provider", "local"], &[])
        .await;
    assert_eq!(json["models"].as_array().unwrap().len(), 5);
}

mod committed_review {
    use super::*;

    fn feature() -> CliEnv {
        let env = CliEnv::new();
        let root = &env.workspace;
        git(root, &["init", "-q", "-b", "main"]);
        env.write_workspace_file("text.txt", "old line\n");
        env.write_workspace_file("spacing.txt", "a b\n");
        env.write_workspace_file("gone.txt", "deleted from feature\n");
        env.write_workspace_file("old/name.txt", "rename marker\n");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "base"]);
        git(root, &["checkout", "-qb", "feature"]);
        git(root, &["mv", "old/name.txt", "moved.txt"]);
        git(root, &["rm", "-q", "gone.txt"]);
        env.write_workspace_file("text.txt", "new line\n");
        env.write_workspace_file("spacing.txt", "a    b\n");
        env.write_workspace_file(".env.local", "never publish\n");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "comparison"]);
        env.write_workspace_file("text.txt", "index marker\n");
        git(root, &["add", "text.txt"]);
        env.write_workspace_file("text.txt", "dirty marker\n");
        env.write_workspace_file("loose.txt", "untracked marker\n");
        env
    }

    fn assert_unavailable(output: &Output) {
        assert_clean_failure(
            output,
            "committed review",
            "cannot compare committed changes",
        );
        assert_eq!(
            stderr_of(output).trim(),
            format!("error: {}", opencode_tui::cli::committed::UNAVAILABLE)
        );
    }

    #[tokio::test]
    async fn review_committed_compares_the_named_or_default_branch_without_local_edits_or_history()
    {
        let env = feature();
        let root = &env.workspace;
        let before = git(root, &["status", "--porcelain"]);
        let index = std::fs::read(root.join(".git/index")).unwrap();
        let report = env
            .run_json(&["review", "--source", "committed", "--json"], &[])
            .await;
        assert_eq!(report["source"], "committed");
        assert_eq!(report["session_id"], json!(Uuid::nil()));
        assert_eq!(report["is_git"], true);
        assert_eq!(report["current_branch"], "feature");
        assert_eq!(report["base"], "main");
        assert_eq!(report["label"], "Commits vs main");
        assert!(report["baseline"].is_null());
        assert_eq!(report["ignore_whitespace"], false);
        assert_eq!(report["totals"]["files"], 4);
        assert_eq!(find_file(&report, "moved.txt")["old_path"], "old/name.txt");
        assert_eq!(find_file(&report, "gone.txt")["status"], "deleted");
        assert!(find_file(&report, "text.txt")["diff"]
            .as_str()
            .unwrap()
            .contains("+new line"));
        for omitted in [
            "index marker",
            "dirty marker",
            "loose.txt",
            "never publish",
            ".env.local",
        ] {
            assert!(!report.to_string().contains(omitted), "{omitted}");
        }
        let flags = [
            "review",
            "--source",
            "committed",
            "--base",
            "refs/heads/main",
            "--ignore-whitespace",
        ];
        let human = env.run(&flags, &[]).await;
        assert_success(&human, "committed human text");
        for text in [
            "Review source: committed",
            "Commits vs refs/heads/main",
            "ignoring whitespace",
            "gone.txt",
        ] {
            assert!(stdout_of(&human).contains(text));
        }
        assert!(!stdout_of(&human).contains("spacing.txt"));
        let filtered = env.run_json(&[&flags[..], &["--json"]].concat(), &[]).await;
        assert_eq!(filtered["base"], "refs/heads/main");
        assert_eq!(filtered["ignore_whitespace"], true);
        assert_eq!(filtered["totals"]["files"], 3);
        let same = env
            .run_json(
                &[
                    "review",
                    "--source",
                    "committed",
                    "--base",
                    "feature",
                    "--json",
                ],
                &[],
            )
            .await;
        assert_eq!(same["files"], json!([]));
        let invalid = env
            .run(
                &["review", "--source", "committed", "--base", "HEAD~private"],
                &[],
            )
            .await;
        assert_unavailable(&invalid);
        assert!(!env.db_path().exists());
        assert_eq!(std::fs::read_dir(&env.data_home).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&env.state_home).unwrap().count(), 0);
        assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(env.read_workspace_file("text.txt"), "dirty marker\n");
        assert_eq!(git(root, &["status", "--porcelain"]), before);
        for source in ["branch", "uncommitted"] {
            let report = env
                .run_json(
                    &[
                        "review",
                        "--source",
                        source,
                        "--ignore-whitespace",
                        "--json",
                    ],
                    &[],
                )
                .await;
            assert_eq!(report["ignore_whitespace"], true);
            assert!(find_file(&report, "text.txt")["diff"]
                .as_str()
                .unwrap()
                .contains("dirty marker"));
        }
        assert_clean_failure(
            &env.run(&["review", "--ignore-whitespace"], &[]).await,
            "snapshot whitespace",
            "only to Git",
        );
    }

    #[tokio::test]
    async fn review_path_matches_both_rename_endpoints_without_revealing_a_denied_name() {
        let env = feature();
        let root = &env.workspace;
        let status = git(root, &["status", "--porcelain"]);
        fn select<'a>(source: &'a str, path: &'a str) -> [&'a str; 8] {
            [
                "review", "--source", source, "--base", "main", "--path", path, "--json",
            ]
        }
        for source in ["committed", "branch"] {
            for path in ["old/name.txt", "./old/", "moved.txt"] {
                let names = select(source, path);
                let review = env.run_json(&names, &[]).await;
                assert_eq!(review["totals"]["files"], 1);
                assert_eq!(review["totals"]["truncated"], false);
                assert_eq!(find_file(&review, "moved.txt")["old_path"], "old/name.txt");
            }
        }
        assert_eq!(git(root, &["status", "--porcelain"]), status);
        for (deny, query) in [("old", "moved.txt"), ("moved.txt", "old")] {
            env.write_workspace_file(
                "opencode.toml",
                &format!("[permissions]\nread = {{ '{deny}' = 'deny' }}\n"),
            );
            for source in ["committed", "branch"] {
                let names = select(source, query);
                let review = env.run_json(&names, &[]).await;
                assert_eq!(review["files"], json!([]));
                assert!(!review.to_string().contains("old/name.txt"));
                assert!(!review.to_string().contains("moved.txt"));
            }
        }
    }

    #[tokio::test]
    async fn review_committed_obeys_denied_rename_endpoints_refs_and_commands() {
        let env = feature();
        git(&env.workspace, &["branch", "private-base", "main"]);
        let args = ["review", "--source", "committed", "--json"];
        for (action, pattern) in [
            ("read", "old".to_owned()),
            ("glob", "moved.txt".to_owned()),
            ("read", normalize_path(&env.workspace.join("old/name.txt"))),
            ("glob", normalize_path(&env.workspace.join("moved.txt"))),
        ] {
            env.write_workspace_file("opencode.toml", &format!(
                "[permissions]\n{action} = {{ '{pattern}' = 'deny', '.git/refs/heads/private-base' = 'deny' }}\n"
            ));
            let report = env.run_json(&args, &[]).await;
            assert_eq!(report["totals"]["files"], 3);
            for hidden in ["old/name.txt", "moved.txt", "rename marker", "private-base"] {
                assert!(!report.to_string().contains(hidden), "{hidden}");
            }
            assert_eq!(find_file(&report, "gone.txt")["status"], "deleted");
        }
        let head = git(&env.workspace, &["rev-parse", "HEAD"]);
        let base = git(&env.workspace, &["rev-parse", "main"]);
        let command = format!("git merge-base {} {}", base.trim(), head.trim());
        for (action, pattern) in [
            ("glob", ".git/HEAD"),
            ("read", ".git/refs/heads/main"),
            ("read", "refs/heads/feature"),
            ("shell", "git diff"),
            ("shell", &command),
        ] {
            env.write_workspace_file(
                "opencode.toml",
                &format!("[permissions]\n{action} = {{ '{pattern}' = 'deny' }}\n"),
            );
            assert_unavailable(&env.run(&args, &[]).await);
        }
        env.write_workspace_file("opencode.toml", "private config [");
        assert_unavailable(&env.run(&args, &[]).await);
        assert!(!env.db_path().exists());
    }

    #[tokio::test]
    async fn review_committed_never_inherits_an_unreviewed_parent_repository() {
        let env = feature();
        let folder = env.workspace.join("private-subproject-marker");
        std::fs::create_dir(&folder).unwrap();
        let output = env
            .command(&["review", "--source", "committed", "--json"])
            .current_dir(&folder)
            .output()
            .await
            .unwrap();
        assert_unavailable(&output);
        let error = stderr_of(&output);
        assert!(error.contains("Open the repository root"));
        for hidden in [
            "private-subproject-marker",
            "feature",
            "main",
            env.workspace.to_str().unwrap(),
        ] {
            assert!(!error.contains(hidden));
        }
        assert!(!env.db_path().exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn review_committed_refuses_redirected_git_metadata_without_opening_a_live_change() {
        use std::os::unix::fs::symlink;

        let env = feature();
        let root = &env.workspace;
        let args = ["review", "--source", "committed", "--json"];
        let outside = env.root.path().join("outside.txt");
        std::fs::write(&outside, "working tree substitute").unwrap();
        // Recreating a deleted path as a link must not let it supply the
        // contents or the identity of the historical file.
        symlink(&outside, root.join("gone.txt")).unwrap();
        let report = env.run_json(&args, &[]).await;
        assert!(find_file(&report, "gone.txt")["diff"]
            .as_str()
            .unwrap()
            .contains("-deleted from feature"));
        assert!(!report.to_string().contains("working tree substitute"));

        for name in [".git/refs", ".git/config", ".git"] {
            let logical = root.join(name);
            let physical = env.root.path().join("redirected");
            std::fs::rename(&logical, &physical).unwrap();
            symlink(&physical, &logical).unwrap();
            assert_unavailable(&env.run(&args, &[]).await);
            std::fs::remove_file(&logical).unwrap();
            std::fs::rename(&physical, &logical).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(outside).unwrap(),
            "working tree substitute"
        );
        assert!(!env.db_path().exists());
    }

    #[tokio::test]
    async fn review_committed_validates_the_local_active_primary_and_agent_before_git() {
        let env = feature();
        let args = |id: Uuid| {
            [
                "review".to_owned(),
                id.to_string(),
                "--source".into(),
                "committed".into(),
                "--json".into(),
            ]
        };
        let run = async |id| {
            let args = args(id);
            env.run(&args.each_ref().map(String::as_str), &[]).await
        };
        assert_unavailable(&run(Uuid::new_v4()).await);
        assert!(!env.db_path().exists());
        let session = env.seed_session("Visible", TEST_MODEL);
        let foreign = env.seed_session_in("Private", TEST_MODEL, "/private-project-marker");
        let db = env.open_repository();
        let child = db
            .create_session(
                &NewSession::new(&session.workspace_path, TEST_MODEL).with_parent_id(session.id),
            )
            .unwrap();
        let ok = run(session.id).await;
        assert_success(&ok, "matching session owner");
        assert_eq!(
            serde_json::from_slice::<Value>(&ok.stdout).unwrap()["session_id"],
            session.id.to_string()
        );
        for id in [child.id, foreign.id] {
            assert_unavailable(&run(id).await);
        }
        db.set_session_archived(session.id, true).unwrap();
        assert_unavailable(&run(session.id).await);
        db.set_session_archived(session.id, false).unwrap();
        db.set_session_agent(session.id, Some("locked")).unwrap();
        assert_unavailable(&run(session.id).await);
        env.write_workspace_file(".opencode/agents/locked.md", "---\ndescription: Restricted\nmode: primary\npermission:\n  read: deny\n---\nprivate prompt\n");
        assert_unavailable(&run(session.id).await);
        env.write_workspace_file(
            ".opencode/agents/locked.md",
            "---\ndescription: Restricted\nmode: primary\n---\nprivate prompt\n",
        );
        assert_success(&run(session.id).await, "valid unrestricted primary");
    }

    fn branch_unavailable(output: &Output) {
        assert_clean_failure(output, "unavailable branch", "Cannot compare this branch.");
        assert_eq!(
            stderr_of(output).trim(),
            format!(
                "error: {}",
                opencode_tui::cli::committed::BRANCH_UNAVAILABLE
            )
        );
        assert!(output.stdout.is_empty());
    }

    #[tokio::test]
    async fn review_branch_does_not_substitute_a_denied_or_ambiguous_default() {
        let env = feature();
        let root = &env.workspace;
        git(root, &["remote", "add", "origin", "."]);
        git(
            root,
            &["update-ref", "refs/remotes/origin/main", "refs/heads/main"],
        );
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        let args = ["review", "--source", "branch", "--json"];
        let original_index = std::fs::read(root.join(".git/index")).unwrap();
        let auto = env.run_json(&args, &[]).await;
        assert_eq!(auto["base"], "origin/main");
        assert_eq!(auto["bases"][0], "origin/main");
        assert_eq!(auto["current_branch"], "feature");
        assert!(find_file(&auto, "text.txt")["diff"]
            .as_str()
            .unwrap()
            .contains("dirty marker"));
        assert_eq!(find_file(&auto, "gone.txt")["status"], "deleted");
        assert_eq!(find_file(&auto, "loose.txt")["status"], "added");
        assert!(!auto.to_string().contains("never publish"));
        assert!(!auto.to_string().contains("index marker"));

        let oid = git(root, &["rev-parse", "refs/heads/main"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        let merge = format!("git merge-base {} {}", oid.trim(), head.trim());
        for (action,pattern) in [
            ("read",".git/refs/remotes/origin/main"),
            ("glob","refs/heads/feature"),
            ("read",".git/index"),
            ("shell","git symbolic-ref --quiet refs/remotes/origin/HEAD"),
            ("shell","git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- ."),
            ("shell",merge.as_str()),
        ] {
            env.set_global_config(&format!("[permissions]\n{action} = {{ '{pattern}' = 'deny' }}\n"));
            branch_unavailable(&env.run(&args,&[]).await);
        }
        env.set_global_config(DEFAULT_GLOBAL_CONFIG);
        git(root, &["branch", "origin/main", "HEAD"]);
        let explicit = |name| [&args[..], &["--base", name]].concat();
        for base in ["origin/main", "private-missing-name", "HEAD~1", " main "] {
            branch_unavailable(&env.run(&explicit(base), &[]).await);
        }
        branch_unavailable(&env.run(&args, &[]).await);
        let remote = env
            .run_json(&explicit("refs/remotes/origin/main"), &[])
            .await;
        assert_eq!(remote["files"], auto["files"]);
        let local = env.run_json(&explicit("refs/heads/origin/main"), &[]).await;
        assert_ne!(remote["files"], local["files"]);
        assert_eq!(local["base"], "refs/heads/origin/main");
        assert!(!local.to_string().contains("gone.txt"));
        env.set_global_config("[permissions]\nread = { '.git/refs/heads/origin/main' = 'deny' }\n");
        branch_unavailable(&env.run(&explicit("origin/main"), &[]).await);
        assert_eq!(
            std::fs::read(root.join(".git/index")).unwrap(),
            original_index
        );
        assert!(!env.db_path().exists());
        assert_eq!(std::fs::read_dir(&env.state_home).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&env.data_home).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn review_branch_checks_both_rename_ends_and_the_explicit_primary_agent() {
        let env = feature();
        for (action, name) in [("read", "old/name.txt"), ("glob", "moved.txt")] {
            env.set_global_config(&format!(
                "[permissions]\n{action} = {{ '{name}' = 'deny' }}\n"
            ));
            let report = env
                .run_json(&["review", "--source", "branch", "--json"], &[])
                .await;
            assert_eq!(find_file(&report, "gone.txt")["status"], "deleted");
            for marker in [
                "moved.txt",
                "old/name.txt",
                "rename marker",
                "never publish",
            ] {
                assert!(!report.to_string().contains(marker), "{marker}");
            }
        }
        env.set_global_config(DEFAULT_GLOBAL_CONFIG);
        let run = async |id: Uuid| {
            env.run(
                &["review", &id.to_string(), "--source", "branch", "--json"],
                &[],
            )
            .await
        };
        branch_unavailable(&run(Uuid::new_v4()).await);
        assert!(!env.db_path().exists());
        let session = env.seed_session("Feature", TEST_MODEL);
        let foreign = env.seed_session_in("Foreign", TEST_MODEL, "/foreign-private-marker");
        branch_unavailable(&run(foreign.id).await);
        assert_success(&run(session.id).await, "matching primary");
        let db = env.open_repository();
        db.set_session_archived(session.id, true).unwrap();
        branch_unavailable(&run(session.id).await);
        db.set_session_archived(session.id, false).unwrap();
        env.write_workspace_file(".opencode/agents/locked.md","---\ndescription: Restricted\nmode: primary\npermission:\n  shell: deny\n---\nprivate prompt\n");
        db.set_session_agent(session.id, Some("locked")).unwrap();
        branch_unavailable(&run(session.id).await);
    }

    #[tokio::test]
    async fn review_branch_preserves_the_nested_scope_and_respects_real_metadata_denials() {
        let env = CliEnv::new();
        let root = &env.workspace;
        git(root, &["init", "-q", "-b", "main"]);
        env.write_workspace_file("pkg/visible.txt", "before\n");
        env.write_workspace_file("pkg/secure/hidden.txt", "outside\n");
        env.write_workspace_file("sibling.txt", "private sibling\n");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "base"]);
        git(root, &["checkout", "-qb", "feature"]);
        env.write_workspace_file("pkg/visible.txt", "after\n");
        env.write_workspace_file("pkg/secure/hidden.txt", "private nested\n");
        env.write_workspace_file("sibling.txt", "private sibling changes\n");
        env.write_workspace_file("pkg/fresh.txt", "new scoped file\n");
        let run = async || {
            env.command(&["review", "--source", "branch", "--json"])
                .current_dir(root.join("pkg"))
                .output()
                .await
                .unwrap()
        };
        env.set_global_config("[permissions]\nread = { 'pkg/secure' = 'deny' }\n");
        let observed = run().await;
        assert_success(&observed, "scoped comparison");
        let report: Value = serde_json::from_slice(&observed.stdout).unwrap();
        assert_eq!(report["base"], "main");
        assert_eq!(report["totals"]["files"], 2);
        assert!(find_file(&report, "visible.txt")["diff"]
            .as_str()
            .unwrap()
            .contains("+after"));
        assert!(find_file(&report, "fresh.txt")["diff"]
            .as_str()
            .unwrap()
            .contains("new scoped file"));
        for marker in ["sibling", "pkg/", "private nested", "hidden.txt"] {
            assert!(!stdout_of(&observed).contains(marker), "{marker}");
        }
        let absolute = normalize_path(&root.join(".git/refs/heads/main"));
        for name in [".git/HEAD", "../.git/HEAD", &absolute] {
            env.set_global_config(&format!("[permissions]\nread = {{ '{name}' = 'deny' }}\n"));
            branch_unavailable(&run().await);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn review_branch_omits_linked_files_and_rejects_redirected_metadata() {
        use std::os::unix::fs::symlink;
        let env = feature();
        let root = &env.workspace;
        let outside = env.root.path().join("private-target");
        std::fs::write(&outside, "never show target\n").unwrap();
        std::fs::hard_link(&outside, root.join("hard.txt")).unwrap();
        symlink(&outside, root.join("linked.txt")).unwrap();
        let args = ["review", "--source", "branch", "--json"];
        let report = env.run_json(&args, &[]).await;
        assert_eq!(find_file(&report, "loose.txt")["status"], "added");
        for hidden in [
            "hard.txt",
            "linked.txt",
            "private-target",
            "never show target",
        ] {
            assert!(!report.to_string().contains(hidden), "{hidden}");
        }
        let marker = root.join(".git/index");
        let kept = env.root.path().join("elsewhere");
        std::fs::rename(&marker, &kept).unwrap();
        symlink(&kept, &marker).unwrap();
        branch_unavailable(&env.run(&args, &[]).await);
        assert_eq!(
            std::fs::read_to_string(outside).unwrap(),
            "never show target\n"
        );
    }
}

#[tokio::test]
async fn import_distinguishes_lost_receipts_from_skips_and_read_errors_without_duplication() {
    for extra in [&[][..], &["--json"]] {
        let env = CliEnv::new();
        let source = env.seed_session("Original", TEST_MODEL);
        env.seed_message(
            source.id,
            Role::User,
            vec![MessagePart::text("private body")],
            1_700_000_000_001,
        );
        let mut payload = env.run_json(&["export", &source.id.to_string()], &[]).await;
        payload["session"]["title"] = json!("private imported title");
        env.write_workspace_file("copy.json", &payload.to_string());
        let repo = env.open_repository();
        let before = repo.list_sessions().unwrap();
        let missing = output_without_reader(&env, &["session", "import", "missing.json"]).await;
        assert_clean_failure(&missing, "precommit read failure", "was not found");
        assert!(!stderr_of(&missing).contains("printing failed"));
        assert_eq!(repo.list_sessions().unwrap(), before);

        let args = [
            &["session", "import", "copy.json", "--skip-existing"][..],
            extra,
        ]
        .concat();
        let result = output_without_reader(&env, &args).await;
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(stderr_of(&result).trim(),
            "error: The chat was imported but printing failed. Check session list --full before retrying.");
        let after = repo.list_sessions().unwrap();
        assert_eq!(after.len(), 2);
        let saved = after.iter().find(|row| row.id != source.id).unwrap();
        assert_eq!(saved.title, "private imported title");
        let messages = repo.load_messages(saved.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].parts, [MessagePart::text("private body")]);

        let duplicate =
            output_without_reader(&env, &["import", "copy.json", "--skip-existing", "--json"])
                .await;
        assert_eq!(duplicate.status.code(), Some(1));
        assert!(duplicate.stdout.is_empty());
        assert_eq!(
            stderr_of(&duplicate).trim(),
            "error: An identical chat already exists. Import was skipped but printing failed."
        );
        let human = output_without_reader(&env, &["import", "copy.json", "--skip-existing"]).await;
        assert_success(&human, "human skip goes to stderr");
        assert_eq!(
            stderr_of(&human).trim(),
            "Session already exists. Skipped an identical conversation in this workspace."
        );
        assert_eq!(repo.list_sessions().unwrap(), after);
        assert_eq!(repo.load_messages(saved.id).unwrap(), messages);

        // Omitting --skip-existing still deliberately imports another copy.
        let receipt = env.run_json(&["import", "copy.json", "--json"], &[]).await;
        assert_ne!(receipt["session_id"], json!(saved.id));
        assert_ne!(receipt["session_id"], json!(source.id));
        assert_eq!(repo.list_sessions().unwrap().len(), 3);
    }
}

#[tokio::test]
async fn lost_archive_restore_and_delete_receipts_identify_the_committed_action_privately() {
    for extra in [&[][..], &["--json"]] {
        let env = CliEnv::new();
        let parent = env.seed_session("private chat", TEST_MODEL);
        let other = env.seed_session("untouched", TEST_MODEL);
        let repo = env.open_repository();
        let child = repo
            .create_session(
                &NewSession::new(&parent.workspace_path, TEST_MODEL)
                    .with_parent_id(parent.id)
                    .with_title("private worker"),
            )
            .unwrap();
        let id = parent.id.to_string();
        for (action, archived, hint) in [
            ("archive", true, "The chat was archived but printing failed. Check session list --archived --full before retrying."),
            ("unarchive", false, "The chat was unarchived but printing failed. Check session list --full before retrying."),
        ] {
            let args = [&["session", action, &id][..], extra].concat();
            let result = output_without_reader(&env, &args).await;
            assert_eq!(result.status.code(), Some(1));
            assert!(result.stdout.is_empty());
            assert_eq!(stderr_of(&result).trim(), format!("error: {hint}"));
            assert_eq!(repo.session_archives().unwrap().get(&parent.id), Some(&archived));
            assert_eq!(repo.list_sessions().unwrap().len(), 3);
        }
        let args = [&["session", "delete", &id, "--yes"][..], extra].concat();
        let result = output_without_reader(&env, &args).await;
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(stderr_of(&result).trim(),
            "error: The conversation was deleted but printing failed. Check session list --full before retrying.");
        assert!(repo.get_session(child.id).unwrap().is_none());
        assert_eq!(repo.list_sessions().unwrap(), [other]);
        let retry = output_without_reader(&env, &args).await;
        assert_clean_failure(&retry, "already deleted", "Cannot delete session");
        assert!(!stderr_of(&retry).contains("printing failed"));
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn review_path_limits_literal_worktree_and_snapshot_candidates_before_the_cap() {
    let env = CliEnv::new();
    git(&env.workspace, &["init", "-q", "-b", "main"]);
    env.write_workspace_file("base.txt", "first\n");
    git(&env.workspace, &["add", "base.txt"]);
    git(&env.workspace, &["commit", "-qm", "baseline"]);
    let session = env.seed_session("Review path", TEST_MODEL);
    let mut files: Vec<_> = (0..=opencode_storage::review::MAX_REVIEW_FILES)
        .map(|n| format!("a-{n:04}"))
        .collect();
    let late = "z folder/note[1].txt";
    files.extend([
        late.to_owned(),
        "z folder/note1.txt".into(),
        "z folder-extra/note[1].txt".into(),
    ]);
    env.seed_snapshot(
        session.id,
        &files.iter().map(String::as_str).collect::<Vec<_>>(),
    )
    .await;
    for path in &files {
        env.write_workspace_file(path, "new text\n");
    }
    let before = git(&env.workspace, &["status", "--porcelain"]);
    let id = session.id.to_string();
    for source in ["session", "uncommitted"] {
        let one = env
            .run_json(
                &["review", &id, "--source", source, "--path", late, "--json"],
                &[],
            )
            .await;
        assert_eq!(one["totals"]["files"], 1);
        assert_eq!(one["totals"]["truncated"], false);
        assert!(find_file(&one, late)["diff"]
            .as_str()
            .unwrap()
            .contains("+new text"));
        let sub = env
            .run_json(
                &[
                    "review",
                    &id,
                    "--source",
                    source,
                    "--path",
                    "./z folder/",
                    "--json",
                ],
                &[],
            )
            .await;
        assert_eq!(sub["totals"]["files"], 2);
        assert_eq!(sub["totals"]["truncated"], false);
        assert!(!sub.to_string().contains("z folder-extra"));
        let missing = env
            .run(
                &["review", &id, "--source", source, "--path", "unknown"],
                &[],
            )
            .await;
        assert!(missing.status.success());
        assert!(stdout_of(&missing).contains("No visible changes match this path."));
    }
    assert_eq!(git(&env.workspace, &["status", "--porcelain"]), before);
    let narrow = env
        .run(
            &["review", &id, "--source", "session", "--path", "z folder"],
            &[],
        )
        .await;
    assert!(narrow.status.success());
    assert!(stdout_of(&narrow).contains("Limited to the requested file or folder."));
    assert!(!stdout_of(&narrow).contains("z folder-extra"));
}

#[tokio::test]
async fn review_path_rejects_rooted_or_broadening_inputs_before_opening_a_project() {
    let env = CliEnv::new();
    for path in [
        ".",
        "./",
        "/",
        "../PRIVATE_PATH",
        "foo/../bar",
        "a//b",
        "a/./b",
        "dir/.git/config",
        "C:/outside",
        "\\\\server\\share",
        "a\nb",
    ] {
        let out = env.run(&["review", "--path", path, "--json"], &[]).await;
        assert!(!out.status.success(), "{path:?}");
        assert!(out.stdout.is_empty());
        let message = stderr_of(&out);
        assert!(
            message.contains("workspace-relative file or folder"),
            "{path:?}: {message}"
        );
        assert!(!message.contains("PRIVATE_PATH"));
    }
}

#[path = "cli_breadth/doctor_languages.rs"]
mod doctor_languages;
