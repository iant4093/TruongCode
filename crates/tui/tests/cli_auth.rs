//! T93 — `auth list` / `auth remove` and MCP OAuth CLI surface tests that do
//! not need a live authorization server.
//!
//! Real `opencode-rs` child processes run against private temp XDG roots and a
//! custom model catalog. Keys are only ever asserted to be *present* or absent
//! from output; no output may contain a key value (or even a key prefix).
//! The full `mcp auth` / `mcp logout` mock-OAuth end-to-end tests live in
//! `cli_oauth.rs`.

use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as TokioCommand;

use opencode_integrations::config::{load_auth_file, AuthStore};

use opencode_tui::runtime::canonicalize_workspace;

const ANTHROPIC_SECRET: &str = "sk-ant-cli-auth-stored-secret";
const OPENAI_SECRET: &str = "sk-openai-cli-auth-stored-secret";
const ENV_OPENAI_SECRET: &str = "sk-env-openai-cli-secret";
const ENV_META_ALIAS_SECRET: &str = "sk-env-meta-alias-cli-secret";
const LEGACY_SECRET: &str = "sk-legacy-stored-cli-secret";
const ENV_ANTHROPIC_SECRET: &str = "sk-env-anthropic-cli-secret";
const ENV_OPENAI_RESIDUAL_SECRET: &str = "sk-env-openai-residual-secret";

// ---------------------------------------------------------------------------
// Temp roots + child-process helpers
// ---------------------------------------------------------------------------

struct TestEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
    models_path: PathBuf,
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
        Self {
            _root: root,
            workspace,
            config_home,
            data_home,
            state_home,
            home,
            models_path,
        }
    }

    /// Catalog with three providers: anthropic, openai and meta (which has a
    /// T7 `META_MODEL_API_KEY` alias).
    fn write_models(&self) {
        let catalog = "\
[[providers]]
id = \"anthropic\"
kind = \"anthropic\"
base_url = \"http://127.0.0.1:9\"
api_key_env = \"ANTHROPIC_API_KEY\"

[[providers]]
id = \"openai\"
kind = \"openai_compat\"
base_url = \"http://127.0.0.1:9/v1\"
api_key_env = \"OPENAI_API_KEY\"

[[providers]]
id = \"meta\"
kind = \"openai_compat\"
base_url = \"http://127.0.0.1:9/v1\"
api_key_env = \"META_API_KEY\"

[[models]]
id = \"test-model\"
provider = \"anthropic\"
context_window = 200000
max_output = 16384
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 1.0
output_cost_per_mtok = 2.0
";
        std::fs::write(&self.models_path, catalog).expect("write custom models.toml");
    }

    fn write_global_config(&self, content: &str) {
        let dir = self.config_home.join("opencode-rs");
        std::fs::create_dir_all(&dir).expect("create global config dir");
        std::fs::write(dir.join("config.toml"), content).expect("write global config.toml");
    }

    fn auth_path(&self) -> PathBuf {
        self.data_home.join("opencode-rs").join("auth.toml")
    }

    fn oauth_store_path(&self) -> PathBuf {
        self.data_home.join("opencode-rs").join("mcp-oauth.json")
    }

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
            .env_remove("META_API_KEY")
            .env_remove("META_MODEL_API_KEY")
            .env_remove("GEMINI_API_KEY")
            .env_remove("GOOGLE_API_KEY")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run_cli(
        &self,
        args: &[&str],
        stdin_data: Option<&str>,
        envs: &[(&str, &str)],
    ) -> Output {
        let mut command = self.command(args);
        for (name, value) in envs {
            command.env(name, value);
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

fn assert_no_secret(output: &Output, secrets: &[&str], context: &str) {
    for stream in [stdout_of(output), stderr_of(output)] {
        for secret in secrets {
            assert!(
                !stream.contains(secret),
                "{context}: secret leaked in output: {stream}"
            );
        }
        assert!(
            !stream.contains("sk-"),
            "{context}: output must not include key material or partial hints: {stream}"
        );
    }
}

fn auth_row<'a>(payload: &'a Value, provider: &str) -> &'a Value {
    payload["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .find(|row| row["provider"] == provider)
        .unwrap_or_else(|| panic!("provider `{provider}` missing from auth list: {payload}"))
}

#[path = "support/private_store.rs"]
mod private_store;
use private_store::assert_regular_store;

// ---------------------------------------------------------------------------
// 1. `auth list`: presence/source/aliases only, never key material
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_list_reports_presence_source_and_aliases_without_printing_keys() {
    let env = TestEnv::new();
    env.write_models();

    // --- Nothing stored, nothing in env: every provider is unusable. --------
    let empty = env.run_cli(&["auth", "list", "--json"], None, &[]).await;
    assert_exit(&empty, 0, "auth list --json (empty)");
    let formatted = env
        .run_cli(&["auth", "list", "--format", "json"], None, &[])
        .await;
    assert_exit(&formatted, 0, "auth list --format json");
    assert_eq!(formatted.stdout, empty.stdout);
    let table = env
        .run_cli(&["auth", "list", "--format", "default"], None, &[])
        .await;
    assert_exit(&table, 0, "auth list --format default");
    assert_eq!(
        table.stdout,
        env.run_cli(&["auth", "list"], None, &[]).await.stdout
    );
    let mixed = env
        .run_cli(
            &["auth", "list", "--format", "default", "--json"],
            None,
            &[],
        )
        .await;
    assert_exit(&mixed, 2, "auth list with conflicting formats");
    let payload: Value = serde_json::from_str(stdout_of(&empty).trim()).expect("auth list JSON");
    assert_eq!(
        payload["auth_path"],
        Value::String(env.auth_path().display().to_string()),
        "auth list reports the auth.toml path for context"
    );
    let rows = payload["providers"].as_array().expect("providers array");
    let names: Vec<&str> = rows
        .iter()
        .map(|row| row["provider"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        vec!["anthropic", "openai", "meta"],
        "catalog providers stay in catalog order"
    );
    for provider in ["anthropic", "openai", "meta"] {
        let row = auth_row(&payload, provider);
        assert_eq!(row["stored"], Value::Bool(false), "{provider} stored");
        assert_eq!(row["env_set"], Value::Bool(false), "{provider} env_set");
        assert_eq!(row["usable"], Value::Bool(false), "{provider} usable");
        assert!(row["source"].is_null(), "{provider} source must be null");
        assert!(
            row["env_var"]
                .as_str()
                .is_some_and(|name| name.ends_with("_API_KEY")),
            "{provider} must expose its env var *name*: {row}"
        );
    }
    assert_eq!(
        auth_row(&payload, "meta")["env_aliases"],
        serde_json::json!(["META_MODEL_API_KEY"]),
        "T7 env aliases are reported by name"
    );
    assert!(
        stderr_of(&empty).is_empty(),
        "auth list --json is quiet on stderr"
    );

    // --- Store two keys through `auth set` (stdin, never echoed). -----------
    let saved = env
        .run_cli(
            &["auth", "set", "anthropic"],
            Some(&format!("{ANTHROPIC_SECRET}\n")),
            &[],
        )
        .await;
    assert_exit(&saved, 0, "auth set anthropic");
    assert_no_secret(&saved, &[ANTHROPIC_SECRET], "auth set anthropic");
    let saved = env
        .run_cli(
            &["auth", "set", "openai"],
            Some(&format!("{OPENAI_SECRET}\n")),
            &[],
        )
        .await;
    assert_exit(&saved, 0, "auth set openai");
    assert_no_secret(&saved, &[OPENAI_SECRET], "auth set openai");

    // anthropic: stored only; openai: stored + env (env wins); meta: env alias only.
    let envs = [
        ("OPENAI_API_KEY", ENV_OPENAI_SECRET),
        ("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET),
    ];
    let listed = env.run_cli(&["auth", "list", "--json"], None, &envs).await;
    assert_exit(&listed, 0, "auth list --json");
    assert_no_secret(
        &listed,
        &[
            ANTHROPIC_SECRET,
            OPENAI_SECRET,
            ENV_OPENAI_SECRET,
            ENV_META_ALIAS_SECRET,
        ],
        "auth list --json",
    );
    let payload: Value = serde_json::from_str(stdout_of(&listed).trim()).expect("auth list JSON");
    assert!(
        stderr_of(&listed).is_empty(),
        "stderr: {}",
        stderr_of(&listed)
    );

    let anthropic = auth_row(&payload, "anthropic");
    assert_eq!(anthropic["env_var"], serde_json::json!("ANTHROPIC_API_KEY"));
    assert_eq!(anthropic["env_aliases"], serde_json::json!([]));
    assert_eq!(anthropic["stored"], Value::Bool(true));
    assert_eq!(anthropic["env_set"], Value::Bool(false));
    assert_eq!(anthropic["usable"], Value::Bool(true));
    assert_eq!(anthropic["source"], serde_json::json!("auth.toml"));

    let openai = auth_row(&payload, "openai");
    assert_eq!(openai["env_var"], serde_json::json!("OPENAI_API_KEY"));
    assert_eq!(openai["stored"], Value::Bool(true));
    assert_eq!(openai["env_set"], Value::Bool(true));
    assert_eq!(openai["usable"], Value::Bool(true));
    assert_eq!(
        openai["source"],
        serde_json::json!("env"),
        "the environment variable is the source resolution would use first"
    );

    let meta = auth_row(&payload, "meta");
    assert_eq!(meta["env_var"], serde_json::json!("META_API_KEY"));
    assert_eq!(
        meta["env_aliases"],
        serde_json::json!(["META_MODEL_API_KEY"])
    );
    assert_eq!(meta["stored"], Value::Bool(false));
    assert_eq!(meta["env_set"], Value::Bool(true));
    assert_eq!(meta["usable"], Value::Bool(true));
    assert_eq!(meta["source"], serde_json::json!("env"));

    // --- Human table: presence/source only, no key values or `sk-` hints. ---
    let human = env.run_cli(&["auth", "list"], None, &envs).await;
    assert_exit(&human, 0, "auth list human");
    assert_no_secret(
        &human,
        &[
            ANTHROPIC_SECRET,
            OPENAI_SECRET,
            ENV_OPENAI_SECRET,
            ENV_META_ALIAS_SECRET,
        ],
        "auth list human",
    );
    let out = stdout_of(&human);
    for needle in [
        "PROVIDER",
        "ENV VAR",
        "STORED",
        "ENV SET",
        "USABLE",
        "SOURCE",
        "anthropic",
        "ANTHROPIC_API_KEY",
        "openai",
        "OPENAI_API_KEY",
        "meta",
        "META_API_KEY",
        "META_MODEL_API_KEY",
        "auth.toml",
        "env",
        "Auth file:",
        "Key values are never printed",
    ] {
        assert!(
            out.contains(needle),
            "auth list human output missing `{needle}`:\n{out}"
        );
    }
    assert!(out.ends_with('\n'));
    assert!(
        stderr_of(&human).is_empty(),
        "stderr: {}",
        stderr_of(&human)
    );

    // --- A stored-only (not in catalog) entry stays visible and usable. -----
    AuthStore::new(env.auth_path())
        .save_api_key("legacy", LEGACY_SECRET)
        .expect("seed legacy stored entry");
    let listed = env.run_cli(&["auth", "list", "--json"], None, &envs).await;
    assert_exit(&listed, 0, "auth list with stored-only provider");
    assert_no_secret(&listed, &[LEGACY_SECRET], "auth list stored-only");
    let payload: Value = serde_json::from_str(stdout_of(&listed).trim()).expect("auth list JSON");
    let legacy = auth_row(&payload, "legacy");
    assert!(
        legacy["env_var"].is_null(),
        "stored-only provider has no catalog env var"
    );
    assert_eq!(legacy["env_aliases"], serde_json::json!([]));
    assert_eq!(legacy["stored"], Value::Bool(true));
    assert_eq!(legacy["env_set"], Value::Bool(false));
    assert_eq!(legacy["usable"], Value::Bool(true));
    assert_eq!(legacy["source"], serde_json::json!("auth.toml"));
}

#[tokio::test]
async fn provider_auth_env_aliases_do_not_make_a_proxy_usable_or_mask_its_profile() {
    let env = TestEnv::new();
    env.write_models();
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("META_API_KEY", "TEST_PRIVATE_GATEWAY_KEY");
    std::fs::write(&env.models_path, catalog).unwrap();
    let vars = [
        ("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET),
        ("TEST_PRIVATE_GATEWAY_KEY", " "),
    ];
    for stored in [false, true] {
        if stored {
            AuthStore::new(env.auth_path())
                .save_api_key("meta", LEGACY_SECRET)
                .unwrap();
        }
        let listed = env.run_cli(&["auth", "list", "--json"], None, &vars).await;
        assert_exit(&listed, 0, "auth list gateway");
        assert_no_secret(
            &listed,
            &[ENV_META_ALIAS_SECRET, LEGACY_SECRET],
            "gateway list",
        );
        let payload: Value = serde_json::from_str(stdout_of(&listed).trim()).unwrap();
        let row = auth_row(&payload, "meta");
        assert_eq!(row["env_var"], "TEST_PRIVATE_GATEWAY_KEY");
        assert_eq!(row["env_aliases"], serde_json::json!([]));
        assert_eq!(row["env_set"], false);
        assert_eq!(row["usable"], stored);
        assert_eq!(
            row["source"],
            serde_json::json!(stored.then_some("auth.toml"))
        );
    }
    let removed = env.run_cli(&["auth", "remove", "meta"], None, &vars).await;
    assert_exit(&removed, 0, "auth remove gateway");
    assert_no_secret(
        &removed,
        &[ENV_META_ALIAS_SECRET, LEGACY_SECRET],
        "gateway remove",
    );
    assert!(!stdout_of(&removed).contains("META_MODEL_API_KEY"));
    assert!(!stderr_of(&removed).contains("META_MODEL_API_KEY"));
}

// ---------------------------------------------------------------------------
// 2. `auth remove`: atomic, other entries + env untouched, clean not-found
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_remove_deletes_only_the_stored_key_atomically_and_reports_cleanly() {
    let env = TestEnv::new();
    env.write_models();

    // Seed two stored entries.
    let saved = env
        .run_cli(
            &["auth", "set", "anthropic"],
            Some(&format!("{ANTHROPIC_SECRET}\n")),
            &[],
        )
        .await;
    assert_exit(&saved, 0, "auth set anthropic");
    let saved = env
        .run_cli(
            &["auth", "set", "openai"],
            Some(&format!("{OPENAI_SECRET}\n")),
            &[],
        )
        .await;
    assert_exit(&saved, 0, "auth set openai");
    assert_regular_store(&env.auth_path());

    // --- Remove anthropic while its env var is set: stored key gone, env note.
    let removed = env
        .run_cli(
            &["auth", "remove", "anthropic"],
            None,
            &[("ANTHROPIC_API_KEY", ENV_ANTHROPIC_SECRET)],
        )
        .await;
    assert_exit(&removed, 0, "auth remove anthropic");
    assert_no_secret(
        &removed,
        &[ANTHROPIC_SECRET, OPENAI_SECRET, ENV_ANTHROPIC_SECRET],
        "auth remove anthropic",
    );
    let out = stdout_of(&removed);
    assert!(
        out.contains("Removed stored API key for provider `anthropic`"),
        "stdout: {out}"
    );
    assert!(
        out.contains(&env.auth_path().display().to_string()),
        "stdout names auth.toml: {out}"
    );
    assert!(
        out.contains("Environment variable ANTHROPIC_API_KEY is still set and was not changed"),
        "env keys are unaffected and called out: {out}"
    );
    assert!(
        stderr_of(&removed).is_empty(),
        "stderr: {}",
        stderr_of(&removed)
    );
    let auth = load_auth_file(&env.auth_path()).expect("load auth.toml");
    assert!(
        !auth.providers.contains_key("anthropic"),
        "anthropic entry removed"
    );
    assert_eq!(
        auth.providers
            .get("openai")
            .map(|entry| entry.api_key.as_str()),
        Some(OPENAI_SECRET),
        "the other stored entry is preserved"
    );
    assert_regular_store(&env.auth_path());

    // --- Remove the last stored entry: file stays valid, mode 0600 preserved.
    let removed = env.run_cli(&["auth", "remove", "openai"], None, &[]).await;
    assert_exit(&removed, 0, "auth remove openai");
    assert_no_secret(&removed, &[OPENAI_SECRET], "auth remove openai");
    let out = stdout_of(&removed);
    assert!(
        out.contains("Removed stored API key for provider `openai`"),
        "stdout: {out}"
    );
    assert!(
        !out.contains("still set and was not changed"),
        "no env note when the env var is unset: {out}"
    );
    let auth = load_auth_file(&env.auth_path()).expect("load auth.toml");
    assert!(auth.providers.is_empty(), "all stored keys removed");
    assert_regular_store(&env.auth_path());

    // --- Not-found: clean error (exit 1), env var called out when set. ------
    std::fs::remove_file(env.auth_path()).expect("remove the empty auth.toml");
    let missing = env
        .run_cli(
            &["auth", "remove", "openai"],
            None,
            &[("OPENAI_API_KEY", ENV_OPENAI_RESIDUAL_SECRET)],
        )
        .await;
    assert_exit(&missing, 1, "auth remove when nothing is stored");
    assert!(
        stdout_of(&missing).is_empty(),
        "stdout must stay empty on error"
    );
    let err = stderr_of(&missing);
    assert!(
        err.contains("no stored API key for provider `openai`"),
        "stderr: {err}"
    );
    assert!(
        err.contains("nothing to remove"),
        "stderr explains nothing was changed: {err}"
    );
    assert!(
        err.contains("OPENAI_API_KEY is set and is not managed by auth.toml"),
        "env var is called out but left alone: {err}"
    );
    assert_no_secret(
        &missing,
        &[ENV_OPENAI_RESIDUAL_SECRET],
        "auth remove not-found",
    );
    assert!(
        !env.auth_path().exists(),
        "not-found must not create auth.toml"
    );

    // --- Unknown provider with no stored key: clean error. ------------------
    let unknown = env
        .run_cli(&["auth", "remove", "does-not-exist"], None, &[])
        .await;
    assert_exit(&unknown, 1, "auth remove unknown provider");
    assert!(stdout_of(&unknown).is_empty());
    let err = stderr_of(&unknown);
    assert!(
        err.contains("unknown provider `does-not-exist`"),
        "stderr: {err}"
    );
    assert!(
        err.contains("available:"),
        "the error lists catalog providers: {err}"
    );
    assert!(
        err.contains("anthropic"),
        "available providers are named: {err}"
    );

    // --- Env-only provider is NOT removed: stored auth is untouched. --------
    let env_only = env
        .run_cli(
            &["auth", "remove", "anthropic"],
            None,
            &[("ANTHROPIC_API_KEY", ENV_ANTHROPIC_SECRET)],
        )
        .await;
    assert_exit(&env_only, 1, "auth remove env-only provider");
    assert!(stdout_of(&env_only).is_empty());
    let err = stderr_of(&env_only);
    assert!(
        err.contains("no stored API key for provider `anthropic`"),
        "stderr: {err}"
    );
    assert!(
        err.contains("ANTHROPIC_API_KEY is set and is not managed by auth.toml"),
        "stderr: {err}"
    );
    assert_no_secret(&env_only, &[ENV_ANTHROPIC_SECRET], "auth remove env-only");
    assert!(
        !env.auth_path().exists(),
        "env-only removal must not write auth.toml"
    );

    // --- A stored-only provider can still be removed by its stored id. ------
    AuthStore::new(env.auth_path())
        .save_api_key("legacy", LEGACY_SECRET)
        .expect("seed legacy stored entry");
    assert_regular_store(&env.auth_path());
    let removed = env.run_cli(&["auth", "remove", "legacy"], None, &[]).await;
    assert_exit(&removed, 0, "auth remove stored-only provider");
    assert_no_secret(&removed, &[LEGACY_SECRET], "auth remove stored-only");
    assert!(
        stdout_of(&removed).contains("Removed stored API key for provider `legacy`"),
        "stdout: {}",
        stdout_of(&removed)
    );
    assert!(load_auth_file(&env.auth_path())
        .expect("load auth.toml")
        .providers
        .is_empty());
}

// ---------------------------------------------------------------------------
// 3. `mcp auth` / `mcp logout` non-OAuth validation (no network, no browser)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_mcp_receipts_hide_untrusted_names_and_paths_on_missing_or_ineligible_accounts() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};
    let env = TestEnv::new();
    env.write_models();
    env.write_global_config(
        "[mcp.servers.local]\ntransport='streamable_http'\nurl='http://127.0.0.1:9/mcp'\nheaders={Authorization='bearer HeaderMirror'}\n\
         [mcp.servers.HeaderMirror]\ntransport='stdio'\ncommand='never-run'\n",
    );
    let keys = AuthStore::new(env.auth_path());
    keys.save_api_key("anthropic", "SavedMirror").unwrap();
    keys.save_api_key("openai", "data-home").unwrap();
    keys.save_api_key("meta", "config-home").unwrap();
    let store = OAuthTokenStore::new(env.oauth_store_path());
    store
        .write_server(
            "former",
            &StoredServerAuth {
                server_url: "http://127.0.0.1:9/mcp".into(),
                resource: None,
                tokens: StoredTokens {
                    access_token: "AccessMirror".into(),
                    refresh_token: Some("RenewalMirror".into()),
                    ..Default::default()
                },
                client: None,
                discovery: None,
                updated_at: 1,
            },
        )
        .unwrap();
    let saved = std::fs::read(store.path()).unwrap();
    for name in [
        "Bad\nMirror",
        "Bad\u{202e}Mirror",
        "SavedMirror",
        "EnvMirror",
        "AccessMirror",
        "RenewalMirror",
        "HeaderMirror",
        "local",
        "missing",
    ] {
        let commands = [
            &["mcp", "auth", name, "--no-browser"][..],
            &["mcp", "logout", name][..],
        ];
        for args in commands {
            if name == "local" && args[1] == "auth" {
                continue;
            }
            let out = env
                .run_cli(args, None, &[("META_MODEL_API_KEY", "EnvMirror")])
                .await;
            assert_exit(&out, 1, "missing or ineligible MCP registration");
            assert!(out.stdout.is_empty());
            assert_no_secret(
                &out,
                &["Mirror", "data-home", "config-home", "\u{202e}"],
                "MCP validation",
            );
            if name == "local" || name == "missing" {
                assert!(stderr_of(&out).contains(name));
            }
        }
    }
    assert_eq!(std::fs::read(store.path()).unwrap(), saved);
    // Broken settings cannot keep a former registration from signing out.
    env.write_global_config("PrivateConfigurationMirror [");
    let out = env.run_cli(&["mcp", "logout", "former"], None, &[]).await;
    assert_exit(&out, 0, "removed registration");
    assert!(stdout_of(&out).contains("local tokens deleted"));
    assert_no_secret(
        &out,
        &["former", "Mirror", "data-home", "config-home"],
        "settings unavailable",
    );
    assert!(!store.path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_and_logout_reject_non_oauth_or_unconfigured_servers_cleanly() {
    let env = TestEnv::new();
    env.write_models();
    env.write_global_config(
        "[mcp.servers.local]\n\
         transport = \"stdio\"\n\
         command = \"definitely-not-a-real-cli-auth-binary\"\n\n\
         [mcp.servers.plain]\n\
         transport = \"streamable_http\"\n\
         url = \"http://127.0.0.1:9/mcp\"\n\
         oauth = false\n\n\
         [mcp.servers.disabled]\n\
         transport = \"streamable_http\"\n\
         url = \"http://127.0.0.1:9/mcp\"\n\
         enabled = false\n\n\
         [mcp.servers.protected]\n\
         transport = \"streamable_http\"\n\
         url = \"http://127.0.0.1:9/mcp\"\n\
         oauth = true\n",
    );

    for (server, needle) in [
        ("local", "is a stdio server"),
        ("plain", "OAuth is disabled for MCP server `plain`"),
        ("disabled", "MCP server `disabled` is disabled"),
        ("missing", "was not found in the global config"),
        ("", "choose an MCP server to sign in to"),
    ] {
        let out = env
            .run_cli(&["mcp", "auth", server, "--no-browser"], None, &[])
            .await;
        assert_exit(&out, 1, "mcp auth rejects non-OAuth server");
        assert!(stdout_of(&out).is_empty(), "stdout: {}", stdout_of(&out));
        let err = stderr_of(&out);
        assert!(err.contains(needle), "mcp auth `{server}` stderr: {err}");
        assert!(!err.contains("panicked"), "stderr: {err}");
    }

    // --timeout 0 is rejected before any flow starts.
    let zero_timeout = env
        .run_cli(
            &["mcp", "auth", "protected", "--no-browser", "--timeout", "0"],
            None,
            &[],
        )
        .await;
    assert_exit(&zero_timeout, 1, "mcp auth --timeout 0");
    assert!(stdout_of(&zero_timeout).is_empty());
    assert!(
        stderr_of(&zero_timeout).contains("--timeout must be at least 1 second"),
        "stderr: {}",
        stderr_of(&zero_timeout)
    );

    // Logout with no stored tokens: configured server vs unknown server.
    let logout_configured = env
        .run_cli(&["mcp", "logout", "protected"], None, &[])
        .await;
    assert_exit(&logout_configured, 1, "mcp logout with no stored tokens");
    assert!(stdout_of(&logout_configured).is_empty());
    let err = stderr_of(&logout_configured);
    assert!(
        err.contains("no stored OAuth tokens for MCP server `protected`"),
        "stderr: {err}"
    );
    assert!(err.contains("nothing to sign out of"), "stderr: {err}");

    let logout_unknown = env.run_cli(&["mcp", "logout", "missing"], None, &[]).await;
    assert_exit(&logout_unknown, 1, "mcp logout for an unknown server");
    assert!(stdout_of(&logout_unknown).is_empty());
    let err = stderr_of(&logout_unknown);
    assert!(
        err.contains("MCP server `missing` was not found in the global config"),
        "stderr: {err}"
    );
    assert!(err.contains("no stored OAuth tokens"), "stderr: {err}");

    let logout_empty = env.run_cli(&["mcp", "logout", ""], None, &[]).await;
    assert_exit(&logout_empty, 1, "mcp logout with an empty name");
    assert!(
        stderr_of(&logout_empty).contains("choose an MCP server to sign out of"),
        "stderr: {}",
        stderr_of(&logout_empty)
    );

    assert!(
        !env.oauth_store_path().exists(),
        "failed/rejected OAuth commands must never create the token store"
    );
}

#[tokio::test]
async fn mcp_auth_without_a_terminal_requires_a_name_before_reading_configuration() {
    let env = TestEnv::new();
    env.write_global_config("private-global-invalid [");
    std::fs::write(
        env.workspace.join("opencode.toml"),
        "private-project-invalid [",
    )
    .unwrap();
    for args in [&["mcp", "auth"][..], &["mcp", "auth", "--no-browser"]] {
        let out = env.run_cli(args, None, &[]).await;
        assert_exit(&out, 1, "missing MCP server name");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains("Pass an MCP server name"));
        assert_no_secret(
            &out,
            &["private-global-invalid", "private-project-invalid"],
            "no terminal",
        );
    }
    assert!(!env.oauth_store_path().exists());
}

#[tokio::test]
async fn mcp_account_commands_use_only_global_registrations_even_in_a_broken_project() {
    let env = TestEnv::new();
    let global = r#"
        [mcp.servers.local]
        transport = "stdio"
        command = "unused-global-command"
        [mcp.servers.off]
        transport = "streamable_http"
        url = "http://127.0.0.1:9/mcp"
        enabled = false
    "#;
    env.write_global_config(global);
    let path = env.workspace.join("opencode.toml");
    for project in [
        "private-project-invalid [",
        r#"
            [mcp.servers.local]
            transport = "streamable_http"
            url = "http://127.0.0.1:9/mcp"
            oauth = false
            [mcp.servers.project]
            transport = "stdio"
            command = "private-project-command"
        "#,
    ] {
        std::fs::write(&path, project).unwrap();
        for (action, name, expected) in [
            ("auth", "local", "is a stdio server"),
            ("auth", "off", "is disabled"),
            ("logout", "local", "no stored OAuth tokens for MCP server"),
            ("auth", "project", "was not found in the global config"),
            ("logout", "project", "was not found in the global config"),
        ] {
            let mut args = vec!["mcp", action, name];
            if action == "auth" {
                args.extend(["--no-browser", "--timeout", "0"]);
            }
            let out = env.run_cli(&args, None, &[]).await;
            assert_exit(&out, 1, action);
            assert!(out.stdout.is_empty());
            assert!(stderr_of(&out).contains(expected), "{out:?}");
            assert_no_secret(&out, &["private-project-", "unused-global-command"], action);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), project);
    }
    assert!(!env.oauth_store_path().exists());
    assert!(!env.auth_path().exists());
}

#[tokio::test]
async fn mcp_account_commands_require_absolute_global_roots_before_lookup() {
    let env = TestEnv::new();
    let local = env.workspace.join("relative/opencode-rs");
    std::fs::create_dir_all(&local).unwrap();
    for file in ["mcp-oauth.json", "config.toml"] {
        std::fs::write(local.join(file), "private-malformed-marker [").unwrap();
    }
    for (roots, directory) in [
        (["XDG_DATA_HOME", "LOCALAPPDATA"], "data"),
        (["XDG_CONFIG_HOME", "APPDATA"], "config"),
    ] {
        for args in [
            &["mcp", "auth", "local", "--no-browser", "--timeout", "0"][..],
            &["mcp", "logout", "local"],
            &["mcp", "list", "--short"],
            &["mcp", "list", "--progress"],
            &["mcp", "list", "--json"],
        ] {
            let envs = roots.map(|key| (key, "relative"));
            let out = env.run_cli(args, None, &envs).await;
            assert_exit(&out, 1, "relative home");
            assert!(out.stdout.is_empty());
            assert!(
                stderr_of(&out).contains(&format!("global {directory} directory must be absolute"))
            );
            assert_no_secret(&out, &["private-malformed-marker"], "relative home");
        }
    }
    for file in ["mcp-oauth.json", "config.toml"] {
        assert_eq!(
            std::fs::read_to_string(local.join(file)).unwrap(),
            "private-malformed-marker ["
        );
    }
    assert!(!env.oauth_store_path().exists());
}

#[tokio::test]
async fn interactive_logout_does_not_route_noninteractive_or_explicit_provider_names_to_mcp() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};

    let env = TestEnv::new();
    env.write_models();
    let help = env.run_cli(&["auth", "logout", "--help"], None, &[]).await;
    assert_exit(&help, 0, "logout help");
    let help = stdout_of(&help)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        help.contains("MCP OAuth sign-in")
            && help.contains("Named arguments select providers only")
            && help.contains("--mcp <SERVER>")
            && help.contains("--require-revocation")
            && help.contains("HTTP 200")
    );
    env.write_global_config("[mcp.servers.openai]\ntransport='streamable_http'\nurl='http://127.0.0.1:9/private-only'\n");
    let store = OAuthTokenStore::new(env.oauth_store_path());
    store
        .write_server(
            "openai",
            &StoredServerAuth {
                server_url: "http://127.0.0.1:9/private-only".into(),
                resource: None,
                tokens: StoredTokens {
                    access_token: "synthetic-private-value".into(),
                    ..Default::default()
                },
                client: None,
                discovery: None,
                updated_at: 1,
            },
        )
        .unwrap();
    let before = std::fs::read(store.path()).unwrap();
    for args in [&["auth", "logout"][..], &["auth", "logout", "openai"]] {
        let output = env.run_cli(args, None, &[]).await;
        assert_exit(&output, 1, "noninteractive sign-out");
        assert_no_secret(
            &output,
            &["private-only", "synthetic-private-value", "MCP OAuth:"],
            "noninteractive sign-out",
        );
        assert!(output.stdout.is_empty());
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
    }
}

#[tokio::test]
async fn mcp_exact_logout_never_selects_a_trimmed_or_folded_neighbor() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};
    let env = TestEnv::new();
    env.write_models();
    env.write_global_config("[mcp.servers.demo]\ntransport='stdio'\ncommand='never-started'\n");
    let store = OAuthTokenStore::new(env.oauth_store_path());
    let removed = " \tdemo\u{3000}";
    for (index, name) in ["demo", "Demo", removed].into_iter().enumerate() {
        store
            .write_server(
                name,
                &StoredServerAuth {
                    server_url: format!("http://127.0.0.1:9/former-{index}"),
                    resource: None,
                    tokens: StoredTokens {
                        access_token: format!("stored-value-{index}"),
                        ..Default::default()
                    },
                    client: None,
                    // Keep the test entirely local, including the removed server.
                    discovery: None,
                    updated_at: 1,
                },
            )
            .unwrap();
    }
    let mut expected = store.read_all_servers().unwrap();
    for (name, exists) in [
        ("DEMO", false),
        ("demo ", false),
        (" demo", false),
        (removed, true),
        (removed, false),
        ("Demo", true),
        ("demo", true),
    ] {
        let before = std::fs::read(store.path()).unwrap();
        let out = env.run_cli(&["mcp", "logout", name], None, &[]).await;
        assert_no_secret(
            &out,
            &["stored-value-", "/former-", removed],
            "exact sign-out",
        );
        if exists {
            assert_exit(&out, 0, "exact sign-out");
            assert!(stdout_of(&out).contains("local tokens deleted"));
            assert!(expected.remove(name).is_some());
        } else {
            assert_exit(&out, 1, "missing exact account");
            assert!(out.stdout.is_empty());
            assert_eq!(before, std::fs::read(store.path()).unwrap());
        }
        assert_eq!(store.read_all_servers().unwrap(), expected);
    }
}

#[tokio::test]
async fn mcp_logout_keeps_local_signout_available_without_a_valid_global_config() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};

    for malformed in [true, false] {
        let env = TestEnv::new();
        if malformed {
            env.write_global_config("private-global-invalid [");
        }
        std::fs::write(
            env.workspace.join("opencode.toml"),
            "private-project-invalid [",
        )
        .unwrap();
        let store = OAuthTokenStore::new(env.oauth_store_path());
        let synthetic = |label: &str| StoredServerAuth {
            server_url: format!("http://127.0.0.1:9/{label}"),
            resource: None,
            tokens: StoredTokens {
                access_token: format!("synthetic-local-{label}"),
                refresh_token: None,
                token_type: None,
                scope: None,
                expires_at: None,
            },
            client: None,
            // No revocation endpoint. Sign-out is entirely local.
            discovery: None,
            updated_at: 1,
        };
        for name in ["old", "other"] {
            store.write_server(name, &synthetic(name)).unwrap();
        }
        let args = ["mcp", "logout", "old"];
        let out = env.run_cli(&args, None, &[]).await;
        assert_exit(&out, 0, "local sign-out");
        assert!(stdout_of(&out).contains("local tokens deleted"));
        assert_no_secret(&out, &["synthetic-local-", "private-"], "local sign-out");
        assert!(store.read_server("old").unwrap().is_none());
        assert_eq!(
            store.read_server("other").unwrap(),
            Some(synthetic("other"))
        );

        let missing = env.run_cli(&args, None, &[]).await;
        assert_exit(&missing, 1, "tokenless sign-out");
        let error = stderr_of(&missing);
        if malformed {
            assert!(
                error.contains("Invalid TOML") && !error.contains("was not found"),
                "{error}"
            );
        } else {
            assert!(
                error.contains("was not found in the global config"),
                "{error}"
            );
        }
        assert_no_secret(
            &missing,
            &["synthetic-local-", "private-"],
            "tokenless sign-out",
        );
        assert_eq!(
            store.read_server("other").unwrap(),
            Some(synthetic("other"))
        );
    }
}

#[tokio::test]
async fn login_key_method_round_trips_connected_inventory_for_both_paths() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store.save_profile("openai", "Work", OPENAI_SECRET).unwrap();
    let inventory = env
        .run_cli(&["auth", "list", "--connected", "--json"], None, &[])
        .await;
    assert_exit(&inventory, 0, "connected method");
    assert_no_secret(&inventory, &[OPENAI_SECRET], "connected method");
    let rows: Value = serde_json::from_slice(&inventory.stdout).unwrap();
    let provider = rows[0]["id"].as_str().unwrap();
    let method = rows[0]["connections"][0]["method"].as_str().unwrap();
    assert_eq!((provider, method), ("openai", "key"));
    for path in [&["auth", "login"][..], &["login"]] {
        for spelling in [method, "KeY", "API key", "aPi KeY"] {
            let mut args = path.to_vec();
            args.extend([provider, "--method", spelling]);
            let target = TestEnv::new();
            target.write_models();
            let saved = target.run_cli(&args, Some(OPENAI_SECRET), &[]).await;
            assert_exit(&saved, 0, "key method");
            assert_no_secret(&saved, &[OPENAI_SECRET], "key method");
            assert!(
                load_auth_file(&target.auth_path()).unwrap().providers[provider].api_key
                    == OPENAI_SECRET
            );
            assert!(!target.oauth_store_path().exists());
        }
    }
}

#[tokio::test]
async fn login_key_method_keeps_exact_method_and_browser_boundaries() {
    let env = TestEnv::new();
    env.write_models();
    for path in [&["auth", "login"][..], &["login"]] {
        for spelling in ["key ", "ke", "API  key", "EnV", "MCP"] {
            let mut args = path.to_vec();
            args.extend(["openai", "--method", spelling]);
            let rejected = env.run_cli(&args, Some(OPENAI_SECRET), &[]).await;
            assert_exit(&rejected, 2, "unsupported method");
            assert_no_secret(&rejected, &[OPENAI_SECRET], "unsupported method");
        }
        for extra in [
            &["--method", "key"][..],
            &["openai", "--method", "API key", "--no-browser"],
        ] {
            let mut args = path.to_vec();
            args.extend_from_slice(extra);
            let rejected = env.run_cli(&args, Some(OPENAI_SECRET), &[]).await;
            assert_exit(
                &rejected,
                1,
                "missing provider or unexpected browser option",
            );
            assert_no_secret(&rejected, &[OPENAI_SECRET], "key method guard");
        }
    }
    assert!(!env.auth_path().exists() && !env.oauth_store_path().exists());
}

#[tokio::test]
async fn saved_key_admission_rejects_private_malformed_stdin_and_accepts_framed_replacements() {
    for args in [
        &["auth", "set", "openai"][..],
        &["auth", "login", "openai", "--profile", "Work"],
        &["login", "openai", "--profile", "Work"],
    ] {
        let env = TestEnv::new();
        env.write_models();
        let path = env.auth_path();
        for existing in [false, true] {
            let before = existing.then(|| std::fs::read(&path).unwrap());
            for control in ['\t', '\0', '\u{1b}', '\u{7f}', '\r'] {
                let input = format!(" \tsynthetic-private{control}synthetic-tail \r\n");
                let out = env.run_cli(args, Some(&input), &[]).await;
                assert_exit(&out, 1, "malformed input");
                assert_no_secret(
                    &out,
                    &["synthetic-", "auth.toml", "data-home"],
                    "malformed input",
                );
                assert!(out.stdout.is_empty());
                assert!(stderr_of(&out).contains("control characters"));
                if let Some(bytes) = &before {
                    assert!(std::fs::read(&path).unwrap() == *bytes);
                } else {
                    assert!(!path.parent().unwrap().exists());
                }
            }
            let value = if existing {
                "synthetic-rotated"
            } else {
                "synthetic-first"
            };
            let input = format!("\t {value} \t\r\nsynthetic-unused-line\n");
            let out = env.run_cli(args, Some(&input), &[]).await;
            assert_exit(&out, 0, "framed input");
            assert_no_secret(&out, &["synthetic-"], "framed input");
            assert!(stdout_of(&out).contains("Saved API key"));
            let auth = load_auth_file(&path).unwrap();
            let entry = &auth.providers["openai"];
            assert!(entry.api_key == value);
            assert_eq!(
                entry.active_profile(),
                if args.contains(&"--profile") {
                    "Work"
                } else {
                    "default"
                }
            );
            assert!(entry.has_usable_profile_key(entry.active_profile()));
        }
    }
}

#[tokio::test]
async fn login_and_logout_share_the_key_store_and_never_echo_values() {
    let env = TestEnv::new();
    env.write_models();
    let key = "private-sign-in-value";
    for argv in [
        &["auth", "login", "openai", "--method", "api-key"][..],
        &["login", "openai"][..],
    ] {
        let result = env.run_cli(argv, Some(key), &[]).await;
        assert_exit(&result, 0, "login");
        assert_no_secret(&result, &[key], "login result");
        assert_eq!(
            load_auth_file(&env.auth_path()).unwrap().providers["openai"].api_key,
            key
        );
        let removed = env.run_cli(&["auth", "logout", "openai"], None, &[]).await;
        assert_exit(&removed, 0, "logout");
        assert_no_secret(&removed, &[key], "logout result");
        assert!(!load_auth_file(&env.auth_path())
            .unwrap()
            .providers
            .contains_key("openai"));
    }
    for argv in [&["login"][..], &["auth", "login"], &["auth", "logout"]] {
        let out = env.run_cli(argv, Some(key), &[]).await;
        assert_exit(&out, 1, "piped credential commands require a provider");
        assert_no_secret(&out, &[key], "missing provider");
    }
}

#[tokio::test]
async fn empty_model_id_inventory_writes_zero_bytes_even_without_a_provider_filter() {
    let env = TestEnv::new();
    std::fs::write(&env.models_path, "providers = []\nmodels = []\n").unwrap();
    let empty = env.run_cli(&["models", "--ids"], None, &[]).await;
    assert_exit(&empty, 0, "empty model catalog");
    assert!(empty.stdout.is_empty() && empty.stderr.is_empty());

    env.write_models();
    let filtered = env
        .run_cli(&["models", "--ids", "--provider", "openai"], None, &[])
        .await;
    assert_exit(&filtered, 0, "provider without models");
    assert!(filtered.stdout.is_empty() && filtered.stderr.is_empty());
    assert!(!env.auth_path().exists());
}

#[tokio::test]
async fn provider_model_inventory_can_print_reusable_ids_offline() {
    let env = TestEnv::new();
    env.write_models();
    let out = env
        .run_cli(&["models", "--ids", "--provider", "anthropic"], None, &[])
        .await;
    assert_exit(&out, 0, "IDs");
    assert_eq!(stdout_of(&out).trim(), "anthropic/test-model");
    let out = env
        .run_cli(&["models", "--json", "--provider", "openai"], None, &[])
        .await;
    assert_exit(&out, 0, "provider filter");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["providers"].as_array().unwrap().len(), 1);
    assert_eq!(report["providers"][0]["id"], "openai");
    assert!(report["models"].as_array().unwrap().is_empty());
    assert!(report["default_model"].is_null());
    let unknown = env
        .run_cli(&["models", "--ids", "--provider", "missing"], None, &[])
        .await;
    assert_exit(&unknown, 1, "unknown provider");
    let incompatible = env.run_cli(&["models", "--ids", "--json"], None, &[]).await;
    assert_exit(&incompatible, 2, "conflicting output formats");
    assert!(!env.auth_path().exists());
}

#[tokio::test]
async fn invalid_profile_rejects_login_before_reading_an_open_pipe() {
    let env = TestEnv::new();
    env.write_models();
    for args in [
        &["auth", "login", "openai", "--profile", "invalid profile"][..],
        &["login", "openai", "--profile", "../unusable"],
    ] {
        let mut child = env
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let writer = child.stdin.take().unwrap();
        let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .expect("invalid profile must not wait for a key")
            .unwrap();
        drop(writer);
        assert_exit(&out, 1, "invalid profile");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains("profile name"));
        assert!(!stderr_of(&out).contains("API key for provider"));
        assert!(!env.auth_path().exists());
    }
}

async fn closed_auth_output(env: &TestEnv, args: &[&str], input: Option<&str>) -> Output {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut child = env
        .command(args)
        .env("OPENAI_API_KEY", ENV_OPENAI_SECRET)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(key) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(key.as_bytes())
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

fn assert_lost_auth_receipt(output: &Output, outcome: &str) {
    assert_exit(output, 1, "lost auth receipt");
    assert!(output.stdout.is_empty());
    assert_eq!(
        stderr_of(output).trim_end(),
        format!("error: {outcome} but printing failed. Check auth list before retrying.")
    );
}

#[tokio::test]
async fn closed_auth_receipts_report_each_completed_change_and_preserve_unrelated_profiles() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("anthropic", "other", ANTHROPIC_SECRET)
        .unwrap();
    let before = store.load().unwrap();
    let saved = || {
        let state = store.load().unwrap();
        assert_eq!(state.providers["anthropic"], before.providers["anthropic"]);
        state.providers["openai"].clone()
    };
    let key_saved = "The API key was saved";
    let result = closed_auth_output(&env, &["auth", "set", "openai"], Some(LEGACY_SECRET)).await;
    assert_lost_auth_receipt(&result, key_saved);
    assert_eq!(saved().profile_names(), ["default"]);
    assert_eq!(saved().api_key, LEGACY_SECRET);

    let result = closed_auth_output(
        &env,
        &["login", "openai", "--profile", "personal"],
        Some(OPENAI_SECRET),
    )
    .await;
    assert_lost_auth_receipt(&result, key_saved);
    assert_eq!(saved().active_profile(), "personal");
    assert_eq!(saved().api_key, OPENAI_SECRET);

    let args = [
        "auth",
        "login",
        "openai",
        "--answer",
        "profile=work",
        "--answer",
        "action=create",
    ];
    let result = closed_auth_output(&env, &args, Some("synthetic-work")).await;
    assert_lost_auth_receipt(&result, key_saved);
    assert_eq!(saved().active_profile(), "work");
    assert_eq!(saved().api_key, "synthetic-work");
    assert_eq!(saved().profile_names().len(), 3);

    let result = closed_auth_output(&env, &["auth", "switch", "openai", "personal"], None).await;
    assert_lost_auth_receipt(&result, "The profile is selected");
    assert_eq!(saved().api_key, OPENAI_SECRET);
    assert_eq!(saved().profile_names().len(), 3);

    let logout = ["auth", "logout", "openai", "work"];
    let result = closed_auth_output(&env, &logout, None).await;
    assert_lost_auth_receipt(&result, "The saved profile was removed");
    assert_eq!(saved().profile_names(), ["personal", "default"]);
    assert_eq!(saved().api_key, OPENAI_SECRET);
    let after = store.load().unwrap();
    for args in [
        &logout[..],
        &["auth", "logout", "openai", "personal"],
        &["auth", "switch", "openai", "missing"],
    ] {
        let result = closed_auth_output(&env, args, None).await;
        assert_exit(&result, 1, "no change");
        assert!(!stderr_of(&result).contains("printing failed"));
        assert_eq!(store.load().unwrap(), after);
    }

    let removed = closed_auth_output(&env, &["auth", "remove", "openai"], None).await;
    assert_lost_auth_receipt(&removed, "The saved provider keys were removed");
    assert_eq!(store.load().unwrap(), before);
}

#[tokio::test]
async fn switch_profile_guards_invalid_selections_and_keeps_stored_and_usable_distinct() {
    let env = TestEnv::new();
    env.write_models();
    let path = env.auth_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source = r#"
[providers.openai]
active_profile = "Home"
api_key = "synthetic-\tbad"
[providers.openai.inactive_profiles]
Away = "synthetic-\nbad"
Good = "synthetic-working"
[providers.legacy]
api_key = "synthetic-\tlegacy"
"#;
    std::fs::write(&path, source).unwrap();
    for target in ["Home", "Away"] {
        let result = env
            .run_cli(&["auth", "switch", "openai", target], None, &[])
            .await;
        assert_exit(&result, 1, "invalid destination");
        assert_no_secret(&result, &["synthetic-"], "invalid destination");
        assert!(result.stdout.is_empty());
        assert!(stderr_of(&result).contains("valid API key"));
        assert!(!stderr_of(&result).contains("auth.toml"));
        assert!(std::fs::read_to_string(&path).unwrap() == source);
    }
    for overridden in [false, true] {
        let keys = [("OPENAI_API_KEY", "synthetic-env")];
        let vars = if overridden { &keys[..] } else { &[] };
        let result = env.run_cli(&["auth", "list", "--json"], None, vars).await;
        assert_exit(&result, 0, "inventory");
        assert_no_secret(&result, &["synthetic-"], "inventory");
        let payload: Value = serde_json::from_slice(&result.stdout).unwrap();
        for id in ["openai", "legacy"] {
            let row = auth_row(&payload, id);
            assert_eq!(row["stored"], true);
            assert_eq!(row["usable"], overridden && id == "openai");
        }
    }
    let connected = env
        .run_cli(&["auth", "list", "--connected", "--json"], None, &[])
        .await;
    assert_exit(&connected, 0, "connected");
    assert_no_secret(&connected, &["synthetic-"], "connected");
    let entries: Value = serde_json::from_slice(&connected.stdout).unwrap();
    let profiles = entries[0]["connections"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["label"], "Good");
    assert_eq!(profiles[0]["active"], false);
    let switch = env
        .run_cli(&["auth", "switch", "openai", "Good"], None, &[])
        .await;
    assert_exit(&switch, 0, "repair");
    assert_no_secret(&switch, &["synthetic-"], "repair");
    assert!(stdout_of(&switch).contains("Selected Good for openai."));
    let remove = env
        .run_cli(&["auth", "logout", "openai", "Away"], None, &[])
        .await;
    assert_exit(&remove, 0, "cleanup");
    assert_no_secret(&remove, &["synthetic-"], "cleanup");
    let saved = AuthStore::new(path).load().unwrap();
    assert_eq!(saved.providers["openai"].profile_names(), ["Good", "Home"]);
}

#[tokio::test]
async fn named_logins_preserve_legacy_keys_and_switch_without_printing_credentials() {
    let env = TestEnv::new();
    env.write_models();
    let secrets = [
        "single-key-secret",
        "named-key-secret",
        "rotated-key-secret",
        "env-key-secret",
    ];
    for (args, input) in [
        (&["auth", "set", "openai"][..], secrets[0]),
        (&["login", "openai", "--profile", "work"][..], secrets[1]),
        (&["auth", "set", "openai"][..], secrets[2]),
    ] {
        let result = env.run_cli(args, Some(input), &[]).await;
        assert_exit(&result, 0, "save key");
        assert_no_secret(&result, &secrets, "save key");
    }
    let saved = || load_auth_file(&env.auth_path()).unwrap();
    assert_eq!(saved().providers["openai"].api_key, secrets[2]);
    let disk = std::fs::read_to_string(env.auth_path()).unwrap();
    assert!(!disk.contains(secrets[1]));
    for secret in secrets {
        assert!(!format!("{:?}", saved()).contains(secret));
    }
    for args in [
        &["auth", "switch", "openai", "missing"][..],
        &["auth", "switch", "openai"],
        &["auth", "logout", "openai"],
        &["auth", "logout", "openai", "--profile", "work"],
        &["login", "openai", "--profile", "../invalid"],
    ] {
        let out = env.run_cli(args, Some(secrets[1]), &[]).await;
        assert_exit(&out, 1, "invalid selection");
        assert_no_secret(&out, &secrets, "rejected selection");
        assert_eq!(std::fs::read_to_string(env.auth_path()).unwrap(), disk);
    }
    let overrides = [("OPENAI_API_KEY", secrets[3])];
    let result = env
        .run_cli(&["auth", "switch", "openai", "default"], None, &overrides)
        .await;
    assert_exit(&result, 0, "select default");
    assert_no_secret(&result, &secrets, "select default");
    assert!(stdout_of(&result).contains("OPENAI_API_KEY"));
    assert_eq!(saved().providers["openai"].api_key, secrets[0]);
    let listed = env
        .run_cli(&["auth", "list", "--json"], None, &overrides)
        .await;
    assert_no_secret(&listed, &secrets, "profile inventory");
    let inventory: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let provider = inventory["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["provider"] == "openai")
        .unwrap();
    assert_eq!(provider["profiles"], serde_json::json!(["default", "work"]));
    assert_eq!(provider["source"], "env");
    let out = env
        .run_cli(
            &["auth", "logout", "openai", "--profile", "work"],
            None,
            &[],
        )
        .await;
    assert_exit(&out, 0, "remove inactive profile");
    assert_no_secret(&out, &secrets, "remove inactive");
    assert_eq!(saved().providers["openai"].profile_names(), vec!["default"]);
    assert_eq!(saved().providers["openai"].api_key, secrets[0]);
    assert!(!std::fs::read_to_string(env.auth_path())
        .unwrap()
        .contains(secrets[2]));
}

#[tokio::test]
async fn logout_targets_only_the_reviewed_profile_even_with_padded_provider_ids() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "personal", OPENAI_SECRET)
        .unwrap();
    store.save_profile("openai", "work", LEGACY_SECRET).unwrap();
    store.save_api_key("anthropic", ANTHROPIC_SECRET).unwrap();
    let overrides = [("OPENAI_API_KEY", ENV_OPENAI_SECRET)];
    let secrets = [
        OPENAI_SECRET,
        LEGACY_SECRET,
        ANTHROPIC_SECRET,
        ENV_OPENAI_SECRET,
    ];
    let disk = std::fs::read(env.auth_path()).unwrap();
    let pasted = " \topenai\u{3000}";
    for (args, code) in [
        (&["auth", "logout", pasted][..], 1),
        (&["auth", "logout", pasted, "missing"], 1),
        (&["auth", "logout", pasted, "work"], 1),
        (
            &[
                "auth",
                "logout",
                pasted,
                "personal",
                "--profile",
                "personal",
            ],
            2,
        ),
        (&["auth", "logout", "  "], 1),
    ] {
        let result = env.run_cli(args, None, &overrides).await;
        assert_exit(&result, code, "ambiguous logout");
        assert_no_secret(&result, &secrets, "ambiguous logout");
        assert!(std::fs::read(env.auth_path()).unwrap() == disk);
    }
    for args in [
        ["auth", "switch", pasted, "personal"],
        ["auth", "logout", pasted, "work"],
    ] {
        let result = env.run_cli(&args, None, &overrides).await;
        assert_exit(&result, 0, "select or remove one profile");
        assert_no_secret(&result, &secrets, "select or remove one profile");
        let out = stdout_of(&result);
        assert!(out.contains("OPENAI_API_KEY") && !out.contains(pasted));
    }
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["openai"].profile_names(), ["personal"]);
    assert!(saved.providers["openai"].api_key == OPENAI_SECRET);
    let logout = env
        .run_cli(&["auth", "logout", pasted], None, &overrides)
        .await;
    assert_exit(&logout, 0, "single remaining profile");
    assert_no_secret(&logout, &secrets, "single remaining profile");
    assert!(stdout_of(&logout).contains("OPENAI_API_KEY"));
    assert_eq!(store.load().unwrap().providers.len(), 1);
    assert!(store.load().unwrap().providers["anthropic"].api_key == ANTHROPIC_SECRET);
    let missing = env
        .run_cli(&["auth", "logout", pasted, "work"], None, &overrides)
        .await;
    assert_exit(&missing, 1, "environment only");
    assert_no_secret(&missing, &secrets, "environment only");
    assert!(stderr_of(&missing).contains("OPENAI_API_KEY"));
    assert!(!env.data_home.join("opencode-rs/opencode.db").exists());
}

#[tokio::test]
async fn account_selection_refuses_duplicate_normalized_ids_or_profile_names() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store.save_api_key("openai", OPENAI_SECRET).unwrap();
    for extra in [
        "[providers.' openai ']\napi_key='synthetic-extra'",
        "[providers.openai.inactive_profiles]\ndefault='synthetic-extra'",
    ] {
        let source = format!("[providers.openai]\napi_key='{OPENAI_SECRET}'\n{extra}\n");
        std::fs::write(env.auth_path(), &source).unwrap();
        for action in ["logout", "switch"] {
            let out = env
                .run_cli(&["auth", action, "openai", "default"], None, &[])
                .await;
            assert_exit(&out, 1, action);
            assert!(stderr_of(&out).contains("Ambiguous saved"));
            assert_no_secret(&out, &[OPENAI_SECRET, "synthetic-extra"], action);
            assert!(std::fs::read_to_string(env.auth_path()).unwrap() == source);
        }
    }
}

#[tokio::test]
async fn only_explicit_auth_remove_clears_all_saved_profiles() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "first", OPENAI_SECRET)
        .unwrap();
    store
        .save_profile("openai", "second", LEGACY_SECRET)
        .unwrap();
    let out = env
        .run_cli(&["auth", "remove", " openai "], None, &[])
        .await;
    assert_exit(&out, 0, "explicit removal");
    assert_no_secret(&out, &[OPENAI_SECRET, LEGACY_SECRET], "explicit removal");
    assert!(store.load().unwrap().providers.is_empty());
    assert_regular_store(&env.auth_path());
}

#[tokio::test]
async fn malformed_auth_file_never_echoes_a_line_containing_a_key() {
    let env = TestEnv::new();
    env.write_models();
    let path = env.auth_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bad = "[providers.openai]\napi_key = 'secret-value-in-malformed-toml\n";
    std::fs::write(&path, bad).unwrap();
    let out = env.run_cli(&["auth", "list", "--json"], None, &[]).await;
    assert_exit(&out, 1, "malformed credentials");
    assert_no_secret(
        &out,
        &["secret-value-in-malformed-toml"],
        "credential parser",
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), bad);
}

#[tokio::test]
async fn login_alias_help_method_choices_and_empty_input_are_consistent() {
    let env = TestEnv::new();
    env.write_models();
    for prefix in [&["login"][..], &["auth", "login"][..]] {
        let help = env
            .run_cli(&[prefix, &["--help"]].concat(), None, &[])
            .await;
        assert_exit(&help, 0, "login help");
        let text = stdout_of(&help);
        for flag in [
            "--profile",
            "--method",
            "api-key",
            "PROVIDER",
            "--answer",
            "action=current",
            "action=create",
            "action=replace",
        ] {
            assert!(text.contains(flag), "{text}");
        }
        let unknown = env
            .run_cli(
                &[prefix, &["openai", "--method", "unexpected"]].concat(),
                None,
                &[],
            )
            .await;
        assert_exit(&unknown, 2, "unknown login method");
        let text = stderr_of(&unknown);
        assert!(text.contains("unexpected") && text.contains("api-key") && text.contains("api,"));
        let blank = env
            .run_cli(
                &[prefix, &["openai", "--method", "api"]].concat(),
                Some(" \n"),
                &[],
            )
            .await;
        assert_exit(&blank, 1, "no piped key");
        assert!(stderr_of(&blank).contains("input was empty"));
        assert!(!env.auth_path().exists());
    }
    let missing = env
        .run_cli(&["auth", "switch", "openai", "nobody"], None, &[])
        .await;
    assert_exit(&missing, 1, "provider has no saved credentials");
    assert!(stderr_of(&missing).contains("No saved profiles"));
    assert!(!env.auth_path().exists());
}

#[tokio::test]
async fn exact_or_uniquely_folded_account_names_never_target_a_neighbor() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    let login = env
        .run_cli(
            &[
                "login",
                "OpenAI",
                "--profile",
                "Personal",
                "--method",
                "api",
            ],
            Some(OPENAI_SECRET),
            &[],
        )
        .await;
    assert_exit(&login, 0, "unique provider");
    assert_no_secret(&login, &[OPENAI_SECRET], "login");
    store.save_profile("openai", "Work", LEGACY_SECRET).unwrap();
    let switched = env
        .run_cli(&["auth", "switch", " OpenAI ", "personal"], None, &[])
        .await;
    assert_exit(&switched, 0, "unique profile");
    assert_eq!(
        store.load().unwrap().providers["openai"].active_profile(),
        "Personal"
    );
    let removed = env
        .run_cli(&["auth", "logout", "OPENAI", "wOrK"], None, &[])
        .await;
    assert_exit(&removed, 0, "unique profile removal");
    assert_eq!(
        store.load().unwrap().providers["openai"].profile_names(),
        ["Personal"]
    );
    store
        .save_profile("openai", "PERSONAL", LEGACY_SECRET)
        .unwrap();
    let disk = std::fs::read(env.auth_path()).unwrap();
    for args in [
        &["auth", "switch", "openai", "personal"][..],
        &["auth", "logout", "OpenAI", "personal"],
        &["auth", "remove", "OpenAI"],
    ] {
        let rejected = env.run_cli(args, None, &[]).await;
        assert_exit(&rejected, 1, "ambiguous or destructive command");
        assert_no_secret(
            &rejected,
            &[OPENAI_SECRET, LEGACY_SECRET],
            "profile spelling",
        );
        assert!(std::fs::read(env.auth_path()).unwrap() == disk);
    }
    store
        .save_profile("OpenAI", "work", ANTHROPIC_SECRET)
        .unwrap();
    let disk = std::fs::read(env.auth_path()).unwrap();
    for args in [
        ["auth", "switch", "OPENAI", "Personal"],
        ["auth", "logout", "OPENAI", "work"],
    ] {
        let out = env.run_cli(&args, None, &[]).await;
        assert_exit(&out, 1, "ambiguous provider");
        assert!(stderr_of(&out).contains("Ambiguous saved"));
        assert!(std::fs::read(env.auth_path()).unwrap() == disk);
    }
    let exact = env
        .run_cli(&["auth", "switch", "openai", "Personal"], None, &[])
        .await;
    assert_exit(&exact, 0, "exact profile");
    let saved = store.load().unwrap();
    assert!(saved.providers["openai"].api_key == OPENAI_SECRET);
    assert!(saved.providers["OpenAI"].api_key == ANTHROPIC_SECRET);
}

#[tokio::test]
async fn connected_inventory_groups_saved_profiles_and_the_effective_environment_binding() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "Personal", LEGACY_SECRET)
        .unwrap();
    store.save_profile("openai", "Work", OPENAI_SECRET).unwrap();
    store.save_api_key("legacy", ANTHROPIC_SECRET).unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    let vars = [
        ("OPENAI_API_KEY", ENV_OPENAI_SECRET),
        ("META_API_KEY", "  "),
        ("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET),
    ];
    let keys = [
        OPENAI_SECRET,
        LEGACY_SECRET,
        ANTHROPIC_SECRET,
        ENV_OPENAI_SECRET,
        ENV_META_ALIAS_SECRET,
    ];
    let output = env
        .run_cli(
            &["auth", "list", "--connected", "--format", "json"],
            None,
            &vars,
        )
        .await;
    assert_exit(&output, 0, "connected format");
    assert_no_secret(&output, &keys, "connected JSON");
    assert!(output.stderr.is_empty());
    let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        rows,
        serde_json::json!([
            {"id":"openai","name":"openai","available":true,"connections":[
                {"type":"credential","id":"Work","label":"Work","method":"key","selected":true,"active":false},
                {"type":"credential","id":"Personal","label":"Personal","method":"key","selected":false,"active":false},
                {"type":"env","name":"OPENAI_API_KEY","active":true}
            ]},
            {"id":"meta","name":"meta","available":true,"connections":[
                {"type":"env","name":"META_MODEL_API_KEY","active":true}
            ]},
            {"id":"legacy","name":"legacy","available":false,"connections":[
                {"type":"credential","id":"default","label":"default","method":"key","selected":true,"active":false}
            ]}
        ])
    );
    let alias = env
        .run_cli(&["auth", "list", "--json", "--connected"], None, &vars)
        .await;
    assert_exit(&alias, 0, "connected json");
    assert_eq!(alias.stdout, output.stdout);
    let human = env
        .run_cli(&["auth", "list", "--connected"], None, &vars)
        .await;
    assert_exit(&human, 0, "connected table");
    assert_no_secret(&human, &keys, "connected table");
    let table = stdout_of(&human);
    let lines: Vec<_> = table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        lines,
        [
            "PROVIDER ACCOUNT SOURCE STATUS",
            "openai Work stored selected, overridden",
            "openai Personal stored inactive",
            "openai OPENAI_API_KEY environment active",
            "meta META_MODEL_API_KEY environment active",
            "legacy default stored selected, unavailable",
        ]
    );
    let active = env
        .run_cli(
            &["auth", "list", "--connected", "--format", "default"],
            None,
            &[
                ("META_API_KEY", ENV_META_ALIAS_SECRET),
                ("META_MODEL_API_KEY", LEGACY_SECRET),
            ],
        )
        .await;
    assert_exit(&active, 0, "active profile");
    assert_no_secret(&active, &keys, "active profile");
    let table = stdout_of(&active);
    assert!(table.contains("selected, active") && table.contains("META_API_KEY"));
    assert!(!table.contains("META_MODEL_API_KEY") && !table.contains("OPENAI_API_KEY"));
    assert!(std::fs::read(env.auth_path()).unwrap() == before);
}

#[tokio::test]
async fn redirected_auth_tables_keep_their_columns_and_guidance_even_with_a_narrow_columns_hint() {
    let env = TestEnv::new();
    std::fs::write(&env.models_path,
        "[[providers]]\nid='openai'\nkind='openai_compat'\nbase_url='http://127.0.0.1:9/v1'\napi_key_env='OPENAI_API_KEY'\n"
    ).unwrap();
    AuthStore::new(env.auth_path())
        .save_profile("openai", "Work", OPENAI_SECRET)
        .unwrap();
    let vars = [("COLUMNS", "14")];
    let normal = env.run_cli(&["auth", "list"], None, &vars).await;
    let connected = env
        .run_cli(&["auth", "list", "--connected"], None, &vars)
        .await;
    for output in [&normal, &connected] {
        assert_exit(output, 0, "plain inventory");
        assert!(output.stderr.is_empty());
        assert_no_secret(output, &[OPENAI_SECRET], "plain inventory");
    }
    assert_eq!(stdout_of(&normal), format!(
        "PROVIDER  ENV VAR         STORED  ENV SET  USABLE  SOURCE\n\
        openai    OPENAI_API_KEY  yes     no       yes     auth.toml\n\n\
        openai saved profiles (selected first)  Work\n\n\
        Auth file: {}\n\
        Key values are never printed. Store one with `opencode-rs auth set <provider>`; remove a stored key with `opencode-rs auth remove <provider>` (environment variables are untouched).\n",
        env.auth_path().display()
    ));
    assert_eq!(
        stdout_of(&connected),
        "PROVIDER  ACCOUNT  SOURCE  STATUS\nopenai    Work     stored  selected, active\n"
    );
}

#[tokio::test]
async fn legacy_inventory_checks_every_displayed_name_before_text_or_json_output() {
    let env = TestEnv::new();
    env.write_models();
    let vars = [
        ("META_API_KEY", "synthetic-effective"),
        ("META_MODEL_API_KEY", "  synthetic-shadowed  "),
    ];
    let auth = env.auth_path();
    std::fs::create_dir_all(auth.parent().unwrap()).unwrap();
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    let normal = "[providers.openai]\napi_key='synthetic-current'\n[providers.openai.inactive_profiles]\nWork='synthetic-saved'\n";
    for extra in [
        "local-synthetic-current='synthetic-other'",
        "prefix-synthetic-effective='synthetic-other'",
        "prefix-synthetic-shadowed='synthetic-other'",
        "'not a profile'='synthetic-other'",
        "default='synthetic-other'",
        "sk-credential='synthetic-other'",
        "[providers.synthetic-saved]\napi_key='synthetic-other'",
        "[providers.'legacy\u{00ad}hidden']\napi_key='synthetic-other'",
        "[providers.legacy]\napi_key='META_MODEL_API_KEY'",
        "[providers.legacy]\napi_key='data-home'",
        "[providers.legacy]\napi_key='synthetic-other'\nactive_profile=' synthetic-padded '",
    ] {
        let source = format!("{normal}{extra}\n");
        std::fs::write(&auth, &source).unwrap();
        for flags in [&["auth", "list"][..], &["auth", "list", "--json"]] {
            let output = env.run_cli(flags, None, &vars).await;
            assert_exit(&output, 1, "private metadata");
            assert!(output.stdout.is_empty());
            assert_eq!(stderr_of(&output).trim_end(),
                "error: Cannot display connections. Check your local provider and account settings.");
        }
        assert!(std::fs::read_to_string(&auth).unwrap() == source);
    }

    std::fs::write(&auth, normal).unwrap();
    for binding in ["NOT A NAME", "invalid=binding", "HIDDEN\\u202eNAME"] {
        std::fs::write(&env.models_path, catalog.replace("OPENAI_API_KEY", binding)).unwrap();
        for flags in [&["auth", "list"][..], &["auth", "list", "--format", "json"]] {
            let output = env.run_cli(flags, None, &vars).await;
            assert_exit(&output, 1, "unsafe binding");
            assert!(output.stdout.is_empty());
            assert_eq!(stderr_of(&output).trim_end(),
                "error: Cannot display connections. Check your local provider and account settings.");
        }
    }
    std::fs::write(&env.models_path, catalog).unwrap();
    let output = env.run_cli(&["auth", "list", "--json"], None, &vars).await;
    assert_exit(&output, 0, "public metadata");
    assert_no_secret(&output, &["synthetic-"], "public names");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        auth_row(&payload, "openai")["profiles"],
        serde_json::json!(["default", "Work"])
    );
    assert_eq!(
        auth_row(&payload, "meta")["env_aliases"],
        serde_json::json!(["META_MODEL_API_KEY"])
    );
}

#[tokio::test]
async fn account_receipts_and_missing_names_do_not_echo_shadowed_environment_values() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    let hidden = "synthetic-hidden";
    let vars = [
        ("META_API_KEY", ENV_OPENAI_SECRET),
        ("META_MODEL_API_KEY", hidden),
    ];
    store.save_profile("openai", hidden, OPENAI_SECRET).unwrap();
    store
        .save_profile("openai", "visible", LEGACY_SECRET)
        .unwrap();
    for args in [
        ["auth", "switch", "openai", hidden],
        ["auth", "switch", "openai", "visible"],
        ["auth", "logout", "openai", hidden],
    ] {
        let output = env.run_cli(&args, None, &vars).await;
        assert_exit(&output, 0, "named action");
        assert_no_secret(
            &output,
            &[hidden, ENV_OPENAI_SECRET, OPENAI_SECRET, LEGACY_SECRET],
            "named action",
        );
    }
    assert_eq!(
        store.load().unwrap().providers["openai"].profile_names(),
        ["visible"]
    );
    let before = std::fs::read(env.auth_path()).unwrap();
    for action in ["remove", "set"] {
        let output = env.run_cli(&["auth", action, hidden], None, &vars).await;
        assert_exit(&output, 1, "unknown provider");
        assert_no_secret(&output, &[hidden, ENV_OPENAI_SECRET], "unknown provider");
    }
    assert!(std::fs::read(env.auth_path()).unwrap() == before);
}

#[tokio::test]
async fn account_visibility_hides_unlisted_values_without_activating_provider_bindings() {
    let env = TestEnv::new();
    env.write_models();
    let models = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(
        &env.models_path,
        models.replace("OPENAI_API_KEY", "TEST_EFFECTIVE_KEY"),
    )
    .unwrap();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "NorthField", OPENAI_SECRET)
        .unwrap();
    store.save_profile("openai", "Work", LEGACY_SECRET).unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    let args = ["auth", "list", "--connected", "--json"];
    for variable in ["UNLISTED_API_KEY", "OPENAI_API_KEY", "Custom_api_key"] {
        let hidden = env
            .run_cli(&args, None, &[(variable, "  NorthField ")])
            .await;
        assert_no_secret(
            &hidden,
            &["NorthField", OPENAI_SECRET, LEGACY_SECRET],
            "private inactive profile",
        );
        assert_exit(&hidden, 1, "private inactive profile");
        assert!(hidden.stdout.is_empty());
        assert!(stderr_of(&hidden).contains("Cannot display connections"));

        let safe = env.run_cli(&args, None, &[(variable, "SouthField")]).await;
        assert_exit(&safe, 0, "unrelated setting");
        assert_no_secret(
            &safe,
            &["SouthField", OPENAI_SECRET, LEGACY_SECRET],
            "unrelated setting",
        );
        let rows: Value = serde_json::from_slice(&safe.stdout).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], "openai");
        assert_eq!(rows[0]["connections"].as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["connections"][0]["id"], "Work");
        assert_eq!(rows[0]["connections"][0]["active"], true);
        assert_eq!(rows[0]["connections"][1]["active"], false);
    }
    assert!(std::fs::read(env.auth_path()).unwrap() == before);
    assert!(!env.oauth_store_path().exists());
}

#[tokio::test]
async fn account_visibility_keeps_broken_catalog_logout_private_and_local() {
    let env = TestEnv::new();
    std::fs::write(&env.models_path, "[broken 'unreadable'").unwrap();
    let store = AuthStore::new(env.auth_path());
    let provider = "ValleyRoute";
    let label = "EchoHill";
    store.save_profile(provider, label, OPENAI_SECRET).unwrap();
    store
        .save_profile(provider, "Other", LEGACY_SECRET)
        .unwrap();
    let removed = env
        .run_cli(
            &["auth", "logout", provider, "--profile", label],
            None,
            &[
                ("UNLISTED_API_KEY", label),
                ("CUSTOM_CATALOG_KEY", provider),
            ],
        )
        .await;
    assert_exit(&removed, 0, "named logout remains available");
    assert_no_secret(
        &removed,
        &[provider, label, OPENAI_SECRET, LEGACY_SECRET, "unreadable"],
        "broken catalog sign-out",
    );
    assert_eq!(stdout_of(&removed).trim(), "Removed saved profile.");
    let current = store.load().unwrap();
    assert!(current.providers[provider].api_key == LEGACY_SECRET);
    assert_eq!(current.providers[provider].profile_names(), ["Other"]);
    assert!(!env.oauth_store_path().exists());
}

#[tokio::test]
async fn account_visibility_rejects_new_names_matching_an_unlisted_key() {
    let env = TestEnv::new();
    env.write_models();
    let args = [
        "auth",
        "login",
        "openai",
        "--method",
        "key",
        "--profile",
        "WorkHillSide",
    ];
    let denied = env
        .run_cli(
            &args,
            Some(OPENAI_SECRET),
            &[("UNLISTED_API_KEY", " HillSide ")],
        )
        .await;
    assert_no_secret(&denied, &["HillSide", OPENAI_SECRET], "private profile");
    assert_exit(&denied, 1, "private profile");
    assert!(stderr_of(&denied).contains("Choose a public profile name"));
    assert!(!env.auth_path().exists() && !env.oauth_store_path().exists());
}

#[tokio::test]
async fn connected_inventory_omits_empty_accounts_and_refuses_unsafe_identity_before_output() {
    let env = TestEnv::new();
    env.write_models();
    let empty = env
        .run_cli(&["auth", "list", "--connected"], None, &[])
        .await;
    assert_exit(&empty, 0, "empty inventory");
    assert_eq!(stdout_of(&empty).trim(), "No authenticated providers.");
    assert!(!env.auth_path().exists());
    std::fs::create_dir_all(env.auth_path().parent().unwrap()).unwrap();
    let blank =
        "[providers.openai]\napi_key='  '\n[providers.openai.inactive_profiles]\nEmpty='  '\n";
    std::fs::write(env.auth_path(), blank).unwrap();
    let args = ["auth", "list", "--connected", "--json"];
    let empty = env.run_cli(&args, None, &[("OPENAI_API_KEY", " ")]).await;
    assert_exit(&empty, 0, "blank keys");
    assert_eq!(stdout_of(&empty).trim(), "[]");
    std::fs::write(env.auth_path(), format!("{blank}Team='synthetic-team'\n")).unwrap();
    let inactive = env.run_cli(&args, None, &[]).await;
    assert_exit(&inactive, 0, "inactive key");
    assert_no_secret(&inactive, &["synthetic-team"], "inactive");
    let rows: Value = serde_json::from_slice(&inactive.stdout).unwrap();
    assert_eq!(
        rows[0]["connections"],
        serde_json::json!([
            {"type":"credential","id":"Team","label":"Team","method":"key","active":false,"selected":false}
        ])
    );
    for entry in [
        "[providers.\"bad\\u202ename\"]\napi_key='synthetic-key'",
        "[providers.\"bad\\nname\"]\napi_key='synthetic-key'",
        "[providers.synthetic-env]\napi_key='synthetic-key'",
        "[providers.synthetic-saved]\napi_key='synthetic-key'",
        "[providers.\"sk-sensitive\"]\napi_key='synthetic-key'",
    ] {
        let source=format!("[providers.openai]\napi_key='synthetic-work'\n[providers.openai.inactive_profiles]\nOther='synthetic-saved'\n{entry}\n");
        std::fs::write(env.auth_path(), &source).unwrap();
        for flags in [&args[..], &args[..3]] {
            let out = env
                .run_cli(flags, None, &[("META_API_KEY", "synthetic-env")])
                .await;
            assert_exit(&out, 1, "unsafe identity");
            assert!(out.stdout.is_empty());
            assert!(stderr_of(&out).contains("Cannot display connections"));
            assert_no_secret(
                &out,
                &["synthetic-", "sensitive", "bad"],
                "private diagnostics",
            );
            assert!(std::fs::read_to_string(env.auth_path()).unwrap() == source);
        }
    }
}

#[tokio::test]
async fn connected_inventory_keeps_gateway_bindings_separate_and_format_flags_exclusive() {
    let env = TestEnv::new();
    env.write_models();
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("META_API_KEY", "TEST_PRIVATE_GATEWAY_KEY");
    std::fs::write(&env.models_path, catalog).unwrap();
    let overrides = [
        ("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET),
        ("TEST_PRIVATE_GATEWAY_KEY", " "),
    ];
    let args = ["auth", "list", "--connected", "--json"];
    let empty = env.run_cli(&args, None, &overrides).await;
    assert_exit(&empty, 0, "custom provider with unrelated alias");
    assert_eq!(stdout_of(&empty).trim(), "[]");
    let store = AuthStore::new(env.auth_path());
    store.save_api_key("meta", LEGACY_SECRET).unwrap();
    let saved = env.run_cli(&args, None, &overrides).await;
    assert_exit(&saved, 0, "gateway with stored account");
    assert_no_secret(
        &saved,
        &[ENV_META_ALIAS_SECRET, LEGACY_SECRET],
        "custom provider",
    );
    let rows: Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(
        rows[0]["connections"],
        serde_json::json!([
            {"type":"credential","id":"default","label":"default","method":"key","selected":true,"active":true}
        ])
    );
    let mixed = env
        .run_cli(
            &[
                "auth",
                "list",
                "--connected",
                "--json",
                "--format",
                "default",
            ],
            None,
            &overrides,
        )
        .await;
    assert_exit(&mixed, 2, "format conflict");
    assert!(mixed.stdout.is_empty());
    assert_no_secret(
        &mixed,
        &[ENV_META_ALIAS_SECRET, LEGACY_SECRET],
        "custom provider conflict",
    );
}

#[tokio::test]
async fn login_unsupported_method_exits_before_waiting_for_a_key_or_touching_saved_accounts() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store.save_profile("openai", "Work", OPENAI_SECRET).unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    for prefix in [&["auth", "login"][..], &["login"][..]] {
        let mut child = env
            .command(&[prefix, &["openai", "--method", "nope"]].concat())
            .env("OPENAI_API_KEY", ENV_OPENAI_SECRET)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let writer = child.stdin.take().unwrap();
        let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .expect("unsupported login method must exit with stdin still open")
            .unwrap();
        drop(writer);
        assert_exit(&output, 2, "unsupported login method");
        assert!(output.stdout.is_empty());
        assert_no_secret(&output, &[OPENAI_SECRET, ENV_OPENAI_SECRET], "method");
        let error = stderr_of(&output);
        assert!(error.contains("nope") && error.contains("--method"));
        assert!(error.contains("possible values: api, api-key"));
        assert!(!error.contains("API key for provider") && !error.contains("Work"));
        assert!(std::fs::read(env.auth_path()).unwrap() == before);
        assert!(!env.oauth_store_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
}

#[tokio::test]
async fn login_shortcut_help_matches_auth_login_options_without_loading_private_configuration() {
    let env = TestEnv::new();
    env.write_global_config("private-config-sentinel [");
    let mut descriptions = Vec::new();
    for (args, usage) in [
        (&["login", "--help"][..], " login [OPTIONS] [PROVIDER]"),
        (
            &["auth", "login", "--help"],
            " auth login [OPTIONS] [PROVIDER]",
        ),
    ] {
        let output = env
            .run_cli(args, None, &[("OPENAI_API_KEY", ENV_OPENAI_SECRET)])
            .await;
        assert_exit(&output, 0, "login help");
        assert!(output.stderr.is_empty());
        assert_no_secret(
            &output,
            &[ENV_OPENAI_SECRET, "private-config-sentinel"],
            "help",
        );
        let text = stdout_of(&output);
        let line = text
            .lines()
            .find(|line| line.starts_with("Usage: "))
            .unwrap();
        let path = line.strip_prefix("Usage: opencode-rs").unwrap();
        assert_eq!(path.strip_prefix(".exe").unwrap_or(path), usage);
        let (_, arguments) = text.split_once("Arguments:").unwrap();
        for field in [
            "[PROVIDER]",
            "--profile <PROFILE>",
            "--method <METHOD>",
            "api, api-key",
            "api, api-key, env",
            "api, api-key, env, profile",
            "browse",
            "global MCP",
            "guided login",
            "offline",
            "takes precedence",
        ] {
            assert!(arguments.contains(field), "absent from login help: {field}");
        }
        descriptions.push(arguments.to_owned());
    }
    assert_eq!(descriptions[0], descriptions[1]);
    assert_eq!(
        std::fs::read_to_string(env.config_home.join("opencode-rs/config.toml")).unwrap(),
        "private-config-sentinel ["
    );
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn switching_a_provider_without_profiles_preserves_other_accounts_and_environment() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("anthropic", "private-neighbor", ANTHROPIC_SECRET)
        .unwrap();
    let saved = std::fs::read(env.auth_path()).unwrap();
    let output = env
        .run_cli(
            &["auth", "switch", "openai", "private-neighbor"],
            None,
            &[("OPENAI_API_KEY", ENV_OPENAI_SECRET)],
        )
        .await;
    assert_exit(&output, 1, "no profile for the selected provider");
    assert!(output.stdout.is_empty());
    assert_no_secret(
        &output,
        &[ANTHROPIC_SECRET, ENV_OPENAI_SECRET, "private-neighbor"],
        "switch",
    );
    assert_eq!(
        stderr_of(&output).trim(),
        "error: No saved profiles for that provider."
    );
    assert!(std::fs::read(env.auth_path()).unwrap() == saved);
    assert!(!env.oauth_store_path().exists());
    assert!(!env.data_home.join("opencode-rs/opencode.db").exists());
}

#[tokio::test]
async fn login_answers_create_replace_and_rotate_only_the_reviewed_profile() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store.save_api_key("openai", LEGACY_SECRET).unwrap();
    store.save_api_key("anthropic", ANTHROPIC_SECRET).unwrap();
    let label = "Q".repeat(64);
    let named = format!("profile={label}");
    for (args, key, expected) in [
        (
            &[
                "login",
                "openai",
                "--answer",
                &named,
                "--answer",
                "action=create",
            ][..],
            "synthetic-new",
            label.as_str(),
        ),
        (
            &[
                "auth",
                "login",
                "OpenAI",
                "--method",
                "api-key",
                "--answer=action=current",
            ],
            "synthetic-rotated",
            label.as_str(),
        ),
        (
            &[
                "auth",
                "login",
                "openai",
                "--method",
                "api",
                "--answer",
                "action=replace",
                "--answer",
                "profile=default",
            ],
            "synthetic-replaced",
            "default",
        ),
    ] {
        let output = env
            .run_cli(
                &[args, &["--log-level", "debug"]].concat(),
                Some(key),
                &[("OPENAI_API_KEY", ENV_OPENAI_SECRET)],
            )
            .await;
        assert_exit(&output, 0, "reviewed profile");
        assert_no_secret(
            &output,
            &[&label, key, "default", ENV_OPENAI_SECRET],
            "reviewed profile",
        );
        assert!(output.stderr.is_empty());
        let saved = store.load().unwrap();
        assert_eq!(saved.providers.len(), 2);
        let entry = &saved.providers["openai"];
        assert_eq!(entry.active_profile(), expected);
        assert!(entry.api_key == key);
        assert_eq!(entry.profile_names().len(), 2);
        assert!(saved.providers["anthropic"].api_key == ANTHROPIC_SECRET);
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    store.switch_profile("openai", &label).unwrap();
    assert!(store.load().unwrap().providers["openai"].api_key == "synthetic-rotated");
}

async fn reject_form_before_input(env: &TestEnv, args: &[&str], status: i32, reason: &str) {
    let before = std::fs::read(env.auth_path()).ok();
    let mut child = env
        .command(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let writer = child.stdin.take().unwrap();
    let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("rejected form must exit with stdin still open")
        .unwrap();
    drop(writer);
    assert_exit(&output, status, "review login");
    assert!(output.stdout.is_empty());
    assert!(
        stderr_of(&output).contains(reason),
        "{}",
        stderr_of(&output)
    );
    assert!(!stderr_of(&output).contains("API key for provider"));
    assert_no_secret(
        &output,
        &["PrivateCase", "HIDDEN", OPENAI_SECRET],
        "rejected login",
    );
    assert!(std::fs::read(env.auth_path()).ok() == before);
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn login_answers_reject_malformed_hidden_or_missing_fields_before_any_secret_read() {
    let env = TestEnv::new();
    env.write_models();
    let over = format!("profile={}", "Q".repeat(65));
    for (fields, reason) in [
        (&["=HIDDEN"][..], "FIELD=VALUE"),
        (&["HIDDEN"], "FIELD=VALUE"),
        (&["-HIDDEN"], "FIELD=VALUE"),
        (&["api_key=HIDDEN"], "Unknown login field"),
        (&["url=HIDDEN"], "Unknown login field"),
        (&["action=HIDDEN"], "Choose action="),
        (&["profile=HIDDEN"], "Supply --answer action="),
        (&["action=create"], "Supply --answer profile="),
        (&["action=current"], "No saved profile"),
        (&["action=replace", "profile=HIDDEN"], "No saved profile"),
        (&["action=current", "profile=HIDDEN"], "inactive"),
        (&["profile=HIDDEN", "profile=HIDDEN"], "only once"),
        (&["action=create", "action=replace"], "only once"),
        (&["action=create", &over], "too long"),
        (
            &["action=create", "profile=HIDDEN", "action=create"],
            "at most",
        ),
        (&["action=create", "profile=${HIDDEN}"], "profile name"),
        (&["action=create", "profile="], "profile name"),
    ] {
        let mut args = vec!["auth", "login", "openai"];
        for field in fields {
            args.extend(["--answer", field]);
        }
        reject_form_before_input(&env, &args, 1, reason).await;
    }
    reject_form_before_input(
        &env,
        &[
            "login",
            "openai",
            "--profile",
            "PrivateCase",
            "--answer",
            "profile=HIDDEN",
        ],
        2,
        "--profile",
    )
    .await;
    reject_form_before_input(
        &env,
        &["login", "--answer", "action=current"],
        1,
        "provider ID",
    )
    .await;
    assert!(!env.data_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn login_answers_never_upsert_or_target_ambiguous_private_or_stale_names() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "PrivateCase", OPENAI_SECRET)
        .unwrap();
    store
        .save_profile("anthropic", "previous", "HIDDEN")
        .unwrap();
    store
        .save_profile("anthropic", "current", ANTHROPIC_SECRET)
        .unwrap();
    for (action, profile, error) in [
        ("action=create", "profile=PrivateCase", "already in use"),
        ("action=create", "profile=privatecase", "already in use"),
        ("action=replace", "profile=privatecase", "exact saved"),
        ("action=replace", "profile=Absent", "exact saved"),
        ("action=create", "profile=xHIDDENx", "public profile name"),
    ] {
        reject_form_before_input(
            &env,
            &["login", "openai", "--answer", action, "--answer", profile],
            1,
            error,
        )
        .await;
    }
    let before = store.load().unwrap();
    let collision = env
        .run_cli(
            &[
                "login",
                "openai",
                "--answer",
                "action=create",
                "--answer",
                "profile=NewLabel",
            ],
            Some("NewLabel"),
            &[],
        )
        .await;
    assert_exit(&collision, 1, "key matches profile");
    assert_no_secret(&collision, &["NewLabel"], "key matches profile");
    assert_eq!(store.load().unwrap(), before);

    store
        .save_profile("openai", "privatecase", LEGACY_SECRET)
        .unwrap();
    reject_form_before_input(
        &env,
        &["login", "openai", "--answer", "action=current"],
        1,
        "Ambiguous saved profile",
    )
    .await;
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(
        &env.models_path,
        catalog.replace("id = \"meta\"", "id = \"openai\""),
    )
    .unwrap();
    reject_form_before_input(
        &env,
        &[
            "login",
            "openai",
            "--answer",
            "action=create",
            "--answer",
            "profile=NewLabel",
        ],
        1,
        "Ambiguous saved name",
    )
    .await;
}

const ENV_PRESENT: &str = "An environment key is set. No provider request was made.";
const ENV_ABSENT: &str = "error: No nonblank environment key is set for this provider.";
const ENV_PROVIDER: &str = "error: Supply an exact, unique catalog provider ID with --method env.";
const ENV_CATALOG: &str =
    "error: The local model catalog or key variable is invalid or unavailable.";

async fn offline_login(command: &mut TokioCommand, expected: &str) {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let open = child.stdin.take().unwrap();
    let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("offline login must exit with the input writer held open")
        .unwrap();
    drop(open);
    let success = expected == ENV_PRESENT;
    assert_exit(&output, if success { 0 } else { 1 }, "offline login");
    assert_no_secret(
        &output,
        &[
            OPENAI_SECRET,
            ENV_OPENAI_SECRET,
            ENV_META_ALIAS_SECRET,
            LEGACY_SECRET,
            "HIDDEN",
        ],
        "offline login",
    );
    let answer = format!("{expected}\n");
    if success {
        assert_eq!(stdout_of(&output), answer);
        assert!(output.stderr.is_empty());
    } else {
        assert!(output.stdout.is_empty());
        assert_eq!(stderr_of(&output), answer);
    }
}

#[tokio::test]
async fn guided_profile_login_requires_a_terminal_and_accepts_no_presupplied_fields() {
    let env = TestEnv::new();
    env.write_global_config("HIDDEN invalid [");
    for prefix in [&["login"][..], &["auth", "login"][..]] {
        for target in [&[][..], &["openai"][..]] {
            let args = [prefix, target, &["--method=profile"]].concat();
            offline_login(
                &mut env.command(&args),
                "error: Use --method profile in a terminal. For scripts, use --answer with an action and profile.",
            )
            .await;
        }
        for fields in [
            ["--answer", "action=create"],
            ["--answer", "profile=HIDDEN"],
            ["--answer", "region=[]"],
            ["--answer", "region=\"west\""],
            ["--answer", "team=HIDDEN"],
            ["--profile", "HIDDEN"],
        ] {
            let args = [prefix, &["openai", "--method", "profile"], &fields].concat();
            offline_login(
                &mut env.command(&args),
                "error: Omit --profile and --answer with --method profile.",
            )
            .await;
        }
        for value in [
            "region=[]",
            "region=\"west\"",
            "team=HIDDEN",
            "hidden=HIDDEN",
        ] {
            let args = [prefix, &["openai", "--answer", value]].concat();
            offline_login(
                &mut env.command(&args),
                "error: Unknown login field. Use only action and profile.",
            )
            .await;
        }
    }
    assert!(!env.auth_path().exists() && !env.oauth_store_path().exists());
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn login_profile_labels_reject_bound_values_and_private_names_before_key_input() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    for label in ["team-token", "xNorthAreax", "xSouthAreax", "xOlderAreax"] {
        if label == "xOlderAreax" {
            store.save_profile("other", "old", "OlderArea").unwrap();
            store.save_profile("other", "new", "LatestArea").unwrap();
        }
        let before = std::fs::read(env.auth_path()).ok();
        let answer = format!("profile={label}");
        for args in [
            &["login", "openai", "--profile", label][..],
            &[
                "auth",
                "login",
                "openai",
                "--answer",
                "action=create",
                "--answer",
                &answer,
            ],
        ] {
            let mut cmd = env.command(args);
            cmd.env("META_API_KEY", "NorthArea")
                .env("META_MODEL_API_KEY", " SouthArea ");
            offline_login(
                &mut cmd,
                "error: Choose a public profile name without credential material.",
            )
            .await;
            assert!(std::fs::read(env.auth_path()).ok() == before);
        }
    }
    assert!(!env.state_home.join("opencode-rs").exists());

    let before = std::fs::read(env.auth_path()).unwrap();
    let mut explicit = env.command(&[
        "auth",
        "login",
        "openai",
        "--profile",
        "xOlderAreax",
        "--log-level=debug",
    ]);
    offline_login(
        &mut explicit,
        "error: Choose a public profile name without credential material.",
    )
    .await;
    let log = std::fs::read_to_string(env.state_home.join("opencode-rs/debug.log")).unwrap();
    assert!(!log.contains("OlderArea") && !log.contains("LatestArea"));
    assert!(std::fs::read(env.auth_path()).unwrap() == before);
}

#[tokio::test]
async fn login_profile_labels_never_store_a_new_key_or_break_account_listing() {
    let env = TestEnv::new();
    env.write_models();
    let name = "TeamLake";
    let create = ["login", "openai", "--profile", name];
    let first = env.run_cli(&create, Some(" Lake "), &[]).await;
    assert_exit(&first, 1, "first login");
    assert!(!env.auth_path().exists());
    assert_no_secret(&first, &["Lake"], "first login");

    let saved = env.run_cli(&create, Some(OPENAI_SECRET), &[]).await;
    assert_exit(&saved, 0, "save profile");
    let before = std::fs::read(env.auth_path()).unwrap();
    for args in [
        &create[..],
        &["auth", "login", "openai", "--answer", "action=current"],
        &[
            "login",
            "openai",
            "--answer",
            "action=replace",
            "--answer",
            "profile=TeamLake",
        ],
    ] {
        let output = env.run_cli(args, Some("Lake"), &[]).await;
        assert_exit(&output, 1, "key overlaps the profile name");
        assert!(output.stdout.is_empty());
        assert_eq!(
            stderr_of(&output),
            "error: Choose a profile name that does not contain the key.\n"
        );
        assert!(std::fs::read(env.auth_path()).unwrap() == before);
    }
    for args in [
        &["auth", "list", "--json"][..],
        &["auth", "list", "--json", "--connected"],
    ] {
        let output = env.run_cli(args, None, &[]).await;
        assert_exit(&output, 0, "profile remains visible");
        assert_no_secret(&output, &[OPENAI_SECRET], "profile remains visible");
        let reports: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(reports.to_string().contains(name));
    }
}

#[tokio::test]
async fn login_environment_is_offline_and_uses_no_input_or_persistent_roots() {
    let env = TestEnv::new();
    env.write_models();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let models = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace("127.0.0.1:9", &listener.local_addr().unwrap().to_string());
    std::fs::write(&env.models_path, &models).unwrap();
    std::fs::write(env.workspace.join("opencode.toml"), "malformed HIDDEN [").unwrap();
    let absent = env._root.path().join("no-settings");
    for prefix in [&["login"][..], &["auth", "login"][..]] {
        let mut command = env.command(
            &[
                prefix,
                &["openai", "--method", "env", "--log-level", "debug"],
            ]
            .concat(),
        );
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "HOME",
            "USERPROFILE",
        ] {
            command.env(key, &absent);
        }
        offline_login(
            command.env("OPENAI_API_KEY", format!("  {ENV_OPENAI_SECRET}  ")),
            ENV_PRESENT,
        )
        .await;
        offline_login(command.env("OPENAI_API_KEY", "\t \n"), ENV_ABSENT).await;
        offline_login(command.env_remove("OPENAI_API_KEY"), ENV_ABSENT).await;
        assert!(!absent.exists());
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(std::fs::read_to_string(env.models_path).unwrap(), models);
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn login_environment_requires_one_exact_provider_and_never_uses_profile_answers_or_keys() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "HIDDEN", OPENAI_SECRET)
        .unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    let incompatible = "error: Omit --profile and --answer with --method env.";
    for (args, expected) in [
        (&["login", "--method", "env"][..], ENV_PROVIDER),
        (
            &["auth", "login", "--method", "env", "OpenAI"],
            ENV_PROVIDER,
        ),
        (&["login", " openai", "--method", "env"], ENV_PROVIDER),
        (&["login", "HIDDEN", "--method=env"], ENV_PROVIDER),
        (
            &[
                "auth",
                "login",
                "openai",
                "--method=env",
                "--profile",
                "HIDDEN",
            ],
            incompatible,
        ),
        (
            &[
                "login",
                "openai",
                "--answer=action=current",
                "--method",
                "env",
            ],
            incompatible,
        ),
        (
            &[
                "auth",
                "login",
                "openai",
                "--method=env",
                "--answer=region=HIDDEN",
            ],
            incompatible,
        ),
    ] {
        offline_login(
            env.command(args).env("OPENAI_API_KEY", ENV_OPENAI_SECRET),
            expected,
        )
        .await;
    }
    let args = ["login", "openai", "--method=env"];
    offline_login(&mut env.command(&args), ENV_ABSENT).await;
    assert_eq!(std::fs::read(env.auth_path()).unwrap(), before);
    std::fs::write(env.auth_path(), "HIDDEN [").unwrap();
    env.write_global_config("HIDDEN [");
    offline_login(
        env.command(&args).env("OPENAI_API_KEY", ENV_OPENAI_SECRET),
        ENV_PRESENT,
    )
    .await;
    offline_login(&mut env.command(&args), ENV_ABSENT).await;
    assert_eq!(
        std::fs::read_to_string(env.auth_path()).unwrap(),
        "HIDDEN ["
    );
    assert!(!env.state_home.join("opencode-rs").exists());
    let models = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&env.models_path, format!("{models}\n[[providers]]\nid='openai'\nkind='openai_compat'\nbase_url='HIDDEN'\napi_key_env='HIDDEN'\n")).unwrap();
    offline_login(
        env.command(&args).env("OPENAI_API_KEY", ENV_OPENAI_SECRET),
        ENV_PROVIDER,
    )
    .await;
}

#[tokio::test]
async fn login_environment_obeys_only_the_effective_adapter_and_variable_aliases() {
    let env = TestEnv::new();
    let mut google = env.command(&["auth", "login", "google", "--method=env"]);
    google
        .env_remove("OPENCODE_RS_MODELS")
        .env("GOOGLE_API_KEY", ENV_META_ALIAS_SECRET)
        .env("GEMINI_API_KEY", " ");
    offline_login(&mut google, ENV_PRESENT).await;
    let mut meta = env.command(&["login", "meta", "--method=env"]);
    meta.env_remove("OPENCODE_RS_MODELS")
        .env("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET)
        .env_remove("TEST_GATEWAY_KEY");
    offline_login(&mut meta, ENV_PRESENT).await;
    assert!(!env.config_home.join("opencode-rs").exists());
    env.write_models();
    let models = std::fs::read_to_string(&env.models_path).unwrap();
    let overlay = env.config_home.join("opencode-rs/models.toml");
    std::fs::create_dir_all(overlay.parent().unwrap()).unwrap();
    std::fs::write(&overlay, models.replace("META_API_KEY", "TEST_GATEWAY_KEY")).unwrap();
    offline_login(&mut meta, ENV_ABSENT).await;
    offline_login(meta.env("TEST_GATEWAY_KEY", ENV_OPENAI_SECRET), ENV_PRESENT).await;
    std::fs::write(&overlay, models.replace("openai_compat", "anthropic")).unwrap();
    offline_login(&mut meta, ENV_ABSENT).await;
    offline_login(
        meta.env("OPENCODE_RS_MODELS", &env.models_path),
        ENV_PRESENT,
    )
    .await;
    assert!(!env.data_home.join("opencode-rs").exists());
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn login_environment_refuses_invalid_bindings_and_unsafe_catalog_input_without_echoing_it() {
    let env = TestEnv::new();
    env.write_models();
    let text = std::fs::read_to_string(&env.models_path).unwrap();
    let mut command = env.command(&["login", "openai", "--method", "env"]);
    command.env("OPENAI_API_KEY", ENV_OPENAI_SECRET);
    for value in ["", "1KEY", "HIDDEN NAME", "HIDDEN=KEY", "HIDDEN\\u0000KEY"] {
        std::fs::write(&env.models_path, text.replace("OPENAI_API_KEY", value)).unwrap();
        offline_login(&mut command, ENV_CATALOG).await;
    }
    std::fs::write(&env.models_path, "HIDDEN invalid [").unwrap();
    offline_login(&mut command, ENV_CATALOG).await;
    std::fs::create_dir_all(env.auth_path().parent().unwrap()).unwrap();
    std::fs::write(env.auth_path(), &text).unwrap();
    offline_login(
        command.env("OPENCODE_RS_MODELS", env.auth_path()),
        ENV_CATALOG,
    )
    .await;
    assert_eq!(std::fs::read_to_string(env.auth_path()).unwrap(), text);
    let alias = env._root.path().join("linked-models.toml");
    std::fs::hard_link(env.auth_path(), &alias).unwrap();
    offline_login(command.env("OPENCODE_RS_MODELS", alias), ENV_CATALOG).await;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        offline_login(command.env("OPENCODE_RS_MODELS", "/dev/stdin"), ENV_CATALOG).await;
        std::fs::write(&env.models_path, &text).unwrap();
        offline_login(
            command
                .env("OPENCODE_RS_MODELS", &env.models_path)
                .env("OPENAI_API_KEY", std::ffi::OsString::from_vec(vec![0x80])),
            ENV_ABSENT,
        )
        .await;
    }
    assert!(!env.state_home.join("opencode-rs").exists());
}

#[tokio::test]
async fn scripted_key_save_keeps_the_same_receipt_with_or_without_an_environment_override() {
    let env = TestEnv::new();
    env.write_models();
    let command = ["login", "meta", "--profile", "work"];
    let plain = env.run_cli(&command, Some(LEGACY_SECRET), &[]).await;
    let overridden = env
        .run_cli(
            &command,
            Some(OPENAI_SECRET),
            &[("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET)],
        )
        .await;
    for output in [&plain, &overridden] {
        assert_exit(output, 0, "scripted login");
        assert!(output.stderr.is_empty());
        assert!(!stdout_of(output).contains("META_MODEL_API_KEY"));
        assert_no_secret(
            output,
            &[LEGACY_SECRET, OPENAI_SECRET, ENV_META_ALIAS_SECRET],
            "scripted login",
        );
    }
    assert_eq!(overridden.stdout, plain.stdout);
    let saved = load_auth_file(&env.auth_path()).unwrap();
    assert_eq!(saved.providers["meta"].active_profile(), "work");
    assert_eq!(saved.providers["meta"].api_key, OPENAI_SECRET);
}

#[tokio::test]
async fn login_environment_handles_a_closed_consumer_and_keeps_api_saves_as_fallbacks() {
    let env = TestEnv::new();
    env.write_models();
    for present in [true, false] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = env
            .command(&["auth", "login", "openai", "--method=env"])
            .env(
                "OPENAI_API_KEY",
                if present { ENV_OPENAI_SECRET } else { "" },
            )
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
        assert_exit(&output, if present { 0 } else { 1 }, "closed consumer");
        assert_eq!(
            stderr_of(&output).trim(),
            if present { "" } else { ENV_ABSENT }
        );
    }
    assert!(!env.auth_path().exists());
    assert!(!env.state_home.join("opencode-rs").exists());
    let vars = [("OPENAI_API_KEY", ENV_OPENAI_SECRET)];
    let written = env
        .run_cli(
            &["login", "openai", "--method=api-key"],
            Some(OPENAI_SECRET),
            &vars,
        )
        .await;
    assert_exit(&written, 0, "save fallback");
    assert_no_secret(
        &written,
        &[OPENAI_SECRET, ENV_OPENAI_SECRET],
        "save fallback",
    );
    assert!(written.stderr.is_empty());
    assert_eq!(
        load_auth_file(&env.auth_path()).unwrap().providers["openai"].api_key,
        OPENAI_SECRET
    );
    for (bindings, expected) in [(&vars[..], "env"), (&[][..], "auth.toml")] {
        let output = env
            .run_cli(&["auth", "list", "--json"], None, bindings)
            .await;
        assert_exit(&output, 0, "stored fallback");
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(auth_row(&payload, "openai")["source"], expected);
    }
}

#[tokio::test]
async fn browse_login_rejects_pipes_and_incompatible_arguments_before_inspecting_profiles() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store.save_profile("openai", "Work", OPENAI_SECRET).unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    for prefix in [&["auth", "login"][..], &["login"][..]] {
        for extra in [
            &[][..],
            &["openai"],
            &["--profile", "Work"],
            &["--answer", "action=current"],
        ] {
            let mut child = env
                .command(&[prefix, &["--method", "browse"], extra].concat())
                .env("OPENAI_API_KEY", ENV_OPENAI_SECRET)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let writer = child.stdin.take().unwrap();
            let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
                .await
                .expect("browse may not read piped credentials or menu input")
                .unwrap();
            drop(writer);
            assert_exit(&output, 1, "noninteractive browse");
            assert!(output.stdout.is_empty());
            assert!(stderr_of(&output).contains(if extra.is_empty() {
                "interactive terminal"
            } else {
                "Omit the provider"
            }));
            assert_no_secret(
                &output,
                &[OPENAI_SECRET, ENV_OPENAI_SECRET, "Work"],
                "browse",
            );
            assert!(std::fs::read(env.auth_path()).unwrap() == before);
            assert!(!env.oauth_store_path().exists());
        }
    }
}

#[tokio::test]
async fn connected_inventory_unifies_stored_mcp_and_provider_accounts_without_contact() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};
    let env = TestEnv::new();
    env.write_models();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/private-tenant", listener.local_addr().unwrap());
    let config = format!(
        "[mcp.servers.openai]\ntransport='streamable_http'\nurl='{url}'\n\
        [mcp.servers.expired]\ntransport='streamable_http'\nurl='{url}'\n\
        [mcp.servers.changed]\ntransport='streamable_http'\nurl='{url}/moved'\n\
        [mcp.servers.disabled]\ntransport='streamable_http'\nurl='{url}'\nenabled=false\n\
        [mcp.servers.empty]\ntransport='streamable_http'\nurl='{url}'\n\
        [mcp.servers.unused]\ntransport='streamable_http'\nurl='{url}'\n\
        [mcp.servers.local]\ntransport='stdio'\ncommand='never-spawn'\n"
    );
    env.write_global_config(&config);
    std::fs::write(
        env.workspace.join("opencode.toml"),
        format!(
            "[mcp.servers.removed]\ntransport='streamable_http'\nurl='{url}'\n\
        [mcp.servers.openai]\ntransport='stdio'\ncommand='untrusted-project'\n"
        ),
    )
    .unwrap();
    let store = OAuthTokenStore::new(env.oauth_store_path());
    for name in [
        "openai", "expired", "changed", "disabled", "removed", "empty",
    ] {
        store
            .write_server(
                name,
                &StoredServerAuth {
                    server_url: url.clone(),
                    resource: None,
                    tokens: StoredTokens {
                        access_token: if name == "empty" {
                            " ".into()
                        } else {
                            format!("private-access-{name}")
                        },
                        refresh_token: Some(format!("private-refresh-{name}")),
                        expires_at: (name == "expired").then_some(1),
                        ..Default::default()
                    },
                    client: None,
                    discovery: None,
                    updated_at: 1,
                },
            )
            .unwrap();
    }
    AuthStore::new(env.auth_path())
        .save_profile("openai", "Work", OPENAI_SECRET)
        .unwrap();
    let before = std::fs::read(store.path()).unwrap();
    let keys = [
        OPENAI_SECRET,
        "private-",
        "http://",
        "untrusted",
        "never-spawn",
        "unused",
    ];
    let args = ["auth", "list", "--connected", "--format", "json"];
    let output = env.run_cli(&args, None, &[]).await;
    assert_exit(&output, 0, "offline integration accounts");
    assert!(output.stderr.is_empty());
    assert_no_secret(&output, &keys, "connections");
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0]["id"], "openai");
    assert_eq!(rows[0]["connections"][0]["label"], "Work");
    for (row, (name, available, active)) in rows[1..].iter().zip([
        ("changed", true, false),
        ("disabled", false, false),
        ("empty", true, false),
        ("expired", true, false),
        ("openai", true, true),
        ("removed", false, false),
    ]) {
        assert_eq!(
            row,
            &serde_json::json!({
                "id":format!("mcp:{name}"),"name":name,"available":available,
                "connections":[{"type":"credential","id":"default","label":"default",
                    "method":"oauth","selected":true,"active":active}]
            })
        );
    }
    let table = env.run_cli(&args[..3], None, &[]).await;
    assert_exit(&table, 0, "offline connection table");
    assert_no_secret(&table, &keys, "table");
    let text = stdout_of(&table)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for row in [
        "INTEGRATION ACCOUNT SOURCE STATUS",
        "openai Work stored selected, active",
        "mcp:openai default oauth saved",
        "mcp:removed default oauth unavailable",
        "mcp:expired default oauth needs sign-in",
        "mcp:changed default oauth needs sign-in",
    ] {
        assert!(text.contains(row), "{text}");
    }
    std::fs::write(
        env.workspace.join("opencode.toml"),
        "private-project-invalid [",
    )
    .unwrap();
    let alias = env
        .run_cli(&["auth", "list", "--connected", "--json"], None, &[])
        .await;
    assert_exit(&alias, 0, "ignores invalid project");
    assert_eq!(alias.stdout, output.stdout);
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert!(std::fs::read(store.path()).unwrap() == before);
    assert!(!env.state_home.join("opencode-rs/debug.log").exists());
}

#[tokio::test]
async fn connected_inventory_rejects_private_or_duplicate_mcp_identity_before_output() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};
    let env = TestEnv::new();
    env.write_models();
    env.write_global_config("[mcp.servers.local]\ntransport='streamable_http'\nurl='http://127.0.0.1:9/mcp'\nheaders={Authorization='bearer private-header'}\n");
    let accounts = AuthStore::new(env.auth_path());
    let store = OAuthTokenStore::new(env.oauth_store_path());
    let saved = StoredServerAuth {
        server_url: "http://127.0.0.1:9/mcp".into(),
        resource: None,
        tokens: StoredTokens {
            access_token: "private-access".into(),
            refresh_token: Some("private-refresh".into()),
            ..Default::default()
        },
        client: None,
        discovery: None,
        updated_at: 1,
    };
    for (id, profile, server) in [
        ("openai", "Work", "https://hidden.test"),
        ("openai", "Work", "bad\u{202e}id"),
        ("openai", "Work", "prefix-private-key"),
        ("openai", "Work", "private-env"),
        ("openai", "private-access", "local"),
        ("private-refresh", "Work", "old"),
        ("openai", "Work", "private-header"),
        ("mcp:local", "Work", "local"),
    ] {
        accounts.save_profile(id, profile, "private-key").unwrap();
        store.write_server(server, &saved).unwrap();
        let before = std::fs::read(store.path()).unwrap();
        for flags in [
            &["auth", "list", "--connected"][..],
            &["auth", "list", "--connected", "--json"],
        ] {
            let result = env
                .run_cli(flags, None, &[("OPENAI_API_KEY", "private-env")])
                .await;
            assert_exit(&result, 1, "unsafe account inventory");
            assert!(result.stdout.is_empty());
            assert!(stderr_of(&result).contains("Cannot display connections"));
            assert_no_secret(
                &result,
                &["private-", "https://", "bad", "Work"],
                "unsafe inventory",
            );
        }
        assert!(std::fs::read(store.path()).unwrap() == before);
        std::fs::remove_file(env.auth_path()).unwrap();
        std::fs::remove_file(store.path()).unwrap();
    }
    std::fs::write(store.path(), "private-malformed").unwrap();
    let output = env
        .run_cli(&["auth", "list", "--connected"], None, &[])
        .await;
    assert_exit(&output, 1, "malformed account snapshot");
    assert!(output.stdout.is_empty());
    assert_no_secret(&output, &["private-"], "malformed inventory");
    let ordinary = env.run_cli(&["auth", "list", "--json"], None, &[]).await;
    assert_exit(&ordinary, 0, "provider catalog does not require MCP");
}

fn environment_only_catalog(env: &TestEnv) {
    env.write_models();
    let catalog = std::fs::read_to_string(&env.models_path)
        .unwrap()
        .replace(
            "api_key_env = \"OPENAI_API_KEY\"",
            "api_key_env = \"OPENAI_API_KEY\"\nenv_only = true",
        )
        .replace(
            "api_key_env = \"META_API_KEY\"",
            "api_key_env = \"META_API_KEY\"\nenv_only = true",
        );
    std::fs::write(&env.models_path, catalog).unwrap();
}

#[tokio::test]
async fn environment_only_login_and_shortcut_never_read_the_key_pipe_or_malformed_store() {
    let env = TestEnv::new();
    environment_only_catalog(&env);
    let store = AuthStore::new(env.auth_path());
    store.save_api_key("openai", LEGACY_SECRET).unwrap();
    for corrupt in [false, true] {
        if corrupt {
            std::fs::write(env.auth_path(), "HIDDEN broken [").unwrap();
        }
        let before = std::fs::read(env.auth_path()).unwrap();
        for prefix in [&["auth", "login"][..], &["login"][..]] {
            let args = [prefix, &["openai"]].concat();
            offline_login(&mut env.command(&args),"error: This provider uses environment credentials only. Set its key variable and retry.").await;
            offline_login(
                env.command(&args).env("OPENAI_API_KEY", ENV_OPENAI_SECRET),
                ENV_PRESENT,
            )
            .await;
            offline_login(
                env.command(&[prefix, &["meta"]].concat())
                    .env("META_MODEL_API_KEY", ENV_META_ALIAS_SECRET),
                ENV_PRESENT,
            )
            .await;
            for extra in [
                &["--profile", "work"][..],
                &["--method", "api"],
                &["--answer", "action=current"],
            ] {
                offline_login(&mut env.command(&[args.as_slice(),extra].concat()),"error: This provider uses environment credentials only. Saved profiles cannot be selected or updated.").await;
            }
        }
        offline_login(&mut env.command(&["auth","set","openai"]),"error: This provider uses environment credentials only. Saved profiles cannot be selected or updated.").await;
        assert_eq!(std::fs::read(env.auth_path()).unwrap(), before);
    }
}

#[tokio::test]
async fn environment_only_inventory_keeps_unused_profiles_removable_but_never_active() {
    let env = TestEnv::new();
    environment_only_catalog(&env);
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "Personal", LEGACY_SECRET)
        .unwrap();
    store.save_profile("openai", "Work", OPENAI_SECRET).unwrap();
    let before = std::fs::read(env.auth_path()).unwrap();
    let private = [LEGACY_SECRET, OPENAI_SECRET, ENV_OPENAI_SECRET];
    for present in [false, true] {
        let vars = if present {
            vec![("OPENAI_API_KEY", ENV_OPENAI_SECRET)]
        } else {
            vec![]
        };
        for args in [
            &["auth", "switch", "openai", "Personal"][..],
            &["auth", "switch", "OpenAI", "Work"],
            &["auth", "login", "OpenAI", "--profile", "Team"],
        ] {
            let out = env.run_cli(args, None, &vars).await;
            assert_exit(&out, 1, "unused profiles");
            assert!(stderr_of(&out).contains("environment credentials only"));
            assert_no_secret(&out, &private, "unused profiles");
        }
        let list = env.run_cli(&["auth", "list", "--json"], None, &vars).await;
        assert_exit(&list, 0, "inventory");
        assert_no_secret(&list, &private, "inventory");
        let payload: Value = serde_json::from_slice(&list.stdout).unwrap();
        let row = auth_row(&payload, "openai");
        assert_eq!(row["env_only"], true);
        assert_eq!(row["stored"], true);
        assert_eq!(row["usable"], present);
        assert_eq!(row["source"].as_str(), present.then_some("env"));
        assert_eq!(row["profiles"], serde_json::json!(["Work", "Personal"]));
        assert!(auth_row(&payload, "anthropic").get("env_only").is_none());
        let connected = env
            .run_cli(&["auth", "list", "--connected", "--json"], None, &vars)
            .await;
        assert_exit(&connected, 0, "connections");
        assert_no_secret(&connected, &private, "connections");
        let rows: Value = serde_json::from_slice(&connected.stdout).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), usize::from(present));
        if present {
            assert_eq!(
                rows[0]["connections"],
                serde_json::json!([{"type":"env","name":"OPENAI_API_KEY","active":true}])
            );
        }
        let human = env.run_cli(&["auth", "list"], None, &vars).await;
        assert_exit(&human, 0, "readable status");
        assert_no_secret(&human, &private, "readable status");
        assert!(stdout_of(&human).contains("unused, environment only"));
        assert_eq!(std::fs::read(env.auth_path()).unwrap(), before);
    }
    let remove = env.run_cli(&["auth", "remove", "openai"], None, &[]).await;
    assert_exit(&remove, 0, "explicit profile cleanup");
    assert_no_secret(&remove, &private, "explicit cleanup");
    assert!(store.load().unwrap().providers.is_empty());
}

#[tokio::test]
async fn switching_by_a_listed_connection_id_activates_the_exact_account_once() {
    let env = TestEnv::new();
    env.write_models();
    let store = AuthStore::new(env.auth_path());
    store
        .save_profile("openai", "personal", OPENAI_SECRET)
        .unwrap();
    store.save_profile("openai", "work", LEGACY_SECRET).unwrap();
    let names = ["auth", "list", "--connected", "--json"];
    let before = env.run_cli(&names, None, &[]).await;
    assert_exit(&before, 0, "accounts");
    assert_no_secret(&before, &[OPENAI_SECRET, LEGACY_SECRET], "before");
    let accounts: Value = serde_json::from_slice(&before.stdout).unwrap();
    let provider = &accounts[0];
    let id = provider["connections"][1]["id"].as_str().unwrap();
    assert_eq!(id, "personal");
    let name = provider["name"].as_str().unwrap();
    let result = env.run_cli(&["auth", "switch", name, id], None, &[]).await;
    assert_exit(&result, 0, "switch");
    assert_no_secret(&result, &[OPENAI_SECRET, LEGACY_SECRET], "switch");
    let after = env.run_cli(&names, None, &[]).await;
    assert_exit(&after, 0, "accounts after switch");
    assert_no_secret(&after, &[OPENAI_SECRET, LEGACY_SECRET], "after");
    let accounts: Value = serde_json::from_slice(&after.stdout).unwrap();
    let connections = accounts[0]["connections"].as_array().unwrap();
    assert_eq!(connections.len(), 2);
    let active: Vec<_> = connections
        .iter()
        .filter(|row| row["active"] == true)
        .collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["id"], id);
    assert_eq!(active[0]["selected"], true);
    assert!(store.stored_api_key(name).unwrap().as_deref() == Some(OPENAI_SECRET));
}

#[tokio::test]
async fn noninteractive_login_and_shortcut_need_an_actual_key_before_saving() {
    for args in [&["auth", "login", "openai"][..], &["login", "openai"]] {
        let env = TestEnv::new();
        env.write_models();
        for data in [None, Some(""), Some("\r\n"), Some(" \nunused")] {
            let out = env.run_cli(args, data, &[]).await;
            assert_exit(&out, 1, "missing private input");
            assert!(out.stdout.is_empty());
            let error = stderr_of(&out);
            assert!(error.contains("input was empty") && error.contains("Use a terminal"));
            assert!(!error.contains("unused"));
            assert!(!env.auth_path().exists());
        }
    }
}

#[tokio::test]
async fn key_entry_limit_accepts_one_exact_line_and_refuses_oversized_or_invalid_replacements() {
    let env = TestEnv::new();
    env.write_models();
    let key = format!("synthetic-{}", "k".repeat(16384 - 10));
    assert_eq!(key.len(), 16384);
    for args in [
        &["auth", "login", "openai"][..],
        &["login", "openai"],
        &["auth", "set", "openai"],
    ] {
        for ending in ["", "\r\nunused", "\nunused"] {
            let line = format!("{key}{ending}");
            let saved = env.run_cli(args, Some(&line), &[]).await;
            assert_exit(&saved, 0, "exact limit");
            assert_no_secret(&saved, &["synthetic-", "unused"], "exact limit");
            assert!(load_auth_file(&env.auth_path()).unwrap().providers["openai"].api_key == key);
        }
        let before = std::fs::read(env.auth_path()).unwrap();
        for ending in ["a", "é", " \n", "\r", "x\r\n"] {
            let data = format!("{key}{ending}");
            let out = env.run_cli(args, Some(&data), &[]).await;
            assert_exit(&out, 1, "oversize");
            assert!(stderr_of(&out).contains("exceeds 16384 bytes"));
            assert_no_secret(&out, &["synthetic-"], "oversize");
            assert!(std::fs::read(env.auth_path()).unwrap() == before);
        }
    }
    let mut command = env.command(&["auth", "login", "openai"]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut invalid = command.spawn().unwrap();
    invalid
        .stdin
        .take()
        .unwrap()
        .write_all(b"synthetic-private\xff\n")
        .await
        .unwrap();
    let out = invalid.wait_with_output().await.unwrap();
    assert_exit(&out, 1, "invalid encoding");
    assert!(stderr_of(&out).contains("UTF-8"));
    assert_no_secret(&out, &["synthetic-"], "invalid encoding");
    assert!(load_auth_file(&env.auth_path()).unwrap().providers["openai"].api_key == key);
}

#[tokio::test]
async fn held_pipe_fails_at_the_first_excess_key_byte_without_waiting_for_a_newline() {
    let env = TestEnv::new();
    env.write_models();
    let mut child = env
        .command(&["login", "openai"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    let out = tokio::time::timeout(Duration::from_secs(15), async {
        pipe.write_all(&[b'x'; 16385]).await.unwrap();
        child.wait_with_output().await.unwrap()
    })
    .await
    .unwrap();
    assert_exit(&out, 1, "open writer");
    assert!(stderr_of(&out).contains("exceeds 16384 bytes"));
    assert_no_secret(&out, &["xxxxxxxx"], "open writer");
    assert!(!env.auth_path().exists());
    drop(pipe);
}

#[tokio::test]
async fn public_gateway_actions_refuse_external_catalogs_and_piped_confirmation_before_fetch() {
    let env = TestEnv::new();
    env.write_models();
    let original = std::fs::read(&env.models_path).unwrap();
    for (args, status, notice) in [
        (
            &["models", "--provider", "openai", "--available", "--json"][..],
            1,
            "unavailable",
        ),
        (
            &[
                "models",
                "--provider",
                "openai",
                "--add",
                "test/sample",
                "--yes",
            ],
            1,
            "unavailable",
        ),
        (
            &["models", "--provider", "openai", "--add", "test/sample"],
            1,
            "--yes",
        ),
        (
            &[
                "models",
                "--provider",
                "openai",
                "--add",
                "test/sample",
                "--json",
            ],
            1,
            "--yes",
        ),
        (
            &[
                "models",
                "--provider",
                "openai",
                "--add",
                "test/sample",
                "--discover",
            ],
            2,
            "--discover",
        ),
    ] {
        let output = env
            .run_cli(args, None, &[("OPENAI_API_KEY", ENV_OPENAI_SECRET)])
            .await;
        assert_exit(&output, status, "gateway command");
        assert!(output.stdout.is_empty());
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(notice), "{err}");
        assert!(!err.contains(ENV_OPENAI_SECRET) && !err.contains("127.0.0.1:9"));
    }
    assert_eq!(std::fs::read(&env.models_path).unwrap(), original);
    assert!(!env.auth_path().exists());
}

#[tokio::test]
async fn manual_mcp_redirect_requires_a_private_terminal_before_any_account_access() {
    let env = TestEnv::new();
    env.write_global_config("private-global-invalid [");
    for args in [
        &["mcp", "auth", "--paste-redirect"][..],
        &[
            "mcp",
            "auth",
            "protected",
            "--no-browser",
            "--paste-redirect",
        ],
    ] {
        let out = env
            .run_cli(args, Some("synthetic-private-url\n"), &[])
            .await;
        assert_exit(&out, 1, "refuse piped redirects");
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains("needs an interactive terminal"));
        assert_no_secret(
            &out,
            &["private-global-invalid", "synthetic-private-url"],
            "piped redirect",
        );
        assert!(!env.oauth_store_path().exists());
    }
}
