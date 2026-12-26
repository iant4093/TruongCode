//! Offline diagnostics against private config and state roots.
use std::path::PathBuf;
use std::process::{Command, Output};

use opencode_integrations::config::ConfigPaths;
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use serde_json::{json, Value};
use tempfile::TempDir;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let project = root.path().join("private-workspace");
        std::fs::create_dir(&project).unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            canonicalize_workspace(&project).unwrap(),
        );
        std::fs::create_dir_all(&paths.global_config_dir).unwrap();
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        std::fs::write(&paths.auth_file, "private-unparseable-credential [").unwrap();
        Self { root, paths }
    }

    fn invoke(&self, args: &[&str]) -> Output {
        self.command(&[&["debug"][..], args].concat())
    }

    fn command(&self, args: &[&str]) -> Output {
        let root = self.root.path();
        Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(args)
            .current_dir(&self.paths.workspace_root)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("APPDATA", root.join("cfg"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("ANTHROPIC_API_KEY", "private-api-value")
            .env_remove("OPENCODE_RS_MODELS")
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> String {
        let output = self.invoke(args);
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("private-"), "sensitive value leaked: {text}");
        text
    }
}

#[test]
fn paths_use_runtime_locations_even_with_invalid_config_and_no_database() {
    let lab = Lab::new();
    std::fs::write(&lab.paths.project_config, "private-corrupt [").unwrap();
    let db = database_path(&lab.paths);
    let all: Value = serde_json::from_str(&lab.run(&["paths", "--json"])).unwrap();
    assert_eq!(all.as_object().unwrap().len(), 10);
    for (name, path) in [
        ("db", db.clone()),
        ("data", lab.paths.data_dir.clone()),
        ("config", lab.paths.global_config_dir.clone()),
        ("home", lab.root.path().to_owned()),
        ("state", lab.root.path().join("state").join("opencode-rs")),
        ("cache", lab.root.path().join("cache").join("opencode-rs")),
        ("repos", lab.paths.data_dir.join("worktrees")),
        (
            "log",
            lab.root
                .path()
                .join("state")
                .join("opencode-rs")
                .join("debug.log"),
        ),
    ] {
        assert_eq!(all[name], json!(path));
        assert_eq!(PathBuf::from(lab.run(&["paths", name]).trim()), path);
    }
    for name in ["tmp", "bin"] {
        assert!(PathBuf::from(all[name].as_str().unwrap()).is_dir());
    }
    let selected: Value = serde_json::from_str(&lab.run(&["paths", "db", "--json"])).unwrap();
    assert_eq!(selected, json!({"db":db}));
    assert!(lab.run(&["paths"]).contains("debug.log"));
    assert!(!lab.invoke(&["paths", "unrecognized"]).status.success());
    assert!(!db.exists());
}

#[test]
fn config_shows_trust_and_effective_settings_without_private_fields() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.global_config,
        r#"
default_model = "private-model"
title_model = "private-title-model"
max_steps_per_turn = 20
auto_compaction = false
reasoning_effort = "high"
[experimental]
subagent_depth = 2
other = "private-experiment"
[agents.explore]
model = "private-agent-model"
[agents.compaction]
model = "private-summary-model"
[compaction]
buffer = "12.50%"
keep.tokens = 5000
native_models = ["private-native-route"]
[permissions]
shell = { "private-command *" = "deny" }
[websearch]
provider = "exa"
[formatter.custom]
extensions = [".txt"]
command = ["private-program", "$FILE"]
environment = { SECRET = "private-format-env" }
[mcp.servers.private-server]
transport = "stdio"
command = "private-program"
args = ["private-argument"]
env = { SECRET = "private-env" }
"#,
    )
    .unwrap();
    std::fs::write(
        &lab.paths.project_config,
        r#"
max_steps_per_turn = 7
auto_compaction = true
[permissions]
read = "allow"
edit = "ask"
[worktree]
startup = "private-script"
[websearch]
provider = "tavily"
[mcp.servers.private-project]
transport = "invalid"
"#,
    )
    .unwrap();
    std::fs::write(&lab.paths.global_instructions, "private-instructions").unwrap();
    std::fs::create_dir_all(&lab.paths.project_opencode_dir).unwrap();
    std::fs::write(&lab.paths.project_system_prompt, "private-prompt").unwrap();
    let report: Value = serde_json::from_str(&lab.run(&["config"])).unwrap();
    assert_eq!(
        report,
        serde_json::from_str::<Value>(&lab.run(&["config", "--json"])).unwrap()
    );
    assert_eq!(report["redacted"], true);
    assert_eq!(
        report["sources"],
        json!({
            "global_config":true, "project_config":true, "model_catalog":"bundled",
            "system_prompt":"project","instructions":["global"]
        })
    );
    assert_eq!(report["trust"]["mcp_servers"], "global_only");
    assert_eq!(report["trust"]["project_permissions"], "narrowing_only");
    assert_eq!(
        report["trust"]["subagent_depth"],
        "global_opt_in_project_veto"
    );
    let effective = &report["effective"];
    assert_eq!(effective["default_model_configured"], true);
    assert_eq!(effective["title_model_configured"], true);
    assert_eq!(report["trust"]["compaction_model"], "global_only");
    assert_eq!(effective["compaction_model_configured"], true);
    assert_eq!(effective["compaction_buffer"], "12.5%");
    assert_eq!(effective["compaction_keep_tokens"], 5000);
    assert_eq!(report["trust"]["native_compaction_models"], "global_only");
    assert_eq!(effective["native_compaction_models"], 1);
    assert!(!report.to_string().contains("private-native-route"));
    assert!(!report.to_string().contains("private-summary-model"));
    assert_eq!(effective["agent_model_overrides"]["explore"], true);
    assert_eq!(effective["subagent_depth"], 2);
    assert_eq!(
        report["trust"]["compatible_skills"],
        "global_opt_in_project_veto"
    );
    assert_eq!(effective["compatible_skills"], false);
    for setting in ["google_decisions", "openai_decisions"] {
        assert_eq!(report["trust"][setting], "global_opt_in_project_veto");
        assert_eq!(effective[setting], false);
    }
    assert_eq!(effective["max_steps_per_turn"], 7);
    assert_eq!(effective["auto_compaction"], false);
    assert_eq!(effective["background_compaction"], false);
    assert_eq!(
        report["trust"]["background_compaction"],
        "global_opt_in_project_veto"
    );
    assert_eq!(effective["compaction_policy"], "manual");
    assert_eq!(effective["reasoning_effort"], "high");
    assert_eq!(effective["websearch_provider"], "exa");
    assert_eq!(report["trust"]["formatter_commands"], "global_only");
    assert_eq!(effective["formatters"], 1);
    assert_eq!(effective["worktree_startup_configured"], true);
    assert_eq!(effective["mcp_servers"], 1);
    assert_eq!(effective["enabled_mcp_servers"], 1);
    assert_eq!(
        effective["permissions"]["project"],
        json!({"allow":0,"ask":1,"deny":0})
    );
    assert_eq!(effective["permissions"]["global"]["deny"], 1);
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn agents_project_the_effective_inventory_without_prompts_or_notices() {
    let lab = Lab::new();
    for (dir, mode) in [
        (&lab.paths.global_agents_dir, "subagent"),
        (&lab.paths.project_agents_dir, "primary"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("reviewer.md"),format!("---\ndescription: private-description\nmodel: private-model\nmode: {mode}\n---\nprivate-agent-prompt\n")).unwrap();
    }
    std::fs::write(
        lab.paths.project_agents_dir.join("private-invalid name.md"),
        "private-body",
    )
    .unwrap();
    let result: Value = serde_json::from_str(&lab.run(&["agents"])).unwrap();
    assert_eq!(
        result,
        serde_json::from_str::<Value>(&lab.run(&["agents", "--json"])).unwrap()
    );
    let agents = result["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 4);
    assert!(agents
        .iter()
        .any(|a| a["name"] == "build" && a["built_in"] == true));
    assert_eq!(
        agents.last().unwrap(),
        &json!({"name":"reviewer","scope":"project","mode":"primary","built_in":false,"model_configured":true})
    );
    assert!(result["notice_count"].as_u64().unwrap() >= 1);
    assert!(!database_path(&lab.paths).exists());
}

#[test]
fn parse_failures_identify_only_the_layer_without_echoing_private_input() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.project_config,
        "default_model = \"private-secret",
    )
    .unwrap();
    for subcommand in ["config", "agents"] {
        let output = lab.invoke(&[subcommand, "--json"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("project opencode.toml"), "{error}");
        assert!(!error.contains("private-") && !error.contains("default_model"));
    }
}

#[test]
fn debug_config_reports_language_server_count_without_programs_arguments_or_options() {
    let lab = Lab::new();
    std::fs::write(
        &lab.paths.global_config,
        r#"
        [lsp]
        tool=true
        [lsp.gopls]
        extensions=["go"]
        command=["private-command", "private-args"]
        env={FLAG="private-env"}
        initialization={custom="private-setting"}
    "#,
    )
    .unwrap();
    let text = lab.run(&["config", "--json"]);
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["trust"]["language_server_commands"], "global_only");
    assert_eq!(report["effective"]["language_servers"], 4);
    assert_eq!(report["effective"]["lsp_tool"], true);
    for marker in [
        "private-command",
        "private-args",
        "private-env",
        "private-setting",
    ] {
        assert!(!text.contains(marker));
    }
    std::fs::write(&lab.paths.project_config, "lsp=false").unwrap();
    let report: Value = serde_json::from_str(&lab.run(&["config", "--json"])).unwrap();
    assert_eq!(report["effective"]["language_servers"], 0);
    assert_eq!(report["effective"]["lsp_tool"], false);
}

#[cfg(windows)]
#[test]
fn debug_paths_uses_local_data_and_profile_fallback_without_shell_cache_discovery() {
    let lab = Lab::new();
    for local in [true, false] {
        let root = lab.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(["debug", "paths", "--json"])
            .current_dir(&lab.paths.workspace_root)
            .env_remove("XDG_CACHE_HOME")
            .env("APPDATA", root.join("cfg"))
            .env("USERPROFILE", root)
            .env("XDG_STATE_HOME", root.join("state"))
            .env_remove("OPENCODE_RS_MODELS");
        let expected = if local {
            command.env("LOCALAPPDATA", root.join("explicit-local"));
            root.join("explicit-local")
        } else {
            command.env_remove("LOCALAPPDATA");
            root.join("AppData").join("Local")
        }
        .join("opencode-rs");
        let output = command.output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let paths: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(paths["cache"], json!(expected));
        assert_eq!(paths["cache"], paths["data"]);
        assert!(!expected.exists());
    }
}

#[test]
fn log_level_controls_only_the_private_file_and_never_changes_json() {
    let lab = Lab::new();
    let log = lab.root.path().join("state/opencode-rs/debug.log");
    let quiet = lab.command(&["--log-level", "none", "debug", "paths", "--json"]);
    assert!(quiet.status.success() && quiet.stderr.is_empty());
    let _: Value = serde_json::from_slice(&quiet.stdout).unwrap();
    assert!(!log.exists());
    let detail = lab.invoke(&["paths", "--json", "--log-level=all"]);
    assert!(detail.status.success() && detail.stderr.is_empty());
    assert_eq!(detail.stdout, quiet.stdout);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("Local CLI diagnostics enabled"));
    assert!(!text.contains("private-api-value") && !text.contains("private-unparseable"));
    let warn = lab.command(&["--log-level=WARNING", "debug", "paths", "--json"]);
    assert!(warn.status.success() && warn.stderr.is_empty());
    assert_eq!(warn.stdout, quiet.stdout);
    assert_eq!(std::fs::read_to_string(log).unwrap(), text);
}

#[test]
fn log_level_does_not_open_a_writer_for_offline_session_preallocation() {
    let lab = Lab::new();
    let retired = lab.command(&[
        "--log-level=trace",
        "session",
        "new",
        "--model",
        "claude-sonnet-4-5",
        "--json",
    ]);
    assert!(!retired.status.success() && retired.stdout.is_empty());
    assert!(String::from_utf8_lossy(&retired.stderr).contains("available model"));
    assert!(!lab.root.path().join("state/opencode-rs/debug.log").exists());
    let out = lab.command(&[
        "--log-level=trace",
        "session",
        "new",
        "--model",
        "claude-sonnet-5-5",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["session_id"].is_string());
    assert!(!lab.root.path().join("state/opencode-rs/debug.log").exists());
}
