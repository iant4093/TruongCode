use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{invoke_ipc, mock_context_with_updater_plugin, MockProvider, WorkspaceFixture},
};
use serde_json::json;
use std::fs;
use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};

const SOURCE: &str = "first\r\n\tcafé\r\nthird\r\n";
const PATH: &str = "src/guide.txt";

struct Fixture {
    provider: MockProvider,
    fixture: WorkspaceFixture,
    host: Arc<AppRuntime>,
    key: String,
    chat: Option<Uuid>,
}

impl Fixture {
    async fn start(read: &str) -> Self {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        fs::create_dir_all(&fixture.paths().global_config_dir).unwrap();
        fs::write(
            &fixture.paths().global_config,
            format!("[permissions]\nread=\"{read}\"\n"),
        )
        .unwrap();
        fs::create_dir_all(fixture.workspace_root().join("src")).unwrap();
        fs::write(fixture.workspace_root().join(PATH), SOURCE).unwrap();
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let key = host.begin_new_thread().await.unwrap().workspace_path;
        Self {
            provider,
            fixture,
            host,
            key,
            chat: None,
        }
    }
    async fn open(&mut self) {
        self.host.new_session().await.unwrap();
        self.chat = self
            .host
            .inner
            .lock()
            .await
            .session
            .as_ref()
            .map(|row| row.id);
        assert!(self.chat.is_some());
    }
    async fn stop(self) {
        self.host.shutdown().await;
        self.provider.shutdown().await;
    }
    fn target(&self, lines: Option<&str>) -> Target {
        Target {
            workspace: self.key.clone(),
            session_id: self.chat,
            path: PATH.into(),
            lines: lines.map(String::from),
        }
    }
    async fn preview(&self, lines: Option<&str>) -> Preview {
        self.host
            .preview_workspace_context(self.target(lines))
            .await
            .unwrap()
    }
    fn write(&self, text: impl AsRef<[u8]>) {
        fs::write(self.fixture.workspace_root().join(PATH), text).unwrap();
    }
    async fn denied(&self, target: Target) -> String {
        self.host
            .preview_workspace_context(target)
            .await
            .err()
            .expect("unexpected preview")
    }
    async fn refused(&self, ticket: Uuid) -> String {
        self.host
            .attach_workspace_context(ticket)
            .await
            .err()
            .expect("unexpected attachment")
    }
    fn request(&self) -> tokio::task::JoinHandle<Result<Preview, String>> {
        let target = self.target(Some("2"));
        let host = self.host.clone();
        tokio::spawn(async move { host.preview_workspace_context(target).await })
    }
    async fn pending(&self) -> PermissionRequest {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(row) = self.host.pending_permissions().await.into_iter().next() {
                    assert_eq!(row.action, PermissionAction::Read);
                    assert_eq!(row.target, format!("{}/{PATH}", self.key));
                    assert_eq!(Some(row.session_id), self.chat);
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_is_main_only_exact_single_use_and_never_creates_a_chat() {
    let f = Fixture::start("ask").await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(f.host.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let preview = "preview_workspace_context";
    let attach = "attach_workspace_context";
    let discard = "discard_workspace_context";
    for (lines, name, data) in [
        (None, "guide.txt", SOURCE),
        (Some("2"), "guide.txt#2", "2: \tcafé\n"),
        (Some("1-2"), "guide.txt#1-2", "1: first\n2: \tcafé\n"),
        (Some("2-"), "guide.txt#2-", "2: \tcafé\n3: third\n"),
    ] {
        let args =
            json!({"target":{"workspace":f.key,"session_id":null,"path":PATH,"lines":lines}});
        assert!(invoke_ipc(&other, preview, args.clone()).is_err());
        let mut forged = args.clone();
        forged["target"]["data"] = json!("injected");
        assert!(invoke_ipc(&main, preview, forged).is_err());
        let reviewed = invoke_ipc(&main, preview, args).unwrap();
        let ticket = Uuid::parse_str(reviewed["ticket"].as_str().unwrap()).unwrap();
        let item = json!({"media_type":"text/plain","name":name,"data":data,"size":data.len()});
        assert_eq!(
            reviewed,
            json!({"ticket":ticket,"path":PATH,"lines":lines,"file":item})
        );
        let claim = json!({"ticket":ticket});
        assert!(invoke_ipc(&other, attach, claim.clone()).is_err());
        assert!(invoke_ipc(&other, discard, claim.clone()).is_err());
        assert!(invoke_ipc(&main, attach, json!({"ticket":Uuid::new_v4()})).is_err());
        assert_eq!(invoke_ipc(&main, attach, claim.clone()).unwrap(), item);
        assert!(invoke_ipc(&main, attach, claim).is_err());
    }
    let ticket = f.preview(None).await.ticket;
    invoke_ipc(&main, discard, json!({"ticket":ticket})).unwrap();
    assert_eq!(f.refused(ticket).await, STALE);
    assert!(f.host.inner.lock().await.session.is_none());
    assert!(f.host.pending_permissions().await.is_empty());
    f.stop().await;
}

#[tokio::test]
async fn full_body_and_numbered_ranges_enforce_separate_byte_and_line_budgets() {
    let f = Fixture::start("allow").await;
    f.write("é".repeat(32768));
    assert_eq!(json!(f.preview(None).await.file)["size"], 65536);
    f.write(format!("first\n{}", "a".repeat(MAX_CONTEXT_BYTES - 6)));
    assert_eq!(f.denied(f.target(None)).await, LIMIT);
    assert_eq!(json!(f.preview(Some("1")).await.file)["data"], "1: first\n");
    assert_eq!(f.denied(f.target(Some("2"))).await, RANGE);
    f.write("a".repeat(MAX_CONTEXT_BYTES + 1));
    assert_eq!(f.denied(f.target(Some("1"))).await, RANGE);
    f.write("a\n".repeat(201));
    assert_eq!(f.denied(f.target(Some("1-"))).await, RANGE);
    assert!(json!(f.preview(Some("2-")).await.file)["data"]
        .as_str()
        .unwrap()
        .ends_with("201: a\n"));
    assert!(f.denied(f.target(Some("202"))).await.contains("outside"));
    f.write("a".repeat(16380));
    assert_eq!(json!(f.preview(Some("1")).await.file)["size"], 16384);
    f.write("a".repeat(16381));
    assert_eq!(f.denied(f.target(Some("1"))).await, RANGE);
    f.stop().await;
}

#[tokio::test]
async fn malformed_or_hidden_selections_never_start_approval() {
    let mut f = Fixture::start("ask").await;
    f.open().await;
    for lines in [
        "",
        "0",
        "01",
        "1-1",
        "1-0",
        "2-1",
        "1-201",
        "1--",
        "1-02",
        "1-2-3",
        "+2",
        "1 ",
        "#2",
        "1048577",
        "18446744073709551615",
    ] {
        assert_eq!(f.denied(f.target(Some(lines))).await, RANGE, "{lines}");
    }
    for path in [
        "../outside",
        ".env",
        "src/.git/a",
        "/etc/file",
        "src\\guide.txt",
        "src/f.txt:extra",
        "src/list.pdf",
        "src/#2",
        "src/a\u{202e}b",
        "src/./file",
        "src//file",
    ] {
        let mut target = f.target(None);
        target.path = path.into();
        assert_eq!(f.denied(target).await, UNAVAILABLE, "{path}");
    }
    let mut target = f.target(None);
    target.workspace.push('x');
    assert_eq!(f.denied(target).await, STALE);
    let mut target = f.target(None);
    target.session_id = None;
    assert_eq!(f.denied(target).await, STALE);
    assert!(f.host.pending_permissions().await.is_empty());
    f.stop().await;
}

#[tokio::test]
async fn binary_private_controls_and_protected_values_outside_range_are_rejected_without_echo() {
    let f = Fixture::start("allow").await;
    for row in [
        "desktop-test-key".to_owned(),
        opencode_core::image::encode_base64(b"desktop-test-key"),
        "test\rrewritten".into(),
        "abc\u{2066}def".into(),
        "binary\0payload".into(),
    ] {
        f.write(format!("first\n{row}\n"));
        assert_eq!(f.denied(f.target(Some("1"))).await, PRIVATE, "{row:?}");
    }
    f.write(b"\xffhidden");
    assert_eq!(f.denied(f.target(None)).await, PRIVATE);
    f.write("%PDF-1.7\ntext");
    assert_eq!(f.denied(f.target(Some("2"))).await, PRIVATE);
    let mut target = f.target(None);
    target.path = "src/desktop-test-key.txt".into();
    assert_eq!(f.denied(target).await, PRIVATE);
    f.stop().await;
}

#[tokio::test]
async fn links_and_aliases_never_supply_attachment_bytes() {
    let f = Fixture::start("allow").await;
    let original = f.fixture.workspace_root().join(PATH);
    let alias = f.fixture.workspace_root().join("alias.txt");
    fs::hard_link(&original, &alias).unwrap();
    assert_eq!(f.denied(f.target(None)).await, UNAVAILABLE);
    fs::remove_file(&alias).unwrap();
    #[cfg(unix)]
    {
        let target = f.fixture.workspace_root().join("target.txt");
        fs::rename(&original, &target).unwrap();
        std::os::unix::fs::symlink(&target, &original).unwrap();
        assert_eq!(f.denied(f.target(None)).await, UNAVAILABLE);
    }
    f.stop().await;
}

#[tokio::test]
async fn ticket_replacement_expiry_reload_and_chat_round_trip_fail_closed() {
    let mut f = Fixture::start("allow").await;
    let old = f.preview(None).await.ticket;
    let next = f.preview(Some("1")).await.ticket;
    assert_eq!(f.refused(old).await, STALE);
    f.host.discard_workspace_context(old).await;
    f.host.attach_workspace_context(next).await.unwrap();
    let before_issue = Instant::now();
    let expiring = f.preview(None).await.ticket;
    {
        let mut state = f.host.inner.lock().await;
        let review = state.mention_context.as_mut().unwrap();
        assert!(review.expires >= before_issue + TTL);
        assert!(review.expires <= Instant::now() + TTL);
        review.expires = Instant::now();
    }
    assert_eq!(f.refused(expiring).await, STALE);
    let draft = f.preview(None).await.ticket;
    f.open().await;
    assert_eq!(f.refused(draft).await, STALE);
    let first = f.chat.unwrap();
    let existing = f.preview(None).await.ticket;
    f.open().await;
    f.host.load_session(&first.to_string()).await.unwrap();
    f.chat = Some(first);
    assert_eq!(f.refused(existing).await, STALE);
    let window = f.preview(None).await.ticket;
    f.host.disconnect_reviews(false);
    assert_eq!(f.refused(window).await, STALE);
    f.stop().await;
}

#[tokio::test]
async fn attachment_rechecks_the_entire_file_and_physical_identity() {
    let f = Fixture::start("allow").await;
    let path = f.fixture.workspace_root().join(PATH);
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    let ticket = f.preview(Some("2")).await.ticket;
    f.write(SOURCE.replace("third", "other"));
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    assert_eq!(f.refused(ticket).await, STALE);
    f.write(SOURCE);
    let next = f.preview(None).await.ticket;
    fs::rename(&path, path.with_extension("old")).unwrap();
    f.write(SOURCE);
    assert_eq!(f.refused(next).await, STALE);
    assert_eq!(f.refused(next).await, STALE);
    f.stop().await;
}

#[tokio::test]
async fn live_and_fresh_denials_cover_review_and_attach() {
    use opencode_core::permission::PermissionEffect;
    let mut f = Fixture::start("deny").await;
    assert_eq!(f.denied(f.target(None)).await, DENIED);
    f.open().await;
    assert_eq!(f.denied(f.target(None)).await, DENIED);
    assert!(f.host.pending_permissions().await.is_empty());
    f.stop().await;
    let f = Fixture::start("allow").await;
    let ticket = f.preview(None).await.ticket;
    let runtime = f.host.inner.lock().await.runtime.clone().unwrap();
    runtime
        .repository
        .upsert_approval(
            &f.key,
            PermissionAction::Read,
            "./src",
            PermissionEffect::Deny,
        )
        .unwrap();
    assert_eq!(f.refused(ticket).await, DENIED);
    assert_eq!(f.denied(f.target(None)).await, DENIED);
    drop(runtime);
    f.stop().await;
    let f = Fixture::start("allow").await;
    let ticket = f.preview(None).await.ticket;
    fs::write(
        &f.fixture.paths().project_config,
        "[permissions]\nread=\"deny\"\n",
    )
    .unwrap();
    assert_eq!(f.refused(ticket).await, STALE);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_chat_asks_once_rechecks_while_waiting_and_withdraws_stale_prompts() {
    let mut f = Fixture::start("ask").await;
    f.open().await;
    let approve = |host: Arc<AppRuntime>, request: PermissionRequest, decision| async move {
        assert!(host
            .reply_permission(&request.id.to_string(), decision)
            .await
            .unwrap());
    };
    let denied = f.request();
    approve(f.host.clone(), f.pending().await, PermissionDecision::Deny).await;
    assert_eq!(denied.await.unwrap().err().unwrap(), DENIED);
    let approved = f.request();
    approve(f.host.clone(), f.pending().await, PermissionDecision::Allow).await;
    let reviewed = approved.await.unwrap().unwrap();
    let file = f
        .host
        .attach_workspace_context(reviewed.ticket)
        .await
        .unwrap();
    assert_eq!(json!(file), json!(reviewed.file));
    assert!(f.host.pending_permissions().await.is_empty());
    let changed = f.request();
    let pending = f.pending().await;
    f.write("new\ntext\n");
    approve(f.host.clone(), pending, PermissionDecision::Allow).await;
    assert_eq!(changed.await.unwrap().err().unwrap(), STALE);
    let switched = f.request();
    let request = f.pending().await;
    f.open().await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), switched)
            .await
            .unwrap()
            .unwrap()
            .err()
            .unwrap(),
        STALE
    );
    assert!(!f
        .host
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    f.stop().await;
}
