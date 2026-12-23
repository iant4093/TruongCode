//! Integration tests for the T33 `skill` loader tool.
//!
//! The tool resolves skills only from its in-memory registry (the runtime
//! builds it from the loaded project + global `SKILL.md` files); these tests
//! use temp directories and recording permission stubs, with no network or
//! real config. They cover the tool contract, permission checks, unknown-id /
//! path-traversal safety, body bounding and the prompt listing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};

use opencode_tools::skill::{
    render_available_skills, SkillInfo, SkillScope, SkillTool, MAX_SKILL_BODY_BYTES,
    MAX_SKILL_DESCRIPTION_CHARS,
};

// ---------------------------------------------------------------------------
// Test collaborators
// ---------------------------------------------------------------------------

/// Permission requester stub that records every request and returns a fixed
/// result (allow, deny or `Unavailable`).
struct StubPermissionRequester {
    outcome: Result<PermissionDecision, PermissionError>,
    requests: Mutex<Vec<PermissionRequest>>,
}

impl StubPermissionRequester {
    fn new(outcome: Result<PermissionDecision, PermissionError>) -> Arc<Self> {
        Arc::new(Self {
            outcome,
            requests: Mutex::new(Vec::new()),
        })
    }

    fn allow() -> Arc<Self> {
        Self::new(Ok(PermissionDecision::Allow))
    }

    fn deny() -> Arc<Self> {
        Self::new(Ok(PermissionDecision::Deny))
    }

    fn recorded(&self) -> Vec<PermissionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for StubPermissionRequester {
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

struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

struct NoopSnapshotManager;

#[async_trait]
impl SnapshotManager for NoopSnapshotManager {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: String::new(),
            files: paths
                .iter()
                .map(|path| opencode_core::normalize_path(path))
                .collect(),
            created_at: opencode_core::now_millis(),
        })
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

fn context(
    temp: &TempDir,
    requester: Arc<StubPermissionRequester>,
    mode: AgentMode,
) -> ToolContext {
    let workspace = temp.path().to_path_buf();
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "skill-test-call".to_owned(),
        workspace_root: workspace.clone(),
        working_dir: workspace,
        agent_mode: mode,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

fn allow_context(temp: &TempDir) -> (ToolContext, Arc<StubPermissionRequester>) {
    let requester = StubPermissionRequester::allow();
    let ctx = context(temp, requester.clone(), AgentMode::Build);
    (ctx, requester)
}

/// A loaded skill rooted in `root`; the tool never opens the file, so the path
/// only needs to look like a real `SKILL.md` location.
fn skill(root: &Path, id: &str, name: &str, description: Option<&str>, body: &str) -> SkillInfo {
    SkillInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.map(str::to_owned),
        autoinvoke: true,
        body: body.to_owned(),
        path: root.join(id).join("SKILL.md"),
        scope: SkillScope::Project,
    }
}

const RELEASE_BODY: &str = "# Release notes workflow\n\n1. Group changes by user impact.\n2. Never mention internal refactors.\n\nSECRET BODY TOKEN: release-body-marker\n";

fn sample_skills(root: &Path) -> Vec<SkillInfo> {
    vec![
        skill(
            root,
            "release-notes",
            "Release Notes",
            Some("Write user-facing release notes from the pending diff."),
            RELEASE_BODY,
        ),
        skill(
            root,
            "commit-messages",
            "Commit Messages",
            Some("Draft concise conventional commit messages."),
            "Commit body instructions. SECRET BODY TOKEN: commit-body-marker\n",
        ),
        skill(
            root,
            "no-description",
            "No Description",
            None,
            "This skill has no frontmatter description.\n",
        ),
    ]
}

// ---------------------------------------------------------------------------
// Tool contract
// ---------------------------------------------------------------------------

#[test]
fn skill_tool_definition_matches_the_tool_contract() {
    let temp = TempDir::new().expect("tempdir");
    let tool = SkillTool::new(sample_skills(temp.path()));

    assert_eq!(tool.name(), "skill");
    assert_eq!(tool.permission_action(), Some(PermissionAction::Read));
    assert!(tool.is_read_only(), "loading instructions changes nothing");
    assert_eq!(tool.definition().name, tool.name());

    let definition = tool.definition();
    assert!(
        definition.description.contains("<skill_content>"),
        "description explains the output shape: {}",
        definition.description
    );
    assert_eq!(
        definition.parameters["required"],
        json!(["id"]),
        "id is the only required argument"
    );
    assert_eq!(
        definition.parameters["properties"]["id"]["type"],
        json!("string")
    );
    assert_eq!(definition.parameters["additionalProperties"], json!(false));
    assert_eq!(
        tool.skills().keys().collect::<Vec<_>>(),
        vec!["commit-messages", "no-description", "release-notes"],
        "skills are kept in deterministic sorted order"
    );
}

#[tokio::test]
async fn loads_the_body_after_a_read_permission_for_the_skill_target() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::new(sample_skills(temp.path()));

    let output = tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect("valid skill loads");

    assert!(!output.truncated, "small body fits");
    assert!(output.diff.is_none());
    assert!(output
        .content
        .contains("<skill_content name=\"Release Notes\">"));
    assert!(output.content.contains("# Skill: Release Notes"));
    assert!(
        output
            .content
            .contains("SECRET BODY TOKEN: release-body-marker"),
        "the full Markdown body is returned: {}",
        output.content
    );
    assert!(
        output.content.contains("Base directory for this skill:"),
        "base directory is included for relative paths: {}",
        output.content
    );
    let base = temp
        .path()
        .join("release-notes")
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        output.content.contains(&base),
        "base dir {base}: {}",
        output.content
    );
    assert!(output.content.contains("(project skills)"));
    assert!(output.content.contains("</skill_content>"));
    // Bodies are loaded per skill: another skill's body never leaks.
    assert!(!output.content.contains("commit-body-marker"));

    assert_eq!(output.metadata["skill"], json!("release-notes"));
    assert_eq!(output.metadata["name"], json!("Release Notes"));
    assert_eq!(output.metadata["scope"], json!("project"));
    assert_eq!(output.metadata["truncated"], json!(false));
    assert_eq!(output.metadata["bytes"], json!(RELEASE_BODY.len()));

    let requests = requester.recorded();
    assert_eq!(requests.len(), 1, "exactly one permission request");
    assert_eq!(requests[0].action, PermissionAction::Read);
    assert_eq!(requests[0].target, "skill:release-notes");
    assert!(!requests[0]
        .target
        .contains(temp.path().to_string_lossy().as_ref()));
}

#[tokio::test]
async fn resolves_the_at_mention_token_and_the_skill_prefix() {
    let temp = TempDir::new().expect("tempdir");
    let tool = SkillTool::new(sample_skills(temp.path()));

    for (input, expected_target) in [
        ("@release-notes", "skill:release-notes"),
        ("@release-notes,", "skill:release-notes"),
        ("@release-notes.)", "skill:release-notes"),
        ("  @release-notes  ", "skill:release-notes"),
        ("skill:release-notes", "skill:release-notes"),
        ("@skill:release-notes", "skill:release-notes"),
        ("release-notes", "skill:release-notes"),
    ] {
        let (ctx, requester) = allow_context(&temp);
        let output = tool
            .execute(json!({ "id": input }), &ctx)
            .await
            .unwrap_or_else(|error| panic!("`{input}` should resolve: {error}"));
        assert!(output.content.contains("release-body-marker"));
        assert_eq!(requester.recorded()[0].target, expected_target);
    }
}

#[tokio::test]
async fn skill_loading_is_allowed_in_read_only_plan_mode() {
    let temp = TempDir::new().expect("tempdir");
    let requester = StubPermissionRequester::allow();
    let ctx = context(&temp, requester.clone(), AgentMode::Plan);
    let tool = SkillTool::new(sample_skills(temp.path()));

    let output = tool
        .execute(json!({"id": "commit-messages"}), &ctx)
        .await
        .expect("read-only modes may load skills");
    assert!(output.content.contains("commit-body-marker"));
    assert_eq!(requester.recorded()[0].action, PermissionAction::Read);
}

#[tokio::test]
async fn permission_denial_blocks_the_instructions() {
    let temp = TempDir::new().expect("tempdir");
    let requester = StubPermissionRequester::deny();
    let ctx = context(&temp, requester.clone(), AgentMode::Build);
    let tool = SkillTool::new(sample_skills(temp.path()));

    let error = tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect_err("denied permission must fail the call");
    match &error {
        ToolError::PermissionDenied { action, target } => {
            assert_eq!(*action, PermissionAction::Read);
            assert_eq!(target, "skill:release-notes");
        }
        other => panic!("expected PermissionDenied, got {other:?}"),
    }
    let rendered = error.to_string();
    assert!(rendered.contains("permission denied for read on skill:release-notes"));
    assert!(!rendered.contains("release-body-marker"));
    assert_eq!(requester.recorded().len(), 1);
}

#[tokio::test]
async fn unavailable_permission_requester_is_a_denial_and_cancellation_is_cancelled() {
    let temp = TempDir::new().expect("tempdir");
    let tool = SkillTool::new(sample_skills(temp.path()));

    let unavailable = StubPermissionRequester::new(Err(PermissionError::Unavailable));
    let ctx = context(&temp, unavailable, AgentMode::Build);
    let error = tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect_err("unavailable permission must not silently pass");
    assert!(matches!(error, ToolError::PermissionDenied { .. }));

    let cancelled = StubPermissionRequester::new(Err(PermissionError::Cancelled));
    let ctx = context(&temp, cancelled, AgentMode::Build);
    let error = tool
        .execute(json!({"id": "release-notes"}), &ctx)
        .await
        .expect_err("cancelled permission must fail the call");
    assert!(matches!(error, ToolError::Cancelled));
}

// ---------------------------------------------------------------------------
// Invalid input / unknown ids / path safety
// ---------------------------------------------------------------------------

#[tokio::test]
async fn invalid_arguments_are_typed_invalid_arguments_and_never_prompt() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::new(sample_skills(temp.path()));

    for args in [
        json!({}),
        json!({"id": 42}),
        json!({"id": "release-notes", "extra": true}),
        json!(["release-notes"]),
    ] {
        let error = match tool.execute(args.clone(), &ctx).await {
            Ok(output) => panic!("invalid args {args} should fail, got Ok({output:?})"),
            Err(error) => error,
        };
        match &error {
            ToolError::InvalidArguments(message) => {
                assert!(
                    error.to_string().starts_with("Invalid arguments: "),
                    "contract prefix for {args}: {message}"
                );
            }
            other => panic!("expected InvalidArguments for {args}, got {other:?}"),
        }
    }
    assert!(
        requester.recorded().is_empty(),
        "no permission for bad args"
    );
}

#[tokio::test]
async fn empty_skill_ids_are_rejected_as_invalid_input() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::new(sample_skills(temp.path()));

    for input in ["", "   ", "\t\n"] {
        let error = tool
            .execute(json!({"id": input}), &ctx)
            .await
            .expect_err("empty ids are invalid");
        assert!(matches!(error, ToolError::InvalidInput(_)), "got {error:?}");
    }
    assert!(
        requester.recorded().is_empty(),
        "no permission for empty ids"
    );
}

#[tokio::test]
async fn unknown_ids_are_not_found_and_list_the_available_ids() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::new(sample_skills(temp.path()));

    let error = tool
        .execute(json!({"id": "does-not-exist"}), &ctx)
        .await
        .expect_err("unknown skill must fail");
    match &error {
        ToolError::NotFound(message) => {
            assert!(
                message.contains("unknown skill `does-not-exist`"),
                "{message}"
            );
            for id in ["commit-messages", "no-description", "release-notes"] {
                assert!(
                    message.contains(id),
                    "available id `{id}` missing: {message}"
                );
            }
            assert!(!message.contains("SECRET"), "bodies never appear in errors");
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
    assert!(
        requester.recorded().is_empty(),
        "unknown ids are not promptable actions"
    );
}

#[tokio::test]
async fn no_skills_registry_reports_no_skills_available() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::default();

    let error = tool
        .execute(json!({"id": "anything"}), &ctx)
        .await
        .expect_err("an empty registry can load nothing");
    let message = error.to_string();
    assert!(message.contains("no skills are available"), "{message}");
    assert!(requester.recorded().is_empty());
}

#[tokio::test]
async fn path_traversal_and_absolute_paths_can_never_load_files_outside_the_registry() {
    let temp = TempDir::new().expect("tempdir");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let secret = temp.path().join("secret");
    std::fs::create_dir_all(&secret).expect("create secret dir");
    let secret_file = secret.join("SKILL.md");
    std::fs::write(&secret_file, "TOP-SECRET-CONTENT").expect("write secret skill");
    let (ctx, requester) = allow_context(&temp);
    let tool = SkillTool::new(sample_skills(&workspace));

    let probes = [
        "../secret".to_owned(),
        "../../secret".to_owned(),
        "secret/SKILL.md".to_owned(),
        secret_file.to_string_lossy().into_owned(),
        format!("@{}", secret_file.display()),
        "release-notes/../secret".to_owned(),
        "/etc/passwd".to_owned(),
    ];
    for probe in probes {
        let error = tool
            .execute(json!({ "id": probe }), &ctx)
            .await
            .expect_err("traversal probes must never resolve a skill");
        assert!(
            matches!(error, ToolError::NotFound(_)),
            "probe `{probe}` must be NotFound, got {error:?}"
        );
        assert!(!error.to_string().contains("TOP-SECRET"));
    }
    assert!(
        requester.recorded().is_empty(),
        "no traversal probe reaches the permission / filesystem layer"
    );
}

// ---------------------------------------------------------------------------
// Bounding and escaping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn long_bodies_are_truncated_on_a_utf8_boundary_with_an_explicit_notice() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, _requester) = allow_context(&temp);
    // Multi-byte characters so a naive byte cut would not be a char boundary.
    let body = format!(
        "START-{}-END-OF-SKILL",
        "€".repeat(MAX_SKILL_BODY_BYTES / 2)
    );
    assert!(body.len() > MAX_SKILL_BODY_BYTES);
    let tool = SkillTool::new(vec![skill(
        temp.path(),
        "huge",
        "Huge Skill",
        Some("A long skill"),
        &body,
    )]);

    let output = tool
        .execute(json!({"id": "huge"}), &ctx)
        .await
        .expect("huge skill loads bounded");

    assert!(output.truncated, "truncation is flagged on the output");
    assert_eq!(output.metadata["truncated"], json!(true));
    assert_eq!(output.metadata["bytes"], json!(body.len()));
    assert!(output.content.contains("START-"));
    assert!(
        !output.content.contains("END-OF-SKILL"),
        "the tail beyond the bound is not included"
    );
    assert!(output.content.contains("[skill truncated: showing "));
    assert!(output.content.contains("for the full instructions]"));
    let kept = output
        .content
        .split("[skill truncated: showing ")
        .nth(1)
        .and_then(|rest| rest.split(" of ").next())
        .and_then(|value| value.parse::<usize>().ok())
        .expect("truncation notice carries the shown byte count");
    assert!(kept <= MAX_SKILL_BODY_BYTES);
    assert!(
        kept > MAX_SKILL_BODY_BYTES - 4,
        "cut at the byte bound: {kept}"
    );
    assert!(body.is_char_boundary(kept), "cut lands on a char boundary");
    assert!(output.content.contains("</skill_content>"));
}

#[tokio::test]
async fn names_are_escaped_in_the_skill_content_block() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, _requester) = allow_context(&temp);
    let tool = SkillTool::new(vec![skill(
        temp.path(),
        "quoted",
        "A \"quoted\" <name> & co",
        None,
        "Body text with <tags> & ampersands.",
    )]);

    let output = tool
        .execute(json!({"id": "quoted"}), &ctx)
        .await
        .expect("escaped skill loads");
    assert!(output
        .content
        .contains("<skill_content name=\"A &quot;quoted&quot; &lt;name&gt; &amp; co\">"));
    assert!(output
        .content
        .contains("# Skill: A \"quoted\" &lt;name&gt; &amp; co"));
    assert!(output
        .content
        .contains("Body text with <tags> & ampersands."));
}

#[tokio::test]
async fn later_entries_win_when_the_same_id_is_registered_twice() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, _requester) = allow_context(&temp);
    let global = SkillInfo {
        scope: SkillScope::Global,
        ..skill(temp.path(), "shared", "Shared Global", None, "GLOBAL-BODY")
    };
    let project = SkillInfo {
        scope: SkillScope::Project,
        ..skill(
            temp.path(),
            "shared",
            "Shared Project",
            None,
            "PROJECT-BODY",
        )
    };
    let tool = SkillTool::new(vec![global, project]);

    let output = tool
        .execute(json!({"id": "shared"}), &ctx)
        .await
        .expect("shared skill loads");
    assert!(output.content.contains("PROJECT-BODY"));
    assert!(!output.content.contains("GLOBAL-BODY"));
    assert_eq!(output.metadata["scope"], json!("project"));
    assert_eq!(tool.skills().len(), 1);
}

// ---------------------------------------------------------------------------
// Prompt listing
// ---------------------------------------------------------------------------

#[test]
fn available_skills_prompt_lists_ids_names_and_descriptions_only() {
    let temp = TempDir::new().expect("tempdir");
    let skills = sample_skills(temp.path());
    let prompt = render_available_skills(&skills).expect("skills render a section");

    assert!(prompt.starts_with("## Available skills\n"));
    assert!(prompt.contains("<available_skills>"));
    assert!(prompt.contains("</available_skills>"));
    assert!(prompt.contains("<id>release-notes</id>"));
    assert!(prompt.contains("<name>Release Notes</name>"));
    assert!(prompt.contains(
        "<description>Write user-facing release notes from the pending diff.</description>"
    ));
    assert!(prompt.contains("<id>commit-messages</id>"));
    assert!(prompt.contains("<id>no-description</id>"));
    assert!(prompt.contains("<description>No description provided.</description>"));
    assert!(prompt.contains("Use the `skill` tool"));
    assert!(prompt.contains("@<skill-id>"));
    for body_marker in [
        "release-body-marker",
        "commit-body-marker",
        "This skill has no frontmatter description.",
        "# Release notes workflow",
    ] {
        assert!(
            !prompt.contains(body_marker),
            "skill bodies must never be auto-dumped into the prompt ({body_marker})"
        );
    }
    // Deterministic id order.
    let commit = prompt.find("<id>commit-messages</id>").expect("commit id");
    let no_desc = prompt.find("<id>no-description</id>").expect("no-desc id");
    let release = prompt.find("<id>release-notes</id>").expect("release id");
    assert!(commit < no_desc && no_desc < release, "sorted by id");
}

#[test]
fn available_skills_prompt_is_none_without_skills() {
    assert_eq!(render_available_skills(&[]), None);
}

#[test]
fn available_skills_prompt_collapses_long_descriptions_and_escapes_markup() {
    let temp = TempDir::new().expect("tempdir");
    let long = format!(
        "first line\nsecond   line {}",
        "x".repeat(MAX_SKILL_DESCRIPTION_CHARS * 2)
    );
    let mut noisy = skill(
        temp.path(),
        "noisy",
        "Noisy <Skill>",
        Some(&long),
        "NOISY-BODY-SHOULD-NOT-APPEAR",
    );
    noisy.description = Some(long);
    let mut markup = skill(
        temp.path(),
        "markup",
        "Markup & Co",
        Some("<description> & \"quotes\""),
        "MARKUP-BODY-SHOULD-NOT-APPEAR",
    );
    markup.description = Some("<description> & \"quotes\"".to_owned());

    let prompt = render_available_skills(&[noisy, markup]).expect("section");

    assert!(prompt.contains("<name>Noisy &lt;Skill&gt;</name>"));
    assert!(prompt.contains("<name>Markup &amp; Co</name>"));
    assert!(
        prompt.contains("<description>&lt;description&gt; &amp; \"quotes\"</description>"),
        "descriptions are escaped: {prompt}"
    );
    assert!(
        prompt.contains("first line second line xxx"),
        "whitespace collapsed"
    );
    assert!(prompt.contains('…'), "long description is ellipsized");
    assert!(
        !prompt.contains("<description>first line\n"),
        "single-line entries"
    );
    let description_line = prompt
        .lines()
        .find(|line| line.trim_start().starts_with("<description>first line"))
        .expect("long description line");
    assert!(
        description_line.chars().count() < MAX_SKILL_DESCRIPTION_CHARS + 32,
        "description is bounded: {} chars",
        description_line.chars().count()
    );
    assert!(
        !prompt.contains("SHOULD-NOT-APPEAR"),
        "bodies are not included"
    );
}

#[tokio::test]
async fn global_skill_pages_reconstruct_utf8_with_permission_on_each_page() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let outside = TempDir::new().unwrap();
    let body = format!("{}{}finish", "line\n".repeat(500), "🦀".repeat(9000));
    let mut info = skill(outside.path(), "large", "Guide", None, &body);
    info.scope = SkillScope::Global;
    let tool = SkillTool::new([info]);
    let mut args = json!({"id":"large"});
    let mut reconstructed = String::new();
    for index in 1..=8 {
        let out = tool.execute(args.clone(), &ctx).await.unwrap();
        assert!(out.content.len() <= 32 * 1024 && out.content.lines().count() <= 200);
        let part = out
            .content
            .split_once("# Skill: Guide\n\n")
            .unwrap()
            .1
            .split_once("\n\nBase directory")
            .unwrap()
            .0;
        reconstructed.push_str(part);
        assert_eq!(requester.recorded().len(), index);
        assert!(requester
            .recorded()
            .iter()
            .all(|r| r.target == "skill:large"));
        if !out.truncated {
            assert!(out.metadata["next_cursor"].is_null());
            break;
        }
        let token = out.metadata["next_cursor"].as_str().unwrap();
        assert!(out.content.contains(token));
        args["cursor"] = json!(token);
    }
    assert_eq!(reconstructed, body);
}

#[tokio::test]
async fn skill_pages_reject_denied_stale_foreign_and_malformed_cursors() {
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allow_context(&temp);
    let mut info = skill(temp.path(), "guide", "Guide", None, &"long\n".repeat(220));
    let tool = SkillTool::new([info.clone()]);
    let page = tool.execute(json!({"id":"guide"}), &ctx).await.unwrap();
    let args = json!({"id":"guide","cursor":page.metadata["next_cursor"]});
    let mut denied = ctx.clone();
    denied.permission_requester = StubPermissionRequester::deny();
    assert!(matches!(
        tool.execute(args.clone(), &denied).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    let mut foreign = ctx.clone();
    foreign.session_id = Uuid::new_v4();
    assert!(matches!(
        tool.execute(args.clone(), &foreign).await,
        Err(ToolError::InvalidInput(_))
    ));
    info.body.push_str("changed");
    assert!(matches!(
        SkillTool::new([info]).execute(args, &ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
    for token in ["", "../path", "0-abc", "18446744073709551616-x"] {
        assert!(matches!(
            tool.execute(json!({"id":"guide","cursor":token}), &ctx)
                .await,
            Err(ToolError::InvalidInput(_))
        ));
    }
}

fn populated_skill(root: &Path) -> SkillInfo {
    let skill = skill(root, "notes", "Notes", None, "Instructions");
    std::fs::create_dir_all(skill.path.parent().unwrap().join("refs")).unwrap();
    std::fs::write(&skill.path, "private manifest").unwrap();
    skill
}

#[tokio::test]
async fn project_skill_file_sample_is_explicit_sorted_scoped_and_name_only() {
    let temp = TempDir::new().unwrap();
    let mut project = populated_skill(temp.path());
    let folder = project.path.parent().unwrap();
    for path in [
        "refs/quick & clean.md",
        "run.sh",
        ".hidden",
        "credentials.txt",
        "auth.toml",
        "refs/.env",
        "refs/SKILL.md",
        "refs/do-not-list.txt",
        "refs/skipped.txt",
    ] {
        std::fs::write(folder.join(path), "private body").unwrap();
    }
    std::fs::write(folder.join(".gitignore"), "refs/skipped.txt\n").unwrap();
    struct Scoped;
    #[async_trait]
    impl PermissionRequester for Scoped {
        fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
            action == PermissionAction::Read && target.ends_with("/do-not-list.txt")
        }
        async fn request(
            &self,
            _: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            Ok(PermissionDecision::Allow)
        }
    }
    let tool = SkillTool::new([project.clone()]);
    let (mut ctx, requests) = allow_context(&temp);
    ctx.working_dir = folder.join("refs");
    let plain = tool.execute(json!({"id":"notes"}), &ctx).await.unwrap();
    assert!(!plain.content.contains("run.sh"));
    assert_eq!(requests.recorded().len(), 1);
    let args = json!({"id":"notes","files":true});
    let schema = tool.definition();
    assert_eq!(schema.parameters["properties"]["files"]["type"], "boolean");
    let allowed = tool.execute(args.clone(), &ctx).await.unwrap();
    assert!(allowed
        .content
        .contains("<file>refs/do-not-list.txt</file>"));
    let requests = requests.recorded();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].target, "skill:notes");
    assert_eq!(requests[2].action, PermissionAction::Read);
    assert_eq!(requests[2].target, opencode_core::normalize_path(folder));
    ctx.permission_requester = Arc::new(Scoped);
    let filtered = tool.execute(args.clone(), &ctx).await.unwrap();
    assert!(
        filtered.content.contains(
            "<skill_files><file>refs/quick &amp; clean.md</file><file>run.sh</file></skill_files>"
        ),
        "{}",
        filtered.content
    );
    assert!(!filtered.content.contains("private"));
    assert!(!filtered.metadata.to_string().contains("run.sh"));
    project.scope = SkillScope::Global;
    let global = SkillTool::new([project]);
    assert!(!global
        .execute(args, &ctx)
        .await
        .unwrap()
        .content
        .contains("<skill_files>"));
}

#[tokio::test]
async fn skill_sample_honors_secondary_permission_cancellation_and_page_bounds() {
    struct DenyFolder;
    #[async_trait]
    impl PermissionRequester for DenyFolder {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            Ok(if request.target == "skill:notes" {
                PermissionDecision::Allow
            } else {
                PermissionDecision::Deny
            })
        }
    }
    let temp = TempDir::new().unwrap();
    let mut project = populated_skill(temp.path());
    for i in 0..29 {
        std::fs::write(
            project.path.parent().unwrap().join(format!("{i:02}.txt")),
            "private",
        )
        .unwrap();
    }
    project.body = "instructions\n".repeat(300);
    let tool = SkillTool::new([project]);
    let (mut ctx, requests) = allow_context(&temp);
    let args = json!({"id":"notes","files":true});
    let first = tool.execute(args.clone(), &ctx).await.unwrap();
    assert_eq!(first.content.matches("<file>").count(), 10);
    assert!(first.content.contains("<file>00.txt</file>"));
    assert!(!first.content.contains("<file>10.txt</file>"));
    assert!(first.truncated && first.content.lines().count() <= 200);
    assert!(first.content.contains("cursor="));
    let second = tool
        .execute(
            json!({"id":"notes","files":true,"cursor":first.metadata["next_cursor"]}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!second.truncated && !second.content.contains("skill_files"));
    assert_eq!(requests.recorded().len(), 3);
    ctx.permission_requester = Arc::new(DenyFolder);
    assert!(matches!(
        tool.execute(args.clone(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    ctx.cancel.cancel();
    assert!(matches!(
        tool.execute(args, &ctx).await,
        Err(ToolError::Cancelled)
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn file_sample_rejects_links_swapped_directories_and_outside_registries() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let first = populated_skill(temp.path());
    let foreign = populated_skill(outside.path());
    let root = first.path.parent().unwrap().to_path_buf();
    std::fs::write(outside.path().join("outside.txt"), "never").unwrap();
    symlink(outside.path(), root.join("elsewhere")).unwrap();
    symlink(outside.path().join("outside.txt"), root.join("outside.txt")).unwrap();
    let (mut ctx, _) = allow_context(&temp);
    let args = json!({"id":"notes","files":true});
    let tool = SkillTool::new([first]);
    let sample = tool.execute(args.clone(), &ctx).await.unwrap();
    assert!(sample.content.contains("<skill_files></skill_files>"));
    let untrusted = SkillTool::new([foreign]);
    assert!(matches!(
        untrusted.execute(args.clone(), &ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
    struct Swap(PathBuf);
    #[async_trait]
    impl PermissionRequester for Swap {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            if request.target != "skill:notes" {
                std::fs::rename(&self.0, self.0.with_extension("previous")).unwrap();
                std::fs::create_dir(&self.0).unwrap();
                std::fs::write(self.0.join("SKILL.md"), "replaced").unwrap();
                std::fs::write(self.0.join("private.csv"), "secret").unwrap();
            }
            Ok(PermissionDecision::Allow)
        }
    }
    ctx.permission_requester = Arc::new(Swap(root));
    let err = tool.execute(args, &ctx).await.unwrap_err();
    assert!(matches!(err, ToolError::InvalidInput(_)));
    assert!(!err.to_string().contains("private.csv"));
}

#[tokio::test]
async fn standalone_skill_does_not_offer_its_neighbors_or_request_their_directory() {
    let temp = TempDir::new().unwrap();
    let mut project = populated_skill(temp.path());
    project.path = temp.path().join("notes.md");
    std::fs::write(&project.path, "Standalone").unwrap();
    std::fs::write(temp.path().join("other.md"), "Other body").unwrap();
    let tool = SkillTool::new([project]);
    let (ctx, requests) = allow_context(&temp);
    let result = tool
        .execute(json!({"id":"notes","files":true}), &ctx)
        .await
        .unwrap();
    assert!(result.content.contains("Instructions"));
    assert!(!result.content.contains("<skill_files>"));
    assert!(!result.content.contains("other.md"));
    assert_eq!(requests.recorded().len(), 1);
    assert_eq!(requests.recorded()[0].target, "skill:notes");
}

#[tokio::test]
async fn mention_punctuation_never_beats_exact_identity_or_relaxes_permissions() {
    let temp = TempDir::new().unwrap();
    let tool = SkillTool::new(vec![
        skill(temp.path(), "tag", "Short", None, "short body"),
        skill(temp.path(), "tag.", "Literal", None, "literal body"),
    ]);
    let (ctx, requests) = allow_context(&temp);
    let output = tool.execute(json!({"id":"@tag."}), &ctx).await.unwrap();
    assert!(output.content.contains("literal body"));
    assert_eq!(requests.recorded()[0].target, "skill:tag.");
    for raw in [
        "tag,",
        "person@tag,",
        "@tag/path",
        "@TAG,",
        "@@tag!",
        "@tag/..",
        "(@tag)",
        "@tag, @tag",
    ] {
        assert!(
            matches!(
                tool.execute(json!({"id":raw}), &ctx).await,
                Err(ToolError::NotFound(_))
            ),
            "{raw}"
        );
    }
    assert_eq!(requests.recorded().len(), 1);
    let requester = StubPermissionRequester::deny();
    let denied = context(&temp, requester.clone(), AgentMode::Build);
    assert!(matches!(
        tool.execute(json!({"id":"@tag!"}), &denied).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(requester.recorded()[0].target, "skill:tag");
}
