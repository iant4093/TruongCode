//! MCP registration and deadline reports use an isolated global config.
use std::{fs, process::Command};

use clap::Parser;
use opencode_integrations::{
    config::{load_config, ConfigPaths, McpTransport},
    mcp::McpTimeout,
};
use opencode_tui::cli::Cli;
use tempfile::TempDir;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::create_dir(&paths.workspace_root).unwrap();
        Self { root, paths }
    }

    fn run(&self, args: &[&str], success: bool) -> String {
        self.with_config_home(args, success, &self.root.path().join("cfg"))
    }

    fn with_config_home(
        &self,
        args: &[&str],
        success: bool,
        config_home: &std::path::Path,
    ) -> String {
        let root = self.root.path();
        let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .arg("mcp")
            .args(args)
            .env_clear()
            .envs(std::env::vars_os().filter(|(k, _)| k.eq_ignore_ascii_case("SystemRoot")))
            .env("XDG_CONFIG_HOME", config_home)
            .env("APPDATA", config_home)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("USERPROFILE", root)
            .env("HOME", root)
            .current_dir(&self.paths.workspace_root)
            .output()
            .unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        for private in ["SYNTHETIC_SECRET", "X-Custom-Auth", "TIMEOUT_TEST_ENV"] {
            assert!(!out.contains(private) && !err.contains(private));
        }
        assert_eq!(output.status.success(), success, "{out}\n{err}");
        if success {
            assert!(err.is_empty(), "{err}");
            out
        } else {
            assert!(out.is_empty());
            err
        }
    }
}

#[test]
fn timeout_flags_are_documented_bounded_and_do_not_capture_command_arguments() {
    let lab = Lab::new();
    let list_help = lab.run(&["list", "--help"], true);
    assert!(list_help.contains("effective timeouts") && list_help.contains("enabled servers"));
    let help = lab.run(&["add", "--help"], true);
    assert!(
        help.contains(&format!("1 to {}", McpTimeout::MAX_MS))
            && help.contains("Omitted phases inherit")
    );
    for name in [
        "--startup-timeout-ms",
        "--catalog-timeout-ms",
        "--execution-timeout-ms",
    ] {
        assert!(help.contains(&format!("{name} <MS>")), "{help}");
        for raw in [
            "",
            "0",
            "-1",
            "+1",
            "1.5",
            "4h",
            "1_000",
            "１",
            "43200001",
            "18446744073709551616",
        ] {
            let value = format!("{name}={raw}");
            assert!(
                Cli::try_parse_from([
                    "opencode-rs",
                    "mcp",
                    "add",
                    "safe",
                    "--global",
                    &value,
                    "--",
                    "test"
                ])
                .is_err(),
                "{value}"
            );
        }
        assert!(Cli::try_parse_from([
            "opencode-rs",
            "mcp",
            "add",
            "safe",
            "--global",
            name,
            "1",
            name,
            "2",
            "--",
            "test"
        ])
        .is_err());
        let err = lab.run(
            &[
                "add",
                "safe",
                "--global",
                "--env",
                "TIMEOUT_TEST_ENV=SYNTHETIC_SECRET",
                name,
                "0",
                "--",
                "test",
            ],
            false,
        );
        assert!(err.contains(name) && err.contains("milliseconds"));
        let misplaced = lab.run(
            &[
                "add",
                "safe",
                "--global",
                name,
                "X-Custom-Auth=SYNTHETIC_SECRET",
                "--",
                "test",
            ],
            false,
        );
        assert!(misplaced.contains(name) && misplaced.contains("milliseconds"));
        assert!(!lab.paths.global_config.exists());
    }
    lab.run(
        &[
            "add",
            "local",
            "--global",
            "--disabled",
            "--",
            "safe-bin",
            "--startup-timeout-ms",
            "0",
        ],
        true,
    );
    let config = load_config(&lab.paths).unwrap();
    let local = config.mcp_server("local").unwrap();
    assert!(local.timeout.is_empty());
    assert_eq!(local.args, ["--startup-timeout-ms", "0"]);
}

#[test]
fn trusted_partial_overrides_round_trip_without_pinning_defaults_or_touching_project_rules() {
    let lab = Lab::new();
    let global = "# Preserve me\n[mcp.timeout]\nstartup=25000\ncatalog=26000\nexecution=27000\n";
    fs::write(&lab.paths.global_config, global).unwrap();
    let project = "[mcp.timeout]\nstartup=1\n[mcp.servers.local]\ncommand='ignored'\ntimeout=2\n";
    fs::write(&lab.paths.project_config, project).unwrap();
    lab.run(
        &[
            "add",
            "local",
            "--global",
            "--disabled",
            "--startup-timeout-ms",
            "1",
            "--execution-timeout-ms",
            "43200000",
            "--env",
            "TIMEOUT_TEST_ENV=SYNTHETIC_SECRET",
            "--",
            "safe-bin",
        ],
        true,
    );
    lab.run(
        &[
            "add",
            "remote",
            "--global",
            "--disabled",
            "--catalog-timeout-ms",
            "60000",
            "--url",
            "https://example.invalid/mcp",
            "--header",
            "X-Custom-Auth=SYNTHETIC_SECRET",
        ],
        true,
    );
    lab.run(
        &[
            "add",
            "inherited",
            "--global",
            "--disabled",
            "--",
            "safe-bin",
        ],
        true,
    );
    let raw = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert!(raw.starts_with(global));
    assert_eq!(
        fs::read_to_string(&lab.paths.project_config).unwrap(),
        project
    );
    let saved = toml::from_str::<toml::Table>(&raw).unwrap();
    let servers = saved["mcp"]["servers"].as_table().unwrap();
    let local = servers["local"]["timeout"].as_table().unwrap();
    assert_eq!(local.len(), 2);
    assert_eq!(local["startup"].as_integer(), Some(1));
    assert_eq!(
        local["execution"].as_integer(),
        Some(McpTimeout::MAX_MS as i64)
    );
    let remote = servers["remote"]["timeout"].as_table().unwrap();
    assert_eq!(remote.len(), 1);
    assert_eq!(remote["catalog"].as_integer(), Some(60000));
    assert!(servers["inherited"].get("timeout").is_none());
    let config = load_config(&lab.paths).unwrap();
    let remote = config.mcp_server("remote").unwrap();
    let local = config.mcp_server("local").unwrap();
    assert_eq!(remote.transport, McpTransport::StreamableHttp);
    assert_eq!(local.transport, McpTransport::Stdio);
    assert_eq!(local.timeout.catalog, McpTimeout::from_millis(26000));
    assert_eq!(remote.timeout.startup, McpTimeout::from_millis(25000));
    let changed = raw.replacen("catalog=26000", "catalog=29000", 1);
    fs::write(&lab.paths.global_config, &changed).unwrap();
    let updated = load_config(&lab.paths).unwrap();
    for (name, ms) in [("inherited", 29000), ("local", 29000), ("remote", 60000)] {
        assert_eq!(
            updated.mcp_server(name).unwrap().timeout.catalog,
            McpTimeout::from_millis(ms)
        );
    }
    lab.run(
        &[
            "add",
            "local",
            "--global",
            "--catalog-timeout-ms",
            "999",
            "--",
            "other",
        ],
        false,
    );
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        changed
    );
}

#[test]
fn legacy_global_number_supplies_only_unspecified_phases_and_invalid_files_are_left_alone() {
    let lab = Lab::new();
    fs::write(&lab.paths.global_config, "[mcp]\ntimeout=7250\n").unwrap();
    lab.run(
        &[
            "add",
            "remote",
            "--global",
            "--disabled",
            "--startup-timeout-ms",
            "950",
            "--url",
            "https://example.invalid/mcp",
        ],
        true,
    );
    let config = load_config(&lab.paths).unwrap();
    let remote = &config.mcp_server("remote").unwrap().timeout;
    assert_eq!(remote.startup.unwrap().as_millis(), 950);
    assert_eq!(remote.execution.unwrap().as_millis(), 7250);
    assert_eq!(remote.catalog.unwrap().as_millis(), 7250);
    let invalid = "[mcp.timeout]\nstartup=0\n";
    fs::write(&lab.paths.global_config, invalid).unwrap();
    lab.run(
        &[
            "add",
            "local",
            "--global",
            "--startup-timeout-ms",
            "150",
            "--",
            "test",
        ],
        false,
    );
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        invalid
    );
    assert!(!lab
        .paths
        .global_config_dir
        .join(".config.toml.mcp-add.tmp")
        .exists());
}

#[test]
fn global_listing_never_consults_project_config_or_displays_server_secrets() {
    let lab = Lab::new();
    fs::write(&lab.paths.global_config, "[mcp.timeout]\ncatalog=40001\n").unwrap();
    // An unrelated or unreadable project config cannot prevent trusted
    // registration or supply its own servers, limits, credentials or URLs.
    fs::create_dir(&lab.paths.project_config).unwrap();
    lab.run(
        &[
            "add",
            "local",
            "--global",
            "--disabled",
            "--env",
            "TIMEOUT_TEST_ENV=SYNTHETIC_SECRET",
            "--",
            "safe-bin",
        ],
        true,
    );
    lab.run(
        &[
            "add",
            "remote",
            "--global",
            "--disabled",
            "--startup-timeout-ms",
            "62000",
            "--catalog-timeout-ms",
            "81000",
            "--execution-timeout-ms",
            "83000",
            "--url",
            "https://example.invalid/mcp",
            "--header",
            "X-Custom-Auth=SYNTHETIC_SECRET",
        ],
        true,
    );
    let json = lab.run(&["list", "--json"], true);
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    let rows = document["servers"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["status"], "disabled");
        assert_eq!(row["enabled"], false);
        assert_eq!(row["connected"], false);
        assert!(row.get("error").is_none());
    }
    assert_eq!(rows[0]["name"], "local");
    assert_eq!(
        rows[0]["timeout_ms"],
        serde_json::json!({"startup":10000,"catalog":40001,"execution":30000})
    );
    assert_eq!(rows[1]["name"], "remote");
    assert_eq!(
        rows[1]["timeout_ms"],
        serde_json::json!({"startup":62000,"catalog":81000,"execution":83000})
    );
    let human = lab.run(&["list"], true);
    for text in [&json, &human] {
        assert!(!text.contains("safe-bin") && !text.contains("example.invalid"));
    }
    assert!(human.lines().any(|line| line
        .split_whitespace()
        .eq(["local", "10000", "40001", "30000"])));
    assert!(human.lines().any(|line| line
        .split_whitespace()
        .eq(["remote", "62000", "81000", "83000"])));
    assert!(lab.paths.project_config.is_dir());
}

#[test]
fn relative_global_paths_cannot_make_a_project_mcp_registration_trusted() {
    let lab = Lab::new();
    let home = std::path::Path::new("relative-home");
    let directory = lab.paths.workspace_root.join(home).join("opencode-rs");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("config.toml");
    let original = concat!(
        "[mcp.servers.untrusted]\n",
        "transport='stdio'\ncommand='safe-bin'\n",
        "enabled=false\ntimeout=29999\n",
    );
    fs::write(&path, original).unwrap();
    for args in [
        &["list", "--json"][..],
        &["add", "local", "--global", "--disabled", "--", "safe-bin"],
    ] {
        let error = lab.with_config_home(args, false, home);
        assert!(error.contains("global config directory must be absolute"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn failed_mcp_status_cannot_insert_extra_timeout_rows_or_rewrite_the_table() {
    let lab = Lab::new();
    // Missing command prevents startup. Its diagnostic repeats the name in
    // the message as well as in the row heading.
    fs::write(
        &lab.paths.global_config,
        r#"[mcp.servers."broken\nrow\u202E"]
transport = "stdio"
enabled = true
timeout = 13330
"#,
    )
    .unwrap();
    let text = lab.run(&["list"], true);
    assert!(!text.contains("broken\nrow"));
    assert!(!text.contains('\u{202e}'));
    assert!(text.lines().any(|line| line
        .split_whitespace()
        .eq(["broken", "row", "13330", "13330", "13330"])));
    let status = text
        .lines()
        .find(|line| line.starts_with("  broken row"))
        .unwrap();
    assert!(status.contains("command"));
    let json = lab.run(&["list", "--json"], true);
    let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
    let row = &raw["servers"][0];
    assert_eq!(row["name"], "broken\nrow\u{202e}");
    assert_eq!(row["status"], "failed");
    assert_eq!(row["timeout_ms"]["startup"], 13330);
}
