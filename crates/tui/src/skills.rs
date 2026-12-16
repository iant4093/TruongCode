//! Runtime skill wiring (T33): loaded config skills → `SkillInfo`s, the
//! concise **Available skills** system-prompt section and prompt composition.
//!
//! `opencode-integrations` loads `.opencode/skills/<id>/SKILL.md` (project) and
//! `<global config>/skills/<id>/SKILL.md` (global, project overrides global)
//! into `LoadedConfig::skills`. This module turns that map into the in-memory
//! registry handed to the `skill` tool ([`opencode_tools::skill::SkillTool`])
//! and renders only skill ids, names and bounded descriptions into the system
//! prompt. Skill bodies are never auto-dumped into the prompt: the model must
//! call the `skill` tool with the skill id, which the prompt explicitly tells
//! it to do when a task matches a description or the user references
//! `@<skill-id>` (the token the desktop composer inserts for a skill mention).
//!
//! Prompt ordering is preserved: model-specific addenda come from
//! [`crate::model_prompt::optimize_system_prompt`], then the skills section is
//! appended, and `AGENTS.md` instructions always stay last. With no skills the
//! prompt is byte-for-byte identical to the pre-T33 composition.
//!
//! T86 adds [`LiveSkillTool`]: the TUI runtime is long-lived, so the `skill`
//! tool re-reads the skill directories on every definition/execute call instead
//! of freezing the registry at `Runtime::build` time. A `SKILL.md` created,
//! edited or deleted while the TUI is running is therefore visible to the next
//! `skill` call (and falls back to the build-time registry if the strict
//! loader fails). The system-prompt listing and the tool's registration are
//! still fixed at build time: restart (or rebuild the runtime, e.g. by
//! switching models) to refresh those, and note the live reload uses the same
//! strict loader as T33.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::Value;

use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use opencode_integrations::config::{load_skills, ConfigPaths, ConfigScope, SkillDefinition};
use opencode_tools::skill::{
    render_available_skills, SkillInfo, SkillScope, SkillTool, SKILL_TOOL_NAME,
};

use crate::runtime::compose_system_prompt;

/// Convert the loaded skill map into the `skill` tool's registry (sorted by
/// skill id; project skills already replaced same-id global skills in the
/// loader).
pub fn skill_infos(skills: &BTreeMap<String, SkillDefinition>) -> Vec<SkillInfo> {
    skills
        .values()
        .map(|skill| SkillInfo {
            id: skill.id.clone(),
            name: skill.name.clone(),
            description: skill.description.clone(),
            body: skill.body.clone(),
            path: skill.path.clone(),
            scope: match skill.scope {
                ConfigScope::Global => SkillScope::Global,
                ConfigScope::Project => SkillScope::Project,
            },
        })
        .collect()
}

/// Render the **Available skills** prompt section, or `None` when no skills
/// are loaded (so the base prompt stays unchanged).
pub fn skills_prompt_section(skills: &BTreeMap<String, SkillDefinition>) -> Option<String> {
    render_available_skills(&skill_infos(skills))
}

/// Compose the runtime system prompt from the model-optimized base prompt, the
/// optional skills listing and the layered `AGENTS.md` instructions.
///
/// Order: `system_prompt` (model addenda applied) → **Available skills** →
/// `instructions` (always last). Every piece is optional; with no skills and
/// no instructions the base prompt is returned byte-for-byte unchanged.
pub fn compose_system_prompt_with_skills(
    system_prompt: &str,
    skills: &BTreeMap<String, SkillDefinition>,
    instructions: &str,
) -> String {
    let prompt = match skills_prompt_section(skills) {
        Some(section) => compose_system_prompt(system_prompt, &section),
        None => system_prompt.to_owned(),
    };
    compose_system_prompt(&prompt, instructions)
}

/// The runtime's live `skill` tool (T86).
///
/// Holds the config paths plus the registry captured when the runtime was
/// built. Every definition/execute call reloads the skill directories through
/// the same strict loader T33 uses, so a TUI session that stays open sees a
/// skill added, edited or removed on disk without a restart. When the reload
/// fails (for example another skill file was edited into malformed
/// frontmatter after startup) the tool keeps using the build-time registry
/// instead of dropping the last known good skills.
#[derive(Debug, Clone)]
pub struct LiveSkillTool {
    paths: ConfigPaths,
    fallback: BTreeMap<String, SkillInfo>,
}

impl LiveSkillTool {
    /// Build the live tool from the paths and skills loaded by `Runtime::build`.
    pub fn new(paths: ConfigPaths, skills: &BTreeMap<String, SkillDefinition>) -> Self {
        let fallback = skill_infos(skills)
            .into_iter()
            .map(|skill| (skill.id.clone(), skill))
            .collect();
        Self { paths, fallback }
    }

    /// A `SkillTool` over the skill files as they exist on disk right now.
    fn current(&self) -> SkillTool {
        match load_skills(&self.paths) {
            Ok(skills) => SkillTool::new(skill_infos(&skills)),
            Err(_) => SkillTool::new(self.fallback.values().cloned().collect::<Vec<_>>()),
        }
    }
}

#[async_trait]
impl Tool for LiveSkillTool {
    fn name(&self) -> &str {
        SKILL_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        self.current().definition()
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.current().execute(args, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use opencode_core::agent::{NoopFileTracker, NoopSnapshotManager};
    use opencode_core::event::EventBus;
    use opencode_core::mode::AgentMode;
    use opencode_core::permission::{
        PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
    };
    use serde_json::json;
    use tempfile::TempDir;
    use uuid::Uuid;

    struct AllowAll {
        targets: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl PermissionRequester for AllowAll {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.targets
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(request.target);
            Ok(PermissionDecision::Allow)
        }
    }

    struct Fixture {
        _dir: TempDir,
        paths: ConfigPaths,
        workspace: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let workspace = dir.path().join("workspace");
            fs::create_dir_all(&workspace).expect("workspace");
            let paths = ConfigPaths::from_roots(
                dir.path().join("config"),
                dir.path().join("data"),
                &workspace,
            );
            Self {
                _dir: dir,
                paths,
                workspace,
            }
        }

        fn write_project_skill(&self, id: &str, body: &str) {
            let folder = self.paths.project_skills_dir.join(id);
            fs::create_dir_all(&folder).expect("skill folder");
            fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {id}\ndescription: {id} description\n---\n\n{body}\n"),
            )
            .expect("write skill");
        }

        fn context(&self, permissions: Arc<AllowAll>) -> ToolContext {
            ToolContext {
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "t86-live-skill-test".to_owned(),
                workspace_root: self.workspace.clone(),
                working_dir: self.workspace.clone(),
                agent_mode: AgentMode::Build,
                cancel: Default::default(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: permissions,
                events: EventBus::default(),
            }
        }
    }

    #[tokio::test]
    async fn live_skill_tool_reads_the_registry_at_call_time() {
        let fixture = Fixture::new();
        fixture.write_project_skill("notes", "NOTES_V1");
        let loaded = load_skills(&fixture.paths).expect("load skills");
        let tool = LiveSkillTool::new(fixture.paths.clone(), &loaded);
        let permissions = Arc::new(AllowAll {
            targets: Mutex::new(Vec::new()),
        });
        let ctx = fixture.context(Arc::clone(&permissions));

        assert_eq!(tool.name(), "skill");
        assert_eq!(tool.definition().name, "skill");
        assert!(tool.is_read_only());
        assert_eq!(tool.permission_action(), Some(PermissionAction::Read));

        // Baseline: the skill captured at build time is resolvable.
        let first = tool
            .execute(json!({"id": "notes"}), &ctx)
            .await
            .expect("baseline skill loads");
        assert!(first.content.contains("NOTES_V1"));
        assert_eq!(
            permissions.targets.lock().expect("targets").as_slice(),
            ["skill:notes"]
        );

        // Edit the file on disk while the runtime/tool stays alive: the next
        // call sees the new body without any runtime rebuild.
        fixture.write_project_skill("notes", "NOTES_V2_EDITED");
        let second = tool
            .execute(json!({"id": "notes"}), &ctx)
            .await
            .expect("edited skill loads");
        assert!(second.content.contains("NOTES_V2_EDITED"));
        assert!(!second.content.contains("NOTES_V1"));

        // A skill created after the runtime was built is resolvable live too.
        fixture.write_project_skill("fresh", "FRESH_BODY");
        let created = tool
            .execute(json!({"id": "fresh"}), &ctx)
            .await
            .expect("new skill loads live");
        assert!(created.content.contains("FRESH_BODY"));

        // A skill deleted on disk stops resolving on the next call.
        fs::remove_dir_all(fixture.paths.project_skills_dir.join("fresh")).expect("delete fresh");
        let error = tool
            .execute(json!({"id": "fresh"}), &ctx)
            .await
            .expect_err("deleted skill must not resolve");
        assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");

        // A malformed edit falls back to the build-time registry instead of
        // dropping the last known good skills.
        fs::write(
            fixture.paths.project_skills_dir.join("notes/SKILL.md"),
            "---\ndescription: \"unterminated\n---\nBROKEN\n",
        )
        .expect("malformed skill");
        let fallback = tool
            .execute(json!({"id": "notes"}), &ctx)
            .await
            .expect("fallback registry resolves");
        assert!(fallback.content.contains("NOTES_V1"));

        // The @mention form and traversal probes keep their T33 semantics.
        let recorded = permissions.targets.lock().expect("targets").len();
        let probe = tool
            .execute(json!({"id": "../notes"}), &ctx)
            .await
            .expect_err("traversal id must not resolve");
        assert!(matches!(probe, ToolError::NotFound(_)), "{probe:?}");
        assert_eq!(
            permissions.targets.lock().expect("targets").len(),
            recorded,
            "unknown ids ask for no permission"
        );
    }
}
