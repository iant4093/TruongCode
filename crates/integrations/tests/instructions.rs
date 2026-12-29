//! Integration tests for the `AGENTS.md`, `.opencode/commands`,
//! `.opencode/skills` and system prompt loaders (T2.G1).
//!
//! Every test builds explicit temp roots through [`ConfigPaths::from_roots`] so
//! the real home directory is never touched.

use std::fs;
use std::path::Path;

use opencode_integrations::config::{
    bundled_system_prompt, load_commands, load_instructions, load_instructions_for, load_skills,
    load_system_prompt, ConfigError, ConfigLoader, ConfigPaths, ConfigScope, LoadedConfig,
    SystemPromptSource, BUNDLED_SYSTEM_PROMPT,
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

    fn workspace(&self) -> &Path {
        &self.paths.workspace_root
    }

    fn write(&self, path: &Path, content: &str) {
        write_file(path, content);
    }

    fn loader(&self) -> ConfigLoader {
        ConfigLoader::new(self.paths.clone())
    }

    fn load(&self) -> LoadedConfig {
        self.loader().load().expect("load config")
    }

    fn load_from(&self, working_dir: &Path) -> LoadedConfig {
        self.loader()
            .load_with_working_dir(working_dir)
            .expect("load config for working dir")
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, content).expect("write file");
}

fn read_error_path(error: &ConfigError) -> Option<&Path> {
    match error {
        ConfigError::Read { path, .. } | ConfigError::Parse { path, .. } => Some(path),
        _ => None,
    }
}

#[test]
fn turn_instructions_only_refresh_the_approved_project_root() {
    use opencode_core::PermissionEffect::Allow;
    let f = Fixture::new();
    let root = f.workspace();
    let agents = root.join("AGENTS.md");
    let fallback = root.join("CLAUDE.md");
    let nested = root.join("src/AGENTS.md");
    f.write(&f.paths.global_instructions, "global-only");
    f.write(&nested, "nested-only");
    let loaded = f.load_from(Path::new("src"));
    let source = loaded.turn_instructions(root, |_, _| Allow);
    f.write(&f.paths.global_instructions, "changed-global");
    f.write(&nested, "changed-child");
    f.write(&fallback, "fallback-only");
    assert!(source().unwrap().contains("fallback-only"));
    f.write(&agents, "primary-one");
    let text = source().unwrap();
    assert!(text.find("global-only").unwrap() < text.find("primary-one").unwrap());
    assert!(text.find("primary-one").unwrap() < text.find("nested-only").unwrap());
    assert!(!text.contains("fallback-only") && !text.contains("changed-"));
    f.write(&agents, "primary-two");
    let text = source().unwrap();
    assert!(text.contains("primary-two") && !text.contains("primary-one"));
    f.write(&agents, "");
    let text = source().unwrap();
    assert!(!text.contains("fallback-only") && !text.contains("primary-two"));
    fs::remove_file(&agents).unwrap();
    assert!(source().unwrap().contains("fallback-only"));
    fs::remove_file(&fallback).unwrap();
    assert_eq!(source().unwrap(), loaded.instructions.text);
}

#[test]
fn turn_instructions_keep_only_matching_preloaded_text_on_ask_and_drop_denied_content() {
    use opencode_core::PermissionEffect::{Ask, Deny};
    let f = Fixture::new();
    let root = f.workspace();
    let agents = root.join("AGENTS.md");
    f.write(&agents, "primary");
    f.write(&root.join("CLAUDE.md"), "must-not-fall-back");
    let loaded = f.load();
    let ask = loaded.turn_instructions(root, |_, _| Ask);
    let deny = loaded.turn_instructions(root, |_, _| Deny);
    assert_eq!(ask().unwrap(), loaded.instructions.text);
    assert_eq!(deny().unwrap(), "");
    fs::rename(&agents, root.join("retired")).unwrap();
    fs::write(&agents, [0xff; 7]).unwrap();
    assert_eq!(ask().unwrap(), "");
    assert_eq!(deny().unwrap(), "");
    fs::remove_file(&agents).unwrap();
    assert_eq!(ask().unwrap(), "");
    assert_eq!(deny().unwrap(), "");
}

#[test]
fn turn_instructions_refuse_unreadable_changed_or_ambiguous_replacements() {
    use opencode_core::PermissionEffect::Allow;
    let f = Fixture::new();
    let root = f.workspace();
    let agents = root.join("AGENTS.md");
    f.write(&agents, "startup");
    f.write(&root.join("CLAUDE.md"), "never on error");
    let loaded = f.load();
    let source = loaded.turn_instructions(root, |_, _| Allow);
    f.write(&agents, &"x".repeat(1024 * 1024 + 1));
    assert!(source().is_none());
    fs::write(&agents, [0xff]).unwrap();
    assert!(source().is_none());
    fs::remove_file(&agents).unwrap();
    fs::create_dir(&agents).unwrap();
    assert!(source().is_none());
    fs::remove_dir(&agents).unwrap();
    fs::hard_link(root.join("CLAUDE.md"), &agents).unwrap();
    assert!(source().is_none());
    fs::remove_file(&agents).unwrap();
    #[cfg(unix)]
    {
        let outside = f.dir.path().join("outside");
        f.write(&outside, "not approved");
        std::os::unix::fs::symlink(&outside, &agents).unwrap();
        assert!(source().is_none());
        fs::remove_file(&agents).unwrap();
    }
    f.write(&agents, "valid");
    let swap = loaded.turn_instructions(root, |path, _| {
        if !path.with_extension("moved").exists() {
            fs::rename(path, path.with_extension("moved")).unwrap();
            fs::write(path, "other").unwrap();
        }
        Allow
    });
    assert!(swap().is_none());
    assert!(source().unwrap().contains("other"));
    fs::rename(root, f.dir.path().join("old-workspace")).unwrap();
    f.write(&agents, "different workspace");
    assert!(source().is_none());
}

#[test]
fn turn_instructions_missing_or_changed_workspace_identity_never_asks_for_a_read() {
    let f = Fixture::new();
    f.write(&f.workspace().join("AGENTS.md"), "old");
    let loaded = f.load();
    let other = f.dir.path().join("other");
    f.write(&other.join("AGENTS.md"), "other");
    let verify = loaded.turn_instructions(&other, |_, _| panic!("wrong root"));
    assert!(verify().is_none());
    let verify = loaded.turn_instructions(f.workspace(), |_, _| panic!("unverified root"));
    fs::rename(f.workspace(), f.dir.path().join("was-workspace")).unwrap();
    assert!(verify().is_none());
    let missing = f.load();
    fs::rename(other, f.workspace()).unwrap();
    assert!(verify().is_none());
    assert!(
        missing.turn_instructions(f.workspace(), |_, _| panic!("missing startup identity"))()
            .is_none()
    );
}

#[test]
fn turn_instructions_recheck_permission_after_sampling_before_returning_any_bytes() {
    use opencode_core::PermissionEffect::{Allow, Deny};
    use std::sync::atomic::{AtomicBool, Ordering};
    let f = Fixture::new();
    f.write(&f.workspace().join("AGENTS.md"), "before");
    let loaded = f.load();
    let first = AtomicBool::new(true);
    let read = loaded.turn_instructions(f.workspace(), move |_, _| {
        if first.swap(false, Ordering::SeqCst) {
            Allow
        } else {
            Deny
        }
    });
    f.write(&f.workspace().join("AGENTS.md"), "after");
    assert!(read().is_none());
    assert_eq!(read().unwrap(), "");
}

#[test]
fn turn_instructions_keep_a_shared_global_file_frozen_and_unique() {
    use opencode_core::PermissionEffect::Allow;
    let mut f = Fixture::new();
    f.paths.global_instructions = f.workspace().join("AGENTS.md");
    f.write(&f.paths.global_instructions, "shared");
    let loaded = f.load();
    let source = loaded.turn_instructions(f.workspace(), |_, _| Allow);
    f.write(&f.paths.global_instructions, "replacement");
    assert_eq!(source().unwrap(), loaded.instructions.text);
    assert_eq!(loaded.instructions.files.len(), 1);
}

#[test]
fn instructions_are_layered_global_then_project_with_source_paths() {
    let fixture = Fixture::new();
    fixture.write(&fixture.paths.global_instructions, "Global rules\n");
    let project_agents = fixture.workspace().join("AGENTS.md");
    fixture.write(&project_agents, "Project rules\n");

    let loaded = fixture.load();
    let instructions = &loaded.instructions;
    assert!(!instructions.is_empty());
    assert_eq!(instructions.files.len(), 2);
    assert_eq!(
        instructions.files[0].path, fixture.paths.global_instructions,
        "global AGENTS.md comes first"
    );
    assert_eq!(instructions.files[0].scope, ConfigScope::Global);
    assert_eq!(instructions.files[0].content, "Global rules\n");
    assert_eq!(instructions.files[1].path, project_agents);
    assert_eq!(instructions.files[1].scope, ConfigScope::Project);
    assert_eq!(instructions.files[1].content, "Project rules\n");

    let expected = format!(
        "Instructions from: {}\nGlobal rules\n\nInstructions from: {}\nProject rules",
        fixture.paths.global_instructions.display(),
        project_agents.display()
    );
    assert_eq!(instructions.text, expected);
    assert!(
        instructions.text.find("Global rules").expect("global text")
            < instructions
                .text
                .find("Project rules")
                .expect("project text")
    );

    // The standalone loader agrees with the bundled loader result.
    assert_eq!(
        load_instructions(&fixture.paths).expect("load instructions"),
        loaded.instructions
    );
}

#[test]
fn instructions_include_nested_working_dir_ancestors_outermost_first() {
    let fixture = Fixture::new();
    fixture.write(&fixture.paths.global_instructions, "global\n");
    let root_agents = fixture.workspace().join("AGENTS.md");
    let crates_agents = fixture.workspace().join("crates").join("AGENTS.md");
    let app_agents = fixture
        .workspace()
        .join("crates")
        .join("app")
        .join("AGENTS.md");
    fixture.write(&root_agents, "root\n");
    fixture.write(&crates_agents, "crates\n");
    fixture.write(&app_agents, "app\n");

    // `deep` does not exist, but the existing ancestors still layer in order.
    let working_dir = fixture.workspace().join("crates").join("app").join("deep");
    let loaded = fixture.load_from(&working_dir);
    let paths: Vec<&Path> = loaded
        .instructions
        .files
        .iter()
        .map(|file| file.path.as_path())
        .collect();
    assert_eq!(
        paths,
        [
            fixture.paths.global_instructions.as_path(),
            root_agents.as_path(),
            crates_agents.as_path(),
            app_agents.as_path(),
        ]
    );
    assert_eq!(loaded.instructions.files[0].scope, ConfigScope::Global);
    assert!(loaded.instructions.files[1..]
        .iter()
        .all(|file| file.scope == ConfigScope::Project));
    let root_index = loaded.instructions.text.find("root").expect("root text");
    let crates_index = loaded
        .instructions
        .text
        .find("crates")
        .expect("crates text");
    let app_index = loaded.instructions.text.find("\napp").expect("app text");
    assert!(root_index < crates_index && crates_index < app_index);

    // Relative working directories resolve against the workspace root.
    let relative = fixture.load_from(Path::new("crates/app"));
    assert_eq!(relative.instructions, loaded.instructions);
    assert_eq!(
        load_instructions_for(&fixture.paths, Path::new("crates/app")).expect("load for relative"),
        loaded.instructions
    );

    // Default `load()` uses the workspace root only.
    let root_only = fixture.load();
    let root_paths: Vec<&Path> = root_only
        .instructions
        .files
        .iter()
        .map(|file| file.path.as_path())
        .collect();
    assert_eq!(
        root_paths,
        [
            fixture.paths.global_instructions.as_path(),
            root_agents.as_path()
        ]
    );

    // A working directory outside the workspace adds no project instructions.
    let outside_dir = fixture.dir.path().join("outside");
    fs::create_dir_all(&outside_dir).expect("create outside dir");
    let outside = fixture.load_from(&outside_dir);
    assert_eq!(
        outside
            .instructions
            .files
            .last()
            .map(|file| file.path.as_path()),
        Some(root_agents.as_path())
    );
    assert_eq!(outside.instructions.files.len(), 2);
}

#[test]
fn missing_instruction_files_are_empty_and_unreadable_files_are_errors() {
    let fixture = Fixture::new();
    let instructions = load_instructions(&fixture.paths).expect("missing instructions are fine");
    assert!(instructions.is_empty());
    assert!(instructions.files.is_empty());
    assert!(instructions.text.is_empty());

    // A directory where AGENTS.md is expected is an I/O error with the path.
    let agents_path = fixture.workspace().join("AGENTS.md");
    fs::create_dir_all(&agents_path).expect("create directory named AGENTS.md");
    let error = load_instructions(&fixture.paths).expect_err("directory AGENTS.md must fail");
    assert!(matches!(error, ConfigError::Read { .. }));
    assert_eq!(read_error_path(&error), Some(agents_path.as_path()));
    assert!(error
        .to_string()
        .contains(&agents_path.display().to_string()));
}

#[test]
fn commands_parse_frontmatter_body_name_and_scope() {
    let fixture = Fixture::new();
    write_file(
        &fixture.paths.global_commands_dir.join("review.md"),
        "---\ndescription: Review a change\nargument-hint: <path>\n---\nReview the following: $ARGUMENTS\n",
    );
    write_file(
        &fixture.paths.global_commands_dir.join("plain.md"),
        "\nJust a plain body\n",
    );
    write_file(
        &fixture.paths.project_commands_dir.join("commit.md"),
        "Write a commit message.\n",
    );
    write_file(
        &fixture.paths.project_commands_dir.join("snake.md"),
        "---\nargument_hint: <file>\n---\nSnake hint body\n",
    );

    let loaded = fixture.load();
    let names: Vec<&str> = loaded.commands.keys().map(String::as_str).collect();
    assert_eq!(names, ["commit", "plain", "review", "snake"]);
    assert_eq!(loaded.command("review"), loaded.commands.get("review"));
    assert_eq!(loaded.command("missing"), None);

    let review = loaded.command("review").expect("review command");
    assert_eq!(review.name, "review");
    assert_eq!(review.description.as_deref(), Some("Review a change"));
    assert_eq!(review.argument_hint.as_deref(), Some("<path>"));
    assert_eq!(review.body, "Review the following: $ARGUMENTS");
    assert_eq!(review.template(), review.body);
    assert_eq!(
        review.path,
        fixture.paths.global_commands_dir.join("review.md")
    );
    assert_eq!(review.scope, ConfigScope::Global);

    let plain = loaded.command("plain").expect("plain command");
    assert_eq!(plain.description, None);
    assert_eq!(plain.argument_hint, None);
    assert_eq!(plain.body, "Just a plain body");
    assert_eq!(plain.scope, ConfigScope::Global);

    let commit = loaded.command("commit").expect("commit command");
    assert_eq!(commit.body, "Write a commit message.");
    assert_eq!(
        commit.path,
        fixture.paths.project_commands_dir.join("commit.md")
    );
    assert_eq!(commit.scope, ConfigScope::Project);

    let snake = loaded.command("snake").expect("snake command");
    assert_eq!(snake.argument_hint.as_deref(), Some("<file>"));
    assert_eq!(snake.description, None);

    assert_eq!(
        load_commands(&fixture.paths).expect("load commands"),
        loaded.commands
    );
}

#[test]
fn project_commands_override_global_commands_with_the_same_name() {
    let fixture = Fixture::new();
    write_file(
        &fixture.paths.global_commands_dir.join("review.md"),
        "---\ndescription: global description\n---\nglobal body\n",
    );
    write_file(
        &fixture.paths.project_commands_dir.join("review.md"),
        "---\ndescription: project description\n---\nproject body\n",
    );
    let loaded = fixture.load();
    assert_eq!(loaded.commands.len(), 1);
    let review = loaded.command("review").expect("review command");
    assert_eq!(review.description.as_deref(), Some("project description"));
    assert_eq!(review.body, "project body");
    assert_eq!(review.scope, ConfigScope::Project);
    assert_eq!(
        review.path,
        fixture.paths.project_commands_dir.join("review.md")
    );
}

#[test]
fn commands_ignore_non_markdown_files_directories_and_missing_dirs() {
    let fixture = Fixture::new();
    // Missing command directories are fine.
    assert!(load_commands(&fixture.paths)
        .expect("missing dirs")
        .is_empty());

    write_file(
        &fixture.paths.global_commands_dir.join("valid.md"),
        "valid body\n",
    );
    write_file(
        &fixture.paths.global_commands_dir.join("notes.txt"),
        "ignored\n",
    );
    write_file(
        &fixture.paths.global_commands_dir.join("README"),
        "ignored\n",
    );
    write_file(
        &fixture
            .paths
            .global_commands_dir
            .join("nested")
            .join("extra.md"),
        "nested commands are ignored\n",
    );
    fs::create_dir_all(fixture.paths.global_commands_dir.join("folder.md"))
        .expect("create directory named like a markdown file");

    let commands = load_commands(&fixture.paths).expect("load commands");
    let names: Vec<&str> = commands.keys().map(String::as_str).collect();
    assert_eq!(names, ["valid"]);
    assert_eq!(commands["valid"].body, "valid body");
}

#[test]
fn commands_malformed_frontmatter_is_a_typed_parse_error_and_unknown_keys_are_ignored() {
    let fixture = Fixture::new();
    let bad = fixture.paths.global_commands_dir.join("bad.md");

    fixture.write(&bad, "---\ndescription: missing closing\n");
    let error = load_commands(&fixture.paths).expect_err("unterminated frontmatter");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(read_error_path(&error), Some(bad.as_path()));
    assert!(error.to_string().contains("unterminated frontmatter"));
    assert!(error.to_string().contains(&bad.display().to_string()));

    fixture.write(&bad, "---\nnot a key value line\n---\nbody\n");
    let error = load_commands(&fixture.paths).expect_err("malformed frontmatter line");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert!(error.to_string().contains("expected `key: value`"));

    fixture.write(&bad, "---\ndescription: \"unterminated\n---\nbody\n");
    let error = load_commands(&fixture.paths).expect_err("unterminated quote");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert!(error
        .to_string()
        .contains("unterminated double-quoted value"));

    // Unknown keys, comments and blank lines are accepted.
    fixture.write(
        &bad,
        "---\n# comment\ntitle: ignored\n\narg: [nested, ignored]\n---\nbody\n",
    );
    let error = load_commands(&fixture.paths).expect_err("nested collections rejected");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert!(error
        .to_string()
        .contains("nested collections are not supported"));

    fixture.write(
        &bad,
        "---\n# comment\ntitle: ignored\ndescription: kept\n---\nbody\n",
    );
    let commands = load_commands(&fixture.paths).expect("unknown keys are ignored");
    let command = commands.get("bad").expect("bad command");
    assert_eq!(command.description.as_deref(), Some("kept"));
    assert_eq!(command.body, "body");

    // Project command errors point at the project file.
    let project_bad = fixture.paths.project_commands_dir.join("broken.md");
    fixture.write(&project_bad, "---\ndescription: oops\n");
    let error = load_commands(&fixture.paths).expect_err("project frontmatter error");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(read_error_path(&error), Some(project_bad.as_path()));
}

#[test]
fn skills_parse_frontmatter_defaults_and_project_overrides() {
    let fixture = Fixture::new();
    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join("formatting")
            .join("SKILL.md"),
        "---\nname: Formatting\ndescription: Format code consistently\n---\nUse rustfmt.\n",
    );
    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join("rust-tips")
            .join("SKILL.md"),
        "\nTips body\n",
    );
    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join("overridden")
            .join("SKILL.md"),
        "---\nname: Global Name\ndescription: global description\n---\nglobal body\n",
    );
    write_file(
        &fixture
            .paths
            .project_skills_dir
            .join("overridden")
            .join("SKILL.md"),
        "---\nname: Project Name\ndescription: project description\n---\nproject body\n",
    );
    write_file(
        &fixture
            .paths
            .project_skills_dir
            .join("extra")
            .join("SKILL.md"),
        "---\nname: Extra Skill\n---\nextra body\n",
    );

    let loaded = fixture.load();
    let ids: Vec<&str> = loaded.skills.keys().map(String::as_str).collect();
    assert_eq!(ids, ["extra", "formatting", "overridden", "rust-tips"]);
    assert_eq!(loaded.skill("formatting"), loaded.skills.get("formatting"));
    assert_eq!(loaded.skill("missing"), None);

    let formatting = loaded.skill("formatting").expect("formatting skill");
    assert_eq!(formatting.id, "formatting");
    assert_eq!(formatting.name, "Formatting");
    assert_eq!(
        formatting.description.as_deref(),
        Some("Format code consistently")
    );
    assert_eq!(formatting.body, "Use rustfmt.");
    assert_eq!(
        formatting.path,
        fixture
            .paths
            .global_skills_dir
            .join("formatting")
            .join("SKILL.md")
    );
    assert_eq!(formatting.scope, ConfigScope::Global);

    let rust_tips = loaded.skill("rust-tips").expect("rust-tips skill");
    assert_eq!(rust_tips.id, "rust-tips");
    assert_eq!(
        rust_tips.name, "rust-tips",
        "name defaults to the directory id"
    );
    assert_eq!(rust_tips.description, None);
    assert_eq!(rust_tips.body, "Tips body");

    let overridden = loaded.skill("overridden").expect("overridden skill");
    assert_eq!(overridden.name, "Project Name");
    assert_eq!(
        overridden.description.as_deref(),
        Some("project description")
    );
    assert_eq!(overridden.body, "project body");
    assert_eq!(overridden.scope, ConfigScope::Project);
    assert_eq!(
        overridden.path,
        fixture
            .paths
            .project_skills_dir
            .join("overridden")
            .join("SKILL.md")
    );

    let extra = loaded.skill("extra").expect("extra skill");
    assert_eq!(extra.name, "Extra Skill");
    assert_eq!(extra.description, None);
    assert_eq!(extra.body, "extra body");
    assert_eq!(extra.scope, ConfigScope::Project);

    assert_eq!(
        load_skills(&fixture.paths).expect("load skills"),
        loaded.skills
    );
}

#[test]
fn skills_ignore_dirs_without_skill_md_hidden_entries_and_nested_subdirectories() {
    let fixture = Fixture::new();
    assert!(load_skills(&fixture.paths)
        .expect("missing dirs")
        .is_empty());

    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join("valid")
            .join("SKILL.md"),
        "valid body\n",
    );
    fs::create_dir_all(fixture.paths.global_skills_dir.join("empty_dir"))
        .expect("create empty dir");
    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join(".hidden")
            .join("SKILL.md"),
        "hidden\n",
    );
    write_file(
        &fixture
            .paths
            .global_skills_dir
            .join("nested")
            .join("sub")
            .join("SKILL.md"),
        "nested\n",
    );
    write_file(
        &fixture.paths.global_skills_dir.join("top.md"),
        "top level\n",
    );

    let skills = load_skills(&fixture.paths).expect("load skills");
    let ids: Vec<&str> = skills.keys().map(String::as_str).collect();
    assert_eq!(ids, ["valid"]);
    assert_eq!(skills["valid"].body, "valid body");
}

#[test]
fn skills_malformed_frontmatter_is_a_typed_parse_error() {
    let fixture = Fixture::new();
    let bad = fixture.paths.global_skills_dir.join("bad").join("SKILL.md");

    fixture.write(&bad, "---\nname: missing closing\n");
    let error = load_skills(&fixture.paths).expect_err("unterminated frontmatter");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert_eq!(read_error_path(&error), Some(bad.as_path()));
    assert!(error.to_string().contains("unterminated frontmatter"));
    assert!(error.to_string().contains(&bad.display().to_string()));

    fixture.write(&bad, "---\nnot a key value line\n---\nbody\n");
    let error = load_skills(&fixture.paths).expect_err("malformed frontmatter line");
    assert!(matches!(error, ConfigError::Parse { .. }));
    assert!(error.to_string().contains("expected `key: value`"));

    fixture.write(&bad, "---\nname: \"Fixed\"\n---\nbody\n");
    let skills = load_skills(&fixture.paths).expect("valid skill");
    assert_eq!(skills["bad"].name, "Fixed");
    assert_eq!(skills["bad"].body, "body");
}

#[test]
fn system_prompt_precedence_is_project_then_global_then_bundled() {
    let fixture = Fixture::new();

    // Bundled fallback when no override exists.
    let loaded = fixture.load();
    assert_eq!(loaded.system_prompt.content, BUNDLED_SYSTEM_PROMPT);
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Bundled);
    assert_eq!(loaded.system_prompt.path, None);
    let bundled = bundled_system_prompt();
    assert_eq!(bundled.content, BUNDLED_SYSTEM_PROMPT);
    assert_eq!(bundled.source, SystemPromptSource::Bundled);
    assert_eq!(bundled.path, None);
    assert!(bundled.content.contains("opencode-rs"));

    // Global override beats the bundled prompt.
    fixture.write(&fixture.paths.global_system_prompt, "Global prompt\n");
    let loaded = fixture.load();
    assert_eq!(loaded.system_prompt.content, "Global prompt\n");
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Global);
    assert_eq!(
        loaded.system_prompt.path.as_deref(),
        Some(fixture.paths.global_system_prompt.as_path())
    );
    assert_eq!(
        load_system_prompt(&fixture.paths).expect("load global prompt"),
        loaded.system_prompt
    );

    // Project override beats the global prompt.
    fixture.write(&fixture.paths.project_system_prompt, "Project prompt\n");
    let loaded = fixture.load();
    assert_eq!(loaded.system_prompt.content, "Project prompt\n");
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Project);
    assert_eq!(
        loaded.system_prompt.path.as_deref(),
        Some(fixture.paths.project_system_prompt.as_path())
    );

    // Removing the project override falls back to global, then bundled.
    fs::remove_file(&fixture.paths.project_system_prompt).expect("remove project prompt");
    let loaded = fixture.load();
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Global);
    assert_eq!(loaded.system_prompt.content, "Global prompt\n");

    fs::remove_file(&fixture.paths.global_system_prompt).expect("remove global prompt");
    let loaded = fixture.load();
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Bundled);
    assert_eq!(loaded.system_prompt.content, BUNDLED_SYSTEM_PROMPT);
}

#[test]
fn config_loader_populates_every_section_for_a_workspace() {
    let fixture = Fixture::new();
    fixture.write(
        &fixture.paths.global_config,
        "default_model = \"claude-sonnet-4-5\"\n",
    );
    fixture.write(&fixture.paths.global_instructions, "Global instructions\n");
    fixture.write(
        &fixture.workspace().join("AGENTS.md"),
        "Workspace instructions\n",
    );
    fixture.write(
        &fixture.paths.project_commands_dir.join("review.md"),
        "---\ndescription: Review\n---\nReview body\n",
    );
    fixture.write(
        &fixture
            .paths
            .project_skills_dir
            .join("review")
            .join("SKILL.md"),
        "---\nname: Review Skill\n---\nSkill body\n",
    );
    fixture.write(&fixture.paths.project_system_prompt, "Workspace prompt\n");

    let loaded = fixture.load();
    assert_eq!(
        loaded.config.default_model.as_deref(),
        Some("claude-sonnet-4-5")
    );
    assert_eq!(loaded.catalog.models.len(), 114);
    assert_eq!(loaded.instructions.files.len(), 2);
    assert!(loaded.instructions.text.contains("Global instructions"));
    assert!(loaded.instructions.text.contains("Workspace instructions"));
    assert_eq!(
        loaded
            .command("review")
            .expect("review")
            .description
            .as_deref(),
        Some("Review")
    );
    assert_eq!(
        loaded.skill("review").expect("review skill").name,
        "Review Skill"
    );
    assert_eq!(loaded.system_prompt.content, "Workspace prompt\n");
    assert_eq!(loaded.system_prompt.source, SystemPromptSource::Project);
    assert_eq!(loaded.paths, fixture.paths);
}

#[test]
fn claude_fallback_is_per_directory_and_never_overrides_an_agents_file() {
    let fixture = Fixture::new();
    let root = fixture.workspace();
    fixture.write(&fixture.paths.global_instructions, "global");
    fixture.write(&root.join("CLAUDE.md"), "root fallback");
    fixture.write(&root.join("src/CLAUDE.md"), "shadowed");
    fixture.write(&root.join("src/AGENTS.md"), "preferred");
    fixture.write(&root.join("src/web/CLAUDE.md"), "nested");
    let loaded = fixture.load_from(&root.join("src/web"));
    assert_eq!(
        loaded
            .instructions
            .files
            .iter()
            .map(|file| file.content.as_str())
            .collect::<Vec<_>>(),
        ["global", "root fallback", "preferred", "nested"]
    );
    assert!(loaded.instructions.text.contains("CLAUDE.md"));
    assert!(!loaded.instructions.text.contains("shadowed"));
    fixture.write(&root.join("AGENTS.md"), "");
    let loaded = fixture.load();
    assert!(!loaded.instructions.text.contains("root fallback"));
}

#[cfg(any(unix, windows))]
#[test]
fn claude_fallback_obeys_the_same_project_boundary_as_agents() {
    let fixture = Fixture::new();
    let outside = fixture.dir.path().join("private");
    fixture.write(&outside, "outside workspace");
    let file = fixture.workspace().join("CLAUDE.md");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &file).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&outside, &file).unwrap();
    let error = load_instructions(&fixture.paths).unwrap_err();
    assert_eq!(read_error_path(&error), Some(file.as_path()));
    assert!(!error.to_string().contains("outside workspace"));
    fixture.write(&fixture.workspace().join("AGENTS.md"), "first");
    assert_eq!(fixture.load().instructions.files.len(), 1);
}

#[test]
fn skill_autoinvoke_precedence_preserves_manual_workflows_without_promoting_nested_flags() {
    let fixture = Fixture::new();
    for (index, (flags, expected)) in [
        ("", true),
        ("disable-model-invocation: true", false),
        ("disable-model-invocation: 'YeS'", false),
        ("disable-model-invocation: 1", false),
        ("disable-model-invocation: no", true),
        ("metadata:\n  opencode/autoinvoke: off", false),
        ("metadata:\n  'opencode/autoinvoke': 0", false),
        (
            "disable-model-invocation: true\nmetadata:\n  opencode/autoinvoke: ON",
            true,
        ),
        (
            "disable-model-invocation: yes\nmetadata:\n  opencode/autoinvoke: unknown",
            false,
        ),
        (
            "disable-model-invocation: yes\nmetadata:\n  vendor:\n    opencode/autoinvoke: true",
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("task-{index}");
        let path = fixture
            .paths
            .project_skills_dir
            .join(&name)
            .join("SKILL.md");
        fixture.write(
            &path,
            &format!("---\ndescription: test\n{flags}\n---\nBody"),
        );
        let strict = load_skills(&fixture.paths).unwrap();
        let managed =
            opencode_integrations::config::load_custom_skill_manager(&fixture.paths).unwrap();
        let row = &strict[&name];
        assert_eq!(row.autoinvoke, expected, "{flags}");
        assert_eq!(row.body, "Body");
        assert_eq!(managed.skills[&name], *row);
    }
}

#[test]
fn compatible_skills_are_opt_in_ordered_read_only_and_local_to_this_workspace() {
    let f = Fixture::new();
    for (relative, body) in [
        (".opencode/skills/native/SKILL.md", "Native content"),
        (".opencode/skills/native/nested/SKILL.md", "Ignored child"),
        (".opencode/skills/pkg/extra/SKILL.md", "Extra content"),
        (".opencode/skills/overview.md", "Overview content"),
        (".agents/skills/extra.md", "Shadowed by extra"),
        (".agents/skills/native.md", "Shadowed by direct"),
        (".agents/skills/Global.md", "Shadowed by global"),
        (".agents/skills/bundle/notes.md", "Support file"),
        (".agents/skills/bundle/format.v2/SKILL.md",
         "\u{feff}---\r\nname: Format code\r\ndescription: >-\r\n  Recognize style:\r\n  local conventions.\r\nmetadata:\r\n  opencode/autoinvoke: false\r\n---\r\nFormat with care\r\n"),
        (".claude/skills/review/SKILL.md", "Review content"),
        (".agents/skills/triage.md", "First priority"),
        (".claude/skills/triage/SKILL.md", "Later priority"),
    ] {
        f.write(&f.workspace().join(relative),body);
    }
    f.write(
        &f.paths.global_skills_dir.join("global/SKILL.md"),
        "Trusted definition",
    );
    f.write(&f.dir.path().join(".agents/skills/ancestor.md"), "Ancestor");
    f.write(&f.paths.project_config, "compatible_skills = true\n");
    let initial = f.load();
    assert_eq!(initial.skills.len(), 2);
    f.write(&f.paths.global_config, "compatible_skills = true\n");
    let bundle = f.load();
    assert_eq!(bundle.skills.len(), 7);
    for (id, body) in [
        ("native", "Native content"),
        ("global", "Trusted definition"),
        ("extra", "Extra content"),
        ("overview", "Overview content"),
        ("format.v2", "Format with care"),
        ("review", "Review content"),
        ("triage", "First priority"),
    ] {
        let skill = &bundle.skills[id];
        assert_eq!(skill.body, body);
        if id != "global" {
            assert_eq!(skill.scope, ConfigScope::Project);
            assert!(skill.path.starts_with(f.workspace()));
        }
    }
    let format = &bundle.skills["format.v2"];
    assert_eq!(format.name, "Format code");
    assert_eq!(
        format.description.as_deref(),
        Some("Recognize style: local conventions.")
    );
    assert!(!format.autoinvoke);
    let managed = opencode_integrations::config::load_custom_skill_manager(&f.paths).unwrap();
    assert_eq!(managed.skills, bundle.skills);
    assert_eq!(managed.entries.len(), 2);
    assert_eq!(
        managed.compatible_ids.into_iter().collect::<Vec<_>>(),
        ["extra", "format.v2", "overview", "review", "triage"]
    );
    assert!(managed.notices.is_empty(), "{:?}", managed.notices);
    f.write(&f.paths.project_config, "compatible_skills = false\n");
    assert_eq!(load_skills(&f.paths).unwrap(), initial.skills);
    f.write(&f.paths.project_config, "compatible_skills = [");
    assert_eq!(load_skills(&f.paths).unwrap(), initial.skills);
}

#[test]
fn compatible_skills_ignore_unusable_names_and_bound_depth_documents_and_counts() {
    use opencode_integrations::config::load_custom_skill_manager;
    let f = Fixture::new();
    f.write(&f.paths.global_config, "compatible_skills = true\n");
    let base = f.workspace().join(".claude/skills");
    for relative in [
        ".secret/SKILL.md",
        "build/leak/SKILL.md",
        "node_modules/leak/SKILL.md",
        "a/b/c/d/e/f/g/SKILL.md",
        "vendor/leak/SKILL.md",
        "invalid id.md",
        "SKILL.md",
        "skills.md",
        "aux.txt.md",
        "__pycache__/leak/SKILL.md",
        "bad/SKILL.md",
        "bad/unrelated/SKILL.md",
    ] {
        f.write(
            &base.join(relative),
            if relative == "bad/SKILL.md" {
                "---\nname: PRIVATE_NAME\n"
            } else {
                "HIDDEN_TEXT"
            },
        );
    }
    f.write(&base.join("a/b/c/d/e/valid/SKILL.md"), "Depth six");
    f.write(&base.join("oversized.md"), &"U".repeat(256 * 1024 + 1));
    f.write(
        &base.join("metadata.md"),
        &format!("---\nname: {}\n---\nDo not load", "n".repeat(17000)),
    );
    f.write(
        &base.join("control.md"),
        "---\nname: 'Left\u{202e}Right'\n---\nDo not load",
    );
    f.write(&base.join("empty.md"), "---\nname: Empty\n---\n  ");
    let result = load_custom_skill_manager(&f.paths).unwrap();
    assert_eq!(result.skills.len(), 1);
    assert_eq!(result.skills["valid"].body, "Depth six");
    assert_eq!(result.notices.len(), 2);
    assert!(!result.notices.join("").contains("PRIVATE_NAME"));
    assert_eq!(f.load().skills, result.skills);
    for i in 0..70 {
        f.write(
            &f.workspace().join(format!(".agents/skills/item-{i:02}.md")),
            "valid body",
        );
    }
    let limited = load_custom_skill_manager(&f.paths).unwrap();
    assert_eq!(limited.skills.len(), 64);
    assert!(limited.skills.contains_key("item-63"));
    assert!(!limited.skills.contains_key("item-64"));
    assert_eq!(limited.skills, f.load().skills);
}

#[cfg(unix)]
#[test]
fn compatible_skill_discovery_never_follows_links_even_inside_the_workspace() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.write(&f.paths.global_config, "compatible_skills = true\n");
    let base = f.workspace().join(".agents/skills");
    f.write(&base.join("safe.md"), "Local instructions");
    let outside = f.dir.path().join("other");
    f.write(&outside.join("skills/foreign.md"), "Outside the workspace");
    f.write(&outside.join("SKILL.md"), "Sensitive");
    symlink(&outside, f.workspace().join(".claude")).unwrap();
    symlink(&outside, base.join("foreign")).unwrap();
    symlink(base.join("safe.md"), base.join("local.md")).unwrap();
    symlink(outside.join("SKILL.md"), base.join("broken.md")).unwrap();
    f.write(&base.join("bundle/nested/SKILL.md"), "Hidden child");
    symlink(base.join("safe.md"), base.join("bundle/SKILL.md")).unwrap();
    let bundle = f.load();
    assert_eq!(bundle.skills.keys().cloned().collect::<Vec<_>>(), ["safe"]);
}
