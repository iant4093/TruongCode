//! Inspecting local settings or inventories must work before a profile exists.
use super::*;
use std::fs;

const REPORTS: &[&[&str]] = &[
    &["debug", "paths", "db", "--json"],
    &["debug", "agents", "--json"],
    &["debug", "config", "--json"],
    &["debug", "config", "--permissions", "--json"],
    &["references", "--json"],
    &["models", "--json"],
    &["models", "--ids"],
    &["models", "--provider", "test"],
    &["agents", "list"],
    &["commands", "list"],
    &["auth", "list"],
    &["auth", "list", "--json"],
    &["auth", "list", "--connected"],
    &["auth", "list", "--connected", "--json"],
    &["auth", "list", "--connected", "--format", "json"],
    &["secrets", "list"],
    &["secrets", "list", "--json"],
];

fn unopened() -> CliEnv {
    let mut env = CliEnv::new();
    // Keep the synthetic catalog and workspace. All profile roots are absent.
    let profile = env.root.path().join("new");
    env.config_home = profile.join("config");
    env.data_home = profile.join("data");
    env.state_home = profile.join("state");
    env.home = profile.join("home");
    env
}

#[tokio::test]
async fn offline_reports_leave_profile_roots_absent_even_on_validation_errors() {
    let env = unopened();
    let profile = env.root.path().join("new");
    for &args in REPORTS {
        let output = env.run(args, &[("OPENCODE_RS_LOG", "trace")]).await;
        assert_success(&output, args[0]);
        assert!(output.stderr.is_empty() && !output.stdout.is_empty());
        if args.contains(&"--json") || args.ends_with(&["--format", "json"]) {
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            match args {
                ["debug", "paths", ..] => assert_eq!(value, json!({"db": env.db_path()})),
                ["debug", "config", ..] => assert_eq!(value["redacted"], true),
                ["debug", "agents", ..] => assert_eq!(value["notice_count"], 0),
                ["references", ..] => assert_eq!(value, json!({"references": [], "omitted": 0})),
                ["models", ..] => assert_eq!(value["models"][0]["id"], TEST_MODEL),
                ["auth", "list", "--connected", ..] => assert_eq!(value, json!([])),
                ["auth", "list", ..] => {
                    let providers = value["providers"].as_array().unwrap();
                    assert_eq!(providers.len(), 1);
                    assert_eq!(providers[0]["provider"], "test");
                    assert_eq!(providers[0]["usable"], false);
                    assert_eq!(providers[0]["stored"], false);
                    assert_eq!(providers[0]["source"], Value::Null);
                    assert!(value["auth_path"].as_str().unwrap().ends_with("auth.toml"));
                }
                ["secrets", "list", ..] => {
                    assert_eq!(value["global"], json!([]));
                    assert_eq!(value["project"], json!([]));
                    assert_eq!(value["workspace_path"], normalize_path(&env.workspace));
                    assert!(value["store_path"]
                        .as_str()
                        .unwrap()
                        .ends_with("secrets.json"));
                }
                _ => unreachable!(),
            }
        } else if args.contains(&"--ids") {
            assert_eq!(
                output.stdout,
                b"test/test-cheap\ntest/test-exported\ntest/test-model\n"
            );
        }
        assert!(!profile.exists(), "{args:?}");
    }
    let unknown = env.run(&["models", "--provider", "unknown"], &[]).await;
    assert_clean_failure(&unknown, "models", "Unknown catalog provider");
    let invalid = env.run(&["models", "--json", "--ids"], &[]).await;
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    env.write_workspace_file("opencode.toml", "PRIVATE_INVALID = [");
    let invalid = env.run(&["debug", "config", "--json"], &[]).await;
    assert_clean_failure(
        &invalid,
        "debug config",
        "Could not parse project opencode.toml",
    );
    assert!(!stderr_of(&invalid).contains("PRIVATE_INVALID"));
    assert!(!profile.exists());
}

#[tokio::test]
async fn offline_metadata_errors_preserve_invalid_stores_without_creating_diagnostics() {
    let env = unopened();
    let data = env.data_home.join("opencode-rs");
    std::fs::create_dir_all(&data).unwrap();
    let auth = data.join("auth.toml");
    let secrets = data.join("secrets.json");
    for file in [&auth, &secrets] {
        fs::write(file, b"PRIVATE_INVALID[").unwrap();
    }
    for args in [
        &["auth", "list"][..],
        &["auth", "list", "--connected", "--format", "json"],
        &["secrets", "list", "--json"],
    ] {
        let out = env.run(args, &[("OPENCODE_RS_LOG", "trace")]).await;
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
        assert!(!stderr_of(&out).contains("PRIVATE_INVALID"));
        assert!(!env.state_home.exists() && !env.db_path().exists());
    }
    for file in [&auth, &secrets] {
        assert_eq!(fs::read(file).unwrap(), b"PRIVATE_INVALID[");
    }
}

#[tokio::test]
async fn offline_reports_preserve_existing_log_and_explicit_diagnostics_without_changing_output() {
    let env = CliEnv::new();
    let log = env.state_home.join("opencode-rs/debug.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, b"earlier diagnostic\n").unwrap();
    let before = fs::metadata(&log).unwrap().modified().unwrap();
    let mut receipts = Vec::new();
    for &args in REPORTS {
        let output = env.run(args, &[]).await;
        assert_success(&output, args[0]);
        receipts.push(output);
    }
    assert_eq!(fs::read(&log).unwrap(), b"earlier diagnostic\n");
    assert_eq!(fs::metadata(&log).unwrap().modified().unwrap(), before);
    for (&args, expected) in REPORTS.iter().zip(receipts) {
        let logged = env.run(&[args, &["--log-level=debug"]].concat(), &[]).await;
        assert_success(&logged, args[0]);
        assert_eq!(logged.stdout, expected.stdout, "{args:?}");
        assert_eq!(logged.stderr, expected.stderr, "{args:?}");
    }
    let text = fs::read_to_string(&log).unwrap();
    assert!(text.starts_with("earlier diagnostic\n"));
    assert_eq!(
        text.matches("Local CLI diagnostics enabled").count(),
        REPORTS.len()
    );
    assert!(!env.db_path().exists());
    assert_eq!(
        fs::read_to_string(env.global_config_path()).unwrap(),
        DEFAULT_GLOBAL_CONFIG
    );
}

#[tokio::test]
async fn rejected_gateway_preview_retains_its_own_logging_policy_without_transport() {
    let env = CliEnv::new();
    let log = env.state_home.join("opencode-rs/debug.log");
    // This synthetic catalog's only provider is Anthropic. The compatibility
    // check rejects the request before authentication or discovery.
    let args = ["models", "--discover", "--provider", "test"];
    let quiet = env
        .run(&[&args[..], &["--log-level=none"]].concat(), &[])
        .await;
    assert_clean_failure(&quiet, "discovery", "OpenAI-compatible provider");
    assert!(!log.exists());
    let plain = env.run(&args, &[]).await;
    assert_clean_failure(&plain, "discovery", "OpenAI-compatible provider");
    assert_eq!(plain.stderr, quiet.stderr);
    assert!(log.is_file() && !env.db_path().exists());
}
