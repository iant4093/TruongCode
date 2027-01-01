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

impl Chat {
    fn select_dir(&self, folder: &str) {
        assert!(self
            .runtime
            .repository
            .set_manual_directory(self.owner.id, &self.runtime.workspace_key, folder)
            .unwrap());
    }
}

#[tokio::test]
async fn manual_directory_guidance_follows_selection_edits_fallback_and_reset_only_on_the_wire() {
    let chat = Chat::new("allow").await;
    let main = chat.runtime.runner_for(&chat.owner);
    let sub = chat.runtime.workspace_root.join("lib/inner");
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        sub.parent().unwrap().join("AGENTS.md"),
        "UNVISITED_PARENT_GUIDANCE",
    )
    .unwrap();
    fs::write(sub.join("CLAUDE.md"), "NESTED_FALLBACK").unwrap();
    fs::write(sub.join("AGENTS.md"), "NESTED_PRIMARY").unwrap();
    for (change, folder, marker) in [
        ("initial", ".", ""),
        ("manual", "lib/inner", "NESTED_PRIMARY"),
        ("edit", "lib/inner", "NESTED_EDITED"),
        ("remove", "lib/inner", "NESTED_FALLBACK"),
        ("reset", ".", ""),
    ] {
        match change {
            "edit" => fs::write(sub.join("AGENTS.md"), "NESTED_EDITED").unwrap(),
            "remove" => fs::remove_file(sub.join("AGENTS.md")).unwrap(),
            _ => chat.select_dir(folder),
        }
        main.run_turn("which style applies?").await.unwrap();
        let request = chat.recorder.last();
        let prompt = &request.system_prompt;
        assert_eq!(
            prompt.contains("Current working directory (path data)"),
            folder != "."
        );
        assert!(prompt.contains("STARTUP_PROJECT"));
        assert!(!prompt.contains("UNVISITED_PARENT_GUIDANCE"));
        assert_eq!(
            prompt.matches("NESTED_").count(),
            usize::from(!marker.is_empty())
        );
        if !marker.is_empty() {
            let file = if change == "remove" {
                "CLAUDE.md"
            } else {
                "AGENTS.md"
            };
            assert!(
                prompt.ends_with(&format!("Instructions from: lib/inner/{file}\n{marker}")),
                "{change}"
            );
        }
        assert!(!serde_json::to_string(&request.messages)
            .unwrap()
            .contains("NESTED_"));
    }
    let saved = main.config().store.load_messages(chat.owner.id).unwrap();
    assert!(!serde_json::to_string(&saved).unwrap().contains("NESTED_"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn manual_directory_guidance_needs_live_read_access_and_a_current_unarchived_owner() {
    let chat = Chat::new("allow").await;
    let sub = chat.runtime.workspace_root.join("inner");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("AGENTS.md"), "NESTED_ONLY").unwrap();
    chat.select_dir("inner");
    for name in ["review", "disabled", "restricted", "ask"] {
        let runner = chat.runtime.runner_for_agent(&chat.owner, Some(name));
        runner.run_turn("what applies").await.unwrap();
        assert_eq!(
            chat.recorder.last().system_prompt.contains("NESTED_ONLY"),
            name == "review",
            "{name}"
        );
    }
    let main = chat.runtime.runner_for(&chat.owner);
    let source = chat
        .runtime
        .directory_source(&chat.owner, None, main.config());
    assert!(source(&sub).is_some());
    assert!(source(&chat.runtime.workspace_root).is_none());
    chat.select_dir(".");
    assert!(source(&sub).is_none());
    chat.select_dir("inner");
    chat.runtime
        .repository
        .set_session_archived(chat.owner.id, true)
        .unwrap();
    assert!(source(&sub).is_none());
    chat.runtime.shutdown().await;

    for read in ["ask", "deny"] {
        let chat = Chat::new(read).await;
        let sub = chat.runtime.workspace_root.join("inner");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("AGENTS.md"), "NESTED_ONLY").unwrap();
        chat.select_dir("inner");
        let runner = chat.runtime.runner_for(&chat.owner);
        runner.run_turn("test").await.unwrap();
        assert!(!chat.recorder.last().system_prompt.contains("NESTED_ONLY"));
        chat.runtime.shutdown().await;
    }
}

#[tokio::test]
async fn manual_directory_guidance_skips_unreadable_and_linked_files_without_a_fallback() {
    let chat = Chat::new("allow").await;
    let sub = chat.runtime.workspace_root.join("inner");
    fs::create_dir(&sub).unwrap();
    let path = sub.join("AGENTS.md");
    fs::write(sub.join("CLAUDE.md"), "NESTED_FALLBACK").unwrap();
    chat.select_dir("inner");
    let main = chat.runtime.runner_for(&chat.owner);
    let source = chat
        .runtime
        .directory_source(&chat.owner, None, main.config());
    assert!(source(&sub).is_some());
    for value in [
        vec![0xff; 80],
        vec![0; 80],
        vec![b'x'; 12 * 1024 + 1],
        b"line\n".repeat(81),
    ] {
        fs::write(&path, value).unwrap();
        assert!(source(&sub).is_none());
    }
    fs::remove_file(&path).unwrap();
    fs::hard_link(&chat.agent, &path).unwrap();
    assert!(source(&sub).is_none());
    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&chat.agent, &path).unwrap();
        assert!(source(&sub).is_none());
    }
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn manual_directory_guidance_rechecks_policy_and_masks_private_values() {
    let mut chat = Chat::new("allow").await;
    let sub = chat.runtime.workspace_root.join("inner");
    fs::create_dir(&sub).unwrap();
    let secret = "synthetic-local-test-setting-1234";
    chat.runtime.env_secret_provider = Some(Arc::new(
        opencode_tools::env_secrets::StaticEnvSecrets::from_pairs([("SETTING", secret)]),
    ));
    fs::write(sub.join("AGENTS.md"), format!("LOCAL_PATTERN {secret}")).unwrap();
    fs::write(sub.join("CLAUDE.md"), "LOCAL_FALLBACK").unwrap();
    chat.select_dir("inner");
    let runner = chat.runtime.runner_for(&chat.owner);
    runner.run_turn("first").await.unwrap();
    let request = chat.recorder.last();
    assert!(request.system_prompt.contains("LOCAL_PATTERN"));
    assert!(!request.system_prompt.contains(secret));
    chat.runtime
        .permission_engine
        .add_rule(PermissionRule {
            action: PermissionAction::Read,
            pattern: "inner/AGENTS.md".into(),
            effect: PermissionEffect::Deny,
            scope: PermissionScope::Global,
        })
        .unwrap();
    runner.run_turn("second").await.unwrap();
    let prompt = chat.recorder.last().system_prompt;
    assert!(!prompt.contains("LOCAL_PATTERN") && !prompt.contains("LOCAL_FALLBACK"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn manual_directory_guidance_detects_permission_revocation_before_returning_bytes() {
    let chat = Chat::new("allow").await;
    let root = &chat.runtime.workspace_root;
    let folder = root.join("inner");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("AGENTS.md"), "LOCAL_CONTENT").unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = count.clone();
    let source = chat.runtime.loaded.directory_instructions(root);
    let policy = move |logical: &Path, _: &Path| {
        if logical.ends_with("AGENTS.md")
            && calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0
        {
            PermissionEffect::Deny
        } else {
            PermissionEffect::Allow
        }
    };
    assert!(source(&folder, &policy).is_none());
    assert!(count.load(std::sync::atomic::Ordering::SeqCst) > 1);
    assert!(source(&root.join("../config"), &policy).is_none());
    #[cfg(unix)]
    {
        let alias = root.join("other");
        std::os::unix::fs::symlink(&folder, &alias).unwrap();
        let allowed = |path: &Path| source(path, &|_, _| PermissionEffect::Allow);
        assert!(allowed(&alias).is_none());
        assert!(allowed(&folder).is_some());
    }
    chat.runtime.shutdown().await;
}

#[derive(Default)]
struct ChangeFolder(Mutex<Vec<CompletionRequest>>);

#[async_trait::async_trait]
impl Provider for ChangeFolder {
    fn name(&self) -> &str {
        "offline"
    }
    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<ProviderStream, ProviderError> {
        let mut requests = self.0.lock().unwrap();
        requests.push(request);
        let parts = if requests.len() == 1 {
            vec![
                StreamChunk::ToolCallStart {
                    call_id: "move".into(),
                    name: "cd".into(),
                },
                StreamChunk::ToolCallArgsDelta {
                    call_id: "move".into(),
                    delta: r#"{"path":"../next"}"#.into(),
                },
                StreamChunk::Done {
                    stop_reason: "tool_calls".into(),
                },
            ]
        } else {
            vec![
                StreamChunk::TextDelta("finished".into()),
                StreamChunk::Done {
                    stop_reason: "stop".into(),
                },
            ]
        };
        Ok(Box::pin(futures::stream::iter(parts.into_iter().map(Ok))))
    }
}

#[tokio::test]
async fn an_agent_directory_change_replaces_guidance_on_the_next_step_of_the_same_turn() {
    let mut chat = Chat::new("allow").await;
    let provider = Arc::new(ChangeFolder::default());
    chat.runtime.provider = provider.clone();
    for (dir, instruction) in [("first", "FIRST_LOCAL"), ("next", "NEXT_LOCAL")] {
        let sub = chat.runtime.workspace_root.join(dir);
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("AGENTS.md"), instruction).unwrap();
    }
    chat.select_dir("first");
    let runner = chat.runtime.runner_for(&chat.owner);
    runner.run_turn("go to the other directory").await.unwrap();
    {
        let requests = provider.0.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].system_prompt.ends_with("FIRST_LOCAL"));
        assert!(requests[1].system_prompt.ends_with("NEXT_LOCAL"));
        assert!(!requests[1].system_prompt.contains("FIRST_LOCAL"));
        let messages = serde_json::to_string(&requests[1].messages).unwrap();
        assert!(messages.contains("Working directory from the next step: "));
        assert!(!messages.contains("NEXT_LOCAL"));
    }
    let path = chat.runtime.workspace_root.join("next/AGENTS.md");
    fs::write(&path, "EDITED_LOCAL").unwrap();
    runner.run_turn("edited").await.unwrap();
    fs::remove_file(&path).unwrap();
    runner.run_turn("removed").await.unwrap();
    chat.select_dir(".");
    runner.run_turn("reset").await.unwrap();
    {
        let requests = provider.0.lock().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[2].system_prompt.ends_with("EDITED_LOCAL"));
        for request in &requests[2..] {
            let wire = serde_json::to_string(&request.messages).unwrap();
            assert!(wire.contains("Working directory from the next step: "));
            assert!(!wire.contains("NEXT_LOCAL") && !wire.contains("EDITED_LOCAL"));
            assert!(!request.system_prompt.contains("NEXT_LOCAL"));
        }
        for request in &requests[3..] {
            assert!(!request.system_prompt.contains("EDITED_LOCAL"));
        }
    }
    let history = runner.config().store.load_messages(chat.owner.id).unwrap();
    let saved = serde_json::to_string(&history).unwrap();
    assert_eq!(saved.matches("NEXT_LOCAL").count(), 1);
    assert!(!saved.contains("EDITED_LOCAL"));
    chat.runtime.shutdown().await;
}

#[tokio::test]
async fn directory_guidance_follows_persisted_restrictions_from_a_second_window() {
    for change in ["project", "saved", "agent"] {
        let chat = Chat::new("allow").await;
        let sub = chat.runtime.workspace_root.join("inner");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("AGENTS.md"), "SELECTED_NESTED").unwrap();
        chat.select_dir("inner");
        let runner = chat.runtime.runner_for_agent(&chat.owner, Some("review"));
        runner.run_turn("first").await.unwrap();
        assert!(chat
            .recorder
            .last()
            .system_prompt
            .contains("SELECTED_NESTED"));
        let paths = &chat.runtime.loaded.paths;
        match change {
            "project" => {
                fs::write(&paths.project_config, "[permissions]\nread = \"deny\"\n").unwrap()
            }
            "agent" => fs::write(
                chat.runtime
                    .workspace_root
                    .join(".opencode/agents/review.md"),
                "---\nmode: primary\ntools: grep\n---\nRESTRICTED",
            )
            .unwrap(),
            _ => {
                chat.runtime
                    .repository
                    .upsert_approval(
                        &chat.runtime.workspace_key,
                        PermissionAction::Read,
                        "inner/AGENTS.md",
                        PermissionEffect::Deny,
                    )
                    .unwrap();
            }
        }
        runner.run_turn("second").await.unwrap();
        assert!(
            !chat
                .recorder
                .last()
                .system_prompt
                .contains("SELECTED_NESTED"),
            "{change}"
        );
        chat.runtime.shutdown().await;
    }
}

#[tokio::test]
async fn root_guidance_honors_new_saved_restrictions_without_activating_new_grants() {
    use PermissionEffect::{Allow, Ask, Deny};
    for change in [
        "logical",
        "absolute",
        "physical",
        "ask",
        "pinned",
        "fallback",
        "unrelated",
        "grant",
    ] {
        let chat = Chat::new(if change == "grant" { "ask" } else { "allow" }).await;
        let main = chat.runtime.runner_for(&chat.owner);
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
        let absolute = opencode_core::normalize_path(&chat.agent);
        let (pattern, effect) = match change {
            "absolute" => (absolute.as_str(), Deny),
            "ask" => (absolute.as_str(), Ask),
            "physical" => ("aGeNts.Md", Deny),
            "fallback" => ("CLAUDE.md", Deny),
            "unrelated" => ("other.txt", Deny),
            "grant" => (absolute.as_str(), Allow),
            _ => ("AGENTS.md", Deny),
        };
        let peer = SqliteRepository::open_existing(&chat.runtime.db_path)
            .unwrap()
            .unwrap();
        peer.upsert_approval(
            &chat.runtime.workspace_key,
            PermissionAction::Read,
            pattern,
            effect,
        )
        .unwrap();
        let mut expected = "FIXED_GLOBAL";
        match change {
            "pinned" => {}
            "physical" => {
                fs::remove_file(&chat.agent).unwrap();
                fs::write(chat.agent.with_file_name(pattern), [0xff; 4]).unwrap();
                if !chat.agent.exists() {
                    // A case-sensitive disk still has a genuinely absent primary.
                    expected = "FALLBACK_PROJECT";
                }
            }
            "fallback" => {
                fs::remove_file(&chat.agent).unwrap();
                fs::write(&chat.fallback, [0xff; 4]).unwrap();
            }
            "unrelated" => {
                fs::write(&chat.agent, "NEW_PROJECT").unwrap();
                expected = "NEW_PROJECT";
            }
            _ => fs::write(&chat.agent, [0xff; 4]).unwrap(),
        }
        for runner in [&main, &command] {
            runner.run_turn("after").await.unwrap();
            let prompt = chat.recorder.last().system_prompt;
            assert!(prompt.ends_with(expected), "{change}");
            assert!(!prompt.contains("STARTUP_PROJECT"));
            assert_eq!(
                prompt.contains("FALLBACK_PROJECT"),
                expected == "FALLBACK_PROJECT"
            );
        }
        chat.runtime.shutdown().await;
    }
}

#[tokio::test]
async fn root_guidance_drops_a_sample_if_saved_reads_change_during_review() {
    struct Revoke {
        peer: SqliteRepository,
        key: String,
        armed: AtomicBool,
    }
    #[async_trait]
    impl PermissionRequester for Revoke {
        fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
            if action == PermissionAction::Read
                && target.ends_with("/AGENTS.md")
                && self.armed.swap(false, Ordering::AcqRel)
            {
                self.peer
                    .upsert_approval(&self.key, action, "AGENTS.md", PermissionEffect::Deny)
                    .unwrap();
            }
            false
        }
        async fn request(
            &self,
            _: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            panic!("guidance must not ask for a new grant")
        }
    }
    let chat = Chat::new("allow").await;
    let mut config = chat.runtime.runner_for(&chat.owner).config().clone();
    let revoke = Arc::new(Revoke {
        peer: SqliteRepository::open_existing(&chat.runtime.db_path)
            .unwrap()
            .unwrap(),
        key: chat.runtime.workspace_key.clone(),
        armed: AtomicBool::new(true),
    });
    config.permission_requester = revoke.clone();
    let refresh = chat
        .runtime
        .instruction_source(&chat.owner, None, &config, "base".into());
    fs::write(&chat.agent, "MUST_NOT_FORWARD").unwrap();
    assert!(refresh().is_none());
    assert!(!revoke.armed.load(Ordering::Acquire));
    let next = refresh().unwrap();
    assert!(next.ends_with("FIXED_GLOBAL"));
    assert!(!next.contains("MUST_NOT_FORWARD") && !next.contains("FALLBACK_PROJECT"));
    chat.runtime.shutdown().await;
}
