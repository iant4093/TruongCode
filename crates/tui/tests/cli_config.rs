//! Real CLI invocations isolated from user settings, state and credentials.
use opencode_integrations::config::{load_config, ConfigPaths};
use serde_json::{json, Value};
use std::{fs, process::Command};
use tempfile::TempDir;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

const FILE: &str = "private-source.jsonc";
const SOURCE: &str = r#"{
    // Explicitly ignored sections can never become configuration.
    "plugin":["private-plugin"],
    "mcp":{"private-server":{"type":"local","command":["private-tool"]}},
    "permission":{"bash":"allow"},
    "provider":{"private-provider":{"options":{"apiKey":"private-token"}}},
    "model":"opencode/big-pickle",
    "agent":{"plan":{"model":"openai/gpt-6.3-astra"}},
    "compaction":{"auto":false,"keep":{"tokens":3600},"buffer":"20%",},
}"#;

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::create_dir_all(&paths.workspace_root).unwrap();
        fs::write(paths.workspace_root.join(FILE), SOURCE).unwrap();
        fs::create_dir_all(root.path().join("cfg")).unwrap();
        Self { root, paths }
    }

    fn run(&self, success: bool, args: &[&str]) -> String {
        let root = self.root.path();
        let out = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(["config", "import", FILE])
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
            .env("OPENCODE_API_KEY", "private-local-credential")
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENCODE_RS_MODELS")
            .output()
            .unwrap();
        for bytes in [&out.stdout, &out.stderr] {
            let s = String::from_utf8_lossy(bytes);
            assert!(!s.contains("private-") && !s.contains(&root.to_string_lossy().to_string()));
        }
        assert_eq!(out.status.success(), success, "{out:?}");
        if success {
            assert!(out.stderr.is_empty(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        } else {
            assert!(out.stdout.is_empty(), "{out:?}");
            String::from_utf8(out.stderr).unwrap()
        }
    }
}

#[test]
fn preview_is_read_only_and_explicit_pairs_cannot_import_executable_or_private_settings() {
    let lab = Lab::new();
    let text = lab.run(true, &[]);
    assert!(text.contains("Nothing saved.") && text.contains("default_model=opencode/big-pickle"));
    let preview: Value = serde_json::from_str(&lab.run(true, &["--json"])).unwrap();
    assert_eq!(preview["applied"], json!([]));
    assert_eq!(preview["skipped"], 4);
    assert_eq!(
        preview["choices"][0],
        json!({"key":"default_model","value":"opencode/big-pickle","current":null,"ready":true})
    );
    assert_eq!(preview["choices"][1]["key"], "plan_model");
    assert_eq!(preview["choices"][1]["ready"], false);
    assert!(!lab.paths.global_config_dir.exists());
    assert!(!lab.paths.data_dir.exists());
    let saved: Value = serde_json::from_str(&lab.run(
        true,
        &[
            "--json",
            "--apply",
            "default_model=opencode/big-pickle",
            "--apply",
            "buffer=20%",
        ],
    ))
    .unwrap();
    assert_eq!(saved["applied"], json!(["default_model", "buffer"]));
    let doc = fs::read_to_string(&lab.paths.global_config)
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert_eq!(doc.len(), 2);
    assert_eq!(doc["default_model"].as_str(), Some("big-pickle"));
    assert_eq!(doc["compaction"].as_table().unwrap().len(), 1);
    assert_eq!(doc["compaction"]["buffer"].as_str(), Some("20%"));
    let config = load_config(&lab.paths).unwrap();
    assert!(config.mcp_servers.is_empty());
    assert!(!lab.paths.project_config.exists() && !lab.paths.auth_file.exists());
    let next: Value = serde_json::from_str(&lab.run(true, &["--json"])).unwrap();
    assert_eq!(next["unchanged"], 2);
}

#[test]
fn stale_mixed_duplicate_disabled_and_unknown_pairs_never_partially_write() {
    let lab = Lab::new();
    for pair in [
        "automatic=true",
        "plan_model=openai/gpt-6.3-astra",
        "buffer=20%",
        "shell=allow",
        "private-unrecognized",
    ] {
        let error = lab.run(
            false,
            &["--apply", "buffer=20%", "--apply", pair, "--replace"],
        );
        assert!(error.contains("KEY=VALUE"));
        assert!(!lab.paths.global_config.exists());
    }
    lab.run(true, &[]);
    fs::write(
        lab.paths.workspace_root.join(FILE),
        SOURCE.replace("3600", "3700"),
    )
    .unwrap();
    lab.run(false, &["--apply", "keep_tokens=3600"]);
    assert!(!lab.paths.global_config.exists());
    fs::write(lab.paths.workspace_root.join(FILE), "private-invalid-json").unwrap();
    assert!(lab.run(false, &["--json"]).contains("JSON"));
    assert!(!lab.paths.global_config_dir.exists());
}

#[test]
fn replacing_a_user_setting_keeps_comments_denials_and_project_overrides() {
    let lab = Lab::new();
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    let original = "# config\nauto_compaction = true # previous\n[permissions]\nshell = 'deny'\n";
    let project = "[compaction]\nkeep.tokens = 42\n";
    fs::write(&lab.paths.global_config, original).unwrap();
    fs::write(&lab.paths.project_config, project).unwrap();
    assert!(lab
        .run(false, &["--apply", "automatic=false"])
        .contains("--replace"));
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        original
    );
    let result = lab.run(
        true,
        &[
            "--apply",
            "automatic=false",
            "--apply",
            "keep_tokens=3600",
            "--replace",
        ],
    );
    assert!(result.contains("Saved automatic, keep_tokens"));
    let text = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert!(
        text.starts_with(&original.replace("true", "false")),
        "{text}"
    );
    let saved = text.parse::<toml::Table>().unwrap();
    assert_eq!(
        saved["compaction"]["keep"]["tokens"].as_integer(),
        Some(3600)
    );
    assert_eq!(
        fs::read_to_string(&lab.paths.project_config).unwrap(),
        project
    );
    assert_eq!(
        load_config(&lab.paths).unwrap().compaction_keep_tokens,
        Some(42)
    );
}

#[cfg(unix)]
#[test]
fn a_linked_destination_cannot_be_replaced_or_read() {
    let lab = Lab::new();
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    let other = lab.root.path().join("other");
    fs::write(&other, "# private-comment").unwrap();
    std::os::unix::fs::symlink(&other, &lab.paths.global_config).unwrap();
    lab.run(false, &["--apply", "automatic=false"]);
    assert!(lab.paths.global_config.is_symlink());
    assert_eq!(fs::read_to_string(other).unwrap(), "# private-comment");
}
