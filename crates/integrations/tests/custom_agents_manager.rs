//! Integration tests for the T82 custom-agents manager: tolerant listing
//! (project/global rows, shadowing, aliases, disabled rows, preserved
//! frontmatter), safe create/edit/delete, validation and symlink safety.
//!
//! Every test builds explicit temp roots through [`ConfigPaths::from_roots`] so
//! the real home directory is never touched.

use std::fs;
use std::path::Path;

use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_integrations::config::{
    delete_custom_agent, load_custom_agent_manager, load_custom_agents, save_custom_agent,
    validate_agent_description, validate_agent_name, validate_agent_name_format,
    validate_agent_prompt, AgentStoreError, ConfigPaths, ConfigScope, CustomAgentInput,
    CustomAgentMode, CustomAgentToolPolicy, CUSTOM_AGENT_MAX_BYTES,
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    paths: ConfigPaths,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).expect("create workspace");
        let paths = ConfigPaths::from_roots(
            dir.path().join("config"),
            dir.path().join("data"),
            &workspace,
        );
        Self { dir, paths }
    }

    fn write(&self, path: &Path, content: &str) {
        assert!(
            path.starts_with(self.dir.path()),
            "fixture must stay in tempdir"
        );
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(path, content).expect("write file");
    }

    fn project(&self, name: &str) -> std::path::PathBuf {
        self.paths.project_agents_dir.join(format!("{name}.md"))
    }

    fn global(&self, name: &str) -> std::path::PathBuf {
        self.paths.global_agents_dir.join(format!("{name}.md"))
    }
}

fn input(name: &str, scope: ConfigScope) -> CustomAgentInput {
    CustomAgentInput {
        name: name.to_owned(),
        description: "Reviews changes against the team checklist".to_owned(),
        mode: CustomAgentMode::All,
        model: None,
        tools: CustomAgentToolPolicy::Inherit,
        permissions: Vec::new(),
        temperature: None,
        steps: None,
        prompt: "You are a careful reviewer. Report findings with file paths.".to_owned(),
        hidden: false,
        scope,
    }
}

fn invalid_message(error: &AgentStoreError) -> String {
    match error {
        AgentStoreError::Invalid(message) => message.clone(),
        other => panic!("expected AgentStoreError::Invalid, got: {other}"),
    }
}

fn agent_md(description: &str, body: &str) -> String {
    format!("---\ndescription: {description}\n---\n{body}\n")
}

#[test]
fn manager_lists_project_global_rows_with_shadowing_alias_hidden_and_extra_fields() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.paths.project_agents_dir.join("reviewer.md"),
        "---\ndescription: Project reviewer\nmode: primary\nmodel: claude-sonnet-4-5\ntools: read, glob, grep\ntemperature: 0.2\nsteps: 7\ncolor: blue\npermission:\n  edit: ask\n  bash: deny\n---\nProject reviewer prompt.\n",
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("coach.md"),
        "---\ndescription: Canonical coach\nmode: all\n---\nCanonical coach prompt.\n",
    );
    fixture.write(
        &fixture.paths.project_agent_alias_dir.join("coach.md"),
        "---\ndescription: Alias coach\n---\nAlias coach prompt.\n",
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("reviewer.md"),
        "---\ndescription: Global reviewer\ntools:\n  write: false\n  bash: false\n---\nGlobal reviewer prompt.\n",
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("helper.md"),
        "---\ndescription: Global helper\nmode: subagent\n---\nGlobal helper prompt.\n",
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("sleepy.md"),
        "---\ndescription: Disabled helper\nhidden: true\n---\nDisabled prompt.\n",
    );

    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    // Effective map: project overrides global; canonical `agents/` wins over
    // `agent/`; hidden rows are not loaded.
    assert_eq!(
        loaded.agents.keys().map(String::as_str).collect::<Vec<_>>(),
        ["coach", "helper", "reviewer"]
    );
    assert_eq!(loaded.agents["coach"].body, "Canonical coach prompt.");
    assert_eq!(loaded.agents["reviewer"].scope, ConfigScope::Project);
    assert_eq!(loaded.agents["helper"].mode, CustomAgentMode::Subagent);

    // Row order: name-sorted; project rows first (canonical then alias), then global.
    let rows: Vec<(&str, &str, bool, bool, bool, bool)> = loaded
        .entries
        .iter()
        .map(|entry| {
            (
                entry.definition.name.as_str(),
                if entry.definition.scope == ConfigScope::Project {
                    "project"
                } else {
                    "global"
                },
                entry.alias,
                entry.shadowed,
                entry.overrides_global,
                entry.hidden,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("coach", "project", false, false, false, false),
            ("coach", "project", true, true, false, false),
            ("helper", "global", false, false, false, false),
            ("reviewer", "project", false, false, true, false),
            ("reviewer", "global", false, true, false, false),
            ("sleepy", "global", false, false, false, true),
        ]
    );

    let reviewer = &loaded.entries[3];
    assert_eq!(reviewer.definition.description, "Project reviewer");
    assert_eq!(reviewer.definition.mode, CustomAgentMode::Primary);
    assert_eq!(
        reviewer.definition.model.as_deref(),
        Some("claude-sonnet-4-5")
    );
    assert_eq!(
        reviewer.definition.tools,
        CustomAgentToolPolicy::Allow(vec![
            "read".to_owned(),
            "glob".to_owned(),
            "grep".to_owned()
        ])
    );
    assert_eq!(reviewer.definition.temperature, Some(0.2));
    assert_eq!(reviewer.definition.max_steps_per_turn, Some(7));
    assert_eq!(reviewer.definition.body, "Project reviewer prompt.");
    // T85: `permission` is managed now, so only truly unknown keys are extra.
    assert_eq!(reviewer.extra_fields, ["color"]);
    assert_eq!(
        reviewer.definition.permissions,
        [
            PermissionRule {
                action: PermissionAction::Edit,
                pattern: "*".to_owned(),
                effect: PermissionEffect::Ask,
                scope: PermissionScope::Project,
            },
            PermissionRule {
                action: PermissionAction::Shell,
                pattern: "*".to_owned(),
                effect: PermissionEffect::Deny,
                scope: PermissionScope::Project,
            },
        ],
        "bash is normalized to canonical shell; project rules keep their order"
    );
    assert!(reviewer.definition.path.ends_with("agents/reviewer.md"));
    assert!(reviewer.overrides_global);
    assert!(!reviewer.shadowed);

    // The shadowed global row keeps its own tools map / prompt.
    let global_reviewer = &loaded.entries[4];
    assert_eq!(global_reviewer.definition.description, "Global reviewer");
    assert_eq!(
        global_reviewer.definition.tools,
        CustomAgentToolPolicy::Disable(vec!["write".to_owned(), "bash".to_owned()])
    );
    assert!(global_reviewer.shadowed);
    assert!(!global_reviewer.overrides_global);

    // Alias row is flagged read-only; the canonical one is effective.
    let alias_coach = &loaded.entries[1];
    assert!(alias_coach.alias);
    assert!(alias_coach.shadowed);
    assert_eq!(alias_coach.definition.description, "Alias coach");

    // Disabled row is listed with its parsed fields and a skip notice.
    let sleepy = &loaded.entries[5];
    assert!(sleepy.hidden);
    assert!(!sleepy.shadowed);
    assert_eq!(sleepy.definition.description, "Disabled helper");
    assert_eq!(sleepy.definition.body, "Disabled prompt.");
    assert!(
        loaded
            .notices
            .iter()
            .any(|notice| notice.contains("`hidden: true` disables this definition")),
        "{:?}",
        loaded.notices
    );
    // `permission` is supported since T85: no "ignored" notice.
    assert!(
        !loaded
            .notices
            .iter()
            .any(|notice| notice.contains("permission") && notice.contains("ignored")),
        "{:?}",
        loaded.notices
    );

    // The manager's effective map is exactly what the runtime loader sees.
    let runtime = load_custom_agents(&fixture.paths).expect("runtime load");
    assert_eq!(
        runtime.agents.keys().collect::<Vec<_>>(),
        loaded.agents.keys().collect::<Vec<_>>()
    );
    for (name, definition) in &runtime.agents {
        assert_eq!(definition, &loaded.agents[name]);
    }
}

#[test]
fn manager_tolerates_malformed_symlinked_and_reserved_files_with_notices() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.paths.project_agents_dir.join("good.md"),
        &agent_md("Good agent", "Good prompt."),
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("broken.md"),
        "---\ndescription: \"unterminated\n---\nBroken.\n",
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("explore.md"),
        &agent_md("Shadow", "Shadow prompt."),
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("BadName.md"),
        &agent_md("Bad", "Bad prompt."),
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("notmarkdown.txt"),
        "ignored",
    );
    #[cfg(unix)]
    {
        let link = fixture.paths.project_agents_dir.join("linked.md");
        let outside = fixture.dir.path().join("outside.md");
        fixture.write(&outside, &agent_md("Outside", "Outside prompt."));
        std::os::unix::fs::symlink(&outside, &link).expect("create agent symlink");
        let dir_link = fixture.paths.project_agent_alias_dir.clone();
        std::fs::create_dir_all(dir_link.parent().expect("alias parent")).expect("alias parent");
        std::os::unix::fs::symlink(fixture.paths.project_agents_dir.clone(), &dir_link)
            .expect("create alias dir symlink");
    }

    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    assert_eq!(
        loaded.agents.keys().map(String::as_str).collect::<Vec<_>>(),
        ["good"]
    );
    assert_eq!(
        loaded
            .entries
            .iter()
            .map(|entry| entry.definition.name.as_str())
            .collect::<Vec<_>>(),
        ["good"]
    );
    let notices = loaded.notices.join("\n");
    for expected in [
        "broken.md",
        "unterminated double-quoted value",
        "explore.md",
        "reserved for the built-in subagent",
        "BadName.md",
        "invalid agent name `BadName`",
    ] {
        assert!(
            notices.contains(expected),
            "missing `{expected}`:\n{notices}"
        );
    }
    assert!(!notices.contains("notmarkdown.txt"), "{notices}");
    #[cfg(unix)]
    {
        assert!(notices.contains("symlinked custom agent"), "{notices}");
        assert!(notices.contains("symlinks are not followed"), "{notices}");
        // The symlink target is never followed or loaded.
        assert!(!loaded.agents.contains_key("linked"));
        assert!(!loaded.agents.contains_key("outside"));
    }
}

#[test]
fn save_project_agent_creates_markdown_loader_sees_it_and_edits_in_place() {
    let fixture = Fixture::new();
    assert!(!fixture.paths.project_agents_dir.exists());

    let mut first = input("reviewer2", ConfigScope::Project);
    first.mode = CustomAgentMode::Primary;
    first.model = Some("claude-sonnet-4-5".to_owned());
    first.tools = CustomAgentToolPolicy::Allow(vec!["read".to_owned(), "glob".to_owned()]);
    first.temperature = Some(0.3);
    first.steps = Some(12);
    save_custom_agent(&fixture.paths, &first).expect("save project agent");

    let path = fixture.project("reviewer2");
    let text = fs::read_to_string(&path).expect("read saved agent");
    assert_eq!(
        text,
        "---\ndescription: \"Reviews changes against the team checklist\"\nmode: primary\nmodel: \"claude-sonnet-4-5\"\ntools: read, glob\ntemperature: 0.3\nsteps: 12\n---\n\nYou are a careful reviewer. Report findings with file paths.\n"
    );
    assert_eq!(
        fs::read_dir(&fixture.paths.project_agents_dir)
            .expect("read project agents dir")
            .count(),
        1,
        "only the one agent file is written (no temp leftovers)"
    );
    assert!(
        !fixture.paths.global_agents_dir.exists(),
        "project save never touches the global layer"
    );

    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    let row = &loaded.entries[0];
    assert_eq!(row.definition.name, "reviewer2");
    assert_eq!(row.definition.mode, CustomAgentMode::Primary);
    assert_eq!(row.definition.temperature, Some(0.3));
    assert_eq!(row.definition.max_steps_per_turn, Some(12));
    assert_eq!(row.definition.tools.summary(), "Only: read, glob");
    assert!(loaded.agents.contains_key("reviewer2"));
    assert!(load_custom_agents(&fixture.paths)
        .expect("runtime loader")
        .agents
        .contains_key("reviewer2"));

    // Editing the same name in the same scope replaces the one file.
    let mut edit = first;
    edit.description = "Edited reviewer description".to_owned();
    edit.mode = CustomAgentMode::Subagent;
    edit.model = None;
    edit.tools = CustomAgentToolPolicy::Disable(vec!["write".to_owned(), "bash".to_owned()]);
    edit.temperature = None;
    edit.steps = Some(3);
    edit.prompt = "Edited prompt body.\n\nSecond paragraph.".to_owned();
    save_custom_agent(&fixture.paths, &edit).expect("edit agent");
    assert_eq!(
        fs::read_dir(&fixture.paths.project_agents_dir)
            .expect("read project agents dir")
            .count(),
        1,
        "editing replaces the same file"
    );
    let text = fs::read_to_string(&path).expect("read edited agent");
    assert!(text.contains("description: \"Edited reviewer description\"\n"));
    assert!(text.contains("mode: subagent\n"));
    assert!(!text.contains("model:"));
    assert!(text.contains("tools:\n  write: false\n  bash: false\n"));
    assert!(!text.contains("temperature:"));
    assert!(text.contains("steps: 3\n"));
    assert!(text.ends_with("Edited prompt body.\n\nSecond paragraph.\n"));
    let runtime = load_custom_agents(&fixture.paths).expect("runtime loader after edit");
    let edited = &runtime.agents["reviewer2"];
    assert_eq!(edited.body, "Edited prompt body.\n\nSecond paragraph.");
    assert_eq!(edited.description, "Edited reviewer description");
    assert_eq!(edited.mode, CustomAgentMode::Subagent);
    assert_eq!(edited.max_steps_per_turn, Some(3));
    assert_eq!(
        edited.tools,
        CustomAgentToolPolicy::Disable(vec!["write".to_owned(), "bash".to_owned()])
    );
}

#[test]
fn save_global_agent_is_independent_and_project_overrides_global() {
    let fixture = Fixture::new();
    save_custom_agent(&fixture.paths, &input("shared", ConfigScope::Global))
        .expect("save global agent");
    assert!(fixture.global("shared").is_file());
    assert!(!fixture.paths.project_agents_dir.exists());

    let mut global = input("shared", ConfigScope::Project);
    global.description = "Project variant".to_owned();
    global.prompt = "Project prompt.".to_owned();
    save_custom_agent(&fixture.paths, &global).expect("save project agent");

    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    assert_eq!(loaded.entries.len(), 2, "both scopes stay listed");
    let project_row = &loaded.entries[0];
    assert_eq!(project_row.definition.scope, ConfigScope::Project);
    assert!(!project_row.shadowed);
    assert!(project_row.overrides_global);
    let global_row = &loaded.entries[1];
    assert_eq!(global_row.definition.scope, ConfigScope::Global);
    assert!(global_row.shadowed);
    assert!(!global_row.overrides_global);
    assert_eq!(
        global_row.definition.description,
        "Reviews changes against the team checklist"
    );
    // The effective definition is the project one.
    assert_eq!(loaded.agents["shared"].description, "Project variant");
    assert_eq!(loaded.agents["shared"].body, "Project prompt.");

    // Editing global never touches the project file and vice versa.
    let mut global_edit = input("shared", ConfigScope::Global);
    global_edit.description = "Global variant edited".to_owned();
    global_edit.prompt = "Global prompt edited.".to_owned();
    save_custom_agent(&fixture.paths, &global_edit).expect("edit global agent");
    assert!(fs::read_to_string(fixture.project("shared"))
        .expect("project text")
        .contains("Project variant"));
    assert!(fs::read_to_string(fixture.global("shared"))
        .expect("global text")
        .contains("Global variant edited"));

    // Deleting the project file un-shadows the global definition.
    delete_custom_agent(&fixture.paths, "shared", ConfigScope::Project)
        .expect("delete project agent");
    assert!(!fixture.project("shared").exists());
    assert!(fixture.global("shared").is_file());
    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load after delete");
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(loaded.entries[0].definition.scope, ConfigScope::Global);
    assert!(!loaded.entries[0].shadowed);
    assert_eq!(loaded.agents["shared"].description, "Global variant edited");
    assert_eq!(loaded.agents["shared"].body, "Global prompt edited.");
}

#[test]
fn save_preserves_unknown_frontmatter_maps_comments_and_rewrites_managed_keys() {
    let fixture = Fixture::new();
    let original = "---\n# keep this comment\ndescription: Old description\nmode: all\nmodel: old-model\npermission:\n  edit: ask\n  bash: deny\ncolor: \"#ff0000\"\nname: ignored-name\nmaxSteps: 5\ntools:\n  write: false\n  bash: false\nhidden: true\n---\n\nOld prompt body.\n";
    fixture.write(&fixture.project("keeper"), original);

    let mut edit = input("keeper", ConfigScope::Project);
    edit.description = "New \"quoted\" description".to_owned();
    edit.mode = CustomAgentMode::Primary;
    edit.model = None;
    edit.tools = CustomAgentToolPolicy::Allow(vec!["read".to_owned(), "grep".to_owned()]);
    edit.temperature = Some(0.7);
    edit.steps = Some(4);
    // T85: the editor sends back the parsed permission rules (prefilled from
    // the row); `edit: ask` and `bash: deny` round-trip in canonical form.
    edit.permissions = vec![
        PermissionRule {
            action: PermissionAction::Edit,
            pattern: "*".to_owned(),
            effect: PermissionEffect::Ask,
            scope: PermissionScope::Project,
        },
        PermissionRule {
            action: PermissionAction::Shell,
            pattern: "*".to_owned(),
            effect: PermissionEffect::Deny,
            scope: PermissionScope::Project,
        },
    ];
    edit.prompt = "New prompt body.".to_owned();
    edit.hidden = false;
    save_custom_agent(&fixture.paths, &edit).expect("edit preserving fields");

    let text = fs::read_to_string(fixture.project("keeper")).expect("read edited");
    // Unknown lines, comments, maps and ignored fields survive verbatim.
    assert!(text.contains("# keep this comment\n"), "{text}");
    // T85: `permission` is a managed key now; `bash` renders as canonical
    // `shell`, still semantically identical.
    assert!(
        text.contains("permission:\n  edit: ask\n  shell: deny\n"),
        "{text}"
    );
    assert!(text.contains("color: \"#ff0000\"\n"), "{text}");
    assert!(text.contains("name: ignored-name\n"), "{text}");
    // Managed keys are rewritten once (legacy aliases are folded into `steps`).
    assert!(
        text.contains("description: \"New \\\"quoted\\\" description\"\n"),
        "{text}"
    );
    assert_eq!(text.matches("description:").count(), 1, "{text}");
    assert_eq!(text.matches("mode:").count(), 1, "{text}");
    assert!(text.contains("mode: primary\n"), "{text}");
    assert!(!text.contains("old-model"), "{text}");
    assert!(!text.contains("maxSteps"), "{text}");
    assert!(!text.contains("write: false"), "{text}");
    assert!(!text.contains("hidden:"), "{text}");
    assert!(text.contains("steps: 4\n"), "{text}");
    assert!(text.contains("temperature: 0.7\n"), "{text}");
    assert!(text.ends_with("New prompt body.\n"), "{text}");
    // The rewritten file loads with the managed permission rules intact.
    let runtime = load_custom_agents(&fixture.paths).expect("runtime loader");
    let keeper = &runtime.agents["keeper"];
    assert_eq!(keeper.description, "New \"quoted\" description");
    assert_eq!(keeper.mode, CustomAgentMode::Primary);
    assert_eq!(keeper.model, None);
    assert_eq!(
        keeper.tools,
        CustomAgentToolPolicy::Allow(vec!["read".to_owned(), "grep".to_owned()])
    );
    assert_eq!(keeper.max_steps_per_turn, Some(4));
    assert_eq!(keeper.temperature, Some(0.7));
    assert_eq!(
        keeper.permissions,
        [
            PermissionRule {
                action: PermissionAction::Edit,
                pattern: "*".to_owned(),
                effect: PermissionEffect::Ask,
                scope: PermissionScope::Project,
            },
            PermissionRule {
                action: PermissionAction::Shell,
                pattern: "*".to_owned(),
                effect: PermissionEffect::Deny,
                scope: PermissionScope::Project,
            },
        ]
    );
    assert!(
        !runtime
            .notices
            .iter()
            .any(|notice| notice.contains("permission") && notice.contains("ignored")),
        "{:?}",
        runtime.notices
    );
    // The manager still reports the preserved keys as extra fields.
    let manager = load_custom_agent_manager(&fixture.paths).expect("manager load");
    assert_eq!(manager.entries[0].extra_fields, ["color", "name"]);
}

#[test]
fn save_round_trips_every_tools_policy_temperature_steps_model_and_hidden() {
    let fixture = Fixture::new();
    // Inherit (no tools key) + Automatic (no model key).
    let mut inherit = input("inherit", ConfigScope::Project);
    inherit.mode = CustomAgentMode::Subagent;
    save_custom_agent(&fixture.paths, &inherit).expect("save inherit");
    let text = fs::read_to_string(fixture.project("inherit")).expect("inherit text");
    assert!(!text.contains("tools:"), "{text}");
    assert!(!text.contains("model:"), "{text}");
    assert!(!text.contains("temperature:"), "{text}");
    assert!(!text.contains("steps:"), "{text}");
    assert!(!text.contains("hidden:"), "{text}");

    // Allowlist with dedup/trimming, temperature bounds, steps bounds, hidden.
    let mut allow = input("allow", ConfigScope::Project);
    allow.mode = CustomAgentMode::Primary;
    allow.tools = CustomAgentToolPolicy::Allow(vec![
        " read ".to_owned(),
        "glob".to_owned(),
        "read".to_owned(),
    ]);
    allow.temperature = Some(2.0);
    allow.steps = Some(100);
    allow.model = Some("provider/model-1".to_owned());
    allow.hidden = true;
    save_custom_agent(&fixture.paths, &allow).expect("save allow");
    let text = fs::read_to_string(fixture.project("allow")).expect("allow text");
    assert!(text.contains("tools: read, glob\n"), "{text}");
    assert!(text.contains("temperature: 2\n"), "{text}");
    assert!(text.contains("steps: 100\n"), "{text}");
    assert!(text.contains("model: \"provider/model-1\"\n"), "{text}");
    assert!(text.contains("hidden: true\n"), "{text}");

    // Disabled rows are listed but not effective; unchecking hidden re-enables.
    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    let allow_row = loaded
        .entries
        .iter()
        .find(|entry| entry.definition.name == "allow")
        .expect("allow row");
    assert!(allow_row.hidden);
    assert!(!loaded.agents.contains_key("allow"));
    let mut enable = input("allow", ConfigScope::Project);
    enable.mode = CustomAgentMode::Primary;
    enable.tools = allow.tools.clone();
    enable.temperature = Some(2.0);
    enable.steps = Some(100);
    enable.model = Some("provider/model-1".to_owned());
    enable.hidden = false;
    save_custom_agent(&fixture.paths, &enable).expect("re-enable allow");
    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load after enable");
    assert!(loaded.agents.contains_key("allow"));
    let row = loaded
        .entries
        .iter()
        .find(|entry| entry.definition.name == "allow")
        .expect("allow row");
    assert!(!row.hidden);
    let text = fs::read_to_string(fixture.project("allow")).expect("allow text");
    assert!(!text.contains("hidden:"), "{text}");

    // Exclude policy (boolean map) with temperature zero and steps one.
    let mut except = input("except", ConfigScope::Project);
    except.tools = CustomAgentToolPolicy::Disable(vec![
        "write".to_owned(),
        "bash".to_owned(),
        "write".to_owned(),
    ]);
    except.temperature = Some(0.0);
    except.steps = Some(1);
    save_custom_agent(&fixture.paths, &except).expect("save except");
    let text = fs::read_to_string(fixture.project("except")).expect("except text");
    assert!(
        text.contains("tools:\n  write: false\n  bash: false\n"),
        "{text}"
    );
    assert!(text.contains("temperature: 0\n"), "{text}");
    assert!(text.contains("steps: 1\n"), "{text}");
    let runtime = load_custom_agents(&fixture.paths).expect("runtime loader");
    assert_eq!(
        runtime.agents["except"].tools,
        CustomAgentToolPolicy::Disable(vec!["write".to_owned(), "bash".to_owned()])
    );
    assert_eq!(runtime.agents["except"].temperature, Some(0.0));
    assert_eq!(runtime.agents["except"].max_steps_per_turn, Some(1));
    assert_eq!(
        runtime.agents["allow"].model.as_deref(),
        Some("provider/model-1")
    );
}

#[test]
fn save_validation_errors_are_clean_and_never_write() {
    let fixture = Fixture::new();

    // Required fields.
    let mut empty_description = input("ok-name", ConfigScope::Project);
    empty_description.description = "   ".to_owned();
    let error =
        save_custom_agent(&fixture.paths, &empty_description).expect_err("empty description");
    assert!(
        invalid_message(&error).contains("description"),
        "empty description error"
    );
    let mut long_description = input("ok-name", ConfigScope::Project);
    long_description.description = "d".repeat(241);
    let error = save_custom_agent(&fixture.paths, &long_description).expect_err("long description");
    assert!(
        invalid_message(&error).contains("240"),
        "long description error"
    );
    let mut newline_description = input("ok-name", ConfigScope::Project);
    newline_description.description = "two\nlines".to_owned();
    let error =
        save_custom_agent(&fixture.paths, &newline_description).expect_err("control description");
    assert!(invalid_message(&error).contains("single line"), "{error}");

    let mut empty_prompt = input("ok-name", ConfigScope::Project);
    empty_prompt.prompt = "  \n  ".to_owned();
    let error = save_custom_agent(&fixture.paths, &empty_prompt).expect_err("empty prompt");
    assert!(invalid_message(&error).contains("system prompt"), "{error}");
    let mut nul_prompt = input("ok-name", ConfigScope::Project);
    nul_prompt.prompt = "bad\0prompt".to_owned();
    let error = save_custom_agent(&fixture.paths, &nul_prompt).expect_err("NUL prompt");
    assert!(invalid_message(&error).contains("NUL"), "{error}");
    let mut control_prompt = input("ok-name", ConfigScope::Project);
    control_prompt.prompt = "bad\u{7}prompt".to_owned();
    let error = save_custom_agent(&fixture.paths, &control_prompt).expect_err("control prompt");
    assert!(
        invalid_message(&error).contains("control characters"),
        "{error}"
    );
    let mut huge_prompt = input("ok-name", ConfigScope::Project);
    huge_prompt.prompt = "x".repeat(CUSTOM_AGENT_MAX_BYTES + 1);
    let error = save_custom_agent(&fixture.paths, &huge_prompt).expect_err("oversize prompt");
    assert!(invalid_message(&error).contains("32 KiB"), "{error}");

    // Tools.
    let mut empty_allow = input("ok-name", ConfigScope::Project);
    empty_allow.tools = CustomAgentToolPolicy::Allow(Vec::new());
    let error = save_custom_agent(&fixture.paths, &empty_allow).expect_err("empty allow");
    assert!(
        invalid_message(&error).contains("at least one tool"),
        "{error}"
    );
    let mut bad_tool = input("ok-name", ConfigScope::Project);
    bad_tool.tools = CustomAgentToolPolicy::Allow(vec!["read, glob".to_owned()]);
    let error = save_custom_agent(&fixture.paths, &bad_tool).expect_err("bad tool name");
    assert!(
        invalid_message(&error).contains("not a valid tool name"),
        "{error}"
    );
    let mut too_many = input("ok-name", ConfigScope::Project);
    too_many.tools =
        CustomAgentToolPolicy::Allow((0..65).map(|index| format!("tool{index}")).collect());
    let error = save_custom_agent(&fixture.paths, &too_many).expect_err("too many tools");
    assert!(invalid_message(&error).contains("at most 64"), "{error}");
    // An empty exclude list is normalized to Inherit (no `tools` key).
    let mut empty_except = input("empty-except", ConfigScope::Project);
    empty_except.tools = CustomAgentToolPolicy::Disable(Vec::new());
    save_custom_agent(&fixture.paths, &empty_except).expect("empty except is inherit");
    let text = fs::read_to_string(fixture.project("empty-except")).expect("text");
    assert!(!text.contains("tools:"), "{text}");

    // Temperature / steps / model bounds.
    let mut hot = input("ok-name", ConfigScope::Project);
    hot.temperature = Some(2.5);
    let error = save_custom_agent(&fixture.paths, &hot).expect_err("hot temperature");
    assert!(
        invalid_message(&error).contains("between 0 and 2"),
        "{error}"
    );
    let mut cold = input("ok-name", ConfigScope::Project);
    cold.temperature = Some(-0.1);
    let error = save_custom_agent(&fixture.paths, &cold).expect_err("cold temperature");
    assert!(
        invalid_message(&error).contains("between 0 and 2"),
        "{error}"
    );
    let mut zero_steps = input("ok-name", ConfigScope::Project);
    zero_steps.steps = Some(0);
    let error = save_custom_agent(&fixture.paths, &zero_steps).expect_err("zero steps");
    assert!(
        invalid_message(&error).contains("between 1 and 100"),
        "{error}"
    );
    let mut many_steps = input("ok-name", ConfigScope::Project);
    many_steps.steps = Some(101);
    let error = save_custom_agent(&fixture.paths, &many_steps).expect_err("too many steps");
    assert!(
        invalid_message(&error).contains("between 1 and 100"),
        "{error}"
    );
    let mut spaced_model = input("ok-name", ConfigScope::Project);
    spaced_model.model = Some("bad model".to_owned());
    let error = save_custom_agent(&fixture.paths, &spaced_model).expect_err("invalid model");
    assert!(invalid_message(&error).contains("Model ids"), "{error}");
    let mut long_model = input("ok-name", ConfigScope::Project);
    long_model.model = Some("m".repeat(129));
    let error = save_custom_agent(&fixture.paths, &long_model).expect_err("long model");
    assert!(invalid_message(&error).contains("128"), "{error}");

    // Whole-file cap (frontmatter counts toward the 32 KiB file limit).
    let mut almost = input("almost", ConfigScope::Project);
    almost.prompt = "x".repeat(CUSTOM_AGENT_MAX_BYTES - 70);
    let error = save_custom_agent(&fixture.paths, &almost).expect_err("rendered file too big");
    assert!(
        invalid_message(&error).contains("including frontmatter"),
        "{error}"
    );

    // Nothing was written by any failed save.
    assert!(
        !fixture.paths.project_agents_dir.exists()
            || fs::read_dir(&fixture.paths.project_agents_dir)
                .expect("read dir")
                .count()
                == 1,
        "only the explicitly valid empty-except file may exist"
    );
    assert!(!fixture.project("ok-name").exists());
    assert!(!fixture.project("almost").exists());
    assert!(!fixture.paths.global_agents_dir.exists());
}

#[test]
fn save_refuses_reserved_and_invalid_names_and_unknown_scopes() {
    let fixture = Fixture::new();
    for reserved in ["build", "plan", "explore", "general"] {
        let error = save_custom_agent(&fixture.paths, &input(reserved, ConfigScope::Project))
            .expect_err("reserved built-in name");
        assert!(
            invalid_message(&error).contains("built-in agent name"),
            "{reserved} should be reserved"
        );
    }
    for bad in ["../escape", "Upper", "with space", "a/b", "", "con", "com1"] {
        let error = save_custom_agent(&fixture.paths, &input(bad, ConfigScope::Project))
            .expect_err("invalid name");
        let message = invalid_message(&error);
        assert!(
            message.contains("not a valid agent name")
                || message.contains("Enter an agent name")
                || message.contains("reserved filename on Windows"),
            "`{bad}` error: {message}"
        );
    }
    let long = "a".repeat(33);
    let error = save_custom_agent(&fixture.paths, &input(&long, ConfigScope::Project))
        .expect_err("long name");
    assert!(invalid_message(&error).contains("at most 32"), "{error}");

    // Format-only validation (used by delete) accepts reserved names but not
    // path-like or invalid ones.
    assert!(validate_agent_name_format("plan").is_ok());
    assert!(validate_agent_name_format("build").is_ok());
    assert!(validate_agent_name("plan").is_err());
    assert!(validate_agent_name("reviewer-2").is_ok());
    assert!(validate_agent_name_format("../escape").is_err());
    assert!(validate_agent_description("").is_err());
    assert!(validate_agent_prompt("ok").is_ok());

    assert!(!fixture.paths.project_agents_dir.exists());
    assert!(!fixture.paths.workspace_root.join("escape.md").exists());
}

#[test]
fn save_refuses_malformed_target_symlinks_alias_collision_and_non_regular_targets() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.paths.project_agents_dir).expect("create agents dir");

    // Malformed existing file: never overwritten.
    let broken = "---\ndescription: \"unterminated\n---\nBroken body\n";
    let broken_path = fixture.project("broken");
    fixture.write(&broken_path, broken);
    let error = save_custom_agent(&fixture.paths, &input("broken", ConfigScope::Project))
        .expect_err("malformed target");
    let message = invalid_message(&error);
    assert!(message.contains("malformed"), "{message}");
    assert_eq!(
        fs::read_to_string(&broken_path).expect("read broken"),
        broken
    );

    // A non-regular target (`<name>.md` directory) is refused.
    fs::create_dir_all(fixture.project("folder")).expect("create folder target");
    let error = save_custom_agent(&fixture.paths, &input("folder", ConfigScope::Project))
        .expect_err("directory target");
    assert!(
        invalid_message(&error).contains("not a regular file"),
        "{error}"
    );

    // Alias-only definition: a new canonical file would shadow it, so save
    // refuses; the alias file stays untouched and deletion targets canonical.
    fixture.write(
        &fixture.paths.project_agent_alias_dir.join("legacy.md"),
        &agent_md("Legacy alias", "Legacy prompt."),
    );
    let error = save_custom_agent(&fixture.paths, &input("legacy", ConfigScope::Project))
        .expect_err("alias collision");
    assert!(
        invalid_message(&error).contains("alias-folder definition"),
        "{error}"
    );
    assert!(!fixture.project("legacy").exists());
    let error = delete_custom_agent(&fixture.paths, "legacy", ConfigScope::Project)
        .expect_err("alias-only delete is not found");
    assert!(matches!(error, AgentStoreError::NotFound { .. }), "{error}");
    assert!(fixture
        .paths
        .project_agent_alias_dir
        .join("legacy.md")
        .is_file());

    #[cfg(unix)]
    {
        // Symlinked `.opencode/agents` directory is refused for save/delete.
        let symlinked_dir_workspace = fixture.dir.path().join("linked-workspace");
        fs::create_dir_all(symlinked_dir_workspace.join(".opencode")).expect("linked .opencode");
        let real_target = fixture.dir.path().join("outside-agents");
        fs::create_dir_all(&real_target).expect("outside target");
        std::os::unix::fs::symlink(
            &real_target,
            symlinked_dir_workspace.join(".opencode/agents"),
        )
        .expect("symlink agents dir");
        let linked_paths = ConfigPaths::from_roots(
            fixture.dir.path().join("config-2"),
            fixture.dir.path().join("data-2"),
            &symlinked_dir_workspace,
        );
        let error = save_custom_agent(&linked_paths, &input("escape", ConfigScope::Project))
            .expect_err("symlinked agents dir");
        assert!(invalid_message(&error).contains("symlink"), "{error}");
        assert!(!real_target.join("escape.md").exists());
        assert!(fs::read_dir(&real_target).expect("outside dir").count() == 0);

        // Symlinked target file is refused for save and delete.
        let outside_file = fixture.dir.path().join("outside-agent.md");
        fixture.write(&outside_file, &agent_md("Outside", "Outside prompt."));
        let link_path = fixture.project("linked");
        std::os::unix::fs::symlink(&outside_file, &link_path).expect("symlink target");
        let error = save_custom_agent(&fixture.paths, &input("linked", ConfigScope::Project))
            .expect_err("symlinked target save");
        assert!(invalid_message(&error).contains("symlink"), "{error}");
        assert!(fs::read_to_string(&outside_file)
            .expect("outside text")
            .contains("Outside prompt."));
        let error = delete_custom_agent(&fixture.paths, "linked", ConfigScope::Project)
            .expect_err("symlinked target delete");
        assert!(invalid_message(&error).contains("symlink"), "{error}");
        assert!(
            link_path.symlink_metadata().is_ok(),
            "symlink itself is untouched"
        );
    }
}

#[test]
fn delete_is_scope_isolated_clean_and_other_files_are_untouched() {
    let fixture = Fixture::new();
    save_custom_agent(&fixture.paths, &input("one", ConfigScope::Project)).expect("save one");
    save_custom_agent(&fixture.paths, &input("two", ConfigScope::Project)).expect("save two");
    save_custom_agent(&fixture.paths, &input("one", ConfigScope::Global)).expect("save global one");

    delete_custom_agent(&fixture.paths, "one", ConfigScope::Global).expect("delete global one");
    assert!(!fixture.global("one").exists());
    assert!(fixture.project("one").is_file(), "project scope untouched");
    assert!(fixture.project("two").is_file());

    let error = delete_custom_agent(&fixture.paths, "one", ConfigScope::Global)
        .expect_err("second global delete");
    assert_eq!(
        error.to_string(),
        "agent `one` was not found in the global scope"
    );
    let error = delete_custom_agent(&fixture.paths, "../one", ConfigScope::Project)
        .expect_err("path-like delete name");
    assert!(matches!(error, AgentStoreError::Invalid(_)), "{error}");
    assert!(fixture.project("one").is_file());

    // A pre-existing hand-written file with a reserved name can still be
    // removed (format-only validation); the runtime loader skips it anyway.
    fixture.write(
        &fixture.project("plan"),
        &agent_md("Plan-ish", "Plan prompt."),
    );
    delete_custom_agent(&fixture.paths, "plan", ConfigScope::Project)
        .expect("delete reserved-name hand-written file");
    assert!(!fixture.project("plan").exists());

    delete_custom_agent(&fixture.paths, "one", ConfigScope::Project).expect("delete project one");
    assert!(!fixture.project("one").exists());
    assert!(fixture.project("two").is_file());
    let loaded = load_custom_agent_manager(&fixture.paths).expect("manager load");
    assert_eq!(
        loaded.agents.keys().map(String::as_str).collect::<Vec<_>>(),
        ["two"]
    );
    assert!(loaded
        .entries
        .iter()
        .all(|entry| entry.definition.name == "two"));
}

#[test]
fn manager_cap_matches_the_runtime_loader() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.paths.project_agents_dir).expect("create agents dir");
    for index in 0..70 {
        fixture.write(
            &fixture.project(&format!("agent-{index:03}")),
            &agent_md("Cap test", "Cap prompt."),
        );
    }
    let runtime = load_custom_agents(&fixture.paths).expect("runtime load");
    let manager = load_custom_agent_manager(&fixture.paths).expect("manager load");
    assert_eq!(runtime.agents.len(), 64);
    assert_eq!(
        manager.agents.keys().collect::<Vec<_>>(),
        runtime.agents.keys().collect::<Vec<_>>()
    );
    assert_eq!(manager.entries.len(), 70, "every valid file stays listed");
    assert_eq!(
        manager
            .entries
            .iter()
            .filter(|entry| !entry.shadowed)
            .count(),
        64
    );
    assert_eq!(
        manager
            .entries
            .iter()
            .filter(|entry| entry.shadowed)
            .count(),
        6
    );
    assert!(
        manager
            .notices
            .iter()
            .any(|notice| notice.contains("custom agent limit of 64 reached")),
        "{:?}",
        manager.notices
    );
}

#[test]
fn manager_and_runtime_resolve_disabled_overrides_and_restore_after_deletion() {
    let f = Fixture::new();
    f.write(
        &f.global("audit"),
        &agent_md("Reviewer", "Original instructions."),
    );
    f.write(
        &f.project("audit"),
        "---\ndisabled: true\ncolor: blue\n---\n",
    );
    let manager = load_custom_agent_manager(&f.paths).expect("load manager");
    assert!(manager.agents.is_empty());
    assert_eq!(
        manager.agents,
        load_custom_agents(&f.paths).expect("runtime").agents
    );
    assert_eq!(manager.entries.len(), 2);
    let project = &manager.entries[0];
    assert!(project.hidden);
    assert_eq!(project.extra_fields, ["color"]);
    assert!(project.definition.body.is_empty());
    assert!(manager.entries[1].shadowed);
    assert!(!manager.entries[1].hidden);
    let mut edit = input("audit", ConfigScope::Project);
    save_custom_agent(&f.paths, &edit).expect("enable edited project agent");
    let enabled = fs::read_to_string(f.project("audit")).expect("saved file");
    assert_eq!(enabled.matches("disabled:").count(), 1);
    assert!(enabled.contains("disabled: false\n"));
    assert!(enabled.contains("color: blue\n"));
    let manager = load_custom_agent_manager(&f.paths).expect("load manager");
    assert_eq!(manager.agents["audit"].body, edit.prompt);
    assert!(manager.entries[0].overrides_global);
    edit.hidden = true;
    save_custom_agent(&f.paths, &edit).expect("disable project agent again");
    let disabled = fs::read_to_string(f.project("audit")).expect("saved file");
    assert_eq!(disabled.matches("disabled:").count(), 1);
    assert!(disabled.contains("disabled: true\n"));
    assert!(disabled.contains("color: blue\n"));
    assert!(load_custom_agents(&f.paths)
        .expect("disabled")
        .agents
        .is_empty());
    fs::remove_file(f.project("audit")).expect("remove project override");
    assert_eq!(
        load_custom_agents(&f.paths).expect("restored").agents["audit"].body,
        "Original instructions."
    );
}

#[test]
fn same_scope_enable_only_restores_alias_fields_and_preserves_restrictions() {
    let f = Fixture::new();
    let alias = f.paths.project_agent_alias_dir.join("audit.md");
    f.write(&alias, "---\ndisable: true\nmode: primary\nmodel: example/model\nsteps: 3\npermission:\n  shell: deny\n---\nAlias prompt.");
    f.write(&f.project("audit"), "---\ndisabled: false\n---\n");
    let manager = load_custom_agent_manager(&f.paths).expect("manager");
    assert_eq!(
        manager.agents,
        load_custom_agents(&f.paths).expect("runtime").agents
    );
    let agent = &manager.agents["audit"];
    assert_eq!(agent.body, "Alias prompt.");
    assert_eq!(agent.mode, CustomAgentMode::Primary);
    assert_eq!(agent.model.as_deref(), Some("example/model"));
    assert_eq!(agent.max_steps_per_turn, Some(3));
    assert_eq!(agent.permissions[0].effect, PermissionEffect::Deny);
    assert_eq!(agent.path, f.project("audit"));
    assert_eq!(manager.entries.len(), 2);
    assert!(manager.entries[1].hidden && manager.entries[1].alias);
    assert!(!manager.entries[0].hidden && !manager.entries[0].shadowed);
    f.write(
        &f.project("audit"),
        "---\ndisabled: false\npermission:\n  shell: allow\n---\n",
    );
    assert!(load_custom_agent_manager(&f.paths)
        .expect("invalid override")
        .agents
        .is_empty());
}

#[test]
fn new_project_agent_can_explicitly_replace_a_disabled_global_without_inheriting_grants() {
    let f = Fixture::new();
    f.write(
        &f.global("inactive"),
        "---\ndisabled: true\npermission:\n  shell: allow\n---\nOld body.",
    );
    let new = input("inactive", ConfigScope::Project);
    save_custom_agent(&f.paths, &new).expect("create local definition");
    let agent = &load_custom_agents(&f.paths).expect("runtime").agents["inactive"];
    assert_eq!(agent.scope, ConfigScope::Project);
    assert_eq!(agent.body, new.prompt);
    assert!(agent.permissions.is_empty());
    assert!(fs::read_to_string(f.project("inactive"))
        .expect("file")
        .contains("disabled: false\n"));
}

#[test]
fn editing_an_inline_agent_moves_only_the_consumed_prompt_into_the_body() {
    let fixture = Fixture::new();
    for key in ["system", "prompt"] {
        let path = fixture.project("inline-agent");
        fixture.write(&path, &format!("---\n# keep\n{key}: |-\n  ORIGINAL\n  More instructions.\nowner: Team\nmode: primary\n---\n"));
        let manager = load_custom_agent_manager(&fixture.paths).unwrap();
        assert_eq!(manager.entries.len(), 1);
        let row = &manager.entries[0];
        assert_eq!(row.definition.body, "ORIGINAL\nMore instructions.");
        assert_eq!(row.extra_fields, ["owner"]);
        let mut change = input("inline-agent", ConfigScope::Project);
        change.prompt = "New instructions.".to_owned();
        save_custom_agent(&fixture.paths, &change).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# keep\nowner: Team\n"));
        assert!(!saved.contains("ORIGINAL") && !saved.contains("More instructions."));
        assert!(!saved.contains(&format!("{key}:")));
        assert_eq!(saved.matches("New instructions.").count(), 1);
        let after = load_custom_agents(&fixture.paths).unwrap();
        assert_eq!(after.agents["inline-agent"].body, change.prompt);
    }
}
