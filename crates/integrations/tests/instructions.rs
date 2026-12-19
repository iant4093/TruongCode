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
    assert_eq!(loaded.catalog.models.len(), 110);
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
