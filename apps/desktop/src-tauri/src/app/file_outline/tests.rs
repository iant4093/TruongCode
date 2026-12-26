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
    definitions: Vec<(&'static str, u32, u32, u32)>,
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
        let definitions = self.definitions.clone();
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
                        json!({"capabilities":{"textDocumentSync":1,"documentSymbolProvider":true,
                            "definitionProvider":true,"implementationProvider":true,"referencesProvider":true}})
                    }
                    "initialized" | "textDocument/didOpen" | "textDocument/didClose" => continue,
                    "textDocument/definition"
                    | "textDocument/implementation"
                    | "textDocument/references" => {
                        let (base, _) = msg["params"]["textDocument"]["uri"]
                            .as_str()
                            .unwrap()
                            .rsplit_once('/')
                            .unwrap();
                        serde_json::Value::Array(definitions.iter().map(|(path,line,col,end)| {
                            let uri=if path.contains("://"){(*path).to_owned()}else{format!("{base}/{path}")};
                            json!({"uri":uri,"range":{"start":{"line":line,"character":col},"end":{"line":line,"character":end}}})
                        }).collect())
                    }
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

const DEFINITION: &str = "source\r\n🦀foo\r\n";

impl Fixture {
    async fn define(&self, targets: Vec<(&'static str, u32, u32, u32)>) -> Arc<MemoryServer> {
        std::fs::write(
            self.fixture.workspace_root().join("src/target.rs"),
            DEFINITION,
        )
        .unwrap();
        let server = Arc::new(MemoryServer {
            definitions: targets,
            ..MemoryServer::default()
        });
        let mut state = self.host.inner.lock().await;
        let runtime = Arc::get_mut(state.runtime.as_mut().unwrap()).unwrap();
        runtime.lsp = Arc::new(LspManager::with_transport(
            runtime.lsp.config().clone(),
            server.clone(),
        ));
        server
    }

    fn definitions(
        &self,
        ticket: Uuid,
        request: SearchRequest,
    ) -> tokio::task::JoinHandle<Result<DefinitionLocations, String>> {
        let host = self.host.clone();
        let key = self.key.clone();
        tokio::spawn(async move {
            host.viewer_definitions(ticket, "src/main.rs", &key, (1, 4), request)
                .await
        })
    }

    async fn resolved(&self, id: Uuid) {
        // A successful reply wakes the requester. The capture sink retires
        // its visible prompt separately when it observes resolution.
        tokio::time::timeout(Duration::from_secs(5), async {
            while self
                .host
                .check_permission_pending(&id.to_string())
                .await
                .unwrap()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    async fn approve(&self, expected: &str, decision: PermissionDecision) {
        let request = self.pending().await;
        assert_eq!(request.action, PermissionAction::Read);
        assert_eq!(request.target, format!("{}/src/{expected}.rs", self.key));
        assert_eq!(
            request.description.as_deref(),
            Some(if expected == "main" {
                "Send the displayed source to its configured local language server to find definitions."
            } else {
                "Read a local definition returned by the configured language server."
            })
        );
        assert!(self
            .host
            .reply_permission(&request.id.to_string(), decision)
            .await
            .unwrap());
        self.resolved(request.id).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definitions_ipc_opens_only_the_selected_revision_from_the_main_window_once() {
    let f = Fixture::start(true, "allow").await;
    let server = f
        .define(vec![
            ("target.rs", 1, 2, 5),
            ("target.rs", 1, 2, 4),
            ("main.rs", 0, 3, 8),
            ("target.rs", 1, 1, 4),
            ("target.rs", 1, 5, 5),
            ("target.rs", 2, 0, 0),
            ("https://example.invalid/private", 0, 0, 0),
            ("file:///etc/passwd", 0, 0, 0),
        ])
        .await;
    let ticket = f.open().await;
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
    let args = || {
        json!({"ticket":ticket,"path":"src/main.rs","expectedWorkspace":f.key,"line":1,"column":4,
        "request":{"consumer":Uuid::new_v4(),"sequence":1}})
    };
    let find = "workspace_file_definitions";
    let open = "open_workspace_definition";
    assert!(invoke_ipc(&other, find, args()).is_err());
    let mut invalid = args();
    invalid["column"] = json!(SOURCE.trim_end().len() + 1);
    assert!(invoke_ipc(&main, find, invalid).is_err());
    let cancelled = args();
    invoke_ipc(
        &main,
        "cancel_workspace_file_symbols",
        json!({"request":cancelled["request"]}),
    )
    .unwrap();
    assert!(invoke_ipc(&main, find, cancelled).is_err());
    assert_eq!(server.launches.load(Ordering::SeqCst), 0);
    let result = invoke_ipc(&main, find, args()).unwrap();
    let target = &result["locations"][0]["id"];
    let local = &result["locations"][1]["id"];
    for id in [target, local] {
        assert!(!Uuid::parse_str(id.as_str().unwrap()).unwrap().is_nil());
    }
    assert_ne!(target, local);
    assert_eq!(
        result,
        json!({"locations":[
        {"id":target,"path":"src/target.rs","line":2,"column":3},
        {"id":local,"path":"src/main.rs","line":1,"column":4}
    ],"truncated":true})
    );
    let follow = |id: &serde_json::Value| {
        let mut opts = args();
        opts["id"] = id.clone();
        opts
    };
    assert!(invoke_ipc(&other, open, follow(target)).is_err());
    let mut wrong = follow(target);
    wrong["path"] = json!("src/target.rs");
    assert!(invoke_ipc(&main, open, wrong).is_err());
    let mut opts = follow(target);
    opts["targetPath"] = json!("src/private.rs");
    let opened = invoke_ipc(&main, open, opts).unwrap();
    assert_eq!(opened["file"]["content"], DEFINITION);
    assert_eq!(opened["file"]["path"], "src/target.rs");
    assert!(opened["file"]["outline_ticket"].is_string());
    assert_ne!(opened["file"]["outline_ticket"], json!(ticket));
    assert_eq!(opened["line"], 2);
    assert_eq!(opened["column"], 3);
    assert!(invoke_ipc(&main, open, follow(target)).is_err());
    let later = invoke_ipc(&main, find, args()).unwrap();
    assert!(invoke_ipc(&main, open, follow(local)).is_err());
    let target = &later["locations"][0]["id"];
    std::fs::write(f.fixture.workspace_root().join("src/target.rs"), OTHER).unwrap();
    assert_eq!(
        invoke_ipc(&main, open, follow(target)).unwrap_err(),
        "The definition changed or expired. Find definitions again."
    );
    std::fs::write(f.fixture.workspace_root().join("src/main.rs"), OTHER).unwrap();
    assert_eq!(
        invoke_ipc(&main, open, follow(&later["locations"][1]["id"])).unwrap_err(),
        CHANGED
    );
    {
        let sent = server.requests.lock().unwrap();
        let calls: Vec<_> = sent
            .iter()
            .filter(|row| row["method"] == "textDocument/definition")
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0]["params"]["position"],
            json!({"line":0,"character":3})
        );
        assert_eq!(
            sent.iter()
                .filter(|row| row["method"] == "textDocument/didOpen")
                .count(),
            1
        );
        assert!(!sent.iter().any(|msg| msg.to_string().contains("target.rs")));
    }
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definitions_skip_hidden_protected_aliased_binary_and_ineligible_paths() {
    let f = Fixture::start(true, "allow").await;
    let src = f.fixture.workspace_root().join("src");
    std::fs::write(src.join("secrets.rs"), OTHER).unwrap();
    std::fs::write(src.join(".hidden.rs"), OTHER).unwrap();
    std::fs::write(src.join("binary.rs"), [b'x', 0, 42]).unwrap();
    std::fs::write(src.join("large.rs"), vec![b'z'; MAX_READ_BYTES + 1]).unwrap();
    std::fs::hard_link(src.join("secrets.rs"), src.join("alias.rs")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(src.join("secrets.rs"), src.join("other.rs")).unwrap();
    f.define(vec![
        ("secrets.rs", 0, 0, 1),
        (".hidden.rs", 0, 0, 1),
        ("other.rs", 0, 0, 1),
        ("alias.rs", 0, 0, 1),
        ("large.rs", 0, 0, 1),
        ("binary.rs", 0, 0, 1),
        ("../src/main.rs", 0, 0, 1),
        ("target.rs", 1, 2, 4),
    ])
    .await;
    let ticket = f.open().await;
    let result =
        serde_json::to_value(f.definitions(ticket, sequence()).await.unwrap().unwrap()).unwrap();
    let id = &result["locations"][0]["id"];
    assert!(id.is_string());
    assert_eq!(
        result,
        json!({"locations":[{"id":id,"path":"src/target.rs","line":2,"column":3}],"truncated":true})
    );
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definition_permissions_cover_source_and_each_target_and_die_with_the_batch() {
    let f = Fixture::start(true, "ask").await;
    let server = f
        .define(vec![
            ("main.rs", 0, 3, 8),
            ("target.rs", 1, 2, 5),
            ("target.rs", 0, 1, 5),
        ])
        .await;
    let ticket = f.open().await;
    let first = f.definitions(ticket, sequence());
    f.approve("main", PermissionDecision::Deny).await;
    assert_eq!(
        first.await.unwrap().unwrap_err(),
        "Reading the source for a definition lookup was not approved."
    );
    assert_eq!(server.launches.load(Ordering::SeqCst), 0);
    let second = f.definitions(ticket, sequence());
    f.approve("main", PermissionDecision::Allow).await;
    f.approve("target", PermissionDecision::Deny).await;
    let partial = serde_json::to_value(second.await.unwrap().unwrap()).unwrap();
    assert_eq!(partial["truncated"], true);
    assert_eq!(partial["locations"].as_array().unwrap().len(), 1);
    assert_eq!(partial["locations"][0]["path"], "src/main.rs");

    let request = sequence();
    let cancelling = f.definitions(ticket, request);
    f.approve("main", PermissionDecision::Allow).await;
    let pending = f.pending().await;
    assert!(pending.target.ends_with("/src/target.rs"));
    f.host.outline_requests.cancel("main", request).unwrap();
    assert!(cancelling.await.unwrap().is_err());
    assert!(!f
        .host
        .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    f.resolved(pending.id).await;

    let allowed = f.definitions(ticket, sequence());
    f.approve("main", PermissionDecision::Allow).await;
    f.approve("target", PermissionDecision::Allow).await;
    let complete = serde_json::to_value(allowed.await.unwrap().unwrap()).unwrap();
    assert_eq!(complete["truncated"], false);
    assert_eq!(complete["locations"].as_array().unwrap().len(), 3);
    assert!(f.host.pending_permissions().await.is_empty());
    let selected = Uuid::parse_str(complete["locations"][1]["id"].as_str().unwrap()).unwrap();
    let open = f
        .host
        .viewer_open_definition(ticket, "src/main.rs", &f.key, selected, sequence())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(open).unwrap()["file"]["content"],
        DEFINITION
    );
    assert!(f.host.pending_permissions().await.is_empty());
    let other = Uuid::parse_str(complete["locations"][2]["id"].as_str().unwrap()).unwrap();
    std::fs::write(
        &f.fixture.paths().project_config,
        "[permissions]\nread='deny'\n",
    )
    .unwrap();
    assert!(f
        .host
        .viewer_open_definition(ticket, "src/main.rs", &f.key, other, sequence())
        .await
        .is_err());
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definitions_revalidate_both_files_around_idle_approval_and_a_replaced_lookup() {
    let f = Fixture::start(true, "ask").await;
    f.define(vec![("target.rs", 1, 2, 5)]).await;
    let ticket = f.open().await;
    let first = f.definitions(ticket, sequence());
    f.approve("main", PermissionDecision::Allow).await;
    assert!(f.pending().await.target.ends_with("/src/target.rs"));
    std::fs::write(
        f.fixture.workspace_root().join("src/target.rs"),
        "new text\n🦀another function",
    )
    .unwrap();
    f.approve("target", PermissionDecision::Allow).await;
    assert_eq!(
        serde_json::to_value(first.await.unwrap().unwrap()).unwrap(),
        json!({"locations":[],"truncated":true})
    );
    let old = f.definitions(ticket, sequence());
    let old_request = f.pending().await;
    let new = f.definitions(ticket, sequence());
    assert!(old.await.unwrap().is_err());
    assert!(!f
        .host
        .reply_permission(&old_request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    f.resolved(old_request.id).await;
    f.approve("main", PermissionDecision::Allow).await;
    assert!(f.pending().await.target.ends_with("/src/target.rs"));
    std::fs::write(f.fixture.workspace_root().join("src/main.rs"), OTHER).unwrap();
    f.approve("target", PermissionDecision::Allow).await;
    assert_eq!(new.await.unwrap().unwrap_err(), CHANGED);
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locations_ipc_validates_the_operation_and_replaces_previous_selections() {
    let f = Fixture::start(true, "allow").await;
    let server = f
        .define(vec![
            ("target.rs", 1, 2, 5),
            ("main.rs", 0, 3, 8),
            ("target.rs", 1, 2, 5),
            ("target.rs", 1, 1, 4),
            ("file:///outside.rs", 0, 0, 1),
        ])
        .await;
    let ticket = f.open().await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(f.host.clone());
    let window = |name: &str| {
        WebviewWindowBuilder::new(&app, name, Default::default())
            .build()
            .unwrap()
    };
    let main = window("main");
    let other = window("settings");
    let find = "workspace_file_locations";
    let open = "open_workspace_definition";
    let args = || {
        json!({"ticket":ticket, "path":"src/main.rs","expectedWorkspace":f.key,
        "request":{"consumer":Uuid::new_v4(),"sequence":1}})
    };
    let search = |query: serde_json::Value| {
        let mut payload = args();
        payload["query"] = query;
        payload
    };
    let lookup = |kind: &str| search(json!({"kind":kind,"line":1,"column":4}));
    let follow = |id: &serde_json::Value| {
        let mut payload = args();
        payload["id"] = id.clone();
        payload
    };
    let unexpected = invoke_ipc(&main, find, lookup("private-operation")).unwrap_err();
    assert!(!unexpected.to_string().contains("private-operation"));
    assert!(unexpected
        .as_str()
        .unwrap()
        .contains("one-based line and column"));
    for invalid in [
        json!(null),
        json!(["references", 1, 4]),
        json!({"kind":"definition","line":1,"column":4}),
        json!({"kind":"hover","line":1,"column":4}),
        json!({"kind":"references","line":1,"column":4,"path":"src/target.rs"}),
        json!({"kind":"references","line":1,"column":4,"includeDeclaration":false}),
        json!({"kind":{"references":null},"line":1,"column":4}),
        json!({"kind":"implementation","line":1}),
        json!({"kind":"implementation","line":0,"column":4}),
        json!({"kind":"implementation","line":1,"column":0}),
        json!({"kind":"implementation","line":"1","column":4}),
        json!({"kind":"references","line":1,"column":4.5}),
        json!({"kind":"references","line":1,"column":4294967296_u64}),
        json!({"kind":"references","line":1,"column":SOURCE.trim_end().len()+1}),
    ] {
        assert!(
            invoke_ipc(&main, find, search(invalid.clone())).is_err(),
            "{invalid}"
        );
    }
    assert_eq!(
        invoke_ipc(&other, find, lookup("references")).unwrap_err(),
        "This command is unavailable from this window."
    );
    for key in ["path", "expectedWorkspace"] {
        let mut changed = lookup("references");
        changed[key] = json!("elsewhere");
        assert_eq!(invoke_ipc(&main, find, changed).unwrap_err(), CHANGED);
    }
    let cancelled = lookup("implementation");
    invoke_ipc(
        &main,
        "cancel_workspace_file_symbols",
        json!({"request":cancelled["request"]}),
    )
    .unwrap();
    assert!(invoke_ipc(&main, find, cancelled).is_err());
    assert_eq!(server.launches.load(Ordering::SeqCst), 0);

    let mut previous = None;
    for kind in ["implementation", "references"] {
        let result = invoke_ipc(&main, find, lookup(kind)).unwrap();
        let target = &result["locations"][0]["id"];
        let local = &result["locations"][1]["id"];
        assert!(target.is_string() && local.is_string());
        assert_ne!(target, local);
        assert_eq!(
            result,
            json!({"locations":[
            {"id":target,"path":"src/target.rs","line":2,"column":3},
            {"id":local,"path":"src/main.rs","line":1,"column":4}
        ],"truncated":true})
        );
        if let Some(id) = previous.replace(local.clone()) {
            assert!(invoke_ipc(&main, open, follow(&id)).is_err());
        }
        assert!(invoke_ipc(&other, open, follow(target)).is_err());
        let opened = invoke_ipc(&main, open, follow(target)).unwrap();
        assert_eq!(opened["file"]["path"], "src/target.rs");
        assert_eq!(opened["file"]["content"], DEFINITION);
        assert_eq!(opened["line"], 2);
        assert_eq!(opened["column"], 3);
        assert_eq!(
            invoke_ipc(&main, open, follow(target)).unwrap_err(),
            "The location changed or expired. Run the lookup again."
        );
    }
    {
        let sent = server.requests.lock().unwrap();
        let calls: Vec<_> = sent
            .iter()
            .filter(|row| row["params"]["position"].is_object())
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["method"], "textDocument/implementation");
        assert!(calls[0]["params"].get("context").is_none());
        assert_eq!(calls[1]["method"], "textDocument/references");
        assert_eq!(
            calls[1]["params"]["context"],
            json!({"includeDeclaration":true})
        );
        for call in calls {
            assert_eq!(call["params"]["position"], json!({"line":0,"character":3}));
        }
        assert_eq!(
            sent.iter()
                .filter(|row| row["method"] == "textDocument/didOpen")
                .count(),
            1
        );
        assert!(!sent.iter().any(|row| row.to_string().contains("target.rs")));
    }
    let mut old = args();
    old["line"] = json!(1);
    old["column"] = json!(4);
    invoke_ipc(&main, "workspace_file_definitions", old).unwrap();
    assert!(invoke_ipc(&main, open, follow(&previous.unwrap())).is_err());
    f.stop().await;
}

impl Fixture {
    fn locations(
        &self,
        ticket: Uuid,
        kind: &str,
        request: SearchRequest,
    ) -> tokio::task::JoinHandle<Result<DefinitionLocations, String>> {
        let host = self.host.clone();
        let key = self.key.clone();
        let query = serde_json::from_value(json!({"kind":kind,"line":1,"column":4})).unwrap();
        tokio::spawn(async move {
            host.viewer_locations(ticket, "src/main.rs", &key, query, request)
                .await
        })
    }

    async fn decide_location(&self, file: &str, description: &str, decision: PermissionDecision) {
        let request = self.pending().await;
        assert_eq!(request.action, PermissionAction::Read);
        assert_eq!(request.target, format!("{}/src/{file}.rs", self.key));
        assert_eq!(request.description.as_deref(), Some(description));
        assert!(self
            .host
            .reply_permission(&request.id.to_string(), decision)
            .await
            .unwrap());
        self.resolved(request.id).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locations_require_distinct_source_and_target_consent_and_cancel_stale_lookups() {
    let f = Fixture::start(true, "ask").await;
    let server = f.define(vec![("target.rs", 1, 2, 5)]).await;
    let ticket = f.open().await;
    let implementation = "Send the displayed source to its configured local language server to find implementations.";
    let references =
        "Send the displayed source to its configured local language server to find references.";
    for (kind, source, target, denied) in [
        (
            "implementation",
            implementation,
            "Read a local implementation returned by the configured language server.",
            "Reading the source for an implementation lookup was not approved.",
        ),
        (
            "references",
            references,
            "Read a local reference returned by the configured language server.",
            "Reading the source for a reference lookup was not approved.",
        ),
    ] {
        let before = server.requests.lock().unwrap().len();
        let rejected = f.locations(ticket, kind, sequence());
        f.decide_location("main", source, PermissionDecision::Deny)
            .await;
        assert_eq!(rejected.await.unwrap().unwrap_err(), denied);
        assert_eq!(server.requests.lock().unwrap().len(), before);
        let hidden = f.locations(ticket, kind, sequence());
        f.decide_location("main", source, PermissionDecision::Allow)
            .await;
        f.decide_location("target", target, PermissionDecision::Deny)
            .await;
        assert_eq!(
            serde_json::to_value(hidden.await.unwrap().unwrap()).unwrap(),
            json!({"locations":[],"truncated":true})
        );
    }

    let first = f.locations(ticket, "implementation", sequence());
    f.decide_location("main", implementation, PermissionDecision::Allow)
        .await;
    let retired = f.pending().await;
    assert!(retired.target.ends_with("/src/target.rs"));
    let request = sequence();
    let replacement = f.locations(ticket, "references", request);
    assert!(first.await.unwrap().is_err());
    assert!(!f
        .host
        .reply_permission(&retired.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    f.resolved(retired.id).await;
    f.decide_location("main", references, PermissionDecision::Allow)
        .await;
    let pending = f.pending().await;
    assert!(pending.target.ends_with("/src/target.rs"));
    f.host.outline_requests.cancel("main", request).unwrap();
    assert!(replacement.await.unwrap().is_err());
    assert!(!f
        .host
        .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    f.resolved(pending.id).await;
    assert!(f.host.pending_permissions().await.is_empty());
    f.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn references_recheck_both_revisions_and_issue_tickets_only_for_supported_targets() {
    let f = Fixture::start(true, "allow").await;
    let src = f.fixture.workspace_root().join("src");
    std::fs::write(src.join("notes.unknown"), OTHER).unwrap();
    f.define(vec![
        ("target.rs", 1, 2, 5),
        ("main.rs", 0, 3, 8),
        ("notes.unknown", 0, 0, 2),
    ])
    .await;
    let ticket = f.open().await;
    let result = serde_json::to_value(
        f.locations(ticket, "references", sequence())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["locations"].as_array().unwrap().len(), 3);
    let open = |index: usize| {
        let id = serde_json::from_value(result["locations"][index]["id"].clone()).unwrap();
        f.host
            .viewer_open_definition(ticket, "src/main.rs", &f.key, id, sequence())
    };
    let unconfigured = serde_json::to_value(open(2).await.unwrap()).unwrap();
    assert_eq!(unconfigured["file"]["content"], OTHER);
    assert_eq!(unconfigured["file"]["path"], "src/notes.unknown");
    assert!(unconfigured["file"].get("outline_ticket").is_none());
    std::fs::write(src.join("target.rs"), OTHER).unwrap();
    assert_eq!(
        open(0).await.unwrap_err(),
        "The location changed or expired. Run the lookup again."
    );
    std::fs::write(src.join("main.rs"), OTHER).unwrap();
    assert_eq!(open(1).await.unwrap_err(), CHANGED);
    f.stop().await;
}
