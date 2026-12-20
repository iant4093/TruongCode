//! Noninteractive launches must never consume stdin as a provider key.
use std::{fs, process::Command};

use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::SqliteRepository;
use opencode_tui::runtime::{canonicalize_workspace, database_path};

#[test]
fn onboarding_is_never_opened_for_redirected_terminals_or_headless_json_turns() {
    let lab = tempfile::tempdir().unwrap();
    let root = lab.path();
    let workspace = root.join("project");
    fs::create_dir(&workspace).unwrap();
    let paths = ConfigPaths::from_roots(
        root.join("cfg"),
        root.join("data"),
        canonicalize_workspace(&workspace).unwrap(),
    );
    fs::write(&paths.project_config, "default_model='fixture-model'\n").unwrap();
    let catalog = root.join("models.toml");
    fs::write(
        &catalog,
        r#"
[[providers]]
id='fixture'
kind='anthropic'
base_url='http://127.0.0.1:1'
api_key_env='TRUONGCODE_ONBOARDING_TEST_KEY'
[[models]]
id='fixture-model'
provider='fixture'
context_window=8192
max_output=2000
input_cost_per_mtok=1.0
output_cost_per_mtok=2.0
"#,
    )
    .unwrap();
    let input = root.join("stdin");
    fs::write(&input, "synthetic-piped-input\n").unwrap();
    for args in [&[][..], &["tui"], &["mini"], &["run", "--json", "hello"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .current_dir(&workspace)
            .args(args)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("APPDATA", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("OPENCODE_RS_MODELS", &catalog)
            .env_remove("TRUONGCODE_ONBOARDING_TEST_KEY")
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if args.first() == Some(&"run") {
            assert!(stderr.contains("TRUONGCODE_ONBOARDING_TEST_KEY"));
        } else {
            assert!(stderr.contains("requires a terminal"));
        }
        assert!(output.stdout.is_empty());
        assert!(!stderr.contains("synthetic-piped-input") && !stderr.contains('\x1b'));
        assert!(!paths.auth_file.exists() && !paths.global_config.exists());
    }
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    assert!(db.list_sessions().unwrap().is_empty());
}
