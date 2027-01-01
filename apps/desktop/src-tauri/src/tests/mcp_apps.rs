//! Loopback-only full desktop preview path. The provider never receives
//! the private view data and the workbench cannot send an arbitrary URI.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering as Memory};
use tokio::sync::Notify;

const URI: &str = "ui://private/forecast";
const MASK: &str = "app-only-value";
const WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Counts {
    reads: AtomicUsize,
    caps: AtomicUsize,
    started: Notify,
    proceed: Notify,
}

async fn reply(mut stream: TcpStream, counts: Arc<Counts>) -> std::io::Result<()> {
    let Some(req) = read_mock_http_request(&mut stream).await? else {
        return Ok(());
    };
    if req.method == "DELETE" {
        return write_mock_http(&mut stream, 204, "No Content", None, &[]).await;
    }
    let Some(id) = req.body.get("id") else {
        return write_mock_http(&mut stream, 202, "Accepted", None, &[]).await;
    };
    let method = req.body["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            if req.body["params"]["capabilities"]["extensions"]["io.modelcontextprotocol/ui"]
                ["mimeTypes"]
                == json!(["text/html;profile=mcp-app"])
            {
                counts.caps.fetch_add(1, Memory::SeqCst);
            }
            json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}},"serverInfo":{"name":"weather","version":"1"}})
        }
        "tools/list" => {
            json!({"tools":[{"name":"report","description":"Forecast","inputSchema":{"type":"object","properties":{"city":{"type":"string"}}},"_meta":{"ui":{"resourceUri":URI}}}]})
        }
        "tools/call" => json!({"content":[{"type":"text","text":"Rain"}],"_meta":{"label":MASK}}),
        "resources/list" => json!({"resources":[]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "resources/read" => {
            assert_eq!(req.body["params"]["uri"], URI);
            counts.reads.fetch_add(1, Memory::SeqCst);
            counts.started.notify_one();
            counts.proceed.notified().await;
            json!({"contents":[{"uri":URI,"mimeType":"text/html;profile=mcp-app","text":"<p>Local example</p>"}]})
        }
        _ => json!({}),
    };
    let response = json!({"jsonrpc":"2.0","id":id,"result":result});
    write_mock_http(
        &mut stream,
        200,
        "OK",
        (method == "initialize").then_some("original"),
        &serde_json::to_vec(&response).unwrap(),
    )
    .await
}

struct Live {
    fixture: WorkspaceFixture,
    provider: MockProvider,
    server: JoinHandle<()>,
    counts: Arc<Counts>,
    runtime: Arc<AppRuntime>,
    app: tauri::App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    session: Uuid,
}

impl Live {
    async fn start(enabled: bool, read: &str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let counts = Arc::new(Counts::default());
        let server = tokio::spawn({
            let counts = counts.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let counts = counts.clone();
                    tokio::spawn(async move {
                        let _ = reply(stream, counts).await;
                    });
                }
            }
        });
        let provider = MockProvider::start(vec![
            ScriptedTurn::new(tool_use_turn(
                "call-app",
                "wx_report",
                &json!({"city":"Vancouver"}),
            )),
            ScriptedTurn::new(text_turn("Take an umbrella.")),
            ScriptedTurn::new(text_turn("Forecast title")),
            ScriptedTurn::new(text_turn("Second turn")),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::create_dir_all(fixture.paths.global_config.parent().unwrap()).unwrap();
        std::fs::write(&fixture.paths.global_config,format!(
            "mcp_app_views = {enabled}\n[permissions]\nmcp = \"allow\"\nread = \"{read}\"\n[mcp.servers.wx]\ntransport = \"streamable_http\"\nurl = \"http://{addr}/mcp\"\nenabled = true\n")).unwrap();
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        app.manage(runtime.clone());
        app.manage(crate::mcp_view::Destroyed::default());
        let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let session = runtime.send_prompt("Weather?").await.unwrap().session_id;
        let snapshot = wait_until_idle(&runtime, WAIT).await;
        let public = serde_json::to_string(&snapshot).unwrap();
        assert!(public.contains("Rain"), "{public}");
        assert!(!public.contains(URI) && !public.contains(MASK));
        assert_eq!(counts.reads.load(Memory::SeqCst), 0);
        Self {
            fixture,
            provider,
            server,
            counts,
            runtime,
            app,
            webview,
            session,
        }
    }

    fn links(&self) -> Value {
        invoke_ipc(
            &self.webview,
            "list_mcp_app_views",
            json!({"sessionId":self.session}),
        )
        .unwrap()
    }

    fn id(&self) -> Uuid {
        let links = self.links();
        assert_eq!(links.as_array().unwrap().len(), 1, "{links}");
        assert_eq!(links[0]["tool"], "wx_report");
        assert_eq!(links[0]["server"], "wx");
        assert_eq!(links[0]["call_id"], "call-app");
        assert_eq!(links[0]["session_id"], json!(self.session));
        assert!(links[0]["remaining_ms"].as_u64().unwrap() > 0);
        let rendered = links.to_string();
        for private in [MASK, URI, "Vancouver", "Rain"] {
            assert!(!rendered.contains(private));
        }
        serde_json::from_value(links[0]["id"].clone()).unwrap()
    }

    fn views(&self) -> usize {
        let closed = self.app.state::<crate::mcp_view::Destroyed>();
        let closed = closed.0.lock().unwrap();
        self.app
            .webview_windows()
            .keys()
            .filter(|key| {
                key.starts_with("mcp-view-")
                    && (!closed.contains(*key)
                        || crate::mcp_view::authorized(self.app.handle(), key))
            })
            .count()
    }

    async fn finish(self) {
        self.runtime.shutdown().await;
        self.server.abort();
        for request in self.provider.requests() {
            assert!(!request.contains(URI) && !request.contains(MASK));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_app_view_is_explicit_and_lives_only_with_the_original_completed_turn() {
    let live = Live::start(true, "ask").await;
    assert!(live.counts.caps.load(Memory::SeqCst) > 0);
    let id = live.id();
    // Outlive the original title grace. An ordinary completed runtime
    // would have closed its MCP session by this point.
    tokio::time::sleep(Duration::from_millis(850)).await;
    assert_eq!(live.id(), id);
    for (session, view) in [(live.session, Uuid::new_v4()), (Uuid::new_v4(), id)] {
        assert!(invoke_ipc(
            &live.webview,
            "open_mcp_app_view",
            json!({"sessionId":session,"viewId":view})
        )
        .is_err());
    }
    let child = WebviewWindowBuilder::new(&live.app, "settings", Default::default())
        .build()
        .unwrap();
    assert!(invoke_ipc(
        &child,
        "list_mcp_app_views",
        json!({"sessionId":live.session})
    )
    .is_err());
    assert!(invoke_ipc(
        &child,
        "open_mcp_app_view",
        json!({"sessionId":live.session,"viewId":id})
    )
    .is_err());
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 0);
    live.counts.proceed.notify_one();
    invoke_ipc(
        &live.webview,
        "open_mcp_app_view",
        json!({"sessionId":live.session,"viewId":id}),
    )
    .unwrap();
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 1);
    assert_eq!(live.views(), 1);
    let label = live
        .app
        .webview_windows()
        .into_keys()
        .find(|key| key.starts_with("mcp-view-"))
        .unwrap();
    assert!(crate::mcp_view::authorized(live.app.handle(), &label));
    live.runtime.new_session().await.unwrap();
    assert_eq!(live.links(), json!([]));
    tokio::time::timeout(WAIT, async {
        while live.views() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!crate::mcp_view::authorized(live.app.handle(), &label));
    assert_eq!(
        *live
            .app
            .state::<crate::mcp_view::Destroyed>()
            .0
            .lock()
            .unwrap(),
        [label]
    );
    live.runtime
        .load_session(&live.session.to_string())
        .await
        .unwrap();
    assert_eq!(live.links(), json!([]));
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_app_view_rechecks_project_rule_and_exact_result_while_waiting() {
    let live = Live::start(true, "allow").await;
    let id = live.id();
    let project = &live.fixture.paths.project_config;
    let config = std::fs::read_to_string(project).unwrap();
    std::fs::write(project, format!("mcp_app_views=false\n{config}")).unwrap();
    assert_eq!(live.links(), json!([]));
    assert!(live
        .runtime
        .open_mcp_app_view(live.app.handle(), live.session, id)
        .await
        .is_err());
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 0);
    std::fs::write(project, &config).unwrap();
    assert_eq!(live.id(), id);
    let pending = tokio::spawn({
        let runtime = live.runtime.clone();
        let app = live.app.handle().clone();
        let session = live.session;
        async move { runtime.open_mcp_app_view(&app, session, id).await }
    });
    tokio::time::timeout(WAIT, live.counts.started.notified())
        .await
        .unwrap();
    assert!(live
        .runtime
        .open_mcp_app_view(live.app.handle(), live.session, id)
        .await
        .is_err());
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&live.fixture.paths),
    )
    .unwrap();
    let mut history = repo.load_messages(live.session).unwrap();
    let tool = history
        .iter_mut()
        .find(|m| m.role == opencode_core::Role::Tool)
        .unwrap();
    let opencode_core::MessagePart::ToolResult { output, .. } = &mut tool.parts[0] else {
        panic!("missing result")
    };
    *output = "Edited forecast".into();
    repo.upsert_message(tool).unwrap();
    live.counts.proceed.notify_one();
    let error = pending.await.unwrap().unwrap_err();
    assert!(!error.contains(URI) && !error.contains(MASK));
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 1);
    assert_eq!(live.views(), 0);
    assert_eq!(live.links(), json!([]));
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_app_view_denied_disabled_and_reloaded_never_issue_a_read() {
    for (enabled, read) in [(false, "allow"), (true, "deny"), (true, "allow")] {
        let live = Live::start(enabled, read).await;
        assert_eq!(live.counts.caps.load(Memory::SeqCst) > 0, enabled);
        if enabled && read == "allow" {
            let id = live.id();
            live.runtime.disconnect_aside();
            assert!(live
                .runtime
                .open_mcp_app_view(live.app.handle(), live.session, id)
                .await
                .is_err());
        }
        assert_eq!(live.links(), json!([]));
        assert_eq!(live.counts.reads.load(Memory::SeqCst), 0);
        live.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_app_view_revokes_the_old_turn_before_another_prompt() {
    let live = Live::start(true, "allow").await;
    let id = live.id();
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&live.fixture.paths),
    )
    .unwrap();
    repo.set_session_archived(live.session, true).unwrap();
    assert_eq!(live.links(), json!([]));
    assert!(live
        .runtime
        .open_mcp_app_view(live.app.handle(), live.session, id)
        .await
        .is_err());
    repo.set_session_archived(live.session, false).unwrap();
    assert_eq!(live.id(), id);
    live.runtime.send_prompt("Next question").await.unwrap();
    assert_eq!(live.links(), json!([]));
    wait_until_idle(&live.runtime, WAIT).await;
    assert!(live
        .runtime
        .open_mcp_app_view(live.app.handle(), live.session, id)
        .await
        .is_err());
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 0);
    assert_eq!(live.views(), 0);
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blank_thread_revokes_mcp_view_even_when_the_original_session_returns() {
    let live = Live::start(true, "allow").await;
    let id = live.id();
    let blank = live.runtime.begin_new_thread().await.unwrap();
    assert!(blank.session.is_none());
    assert_eq!(live.links(), json!([]));
    live.runtime
        .load_session(&live.session.to_string())
        .await
        .unwrap();
    assert_eq!(live.links(), json!([]));
    assert!(live
        .runtime
        .open_mcp_app_view(live.app.handle(), live.session, id)
        .await
        .is_err());
    assert_eq!(live.counts.reads.load(Memory::SeqCst), 0);
    live.finish().await;
}

#[path = "mcp_apps/review.rs"]
mod review;
