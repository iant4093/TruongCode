//! Integration tests for the read-only discovery tools (`glob`, `grep`, `list`).
//!
//! Every test runs against a `tempfile::TempDir` working directory. Permission
//! requests are captured by a mock `PermissionRequester`; file trackers and
//! snapshot managers are unused by discovery tools but required by
//! `ToolContext`.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_core::{normalize_path, AgentMode, EventBus};
use opencode_tools::glob::GlobTool;
use opencode_tools::grep::GrepTool;
use opencode_tools::list::ListTool;
use opencode_tools::read::ReadTool;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

#[derive(Default)]
struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

struct UnusedSnapshots;

#[async_trait]
impl SnapshotManager for UnusedSnapshots {
    async fn snapshot(
        &self,
        _session_id: Uuid,
        _message_id: Uuid,
        _paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by discovery tools".to_owned(),
        ))
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by discovery tools".to_owned(),
        ))
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by discovery tools".to_owned(),
        ))
    }
}

/// Records every permission request and answers with a fixed decision.
#[derive(Clone)]
struct Permissions {
    decision: PermissionDecision,
    requests: Arc<Mutex<Vec<(PermissionAction, String)>>>,
}

impl Permissions {
    fn allowing() -> Arc<Self> {
        Self::with_decision(PermissionDecision::Allow)
    }

    fn denying() -> Arc<Self> {
        Self::with_decision(PermissionDecision::Deny)
    }

    fn with_decision(decision: PermissionDecision) -> Arc<Self> {
        Arc::new(Self {
            decision,
            requests: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn requests(&self) -> Vec<(PermissionAction, String)> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl PermissionRequester for Permissions {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests
            .lock()
            .unwrap()
            .push((request.action, request.target));
        Ok(self.decision)
    }
}

fn context(root: &Path, permissions: Arc<Permissions>) -> ToolContext {
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "search-test-call".to_owned(),
        workspace_root: root.to_path_buf(),
        working_dir: root.to_path_buf(),
        agent_mode: AgentMode::Build,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(UnusedSnapshots),
        lsp_client: None,
        permission_requester: permissions,
        events: EventBus::default(),
    }
}

// ---------------------------------------------------------------------------
// Filesystem helpers
// ---------------------------------------------------------------------------

fn write_file(root: &Path, relative: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, contents).unwrap();
    path
}

fn set_mtime(path: &Path, seconds_since_epoch: u64) {
    let file = OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds_since_epoch))
        .unwrap();
}

fn target(path: &Path) -> String {
    normalize_path(path)
}

fn path_rule(action: PermissionAction, path: &Path, effect: PermissionEffect) -> PermissionRule {
    PermissionRule {
        action,
        pattern: globset::escape(&normalize_path(path)),
        effect,
        scope: PermissionScope::Global,
    }
}

#[tokio::test]
async fn root_approval_prunes_denied_entries_before_paging_without_prompting_for_children() {
    use PermissionAction::{Glob, Grep, Read};
    use PermissionEffect::{Allow, Deny};
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for file in ["a-private/child.txt", "b-private.txt", "c-visible.txt"] {
        write_file(root, file, format!("needle {file}"));
    }
    let mut ctx = context(root, Permissions::allowing());
    let mut events = ctx.events.subscribe();
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(Read, root, Allow),
                path_rule(Glob, root, Allow),
                path_rule(Grep, root, Allow),
                path_rule(Read, &root.join("a-private"), Deny),
                path_rule(Read, &root.join("b-private.txt"), Deny),
            ],
            PermissionMode::Interactive,
        )
        .unwrap(),
    );
    for (tool, args) in [
        (
            &ReadTool::for_agent() as &dyn Tool,
            json!({"path":".", "limit":1}),
        ),
        (&ListTool::new(), json!({"limit":1})),
        (&GlobTool::new(), json!({"pattern":"**/*", "limit":1})),
        (&GrepTool::new(), json!({"pattern":"needle", "limit":1})),
        (
            &GrepTool::new(),
            json!({"pattern":"needle", "output_mode":"files"}),
        ),
        (
            &GrepTool::new(),
            json!({"pattern":"needle", "output_mode":"count"}),
        ),
    ] {
        let result = tokio::time::timeout(Duration::from_secs(3), tool.execute(args, &ctx))
            .await
            .expect("no per-entry prompt")
            .unwrap();
        assert!(!result.content.contains("private"), "{result:?}");
        assert!(result.content.contains("c-visible.txt"), "{result:?}");
        assert!(!result.truncated, "{result:?}");
        assert!(result.metadata.get("next_offset").is_none());
        if tool.name() == "read" {
            assert_eq!(result.metadata["total_entries"], 1);
        } else {
            assert_eq!(result.metadata["count"], 1);
        }
    }
    let denied = tokio::time::timeout(
        Duration::from_secs(3),
        GrepTool::new().execute(
            json!({"path":"a-private/child.txt","pattern":"needle"}),
            &ctx,
        ),
    )
    .await
    .expect("denied ancestor bypasses prompt")
    .unwrap_err();
    assert_eq!(
        denied,
        ToolError::PermissionDenied {
            action: Read,
            target: normalize_path(&root.join("a-private"))
        }
    );
    assert!(
        events.try_recv().is_err(),
        "discovery must not prompt for children"
    );
}

#[tokio::test]
async fn search_specific_denials_are_isolated_and_cover_platform_path_spellings() {
    use PermissionAction::{Glob, Grep};
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let filtered = normalize_path(&root);
    let plain = filtered
        .strip_prefix("//?/")
        .or_else(|| filtered.strip_prefix("/private"))
        .unwrap_or(&filtered);
    let plain = Path::new(plain);
    write_file(&root, "a-glob-only.txt", "needle");
    write_file(&root, "b-grep-only/child.txt", "needle");
    let mut ctx = context(&root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(Grep, &plain.join("a-glob-only.txt"), PermissionEffect::Deny),
                path_rule(Glob, &plain.join("b-grep-only"), PermissionEffect::Deny),
            ],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    let glob = GlobTool::new()
        .execute(json!({"pattern":"**/*"}), &ctx)
        .await
        .unwrap();
    assert_eq!(glob.content, "a-glob-only.txt");
    let grep = GrepTool::new()
        .execute(json!({"pattern":"needle"}), &ctx)
        .await
        .unwrap();
    assert_eq!(grep.content, "b-grep-only/child.txt:1: needle");
    let list = ListTool::new().execute(json!({}), &ctx).await.unwrap();
    assert!(
        list.content.contains("a-glob-only.txt") && list.content.contains("b-grep-only/child.txt")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn alias_walks_check_both_spellings_and_prune_links_to_denied_files() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for file in [
        "physical/hidden",
        "physical/logical-deny",
        "physical/visible",
    ] {
        write_file(root, file, "needle");
    }
    symlink("physical", root.join("alias")).unwrap();
    symlink("physical/hidden", root.join("innocent")).unwrap();
    let mut ctx = context(root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(
                    PermissionAction::Read,
                    &root.join("physical/hidden"),
                    PermissionEffect::Deny,
                ),
                path_rule(
                    PermissionAction::Read,
                    &root.join("alias/logical-deny"),
                    PermissionEffect::Deny,
                ),
            ],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    for (tool, args) in [
        (&ReadTool::for_agent() as &dyn Tool, json!({"path":"alias"})),
        (&ListTool::new(), json!({"path":"alias"})),
        (&GlobTool::new(), json!({"path":"alias","pattern":"**/*"})),
        (&GrepTool::new(), json!({"path":"alias","pattern":"needle"})),
    ] {
        let result = tool.execute(args, &ctx).await.unwrap();
        assert!(result.content.contains("visible"), "{result:?}");
        assert!(
            !result.content.contains("hidden") && !result.content.contains("logical-deny"),
            "{result:?}"
        );
    }
    let top = ListTool::new().execute(json!({}), &ctx).await.unwrap();
    assert!(!top.content.contains("innocent"));
}

#[cfg(unix)]
#[tokio::test]
async fn read_alias_does_not_attach_denied_guidance_or_claim_it_for_sibling_reads() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "physical/notes", "notes");
    write_file(root, "physical/AGENTS.md", "private guidance");
    write_file(root, "physical/CLAUDE.md", "fallback");
    std::os::unix::fs::symlink("physical", root.join("alias")).unwrap();
    let mut ctx = context(root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            [path_rule(
                PermissionAction::Read,
                &root.join("alias/AGENTS.md"),
                PermissionEffect::Deny,
            )],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    let mut output = ReadTool::for_agent()
        .execute(json!({"path":"alias/notes"}), &ctx)
        .await
        .unwrap();
    let original = output.content.clone();
    opencode_tools::read::instructions::attach(&ctx, &mut output, |_| {
        panic!("denied guidance claimed")
    })
    .await
    .unwrap();
    assert_eq!(output.content, original);
}

#[cfg(unix)]
#[tokio::test]
async fn guidance_requires_both_alias_and_physical_approval_before_loading() {
    use opencode_tools::read::instructions;
    use PermissionAction::Read;
    use PermissionEffect::{Allow, Ask, Deny};
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let real = write_file(&root, "real/AGENTS.md", "REVIEWED");
    write_file(&root, "real/CLAUDE.md", "NO_FALLBACK");
    write_file(&root, "real/source", "file");
    std::os::unix::fs::symlink("real", root.join("alias")).unwrap();
    let alias = root.join("alias/AGENTS.md");
    let mut ctx = context(&root, Permissions::allowing());
    for (logical, physical) in [
        (Ask, Allow),
        (Allow, Ask),
        (Deny, Allow),
        (Allow, Deny),
        (Allow, Allow),
    ] {
        ctx.permission_requester = Arc::new(
            PermissionEngine::new(
                ctx.events.clone(),
                [
                    path_rule(Read, &root.join("alias/source"), Allow),
                    path_rule(Read, &alias, logical),
                    path_rule(Read, &real, physical),
                ],
                PermissionMode::NonInteractive,
            )
            .unwrap(),
        );
        let mut out = ReadTool::for_agent()
            .execute(json!({"path":"alias/source"}), &ctx)
            .await
            .unwrap();
        let mut claimed = false;
        instructions::attach(&ctx, &mut out, |_| {
            claimed = true;
            true
        })
        .await
        .unwrap();
        assert_eq!(claimed, logical != Deny && physical != Deny);
        assert_eq!(
            out.content.contains("REVIEWED"),
            logical == Allow && physical == Allow
        );
        assert!(!out.content.contains("NO_FALLBACK"));
        assert!(out.content.ends_with("1: file\n"));
    }
}

// ---------------------------------------------------------------------------
// glob
// ---------------------------------------------------------------------------

#[tokio::test]
async fn glob_respects_gitignore_and_sorts_by_mtime_desc() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "ignored.txt\nignored_dir/\n");
    let older = write_file(root, "older.txt", "older");
    let newer = write_file(root, "newer.txt", "newer");
    let nested = write_file(root, "nested/deep.txt", "deep");
    write_file(root, "ignored.txt", "ignored");
    write_file(root, "ignored_dir/child.txt", "ignored dir");
    set_mtime(&older, 1_700_000_100);
    set_mtime(&nested, 1_700_000_200);
    set_mtime(&newer, 1_700_000_300);

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());
    let output = GlobTool::new()
        .execute(json!({ "pattern": "**/*.txt" }), &ctx)
        .await
        .unwrap();

    assert!(!output.truncated);
    assert_eq!(output.content, "newer.txt\nnested/deep.txt\nolder.txt");
    assert_eq!(output.metadata["count"], json!(3));
    assert_eq!(output.metadata["truncated"], json!(false));
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Glob, target(root))]
    );
}

#[tokio::test]
async fn bare_globs_search_nested_names_but_explicit_paths_stay_rooted() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for name in [
        "main.rs",
        "pkg/main.rs",
        "pkg/src/main.rs",
        "pkg/src/sub/lib.rs",
        "pkg/sub/src/main.rs",
        "pkg/src/sub/other.ts",
    ] {
        set_mtime(&write_file(root, name, ""), 1_700_000_001);
    }
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());
    let all = "pkg/main.rs\npkg/src/main.rs\npkg/src/sub/lib.rs\npkg/sub/src/main.rs";
    let cases = [
        ("*.rs", all),
        ("**/*.rs", all),
        (
            "main.rs",
            "pkg/main.rs\npkg/src/main.rs\npkg/sub/src/main.rs",
        ),
        ("lib.?s", "pkg/src/sub/lib.rs"),
        ("./*.rs", "pkg/main.rs"),
        ("src/*.rs", "pkg/src/main.rs"),
        ("./src/**/*.rs", "pkg/src/main.rs\npkg/src/sub/lib.rs"),
        #[cfg(windows)]
        (r".\*.rs", "pkg/main.rs"),
        #[cfg(windows)]
        (r"src\*.rs", "pkg/src/main.rs"),
    ];
    for (pattern, expected) in cases {
        let output = GlobTool::for_agent()
            .execute(json!({"pattern":pattern,"path":"pkg"}), &ctx)
            .await
            .unwrap();
        assert_eq!(output.content, expected, "pattern {pattern}");
        assert!(!output.truncated);
    }
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Glob, target(&root.join("pkg"))); cases.len()]
    );
}

#[tokio::test]
async fn bare_globs_page_only_visible_matches_after_read_and_glob_denials() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "ignored/\n.hidden/ignored.rs\n");
    for name in [
        ".git/metadata.rs",
        ".hidden/ignored.rs",
        ".hidden/open.rs",
        "a/open.rs",
        "b/open.rs",
        "blocked/private.rs",
        "ignored/other.rs",
        "nested/denied.rs",
    ] {
        set_mtime(&write_file(root, name, ""), 1_700_000_001);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("blocked/private.rs", root.join("link.rs")).unwrap();
    let mut ctx = context(root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(
                    PermissionAction::Read,
                    &root.join("blocked"),
                    PermissionEffect::Deny,
                ),
                path_rule(
                    PermissionAction::Glob,
                    &root.join("nested/denied.rs"),
                    PermissionEffect::Deny,
                ),
            ],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    let mut args = json!({"pattern":"*.rs","limit":1});
    let first = GlobTool.execute(args.clone(), &ctx).await.unwrap();
    assert_eq!(first.content.lines().next(), Some("a/open.rs"));
    assert_eq!(first.metadata["next_offset"], 2);
    assert!(first.truncated);
    args["offset"] = first.metadata["next_offset"].clone();
    let last = GlobTool.execute(args, &ctx).await.unwrap();
    assert_eq!(last.content, "b/open.rs");
    assert!(!last.truncated);
    let hidden = GlobTool
        .execute(json!({"pattern":"*.rs","hidden":true}), &ctx)
        .await
        .unwrap();
    assert_eq!(hidden.content, ".hidden/open.rs\na/open.rs\nb/open.rs");
    assert_eq!(hidden.metadata["count"], 3);
}

#[tokio::test]
async fn glob_caps_results_at_200_with_truncation_notice() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for index in 0..205 {
        let path = write_file(root, &format!("file-{index:03}.txt"), "x");
        set_mtime(&path, 1_700_000_000);
    }

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = GlobTool::new()
        .execute(json!({ "pattern": "*.txt" }), &ctx)
        .await
        .unwrap();

    assert!(output.truncated);
    let lines: Vec<&str> = output.content.lines().collect();
    assert_eq!(lines.len(), 201);
    assert_eq!(lines[0], "file-000.txt");
    assert_eq!(lines[199], "file-199.txt");
    assert!(lines[200].to_lowercase().contains("truncated"));
    assert_eq!(output.metadata["count"], json!(200));
    assert_eq!(output.metadata["truncated"], json!(true));
}

#[tokio::test]
async fn glob_invalid_pattern_returns_typed_error_without_permission_request() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());

    let error = GlobTool::new()
        .execute(json!({ "pattern": "[" }), &ctx)
        .await
        .unwrap_err();
    match error {
        ToolError::InvalidInput(message) => {
            assert!(message.contains("invalid glob"), "message: {message}");
            assert!(message.contains('['), "message: {message}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn glob_reports_no_matches_and_validates_arguments() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "a.txt", "a");
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    let output = GlobTool::new()
        .execute(json!({ "pattern": "**/*.rs" }), &ctx)
        .await
        .unwrap();
    assert!(!output.truncated);
    assert_eq!(output.content, "No files found");
    assert_eq!(output.metadata["count"], json!(0));
    assert_eq!(output.metadata["truncated"], json!(false));

    // A leading `./` is equivalent to a pattern relative to the search root.
    let dot_prefixed = GlobTool::new()
        .execute(json!({ "pattern": "./*.txt" }), &ctx)
        .await
        .unwrap();
    assert_eq!(dot_prefixed.content, "a.txt");

    let error = GlobTool::new().execute(json!({}), &ctx).await.unwrap_err();
    match error {
        ToolError::InvalidArguments(message) => {
            assert!(
                message.contains("missing field `pattern`"),
                "message: {message}"
            );
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }

    let error = GlobTool::new()
        .execute(json!({ "pattern": "*.txt", "path": 42 }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::InvalidArguments(_)));
}

#[tokio::test]
async fn search_tools_reject_roots_outside_workspace_without_permission_request() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    write_file(outside.path(), "outside.txt", "x");

    let permissions = Permissions::allowing();
    let ctx = context(workspace.path(), permissions.clone());
    let outside_arg = outside.path().to_str().unwrap();
    let outside_name = outside
        .path()
        .file_name()
        .expect("outside temp dir name")
        .to_string_lossy()
        .into_owned();
    let traversal_arg = format!("../{outside_name}");

    for path in [outside_arg, traversal_arg.as_str()] {
        let error = GlobTool::new()
            .execute(json!({ "pattern": "*.txt", "path": path }), &ctx)
            .await
            .expect_err("glob outside workspace must be rejected");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "glob path {path}: {error:?}"
        );
        let error = GrepTool::new()
            .execute(json!({ "pattern": "x", "path": path }), &ctx)
            .await
            .expect_err("grep outside workspace must be rejected");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "grep path {path}: {error:?}"
        );
        let error = ListTool::new()
            .execute(json!({ "path": path }), &ctx)
            .await
            .expect_err("list outside workspace must be rejected");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "list path {path}: {error:?}"
        );
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("escape-dir"))
            .expect("symlink outside directory");
        for path in ["escape-dir", "escape-dir/outside.txt"] {
            let error = GlobTool::new()
                .execute(json!({ "pattern": "**/*", "path": path }), &ctx)
                .await
                .expect_err("glob through symlink outside workspace must be rejected");
            assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
            let error = GrepTool::new()
                .execute(json!({ "pattern": "x", "path": path }), &ctx)
                .await
                .expect_err("grep through symlink outside workspace must be rejected");
            assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
            let error = ListTool::new()
                .execute(json!({ "path": path }), &ctx)
                .await
                .expect_err("list through symlink outside workspace must be rejected");
            assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
        }
    }

    assert!(
        permissions.requests().is_empty(),
        "containment rejection must happen before any permission request: {:?}",
        permissions.requests()
    );
}

// ---------------------------------------------------------------------------
// grep
// ---------------------------------------------------------------------------

#[tokio::test]
async fn grep_matches_with_line_numbers_include_filter_gitignore_and_binary_skip() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "ignored/\n*.log\n");
    write_file(
        root,
        "src/main.rs",
        "fn main() {\n    let needle = 1;\n    println!(\"done\");\n}\n",
    );
    write_file(root, "src/lib.rs", "// no match here\n");
    write_file(root, "notes.txt", "needle in notes\n");
    write_file(root, "debug.log", "needle in log\n");
    write_file(root, "ignored/secret.rs", "needle in ignored\n");
    write_file(root, "binary.bin", b"\x00\x01needle\n");

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    let all = GrepTool::new()
        .execute(json!({ "pattern": "needle" }), &ctx)
        .await
        .unwrap();
    assert!(!all.truncated);
    assert_eq!(
        all.content,
        "notes.txt:1: needle in notes\nsrc/main.rs:2:     let needle = 1;"
    );
    assert_eq!(all.metadata["count"], json!(2));
    assert_eq!(all.metadata["truncated"], json!(false));

    let included = GrepTool::new()
        .execute(json!({ "pattern": "needle", "include": "*.rs" }), &ctx)
        .await
        .unwrap();
    assert_eq!(included.content, "src/main.rs:2:     let needle = 1;");
    assert_eq!(included.metadata["count"], json!(1));

    let nested_include = GrepTool::new()
        .execute(
            json!({ "pattern": "needle", "include": "src/**/*.rs" }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(nested_include.content, "src/main.rs:2:     let needle = 1;");

    let expected_target = target(root);
    assert_eq!(
        permissions.requests(),
        vec![
            (PermissionAction::Grep, expected_target.clone()),
            (PermissionAction::Grep, expected_target.clone()),
            (PermissionAction::Grep, expected_target),
        ]
    );
}

#[tokio::test]
async fn grep_caps_matches_at_100_with_truncation_notice() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let contents: String = (1..=120)
        .map(|index| format!("needle line {index}\n"))
        .collect();
    write_file(root, "many.txt", contents);

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = GrepTool::new()
        .execute(json!({ "pattern": "needle" }), &ctx)
        .await
        .unwrap();

    assert!(output.truncated);
    let lines: Vec<&str> = output.content.lines().collect();
    assert_eq!(lines.len(), 101);
    assert_eq!(lines[0], "many.txt:1: needle line 1");
    assert_eq!(lines[99], "many.txt:100: needle line 100");
    assert!(lines[100].to_lowercase().contains("truncated"));
    assert_eq!(output.metadata["count"], json!(100));
    assert_eq!(output.metadata["truncated"], json!(true));
}

#[tokio::test]
async fn grep_at_exactly_100_matches_is_not_truncated() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let contents: String = (1..=100)
        .map(|index| format!("needle line {index}\n"))
        .collect();
    write_file(root, "exact.txt", contents);

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = GrepTool::new()
        .execute(json!({ "pattern": "needle" }), &ctx)
        .await
        .unwrap();

    assert!(!output.truncated);
    assert_eq!(output.content.lines().count(), 100);
    assert_eq!(output.metadata["count"], json!(100));
    assert_eq!(output.metadata["truncated"], json!(false));
}

#[tokio::test]
async fn grep_truncates_long_matched_lines_at_500_chars_on_char_boundary() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let long_line = format!("needle {}", "é".repeat(700));
    write_file(root, "long.txt", format!("{long_line}\nshort needle\n"));

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = GrepTool::new()
        .execute(json!({ "pattern": "needle" }), &ctx)
        .await
        .unwrap();

    let lines: Vec<&str> = output.content.lines().collect();
    assert_eq!(lines.len(), 2);
    let preview = lines[0].strip_prefix("long.txt:1: ").unwrap();
    assert_eq!(preview.chars().count(), 501);
    assert!(preview.ends_with('…'));
    let expected_prefix: String = long_line.chars().take(500).collect();
    assert_eq!(preview.strip_suffix('…'), Some(expected_prefix.as_str()));
    assert_eq!(lines[1], "long.txt:2: short needle");
}

#[tokio::test]
async fn grep_invalid_regex_returns_typed_error_without_permission_request() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());

    let error = GrepTool::new()
        .execute(json!({ "pattern": "(" }), &ctx)
        .await
        .unwrap_err();
    match error {
        ToolError::InvalidInput(message) => {
            assert!(message.contains("invalid regex"), "message: {message}");
            assert!(message.contains('('), "message: {message}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn grep_reports_no_matches() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "a.txt", "hello world\n");
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);

    let output = GrepTool::new()
        .execute(json!({ "pattern": "does-not-exist" }), &ctx)
        .await
        .unwrap();
    assert_eq!(output.content, "No matches found");
    assert!(!output.truncated);
    assert_eq!(output.metadata["count"], json!(0));
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_limits_depth_and_produces_deterministic_tree() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "a.txt", "a");
    write_file(root, "dir/b.txt", "b");
    write_file(root, "dir/nested/c.txt", "c");
    write_file(root, "dir/nested/deeper/d.txt", "d");

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    let default = ListTool::new().execute(json!({}), &ctx).await.unwrap();
    assert!(!default.truncated);
    assert_eq!(default.content, "a.txt\ndir/\ndir/b.txt\ndir/nested/");
    assert_eq!(default.metadata["count"], json!(4));
    assert_eq!(default.metadata["depth"], json!(2));

    let depth_one = ListTool::new()
        .execute(json!({ "depth": 1 }), &ctx)
        .await
        .unwrap();
    assert_eq!(depth_one.content, "a.txt\ndir/");

    let depth_three = ListTool::new()
        .execute(json!({ "depth": 3 }), &ctx)
        .await
        .unwrap();
    assert_eq!(
        depth_three.content,
        "a.txt\ndir/\ndir/b.txt\ndir/nested/\ndir/nested/c.txt\ndir/nested/deeper/"
    );

    let repeated = ListTool::new().execute(json!({}), &ctx).await.unwrap();
    assert_eq!(repeated.content, default.content);

    let expected_target = target(root);
    assert_eq!(
        permissions.requests(),
        vec![
            (PermissionAction::Read, expected_target.clone()),
            (PermissionAction::Read, expected_target.clone()),
            (PermissionAction::Read, expected_target.clone()),
            (PermissionAction::Read, expected_target),
        ]
    );
}

#[tokio::test]
async fn list_marks_safe_directory_links_without_descending_and_filters_before_paging() {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as dir_link, symlink as file_link};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as dir_link, symlink_file as file_link};

    let temp = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "real/sub/leaf.txt", "leaf");
    write_file(root, "denied/child/private.txt", "private");
    write_file(other.path(), "foreign.txt", "outside");
    write_file(root, ".git/objects/internal", "private");
    dir_link(root.join("real/sub"), root.join("directory")).unwrap();
    file_link(root.join("real/sub/leaf.txt"), root.join("file")).unwrap();
    dir_link(root.join("directory"), root.join("chain")).unwrap();
    dir_link(root.join("denied/child"), root.join("a-child")).unwrap();
    dir_link(root.join("real"), root.join("a-blocked")).unwrap();
    dir_link(other.path(), root.join("a-escape")).unwrap();
    dir_link(root.join("gone"), root.join("a-broken")).unwrap();
    dir_link(root.join(".git/objects"), root.join("a-git")).unwrap();
    dir_link(root, root.join("real/back")).unwrap();

    let mut ctx = context(root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(
                    PermissionAction::Read,
                    &root.join("denied"),
                    PermissionEffect::Deny,
                ),
                path_rule(
                    PermissionAction::Read,
                    &root.join("a-blocked"),
                    PermissionEffect::Deny,
                ),
            ],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    let list = ListTool::new();
    let result = list.execute(json!({"depth":5}), &ctx).await.unwrap();
    assert_eq!(
        result.content,
        "chain/\ndirectory/\nfile\nreal/\nreal/back/\nreal/sub/\nreal/sub/leaf.txt"
    );
    assert_eq!(result.metadata["count"], 7);
    let page = list
        .execute(json!({"limit":2,"exclude":["chain/", "file/"]}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        page.content.lines().take(2).collect::<Vec<_>>(),
        ["directory/", "file"]
    );
    assert!(page.truncated);
    assert_eq!(page.metadata["next_offset"], 3);
    let next = list
        .execute(
            json!({"depth":1,"offset":3,"exclude":["chain/", "file/"]}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(next.content, "real/");
    assert!(!next.truncated);
}

#[cfg(unix)]
#[tokio::test]
async fn list_omits_disconnected_link_cycles_and_special_link_targets() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let _socket = std::os::unix::net::UnixListener::bind(root.join(".socket")).unwrap();
    symlink(".socket", root.join("local")).unwrap();
    symlink("b", root.join("a")).unwrap();
    symlink("a", root.join("b")).unwrap();
    write_file(root, "folder/file", "visible");
    symlink("folder", root.join("line\nbreak")).unwrap();
    let ctx = context(root, Permissions::allowing());
    let result = ListTool::new()
        .execute(json!({"depth":1}), &ctx)
        .await
        .unwrap();
    assert_eq!(result.content, "folder/\nline\\nbreak/");
    assert_eq!(result.metadata["count"], 2);
}

#[tokio::test]
async fn list_respects_gitignore() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "ignored/\n*.tmp\n");
    write_file(root, "keep.txt", "keep");
    write_file(root, "scratch.tmp", "tmp");
    write_file(root, "ignored/hidden.txt", "hidden");
    write_file(root, "src/main.rs", "fn main() {}");

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = ListTool::new().execute(json!({}), &ctx).await.unwrap();

    assert!(!output.truncated);
    assert_eq!(output.content, "keep.txt\nsrc/\nsrc/main.rs");
}

#[tokio::test]
async fn list_caps_entries_at_200_with_truncation_notice() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for index in 0..205 {
        write_file(root, &format!("entry-{index:03}.txt"), "x");
    }

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions);
    let output = ListTool::new()
        .execute(json!({ "depth": 1 }), &ctx)
        .await
        .unwrap();

    assert!(output.truncated);
    let lines: Vec<&str> = output.content.lines().collect();
    assert_eq!(lines.len(), 201);
    assert_eq!(lines[0], "entry-000.txt");
    assert_eq!(lines[199], "entry-199.txt");
    assert!(lines[200].to_lowercase().contains("truncated"));
    assert_eq!(output.metadata["count"], json!(200));
    assert_eq!(output.metadata["truncated"], json!(true));
}

#[tokio::test]
async fn list_validates_depth_and_handles_empty_directory() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    let zero = ListTool::new()
        .execute(json!({ "depth": 0 }), &ctx)
        .await
        .unwrap_err();
    match zero {
        ToolError::InvalidInput(message) => {
            assert!(message.contains("depth"), "message: {message}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    let negative = ListTool::new()
        .execute(json!({ "depth": -1 }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(negative, ToolError::InvalidArguments(_)));
    let fractional = ListTool::new()
        .execute(json!({ "depth": 1.5 }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(fractional, ToolError::InvalidArguments(_)));
    let wrong_path_type = ListTool::new()
        .execute(json!({ "path": 5 }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(wrong_path_type, ToolError::InvalidArguments(_)));
    assert!(permissions.requests().is_empty());

    let output = ListTool::new().execute(json!({}), &ctx).await.unwrap();
    assert_eq!(output.content, "No files or directories found");
    assert!(!output.truncated);
    assert_eq!(output.metadata["count"], json!(0));
}

// ---------------------------------------------------------------------------
// Shared permission / contract behavior
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_tools_request_expected_permission_action_and_root() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "sub/note.txt", "needle");

    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    GlobTool::new()
        .execute(json!({ "pattern": "*.txt", "path": "sub" }), &ctx)
        .await
        .unwrap();
    GrepTool::new()
        .execute(json!({ "pattern": "needle", "path": "sub" }), &ctx)
        .await
        .unwrap();
    ListTool::new()
        .execute(json!({ "path": "sub" }), &ctx)
        .await
        .unwrap();

    let expected = target(&root.join("sub"));
    assert_eq!(
        permissions.requests(),
        vec![
            (PermissionAction::Glob, expected.clone()),
            (PermissionAction::Grep, expected.clone()),
            (PermissionAction::Read, expected),
        ]
    );
}

#[tokio::test]
async fn search_tools_denied_permission_returns_error_before_touching_filesystem() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let sentinel = write_file(root, "needle.txt", "needle");
    let missing = root.join("does-not-exist");
    let missing_arg = missing.to_str().unwrap();

    let permissions = Permissions::denying();
    let ctx = context(root, permissions.clone());

    let error = GlobTool::new()
        .execute(json!({ "pattern": "**/*", "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Glob,
            target: target(&missing),
        }
    );

    let error = GrepTool::new()
        .execute(json!({ "pattern": "needle", "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Grep,
            target: target(&missing),
        }
    );

    let error = ListTool::new()
        .execute(json!({ "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            target: target(&missing),
        }
    );

    // A denied call must win over path validation (no filesystem probe) and
    // must leave the workspace untouched.
    assert_eq!(
        permissions.requests(),
        vec![
            (PermissionAction::Glob, target(&missing)),
            (PermissionAction::Grep, target(&missing)),
            (PermissionAction::Read, target(&missing)),
        ]
    );
    assert!(!missing.exists());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "needle");
}

#[tokio::test]
async fn search_tools_handle_missing_paths_and_file_roots() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let file = write_file(root, "single.txt", "alpha\nneedle here\n");
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());

    let missing_arg = "missing-dir";
    let error = GlobTool::new()
        .execute(json!({ "pattern": "**/*", "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::NotFound(_)), "got {error:?}");

    let error = GrepTool::new()
        .execute(json!({ "pattern": "needle", "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::NotFound(_)), "got {error:?}");

    let error = ListTool::new()
        .execute(json!({ "path": missing_arg }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::NotFound(_)), "got {error:?}");

    let file_arg = file.to_str().unwrap();
    let error = GlobTool::new()
        .execute(json!({ "pattern": "*", "path": file_arg }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::InvalidInput(_)), "got {error:?}");

    let error = ListTool::new()
        .execute(json!({ "path": file_arg }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::InvalidInput(_)), "got {error:?}");

    let output = GrepTool::new()
        .execute(json!({ "pattern": "needle", "path": file_arg }), &ctx)
        .await
        .unwrap();
    assert_eq!(output.content, "single.txt:2: needle here");
    assert_eq!(
        permissions.requests().last(),
        Some(&(PermissionAction::Grep, target(&file)))
    );
}

#[tokio::test]
async fn search_tools_expose_contract_metadata() {
    let glob = GlobTool::new();
    assert_eq!(glob.name(), "glob");
    assert_eq!(glob.definition().name, "glob");
    assert_eq!(glob.permission_action(), Some(PermissionAction::Glob));
    assert!(glob.is_read_only());
    assert!(glob.affected_paths(&json!({ "pattern": "*" })).is_empty());
    let glob_schema = glob.definition().parameters;
    assert_eq!(glob_schema["required"], json!(["pattern"]));
    assert_eq!(glob_schema["properties"]["path"]["type"], json!("string"));

    let grep = GrepTool::new();
    assert_eq!(grep.name(), "grep");
    assert_eq!(grep.definition().name, "grep");
    assert_eq!(grep.permission_action(), Some(PermissionAction::Grep));
    assert!(grep.is_read_only());
    assert!(grep.affected_paths(&json!({ "pattern": "*" })).is_empty());
    let grep_schema = grep.definition().parameters;
    assert_eq!(grep_schema["required"], json!(["pattern"]));
    assert_eq!(
        grep_schema["properties"]["include"]["type"],
        json!("string")
    );

    let list = ListTool::new();
    assert_eq!(list.name(), "list");
    assert_eq!(list.definition().name, "list");
    assert_eq!(list.permission_action(), Some(PermissionAction::Read));
    assert!(list.is_read_only());
    assert!(list.affected_paths(&json!({})).is_empty());
    let list_schema = list.definition().parameters;
    assert!(list_schema.get("required").is_none());
    assert_eq!(list_schema["properties"]["depth"]["minimum"], json!(1));
}

#[tokio::test]
async fn grep_literal_case_and_mode_paging_are_consistent_across_files() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(temp.path(), "a.txt", "F[oo\nF[OO\nnot a match\n");
    write_file(temp.path(), "b.txt", "f[oo\n");
    write_file(temp.path(), "c.txt", "f[Oo\nf[oo\n");
    let grep = GrepTool::new();
    let mut args = json!({"pattern":"f[oo","literal":true,"limit":2});
    let exact = grep.execute(args.clone(), &ctx).await.unwrap();
    assert_eq!(exact.content, "b.txt:1: f[oo\nc.txt:2: f[oo");
    assert!(!exact.truncated);
    args["caseSensitive"] = json!(false);
    let mut results = Vec::new();
    for offset in [1, 3, 5] {
        args["offset"] = json!(offset);
        let page = grep.execute(args.clone(), &ctx).await.unwrap();
        let count = page.metadata["count"].as_u64().unwrap() as usize;
        results.extend(page.content.lines().take(count).map(str::to_owned));
        if offset < 5 {
            assert_eq!(page.metadata["next_offset"], offset + 2);
            assert!(page.content.contains(&format!("offset={}", offset + 2)));
        } else {
            assert!(!page.truncated);
        }
    }
    assert_eq!(
        results,
        [
            "a.txt:1: F[oo",
            "a.txt:2: F[OO",
            "b.txt:1: f[oo",
            "c.txt:1: f[Oo",
            "c.txt:2: f[oo"
        ]
    );
    args["output_mode"] = json!("count");
    args["offset"] = json!(2);
    assert_eq!(
        grep.execute(args.clone(), &ctx).await.unwrap().content,
        "b.txt: 1\nc.txt: 2"
    );
    args["output_mode"] = json!("files");
    assert_eq!(
        grep.execute(args, &ctx).await.unwrap().content,
        "b.txt\nc.txt"
    );
}

#[tokio::test]
async fn search_hidden_entries_still_respect_gitignore_and_skip_git_metadata() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(temp.path(), ".gitignore", ".private/ignored.txt\n");
    write_file(temp.path(), ".private/ignored.txt", "secret");
    write_file(temp.path(), ".git/config", "secret");
    write_file(temp.path(), ".private/ok.txt", "visible");
    let tools: [&dyn Tool; 3] = [&GrepTool, &GlobTool, &ListTool];
    for tool in tools {
        let mut args = match tool.name() {
            "grep" => json!({"pattern":"visible|secret"}),
            "glob" => json!({"pattern":"**/*"}),
            _ => json!({"depth":3}),
        };
        let initial = tool.execute(args.clone(), &ctx).await.unwrap();
        assert!(!initial.content.contains("ok.txt"));
        args["hidden"] = json!(true);
        let hidden = tool.execute(args, &ctx).await.unwrap();
        assert!(
            hidden.content.contains(".private/ok.txt"),
            "{}: {}",
            tool.name(),
            hidden.content
        );
        assert!(!hidden.content.contains("ignored.txt") && !hidden.content.contains(".git/config"));
    }
}

#[tokio::test]
async fn list_and_glob_resume_without_repeating_equal_mtime_rows() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    for name in ["c", "a", "d", "b"] {
        set_mtime(&write_file(temp.path(), name, ""), 1_700_000_001);
    }
    let tools: [&dyn Tool; 2] = [&GlobTool, &ListTool];
    for tool in tools {
        let mut args = if tool.name() == "glob" {
            json!({"pattern":"*"})
        } else {
            json!({})
        };
        args["limit"] = json!(2);
        let first = tool.execute(args.clone(), &ctx).await.unwrap();
        assert!(first.content.starts_with("a\nb\n"));
        assert_eq!(first.metadata["next_offset"], 3);
        args["offset"] = first.metadata["next_offset"].clone();
        let last = tool.execute(args.clone(), &ctx).await.unwrap();
        assert_eq!(last.content, "c\nd");
        assert!(!last.truncated);
        args["offset"] = json!(usize::MAX);
        assert_eq!(tool.execute(args, &ctx).await.unwrap().metadata["count"], 0);
    }
}

#[tokio::test]
async fn quoted_search_pages_match_native_results_and_permission_targets() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    for file in ["true/a.txt", "true/b.txt", "true/c.txt"] {
        write_file(root, file, "one\nA+B\nthree\naab\n");
    }
    write_file(root, "true/deeper/d.md", "inner");
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());
    for (tool, plain, quoted, action) in [
        (
            &GlobTool as &dyn Tool,
            json!({"path":"true","pattern":"*.txt","limit":1,"offset":2}),
            json!({"path":"true","pattern":"*.txt","limit":"1","offset":"2"}),
            PermissionAction::Glob,
        ),
        (
            &ListTool,
            json!({"path":"true","depth":1,"offset":2,"limit":1}),
            json!({"path":"true","depth":"1","offset":"2","limit":"1"}),
            PermissionAction::Read,
        ),
        (
            &GrepTool,
            json!({"path":"true","pattern":"a+b","literal":true,"case_sensitive":false,"max_line_chars":128,"context":0,"before_context":1,"after_context":1,"limit":1,"offset":2}),
            json!({"path":"true","pattern":"a+b","literal":"true","case_sensitive":"false","max_line_chars":"128","context":"0","before_context":"1","after_context":"1","limit":"1","offset":"2"}),
            PermissionAction::Grep,
        ),
        (
            &GrepTool,
            json!({"path":"true","pattern":"a+b","literal":false,"caseSensitive":true,"maxLineChars":125,"beforeContext":1,"afterContext":0,"limit":1,"offset":2}),
            json!({"path":"true","pattern":"a+b","literal":"false","caseSensitive":"true","maxLineChars":"125","beforeContext":"1","afterContext":"0","limit":"1","offset":"2"}),
            PermissionAction::Grep,
        ),
    ] {
        let before = permissions.requests().len();
        let expected = tool.execute(plain, &ctx).await.unwrap();
        let actual = tool.execute(quoted, &ctx).await.unwrap();
        assert!(!expected.content.is_empty());
        assert_eq!(actual.content, expected.content);
        assert_eq!(actual.metadata, expected.metadata);
        assert_eq!(actual.truncated, expected.truncated);
        assert_eq!(
            permissions.requests()[before..],
            [
                (action, target(&root.join("true"))),
                (action, target(&root.join("true")))
            ]
        );
    }
}

#[tokio::test]
async fn search_repairs_preserve_denials_cancellation_and_workspace_limits() {
    let root = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    write_file(root.path(), "true/needle", "needle");
    let permissions = Permissions::denying();
    let ctx = context(root.path(), permissions.clone());
    for (tool, action) in [
        (&GlobTool as &dyn Tool, PermissionAction::Glob),
        (&ListTool, PermissionAction::Read),
        (&GrepTool, PermissionAction::Grep),
    ] {
        let outside_args = json!({"path":outside.path(),"pattern":"needle","limit":"1"});
        assert!(matches!(
            tool.execute(outside_args, &ctx).await,
            Err(ToolError::InvalidInput(_))
        ));
        let args = json!({"path":"true","pattern":"needle","limit":"1","offset":"1"});
        let error = tool.execute(args, &ctx).await.unwrap_err();
        assert_eq!(
            error,
            ToolError::PermissionDenied {
                action,
                target: target(&root.path().join("true"))
            }
        );
    }
    ctx.cancel.cancel();
    assert!(matches!(
        GrepTool
            .execute(
                json!({"pattern":"needle","literal":"true","context":"1"}),
                &ctx
            )
            .await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(permissions.requests().len(), 3);
}

#[tokio::test]
async fn invalid_quoted_search_fields_fail_before_permission_or_traversal() {
    let root = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(root.path(), permissions.clone());
    for tool in [&GrepTool as &dyn Tool, &GlobTool, &ListTool] {
        for s in [
            "",
            " ",
            "1 ",
            "+1",
            "01",
            "-1",
            "1.0",
            "1e2",
            "９",
            "9007199254740992",
            "18446744073709551616",
            "PRIVATE",
        ] {
            let err = tool
                .execute(json!({"pattern":"x","offset":s}), &ctx)
                .await
                .unwrap_err();
            assert!(matches!(err, ToolError::InvalidArguments(_)));
            assert!(!err.to_string().contains("PRIVATE"));
        }
        for args in [
            json!({"pattern":"x","limit":"0"}),
            json!({"pattern":"x","hidden":"true"}),
            json!({"pattern":"x","path":false,"limit":"1"}),
        ] {
            assert!(tool.execute(args, &ctx).await.is_err());
        }
    }
    for args in [
        json!({"pattern":"x","literal":"TRUE"}),
        json!({"pattern":"x","caseSensitive":"1"}),
        json!({"pattern":"x","case_sensitive":" false"}),
        json!({"pattern":"x","case_sensitive":"true","caseSensitive":false}),
        json!({"pattern":"x","context":"11"}),
        json!({"pattern":"x","maxLineChars":"2001"}),
        json!({"pattern":"x","context":"1","output_mode":"files"}),
    ] {
        assert!(GrepTool.execute(args, &ctx).await.is_err());
    }
    assert!(ListTool.execute(json!({"depth":"0"}), &ctx).await.is_err());
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn search_rejects_bad_pages_and_cancellation_before_permissions() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());
    let tools: [&dyn Tool; 3] = [&GrepTool, &GlobTool, &ListTool];
    for tool in tools {
        for field in ["offset", "limit"] {
            let mut args = json!({"pattern":"x"});
            args[field] = json!(0);
            assert!(matches!(
                tool.execute(args, &ctx).await,
                Err(ToolError::InvalidInput(_))
            ));
        }
    }
    assert!(matches!(
        GrepTool.execute(json!({"pattern":""}), &ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
    ctx.cancel.cancel();
    for tool in tools {
        assert!(matches!(
            tool.execute(json!({"pattern":"x"}), &ctx).await,
            Err(ToolError::Cancelled)
        ));
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn grep_centers_long_unicode_lines_on_the_first_real_match() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    let left = "🦀".repeat(800);
    let right = "λ".repeat(600);
    write_file(
        temp.path(),
        "large.txt",
        format!("{left}F[x]42{right}\n{left}f[x]99\n"),
    );
    for pattern in [
        json!({"pattern":"f[x]","literal":true,"case_sensitive":false}),
        json!({"pattern":r"[Ff]\[x\]\d+"}),
    ] {
        let output = GrepTool::new().execute(pattern, &ctx).await.unwrap();
        let lines: Vec<_> = output.content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("🦀F[x]42λ") && lines[0].ends_with('…'));
        assert!(lines[1].ends_with("🦀f[x]99"));
        for line in lines {
            let (_, preview) = line.split_once(": ").unwrap();
            assert!(preview.starts_with('…'));
            assert_eq!(preview.trim_matches('…').chars().count(), 500);
        }
    }
}

#[tokio::test]
async fn grep_wider_previews_keep_unicode_intact_and_count_clipped_hits() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    let prefix = "🦀".repeat(1200);
    let suffix = "λ".repeat(1000);
    let line = format!("{prefix}F[x] {suffix}f[x]");
    write_file(temp.path(), "wide", format!("{line}\nF[x] f[x]\n"));
    let mut args =
        json!({"pattern":"f[x]","literal":true,"case_sensitive":false,"max_line_chars":2000});
    let output = GrepTool.execute(args.clone(), &ctx).await.unwrap();
    let first = output.content.lines().next().unwrap();
    let preview = first
        .strip_prefix("wide:1: [2 matches, 1 outside preview] ")
        .unwrap();
    assert_eq!(preview.strip_suffix('…').unwrap().chars().count(), 2000);
    assert!(preview.contains("🦀F[x] λ"));
    assert_eq!(output.content.lines().nth(1), Some("wide:2: F[x] f[x]"));
    assert_eq!(output.metadata["count"], 2);
    args["max_line_chars"] = json!(1);
    args["pattern"] = json!("🦀");
    let tiny = GrepTool.execute(args, &ctx).await.unwrap();
    assert_eq!(
        tiny.content,
        "wide:1: [100+ matches, 99+ outside preview] 🦀…"
    );
}

#[tokio::test]
async fn grep_byte_budget_keeps_complete_rows_and_a_resumable_offset() {
    use opencode_tools::truncate::MAX_TOOL_OUTPUT_BYTES;
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    let line = format!("needle{}", "🦀".repeat(1994));
    write_file(temp.path(), "big", format!("{line}\n").repeat(12));
    let mut offset = 1;
    while offset <= 12 {
        let output = GrepTool
            .execute(
                json!({
                    "pattern":"needle","max_line_chars":2000,"offset":offset
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        let count = output.metadata["count"].as_u64().unwrap();
        assert!(count > 0);
        let mut rows = output.content.lines();
        for number in offset..offset + count {
            assert_eq!(rows.next().unwrap(), format!("big:{number}: {line}"));
        }
        offset += count;
        assert_eq!(output.truncated, offset <= 12);
        if output.truncated {
            assert_eq!(output.metadata["next_offset"], offset);
            assert!(rows.next().unwrap().contains(&format!("offset={offset}.")));
        }
        assert_eq!(rows.next(), None);
    }
    assert_eq!(offset, 13);
}

#[tokio::test]
async fn grep_enforces_preview_width_before_asking_for_permission() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());
    let spec = GrepTool.definition().parameters;
    assert_eq!(spec["properties"]["max_line_chars"]["default"], 500);
    assert_eq!(spec["properties"]["max_line_chars"]["maximum"], 2000);
    for width in [0, 2001] {
        let result = GrepTool
            .execute(json!({"pattern":"x","max_line_chars":width}), &ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidInput(_))));
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn literal_search_preserves_pipes_while_regex_allows_alternation() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(temp.path(), "hay.txt", "foo\nbar\nfoo|bar\nneither\n");
    let grep = GrepTool::new();
    let regex = grep
        .execute(json!({"pattern": "foo|bar"}), &ctx)
        .await
        .unwrap();
    let literal = grep
        .execute(json!({"pattern": "foo|bar","literal": true}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        regex.content,
        "hay.txt:1: foo\nhay.txt:2: bar\nhay.txt:3: foo|bar"
    );
    assert_eq!(literal.content, "hay.txt:3: foo|bar");
}

#[tokio::test]
async fn grep_reports_unbuildable_single_line_patterns_before_permission_or_traversal() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());
    for (pattern, literal) in [
        ("foo\nbar", false),
        (r"foo\nbar", false),
        ("foo\nbar", true),
        (r"\x0a", false),
        (r"\p{L}{1000000}", false),
    ] {
        let error = GrepTool::new()
            .execute(json!({"pattern":pattern,"literal":literal}), &ctx)
            .await
            .expect_err(pattern);
        assert!(
            matches!(error,ToolError::InvalidInput(ref message) if message.contains("invalid regex")),
            "{pattern:?}: {error}"
        );
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn grep_line_anchors_whitespace_and_literal_backslashes_keep_their_meaning() {
    let temp = TempDir::new().unwrap();
    write_file(
        temp.path(),
        "text.txt",
        "start\nfoo bar\nfoo\\nbar\nfoo\nbar\nend\n",
    );
    let ctx = context(temp.path(), Permissions::allowing());
    for (pattern, literal, expected) in [
        (r"^foo bar$", false, "text.txt:2: foo bar"),
        (r"foo\sbar", false, "text.txt:2: foo bar"),
        (r"foo\nbar", true, r"text.txt:3: foo\nbar"),
    ] {
        let output = GrepTool::new()
            .execute(json!({"pattern":pattern,"literal":literal}), &ctx)
            .await
            .unwrap();
        assert_eq!(output.content.trim(), expected, "{pattern:?}");
    }
}

#[tokio::test]
async fn grep_drops_early_hits_and_restores_paging_when_a_later_buffer_is_binary() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let ctx = context(root, Permissions::allowing());
    let mut binary = b"needle secret\n".repeat(24000);
    binary.extend_from_slice(b"\0tail");
    write_file(root, "a.bin", binary);
    write_file(root, "b.txt", "needle one\nneedle two\nneedle three\n");
    write_file(root, "c.txt", "needle four\n");
    let grep = GrepTool::new();
    for (mode, row) in [
        ("content", "b.txt:2: needle two"),
        ("count", "c.txt: 1"),
        ("files", "c.txt"),
    ] {
        let output = grep
            .execute(
                json!({"pattern":"needle","output_mode":mode,"offset":2,"limit":1}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(output.content.lines().next(), Some(row));
        assert!(!output.content.contains("secret"));
        assert_eq!(output.truncated, mode == "content");
    }
}

#[tokio::test]
async fn grep_rejects_a_single_oversized_line_instead_of_returning_unverified_prefixes() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let ctx = context(root, Permissions::allowing());
    let mut long = b"needle secret\nneedle two\n".to_vec();
    long.resize(17 * 1024 * 1024, b'x');
    write_file(root, "large.txt", long);
    let error = GrepTool::new()
        .execute(json!({"pattern":"needle","limit":1}), &ctx)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("16 MiB search buffer"),
        "{error:?}"
    );
    assert!(!error.to_string().contains("secret"));
}

#[tokio::test]
async fn agent_directory_pages_reconstruct_every_path_with_long_names_and_no_spill() {
    use opencode_tools::truncate::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
    for long in [false, true] {
        let temp = TempDir::new().unwrap();
        let ctx = context(temp.path(), Permissions::allowing());
        let suffix = if long { "x".repeat(164) } else { String::new() };
        let expected: Vec<_> = (0..212).map(|i| format!("p-{i:03}-{suffix}.txt")).collect();
        for name in expected.iter().rev() {
            let path = write_file(temp.path(), name, "text");
            set_mtime(&path, 1_700_000_000);
        }
        let list = ListTool::for_agent();
        let glob = GlobTool::for_agent();
        for tool in [&list as &dyn Tool, &glob as &dyn Tool] {
            let mut params = if tool.name() == "glob" {
                json!({"pattern":"*.txt","limit":999})
            } else {
                json!({})
            };
            assert_eq!(tool.definition().name, tool.name());
            assert!(tool.is_read_only());
            assert!(
                tool.definition().parameters["properties"]["limit"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("199")
            );
            let mut collected = Vec::new();
            loop {
                let page = tool.execute(params.clone(), &ctx).await.unwrap();
                let count = page.metadata["count"].as_u64().unwrap() as usize;
                assert!((1..MAX_TOOL_OUTPUT_LINES).contains(&count));
                assert!(page.content.len() <= MAX_TOOL_OUTPUT_BYTES);
                assert_eq!(
                    page.content.lines().count(),
                    count + usize::from(page.truncated)
                );
                if collected.is_empty() {
                    assert!(page.truncated);
                    if long {
                        assert!(count < 199);
                    } else {
                        assert_eq!(count, 199);
                    }
                }
                collected.extend(page.content.lines().take(count).map(str::to_owned));
                assert!(collected.len() <= expected.len());
                if !page.truncated {
                    break;
                }
                let next = collected.len() + 1;
                assert_eq!(page.metadata["next_offset"], next);
                assert!(page
                    .content
                    .lines()
                    .last()
                    .unwrap()
                    .contains(&format!("offset={next}.")));
                params["offset"] = json!(next);
            }
            assert_eq!(collected, expected);
            for invalid in [json!(0), json!(-1), json!("bad")] {
                params["limit"] = invalid;
                assert!(tool.execute(params.clone(), &ctx).await.is_err());
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn search_results_escape_line_breaks_in_names_and_open_the_original_path() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(temp.path(), "prefix\nsuffix.txt", "needle\n");
    let list = ListTool::new();
    let glob = GlobTool::new();
    let grep = GrepTool::new();
    for (tool, args) in [
        (&list as &dyn Tool, json!({})),
        (&glob as &dyn Tool, json!({"pattern":"*.txt"})),
        (
            &grep as &dyn Tool,
            json!({"pattern":"needle","include":"*.txt"}),
        ),
    ] {
        let output = tool.execute(args, &ctx).await.unwrap();
        assert_eq!(output.metadata["count"], 1);
        assert_eq!(output.content.lines().count(), 1);
        assert!(output.content.starts_with(r"prefix\nsuffix.txt"));
    }
}

#[tokio::test]
async fn grep_context_coalesces_neighbors_and_counts_only_visible_matches() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(
        temp.path(),
        "a.rs",
        "old\r\none\r\nhit A\r\nshared\r\nhit B\r\nhit C\r\nlast\r\nend",
    );
    let full = GrepTool
        .execute(json!({"pattern":"hit","context":1}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        full.content,
        "a.rs-2- one\na.rs:3: hit A\na.rs-4- shared\na.rs:5: hit B\na.rs:6: hit C\na.rs-7- last"
    );
    assert_eq!(full.metadata["count"], 3);
    assert!(!full.truncated);
    let first = GrepTool
        .execute(json!({"pattern":"hit","context":2,"limit":1}), &ctx)
        .await
        .unwrap();
    assert!(first
        .content
        .starts_with("a.rs-1- old\na.rs-2- one\na.rs:3: hit A\na.rs-4- shared\n("));
    assert!(!first.content.contains("hit B"));
    assert_eq!(first.metadata["next_offset"], 2);
    let second = GrepTool
        .execute(
            json!({"pattern":"hit","context":2,"limit":1,"offset":2}),
            &ctx,
        )
        .await
        .unwrap();
    assert!(
        second
            .content
            .starts_with("a.rs-4- shared\na.rs:5: hit B\n("),
        "{second:?}"
    );
    assert!(!second.content.contains("hit A"));
    assert!(!second.content.contains("hit C"));
    assert_eq!(second.metadata["next_offset"], 3);
    let third = GrepTool
        .execute(
            json!({"pattern":"hit","context":2,"before_context":0,"offset":3}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(third.content, "a.rs:6: hit C\na.rs-7- last\na.rs-8- end");
    assert!(!third.truncated);
}

#[tokio::test]
async fn grep_context_respects_asymmetric_limits_width_and_gaps() {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), Permissions::allowing());
    write_file(
        temp.path(),
        "a.txt",
        "🪐語😀ABC\nmatch\n\nfar\nignored\nunused\nmore\nin\nmatch\nlast\n",
    );
    let page = GrepTool
        .execute(
            json!({"pattern":"match","beforeContext":1,"afterContext":0,"maxLineChars":5}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(
        page.content,
        "a.txt-1- 🪐語😀AB…\na.txt:2: match\na.txt-8- in\na.txt:9: match"
    );
    let after = GrepTool
        .execute(
            json!({"pattern":"match","context":2,"before_context":0,"after_context":1}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(
        after.content,
        "a.txt:2: match\na.txt-3- \na.txt:9: match\na.txt-10- last"
    );
    let ordinary = GrepTool
        .execute(json!({"pattern":"match","context":0}), &ctx)
        .await
        .unwrap();
    assert_eq!(ordinary.content, "a.txt:2: match\na.txt:9: match");
    assert_eq!(ordinary.metadata["count"], 2);
}

#[tokio::test]
async fn grep_context_limits_apply_before_permissions_and_non_content_never_leaks_text() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::allowing();
    let ctx = context(temp.path(), permissions.clone());
    let schema = GrepTool.definition().parameters;
    for key in ["context", "before_context", "after_context"] {
        assert_eq!(schema["properties"][key]["maximum"], 10);
        for val in [json!(-1), json!(11), json!("oops"), json!(0.5)] {
            let mut args = json!({"pattern":"hit"});
            args[key] = val;
            assert!(GrepTool.execute(args, &ctx).await.is_err());
        }
    }
    for mode in ["count", "files"] {
        let error = GrepTool
            .execute(
                json!({"pattern":"hit","context":1,"output_mode":mode}),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::InvalidInput(_)));
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn grep_context_rolls_back_late_binary_data_and_respects_read_denials() {
    use PermissionAction::{Grep, Read};
    use PermissionEffect::{Allow, Deny};
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let mut binary = b"secret before\nhit secret\nsecret after\n".repeat(8000);
    binary.extend_from_slice(b"\0end");
    write_file(root, "a.bin", binary);
    let denied = write_file(root, "b.txt", "secret denied\nhit private\n");
    write_file(
        root,
        "c.txt",
        "first\nhit public one\nsecond\nhit public two\nlast",
    );
    let mut ctx = context(root, Permissions::allowing());
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            vec![
                path_rule(Read, root, Allow),
                path_rule(Grep, root, Allow),
                path_rule(Read, &denied, Deny),
            ],
            PermissionMode::Interactive,
        )
        .unwrap(),
    );
    let output = GrepTool
        .execute(
            json!({"pattern":"hit","context":1,"offset":2,"limit":1}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(
        output.content,
        "c.txt-3- second\nc.txt:4: hit public two\nc.txt-5- last"
    );
    assert_eq!(output.metadata["count"], 1);
    assert!(!output.truncated);
}

#[tokio::test]
async fn grep_context_resumes_complete_groups_at_line_and_byte_limits() {
    use opencode_tools::truncate::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
    for wide in [false, true] {
        let temp = TempDir::new().unwrap();
        let ctx = context(temp.path(), Permissions::allowing());
        let count = if wide { 4 } else { 29 };
        let line = if wide {
            "🪐".repeat(2100)
        } else {
            "plain".to_owned()
        };
        let mut source = String::new();
        for n in 1..=count {
            source.push_str(&format!(
                "{}hit {n}\n{}",
                format!("{line}\n").repeat(10),
                format!("{line}\n").repeat(10)
            ));
        }
        write_file(temp.path(), "a.txt", source);
        let mut offset = 1;
        let mut pages = 0;
        loop {
            let page = GrepTool
                .execute(
                    json!({"pattern":"hit","offset":offset,"context":10,"max_line_chars":2000}),
                    &ctx,
                )
                .await
                .unwrap();
            assert!(page.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
            assert!(page.content.len() <= MAX_TOOL_OUTPUT_BYTES);
            assert_eq!(page.content.contains("Some context omitted"), wide);
            let found: Vec<_> = page
                .content
                .lines()
                .filter(|line| line.starts_with("a.txt:"))
                .collect();
            assert!(!found.is_empty());
            assert_eq!(page.metadata["count"], found.len());
            for hit in found {
                assert_eq!(
                    hit,
                    format!("a.txt:{}: hit {offset}", (offset - 1) * 21 + 11)
                );
                offset += 1;
            }
            pages += 1;
            assert!(pages <= count);
            if !page.truncated {
                break;
            }
            assert_eq!(page.metadata["next_offset"], offset);
        }
        assert!(pages >= 2);
        assert_eq!(offset, count + 1);
    }
}

fn relative_denials(root: &Path) -> ToolContext {
    use PermissionAction::{Edit, Glob, Grep, Read};
    use PermissionEffect::{Allow, Deny};
    let mut ctx = context(root, Permissions::allowing());
    ctx.working_dir = root.join("module");
    let mut rules = vec![];
    for action in [Read, Glob, Grep, Edit] {
        rules.push(PermissionRule {
            action,
            pattern: "*".into(),
            effect: Allow,
            scope: PermissionScope::Global,
        });
    }
    for (action, pattern) in [
        (Read, "module/private"),
        (Read, "./module/key.*"),
        (Read, "cwd-only.txt"),
        (Edit, "module/new.*"),
        (Glob, "module/glob-only.*"),
        (Grep, "./grep-only.*"),
        (Read, ".*"),
    ] {
        rules.push(PermissionRule {
            action,
            pattern: pattern.into(),
            effect: Deny,
            scope: PermissionScope::Global,
        });
    }
    ctx.permission_requester = Arc::new(
        PermissionEngine::new(ctx.events.clone(), rules, PermissionMode::Interactive).unwrap(),
    );
    ctx
}

#[tokio::test]
async fn relative_file_rules_prune_before_paging_and_cover_resolution_and_edits() {
    use opencode_tools::path_guard::{guard_workspace_path, DenyFilter};
    use PermissionAction::{Edit, Glob, Grep, Read};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in [
        "private/hidden.txt",
        "key.txt",
        "cwd-only.txt",
        "visible.txt",
    ] {
        write_file(root, &format!("module/{name}"), "needle");
    }
    let ctx = relative_denials(root);
    let mut events = ctx.events.subscribe();
    for name in ["private/hidden.txt", "key.txt", "cwd-only.txt"] {
        for spelling in [name.to_owned(), normalize_path(&ctx.working_dir.join(name))] {
            let guard = guard_workspace_path(&ctx, &spelling).unwrap();
            assert!(
                DenyFilter::new(&ctx, Read).unwrap().blocked(&guard),
                "{spelling}"
            );
            let result = ReadTool::for_agent()
                .execute(json!({"path":spelling}), &ctx)
                .await;
            assert!(
                matches!(
                    result,
                    Err(ToolError::PermissionDenied { action: Read, .. })
                ),
                "{name}: {result:?}"
            );
        }
    }
    for (tool, args) in [
        (
            &ReadTool::for_agent() as &dyn Tool,
            json!({"path":".","limit":1}),
        ),
        (&ListTool::new(), json!({"limit":1})),
        (&GlobTool::new(), json!({"pattern":"**/*","limit":1})),
        (&GrepTool::new(), json!({"pattern":"needle","limit":1})),
    ] {
        let out = tokio::time::timeout(Duration::from_secs(3), tool.execute(args, &ctx))
            .await
            .unwrap()
            .unwrap();
        assert!(out.content.contains("visible.txt"), "{out:?}");
        assert!(!out.truncated, "{out:?}");
        assert!(out.metadata.get("next_offset").is_none());
        for name in ["private", "hidden", "key.txt", "cwd-only"] {
            assert!(!out.content.contains(name), "{out:?}");
        }
    }
    for (name, denied) in [
        ("new.rs", Edit),
        ("glob-only.rs", Glob),
        ("grep-only.rs", Grep),
    ] {
        let item = guard_workspace_path(&ctx, name).unwrap();
        for action in [Read, Glob, Grep, Edit] {
            assert_eq!(
                DenyFilter::new(&ctx, action).unwrap().blocked(&item),
                action == denied,
                "{name} {action:?}"
            );
        }
        assert!(
            matches!(item.check_permission(&ctx,denied).await,Err(ToolError::PermissionDenied{action,..})if action==denied)
        );
    }
    assert!(events.try_recv().is_err());
}

#[test]
fn relative_file_rules_cover_selections_and_do_not_grant_or_cross_workspaces() {
    use opencode_tools::path_guard::{guard_workspace_path, DenyFilter};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("a");
    let inside = write_file(&root, "module/private/a", "ok");
    let outside = write_file(tmp.path(), "ab/module/private/a", "ok");
    let ctx = relative_denials(&root);
    let policy = DenyFilter::for_workspace(
        ctx.permission_requester.clone(),
        PermissionAction::Read,
        &root,
    )
    .unwrap();
    assert!(policy.selection_blocked(&inside, &inside.canonicalize().unwrap()));
    assert!(!policy.selection_blocked(&outside, &outside.canonicalize().unwrap()));
    let ordinary = guard_workspace_path(&ctx, "visible.txt").unwrap();
    assert!(!policy.blocked(&ordinary));
    let parent = write_file(&root, "other/cwd-only.txt", "ok");
    assert!(!DenyFilter::new(&ctx, PermissionAction::Read)
        .unwrap()
        .selection_blocked(&parent, &parent.canonicalize().unwrap()));
}

#[cfg(unix)]
#[test]
fn relative_file_rules_match_physical_and_logical_aliases_from_nested_cwd() {
    use opencode_tools::path_guard::{guard_workspace_path, DenyFilter};
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_file(root, "module/private/blocked", "test");
    write_file(root, "module/public/visible", "test");
    symlink("private", root.join("module/open")).unwrap();
    symlink("public", root.join("module/key.folder")).unwrap();
    let ctx = relative_denials(root);
    let policy = DenyFilter::new(&ctx, PermissionAction::Read).unwrap();
    for name in ["open/blocked", "key.folder/visible"] {
        assert!(
            policy.blocked(&guard_workspace_path(&ctx, name).unwrap()),
            "{name}"
        );
    }
    assert!(!policy.blocked(&guard_workspace_path(&ctx, "public/visible").unwrap()));
}

#[tokio::test]
async fn relative_file_allows_never_authorize_the_resolved_spelling_or_write_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = write_file(root, "child.txt", "content");
    let mut ctx = context(root, Permissions::allowing());
    let policy = Arc::new(
        PermissionEngine::new(
            ctx.events.clone(),
            [
                path_rule(
                    PermissionAction::Read,
                    Path::new("child.txt"),
                    PermissionEffect::Allow,
                ),
                path_rule(
                    PermissionAction::Read,
                    Path::new("./child.txt"),
                    PermissionEffect::Allow,
                ),
            ],
            PermissionMode::NonInteractive,
        )
        .unwrap(),
    );
    ctx.permission_requester = policy.clone();
    assert!(
        matches!(ReadTool::for_agent().execute(json!({"path":"child.txt"}),&ctx).await,
        Err(ToolError::PermissionDenied{target,..}) if target==normalize_path(&path))
    );
    assert_eq!(policy.rules().len(), 2);
}

#[tokio::test]
async fn grep_and_glob_share_rooted_patterns_without_losing_search_boundaries() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "pkg/src/ignored.rs\n");
    for file in [
        "outside.rs",
        "pkg/direct.rs",
        "pkg/src/nested.rs",
        "pkg/src/sub/more.rs",
        "pkg/src/ignored.rs",
        "pkg/extra/src/deeper.rs",
        "pkg/!file.txt",
        "pkg/#file.txt",
        "pkg/src/!file.txt",
    ] {
        set_mtime(&write_file(root, file, "needle\n"), 1_700_000_000);
    }
    let ctx = context(root, Permissions::allowing());
    let all = "pkg/direct.rs\npkg/extra/src/deeper.rs\npkg/src/nested.rs\npkg/src/sub/more.rs";
    let src = "pkg/src/nested.rs\npkg/src/sub/more.rs";
    for (pattern, expected) in [
        ("*.rs", all),
        ("./*.rs", "pkg/direct.rs"),
        (".//.///./*.rs", "pkg/direct.rs"),
        ("./src/**/*.rs", src),
        ("././/src/**/*.rs", src),
        ("./!file.txt", "pkg/!file.txt"),
        ("./#file.txt", "pkg/#file.txt"),
        ("././", ""),
        ("./../*.rs", ""),
        #[cfg(windows)]
        (r".\.\src\**\*.rs", src),
    ] {
        let grep = GrepTool::new()
            .execute(
                json!({"path":"pkg","pattern":"needle","include":pattern,"output_mode":"files"}),
                &ctx,
            )
            .await
            .unwrap();
        let glob = GlobTool::new()
            .execute(json!({"path":"pkg","pattern":pattern}), &ctx)
            .await
            .unwrap();
        assert_eq!(
            grep.content,
            if expected.is_empty() {
                "No matches found"
            } else {
                expected
            },
            "grep {pattern}"
        );
        assert_eq!(
            glob.content,
            if expected.is_empty() {
                "No files found"
            } else {
                expected
            },
            "glob {pattern}"
        );
        assert!(!glob.truncated && !grep.truncated);
    }
}

#[tokio::test]
async fn explicit_grep_file_matches_its_own_name_and_bad_includes_request_nothing() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let permissions = Permissions::allowing();
    let ctx = context(root, permissions.clone());
    write_file(root, "src/name.rs", "needle\n");
    let search = |include: &str| json!({"path":"src/name.rs","include":include,"pattern":"needle"});
    let tool = GrepTool::new();
    assert!(matches!(
        tool.execute(search("./["), &ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
    assert!(permissions.requests().is_empty());
    for include in ["./*.rs", "././name.rs", "*.rs"] {
        let out = tool.execute(search(include), &ctx).await.unwrap();
        assert_eq!(out.content, "src/name.rs:1: needle", "{include}");
    }
    let out = tool.execute(search("./src/*.rs"), &ctx).await.unwrap();
    assert_eq!(out.content, "No matches found");
}

#[tokio::test]
async fn exclude_globs_narrow_all_discovery_tools_before_sorting_and_pagination() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, ".gitignore", "pkg/ignored.txt\n");
    for name in [
        "!note.txt",
        "one.txt",
        "two.txt",
        "skip.log",
        "ignored.txt",
        "cache/root.txt",
        "src/cache/nested.txt",
        "src/cache/discard.log",
        "src/temp.gen.txt",
        "src/one.txt",
        "src/two.txt",
        "src/other",
        "held/other/never.txt",
        ".git/private.txt",
        ".private.txt",
    ] {
        set_mtime(
            &write_file(root, &format!("pkg/{name}"), "needle\nneedle\n"),
            1_700_000_000,
        );
    }
    let ctx = context(root, Permissions::allowing());
    let exclude = json!(["./cache/", "*.log", "./*.txt", "src/**/*.gen.txt", "other/"]);
    let expected = "pkg/src/cache/nested.txt\npkg/src/one.txt\npkg/src/two.txt";
    let glob = json!({"path":"pkg","pattern":"*.txt","exclude":exclude});
    let grep = json!({"path":"pkg","pattern":"needle","include":"*.txt","exclude":exclude,"output_mode":"files"});
    for (tool, mut args) in [(&GlobTool as &dyn Tool, glob), (&GrepTool, grep)] {
        let all = tool.execute(args.clone(), &ctx).await.unwrap();
        assert_eq!(all.content, expected);
        assert!(!all.truncated);
        args["limit"] = json!(2);
        let first = tool.execute(args.clone(), &ctx).await.unwrap();
        assert_eq!(first.metadata["next_offset"], 3);
        assert_eq!(
            first.content.lines().take(2).collect::<Vec<_>>(),
            ["pkg/src/cache/nested.txt", "pkg/src/one.txt"]
        );
        args["offset"] = json!(3);
        let last = tool.execute(args, &ctx).await.unwrap();
        assert_eq!(last.content, "pkg/src/two.txt");
        assert!(!last.truncated);
    }
    let listed = ListTool
        .execute(json!({"path":"pkg","depth":6,"exclude":exclude}), &ctx)
        .await
        .unwrap();
    assert_eq!(listed.content,"pkg/held/\npkg/src/\npkg/src/cache/\npkg/src/cache/nested.txt\npkg/src/one.txt\npkg/src/other\npkg/src/two.txt");
    let hidden=GrepTool.execute(json!({"path":"pkg","pattern":"needle","include":"*.txt","hidden":true,"exclude":["cache","src/","held","!note.txt"],"output_mode":"count"}),&ctx).await.unwrap();
    assert_eq!(
        hidden.content,
        "pkg/.private.txt: 2\npkg/one.txt: 2\npkg/two.txt: 2"
    );
}

#[tokio::test]
async fn exclude_filters_validate_before_permissions_and_cannot_authorize_or_expand_a_root() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "sub/deny.txt", "needle\n");
    let denied = Permissions::denying();
    let ctx = context(root, denied.clone());
    for tool in [&ListTool as &dyn Tool, &GlobTool, &GrepTool] {
        let schema = tool.definition().parameters;
        let field = &schema["properties"]["exclude"];
        assert_eq!(field["type"], "array");
        assert_eq!(field["maxItems"], 16);
        assert_eq!(field["items"]["type"], "string");
        for exclude in [
            json!(null),
            json!("*.txt"),
            json!([1]),
            json!([" "]),
            json!(["./"]),
            json!(["["]),
            json!(["../foo"]),
            json!(["/root"]),
            json!(["bad\npath"]),
            json!(["x".repeat(513)]),
            json!(vec!["*"; 17]),
        ] {
            let result = tool
                .execute(json!({"pattern":"needle","exclude":exclude}), &ctx)
                .await;
            assert!(
                matches!(result, Err(ToolError::InvalidArguments(_))),
                "{} {exclude}: {result:?}",
                tool.name()
            );
        }
    }
    assert!(denied.requests().is_empty());
    for tool in [&ListTool as &dyn Tool, &GlobTool, &GrepTool] {
        let result = tool
            .execute(json!({"pattern":"needle","exclude":["**"]}), &ctx)
            .await;
        assert!(matches!(result, Err(ToolError::PermissionDenied { .. })));
    }
    assert_eq!(denied.requests().len(), 3);
    let allowed = Permissions::allowing();
    let ctx = context(root, allowed.clone());
    for (pattern, found) in [
        ("deny.txt", false),
        ("./*.txt", false),
        ("*.txt/", true),
        ("!deny.txt", true),
        ("elsewhere/*", true),
    ] {
        let result = GrepTool
            .execute(
                json!({"pattern":"needle","path":"sub/deny.txt","exclude":[pattern]}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(
            result.content,
            if found {
                "sub/deny.txt:1: needle"
            } else {
                "No matches found"
            }
        );
    }
    assert_eq!(allowed.requests().len(), 5);
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_root_is_an_error_while_private_children_do_not_hide_other_results() {
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    write_file(root, "closed/private.txt", "needle");
    write_file(root, "public.txt", "needle");
    let closed = root.join("closed");
    let ctx = context(root, Permissions::allowing());
    let old = fs::metadata(&closed).unwrap().permissions();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o100)).unwrap();
    // A privileged test process may still have read access.
    let unreadable = fs::read_dir(&closed).is_err();
    let mut observed = vec![];
    for (tool, mut args) in [
        (&GlobTool::new() as &dyn Tool, json!({"pattern":"**/*.txt"})),
        (&GrepTool::new(), json!({"pattern":"needle"})),
        (&ListTool::new(), json!({})),
    ] {
        let tree = tool.execute(args.clone(), &ctx).await;
        args["path"] = json!("closed");
        let direct = tool.execute(args, &ctx).await;
        observed.push((tool.name().to_owned(), tree, direct));
    }
    fs::set_permissions(&closed, old).unwrap();
    for (name, tree, direct) in observed {
        let output = tree.unwrap();
        assert!(output.content.contains("public.txt"), "{name}");
        if unreadable {
            assert!(!output.content.contains("private.txt"), "{name}");
            assert!(
                matches!(&direct,Err(ToolError::Io(msg)) if msg.contains("closed") && !msg.contains("private") && !msg.contains(&normalize_path(root))),
                "{name} reported {direct:?}"
            );
        } else {
            assert!(direct.unwrap().content.contains("private.txt"), "{name}");
        }
    }
}
