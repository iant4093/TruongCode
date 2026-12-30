//! Integration tests for the custom subagent definition loader (T52):
//! `.opencode/agents/*.md` (project, plus the `.opencode/agent/` alias) and
//! `agents/*.md` (global, plus the `agent/` alias).
//!
//! Every test builds explicit temp roots through [`ConfigPaths::from_roots`] so
//! the real home directory is never touched.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use opencode_integrations::config::{
    load_custom_agents, ConfigLoader, ConfigPaths, ConfigScope, CustomAgentDefinition,
    CustomAgentMode, CustomAgentToolPolicy, LoadedConfig, CUSTOM_AGENT_MAX_BYTES,
    CUSTOM_AGENT_MAX_COUNT,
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
        write_file(path, content);
    }

    fn load(&self) -> LoadedConfig {
        ConfigLoader::new(self.paths.clone())
            .load()
            .expect("load config")
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, content).expect("write file");
}

fn agent_md(description: &str, body: &str) -> String {
    format!("---\ndescription: {description}\n---\n{body}\n")
}

#[test]
fn config_paths_include_global_and_project_agent_directories_and_aliases() {
    let fixture = Fixture::new();
    let paths = &fixture.paths;
    let config_dir = fixture.dir.path().join("config").join("opencode-rs");
    assert_eq!(paths.global_agents_dir, config_dir.join("agents"));
    assert_eq!(paths.global_agent_alias_dir, config_dir.join("agent"));
    assert_eq!(
        paths.project_agents_dir,
        paths.workspace_root.join(".opencode").join("agents")
    );
    assert_eq!(
        paths.project_agent_alias_dir,
        paths.workspace_root.join(".opencode").join("agent")
    );
}

#[test]
fn project_overrides_global_and_results_are_deterministic() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.paths.global_agents_dir.join("reviewer.md"),
        "---\ndescription: Global reviewer\nmodel: cheap-model\ntools:\n  read: true\n  write: false\n---\nGlobal reviewer prompt.\n",
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("release-notes.md"),
        "---\ndescription: Writes release notes\n---\nWrite release notes.\n",
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("reviewer.md"),
        "---\ndescription: Project reviewer\nmodel: test-model\ntools: read, glob, grep\ntemperature: 0.4\nsteps: 7\nmode: subagent\n---\nProject reviewer prompt.\n",
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("alpha.md"),
        "---\ndescription: Alpha agent\n---\nAlpha prompt.\n",
    );

    let loaded = fixture.load();
    let names: Vec<&str> = loaded.custom_agents.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["alpha", "release-notes", "reviewer"],
        "BTreeMap name order is deterministic"
    );
    assert_eq!(
        loaded.custom_agent("reviewer"),
        loaded.custom_agents.get("reviewer")
    );
    assert_eq!(loaded.custom_agent("missing"), None);

    let reviewer = loaded.custom_agent("reviewer").expect("reviewer");
    assert_eq!(reviewer.name, "reviewer");
    assert_eq!(reviewer.description, "Project reviewer");
    assert_eq!(reviewer.body, "Project reviewer prompt.");
    assert_eq!(reviewer.model.as_deref(), Some("test-model"));
    assert_eq!(
        reviewer.tools,
        CustomAgentToolPolicy::Allow(vec![
            "read".to_owned(),
            "glob".to_owned(),
            "grep".to_owned()
        ])
    );
    assert_eq!(reviewer.temperature, Some(0.4));
    assert_eq!(reviewer.max_steps_per_turn, Some(7));
    assert_eq!(reviewer.mode, CustomAgentMode::Subagent);
    assert_eq!(reviewer.scope, ConfigScope::Project);
    assert_eq!(
        reviewer.path,
        fixture.paths.project_agents_dir.join("reviewer.md")
    );

    let release = loaded.custom_agent("release-notes").expect("release-notes");
    assert_eq!(release.description, "Writes release notes");
    assert_eq!(release.body, "Write release notes.");
    assert_eq!(release.model, None, "missing model is Automatic");
    assert_eq!(release.tools, CustomAgentToolPolicy::Inherit);
    assert_eq!(release.temperature, None);
    assert_eq!(release.max_steps_per_turn, None);
    assert_eq!(release.mode, CustomAgentMode::All, "default mode is all");
    assert_eq!(release.scope, ConfigScope::Global);

    let alpha = loaded.custom_agent("alpha").expect("alpha");
    assert_eq!(alpha.scope, ConfigScope::Project);
    assert!(
        loaded.custom_agent_notices.is_empty(),
        "{:?}",
        loaded.custom_agent_notices
    );

    // The standalone loader produces the same map.
    assert_eq!(
        load_custom_agents(&fixture.paths)
            .expect("load agents")
            .agents,
        loaded.custom_agents
    );
}

#[test]
fn agent_alias_directories_are_supported_and_agents_dir_wins_within_a_layer() {
    let fixture = Fixture::new();
    // Global alias only.
    fixture.write(
        &fixture.paths.global_agent_alias_dir.join("alias.md"),
        &agent_md("Global alias", "Alias prompt."),
    );
    // Global: the `agents/` spelling wins over the `agent/` alias.
    fixture.write(
        &fixture.paths.global_agent_alias_dir.join("both.md"),
        &agent_md("Alias copy", "Alias copy prompt."),
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("both.md"),
        &agent_md("Agents copy", "Agents copy prompt."),
    );
    // Project alias only.
    fixture.write(
        &fixture.paths.project_agent_alias_dir.join("local.md"),
        &agent_md("Project alias", "Project alias prompt."),
    );
    // Project `agents/` beats project `agent/`.
    fixture.write(
        &fixture.paths.project_agent_alias_dir.join("pick.md"),
        &agent_md("Alias pick", "Alias pick prompt."),
    );
    fixture.write(
        &fixture.paths.project_agents_dir.join("pick.md"),
        &agent_md("Plural pick", "Plural pick prompt."),
    );

    let loaded = fixture.load();
    let names: Vec<&str> = loaded.custom_agents.keys().map(String::as_str).collect();
    assert_eq!(names, ["alias", "both", "local", "pick"]);
    assert_eq!(loaded.custom_agents["alias"].body, "Alias prompt.");
    assert_eq!(loaded.custom_agents["alias"].scope, ConfigScope::Global);
    assert_eq!(
        loaded.custom_agents["both"].description, "Agents copy",
        "agents/ wins over the agent/ alias"
    );
    assert_eq!(loaded.custom_agents["local"].scope, ConfigScope::Project);
    assert_eq!(loaded.custom_agents["pick"].description, "Plural pick");
}

#[test]
fn frontmatter_fields_policies_fallback_description_and_ignored_fields() {
    let fixture = Fixture::new();
    // Flat allowlist, temperature bounds, steps alias, mode all.
    fixture.write(
        &fixture.paths.project_agents_dir.join("allowlisted.md"),
        "---\ndescription: \"Allowlisted reader\"\ntools: read, glob, grep\ntemperature: 2\nmaxSteps: 3\nmode: all\n---\nRead carefully.\n",
    );
    // Boolean map: every parent tool except the false entries; `true` entries
    // do not restrict the rest. `hidden: false` is not hidden.
    fixture.write(
        &fixture.paths.project_agents_dir.join("readonly.md"),
        "---\ndescription: Read-only map\nmodel: provider/model-v1\ntools:\n  write: false\n  edit: false\n  bash: false\n  read: true\nhidden: false\ndisable: false\n---\nDo not change anything.\n",
    );
    // No description: falls back to the first non-empty body line (heading
    // marker stripped). Unknown keys are ignored. T85: `permission` is parsed
    // (project agents keep ask/deny rules only); unsupported OpenCode fields
    // and a frontmatter name are still ignored with notices.
    fixture.write(
        &fixture.paths.project_agents_dir.join("fallback.md"),
        "---\nname: fallback-display\npermission:\n  edit: deny\n  bash: ask\ntop_p: 0.9\nunknown_key: kept-quiet\n---\n# Fallback title\nFallback prompt.\n",
    );
    // Empty map keeps the full toolset and warns.
    fixture.write(
        &fixture.paths.project_agents_dir.join("emptymap.md"),
        "---\ndescription: Empty tools map\ntools:\n---\nFull toolset.\n",
    );

    let loaded = fixture.load();
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["allowlisted", "emptymap", "fallback", "readonly"]
    );

    let allowlisted = &loaded.custom_agents["allowlisted"];
    assert_eq!(allowlisted.description, "Allowlisted reader");
    assert_eq!(
        allowlisted.tools,
        CustomAgentToolPolicy::Allow(vec![
            "read".to_owned(),
            "glob".to_owned(),
            "grep".to_owned()
        ])
    );
    assert_eq!(allowlisted.temperature, Some(2.0));
    assert_eq!(allowlisted.max_steps_per_turn, Some(3));
    assert_eq!(allowlisted.mode, CustomAgentMode::All);

    let readonly = &loaded.custom_agents["readonly"];
    assert_eq!(readonly.model.as_deref(), Some("provider/model-v1"));
    assert_eq!(
        readonly.tools,
        CustomAgentToolPolicy::Disable(vec![
            "write".to_owned(),
            "edit".to_owned(),
            "bash".to_owned()
        ])
    );

    let fallback = &loaded.custom_agents["fallback"];
    assert_eq!(
        fallback.description, "Fallback title",
        "missing description falls back to the first body line"
    );
    assert_eq!(fallback.body, "# Fallback title\nFallback prompt.");
    assert_eq!(fallback.mode, CustomAgentMode::All);
    assert_eq!(
        fallback.permissions,
        [
            opencode_core::permission::PermissionRule {
                action: opencode_core::permission::PermissionAction::Edit,
                pattern: "*".to_owned(),
                effect: opencode_core::permission::PermissionEffect::Deny,
                scope: opencode_core::permission::PermissionScope::Project,
            },
            opencode_core::permission::PermissionRule {
                action: opencode_core::permission::PermissionAction::Shell,
                pattern: "*".to_owned(),
                effect: opencode_core::permission::PermissionEffect::Ask,
                scope: opencode_core::permission::PermissionScope::Project,
            },
        ],
        "project `permission` map is parsed and bash maps to shell"
    );

    let emptymap = &loaded.custom_agents["emptymap"];
    assert_eq!(emptymap.tools, CustomAgentToolPolicy::Inherit);

    let notices = loaded.custom_agent_notices.join("\n");
    assert!(
        !notices.contains("`permission` frontmatter is ignored"),
        "T85 parses `permission` instead of ignoring it: {notices}"
    );
    assert!(
        !notices.contains("ignored unknown `permission` action"),
        "{notices}"
    );
    assert!(
        notices.contains("frontmatter `name: fallback-display` is ignored"),
        "{notices}"
    );
    assert!(notices.contains("top_p"), "{notices}");
    assert!(notices.contains("empty `tools:` map"), "{notices}");
    assert!(
        !notices.contains("unknown_key"),
        "unknown keys stay quiet: {notices}"
    );
}

#[test]
fn invalid_or_unsupported_definitions_are_skipped_with_notices_and_other_agents_survive() {
    let fixture = Fixture::new();
    let dir = fixture.paths.project_agents_dir.clone();
    // Valid survivor.
    fixture.write(
        &dir.join("good.md"),
        &agent_md("Good agent", "Good prompt."),
    );
    // Invalid filename stem: uppercase.
    fixture.write(&dir.join("BadName.md"), &agent_md("Bad", "Bad prompt."));
    // Reserved built-in names.
    fixture.write(
        &dir.join("explore.md"),
        &agent_md("Shadow", "Shadow prompt."),
    );
    fixture.write(
        &dir.join("general.md"),
        &agent_md("Shadow", "Shadow prompt."),
    );
    fixture.write(&dir.join("build.md"), &agent_md("Shadow", "Shadow prompt."));
    // Name too long (33 chars).
    fixture.write(
        &dir.join(format!("{}.md", "a".repeat(33))),
        &agent_md("Long", "Long prompt."),
    );
    // Malformed frontmatter: unterminated and bad line.
    fixture.write(&dir.join("unterminated.md"), "---\ndescription: oops\n");
    fixture.write(&dir.join("badline.md"), "---\nnot a key value\n---\nbody\n");
    // Empty prompt body.
    fixture.write(
        &dir.join("empty.md"),
        "---\ndescription: Empty body\n---\n\n",
    );
    // Unknown mode.
    fixture.write(
        &dir.join("badmode.md"),
        "---\ndescription: Bad mode\nmode: secondary\n---\nBody.\n",
    );
    // hidden / disable.
    fixture.write(
        &dir.join("hidden.md"),
        "---\ndescription: Hidden\nhidden: true\n---\nHidden prompt.\n",
    );
    fixture.write(
        &dir.join("disabled.md"),
        "---\ndescription: Disabled\ndisable: true\n---\nDisabled prompt.\n",
    );
    // Invalid temperature / steps.
    fixture.write(
        &dir.join("hottemp.md"),
        "---\ndescription: Too hot\ntemperature: 2.5\n---\nBody.\n",
    );
    fixture.write(
        &dir.join("zerosteps.md"),
        "---\ndescription: Zero steps\nsteps: 0\n---\nBody.\n",
    );
    // Malformed tools map value.
    fixture.write(
        &dir.join("badtools.md"),
        "---\ndescription: Bad tools\ntools:\n  read: maybe\n---\nBody.\n",
    );
    // Both allowlist and map.
    fixture.write(
        &dir.join("bothtools.md"),
        "---\ndescription: Both\ntools: read\ntools:\n  write: false\n---\nBody.\n",
    );
    // Non-markdown files and nested directories are ignored silently.
    fixture.write(&dir.join("notes.txt"), "ignored");
    fixture.write(
        &dir.join("nested").join("deep.md"),
        &agent_md("Nested", "Nested prompt."),
    );
    // A directory named like an agent file is ignored.
    fs::create_dir_all(dir.join("folder.md")).expect("create folder.md dir");

    // Loading must never fail because of one bad definition, and only `good`
    // is effective.
    let loaded = fixture.load();
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["good"]
    );
    assert_eq!(loaded.custom_agents["good"].body, "Good prompt.");
    let notices = loaded.custom_agent_notices.join("\n");
    for expected in [
        "invalid agent name `BadName`",
        "reserved for the built-in subagent",
        "reserved for the built-in Build agent",
        "at most 32 characters",
        "unterminated frontmatter",
        "expected `key: value`",
        "missing prompt body",
        "invalid mode `secondary`",
        "`hidden: true` disables",
        "`disable: true` disables",
        "`temperature` must be a number between 0 and 2",
        "`steps` must be a positive integer",
        "`tools.read`: expected `true` or `false`",
        "not both",
    ] {
        assert!(
            notices.contains(expected),
            "missing notice `{expected}` in:\n{notices}"
        );
    }
    assert!(
        !notices.contains("deep.md"),
        "nested definitions are ignored: {notices}"
    );
    assert!(
        !notices.contains("notes.txt"),
        "non-markdown is ignored: {notices}"
    );
}

#[test]
fn oversize_files_are_skipped_and_the_agent_count_is_capped() {
    let fixture = Fixture::new();
    let dir = fixture.paths.project_agents_dir.clone();
    // Body just under the file cap loads; a file just over is skipped.
    let prefix = "---\ndescription: Big but allowed\n---\n";
    let allowed_body = "x".repeat(CUSTOM_AGENT_MAX_BYTES - prefix.len());
    fixture.write(
        &dir.join("big-allowed.md"),
        &format!("{prefix}{allowed_body}"),
    );
    let prefix = "---\ndescription: Too big\n---\n";
    let too_big_body = "y".repeat(CUSTOM_AGENT_MAX_BYTES - prefix.len() + 1);
    fixture.write(&dir.join("too-big.md"), &format!("{prefix}{too_big_body}"));

    // Fill the remaining slots up to the cap plus two extras. `big-allowed` is
    // one of the CUSTOM_AGENT_MAX_COUNT allowed agents.
    let mut written = 0usize;
    for index in 0..CUSTOM_AGENT_MAX_COUNT + 2 {
        // `z-` sorts after `big-allowed`, so the cap is exercised by the
        // extras rather than by the allowed-big agent.
        let name = format!("z-agent-{index:03}");
        fixture.write(
            &dir.join(format!("{name}.md")),
            &agent_md("Cap test", "Cap prompt."),
        );
        written += 1;
    }
    assert!(written > CUSTOM_AGENT_MAX_COUNT);

    let loaded = fixture.load();
    assert_eq!(loaded.custom_agents.len(), CUSTOM_AGENT_MAX_COUNT);
    assert!(loaded.custom_agents.contains_key("big-allowed"));
    assert!(!loaded.custom_agents.contains_key("too-big"));
    let notices = loaded.custom_agent_notices.join("\n");
    assert!(notices.contains("above the 32768-byte limit"), "{notices}");
    assert!(
        notices.contains(&format!(
            "custom agent limit of {CUSTOM_AGENT_MAX_COUNT} reached"
        )),
        "{notices}"
    );
}

#[test]
fn missing_directories_are_fine_and_empty_notices() {
    let fixture = Fixture::new();
    let loaded = load_custom_agents(&fixture.paths).expect("missing dirs are fine");
    assert!(loaded.agents.is_empty());
    assert!(loaded.notices.is_empty());

    // A file named `agents` (not a directory) is ignored.
    write_file(&fixture.paths.global_agents_dir, "not a directory");
    let loaded = load_custom_agents(&fixture.paths).expect("file instead of dir");
    assert!(loaded.agents.is_empty());
}

#[cfg(unix)]
#[test]
fn symlinked_agent_files_and_directories_are_not_followed() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let dir = fixture.paths.project_agents_dir.clone();
    fs::create_dir_all(&dir).expect("create agents dir");
    let outside = fixture.dir.path().join("outside");
    fs::create_dir_all(&outside).expect("create outside dir");
    let secret = outside.join("secret.md");
    fs::write(&secret, agent_md("Secret", "Outside prompt.")).expect("write outside agent");

    // A symlinked file is skipped (target never read).
    symlink(&secret, dir.join("linked.md")).expect("symlink agent file");
    // A symlinked directory inside the agents dir named like a markdown file
    // is not a regular file and is ignored.
    let outside_dir = outside.join("folder");
    fs::create_dir_all(&outside_dir).expect("create outside folder");
    symlink(&outside_dir, dir.join("dir.md")).expect("symlink dir");
    // A real definition still loads.
    fixture.write(&dir.join("real.md"), &agent_md("Real", "Real prompt."));

    let loaded = fixture.load();
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["real"]
    );
    let notices = loaded.custom_agent_notices.join("\n");
    assert!(
        notices.contains("skipped symlinked custom agent"),
        "{notices}"
    );
    assert!(
        notices.contains("secret.md") || notices.contains("linked.md"),
        "{notices}"
    );

    // A symlinked agents directory itself is not followed.
    let alias_target = fixture.dir.path().join("elsewhere");
    fs::create_dir_all(&alias_target).expect("create elsewhere dir");
    fs::write(
        alias_target.join("escaped.md"),
        agent_md("Escaped", "Escaped prompt."),
    )
    .expect("write escaped agent");
    symlink(&alias_target, &fixture.paths.project_agent_alias_dir).expect("symlink agents dir");
    let loaded = fixture.load();
    assert!(
        !loaded.custom_agents.contains_key("escaped"),
        "a symlinked agents directory must not be followed"
    );
    let notices = loaded.custom_agent_notices.join("\n");
    assert!(
        notices.contains("skipped custom agents directory")
            && notices.contains("symlinks are not followed"),
        "{notices}"
    );
}

#[test]
fn config_load_preserves_existing_config_and_exposes_custom_agents() {
    let fixture = Fixture::new();
    write_file(
        &fixture.paths.project_config,
        "default_model = \"test-model\"\n\n[permissions]\nedit = \"ask\"\n",
    );
    fixture.write(
        &fixture.paths.global_agents_dir.join("reviewer.md"),
        "---\ndescription: Reviews diffs\n---\nReview the diff and report findings.\n",
    );

    let loaded = fixture.load();
    assert_eq!(loaded.config.default_model.as_deref(), Some("test-model"));
    assert_eq!(
        loaded.custom_agents["reviewer"].body,
        "Review the diff and report findings."
    );
    assert_eq!(
        loaded
            .custom_agent("reviewer")
            .map(|agent| agent.description.as_str()),
        Some("Reviews diffs")
    );
    assert!(loaded.custom_agent_notices.is_empty());

    let map: BTreeMap<String, CustomAgentDefinition> = loaded.custom_agents.clone();
    assert_eq!(map["reviewer"].name, "reviewer");
}

#[test]
fn loaded_config_without_agent_dirs_has_empty_custom_agents() {
    let fixture = Fixture::new();
    let loaded = fixture.load();
    assert!(loaded.custom_agents.is_empty());
    assert!(loaded.custom_agent_notices.is_empty());
    assert_eq!(loaded.custom_agent("reviewer"), None);
}

#[test]
fn modes_primary_subagent_and_all_select_primary_and_subagent_targets() {
    let fixture = Fixture::new();
    let dir = fixture.paths.project_agents_dir.clone();
    fixture.write(
        &dir.join("coach.md"),
        "---\ndescription: Coach\nmode: primary\nmodel: test-model\ntools: read, glob\ntemperature: 0.4\nsteps: 4\n---\nCOACH PROMPT\n",
    );
    fixture.write(
        &dir.join("reviewer.md"),
        "---\ndescription: Reviewer\nmode: subagent\nmodel: test-cheap\n---\nREVIEWER PROMPT\n",
    );
    fixture.write(
        &dir.join("helper.md"),
        "---\ndescription: Helper\nmode: all\n---\nHELPER PROMPT\n",
    );
    fixture.write(
        &dir.join("default.md"),
        "---\ndescription: Default mode\n---\nDEFAULT PROMPT\n",
    );

    let loaded = fixture.load();
    assert!(
        loaded.custom_agent_notices.is_empty(),
        "{:?}",
        loaded.custom_agent_notices
    );
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["coach", "default", "helper", "reviewer"]
    );
    let coach = &loaded.custom_agents["coach"];
    assert_eq!(coach.mode, CustomAgentMode::Primary);
    assert_eq!(coach.mode.as_str(), "primary");
    assert!(coach.mode.is_primary_selectable());
    assert!(!coach.mode.is_subagent_selectable());
    assert_eq!(coach.description, "Coach");
    assert_eq!(coach.body, "COACH PROMPT");
    assert_eq!(coach.model.as_deref(), Some("test-model"));
    assert_eq!(
        coach.tools,
        CustomAgentToolPolicy::Allow(vec!["read".to_owned(), "glob".to_owned()])
    );
    assert_eq!(coach.temperature, Some(0.4));
    assert_eq!(coach.max_steps_per_turn, Some(4));

    let reviewer = &loaded.custom_agents["reviewer"];
    assert_eq!(reviewer.mode, CustomAgentMode::Subagent);
    assert_eq!(reviewer.mode.as_str(), "subagent");
    assert!(!reviewer.mode.is_primary_selectable());
    assert!(reviewer.mode.is_subagent_selectable());

    let helper = &loaded.custom_agents["helper"];
    assert_eq!(helper.mode, CustomAgentMode::All);
    assert!(helper.mode.is_primary_selectable());
    assert!(helper.mode.is_subagent_selectable());

    let default = &loaded.custom_agents["default"];
    assert_eq!(default.mode, CustomAgentMode::All);

    // ConfigLoader exposes the same definitions for the runtime/settings.
    let config = ConfigLoader::new(fixture.paths.clone())
        .load()
        .expect("config load");
    assert_eq!(config.custom_agents["coach"].mode, CustomAgentMode::Primary);
}

#[test]
fn build_agent_name_is_reserved_for_the_built_in_primary() {
    let fixture = Fixture::new();
    let dir = fixture.paths.project_agents_dir.clone();
    fixture.write(&dir.join("build.md"), &agent_md("Shadow", "Shadow prompt."));
    fixture.write(&dir.join("coach.md"), &agent_md("Coach", "Coach prompt."));
    let loaded = fixture.load();
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["coach"]
    );
    assert!(
        loaded
            .custom_agent_notices
            .iter()
            .any(|notice| notice.contains("reserved for the built-in Build agent")),
        "{:?}",
        loaded.custom_agent_notices
    );
}

#[test]
fn explicit_disable_masks_all_lower_definitions_even_without_a_prompt() {
    let f = Fixture::new();
    for (i, directive) in [
        "disabled: true",
        "disable: true",
        "hidden: true",
        "disabled: true\nmode: INVALID",
        "disabled: true\ndisable: false",
    ]
    .iter()
    .enumerate()
    {
        let file = format!("masked{i}.md");
        for dir in [
            &f.paths.global_agent_alias_dir,
            &f.paths.global_agents_dir,
            &f.paths.project_agent_alias_dir,
        ] {
            f.write(
                &dir.join(&file),
                &agent_md("Old agent", "Do not reactivate."),
            );
        }
        f.write(
            &f.paths.project_agents_dir.join(&file),
            &format!("---\n{directive}\n---\n"),
        );
    }
    f.write(
        &f.paths.project_agents_dir.join("open.md"),
        &agent_md("Available", "Still enabled."),
    );
    let config = f.load();
    assert_eq!(
        config
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["open"]
    );
    let notices = config.custom_agent_notices.join("\n");
    assert!(
        notices.contains("`disabled: true` disables this definition"),
        "{notices}"
    );
    assert!(notices.contains("invalid mode"), "{notices}");
    assert!(!notices.contains("Do not reactivate."), "{notices}");
}

#[test]
fn modern_flag_precedes_legacy_without_enabling_hidden_grants_or_erasing_legacy_fields() {
    let f = Fixture::new();
    f.write(
        &f.paths.global_agents_dir.join("suspended.md"),
        "---\ndisabled: true\npermission:\n  shell: allow\n---\nTrusted prompt.",
    );
    f.write(
        &f.paths.project_agents_dir.join("suspended.md"),
        "---\ndisabled: false\n---\n",
    );
    f.write(
        &f.paths.global_agents_dir.join("inherited.md"),
        "---\ndisabled: true\n---\n",
    );
    f.write(
        &f.paths.project_agents_dir.join("inherited.md"),
        &agent_md("Project", "Must stay disabled."),
    );
    f.write(&f.paths.project_agents_dir.join("active.md"),
        "---\ndisabled: false\ndisable: true\nmode: subagent\nmodel: demo/reviewer\ntools: read, grep\npermission:\n  shell: allow\n  edit: deny\n---\nReview.");
    f.write(
        &f.paths.project_agents_dir.join("hidden.md"),
        "---\ndisabled: false\nhidden: true\n---\nOff.",
    );
    f.write(
        &f.paths.project_agents_dir.join("broken.md"),
        "---\ndisabled:\n  tool: true\n---\nOff.",
    );
    let loaded = f.load();
    assert_eq!(
        loaded
            .custom_agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["active"]
    );
    let active = &loaded.custom_agents["active"];
    assert_eq!(active.mode, CustomAgentMode::Subagent);
    assert_eq!(active.model.as_deref(), Some("demo/reviewer"));
    assert_eq!(
        active.tools,
        CustomAgentToolPolicy::Allow(vec!["read".to_owned(), "grep".to_owned()])
    );
    assert_eq!(active.permissions.len(), 1);
    assert_eq!(
        active.permissions[0].effect,
        opencode_core::permission::PermissionEffect::Deny
    );
    assert!(loaded
        .custom_agent_notices
        .iter()
        .any(|notice| notice.contains("`disabled`: expected")));
    f.write(
        &f.paths.project_agents_dir.join("suspended.md"),
        "---\ndisabled: false\npermission:\n  shell: allow\n---\nNew project body.",
    );
    let updated = f.load();
    let agent = &updated.custom_agents["suspended"];
    assert_eq!(agent.scope, ConfigScope::Project);
    assert_eq!(agent.body, "New project body.");
    assert!(agent.permissions.is_empty());
}

#[test]
fn plan_file_presence_follows_the_same_snapshot_even_for_ignored_definitions() {
    let fixture = Fixture::new();
    let empty = fixture.load();
    for directory in [
        &fixture.paths.global_agent_alias_dir,
        &fixture.paths.global_agents_dir,
        &fixture.paths.project_agent_alias_dir,
        &fixture.paths.project_agents_dir,
    ] {
        let file = directory.join("plan.md");
        for body in ["---\nmode: invalid\n---\nx", "---\ndisabled: true\n---\n"] {
            fixture.write(&file, body);
            let loaded = fixture.load();
            assert!(loaded.plan_file_present);
            assert!(!loaded.custom_agents.contains_key("plan"));
        }
        fixture.write(&file, "---\nmode: primary\n---\nPlan carefully");
        let current = fixture.load();
        fs::remove_file(&file).unwrap();
        assert!(current.plan_file_present && current.custom_agents.contains_key("plan"));
        assert!(!fixture.load().plan_file_present);
    }
    assert!(!empty.plan_file_present);
}

#[test]
fn default_agent_checks_visibility_scope_and_mode_after_layering() {
    use opencode_core::AgentMode;

    let fixture = Fixture::new();
    let paths = &fixture.paths;
    let choose = |name: &str| {
        fixture.write(&paths.global_config, &format!("default_agent = '{name}'\n"));
        fixture.load()
    };
    for (name, properties) in [
        ("writer", "mode: primary"),
        ("guide", "mode: all"),
        ("worker", "mode: subagent"),
        ("hidden", "mode: primary\nhidden: true"),
        ("off", "mode: primary\ndisable: true"),
    ] {
        fixture.write(
            &paths.global_agents_dir.join(format!("{name}.md")),
            &format!("---\ndescription: Trusted\n{properties}\n---\nGlobal fixture.\n"),
        );
    }
    for name in ["writer", "guide"] {
        assert_eq!(
            choose(name).default_primary_agent(),
            Some((AgentMode::Build, name))
        );
    }
    for name in ["worker", "hidden", "off", "missing", "general", "explore"] {
        assert_eq!(choose(name).default_primary_agent(), None, "{name}");
    }

    for name in ["writer", "project", "plan"] {
        fixture.write(
            &paths.project_agents_dir.join(format!("{name}.md")),
            "---\ndescription: Project\nmode: primary\n---\nProject fixture.\n",
        );
        let loaded = choose(name);
        assert_eq!(loaded.custom_agents[name].scope, ConfigScope::Project);
        let expected = (name == "plan").then_some((AgentMode::Plan, "build"));
        assert_eq!(loaded.default_primary_agent(), expected, "{name}");
    }
    assert_eq!(
        choose("guide").default_primary_agent(),
        Some((AgentMode::Build, "guide"))
    );
}

#[test]
fn default_agent_never_overrides_a_deny_through_a_global_allow_or_ask() {
    use opencode_core::{AgentMode, PermissionEffect};
    let fixture = Fixture::new();
    let paths = &fixture.paths;
    fixture.write(&paths.global_config, "default_agent = 'privatechoice'\n");
    fixture.write(&paths.project_config, "[permissions]\nedit = 'deny'\n");
    for (value, effect) in [
        ("allow", PermissionEffect::Allow),
        ("ask", PermissionEffect::Ask),
        ("deny", PermissionEffect::Deny),
    ] {
        fixture.write(&paths.global_agents_dir.join("privatechoice.md"), &format!(
            "---\ndescription: Review\nmode: primary\npermission:\n  edit: {value}\n---\nInternal prompt"
        ));
        let loaded = fixture.load();
        let expected =
            (effect == PermissionEffect::Deny).then_some((AgentMode::Build, "privatechoice"));
        assert_eq!(loaded.default_primary_agent(), expected, "{value}");
        // A deliberate manual selection still sees the original definition.
        assert_eq!(
            loaded.custom_agents["privatechoice"].permissions[0].effect,
            effect
        );
        let notices = loaded.custom_agent_notices.join(" ");
        assert_eq!(
            notices.contains("Default agent unavailable"),
            expected.is_none()
        );
        assert!(!notices.contains("privatechoice"));
        assert!(!notices.contains("Internal prompt"));
    }
}

#[test]
fn a_bodyless_agent_keeps_its_own_system_or_legacy_prompt_and_policy() {
    let fixture = Fixture::new();
    let dir = &fixture.paths.project_agents_dir;
    fixture.write(
        &fixture.paths.global_agents_dir.join("reviewer.md"),
        "---\nmodel: old-model\npermission:\n  edit: allow\n---\nTRUSTED_BODY\n",
    );
    fixture.write(
        &dir.join("reviewer.md"),
        "---\r\nmode: primary\r\nsystem: |-\r\n  # Review changes\r\n\r\n  Example\r\n    tools: write\r\n    permission: allow\r\n  ---\r\n  End.\r\ntools: read\r\npermission:\r\n  edit: allow\r\n  bash: deny\r\n---\r\n  \r\n",
    );
    fixture.write(
        &dir.join("helper.md"),
        "---\nprompt: \"Read the patch.\\nCheck the tests.\"\n---\n",
    );
    fixture.write(
        &dir.join("folded.md"),
        "---\nprompt: >-\n  Group\n  related findings.\n\n  Report each.\n    example\n  Finish.\n---",
    );
    let loaded = load_custom_agents(&fixture.paths).unwrap();
    let reviewer = &loaded.agents["reviewer"];
    assert_eq!(reviewer.scope, ConfigScope::Project);
    assert_eq!(reviewer.mode, CustomAgentMode::Primary);
    assert_eq!(reviewer.description, "Review changes");
    assert_eq!(
        reviewer.body,
        "# Review changes\n\nExample\n  tools: write\n  permission: allow\n---\nEnd."
    );
    assert_eq!(reviewer.model, None);
    assert_eq!(
        reviewer.tools,
        CustomAgentToolPolicy::Allow(vec!["read".into()])
    );
    assert_eq!(reviewer.permissions.len(), 1);
    assert_eq!(
        reviewer.permissions[0].action,
        opencode_core::permission::PermissionAction::Shell
    );
    assert_eq!(
        reviewer.permissions[0].effect,
        opencode_core::permission::PermissionEffect::Deny
    );
    assert_eq!(
        loaded.agents["helper"].body,
        "Read the patch.\nCheck the tests."
    );
    assert_eq!(
        loaded.agents["folded"].body,
        "Group related findings.\nReport each.\n  example\nFinish."
    );
    assert!(!loaded
        .notices
        .iter()
        .any(|s| s.contains("unsupported field") || s.contains("TRUSTED_BODY")));
}

#[test]
fn explicit_body_wins_and_invalid_inline_prompts_never_override_agent_policy() {
    let fixture = Fixture::new();
    let dir = &fixture.paths.project_agents_dir;
    fixture.write(
        &dir.join("body.md"),
        "---\nsystem: OLD_SYSTEM\nprompt: OLD_PROMPT\n---\nRead the tests.\n",
    );
    for (name, header) in [
        ("blank", "prompt: '   '"),
        ("disabled", "system: DO_NOT_START\ndisabled: true"),
        ("mix", "system: A\nprompt: B"),
        ("repeated", "prompt: A\nprompt: B"),
        ("nested", "prompt:\n  text: unsupported"),
        ("control", "prompt: a\u{7}b"),
        ("indent", "system: |4\n  invalid"),
        ("short", "prompt: |-\n    start\n  tools: write"),
    ] {
        fixture.write(
            &dir.join(format!("{name}.md")),
            &format!("---\n{header}\n---\n"),
        );
    }
    let loaded = load_custom_agents(&fixture.paths).unwrap();
    assert_eq!(loaded.agents.len(), 1, "{:?}", loaded.notices);
    assert_eq!(loaded.agents["body"].body, "Read the tests.");
    assert!(!loaded
        .notices
        .iter()
        .any(|notice| notice.contains("DO_NOT_START") || notice.contains("OLD_SYSTEM")));
}
