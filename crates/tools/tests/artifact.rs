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
