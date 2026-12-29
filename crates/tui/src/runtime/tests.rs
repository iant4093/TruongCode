//! Primary turn instructions use the live runtime, repository and policy
//! with a recording provider. No services or real credentials are required.
use super::*;
use opencode_core::{CompletionRequest, ProviderError, ProviderStream, StreamChunk};
use std::{fs, sync::Mutex};
use tempfile::TempDir;

#[derive(Default)]
struct Recorder(Mutex<Vec<CompletionRequest>>);

#[async_trait::async_trait]
impl Provider for Recorder {
    fn name(&self) -> &str {
        "offline"
    }
    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<ProviderStream, ProviderError> {
        self.0.lock().unwrap().push(request);
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta("answer".into())),
            Ok(StreamChunk::Done {
                stop_reason: "stop".into(),
            }),
        ])))
    }
}

impl Recorder {
    fn last(&self) -> CompletionRequest {
        self.0.lock().unwrap().last().unwrap().clone()
    }
}

struct Chat {
    runtime: Runtime,
    owner: SessionRecord,
    agent: PathBuf,
    fallback: PathBuf,
    recorder: Arc<Recorder>,
    _home: TempDir,
}

impl Chat {
    async fn new(read: &str) -> Self {
        Self::configured(read, None).await
    }

    async fn configured(read: &str, project_read: Option<&str>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = canonicalize_workspace(home.path()).unwrap();
        let workspace = root.join("project");
        let custom = workspace.join(".opencode/agents");
        fs::create_dir_all(&custom).unwrap();
        let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &workspace)
            .with_model_catalog(root.join("catalog.toml"));
        fs::write(
            root.join("catalog.toml"),
            r#"
[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:1"
api_key_env = "TRUONGCODE_INSTRUCTION_TEST"
[[models]]
id = "local"
provider = "anthropic"
context_window = 200000
max_output = 16384
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
"#,
        )
        .unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(
            &paths.global_config,
            format!(
                r#"
default_model = "local"
[agents.build]
model = "local"
[agents.explore]
model = "local"
[agents.plan]
model = "local"
[permissions]
read = "{read}"
"#
            ),
        )
        .unwrap();
        for (name, settings) in [
            ("review", "tools: read"),
            ("disabled", "tools: grep"),
            ("restricted", "tools: read\npermission:\n  read: deny"),
            ("ask", "tools: read\npermission:\n  read: ask"),
        ] {
            fs::write(
                custom.join(format!("{name}.md")),
                format!("---\nmode: primary\n{settings}\n---\nCUSTOM_{name}"),
            )
            .unwrap();
        }
        if let Some(rule) = project_read {
            fs::write(
                &paths.project_config,
                format!("[permissions]\nread = {rule}\n"),
            )
            .unwrap();
        }
        fs::write(&paths.global_instructions, "FIXED_GLOBAL").unwrap();
        let agent = workspace.join("AGENTS.md");
        let fallback = workspace.join("CLAUDE.md");
        fs::write(&agent, "STARTUP_PROJECT").unwrap();
        fs::write(&fallback, "FALLBACK_PROJECT").unwrap();
        paths
            .auth_store()
            .save_api_key("anthropic", "test-only")
            .unwrap();
        let mut runtime = Runtime::build(
            RuntimeOptions::new(&workspace)
                .with_paths(paths)
                .with_state_root(root.join("state"))
                .with_permission_mode(PermissionMode::Interactive),
        )
        .await
        .unwrap();
        let owner = runtime.create_session_with_title("Guidance").unwrap();
        let recorder = Arc::new(Recorder::default());
        runtime.provider = recorder.clone();
        for agent in &mut runtime.custom_agents {
            agent.provider = recorder.clone();
        }
        Self {
            runtime,
            owner,
            agent,
            fallback,
            recorder,
            _home: home,
        }
    }
}

#[tokio::test]
async fn root_guidance_is_fresh_per_turn_for_cached_primary_custom_and_command_runners() {
    let chat = Chat::new("allow").await;
    let main = chat.runtime.runner_for(&chat.owner);
    let custom = chat.runtime.runner_for_agent(&chat.owner, Some("review"));
    let command = chat
        .runtime
        .runner_for_command(&chat.owner, Some("review"), Some("local"))
        .unwrap();
    main.run_turn("first").await.unwrap();
    assert!(chat
        .recorder
        .last()
        .system_prompt
        .ends_with("STARTUP_PROJECT"));
    fs::write(
        &chat.runtime.loaded.paths.global_instructions,
        "CHANGED_GLOBAL",
    )
    .unwrap();
    fs::write(&chat.runtime.loaded.paths.global_config, "invalid [").unwrap();
    for (runner, label) in [(&main, "BUILD"), (&custom, "CUSTOM"), (&command, "COMMAND")] {
        let value = format!("UPDATED_{label}");
        fs::write(&chat.agent, &value).unwrap();
        runner.run_turn("refresh").await.unwrap();
        let request = chat.recorder.last();
        let prompt = &request.system_prompt;
        assert!(prompt.ends_with(&value));
        assert!(!prompt.contains("CHANGED_GLOBAL") && !prompt.contains("STARTUP_PROJECT"));
        assert!(prompt.contains("FIXED_GLOBAL"));
        assert!(request.tools.iter().any(|t| t.name == "read"));
        if label != "BUILD" {
            assert!(prompt.find("CUSTOM_review").unwrap() < prompt.find("FIXED_GLOBAL").unwrap());
            assert!(!request.tools.iter().any(|t| t.name == "write"));
        }
    }
    fs::remove_file(&chat.agent).unwrap();
    main.run_turn("use fallback").await.unwrap();
    assert!(chat
        .recorder
        .last()
        .system_prompt
        .ends_with("FALLBACK_PROJECT"));
    fs::remove_file(&chat.fallback).unwrap();
    main.run_turn("removed").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn explicit_root_refresh_obeys_the_live_read_grant_and_agent_restrictions() {
    let chat = Chat::new("allow").await;
    let cached = chat.runtime.runner_for(&chat.owner);
    fs::write(&chat.agent, "MUST_NOT_READ").unwrap();
    for name in ["disabled", "restricted", "ask"] {
        let custom = chat.runtime.runner_for_agent(&chat.owner, Some(name));
        custom.run_turn("limited").await.unwrap();
        let prompt = chat.recorder.last().system_prompt;
        assert!(prompt.contains(&format!("CUSTOM_{name}")));
        assert!(prompt.ends_with("FIXED_GLOBAL"));
        assert!(!prompt.contains("STARTUP_PROJECT") && !prompt.contains("MUST_NOT_READ"));
    }
    chat.runtime
        .permission_engine
        .add_rule(PermissionRule {
            action: PermissionAction::Read,
            pattern: "AGENTS.md".into(),
            effect: PermissionEffect::Deny,
            scope: PermissionScope::Global,
        })
        .unwrap();
    fs::write(&chat.agent, [0xff; 4]).unwrap();
    cached.run_turn("revoked").await.unwrap();
    let prompt = chat.recorder.last().system_prompt;
    assert!(prompt.ends_with("FIXED_GLOBAL"));
    assert!(!prompt.contains("FALLBACK_PROJECT"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn root_refresh_checks_the_canonical_leaf_spelling_against_relative_denials() {
    let chat = Chat::new("allow").await;
    let runner = chat.runtime.runner_for(&chat.owner);
    chat.runtime
        .permission_engine
        .add_rule(PermissionRule {
            action: PermissionAction::Read,
            pattern: "agents.md".into(),
            effect: PermissionEffect::Deny,
            scope: PermissionScope::Global,
        })
        .unwrap();
    fs::remove_file(&chat.agent).unwrap();
    fs::remove_file(&chat.fallback).unwrap();
    fs::write(chat.agent.with_file_name("agents.md"), [0xff; 4]).unwrap();
    // On case-sensitive volumes the well-known filename is simply
    // absent. On insensitive ones its actual spelling is denied.
    runner.run_turn("lowercase file").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn chat_only_routes_cannot_fetch_new_instructions_when_tools_are_unavailable() {
    let mut chat = Chat::new("allow").await;
    chat.runtime.model.supports_tools = Some(false);
    let runner = chat.runtime.runner_for(&chat.owner);
    fs::write(&chat.agent, [0xff; 17]).unwrap();
    runner.run_turn("changed").await.unwrap();
    let request = chat.recorder.last();
    assert!(request.tools.is_empty());
    assert!(request.system_prompt.ends_with("FIXED_GLOBAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn ask_preserves_only_the_loaded_version_and_never_follows_a_new_source() {
    let chat = Chat::new("ask").await;
    let runner = chat.runtime.runner_for(&chat.owner);
    runner.run_turn("first").await.unwrap();
    assert!(chat
        .recorder
        .last()
        .system_prompt
        .ends_with("STARTUP_PROJECT"));
    fs::write(&chat.agent, [0xff; 9]).unwrap();
    runner.run_turn("changed").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    fs::remove_file(&chat.agent).unwrap();
    runner.run_turn("new source").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn invalid_guidance_or_lost_owner_stops_before_provider_or_prompt_persistence() {
    let chat = Chat::new("allow").await;
    let runner = chat.runtime.runner_for(&chat.owner);
    fs::write(&chat.agent, [0xff; 4]).unwrap();
    let error = runner
        .run_turn("must not persist")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Could not verify project instructions"));
    assert!(!error.contains("AGENTS.md"));
    assert!(runner
        .config()
        .store
        .load_messages(chat.owner.id)
        .unwrap()
        .is_empty());
    fs::write(&chat.agent, "VALID_NEW").unwrap();
    assert!(chat
        .runtime
        .repository
        .delete_session(chat.owner.id)
        .unwrap());
    assert!(runner.run_turn("gone").await.is_err());
    assert!(chat.recorder.0.lock().unwrap().is_empty());
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn blanket_project_read_denial_preserves_only_unchanged_startup_configuration() {
    let chat = Chat::configured("allow", Some(r#""deny""#)).await;
    let runner = chat.runtime.runner_for(&chat.owner);
    runner.run_turn("first").await.unwrap();
    assert!(chat
        .recorder
        .last()
        .system_prompt
        .ends_with("STARTUP_PROJECT"));
    let restricted = chat
        .runtime
        .runner_for_agent(&chat.owner, Some("restricted"));
    restricted.run_turn("custom").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    fs::write(&chat.agent, [0xff; 16]).unwrap();
    runner.run_turn("changed").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    fs::remove_file(&chat.agent).unwrap();
    runner.run_turn("removed").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    fs::write(&chat.agent, "OTHER_SOURCE").unwrap();
    runner.run_turn("replaced").await.unwrap();
    assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn global_specific_and_late_denials_remove_even_a_pinned_root_configuration() {
    for (global, project, late) in [
        ("deny", Some(r#""deny""#), false),
        (
            "allow",
            Some(r#"{ "*" = "deny", "AGENTS.md" = "deny" }"#),
            false,
        ),
        ("allow", Some(r#""deny""#), true),
    ] {
        let chat = Chat::configured(global, project).await;
        let runner = chat.runtime.runner_for(&chat.owner);
        if late {
            runner.run_turn("loaded").await.unwrap();
            assert!(chat
                .recorder
                .last()
                .system_prompt
                .ends_with("STARTUP_PROJECT"));
            chat.runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Read,
                    pattern: "AGENTS.md".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Global,
                })
                .unwrap();
        }
        runner.run_turn("excluded").await.unwrap();
        assert!(chat.recorder.last().system_prompt.ends_with("FIXED_GLOBAL"));
        chat.runtime.shutdown().await;
    }
}
