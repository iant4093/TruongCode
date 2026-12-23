use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{invoke_ipc, mock_context_with_updater_plugin, MockProvider, WorkspaceFixture},
};
use serde_json::json;
use std::time::Duration;
use tauri::{test::mock_builder, Manager, WebviewWindowBuilder};

const SOURCE: &str = "fn first() {}\r\n";
const OTHER: &str = "fn other() {}\r\n";

struct Fixture {
    provider: MockProvider,
    fixture: WorkspaceFixture,
    host: Arc<AppRuntime>,
    key: String,
}

impl Fixture {
    async fn start(enabled: bool, read: &str) -> Self {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::create_dir_all(&fixture.paths().global_config_dir).unwrap();
        std::fs::write(
            &fixture.paths().global_config,
            format!(
                r#"
            [permissions]
            read="{read}"
            [lsp]
            tool={enabled}
            [lsp.rust]
            command=["truongcode-test-no-such-server-1184"]
        "#
            ),
        )
        .unwrap();
        let src = fixture.workspace_root().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("main.rs"), SOURCE).unwrap();
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.unwrap().workspace_path;
        Self {
            provider,
            fixture,
            host,
            key,
        }
    }
    async fn load(&self, path: &str) -> WorkspaceFileContent {
        self.host
            .read_viewer_file(path, &self.key, true)
            .await
            .unwrap()
    }
    async fn open(&self) -> Uuid {
        self.host.new_session().await.unwrap();
        self.load("src/main.rs").await.outline_ticket.unwrap()
    }
    async fn stop(self) {
        self.host.shutdown().await;
        self.provider.shutdown().await;
    }
    async fn lookup(
        &self,
        ticket: Uuid,
        request: SearchRequest,
    ) -> Result<DocumentOutline, String> {
        self.host
            .viewer_symbols(ticket, "src/main.rs", &self.key, request)
            .await
    }
    fn spawn_lookup(
        &self,
        ticket: Uuid,
        request: SearchRequest,
    ) -> tokio::task::JoinHandle<Result<DocumentOutline, String>> {
        let host = self.host.clone();
        let key = self.key.clone();
        tokio::spawn(async move {
            host.viewer_symbols(ticket, "src/main.rs", &key, request)
                .await
        })
    }
    async fn pending(&self) -> PermissionRequest {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(row) = self.host.pending_permissions().await.into_iter().next() {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
}

fn sequence() -> SearchRequest {
    SearchRequest {
        consumer: Uuid::new_v4(),
        sequence: 1,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offers_only_complete_eligible_visible_source_in_the_active_chat() {
    let off = Fixture::start(false, "ask").await;
    off.host.new_session().await.unwrap();
    assert!(off.load("src/main.rs").await.outline_ticket.is_none());
    off.stop().await;
    let f = Fixture::start(true, "ask").await;
    assert!(f.load("src/main.rs").await.outline_ticket.is_none());
    let ticket = f.open().await;
    assert!(!ticket.is_nil());
    assert!(f
        .host
        .read_viewer_file("src/main.rs", &f.key, false)
        .await
        .unwrap()
        .outline_ticket
        .is_none());
    assert!(f
        .host
        .read_workspace_file("src/main.rs", Some(&f.key))
        .await
        .unwrap()
        .outline_ticket
        .is_none());
    for (path, data) in [
        ("src/empty.rs", Vec::new()),
        ("src/large.rs", vec![b'x'; MAX_READ_BYTES + 1]),
        ("src/binary.rs", vec![0, 1, 0]),
        ("src/note.txt", b"text".to_vec()),
        ("src/.hidden.rs", b"fn hidden(){}".to_vec()),
        ("src/secrets.rs", b"fn private(){}".to_vec()),
    ] {
        std::fs::write(f.fixture.workspace_root().join(path), data).unwrap();
        assert!(f.load(path).await.outline_ticket.is_none(), "{path}");
    }
    assert!(f.host.pending_permissions().await.is_empty());
    for _ in 0..MAX_PREVIEWS {
        assert!(f.load("src/main.rs").await.outline_ticket.is_some());
    }
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), CHANGED);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revision_identity_and_fresh_config_must_match_before_requesting_permission() {
    let f = Fixture::start(true, "ask").await;
    let ticket = f.open().await;
    let file = f.fixture.workspace_root().join("src/main.rs");
    assert!(f
        .host
        .viewer_symbols(ticket, "other.rs", &f.key, sequence())
        .await
        .is_err());
    assert!(f
        .host
        .viewer_symbols(ticket, "src/main.rs", "elsewhere", sequence())
        .await
        .is_err());
    std::fs::write(&file, OTHER).unwrap();
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), CHANGED);
    std::fs::rename(&file, file.with_file_name("retired.rs")).unwrap();
    std::fs::write(&file, SOURCE).unwrap();
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), CHANGED);
    let ticket = f.load("src/main.rs").await.outline_ticket.unwrap();
    std::fs::write(&f.fixture.paths().project_config, "lsp=false").unwrap();
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), REFUSED);
    assert!(f.host.pending_permissions().await.is_empty());
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_permission_uses_the_displayed_session_and_abandons_cancelled_prompts() {
    let f = Fixture::start(true, "ask").await;
    let ticket = f.open().await;
    let first = sequence();
    let lookup = f.spawn_lookup(ticket, first);
    let request = f.pending().await;
    assert_eq!(request.action, PermissionAction::Read);
    assert_eq!(request.target, format!("{}/src/main.rs", f.key));
    assert_eq!(
        request.session_id,
        f.host.inner.lock().await.session.as_ref().unwrap().id
    );
    assert!(request
        .description
        .as_deref()
        .unwrap()
        .contains("language server"));
    f.host.outline_requests.cancel("main", first).unwrap();
    assert!(lookup.await.unwrap().is_err());
    assert!(!f
        .host
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    tokio::time::timeout(Duration::from_secs(4), async {
        while !f.host.pending_permissions().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let lookup = f.spawn_lookup(
        ticket,
        SearchRequest {
            sequence: 2,
            ..first
        },
    );
    let request = f.pending().await;
    std::fs::write(f.fixture.workspace_root().join("src/main.rs"), OTHER).unwrap();
    assert!(f
        .host
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    assert_eq!(lookup.await.unwrap().unwrap_err(), CHANGED);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grants_expire_on_chat_change_window_reload_and_project_veto() {
    let f = Fixture::start(true, "ask").await;
    let ticket = f.open().await;
    let lookup = f.spawn_lookup(ticket, sequence());
    f.pending().await;
    f.host.new_session().await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(3), lookup)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), CHANGED);
    let ticket = f.load("src/main.rs").await.outline_ticket.unwrap();
    f.host.disconnect_reviews(false);
    assert_eq!(f.lookup(ticket, sequence()).await.unwrap_err(), CHANGED);
    f.stop().await;
    let vetoed = Fixture::start(true, "deny").await;
    let ticket = vetoed.open().await;
    assert_eq!(
        vetoed.lookup(ticket, sequence()).await.unwrap_err(),
        REFUSED
    );
    assert!(vetoed.host.pending_permissions().await.is_empty());
    vetoed.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_ipc_binds_main_window_and_cancel_before_start() {
    let f = Fixture::start(true, "allow").await;
    f.host.new_session().await.unwrap();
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
    let read = json!({"path":"src/main.rs","viewerWorkspace":f.key});
    let preview = invoke_ipc(&main, "read_workspace_file", read.clone()).unwrap();
    assert_eq!(preview["content"], SOURCE);
    assert!(preview["outline_ticket"].is_string());
    assert_eq!(
        invoke_ipc(&other, "read_workspace_file", read).unwrap_err(),
        "This command is unavailable from this window."
    );
    let request = json!({"consumer":Uuid::new_v4(),"sequence":1});
    let cancel = json!({"request":request});
    let mut args = json!({"path":"src/main.rs","ticket":preview["outline_ticket"],"expectedWorkspace":f.key,"request":request});
    assert!(invoke_ipc(&other, "cancel_workspace_file_symbols", cancel.clone()).is_err());
    assert!(invoke_ipc(&other, "workspace_file_symbols", args.clone()).is_err());
    invoke_ipc(&main, "cancel_workspace_file_symbols", cancel).unwrap();
    assert!(invoke_ipc(&main, "workspace_file_symbols", args.clone()).is_err());
    args["request"]["sequence"] = json!(2);
    let message = invoke_ipc(&main, "workspace_file_symbols", args).unwrap_err();
    assert_eq!(message, "The configured language server is unavailable.");
    f.stop().await;
}

// Keep the real client, session, permission and IPC boundaries. Only
// substitute the language server's stdin and stdout with an in-memory pair.
#[derive(Default)]
struct MemoryServer {
    launches: std::sync::atomic::AtomicUsize,
    requests: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

use opencode_integrations::lsp::{
    Language, LspConnection, LspManager, LspServerConfig, LspTransport,
};

impl LspTransport for MemoryServer {
    fn connect(&self, language: Language, _: &LspServerConfig) -> std::io::Result<LspConnection> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        assert_eq!(language, Language::Rust);
        self.launches.fetch_add(1, Ordering::SeqCst);
        let events = self.requests.clone();
        let (client, peer) = tokio::io::duplex(8192);
        tokio::spawn(async move {
            let mut stream = BufReader::new(peer);
            loop {
                let mut header = String::new();
                if stream.read_line(&mut header).await.unwrap() == 0 {
                    break;
                }
                let bytes: usize = header
                    .strip_prefix("Content-Length: ")
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let mut payload = vec![0; bytes + 2];
                stream.read_exact(&mut payload).await.unwrap();
                let msg: serde_json::Value = serde_json::from_slice(&payload[2..]).unwrap();
                events.lock().unwrap().push(msg.clone());
                let answer = match msg["method"].as_str().unwrap() {
                    "initialize" => {
                        json!({"capabilities":{"textDocumentSync":1,"documentSymbolProvider":true}})
                    }
                    "initialized" | "textDocument/didOpen" | "textDocument/didClose" => continue,
                    "textDocument/documentSymbol" => {
                        let range = json!({"start":{"line":0,"character":0},"end":{"line":1,"character":0}});
                        let name = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":8}});
                        json!([
                            {"kind":12,"name":"first","range":range,"selectionRange":name,"detail":"not displayable"},
                            {"kind":12,"name":"out of scope","location":{"uri":"file:///elsewhere.rs","range":range}}
                        ])
                    }
                    "shutdown" => serde_json::Value::Null,
                    "exit" => break,
                    method => panic!("unexpected method {method}"),
                };
                let result = json!({"jsonrpc":"2.0","result":answer,"id":msg["id"]}).to_string();
                let frame = format!("Content-Length: {}\r\n\r\n{result}", result.len());
                stream.get_mut().write_all(frame.as_bytes()).await.unwrap();
            }
        });
        let (reader, writer) = tokio::io::split(client);
        Ok(LspConnection {
            reader: Box::new(reader),
            writer: Box::new(writer),
            process: None,
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn main_viewer_sends_only_the_explicitly_requested_revision_and_projects_display_rows() {
    let f = Fixture::start(true, "allow").await;
    let server = Arc::new(MemoryServer::default());
    {
        let mut state = f.host.inner.lock().await;
        let runtime = Arc::get_mut(state.runtime.as_mut().unwrap()).unwrap();
        runtime.lsp = Arc::new(LspManager::with_transport(
            runtime.lsp.config().clone(),
            server.clone(),
        ));
    }
    f.host.new_session().await.unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(f.host.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let preview = invoke_ipc(
        &main,
        "read_workspace_file",
        json!({"path":"src/main.rs","viewerWorkspace":f.key}),
    )
    .unwrap();
    assert_eq!(preview["content"], SOURCE);
    assert!(preview["outline_ticket"].is_string());
    assert_eq!(server.launches.load(Ordering::SeqCst), 0);

    let consumer = Uuid::new_v4();
    let lookup = |sequence: u32| {
        invoke_ipc(
            &main,
            "workspace_file_symbols",
            json!({
                "path":"src/main.rs","ticket":preview["outline_ticket"],"expectedWorkspace":f.key,
                "request":{"consumer":consumer,"sequence":sequence},
            }),
        )
    };
    let expected = json!({"symbols":[{"name":"first","kind":"function","line":1,"column":4,"depth":0,"end_line":1}],"truncated":true});
    assert_eq!(lookup(1).unwrap(), expected);
    assert_eq!(lookup(2).unwrap(), expected);
    std::fs::write(f.fixture.workspace_root().join("src/main.rs"), OTHER).unwrap();
    assert_eq!(lookup(3).unwrap_err(), CHANGED);
    assert_eq!(server.launches.load(Ordering::SeqCst), 1);
    {
        let messages = server.requests.lock().unwrap();
        let methods = messages
            .iter()
            .map(|r| r["method"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            methods,
            [
                "initialize",
                "initialized",
                "textDocument/didOpen",
                "textDocument/documentSymbol",
                "textDocument/documentSymbol"
            ]
        );
        let source = &messages[2]["params"]["textDocument"];
        assert_eq!(source["text"], SOURCE);
        assert!(source["uri"].as_str().unwrap().ends_with("/src/main.rs"));
        for request in &messages[3..] {
            assert_eq!(
                request["params"],
                json!({"textDocument":{"uri":source["uri"]}})
            );
        }
    }
    f.stop().await;
}
