//! T85 — custom-agent `permission` frontmatter: parsing/validation matrix,
//! `bash` → `shell`, pattern-map ordering, project narrowing (allow dropped),
//! unknown-action notices + preservation, manager rows and save round-trips.
//!
//! Every test builds explicit temp roots through [`ConfigPaths::from_roots`] so
//! the real home directory is never touched.

use std::fs;
use std::path::Path;

use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_integrations::config::{
    load_custom_agent_manager, load_custom_agents, save_custom_agent, AgentStoreError, ConfigPaths,
    ConfigScope, CustomAgentInput, CustomAgentMode, CustomAgentToolPolicy,
};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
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
        Self { _dir: dir, paths }
    }

    fn write(&self, path: &Path, content: &str) {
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

fn rule(
    action: PermissionAction,
    pattern: &str,
    effect: PermissionEffect,
    scope: PermissionScope,
) -> PermissionRule {
    PermissionRule {
        action,
        pattern: pattern.to_owned(),
        effect,
        scope,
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

#[test]
fn parses_scalars_pattern_maps_bash_alias_and_orders_by_specificity() {
    let fixture = Fixture::new();
    // Global agents may keep allow entries.
    fixture.write(
        &fixture.global("guarded"),
        "---\ndescription: Guarded\npermission:\n  edit: deny\n  bash:\n    \"git *\": allow\n    \"*\": ask\n  webfetch: allow\n---\nGuarded prompt.\n",
    );
    // Project agents keep ask/deny; allow entries are dropped with notices.
    fixture.write(
        &fixture.project("narrow"),
        "---\ndescription: Narrow\npermission:\n  edit: allow\n  bash:\n    \"git *\": allow\n    \"*\": ask\n    \"rm *\": deny\n  read: deny\n---\nNarrow prompt.\n",
    );

    let loaded = load_custom_agents(&fixture.paths).expect("load custom agents");
    let guarded = &loaded.agents["guarded"];
    assert_eq!(guarded.scope, ConfigScope::Global);
    assert_eq!(
        guarded.permissions,
        [
            rule(
                PermissionAction::Edit,
                "*",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
            // Pattern maps are sorted by ascending specificity: `*` first,
            // then the more specific `git *` (bash → canonical shell).
            rule(
                PermissionAction::Shell,
                "*",
                PermissionEffect::Ask,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Shell,
                "git *",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Webfetch,
                "*",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
        ]
    );

    let narrow = &loaded.agents["narrow"];
    assert_eq!(narrow.scope, ConfigScope::Project);
    assert_eq!(
        narrow.permissions,
        [
            rule(
                PermissionAction::Shell,
                "*",
                PermissionEffect::Ask,
                PermissionScope::Project,
            ),
            rule(
                PermissionAction::Shell,
                "rm *",
                PermissionEffect::Deny,
                PermissionScope::Project,
            ),
            rule(
                PermissionAction::Read,
                "*",
                PermissionEffect::Deny,
                PermissionScope::Project,
            ),
        ],
        "project allow entries are dropped; ask/deny remain with canonical shell"
    );
    assert!(
        narrow
            .permissions
            .iter()
            .all(|rule| rule.effect != PermissionEffect::Allow),
        "a project agent map can never contain allow"
    );
    let notices = loaded.notices.join("\n");
    assert!(
        notices.contains("ignored project `permission.edit: allow`"),
        "{notices}"
    );
    assert!(
        notices.contains("ignored project `permission.bash` allow rule for `git *`"),
        "{notices}"
    );
    assert!(
        notices.contains("project agents can only narrow"),
        "{notices}"
    );

    // Manager rows expose the same parsed (effective) rules.
    let manager = load_custom_agent_manager(&fixture.paths).expect("manager load");
    let narrow_row = manager
        .entries
        .iter()
        .find(|entry| entry.definition.name == "narrow")
        .expect("narrow row");
    assert_eq!(narrow_row.definition.permissions, narrow.permissions);
    assert!(!narrow_row.extra_fields.contains(&"permission".to_owned()));
}

#[test]
fn rejects_invalid_effects_shapes_and_globs_while_other_agents_load() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.project("good"),
        "---\ndescription: Good\npermission:\n  edit: deny\n---\nGood prompt.\n",
    );
    // Empty `permission:` map = no rules, valid.
    fixture.write(
        &fixture.project("empty"),
        "---\ndescription: Empty map\npermission:\n---\nEmpty prompt.\n",
    );
    fixture.write(
        &fixture.project("bad-effect"),
        "---\ndescription: Bad effect\npermission:\n  edit: maybe\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-map-effect"),
        "---\ndescription: Bad map effect\npermission:\n  bash:\n    \"git *\": maybe\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-scalar"),
        "---\ndescription: Scalar permission\npermission: deny\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-empty"),
        "---\ndescription: Empty action\npermission:\n  edit:\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-pattern-empty"),
        "---\ndescription: Empty pattern effect\npermission:\n  bash:\n    \"git *\":\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-nested"),
        "---\ndescription: Nested too deep\npermission:\n  bash:\n    \"git *\": allow\n      \"deep\": deny\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-glob"),
        "---\ndescription: Bad glob\npermission:\n  bash:\n    \"[unclosed\": allow\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("bad-combined"),
        "---\ndescription: Combined\npermission:\n  bash: ask\n    \"git *\": allow\n---\nPrompt.\n",
    );
    fixture.write(
        &fixture.project("unknown-mix"),
        "---\ndescription: Unknown mix\npermission:\n  edit: deny\n  task: allow\n  todowrite: deny\n---\nPrompt.\n",
    );

    let loaded = load_custom_agents(&fixture.paths).expect("load");
    let names: Vec<&str> = loaded.agents.keys().map(String::as_str).collect();
    assert_eq!(names, ["empty", "good", "unknown-mix"]);
    assert!(loaded.agents["empty"].permissions.is_empty());
    assert_eq!(
        loaded.agents["good"].permissions,
        [rule(
            PermissionAction::Edit,
            "*",
            PermissionEffect::Deny,
            PermissionScope::Project,
        )]
    );
    // Unknown action keys are ignored with a notice; known rules still apply.
    assert_eq!(
        loaded.agents["unknown-mix"].permissions,
        [rule(
            PermissionAction::Edit,
            "*",
            PermissionEffect::Deny,
            PermissionScope::Project,
        )],
        "unknown `task`/`todowrite` keys are ignored"
    );
    let notices = loaded.notices.join("\n");
    for expected in [
        "invalid `permission.edit` effect `maybe`",
        "invalid `permission.bash` effect `maybe`",
        "`permission` must be a map of action keys",
        "`permission.edit` has no effect",
        "`permission.bash` pattern `git *` has no effect",
        "pattern maps can only be one level deep",
        "`permission.bash` pattern `[unclosed`",
        "cannot combine scalar effect",
        "ignored unknown `permission` action `task`",
        "ignored unknown `permission` action `todowrite`",
    ] {
        assert!(
            notices.contains(expected),
            "missing `{expected}` in:\n{notices}"
        );
    }
    assert!(
        !notices.contains("skipped custom agent `good`"),
        "the valid agent stays loaded: {notices}"
    );
    assert!(
        !notices.contains("skipped custom agent `unknown-mix`"),
        "unknown actions do not skip a definition: {notices}"
    );
}

#[test]
fn unknown_permission_actions_are_preserved_verbatim_when_the_editor_saves() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.global("mixed"),
        "---\ndescription: Mixed\npermission:\n  edit: deny\n  task: allow\n  bash:\n    \"git *\": allow\n  todowrite: deny\n---\nMixed prompt.\n",
    );
    let loaded = load_custom_agents(&fixture.paths).expect("load");
    let before = loaded.agents["mixed"].clone();
    assert_eq!(
        before.permissions,
        [
            rule(
                PermissionAction::Edit,
                "*",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Shell,
                "git *",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
        ]
    );
    assert!(loaded
        .notices
        .iter()
        .any(|notice| notice.contains("ignored unknown `permission` action `task`")));

    // The editor sends back the parsed rules; the host keeps the raw unknown
    // action lines (`task: allow`, and the `todowrite: deny` pattern row).
    let mut edit = input("mixed", ConfigScope::Global);
    edit.description = "Mixed edited".to_owned();
    edit.permissions = before.permissions.clone();
    save_custom_agent(&fixture.paths, &edit).expect("save edited mixed agent");

    let text = fs::read_to_string(fixture.global("mixed")).expect("read saved");
    assert!(text.contains("description: \"Mixed edited\""), "{text}");
    assert!(
        text.contains("permission:\n  edit: deny\n  shell:\n    \"git *\": allow\n  task: allow\n  todowrite: deny\n"),
        "managed rules are rewritten, unknown action groups are preserved verbatim:\n{text}"
    );

    let reloaded = load_custom_agents(&fixture.paths).expect("reload");
    assert_eq!(reloaded.agents["mixed"].permissions, before.permissions);
    assert!(reloaded
        .notices
        .iter()
        .any(|notice| notice.contains("ignored unknown `permission` action `task`")));
}

#[test]
fn save_roundtrips_permission_maps_and_drops_project_allow_host_side() {
    let fixture = Fixture::new();
    // Global agent: scalar + pattern maps round-trip in canonical form.
    let mut global = input("globalguard", ConfigScope::Global);
    global.description = "Global guard".to_owned();
    global.permissions = vec![
        rule(
            PermissionAction::Read,
            "**/*.env",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Shell,
            "git *",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Shell,
            "*",
            PermissionEffect::Ask,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Webfetch,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        // Duplicate action+pattern: the last effect wins and is emitted once.
        rule(
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
    ];
    save_custom_agent(&fixture.paths, &global).expect("save global permissions");
    let text = fs::read_to_string(fixture.global("globalguard")).expect("read global");
    assert!(
        text.contains(
            "permission:\n  read:\n    \"**/*.env\": deny\n  edit:\n    \"src/**\": deny\n  shell:\n    \"*\": ask\n    \"git *\": allow\n  webfetch: allow\n"
        ),
        "canonical permission block:\n{text}"
    );
    let loaded = load_custom_agents(&fixture.paths).expect("reload global");
    assert_eq!(
        loaded.agents["globalguard"].permissions,
        [
            rule(
                PermissionAction::Read,
                "**/*.env",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Edit,
                "src/**",
                PermissionEffect::Deny,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Shell,
                "*",
                PermissionEffect::Ask,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Shell,
                "git *",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
            rule(
                PermissionAction::Webfetch,
                "*",
                PermissionEffect::Allow,
                PermissionScope::Global,
            ),
        ]
    );

    // Project agent: host drops any allow entry even if a caller sends it.
    let mut project = input("projectguard", ConfigScope::Project);
    project.permissions = vec![
        rule(
            PermissionAction::Edit,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Shell,
            "git *",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Shell,
            "rm *",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Read,
            "**/*.env",
            PermissionEffect::Ask,
            PermissionScope::Global,
        ),
    ];
    save_custom_agent(&fixture.paths, &project).expect("save project permissions");
    let text = fs::read_to_string(fixture.project("projectguard")).expect("read project");
    assert!(
        !text.contains("allow"),
        "no allow is written for a project agent:\n{text}"
    );
    assert!(
        text.contains(
            "permission:\n  read:\n    \"**/*.env\": ask\n  shell:\n    \"rm *\": deny\n"
        ),
        "only narrowing rules are written:\n{text}"
    );
    let loaded = load_custom_agents(&fixture.paths).expect("reload project");
    assert_eq!(
        loaded.agents["projectguard"].permissions,
        [
            rule(
                PermissionAction::Read,
                "**/*.env",
                PermissionEffect::Ask,
                PermissionScope::Project,
            ),
            rule(
                PermissionAction::Shell,
                "rm *",
                PermissionEffect::Deny,
                PermissionScope::Project,
            ),
        ]
    );
    assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);

    // A project agent with only allow entries saves no permission block at all.
    let mut only_allow = input("onlyallow", ConfigScope::Project);
    only_allow.permissions = vec![rule(
        PermissionAction::Edit,
        "*",
        PermissionEffect::Allow,
        PermissionScope::Global,
    )];
    save_custom_agent(&fixture.paths, &only_allow).expect("save only-allow project agent");
    let text = fs::read_to_string(fixture.project("onlyallow")).expect("read onlyallow");
    assert!(
        !text.contains("permission:"),
        "no permission block:\n{text}"
    );
    let loaded = load_custom_agents(&fixture.paths).expect("reload onlyallow");
    assert!(loaded.agents["onlyallow"].permissions.is_empty());
    assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
}

#[test]
fn save_validates_permission_rules_with_clean_errors() {
    let fixture = Fixture::new();

    let mut empty_pattern = input("badpattern", ConfigScope::Global);
    empty_pattern.permissions = vec![rule(
        PermissionAction::Shell,
        "  ",
        PermissionEffect::Allow,
        PermissionScope::Global,
    )];
    let error = save_custom_agent(&fixture.paths, &empty_pattern).expect_err("empty pattern");
    assert!(matches!(error, AgentStoreError::Invalid(_)));
    assert!(error.to_string().contains("cannot be empty"), "{error}");

    let mut bad_glob = input("badglob", ConfigScope::Global);
    bad_glob.permissions = vec![rule(
        PermissionAction::Shell,
        "[unclosed",
        PermissionEffect::Allow,
        PermissionScope::Global,
    )];
    let error = save_custom_agent(&fixture.paths, &bad_glob).expect_err("invalid glob");
    assert!(matches!(error, AgentStoreError::Invalid(_)));
    assert!(
        error.to_string().contains("not a valid permission pattern"),
        "{error}"
    );
    assert!(
        !fixture.global("badglob").exists(),
        "nothing is written on error"
    );

    let mut too_many = input("toomany", ConfigScope::Global);
    too_many.permissions = (0..=128)
        .map(|index| {
            rule(
                PermissionAction::Shell,
                &format!("cmd{index} *"),
                PermissionEffect::Ask,
                PermissionScope::Global,
            )
        })
        .collect();
    let error = save_custom_agent(&fixture.paths, &too_many).expect_err("too many rules");
    assert!(matches!(error, AgentStoreError::Invalid(_)));
    assert!(error.to_string().contains("at most 128"), "{error}");

    let mut too_long = input("toolong", ConfigScope::Global);
    too_long.permissions = vec![rule(
        PermissionAction::Read,
        &"x".repeat(257),
        PermissionEffect::Deny,
        PermissionScope::Global,
    )];
    let error = save_custom_agent(&fixture.paths, &too_long).expect_err("pattern too long");
    assert!(error.to_string().contains("at most 256"), "{error}");
}
