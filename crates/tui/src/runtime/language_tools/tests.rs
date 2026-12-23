use super::*;
use opencode_core::{
    agent::{NoopFileTracker, NoopSnapshotManager},
    AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
    PermissionRequester,
};
use opencode_integrations::lsp::{
    Language, LspConfig, LspConnection, LspServerConfig, LspTransport,
};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

#[derive(Default)]
struct Server {
    starts: AtomicUsize,
    blocked: Arc<AtomicBool>,
    block_during_request: AtomicBool,
}

impl LspTransport for Server {
    fn connect(&self, language: Language, _: &LspServerConfig) -> io::Result<LspConnection> {
        assert_eq!(language, Language::Rust);
        self.starts.fetch_add(1, Ordering::SeqCst);
        let block = self.block_during_request.load(Ordering::SeqCst);
        let blocked = self.blocked.clone();
        let (client, peer) = tokio::io::duplex(8192);
        tokio::spawn(async move {
            let mut server = BufReader::new(peer);
            loop {
                let mut header = String::new();
                if server.read_line(&mut header).await.unwrap() == 0 {
                    return;
                }
                let size: usize = header
                    .strip_prefix("Content-Length: ")
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let mut body = vec![0; size + 2];
                server.read_exact(&mut body).await.unwrap();
                let message: Value = serde_json::from_slice(&body[2..]).unwrap();
                let result = match message["method"].as_str().unwrap() {
                    "initialize" => {
                        json!({"capabilities":{"textDocumentSync":1,"documentSymbolProvider":true}})
                    }
                    "initialized" => continue,
                    "textDocument/didOpen" => {
                        assert_eq!(message["params"]["textDocument"]["text"], "fn main() {}");
                        continue;
                    }
                    "textDocument/documentSymbol" => {
                        if block {
                            blocked.store(true, Ordering::SeqCst);
                        }
                        let range = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":7}});
                        json!([
                            {"kind":12,"name":"main","range":range,"selectionRange":range,"detail":"private-server-output"},
                            {"kind":12,"name":"other","location":{"uri":"file:///secret.rs","range":range}}
                        ])
                    }
                    "shutdown" => Value::Null,
                    "exit" => return,
                    other => panic!("unexpected LSP method {other}"),
                };
                let bytes = serde_json::to_vec(
                    &json!({"jsonrpc":"2.0","id":message["id"],"result":result}),
                )
                .unwrap();
                let out = server.get_mut();
                out.write_all(format!("Content-Length: {}\r\n\r\n", bytes.len()).as_bytes())
                    .await
                    .unwrap();
                out.write_all(&bytes).await.unwrap();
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

struct Review {
    allowed: AtomicBool,
    blocked: Arc<AtomicBool>,
    targets: Mutex<Vec<String>>,
    at_review: Option<fn(&str)>,
}

#[async_trait]
impl PermissionRequester for Review {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Read);
        if let Some(commit) = self.at_review {
            commit(&request.target);
        }
        self.targets.lock().unwrap().push(request.target);
        Ok(if self.allowed.load(Ordering::SeqCst) {
            PermissionDecision::Allow
        } else {
            PermissionDecision::Deny
        })
    }

    fn is_explicitly_denied(&self, _: PermissionAction, target: &str) -> bool {
        target.ends_with("/private") || self.blocked.load(Ordering::SeqCst)
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    ctx: ToolContext,
    server: Arc<Server>,
    review: Arc<Review>,
    manager: Arc<LspManager>,
    tool: Arc<dyn Tool>,
}

fn setup(at_review: Option<fn(&str)>) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = super::super::canonicalize_workspace(temp.path()).unwrap();
    let dir = root.join("src");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("main.rs"), "fn main() {}").unwrap();
    let server = Arc::new(Server::default());
    let mut config = LspConfig::default().with_root(&root);
    assert!(tool(&Arc::new(LspManager::with_transport(
        config.clone(),
        server.clone()
    )))
    .is_none());
    config.navigation_enabled = true;
    let manager = Arc::new(LspManager::with_transport(config, server.clone()));
    let tool = tool(&manager).unwrap();
    let review = Arc::new(Review {
        allowed: AtomicBool::new(true),
        blocked: server.blocked.clone(),
        targets: Mutex::default(),
        at_review,
    });
    let ctx = ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "outline-test".to_string(),
        workspace_root: root,
        working_dir: dir,
        agent_mode: AgentMode::Explore,
        cancel: Default::default(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: review.clone(),
        events: EventBus::default(),
    };
    Fixture {
        _temp: temp,
        ctx,
        server,
        review,
        manager,
        tool,
    }
}

fn args(path: &str) -> Value {
    json!({"operation":"documentSymbol","filePath":path})
}

#[tokio::test]
async fn approved_navigation_is_read_only_bounded_and_scoped_to_the_session_directory() {
    let f = setup(None);
    assert!(f.tool.is_read_only());
    assert_eq!(f.tool.permission_action(), Some(PermissionAction::Read));
    assert_eq!(f.tool.definition().name, "lsp");
    let mut input = args("main.rs");
    input["line"] = json!(1);
    input["character"] = json!(4);
    let out = f.tool.execute(input, &f.ctx).await.unwrap();
    assert!(out.truncated);
    let body: Value = serde_json::from_str(&out.content).unwrap();
    assert_eq!(
        body,
        json!({"symbols":[{"name":"main","depth":0,"line":1,"column":4,"end_line":1,"kind":"function"}],"truncated":true})
    );
    assert_eq!(
        f.review.targets.lock().unwrap().as_slice(),
        [opencode_core::normalize_path(
            &f.ctx.working_dir.join("main.rs")
        )]
    );
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 1);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn invalid_private_denied_and_cancelled_inputs_do_not_start_a_server() {
    let f = setup(None);
    for invalid in [
        json!(["documentSymbol", "main.rs", 1, 1]),
        json!({"operation":"documentSymbol","filePath":"main.rs","command":"do not run"}),
        json!({"operation":"documentSymbol","filePath":"main.rs","line":0}),
        json!({"operation":"other","filePath":"main.rs"}),
    ] {
        assert!(matches!(
            f.tool.execute(invalid, &f.ctx).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    for path in [
        "../../outside.rs",
        "https://example.org/main.rs",
        "file:///main.rs",
        ".hidden.rs",
        ".git/main.rs",
        "test.env.rs",
        "foo\u{202e}.rs",
        "foo./main.rs",
        "credentials.rs",
        "a\nb.rs",
        "",
    ] {
        assert!(f.tool.execute(args(path), &f.ctx).await.is_err(), "{path}");
    }
    assert!(f.review.targets.lock().unwrap().is_empty());
    assert!(matches!(
        f.tool.execute(args("private/denied.rs"), &f.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    f.review.allowed.store(false, Ordering::SeqCst);
    assert!(matches!(
        f.tool.execute(args("main.rs"), &f.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    f.review.allowed.store(true, Ordering::SeqCst);
    f.ctx.cancel.cancel();
    assert_eq!(
        f.tool.execute(args("main.rs"), &f.ctx).await.unwrap_err(),
        ToolError::Cancelled
    );
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 0);
    assert_eq!(f.review.targets.lock().unwrap().len(), 2);
    f.manager.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn aliases_cannot_reveal_protected_or_retargeted_sources() {
    let f = setup(Some(|path| {
        std::fs::remove_file(path).unwrap();
        std::os::unix::fs::symlink("other.rs", path).unwrap();
    }));
    let dir = &f.ctx.working_dir;
    std::fs::write(dir.join(".hidden.rs"), "private").unwrap();
    std::fs::write(dir.join("other.rs"), "different").unwrap();
    std::os::unix::fs::symlink(".hidden.rs", dir.join("alias.rs")).unwrap();
    assert!(f.tool.execute(args("alias.rs"), &f.ctx).await.is_err());
    assert!(f.review.targets.lock().unwrap().is_empty());
    assert!(f.tool.execute(args("main.rs"), &f.ctx).await.is_err());
    assert_eq!(f.review.targets.lock().unwrap().len(), 1);
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 0);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn a_new_denial_before_the_reply_discards_the_entire_outline() {
    let f = setup(None);
    f.server.block_during_request.store(true, Ordering::SeqCst);
    assert!(matches!(
        f.tool.execute(args("main.rs"), &f.ctx).await,
        Err(ToolError::InvalidInput(_))
    ));
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 1);
    f.manager.shutdown().await;
}
