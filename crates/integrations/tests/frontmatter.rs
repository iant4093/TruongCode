//! Exercise the actual Markdown loaders and their tolerant Settings inventories.
use opencode_integrations::config::{
    load_commands, load_custom_agents, load_custom_commands, load_custom_skill_manager,
    load_skills, ConfigError, ConfigPaths, ConfigScope, CustomAgentToolPolicy,
};
use std::{fs, path::Path};
use tempfile::TempDir;

fn fixture() -> (TempDir, ConfigPaths) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("project");
    fs::create_dir_all(&workspace).unwrap();
    let paths = ConfigPaths::from_roots(
        root.path().join("config"),
        root.path().join("data"),
        workspace,
    );
    (root, paths)
}

fn write(path: &Path, source: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

#[test]
fn command_prose_accepts_leading_tags_and_yaml_indicators_without_evaluation() {
    let (_root, paths) = fixture();
    let command = paths.project_commands_dir.join("bisect.md");
    for prose in [
        "[Team: Core] Review changes",
        "{Team} Review changes",
        "[User's] Follow up",
        "[代码] 审核变更",
        "`git bisect` helper",
        "@scope helper",
        "*important* step",
        "% done",
        "Review changes. Keywords: review, audit",
    ] {
        write(&command, &format!(
            "\u{feff}---\r\ndescription: {prose}\r\nargument-hint: [file:line] target\r\nsubtask: true\r\n---\r\nCheck $ARGUMENTS\r\n"
        ));
        let commands = load_commands(&paths).unwrap();
        let loaded = &commands["bisect"];
        assert_eq!(loaded.description.as_deref(), Some(prose));
        assert_eq!(loaded.argument_hint.as_deref(), Some("[file:line] target"));
        assert_eq!(loaded.body, "Check $ARGUMENTS");
        assert!(loaded.subtask);
        assert_eq!(loaded.scope, ConfigScope::Project);
        let managed = load_custom_commands(&paths).unwrap();
        assert_eq!(managed.commands["bisect"], *loaded);
    }
}

#[test]
fn block_text_respects_explicit_indent_comments_and_the_end_of_the_header() {
    let (_root, paths) = fixture();
    let path = paths.global_commands_dir.join("explain.md");
    write(&path, "---\ndescription: |2- # example: hint\n  @team\n  *review* instructions\nargument_hint: >+2\n  [path] file\n  or directory\nsubtask: false\n---\nBody\n  body indentation\n---");
    let commands = load_commands(&paths).unwrap();
    let command = &commands["explain"];
    assert_eq!(
        command.description.as_deref(),
        Some("@team *review* instructions")
    );
    assert_eq!(
        command.argument_hint.as_deref(),
        Some("[path] file or directory")
    );
    assert_eq!(command.body, "Body\n  body indentation\n---");
    assert!(!command.subtask);
    for header in ["|2-\n short", ">\n   deeper\n shallow", "|-0\n  invalid"] {
        write(&path, &format!("---\ndescription: {header}\n---\nbody"));
        assert!(
            matches!(load_commands(&paths), Err(ConfigError::Parse { .. })),
            "{header}"
        );
    }
}

#[test]
fn agent_prose_preserves_tool_restrictions_and_block_text_is_never_a_setting() {
    let (_root, paths) = fixture();
    write(&paths.global_agents_dir.join("audit.md"),
        "---\ndescription: [Team] Review: changes\nprompt: |- # see: docs\n  tools: write\n  mode: primary\nmode: subagent\ntools:\n  read: true\n  write: false\npermission:\n  edit: deny\n---\nReview carefully.\n");
    let loaded = load_custom_agents(&paths).unwrap();
    // The Markdown body supplies the prompt. The ignored prompt metadata
    // gets exactly one advisory, with none for the indented prose.
    assert_eq!(
        loaded.notices,
        [format!(
            "custom agent `audit` (`{}`): ignored unsupported field(s) prompt",
            paths.global_agents_dir.join("audit.md").display()
        )]
    );
    let agent = &loaded.agents["audit"];
    assert_eq!(agent.description, "[Team] Review: changes");
    assert_eq!(agent.mode.as_str(), "subagent");
    assert_eq!(
        agent.tools,
        CustomAgentToolPolicy::Disable(vec!["write".into()])
    );
    assert_eq!(agent.permissions.len(), 1);
    assert_eq!(agent.body, "Review carefully.");
}

#[test]
fn native_and_opt_in_skills_fold_commented_descriptions_and_keep_manual_only_metadata() {
    let (_root, paths) = fixture();
    let source = "\u{feff}---\r\nname: Review\r\ndescription: >- # see: docs\r\n  [Team] Check:\r\n  @scope changes\r\nmetadata:\r\n  opencode/autoinvoke: false\r\n---\r\nReview the change.\r\n";
    write(&paths.project_skills_dir.join("native/SKILL.md"), source);
    write(
        &paths.workspace_root.join(".agents/skills/extra/SKILL.md"),
        source,
    );
    assert_eq!(load_skills(&paths).unwrap().len(), 1);
    write(&paths.global_config, "compatible_skills = true\n");
    let manager = load_custom_skill_manager(&paths).unwrap();
    assert!(manager.notices.is_empty(), "{:?}", manager.notices);
    for id in ["native", "extra"] {
        let skill = &manager.skills[id];
        assert_eq!(
            skill.description.as_deref(),
            Some("[Team] Check: @scope changes")
        );
        assert_eq!(skill.scope, ConfigScope::Project);
        assert!(!skill.autoinvoke);
        assert_eq!(skill.body, "Review the change.");
    }
    assert_eq!(manager.entries.len(), 1, "compatible files stay read-only");
    write(
        &paths.workspace_root.join(".agents/skills/extra/SKILL.md"),
        &format!(
            "---\ndescription: >- # folded\n  {}\n---\nbody",
            "x".repeat(16 * 1024)
        ),
    );
    let manager = load_custom_skill_manager(&paths).unwrap();
    assert!(!manager.skills.contains_key("extra"));
    assert!(manager.skills.contains_key("native"));
    assert!(!manager.notices.is_empty());
}

#[test]
fn malformed_or_structured_values_remain_typed_errors_and_cannot_enable_behavior() {
    let (_root, paths) = fixture();
    let command = paths.global_commands_dir.join("bad.md");
    for entry in [
        "description: [Tag} text",
        "description: [unclosed",
        "description: [[nested]] text",
        "description: [read, write]",
        "description: [\"a] b\"] text",
        "description: ['quoted'] text",
        "description: [#comment] text",
        "description: [Team] # trailing: note",
        "description: {tool: read} trailing",
        "description: [a, b] trailing",
        "description: {providerID: test, model: example}",
        "model: [Team] override",
        "subtask: [true] run",
        "tools: [read] run",
        "arg: [nested, ignored]",
        "metadata:\n  opencode/autoinvoke: [false] text",
    ] {
        write(&command, &format!("---\n{entry}\n---\nbody"));
        for _ in 0..2 {
            assert!(
                matches!(load_commands(&paths), Err(ConfigError::Parse { path, .. }) if path == command),
                "{entry}"
            );
        }
        assert!(load_custom_commands(&paths).unwrap().commands.is_empty());
    }
    write(
        &paths.project_agents_dir.join("unsafe.md"),
        "---\ndescription: [Team] Audit\npermission: {edit: allow} trailing\n---\nbody",
    );
    let agents = load_custom_agents(&paths).unwrap();
    assert!(agents.agents.is_empty());
    assert!(!agents.notices.is_empty());
    let skill = paths.global_skills_dir.join("unsafe/SKILL.md");
    write(
        &skill,
        "---\ndescription: [Tag] Read\nmetadata: {opencode/autoinvoke: true}\n---\nbody",
    );
    assert!(matches!(load_skills(&paths), Err(ConfigError::Parse { path, .. }) if path == skill));
}
