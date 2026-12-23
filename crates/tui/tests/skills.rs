//! Runtime-level tests for T33 skills support.
//!
//! Each test builds a real [`Runtime`] over private temp roots and a custom
//! model catalog whose providers point at a closed loopback port (no request is
//! ever made, no network or real API key is involved). The assertions cover:
//!
//! * the no-skills baseline stays byte-for-byte unchanged (prompt + tool list);
//! * project + global `SKILL.md` files are listed by id/name/description in the
//!   system prompt without dumping any body, before `AGENTS.md` instructions
//!   and after model-specific addenda;
//! * the `skill` tool is registered only when skills exist, resolves project
//!   overrides and enforces the `read`/`skill:<id>` permission plus clean
//!   unknown-id errors;
//! * `@<skill-id>` mention guidance is present in the prompt.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;

use opencode_core::agent::{NoopFileTracker, NoopSnapshotManager};
use opencode_core::background_shells::BACKGROUND_SHELLS_PROMPT;
use opencode_core::event::EventBus;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_integrations::config::{ConfigPaths, BUNDLED_SYSTEM_PROMPT};
use opencode_tui::model_prompt::{optimize_system_prompt, META_ADDENDUM, MUSE_EMBER_ADDENDUM};
use opencode_tui::runtime::{
    canonicalize_workspace, compose_system_prompt, Runtime, RuntimeOptions,
};
use opencode_tui::skills::compose_system_prompt_with_skills;
use uuid::Uuid;

/// Marker embedded in the temp workspace's `AGENTS.md`.
const AGENTS_RULES: &str =
    "# Repository rules\n- Prefer small, focused diffs.\n- State assumptions in one line.";
/// GitHub-flavoured ids so mention-token handling (hyphens) is exercised.
const RELEASE_BODY: &str = "# Release notes workflow\n\n1. Group changes by user impact.\n2. Never mention internal refactors.\n\nRELEASE-BODY-MARKER\n";
const RELEASE_DESCRIPTION: &str = "Write user-facing release notes from the pending diff.";
const COMMIT_BODY: &str = "Commit body instructions.\n\nCOMMIT-BODY-MARKER\n";
const SHARED_GLOBAL_BODY: &str = "GLOBAL SHARED BODY\n";
const SHARED_PROJECT_BODY: &str = "PROJECT SHARED BODY\n";

/// Private temp roots plus a model catalog with Muse Ember and a non-Muse
/// Anthropic model. The `api_key_env` names are test-only so the process
/// environment can never supply a real key: the seeded temp `auth.toml` is the
/// only credential source.
struct SkillsEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    models_path: PathBuf,
    config_path: PathBuf,
}

impl SkillsEnv {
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
        env.write_config("muse-ember-1.1");
        std::fs::write(env.workspace.join("AGENTS.md"), format!("{AGENTS_RULES}\n"))
            .expect("write workspace AGENTS.md");
        let paths = env.paths();
        paths
            .auth_store()
            .save_api_key("meta", "t33-test-meta-key")
            .expect("seed temp meta auth");
        paths
            .auth_store()
            .save_api_key("anthropic", "t33-test-anthropic-key")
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
             api_key_env = \"OPENCODE_RS_T33_META_API_KEY\"\n\n\
             [[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"http://127.0.0.1:9\"\n\
             api_key_env = \"OPENCODE_RS_T33_ANTHROPIC_API_KEY\"\n\n\
             [[models]]\n\
             id = \"muse-ember-1.1\"\n\
             provider = \"meta\"\n\
             context_window = 1048576\n\
             max_output = 32768\n\n\
             [[models]]\n\
             id = \"claude-sonnet-4-5\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n";
        std::fs::write(&self.models_path, catalog).expect("write temp models.toml");
    }

    fn write_config(&self, default_model: &str) {
        let text = format!(
            "default_model = \"{default_model}\"\n\n\
             [agents.build]\n\
             model = \"{default_model}\"\n\n\
             [agents.plan]\n\
             model = \"{default_model}\"\n"
        );
        std::fs::write(&self.config_path, text).expect("write project opencode.toml");
    }

    fn write_skill(&self, scope: &str, id: &str, markdown: &str) {
        let paths = self.paths();
        let base = match scope {
            "global" => paths.global_skills_dir,
            "project" => paths.project_skills_dir,
            other => panic!("unknown skill scope {other}"),
        };
        let dir = base.join(id);
        std::fs::create_dir_all(&dir).expect("create skill dir");
        std::fs::write(dir.join("SKILL.md"), markdown).expect("write SKILL.md");
    }

    fn write_project_skill(&self, id: &str, name: &str, description: &str, body: &str) {
        self.write_skill(
            "project",
            id,
            &format!("---\nname: {name}\ndescription: {description}\n---\n{body}"),
        );
    }

    fn write_global_skill(&self, id: &str, name: &str, description: &str, body: &str) {
        self.write_skill(
            "global",
            id,
            &format!("---\nname: {name}\ndescription: {description}\n---\n{body}"),
        );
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
            .expect("build skills test runtime")
    }
}

/// Byte offset of `needle` in `prompt`; panics with the prompt on a miss.
fn position(prompt: &str, needle: &str) -> usize {
    prompt
        .find(needle)
        .unwrap_or_else(|| panic!("missing `{needle}` in prompt:\n{prompt}"))
}

/// Recording permission stub: every request is captured and the configured
/// decision/outcome is returned.
struct RecordingPermissions {
    outcome: Result<PermissionDecision, PermissionError>,
    requests: Mutex<Vec<PermissionRequest>>,
}

impl RecordingPermissions {
    fn allow() -> Arc<Self> {
        Arc::new(Self {
            outcome: Ok(PermissionDecision::Allow),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn deny() -> Arc<Self> {
        Arc::new(Self {
            outcome: Ok(PermissionDecision::Deny),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn recorded(&self) -> Vec<PermissionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for RecordingPermissions {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request);
        match &self.outcome {
            Ok(decision) => Ok(*decision),
            Err(PermissionError::Cancelled) => Err(PermissionError::Cancelled),
            Err(PermissionError::Unavailable) => Err(PermissionError::Unavailable),
            Err(PermissionError::Other(message)) => Err(PermissionError::Other(message.clone())),
        }
    }
}

/// Build a `ToolContext` for a runtime's workspace, with the given permissions.
fn tool_context(runtime: &Runtime, permissions: Arc<RecordingPermissions>) -> ToolContext {
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "skills-runtime-test".to_owned(),
        workspace_root: runtime.workspace_root.clone(),
        working_dir: runtime.workspace_root.clone(),
        agent_mode: runtime.mode,
        cancel: Default::default(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: permissions,
        events: EventBus::default(),
    }
}

fn tool_names(runtime: &Runtime) -> Vec<&str> {
    runtime.tools.iter().map(|tool| tool.name()).collect()
}

fn tool<'a>(runtime: &'a Runtime, name: &str) -> &'a Arc<dyn Tool> {
    runtime
        .tools
        .iter()
        .find(|tool| tool.name() == name)
        .unwrap_or_else(|| panic!("tool `{name}` is not registered: {:?}", tool_names(runtime)))
}

// ---------------------------------------------------------------------------
// Baseline: no skills -> unchanged prompt and tool list
// ---------------------------------------------------------------------------

/// T81: the runtime appends the background-shell guidance after skills and
/// before MCP/AGENTS instructions; tests compose it the same way.
fn with_background(prompt: String) -> String {
    compose_system_prompt(&prompt, BACKGROUND_SHELLS_PROMPT)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_without_skills_keeps_prompt_and_tools_unchanged() {
    let env = SkillsEnv::new();
    let runtime = env.build(Some("claude-sonnet-4-5")).await;

    let instructions = runtime.loaded.instructions.text.clone();
    let expected = compose_system_prompt(
        &with_background(BUNDLED_SYSTEM_PROMPT.to_owned()),
        &instructions,
    );
    assert_eq!(
        runtime.system_prompt, expected,
        "with no skills the prompt is the pre-T33 composition plus the T81 background-shell guidance"
    );
    assert!(!runtime.system_prompt.contains("Available skills"));
    assert!(!runtime.system_prompt.contains("<available_skills>"));
    assert!(!runtime.system_prompt.contains("<skill>"));
    assert_eq!(
        tool_names(&runtime),
        vec![
            "read",
            "cd",
            "write",
            "edit",
            "apply_patch",
            "glob",
            "grep",
            "list",
            "bash",
            "bash_output",
            "bash_wait",
            "bash_kill",
            "webfetch",
            "websearch",
            "todowrite",
        ],
        "no `skill` tool is advertised when no skills are loaded"
    );
    assert!(runtime.loaded.skills.is_empty());
    assert_eq!(
        compose_system_prompt(
            &with_background(compose_system_prompt_with_skills(
                &optimize_system_prompt(BUNDLED_SYSTEM_PROMPT, "claude-sonnet-4-5"),
                &runtime.loaded.skills,
                "",
            )),
            &instructions,
        ),
        runtime.system_prompt
    );

    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// Loaded global + project skills: prompt listing, ordering, tool registration
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_lists_skills_in_prompt_without_bodies_and_registers_the_skill_tool() {
    let env = SkillsEnv::new();
    env.write_global_skill(
        "commit-messages",
        "Commit Messages",
        "Draft concise conventional commit messages.",
        COMMIT_BODY,
    );
    env.write_global_skill(
        "shared",
        "Shared Global",
        "Global version that the project overrides.",
        SHARED_GLOBAL_BODY,
    );
    env.write_project_skill(
        "release-notes",
        "Release Notes",
        RELEASE_DESCRIPTION,
        RELEASE_BODY,
    );
    env.write_project_skill(
        "shared",
        "Shared Project",
        "Project version wins over the global skill.",
        SHARED_PROJECT_BODY,
    );

    let runtime = env.build(Some("muse-ember-1.1")).await;
    let prompt = &runtime.system_prompt;

    // --- listing: ids, names, descriptions (project override wins) ---------
    assert!(prompt.contains("## Available skills\n"));
    assert!(prompt.contains("<available_skills>"));
    assert!(prompt.contains("</available_skills>"));
    assert!(prompt.contains("<id>release-notes</id>"));
    assert!(prompt.contains("<name>Release Notes</name>"));
    assert!(prompt.contains(&format!("<description>{RELEASE_DESCRIPTION}</description>")));
    assert!(prompt.contains("<id>commit-messages</id>"));
    assert!(prompt.contains("<name>Commit Messages</name>"));
    assert!(prompt.contains("<id>shared</id>"));
    assert!(prompt.contains("<name>Shared Project</name>"));
    assert!(
        prompt.contains("<description>Project version wins over the global skill.</description>")
    );
    assert!(
        !prompt.contains("Shared Global"),
        "a project skill replaces the same-id global entry"
    );
    assert!(!prompt.contains("Global version that the project overrides."));
    // Only descriptions: no skill body may be auto-dumped into the prompt.
    for body_marker in [
        "RELEASE-BODY-MARKER",
        "COMMIT-BODY-MARKER",
        "GLOBAL SHARED BODY",
        "PROJECT SHARED BODY",
        "# Release notes workflow",
        "Commit body instructions.",
    ] {
        assert!(
            !prompt.contains(body_marker),
            "skill body leaked into the system prompt: {body_marker}"
        );
    }
    // The model is told how to load a skill, including @mention guidance.
    assert!(prompt.contains("Use the `skill` tool to load a skill's instructions"));
    assert!(prompt.contains("`@<skill-id>`"));
    assert!(prompt.contains("Always call the `skill` tool with the skill id"));
    // Sorted by id inside the block.
    let commit = position(prompt, "<id>commit-messages</id>");
    let release = position(prompt, "<id>release-notes</id>");
    let shared = position(prompt, "<id>shared</id>");
    assert!(commit < release && release < shared, "ids are sorted");

    // --- ordering: model addenda -> skills -> AGENTS.md last ---------------
    let ember = position(prompt, MUSE_EMBER_ADDENDUM.trim());
    let meta = position(prompt, META_ADDENDUM.trim());
    let skills = position(prompt, "## Available skills");
    let background = position(prompt, "## Background shells");
    let agents = position(prompt, AGENTS_RULES);
    assert!(
        ember < meta && meta < skills && skills < background && background < agents,
        "order must be Ember addendum, Meta addendum, skills, background shells, AGENTS.md"
    );
    assert!(
        prompt.ends_with(runtime.loaded.instructions.text.trim_end()),
        "AGENTS.md instructions stay last"
    );
    assert_eq!(
        prompt.matches("## Available skills").count(),
        1,
        "the skills section is added exactly once"
    );
    let instructions = runtime.loaded.instructions.text.clone();
    assert_eq!(
        runtime.system_prompt,
        compose_system_prompt(
            &with_background(compose_system_prompt_with_skills(
                &optimize_system_prompt(BUNDLED_SYSTEM_PROMPT, "muse-ember-1.1"),
                &runtime.loaded.skills,
                "",
            )),
            &instructions,
        ),
        "runtime prompt = optimize -> skills -> background shells -> AGENTS"
    );

    // --- tool registry: built-ins + skill (before any MCP tools) -----------
    assert_eq!(
        tool_names(&runtime),
        vec![
            "read",
            "cd",
            "write",
            "edit",
            "apply_patch",
            "glob",
            "grep",
            "list",
            "bash",
            "bash_output",
            "bash_wait",
            "bash_kill",
            "webfetch",
            "websearch",
            "todowrite",
            "skill",
        ]
    );
    let skill_tool = tool(&runtime, "skill");
    assert_eq!(skill_tool.permission_action(), Some(PermissionAction::Read));
    assert!(skill_tool.is_read_only());
    let definition = skill_tool.definition();
    assert_eq!(definition.name, "skill");
    assert_eq!(definition.parameters["required"], json!(["id"]));
    assert!(definition.description.contains("<skill_content>"));

    // The runner receives the same prompt and the skill tool.
    let session = runtime.create_session().expect("create session");
    let runner = runtime.runner_for(&session);
    assert_eq!(runner.config().system_prompt, runtime.system_prompt);
    assert!(
        runner
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "skill"),
        "the runner sees the skill tool"
    );

    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// Executing the runtime-registered tool
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_skill_tool_enforces_permission_and_reports_unknown_ids_cleanly() {
    let env = SkillsEnv::new();
    env.write_project_skill(
        "release-notes",
        "Release Notes",
        RELEASE_DESCRIPTION,
        RELEASE_BODY,
    );
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let skill_tool = tool(&runtime, "skill").clone();

    // Allowed: body + header, after a read permission on skill:<id>.
    let allow = RecordingPermissions::allow();
    let ctx = tool_context(&runtime, allow.clone());
    let output = skill_tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect("allowed skill loads");
    assert!(output
        .content
        .contains("<skill_content name=\"Release Notes\">"));
    assert!(output.content.contains("RELEASE-BODY-MARKER"));
    assert!(output.content.contains("Base directory for this skill:"));
    assert!(!output.content.contains("skill truncated"));
    let requests = allow.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Read);
    assert_eq!(requests[0].target, "skill:release-notes");

    // The @mention token resolves to the same skill.
    let allow_at = RecordingPermissions::allow();
    let ctx = tool_context(&runtime, allow_at.clone());
    let mentioned = skill_tool
        .execute(json!({"id": "@release-notes"}), &ctx)
        .await
        .expect("@mention token resolves");
    assert!(mentioned.content.contains("RELEASE-BODY-MARKER"));
    assert_eq!(allow_at.recorded()[0].target, "skill:release-notes");

    // Denied: no body ever returned.
    let deny = RecordingPermissions::deny();
    let ctx = tool_context(&runtime, deny.clone());
    let error = skill_tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect_err("denied skill permission must fail");
    assert!(matches!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            ..
        }
    ));
    assert!(!error.to_string().contains("RELEASE-BODY-MARKER"));
    assert_eq!(deny.recorded().len(), 1);

    // Unknown id: clean error listing available ids, no permission request.
    let allow_unknown = RecordingPermissions::allow();
    let ctx = tool_context(&runtime, allow_unknown.clone());
    let error = skill_tool
        .execute(json!({"id": "missing-skill"}), &ctx)
        .await
        .expect_err("unknown skill must fail");
    match &error {
        ToolError::NotFound(message) => {
            assert!(message.contains("unknown skill `missing-skill`"));
            assert!(message.contains("release-notes"));
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
    assert!(allow_unknown.recorded().is_empty());

    // Traversal-ish ids never resolve to files on disk.
    for probe in [
        "../AGENTS.md",
        "release-notes/../../AGENTS.md",
        "/etc/passwd",
    ] {
        let allow_probe = RecordingPermissions::allow();
        let ctx = tool_context(&runtime, allow_probe.clone());
        let error = skill_tool
            .execute(json!({"id": probe}), &ctx)
            .await
            .expect_err("traversal probe must fail");
        assert!(
            matches!(error, ToolError::NotFound(_)),
            "probe {probe}: {error:?}"
        );
        assert!(!error.to_string().contains("Repository rules"));
        assert!(allow_probe.recorded().is_empty());
    }

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_skill_overrides_global_for_tool_execution_too() {
    let env = SkillsEnv::new();
    env.write_global_skill(
        "shared",
        "Shared Global",
        "Global description.",
        "GLOBAL-SHARED-BODY\n",
    );
    env.write_project_skill(
        "shared",
        "Shared Project",
        "Project description.",
        "PROJECT-SHARED-BODY\n",
    );

    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    assert_eq!(runtime.loaded.skills.len(), 1, "one overridden entry");
    let skill_tool = tool(&runtime, "skill").clone();
    let allow = RecordingPermissions::allow();
    let ctx = tool_context(&runtime, allow);

    let output = skill_tool
        .execute(json!({"id": "shared"}), &ctx)
        .await
        .expect("overridden skill loads");
    assert!(output.content.contains("PROJECT-SHARED-BODY"));
    assert!(!output.content.contains("GLOBAL-SHARED-BODY"));
    assert!(output
        .content
        .contains("<skill_content name=\"Shared Project\">"));
    assert_eq!(output.metadata["scope"], json!("project"));

    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// Mention guidance reaches a non-Muse prompt too (model-agnostic section)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_muse_runtime_appends_skills_after_the_unchanged_base_prompt() {
    let env = SkillsEnv::new();
    env.write_project_skill(
        "release-notes",
        "Release Notes",
        RELEASE_DESCRIPTION,
        RELEASE_BODY,
    );
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let prompt = &runtime.system_prompt;

    // Non-Muse models keep the base prompt untouched; the skills section is
    // simply appended before the AGENTS instructions.
    assert!(prompt.starts_with(BUNDLED_SYSTEM_PROMPT.trim_end()));
    assert!(!prompt.contains(MUSE_EMBER_ADDENDUM.trim()));
    assert!(!prompt.contains(META_ADDENDUM.trim()));
    let skills = position(prompt, "## Available skills");
    let agents = position(prompt, AGENTS_RULES);
    assert!(skills < agents, "skills before AGENTS.md");
    assert!(prompt.ends_with(runtime.loaded.instructions.text.trim_end()));
    assert_eq!(
        prompt.matches("## Available skills").count(),
        1,
        "one skills section"
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skill_guidance_honors_manual_denied_and_primary_tool_scopes() {
    let env = SkillsEnv::new();
    env.write_skill("project","manual","---\nname: Manual\ndescription: Manual-only description\ndisable-model-invocation: yes\n---\nBody for explicit use");
    env.write_skill("project","invisible","---\ndescription: Metadata-only description\nmetadata:\n  opencode/autoinvoke: false\n---\nPrivate workflow");
    env.write_project_skill(
        "blocked",
        "Blocked",
        "Forbidden description",
        "Forbidden body",
    );
    env.write_project_skill("path-deny", "Denied", "Denied by ancestor", "Do not send");
    env.write_project_skill("normal", "Normal", "Visible description", "Visible body");
    let dir = env.paths().project_agents_dir;
    std::fs::create_dir_all(&dir).unwrap();
    for (id, flags) in [
        ("reader", "tools: read, glob"),
        (
            "restricted",
            "tools: skill, read\npermission:\n  read: deny",
        ),
        ("helper", "tools: read, skill"),
    ] {
        std::fs::write(
            dir.join(format!("{id}.md")),
            format!("---\ndescription: Profile\nmode: primary\n{flags}\n---\nPROFILE-{id}"),
        )
        .unwrap();
    }
    let policy = env.paths().global_config;
    std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
    std::fs::write(
        &policy,
        r#"[permissions]
read = { "*" = "allow", "skill:blocked" = "deny", "**/skills/path-deny" = "deny" }
"#,
    )
    .unwrap();
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let session = runtime.create_session().unwrap();
    let runner = runtime.runner_for(&session);
    for prompt in [&runtime.system_prompt, &runner.config().system_prompt] {
        assert!(prompt.contains("Visible description"));
        assert!(prompt.trim_end().ends_with(AGENTS_RULES));
        for private in [
            "Manual-only",
            "Metadata-only",
            "Forbidden",
            "Denied by ancestor",
            "Visible body",
            "<id>blocked</id>",
            "<id>invisible</id>",
        ] {
            assert!(!prompt.contains(private), "{private}");
        }
    }
    for (id, allowed) in [("reader", false), ("restricted", false), ("helper", true)] {
        let custom = runtime.runner_for_agent(&session, Some(id));
        let prompt = &custom.config().system_prompt;
        assert!(prompt.contains(&format!("PROFILE-{id}")));
        assert_eq!(prompt.contains("Visible description"), allowed, "{id}");
        assert!(prompt.trim_end().ends_with(AGENTS_RULES));
    }
    let mut ctx = tool_context(&runtime, RecordingPermissions::allow());
    ctx.permission_requester = runtime.permission_requester.clone();
    let skill = tool(&runtime, "skill");
    for id in ["manual", "invisible"] {
        assert!(skill
            .execute(json!({"id":format!("@{id}")}), &ctx)
            .await
            .is_ok());
    }
    for id in ["blocked", "path-deny"] {
        assert!(matches!(
            skill.execute(json!({"id":id}), &ctx).await,
            Err(ToolError::PermissionDenied { .. })
        ));
    }
    let unknown = skill
        .execute(json!({"id":"unknown"}), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("normal"));
    for hidden in ["blocked", "path-deny", "manual", "invisible"] {
        assert!(!unknown.contains(hidden), "{hidden}");
    }
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_runner_refreshes_its_first_last_and_manual_skills_without_stale_suggestions() {
    let env = SkillsEnv::new();
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let session = runtime.create_session().unwrap();
    let snapshot = || {
        let runner = runtime.runner_for(&session);
        let config = runner.config();
        (
            config.system_prompt.clone(),
            config.tools.iter().any(|tool| tool.name() == "skill"),
        )
    };
    let before = snapshot();
    assert!(!before.1);
    env.write_project_skill("dynamic", "Dynamic", "First description", "Not in prompt");
    let first = snapshot();
    assert!(first.1 && first.0.contains("First description") && !first.0.contains("Not in prompt"));
    env.write_project_skill(
        "dynamic",
        "Dynamic",
        "Revised description",
        "Even newer body",
    );
    let second = snapshot();
    assert!(second.0.contains("Revised description") && !second.0.contains("First description"));
    env.write_skill(
        "project",
        "dynamic",
        "---\nmetadata:\n  opencode/autoinvoke: false\ndescription: Hidden description\n---\nBody",
    );
    let manual = snapshot();
    assert!(manual.1);
    assert_eq!(manual.0, before.0);
    std::fs::remove_file(env.paths().project_skills_dir.join("dynamic/SKILL.md")).unwrap();
    assert_eq!(snapshot(), before);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_neighbor_cannot_restore_deleted_skills_or_overwrite_current_edits() {
    let env = SkillsEnv::new();
    env.write_project_skill("gone", "Gone", "Gone description", "Deleted content");
    env.write_project_skill("active", "Active", "Old description", "Original");
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let skill = tool(&runtime, "skill");
    let ctx = tool_context(&runtime, RecordingPermissions::allow());
    std::fs::remove_file(env.paths().project_skills_dir.join("gone/SKILL.md")).unwrap();
    env.write_project_skill("active", "Active", "Current description", "New content");
    env.write_skill("project", "broken", "---\ndescription: broken\n");
    let gone = skill.execute(json!({"id":"gone"}), &ctx).await;
    assert!(matches!(gone, Err(ToolError::NotFound(_))));
    assert!(skill
        .execute(json!({"id":"active"}), &ctx)
        .await
        .unwrap()
        .content
        .contains("New content"));
    let session = runtime.create_session().unwrap();
    let runner = runtime.runner_for(&session);
    assert!(!runner.config().system_prompt.contains("Gone description"));
    assert!(runner
        .config()
        .system_prompt
        .contains("Current description"));
    runtime.shutdown().await;
}

#[test]
fn skill_mentions_preserve_compatible_case_without_expanding_managed_slugs() {
    use opencode_integrations::config::{valid_skill_mention_id, validate_skill_id_format};
    assert!(valid_skill_mention_id("Release.v2_tools-1"));
    assert!(validate_skill_id_format("Release.v2_tools-1").is_err());
    assert!(valid_skill_mention_id(&"A".repeat(64)));
    assert!(!valid_skill_mention_id(&"A".repeat(65)));
    for invalid in [
        "",
        "SKILL",
        "Skills",
        ".internal",
        "A.",
        "../share",
        "a/b",
        "a\\b",
        "a b",
        "a\tb",
        "a\nb",
        "CON.txt",
        "LPT1",
        "@",
        ":foo",
        "café",
        "a\u{202e}b",
    ] {
        assert!(!valid_skill_mention_id(invalid), "{invalid:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compatibility_refresh_respects_explicit_consent_manual_only_and_denied_skills() {
    let env = SkillsEnv::new();
    let base = env.workspace.join(".agents/skills");
    std::fs::create_dir_all(base.join("hidden")).unwrap();
    std::fs::write(
        base.join("normal.md"),
        "---\ndescription: Visible addition\n---\nSecret details",
    )
    .unwrap();
    std::fs::write(
        base.join("manual.md"),
        "---\ndescription: Manual addition\ndisable-model-invocation: true\n---\nRequested details",
    )
    .unwrap();
    std::fs::write(
        base.join("hidden/SKILL.md"),
        "---\ndescription: Denied addition\n---\nDenied details",
    )
    .unwrap();
    let policy = env.paths().global_config;
    std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
    std::fs::write(&policy,"compatible_skills = true\n[permissions]\nread = { \"*\" = \"allow\", \"**/skills/hidden\" = \"deny\" }\n").unwrap();
    let runtime = env.build(Some("claude-sonnet-4-5")).await;
    let session = runtime.create_session().unwrap();
    let snapshot = || {
        let runner = runtime.runner_for(&session);
        let config = runner.config();
        (
            config.system_prompt.clone(),
            config.tools.iter().any(|t| t.name() == "skill"),
        )
    };
    let (visible, registered) = snapshot();
    assert!(registered);
    assert!(visible.contains("Visible addition"));
    for hidden in [
        "Manual addition",
        "Denied addition",
        "Secret details",
        "Requested details",
    ] {
        assert!(!visible.contains(hidden));
    }
    assert!(visible.find("Visible addition") < visible.find(AGENTS_RULES));
    let handle = tool(&runtime, "skill");
    let ctx = tool_context(&runtime, RecordingPermissions::allow());
    let args = json!({"id":"manual"});
    assert!(handle
        .execute(args.clone(), &ctx)
        .await
        .unwrap()
        .content
        .contains("Requested details"));
    let original = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("compatible_skills = false\n{original}"),
    )
    .unwrap();
    let disabled = snapshot();
    assert!(!disabled.1 && !disabled.0.contains("Visible addition"));
    assert!(matches!(
        handle.execute(args.clone(), &ctx).await,
        Err(ToolError::NotFound(_))
    ));
    std::fs::write(&env.config_path, original).unwrap();
    assert!(snapshot().1);
    std::fs::remove_file(&policy).unwrap();
    assert!(!snapshot().1);
    assert!(matches!(
        handle.execute(args, &ctx).await,
        Err(ToolError::NotFound(_))
    ));
    runtime.shutdown().await;
}
