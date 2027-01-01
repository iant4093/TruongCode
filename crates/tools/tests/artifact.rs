//! The artifact tool has no network, renderer or workspace-write path.

use async_trait::async_trait;
use opencode_core::{
    AgentMode, EventBus, PermissionAction, PermissionDecision, PermissionError, PermissionRequest,
    PermissionRequester, SnapshotError, SnapshotManager, SnapshotRecord, Tool, ToolContext,
    ToolError,
};
use opencode_tools::{
    artifact::{ArtifactContent, ArtifactInfo, ArtifactStore, ArtifactTool},
    env_secrets::{FailingEnvSecrets, StaticEnvSecrets},
    file_tracker::InMemoryFileTracker,
    truncate::MAX_TOOL_OUTPUT_BYTES,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct NoSnapshots;

#[async_trait]
impl SnapshotManager for NoSnapshots {
    async fn snapshot(
        &self,
        _: Uuid,
        _: Uuid,
        _: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        panic!("no workspace mutation")
    }
    async fn restore(&self, _: Uuid) -> Result<(), SnapshotError> {
        panic!("no workspace restore")
    }
    async fn latest(&self, _: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

#[derive(Default)]
struct Permissions {
    requests: Mutex<Vec<(PermissionAction, String)>>,
    deny: Mutex<Option<PermissionAction>>,
}

#[async_trait]
impl PermissionRequester for Permissions {
    fn is_explicitly_denied(&self, _: PermissionAction, target: &str) -> bool {
        target.ends_with("/denied")
    }
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests
            .lock()
            .unwrap()
            .push((request.action, request.target));
        Ok(if *self.deny.lock().unwrap() == Some(request.action) {
            PermissionDecision::Deny
        } else {
            PermissionDecision::Allow
        })
    }
}

struct Fixture {
    root: TempDir,
    data: PathBuf,
    permissions: Arc<Permissions>,
    ctx: ToolContext,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("state").join("app");
        let workspace = root.path().join("work");
        fs::create_dir(&workspace).unwrap();
        let permissions = Arc::new(Permissions::default());
        let ctx = ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "call_1".into(),
            workspace_root: workspace.clone(),
            working_dir: workspace,
            agent_mode: AgentMode::Build,
            cancel: CancellationToken::new(),
            file_tracker: Arc::new(InMemoryFileTracker::new()),
            snapshots: Arc::new(NoSnapshots),
            lsp_client: None,
            permission_requester: permissions.clone(),
            events: EventBus::default(),
        };
        Self {
            root,
            data,
            permissions,
            ctx,
        }
    }

    fn store(&self) -> ArtifactStore {
        ArtifactStore::new(&self.data, &self.ctx.workspace_root)
    }

    fn tool(&self) -> ArtifactTool {
        ArtifactTool::new(self.store())
    }

    fn archive(&self) -> PathBuf {
        let scope = self
            .data
            .join("artifacts")
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        scope.join(format!("{}.json", self.ctx.session_id))
    }

    async fn call(&self, args: Value) -> Result<Value, ToolError> {
        let output = self.tool().execute(args, &self.ctx).await?;
        assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert_eq!(output.content.lines().count(), 1);
        assert!(!output.content.contains(&*self.data.to_string_lossy()));
        Ok(serde_json::from_str(&output.content).unwrap())
    }

    async fn create(&self) -> ArtifactInfo {
        let output = self.tool().execute(create(), &self.ctx).await.unwrap();
        let info: ArtifactInfo = serde_json::from_str(&output.content).unwrap();
        assert_eq!(output.metadata["artifact"], json!(info));
        info
    }
}

fn create() -> Value {
    json!({"action":"create","title":"Example","files":{
        "index.html":"<script>throw new Error('inert')</script>",
        "index.md":"# Example",
        "assets/note.txt":"Read me"
    }})
}

fn update(id: &str, text: &str) -> Value {
    json!({"action":"update","id":id,"version":1,"files":{"notes.md":text}})
}

#[tokio::test]
async fn versioned_artifacts_survive_reopen_and_restore_without_touching_the_workspace() {
    let fixture = Fixture::new();
    let session = fixture.ctx.session_id;
    let tool = fixture.tool();
    assert_eq!(tool.definition().name, tool.name());
    assert_eq!(tool.name(), "artifact");
    assert_eq!(tool.permission_action(), Some(PermissionAction::Edit));
    assert!(!tool.is_read_only());
    assert_eq!(
        fixture.call(json!({"action":"list"})).await.unwrap(),
        json!({"artifacts":[]})
    );
    assert!(!fixture.data.exists(), "list must not initialize storage");
    let first = fixture.create().await;
    assert!(first.id.starts_with("art_"));
    assert_eq!(first.entry, "index.html");
    assert_eq!(first.version, 1);
    assert_eq!(first.file_count, 3);
    assert_eq!(first.created_at, first.updated_at);
    let original = fixture.store().read(session, &first.id, Some(1)).unwrap();
    assert_eq!(original.files["assets/note.txt"], "Read me");
    assert!(!format!("{original:?}").contains("inert"));
    let second: ArtifactInfo = serde_json::from_value(
        fixture
            .call(update(&first.id, "Replacement"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(second.version, 2);
    assert_eq!(second.entry, "notes.md");
    assert_eq!(second.title, first.title);
    assert_eq!(second.created_at, first.created_at);
    assert!(second.updated_at >= first.updated_at);
    assert_eq!(
        fixture.store().list(session).unwrap(),
        std::slice::from_ref(&second)
    );
    assert_eq!(
        fixture
            .store()
            .read(session, &first.id, None)
            .unwrap()
            .files
            .len(),
        1
    );
    let saved: ArtifactContent = serde_json::from_value(
        fixture
            .call(json!({"action":"read","id":first.id,"version":1}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved, original);
    let restored = fixture
        .call(json!({"action":"update","id":first.id,"version":2,
        "title":"Restored","files":saved.files,"entry":saved.info.entry}))
        .await
        .unwrap();
    assert_eq!(restored["version"], 3);
    assert_eq!(
        fixture
            .store()
            .read(session, &first.id, None)
            .unwrap()
            .files,
        original.files
    );
    assert_eq!(
        fixture
            .store()
            .read(session, &first.id, Some(2))
            .unwrap()
            .info,
        second
    );
    assert!(fixture
        .ctx
        .workspace_root
        .read_dir()
        .unwrap()
        .next()
        .is_none());
    let requests = fixture.permissions.requests.lock().unwrap();
    let actions: Vec<_> = requests.iter().map(|(action, _)| *action).collect();
    use PermissionAction::{Edit, Read};
    assert_eq!(actions, [Read, Edit, Read, Edit, Read, Read, Edit]);
    assert!(requests
        .iter()
        .all(|(_, target)| target.starts_with(&format!("artifacts/{session}"))));
}

#[tokio::test]
async fn permissions_cancellation_and_read_only_modes_prevent_local_mutation() {
    let fixture = Fixture::new();
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let mut ctx = fixture.ctx.clone();
        ctx.agent_mode = mode;
        assert!(matches!(
            fixture.tool().execute(create(), &ctx).await,
            Err(ToolError::Unsupported(_))
        ));
    }
    let mut cancelled = fixture.ctx.clone();
    cancelled.cancel = CancellationToken::new();
    cancelled.cancel.cancel();
    assert_eq!(
        fixture.tool().execute(create(), &cancelled).await,
        Err(ToolError::Cancelled)
    );
    assert!(fixture.permissions.requests.lock().unwrap().is_empty());
    *fixture.permissions.deny.lock().unwrap() = Some(PermissionAction::Edit);
    assert!(matches!(
        fixture.call(create()).await,
        Err(ToolError::PermissionDenied {
            action: PermissionAction::Edit,
            ..
        })
    ));
    *fixture.permissions.deny.lock().unwrap() = None;
    let denied = json!({"action":"create","title":"Test","files":{"denied/file.md":"secret"}});
    assert!(matches!(
        fixture.call(denied).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(!fixture.data.exists());
    let info = fixture.create().await;
    let old = fs::read(fixture.archive()).unwrap();
    *fixture.permissions.deny.lock().unwrap() = Some(PermissionAction::Read);
    for args in [
        json!({"action":"list"}),
        json!({"action":"read","id":info.id}),
        update(&info.id, "change"),
    ] {
        assert!(matches!(
            fixture.call(args).await,
            Err(ToolError::PermissionDenied {
                action: PermissionAction::Read,
                ..
            })
        ));
    }
    *fixture.permissions.deny.lock().unwrap() = Some(PermissionAction::Edit);
    assert!(matches!(
        fixture.call(update(&info.id, "change")).await,
        Err(ToolError::PermissionDenied {
            action: PermissionAction::Edit,
            ..
        })
    ));
    assert_eq!(old, fs::read(fixture.archive()).unwrap());
}

#[tokio::test]
async fn context_and_archive_binding_reject_workspace_and_session_switches() {
    let fixture = Fixture::new();
    let info = fixture.create().await;
    let read = json!({"action":"read","id":info.id});
    let mut other = fixture.ctx.clone();
    other.session_id = Uuid::new_v4();
    assert!(fixture.store().list(other.session_id).unwrap().is_empty());
    assert!(matches!(
        fixture.tool().execute(read.clone(), &other).await,
        Err(ToolError::NotFound(_))
    ));
    assert!(matches!(
        fixture
            .tool()
            .execute(update(&info.id, "oops"), &other)
            .await,
        Err(ToolError::NotFound(_))
    ));
    let misplaced = fixture
        .archive()
        .with_file_name(format!("{}.json", other.session_id));
    fs::copy(fixture.archive(), misplaced).unwrap();
    assert!(fixture.store().list(other.session_id).is_err());
    let workspace = fixture.root.path().join("other");
    fs::create_dir(&workspace).unwrap();
    other.workspace_root = workspace.clone();
    other.session_id = fixture.ctx.session_id;
    for args in [read, create(), json!({"action":"list"})] {
        assert!(fixture.tool().execute(args, &other).await.is_err());
    }
    let other_store = ArtifactStore::new(&fixture.data, &workspace);
    assert!(other_store.list(other.session_id).unwrap().is_empty());
    assert!(other_store.read(other.session_id, &info.id, None).is_err());
    for root in [
        fixture.ctx.workspace_root.join("state"),
        fixture.root.path().to_owned(),
    ] {
        let overlap = ArtifactTool::new(ArtifactStore::new(root, &fixture.ctx.workspace_root));
        assert!(overlap.execute(create(), &fixture.ctx).await.is_err());
    }
    assert!(!fixture.ctx.workspace_root.join("state").exists());
    assert!(!fixture.root.path().join("artifacts").exists());
}

#[tokio::test]
async fn invalid_names_shapes_and_payload_limits_never_escape_the_file_map() {
    let fixture = Fixture::new();
    for path in [
        "",
        "/tmp/out",
        "../file",
        "x/../file",
        "./file",
        "dir//file",
        "dir/.git/config",
        "x\\..\\result",
        "c:/result",
        "file:secret",
        "nul.txt",
        "aux",
        "Con .txt",
        "COM1",
        "tmp/LPT9.exe",
        "nested/trailing.",
        "nested/trailing ",
        "node_modules/pkg",
        "x/.env.dev",
        "token.pem",
        "keys/id_rsa",
        "auth.toml",
        "credentials.json",
        "app.secrets.json",
        "artifact.json",
        "secret.key",
        "file\u{0000}.rs",
        "hidden\u{202e}.txt",
    ] {
        assert!(
            fixture
                .call(json!({"action":"create","title":"Unsafe","files":{(path):"data"}}))
                .await
                .is_err(),
            "{path}"
        );
    }
    let many: BTreeMap<_, _> = (0..65).map(|i| (format!("f{i}"), "data")).collect();
    for files in [
        json!({}),
        json!(many),
        json!({"x":"a","X":"b"}),
        json!({"x":"a","X/y":"b"}),
        json!({"x":"\u{0000}"}),
        json!({"x":"a".repeat(65_537)}),
        json!({"x":"a".repeat(65_536),"z":"b".repeat(65_536),"q":"c".repeat(65_536),"r":"d".repeat(65_536),"t":"1"}),
    ] {
        assert!(fixture
            .call(json!({"action":"create","title":"invalid","entry":"x","files":files}))
            .await
            .is_err());
    }
    for args in [
        json!({"action":"delete","id":"test"}),
        json!({"action":"list","session_id":Uuid::new_v4()}),
        json!({"action":"create","directory":fixture.ctx.workspace_root,"title":"external"}),
        json!({"action":"create","visibility":"public","title":"external","files":{"a":"x"}}),
        json!({"action":"create","title":"external","files":{"a":42}}),
    ] {
        assert!(matches!(
            fixture.call(args).await,
            Err(ToolError::InvalidArguments(message)) if message.starts_with("Invalid arguments: ")
        ));
    }
    assert!(!fixture.data.exists());
    for id in [
        "../escape",
        "art_..",
        "art_foo",
        "art_00000000-0000-0000-0000-000000000000",
    ] {
        assert!(fixture
            .store()
            .read(fixture.ctx.session_id, id, None)
            .is_err());
    }
}

#[tokio::test]
async fn private_archive_detects_corruption_and_never_overwrites_it() {
    let fixture = Fixture::new();
    let info = fixture.create().await;
    let path = fixture.archive();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let original = fs::read_to_string(&path).unwrap();
    for data in [
        original.replace("Read me", "changed"),
        "broken secret".into(),
        "x".repeat(8 * 1024 * 1024 + 1),
    ] {
        fs::write(&path, &data).unwrap();
        assert!(fixture
            .store()
            .read(fixture.ctx.session_id, &info.id, None)
            .is_err());
        let error = fixture.call(update(&info.id, "new")).await.unwrap_err();
        assert!(!error.to_string().contains("broken secret"));
        assert_eq!(data, fs::read_to_string(&path).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn competing_expected_versions_commit_exactly_one_new_snapshot() {
    let fixture = Fixture::new();
    let info = fixture.create().await;
    let (a, b) = tokio::join!(
        fixture.call(update(&info.id, "A")),
        fixture.call(update(&info.id, "B"))
    );
    assert!(
        matches!(
            (&a, &b),
            (Ok(_), Err(ToolError::StaleFile(_))) | (Err(ToolError::StaleFile(_)), Ok(_))
        ),
        "{a:?} {b:?}"
    );
    let newest = fixture
        .store()
        .read(fixture.ctx.session_id, &info.id, None)
        .unwrap();
    assert_eq!(newest.info.version, 2);
    assert_eq!(newest.files["notes.md"], if a.is_ok() { "A" } else { "B" });
    assert_eq!(
        fixture
            .store()
            .read(fixture.ctx.session_id, &info.id, Some(1))
            .unwrap()
            .info,
        info
    );
}

#[tokio::test]
async fn secret_values_are_scrubbed_before_storage_and_after_rotation() {
    let fixture = Fixture::new();
    let store = fixture
        .store()
        .with_env_secrets(Arc::new(StaticEnvSecrets::from_pairs([(
            "TOKEN",
            "local-sensitive-value",
        )])));
    let tool = ArtifactTool::new(store.clone());
    let created = tool
        .execute(
            json!({"action":"create","title":"local-sensitive-value",
        "files":{"note.txt":"local-sensitive-value, another-value"}}),
            &fixture.ctx,
        )
        .await
        .unwrap();
    assert!(!created.content.contains("local-sensitive-value"));
    assert!(!created
        .metadata
        .to_string()
        .contains("local-sensitive-value"));
    let info: ArtifactInfo = serde_json::from_str(&created.content).unwrap();
    assert_eq!(info.title, "***");
    assert!(!fs::read_to_string(fixture.archive())
        .unwrap()
        .contains("local-sensitive-value"));
    assert_eq!(
        store
            .read(fixture.ctx.session_id, &info.id, None)
            .unwrap()
            .files["note.txt"],
        "***, another-value"
    );
    let rotated = fixture
        .store()
        .with_env_secrets(Arc::new(StaticEnvSecrets::from_pairs([(
            "NEXT",
            "another-value",
        )])));
    assert_eq!(
        rotated
            .read(fixture.ctx.session_id, &info.id, None)
            .unwrap()
            .files["note.txt"],
        "***, ***"
    );
    let err = tool
        .execute(
            json!({"action":"create","title":"No","files":{"local-sensitive-value.md":"ok"}}),
            &fixture.ctx,
        )
        .await
        .unwrap_err();
    assert!(!err.to_string().contains("local-sensitive-value"));
    let failing = fixture
        .store()
        .with_env_secrets(Arc::new(FailingEnvSecrets::new("sensitive error")));
    let error = failing
        .read(fixture.ctx.session_id, &info.id, None)
        .unwrap_err();
    assert!(!error.to_string().contains("sensitive error"));
    assert!(ArtifactTool::new(failing)
        .execute(create(), &fixture.ctx)
        .await
        .is_err());
    assert_eq!(
        fixture.store().list(fixture.ctx.session_id).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn large_files_page_on_utf8_boundaries_without_tool_spills() {
    let fixture = Fixture::new();
    let data = "x".repeat(8191) + &"🙂\n\"".repeat(8000);
    let info = fixture
        .call(json!({"action":"create","title":"Unicode","files":{"test.txt":data}}))
        .await
        .unwrap();
    let mut actual = String::new();
    let mut next = Value::Null;
    loop {
        let page = fixture
            .call(json!({"action":"read","id":info["id"],"offset":next}))
            .await
            .unwrap();
        assert_eq!(page["paths"]["test.txt"], data.len());
        assert_eq!(page["offset"], actual.len());
        actual.push_str(page["files"]["test.txt"].as_str().unwrap());
        next = page["next_offset"].clone();
        if next.is_null() {
            break;
        }
        assert_eq!(next, actual.len());
    }
    assert_eq!(actual, data);
    for offset in [8192, usize::MAX] {
        assert!(fixture
            .call(json!({"action":"read","id":info["id"],"offset":offset}))
            .await
            .is_err());
    }
}

#[tokio::test]
async fn hard_links_cannot_rebind_a_session_archive() {
    let fixture = Fixture::new();
    let info = fixture.create().await;
    let old = fixture.archive();
    let alias = fixture.root.path().join("outside");
    fs::hard_link(&old, &alias).unwrap();
    let original = fs::read(&alias).unwrap();
    assert!(fixture.store().list(fixture.ctx.session_id).is_err());
    assert!(fixture.call(update(&info.id, "new")).await.is_err());
    assert_eq!(fs::read(&alias).unwrap(), original);
    assert_eq!(fs::read(&old).unwrap(), original);
}

#[cfg(unix)]
#[tokio::test]
async fn links_at_each_storage_layer_are_rejected_without_touching_targets() {
    use std::os::unix::fs::symlink;
    for layer in ["root", "parent", "artifacts", "scope", "archive", "lock"] {
        let fixture = Fixture::new();
        let info = fixture.create().await;
        let archive = fixture.archive();
        let path = match layer {
            "root" => fixture.data.clone(),
            "parent" => fixture.data.parent().unwrap().to_owned(),
            "artifacts" => fixture.data.join("artifacts"),
            "scope" => archive.parent().unwrap().to_owned(),
            "archive" => archive.clone(),
            _ => archive.with_extension("lock"),
        };
        let moved = fixture.root.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        let original = fs::read(&archive).unwrap();
        if layer != "lock" {
            assert!(
                fixture.store().list(fixture.ctx.session_id).is_err(),
                "{layer}"
            );
        }
        assert!(
            fixture.call(update(&info.id, "new")).await.is_err(),
            "{layer}"
        );
        assert_eq!(fs::read(&archive).unwrap(), original);
    }
}

fn from_folder(directory: &str) -> Value {
    json!({"action":"create","title":"Project output","directory":directory})
}

#[tokio::test]
async fn folder_artifacts_approve_each_source_and_replace_exact_text_as_a_new_revision() {
    let mut f = Fixture::new();
    f.ctx.working_dir = f.ctx.workspace_root.join("project");
    let out = f.ctx.working_dir.join("out");
    for d in ["notes", ".cache", "node_modules/lib"] {
        fs::create_dir_all(out.join(d)).unwrap();
    }
    for path in [".env", ".cache/tmp.txt", "node_modules/lib/code.js"] {
        fs::write(out.join(path), "excluded").unwrap();
    }
    fs::write(out.join("index.md"), "One\r\n😀\n").unwrap();
    fs::write(out.join("notes/a.txt"), "keep here").unwrap();
    let info: ArtifactInfo =
        serde_json::from_value(f.call(from_folder("./out/")).await.unwrap()).unwrap();
    assert_eq!(info.entry, "index.md");
    assert_eq!(info.file_count, 2);
    let before = f.store().read(f.ctx.session_id, &info.id, Some(1)).unwrap();
    assert_eq!(before.files["index.md"], "One\r\n😀\n");
    assert_eq!(before.files["notes/a.txt"], "keep here");
    {
        let records = f.permissions.requests.lock().unwrap();
        assert_eq!(records.len(), 5);
        assert_eq!(records[0].0, PermissionAction::Edit);
        let sources: Vec<_> = records[1..]
            .iter()
            .map(|(action, path)| {
                assert_eq!(*action, PermissionAction::Read);
                path.rsplit_once("/project/").unwrap().1
            })
            .collect();
        assert_eq!(
            sources,
            ["out", "out/notes", "out/index.md", "out/notes/a.txt"]
        );
    }
    fs::write(out.join("index.md"), "Two").unwrap();
    fs::remove_file(out.join("notes/a.txt")).unwrap();
    let update = json!({"action":"update","id":info.id,"version":1,"directory":"out"});
    let next = f.call(update.clone()).await.unwrap();
    assert_eq!(next["version"], 2);
    assert_eq!(next["file_count"], 1);
    assert_eq!(next["title"], info.title);
    assert!(matches!(f.call(update).await, Err(ToolError::StaleFile(_))));
    assert_eq!(
        f.store().read(f.ctx.session_id, &info.id, Some(1)).unwrap(),
        before
    );
    let latest = f.store().read(f.ctx.session_id, &info.id, None).unwrap();
    assert_eq!(latest.info.version, 2);
    assert_eq!(latest.files["index.md"], "Two");
    assert_eq!(fs::read_to_string(out.join(".env")).unwrap(), "excluded");
    assert!(!fs::read_to_string(f.archive())
        .unwrap()
        .contains("excluded"));
}

#[tokio::test]
async fn folder_artifacts_reject_ambiguous_sources_and_project_root_before_review() {
    let f = Fixture::new();
    for mut args in [
        create(),
        json!({"action":"create","title":"test","files":null}),
        json!({"action":"update","id":"test","files":{"a":"x"}}),
    ] {
        args["directory"] = json!("out");
        assert!(matches!(
            f.call(args).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    for bad in [
        ".",
        "../temporary",
        "output/../out",
        "/output",
        "C:/public",
        "out\\..\\a",
        ".private",
        "node_modules/web",
        "",
    ] {
        assert!(
            matches!(
                f.call(from_folder(bad)).await,
                Err(ToolError::InvalidArguments(_))
            ),
            "{bad}"
        );
    }
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let mut ctx = f.ctx.clone();
        ctx.agent_mode = mode;
        assert!(matches!(
            f.tool().execute(from_folder("out"), &ctx).await,
            Err(ToolError::Unsupported(_))
        ));
    }
    assert!(f.permissions.requests.lock().unwrap().is_empty());
    assert!(!f.data.exists());
}

#[tokio::test]
async fn folder_artifacts_fail_closed_on_any_read_denial_protected_name_or_bad_text() {
    let f = Fixture::new();
    let out = f.ctx.workspace_root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("index.md"), "ok").unwrap();
    *f.permissions.deny.lock().unwrap() = Some(PermissionAction::Read);
    assert!(matches!(
        f.call(from_folder("out")).await,
        Err(ToolError::PermissionDenied {
            action: PermissionAction::Read,
            ..
        })
    ));
    *f.permissions.deny.lock().unwrap() = None;
    for (name, body) in [
        ("denied", b"skip".to_vec()),
        ("credentials.json", b"private".to_vec()),
        ("artifact.json", b"{}".to_vec()),
        ("bad.bin", vec![0xff]),
        ("nul.bin", vec![0]),
        ("huge.txt", vec![b'a'; 65537]),
    ] {
        let path = out.join(name);
        fs::write(&path, &body).unwrap();
        assert!(f.call(from_folder("out")).await.is_err(), "{name}");
        assert_eq!(fs::read(&path).unwrap(), body);
        fs::remove_file(path).unwrap();
        assert!(!f.data.exists());
    }
    let linked = out.join("linked.txt");
    fs::hard_link(out.join("index.md"), &linked).unwrap();
    assert!(f.call(from_folder("out")).await.is_err());
    assert!(!f.data.exists());
}

#[tokio::test]
async fn folder_artifacts_redact_before_persistence_and_leave_originals_untouched() {
    let f = Fixture::new();
    let out = f.ctx.workspace_root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("note.md"), "saved-local-credential").unwrap();
    let store = f
        .store()
        .with_env_secrets(Arc::new(StaticEnvSecrets::from_pairs([(
            "TEST",
            "saved-local-credential",
        )])));
    let output = ArtifactTool::new(store.clone())
        .execute(from_folder("out"), &f.ctx)
        .await
        .unwrap();
    let info: ArtifactInfo = serde_json::from_str(&output.content).unwrap();
    assert_eq!(
        store.read(f.ctx.session_id, &info.id, None).unwrap().files["note.md"],
        "***"
    );
    assert!(!fs::read_to_string(f.archive())
        .unwrap()
        .contains("saved-local-credential"));
    assert_eq!(
        fs::read_to_string(out.join("note.md")).unwrap(),
        "saved-local-credential"
    );
}

#[tokio::test]
async fn folder_artifacts_stop_on_cancel_denied_leaf_or_changed_listing_during_approval() {
    struct Review {
        folder: PathBuf,
        cancel: CancellationToken,
        action: &'static str,
        seen: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl PermissionRequester for Review {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            if request.action == PermissionAction::Read {
                assert!(request
                    .description
                    .as_deref()
                    .unwrap()
                    .contains("local artifact"));
                self.seen.lock().unwrap().push(request.target.clone());
                if request.target.ends_with("/out/z.txt") {
                    match self.action {
                        "cancel" => self.cancel.cancel(),
                        "deny" => return Ok(PermissionDecision::Deny),
                        "replace" => {
                            fs::rename(&self.folder, self.folder.with_extension("old")).unwrap();
                            fs::create_dir(&self.folder).unwrap();
                            for name in ["a.txt", "z.txt"] {
                                fs::write(self.folder.join(name), "other").unwrap();
                            }
                        }
                        "earlier" => fs::write(self.folder.join("a.txt"), "changed").unwrap(),
                        "change" => fs::write(self.folder.join("new.txt"), "new").unwrap(),
                        _ => unreachable!(),
                    }
                }
            }
            Ok(PermissionDecision::Allow)
        }
    }
    for action in ["cancel", "deny", "change", "replace", "earlier"] {
        let mut f = Fixture::new();
        let out = f.ctx.workspace_root.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("a.txt"), "a").unwrap();
        fs::write(out.join("z.txt"), "z").unwrap();
        let requester = Arc::new(Review {
            folder: out,
            cancel: f.ctx.cancel.clone(),
            action,
            seen: Mutex::default(),
        });
        f.ctx.permission_requester = requester.clone();
        let mut input = from_folder("out");
        input["entry"] = json!("a.txt");
        let result = f.call(input).await;
        assert!(matches!(
            (action, result),
            ("cancel", Err(ToolError::Cancelled))
                | (
                    "deny",
                    Err(ToolError::PermissionDenied {
                        action: PermissionAction::Read,
                        ..
                    })
                )
                | (
                    "change" | "replace" | "earlier",
                    Err(ToolError::StaleFile(_))
                )
        ));
        assert_eq!(requester.seen.lock().unwrap().len(), 3);
        assert!(!f.data.exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn folder_artifacts_reject_intermediate_and_leaf_links_without_a_partial_version() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let out = f.ctx.workspace_root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("index.md"), "keep").unwrap();
    let latest: ArtifactInfo =
        serde_json::from_value(f.call(from_folder("out")).await.unwrap()).unwrap();
    let saved = fs::read(f.archive()).unwrap();
    symlink(&out, f.ctx.workspace_root.join("alias")).unwrap();
    assert!(f.call(from_folder("alias")).await.is_err());
    let private = f.root.path().join("private.txt");
    fs::write(&private, "not included").unwrap();
    for target in [&out, &out.join("index.md"), &private] {
        let linked = out.join("sub");
        symlink(target, &linked).unwrap();
        let update = json!({"action":"update","id":latest.id,"directory":"out","version":1});
        assert!(f.call(update).await.is_err());
        fs::remove_file(linked).unwrap();
        assert_eq!(fs::read(f.archive()).unwrap(), saved);
    }
    assert_eq!(fs::read_to_string(&private).unwrap(), "not included");
}

#[tokio::test]
async fn folder_artifacts_bound_file_count_total_bytes_and_traversal_before_publication() {
    let f = Fixture::new();
    let out = f.ctx.workspace_root.join("out");
    fs::create_dir(&out).unwrap();
    let mut args = from_folder("out");
    args["entry"] = json!("0.txt");
    for n in 0..65 {
        fs::write(out.join(format!("{n}.txt")), "x").unwrap();
    }
    assert!(f.call(args.clone()).await.is_err());
    fs::remove_file(out.join("64.txt")).unwrap();
    for n in 0..4 {
        fs::write(out.join(format!("{n}.txt")), "a".repeat(65536)).unwrap();
    }
    assert!(f.call(args.clone()).await.is_err());
    for n in 4..64 {
        fs::remove_file(out.join(format!("{n}.txt"))).unwrap();
    }
    for n in 0..64 {
        fs::create_dir(out.join(format!("bin-{n}"))).unwrap();
    }
    assert!(f.call(args.clone()).await.is_err());
    assert!(!f.data.exists());
    for n in 0..64 {
        fs::remove_dir(out.join(format!("bin-{n}"))).unwrap();
    }
    let valid = f.call(args).await.unwrap();
    assert_eq!(valid["bytes"], 262144);
    assert_eq!(valid["version"], 1);
}
