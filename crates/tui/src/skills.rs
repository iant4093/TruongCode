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

use std::collections::BTreeMap;

use opencode_integrations::config::{ConfigScope, SkillDefinition};
use opencode_tools::skill::{render_available_skills, SkillInfo, SkillScope};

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
