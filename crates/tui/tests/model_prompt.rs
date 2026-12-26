//! Runtime-level tests for model-aware system prompt optimization (T4.5).
//!
//! Each test builds a real [`Runtime`] over private temp roots and a custom
//! model catalog whose providers point at a closed loopback port (no request is
//! ever made, no network or real API key is involved). The assertions cover the
//! prompt actually selected for the runtime, the runner copy of it, and the
//! Explore subagent prompt chosen from the explore model id.

use std::path::PathBuf;

use tempfile::TempDir;

use opencode_core::agent::DEFAULT_EXPLORE_SYSTEM_PROMPT;
use opencode_core::background_shells::BACKGROUND_SHELLS_PROMPT;
use opencode_integrations::config::{ConfigPaths, BUNDLED_SYSTEM_PROMPT};
use opencode_tui::model_prompt::{optimize_system_prompt, META_ADDENDUM, MUSE_EMBER_ADDENDUM};
use opencode_tui::runtime::{
    canonicalize_workspace, compose_system_prompt, Runtime, RuntimeOptions,
};

/// T81: the runtime appends the background-shell guidance after skills and
/// before MCP/AGENTS instructions; tests compose it the same way.
fn with_background(prompt: String) -> String {
    compose_system_prompt(&prompt, BACKGROUND_SHELLS_PROMPT)
}

/// First line of the bundled `config/system_prompt.md`.
const BASE_FIRST_LINE: &str =
    "You are an AI coding agent running in opencode-rs, a terminal-based coding assistant.";
/// First section heading after the bundled prompt's opening line.
const BASE_BODY_ANCHOR: &str = "\n# Harness\n";
/// Marker embedded in the temp workspace's `AGENTS.md`.
const AGENTS_RULES: &str =
    "# Repository rules\n- Prefer small, focused diffs.\n- State assumptions in one line.";
/// Custom project system prompt override used by the override test.
const CUSTOM_PROMPT: &str = "Custom opening line.\n\nCustom body paragraph.\n";

/// Private temp roots plus a model catalog with Muse Ember, another Muse model
/// and a non-Muse Anthropic model. The `api_key_env` names are test-only so
/// the process environment can never supply a real key: the seeded temp
/// `auth.toml` is the only credential source.
struct PromptEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    models_path: PathBuf,
    config_path: PathBuf,
}

impl PromptEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace dir");
        let workspace = canonicalize_workspace(&workspace).expect("canonicalize workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_home = root.path().join("state-home");
        for dir in [&config_home, &data_home, &state_home] {
            std::fs::create_dir_all(dir).expect("create temp root subdirectory");
        }
        let models_path = root.path().join("models.toml");
        let config_path = workspace.join("opencode.toml");
        let env = Self {
            _root: root,
            workspace,
            config_home,
            data_home,
            state_home,
            models_path,
            config_path,
        };
        env.write_catalog();
        env.write_config("muse-ember-1.1", None);
        std::fs::write(env.workspace.join("AGENTS.md"), format!("{AGENTS_RULES}\n"))
            .expect("write workspace AGENTS.md");
        let paths = env.paths();
        paths
            .auth_store()
            .save_api_key("meta", "t45-test-meta-key")
            .expect("seed temp meta auth");
        paths
            .auth_store()
            .save_api_key("anthropic", "t45-test-anthropic-key")
            .expect("seed temp anthropic auth");
        env
    }

    fn paths(&self) -> ConfigPaths {
        ConfigPaths::from_roots(&self.config_home, &self.data_home, &self.workspace)
            .with_model_catalog(&self.models_path)
    }

    fn write_catalog(&self) {
        let catalog = "[[providers]]\n\
             id = \"meta\"\n\
             kind = \"openai_compat\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\n\
             api_key_env = \"OPENCODE_RS_T45_META_API_KEY\"\n\n\
             [[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"http://127.0.0.1:9\"\n\
             api_key_env = \"OPENCODE_RS_T45_ANTHROPIC_API_KEY\"\n\n\
             [[models]]\n\
             id = \"muse-ember-1.1\"\n\
             provider = \"meta\"\n\
             context_window = 1048576\n\
             max_output = 32768\n\n\
             [[models]]\n\
             id = \"muse-spark-1.3\"\n\
             provider = \"meta\"\n\
             context_window = 1048576\n\
             max_output = 65536\n\n\
             [[models]]\n\
             id = \"claude-sonnet-4-5\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n";
        std::fs::write(&self.models_path, catalog).expect("write temp models.toml");
    }

    fn write_config(&self, default_model: &str, explore_model: Option<&str>) {
        let mut text = format!(
            "default_model = \"{default_model}\"\n\n\
             [agents.build]\n\
             model = \"{default_model}\"\n\n\
             [agents.plan]\n\
             model = \"{default_model}\"\n"
        );
        if let Some(explore) = explore_model {
            text.push_str(&format!("\n[agents.explore]\nmodel = \"{explore}\"\n"));
        }
        std::fs::write(&self.config_path, text).expect("write project opencode.toml");
    }

    async fn build(&self, model: Option<&str>) -> Runtime {
        let mut options = RuntimeOptions::new(self.workspace.clone())
            .with_paths(self.paths())
            .with_state_root(self.state_home.clone());
        if let Some(model) = model {
            options = options.with_model(model);
        }
        Runtime::build(options)
            .await
            .expect("build prompt test runtime")
    }
}

/// Byte offset of `needle` in `prompt`; panics with the prompt on a miss.
fn position(prompt: &str, needle: &str) -> usize {
    prompt
        .find(needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in prompt:\n{prompt}"))
}

fn assert_contains_once(prompt: &str, needle: &str, context: &str) {
    assert_eq!(
        prompt.matches(needle).count(),
        1,
        "`{context}` must contain the addendum exactly once:\n{prompt}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_applies_muse_addenda_before_agents_instructions() {
    let env = PromptEnv::new();

    // --- Muse Ember: Ember addendum after the first line, then Meta appended. ---
    let ember = env.build(Some("muse-ember-1.1")).await;
    assert_eq!(ember.model.id, "muse-ember-1.1");
    let instructions = ember.loaded.instructions.text.clone();
    assert!(
        instructions.contains(AGENTS_RULES),
        "the workspace AGENTS.md must be loaded: {instructions}"
    );
    let expected_optimized = optimize_system_prompt(BUNDLED_SYSTEM_PROMPT, "muse-ember-1.1");
    let expected = compose_system_prompt(&with_background(expected_optimized), &instructions);
    assert_eq!(
        ember.system_prompt, expected,
        "runtime prompt must be optimize_system_prompt(base, model.id), then the T81 background-shell guidance, then AGENTS.md"
    );
    assert!(ember.system_prompt.starts_with(BASE_FIRST_LINE));
    let after_first_line = ember
        .system_prompt
        .strip_prefix(BASE_FIRST_LINE)
        .expect("prompt starts with the bundled first line");
    assert!(
        after_first_line.starts_with(&format!("\n\n{}\n\n", MUSE_EMBER_ADDENDUM.trim())),
        "the Ember addendum must immediately follow the first line: {after_first_line}"
    );
    let ember_position = position(&ember.system_prompt, MUSE_EMBER_ADDENDUM.trim());
    let body_position = position(&ember.system_prompt, BASE_BODY_ANCHOR);
    let meta_position = position(&ember.system_prompt, META_ADDENDUM.trim());
    let instructions_position = position(&ember.system_prompt, AGENTS_RULES);
    assert!(
        ember_position < body_position
            && body_position < meta_position
            && meta_position < instructions_position,
        "order must be: first line, Ember addendum, base body, Meta addendum, AGENTS.md instructions"
    );
    assert_contains_once(
        &ember.system_prompt,
        MUSE_EMBER_ADDENDUM.trim(),
        "Muse Ember prompt",
    );
    assert_contains_once(
        &ember.system_prompt,
        META_ADDENDUM.trim(),
        "Muse Ember prompt",
    );
    assert!(
        ember.system_prompt.ends_with(instructions.trim_end()),
        "AGENTS.md instructions must stay at the end of the system prompt"
    );
    let session = ember.create_session().expect("create ember session");
    let runner = ember.runner_for(&session);
    assert_eq!(
        runner.config().system_prompt,
        ember.system_prompt,
        "the runner must receive the same optimized prompt as the runtime"
    );
    let subagent = runner
        .config()
        .subagent
        .as_ref()
        .expect("explore subagent config is wired");
    let explore_prompt = subagent
        .system_prompt
        .as_deref()
        .expect("the runtime sets an optimized explore prompt");
    assert_eq!(
        explore_prompt,
        optimize_system_prompt(DEFAULT_EXPLORE_SYSTEM_PROMPT, "muse-ember-1.1"),
        "explore fallback uses the active Muse Ember model, so its prompt is optimized too"
    );
    assert!(explore_prompt.starts_with(DEFAULT_EXPLORE_SYSTEM_PROMPT));
    assert!(explore_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert!(explore_prompt.contains(META_ADDENDUM.trim()));
    ember.shutdown().await;

    // --- Other Muse models get only the Meta addendum. ---
    let spark = env.build(Some("muse-spark-1.3")).await;
    assert_eq!(spark.model.id, "muse-spark-1.3");
    let spark_expected = compose_system_prompt(
        &with_background(optimize_system_prompt(
            BUNDLED_SYSTEM_PROMPT,
            "muse-spark-1.3",
        )),
        &spark.loaded.instructions.text,
    );
    assert_eq!(spark.system_prompt, spark_expected);
    assert_eq!(
        spark.system_prompt,
        format!(
            "{}\n\n{}\n\n{}\n\n{}",
            BUNDLED_SYSTEM_PROMPT.trim_end(),
            META_ADDENDUM.trim(),
            BACKGROUND_SHELLS_PROMPT.trim(),
            spark.loaded.instructions.text.trim_start()
        ),
        "a non-Ember Muse prompt is the base prompt + Meta addendum + background-shell guidance + AGENTS.md instructions"
    );
    assert!(!spark.system_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert_contains_once(
        &spark.system_prompt,
        META_ADDENDUM.trim(),
        "Muse Spark prompt",
    );
    let spark_session = spark.create_session().expect("create spark session");
    let spark_runner = spark.runner_for(&spark_session);
    let spark_explore = spark_runner
        .config()
        .subagent
        .as_ref()
        .and_then(|subagent| subagent.system_prompt.clone())
        .expect("explore prompt is set");
    assert_eq!(
        spark_explore,
        optimize_system_prompt(DEFAULT_EXPLORE_SYSTEM_PROMPT, "muse-spark-1.3")
    );
    assert!(spark_explore.contains(META_ADDENDUM.trim()));
    assert!(!spark_explore.contains(MUSE_EMBER_ADDENDUM.trim()));
    spark.shutdown().await;

    // --- Non-Muse models are byte-for-byte the old composition. ---
    let claude = env.build(Some("claude-sonnet-4-5")).await;
    assert_eq!(claude.model.id, "claude-sonnet-4-5");
    let claude_expected = compose_system_prompt(
        &with_background(BUNDLED_SYSTEM_PROMPT.to_owned()),
        &claude.loaded.instructions.text,
    );
    assert_eq!(
        claude.system_prompt, claude_expected,
        "non-Muse prompt composition keeps the base prompt and addenda unchanged (plus the T81 background-shell guidance)"
    );
    assert!(!claude.system_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert!(!claude.system_prompt.contains(META_ADDENDUM.trim()));
    assert!(!claude.system_prompt.contains("# Behavior - Scope"));
    assert!(!claude.system_prompt.contains("# Behavior - Truthfulness"));
    let claude_session = claude.create_session().expect("create claude session");
    let claude_runner = claude.runner_for(&claude_session);
    let claude_explore = claude_runner
        .config()
        .subagent
        .as_ref()
        .and_then(|subagent| subagent.system_prompt.clone())
        .expect("explore prompt is set");
    assert_eq!(
        claude_explore, DEFAULT_EXPLORE_SYSTEM_PROMPT,
        "a non-Muse explore model keeps the plain default explore prompt"
    );
    claude.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_optimizes_a_custom_system_prompt_override() {
    let env = PromptEnv::new();
    let override_dir = env.workspace.join(".opencode");
    std::fs::create_dir_all(&override_dir).expect("create project .opencode dir");
    std::fs::write(override_dir.join("system_prompt.md"), CUSTOM_PROMPT)
        .expect("write project system prompt override");

    let ember = env.build(Some("muse-ember-1.1")).await;
    assert_eq!(
        ember.system_prompt,
        compose_system_prompt(
            &with_background(optimize_system_prompt(CUSTOM_PROMPT, "muse-ember-1.1")),
            &ember.loaded.instructions.text,
        ),
        "the addendum must apply to the loaded custom base prompt (then the T81 background-shell guidance)"
    );
    assert!(
        !ember.system_prompt.contains(BASE_FIRST_LINE),
        "the bundled base prompt must be replaced by the custom override"
    );
    assert!(ember.system_prompt.starts_with(&format!(
        "Custom opening line.\n\n{}\n\nCustom body paragraph.\n\n{}",
        MUSE_EMBER_ADDENDUM.trim(),
        META_ADDENDUM.trim()
    )));
    let body_position = position(&ember.system_prompt, "Custom body paragraph.");
    let meta_position = position(&ember.system_prompt, META_ADDENDUM.trim());
    let instructions_position = position(&ember.system_prompt, AGENTS_RULES);
    assert!(
        position(&ember.system_prompt, MUSE_EMBER_ADDENDUM.trim()) < body_position
            && body_position < meta_position
            && meta_position < instructions_position,
        "custom base: Ember addendum after first line, then body, Meta, AGENTS.md"
    );
    ember.shutdown().await;

    let claude = env.build(Some("claude-sonnet-4-5")).await;
    assert_eq!(
        claude.system_prompt,
        compose_system_prompt(
            &with_background(CUSTOM_PROMPT.to_owned()),
            &claude.loaded.instructions.text,
        ),
        "a non-Muse custom prompt keeps the override unchanged before the T81 background-shell guidance and instructions"
    );
    assert!(!claude.system_prompt.contains("# Behavior - Scope"));
    assert!(!claude.system_prompt.contains("# Behavior - Truthfulness"));
    claude.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_prompt_uses_the_explore_model_id() {
    let env = PromptEnv::new();

    // Non-Muse primary model + Muse Spark explore model: only the subagent
    // prompt gets the Meta addendum.
    env.write_config("claude-sonnet-4-5", Some("muse-spark-1.3"));
    let runtime = env.build(None).await;
    assert_eq!(runtime.model.id, "claude-sonnet-4-5");
    assert_eq!(runtime.explore_model.id, "muse-spark-1.3");
    assert!(
        !runtime.system_prompt.contains(META_ADDENDUM.trim()),
        "the primary non-Muse prompt must not receive a Muse addendum"
    );
    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    let child_prompt = runner
        .config()
        .subagent
        .as_ref()
        .and_then(|subagent| subagent.system_prompt.clone())
        .expect("explore prompt is set");
    assert_eq!(
        child_prompt,
        optimize_system_prompt(DEFAULT_EXPLORE_SYSTEM_PROMPT, "muse-spark-1.3")
    );
    assert!(child_prompt.starts_with(DEFAULT_EXPLORE_SYSTEM_PROMPT));
    assert!(child_prompt.contains(META_ADDENDUM.trim()));
    assert!(!child_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    runtime.shutdown().await;

    // Muse Ember primary model + non-Muse explore model: the main prompt is
    // optimized for Ember while the subagent keeps the plain explore prompt.
    env.write_config("muse-ember-1.1", Some("claude-sonnet-4-5"));
    let runtime = env.build(None).await;
    assert_eq!(runtime.model.id, "muse-ember-1.1");
    assert_eq!(runtime.explore_model.id, "claude-sonnet-4-5");
    assert!(runtime.system_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert!(runtime.system_prompt.contains(META_ADDENDUM.trim()));
    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    let child_prompt = runner
        .config()
        .subagent
        .as_ref()
        .and_then(|subagent| subagent.system_prompt.clone())
        .expect("explore prompt is set");
    assert_eq!(
        child_prompt, DEFAULT_EXPLORE_SYSTEM_PROMPT,
        "the subagent prompt follows the explore model id, not the primary model id"
    );
    assert!(!child_prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert!(!child_prompt.contains(META_ADDENDUM.trim()));
    runtime.shutdown().await;
}

#[tokio::test]
async fn a_small_chat_uses_the_effective_context_without_truncating_project_rules() {
    let env = PromptEnv::new();
    let mut models = std::fs::read_to_string(&env.models_path).unwrap();
    models.push_str("\n[[models]]\nid = \"local-4k\"\nprovider = \"meta\"\ncontext_window = 4096\nmax_output = 1024\n");
    std::fs::write(&env.models_path, models).unwrap();
    let small = env.build(Some("local-4k")).await;
    assert!(small
        .loaded
        .system_prompt
        .content
        .contains(BASE_BODY_ANCHOR));
    assert!(small.system_prompt.starts_with(BASE_FIRST_LINE));
    assert!(!small.system_prompt.contains(BASE_BODY_ANCHOR));
    assert!(small.system_prompt.len() < 1600);
    assert!(small.system_prompt.contains("Read before editing"));
    assert!(small.system_prompt.contains("bash_wait"));
    assert!(small.system_prompt.ends_with(AGENTS_RULES));
    let regular = env.build(Some("claude-sonnet-4-5")).await;
    assert_eq!(
        regular.system_prompt,
        compose_system_prompt(
            &with_background(regular.loaded.system_prompt.content.clone()),
            &regular.loaded.instructions.text
        )
    );
    let custom = env.workspace.join(".opencode");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(custom.join("system_prompt.md"), CUSTOM_PROMPT).unwrap();
    let overridden = env.build(Some("local-4k")).await;
    assert!(overridden
        .system_prompt
        .starts_with(CUSTOM_PROMPT.trim_end()));
    assert!(!overridden.system_prompt.contains(BASE_FIRST_LINE));
    assert!(overridden.system_prompt.ends_with(AGENTS_RULES));
}
