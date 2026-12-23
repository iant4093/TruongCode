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
    calls: Arc<AtomicUsize>,
}

impl LspTransport for Server {
    fn connect(&self, language: Language, _: &LspServerConfig) -> io::Result<LspConnection> {
        assert_eq!(language, Language::Rust);
        self.starts.fetch_add(1, Ordering::SeqCst);
        let block = self.block_during_request.load(Ordering::SeqCst);
        let blocked = self.blocked.clone();
        let calls = self.calls.clone();
        let (client, peer) = tokio::io::duplex(8192);
        tokio::spawn(async move {
            let mut server = BufReader::new(peer);
            let mut directory: Option<String> = None;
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
                        json!({"capabilities":{"textDocumentSync":1,"documentSymbolProvider":true,"workspaceSymbolProvider":{},"callHierarchyProvider":{},
                        "implementationProvider":{}, "definitionProvider":true, "referencesProvider":true, "hoverProvider":true}})
                    }
                    "initialized" => continue,
                    "textDocument/prepareCallHierarchy" => {
                        let base = directory.as_deref().unwrap();
                        let params = &message["params"];
                        assert_eq!(params["textDocument"]["uri"], format!("{base}main.rs"));
                        let decl = match params["position"]["character"].as_u64().unwrap() {
                            3 => "lib%20file.rs",
                            4 => "denied.rs",
                            5 => "private/sensitive.rs",
                            6 => "../outside.rs",
                            7 => "main.rs",
                            8 => "empty",
                            9 => "too long",
                            _ => panic!("invalid position"),
                        };
                        let range = json!({"start":{"line":0,"character":0},"end":{"line":0,"character":12}});
                        let name = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":7}});
                        let mut row = json!({"name":"selected","kind":12,"uri":format!("{base}{decl}"),"range":range,"selectionRange":name,
                            "data":{"scope":"opaque-id"},"command":"never","detail":"do not show"});
                        if decl == "empty" {
                            Value::Null
                        } else if decl == "too long" {
                            row["data"] = json!("x".repeat(70_000));
                            json!([row])
                        } else {
                            json!([row])
                        }
                    }
                    method @ ("callHierarchy/incomingCalls" | "callHierarchy/outgoingCalls") => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let item = &message["params"]["item"];
                        assert_eq!(item["data"], json!({"scope":"opaque-id"}));
                        assert_eq!(item["name"], "selected");
                        assert_eq!(item["detail"], "do not show");
                        assert!(item.get("command").is_none());
                        let base = directory.as_deref().unwrap();
                        let site = json!({"start":{"line":0,"character":8},"end":{"line":0,"character":10}});
                        let bad = json!({"start":{"line":0,"character":11},"end":{"line":0,"character":13}});
                        let mut callee = item.clone();
                        callee["name"] = json!("other");
                        callee["uri"] = json!(format!("{base}main.rs"));
                        let mut denied = callee.clone();
                        denied["uri"] = json!(format!("{base}denied.rs"));
                        if method == "callHierarchy/incomingCalls" {
                            json!([{"from":callee,"fromRanges":[site,bad]},{"from":denied,"fromRanges":[]}])
                        } else {
                            json!([{"to":callee,"fromRanges":[site]}])
                        }
                    }
                    "workspace/symbol" => {
                        let query = message["params"]["query"].as_str().unwrap();
                        assert_eq!(message["params"], json!({"query":query}));
                        assert!(matches!(query, "" | "🦀 util"));
                        let base = directory.as_deref().unwrap();
                        let range = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":7}});
                        let library = format!("{base}lib%20file.rs");
                        let good = json!({"name":"main","kind":12,"location":{"uri":library,"range":range},"containerName":"omit","data":{"id":"private"}});
                        json!([
                            {"name":"hidden","kind":1,"location":{"uri":format!("{base}private/sensitive.rs"),"range":range}},
                            {"name":"invalid","kind":27,"location":{"uri":library,"range":range}},
                            {"name":"no range","kind":12,"location":{"uri":library}},
                            {"name":"unsafe\nname","kind":12,"location":{"uri":library,"range":range}},
                            {"name":"denied","kind":1,"location":{"uri":format!("{base}denied.rs"),"range":range}},
                            good,good,
                            {"name":"alias","kind":13,"location":{"uri":library,"range":range}},
                            {"name":"current","kind":12,"location":{"uri":format!("{base}main.rs"),"range":range}}
                        ])
                    }
                    "textDocument/didOpen" => {
                        directory = Some(
                            message["params"]["textDocument"]["uri"]
                                .as_str()
                                .unwrap()
                                .strip_suffix("main.rs")
                                .unwrap()
                                .to_owned(),
                        );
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
                    method @ ("textDocument/definition"
                    | "textDocument/implementation"
                    | "textDocument/references"
                    | "textDocument/hover") => {
                        let params = &message["params"];
                        assert_eq!(params["position"], json!({"line":0,"character":3}));
                        let uri = params["textDocument"]["uri"].as_str().unwrap();
                        let directory = uri.strip_suffix("main.rs").unwrap();
                        let range = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":7}});
                        if method == "textDocument/hover" {
                            json!({"contents":[{"language":"rust","value":"fn main()"},"Normal text\n[link](command:secret)\r\n\u{0}"],"range":range})
                        } else if method == "textDocument/definition" {
                            json!({"uri":format!("{directory}lib%20file.rs"),"range":range})
                        } else if method == "textDocument/implementation" {
                            json!([
                                {"targetUri":format!("{directory}lib%20file.rs"),"targetSelectionRange":range,"targetRange":range,"originSelectionRange":range},
                                {"targetUri":uri,"targetSelectionRange":range,"targetRange":range,"originSelectionRange": {"start":{"line":1,"character":1},"end":{"line":2,"character":1}}},
                                {"targetUri":"https://example.org/never","targetRange":range,"targetSelectionRange":range}
                            ])
                        } else {
                            assert_eq!(params["context"], json!({"includeDeclaration":true}));
                            json!([
                                {"uri":uri,"range":range},
                                {"uri":format!("{directory}private/sensitive.rs"),"range":range},
                                {"uri":format!("{directory}denied.rs"),"range":range},
                                {"uri":format!("{directory}lib%20file.rs"),"range":range},
                                {"uri":format!("{directory}lib%20file.rs"),"range":range},
                                {"uri":format!("{directory}lib%20file.rs"),"range":{"start":{"line":1,"character":1},"end":{"line":1,"character":3}}},
                                {"uri":format!("{directory}.hidden.rs"),"range":range},
                                {"uri":format!("{directory}alias.rs"),"range":range},
                                {"uri":"file:///outside.rs","range":range},
                                {"uri":"file://remote/invalid","range":range},
                                {"uri":format!("{directory}../main.rs"),"range":range}
                            ])
                        }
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
        let denied = request.target.ends_with("/denied.rs");
        self.targets.lock().unwrap().push(request.target);
        Ok(if !denied && self.allowed.load(Ordering::SeqCst) {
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

fn position(operation: &str) -> Value {
    json!({"filePath":"main.rs","operation":operation,"line":1,"character":4})
}

fn write_destinations(f: &Fixture) {
    let root = &f.ctx.working_dir;
    std::fs::create_dir(root.join("private")).unwrap();
    for name in [
        "private/sensitive.rs",
        "denied.rs",
        ".hidden.rs",
        "lib file.rs",
    ] {
        std::fs::write(root.join(name), "fn main() {}\n🦀x").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("private/sensitive.rs", root.join("alias.rs")).unwrap();
}

#[tokio::test]
async fn position_navigation_authorizes_exact_destinations_and_projects_only_safe_results() {
    let f = setup(None);
    write_destinations(&f);
    let main = json!({"path":"src/main.rs","line":1,"column":4,"end_line":1,"end_column":8});
    let library = json!({"path":"src/lib file.rs","line":1,"column":4,"end_line":1,"end_column":8});
    for (operation, truncated, expected, files) in [
        (
            "goToDefinition",
            false,
            json!([library]),
            vec!["main.rs", "lib file.rs"],
        ),
        (
            "goToImplementation",
            true,
            json!([library]),
            vec!["main.rs", "lib file.rs"],
        ),
        (
            "findReferences",
            true,
            json!([main, library]),
            vec!["main.rs", "denied.rs", "lib file.rs"],
        ),
    ] {
        f.review.targets.lock().unwrap().clear();
        let out = f.tool.execute(position(operation), &f.ctx).await.unwrap();
        let data: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(data, json!({"locations":expected, "truncated":truncated}));
        assert_eq!(out.truncated, truncated);
        let requested = files
            .iter()
            .map(|file| opencode_core::normalize_path(&f.ctx.working_dir.join(file)))
            .collect::<Vec<_>>();
        assert_eq!(f.review.targets.lock().unwrap().as_slice(), requested);
    }
    let out = f.tool.execute(position("hover"), &f.ctx).await.unwrap();
    let data: Value = serde_json::from_str(&out.content).unwrap();
    assert_eq!(
        data,
        json!({"text":"fn main()\nNormal text","truncated":true})
    );
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 1);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn cursor_coordinates_are_required_and_approval_cannot_outlive_the_original_source() {
    let f = setup(Some(|path| {
        if path.ends_with("lib file.rs") {
            std::fs::write(Path::new(path).with_file_name("main.rs"), "fn next() {}").unwrap();
        }
    }));
    write_destinations(&f);
    for invalid in [
        json!({"operation":"goToDefinition","filePath":"main.rs","line":1}),
        json!({"operation":"hover","filePath":"main.rs","character":1}),
    ] {
        assert!(matches!(
            f.tool.execute(invalid, &f.ctx).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    assert!(f.review.targets.lock().unwrap().is_empty());
    let mut invalid = position("goToDefinition");
    invalid["character"] = json!(200);
    assert_eq!(
        f.tool.execute(invalid, &f.ctx).await.unwrap_err(),
        ToolError::Other(NavigationError::Position.to_string())
    );
    let stale = f
        .tool
        .execute(position("goToDefinition"), &f.ctx)
        .await
        .unwrap_err();
    assert_eq!(
        stale,
        ToolError::Other(NavigationError::Changed.to_string())
    );
    f.manager.shutdown().await;
}

#[test]
fn long_quoted_location_rows_are_trimmed_before_json_spillover() {
    let long = json!({"path":"\"".repeat(3900),"line":1,"column":3,"end_line":1,"end_column":4});
    let mut rows = vec![long.clone(); 128];
    let mut truncated = false;
    fit_rows(&mut rows, &mut truncated).unwrap();
    assert!(truncated && !rows.is_empty());
    let output =
        format_result(&json!({"locations":rows,"truncated":truncated}), truncated).unwrap();
    assert!(output.truncated);
    assert!(output.content.len() <= opencode_core::agent::MAX_TOOL_OUTPUT_BYTES);
    let parsed: Value = serde_json::from_str(&output.content).unwrap();
    assert_eq!(parsed["locations"][0], long);
}

#[tokio::test]
async fn workspace_symbols_accept_optional_queries_and_return_only_approved_named_ranges() {
    let f = setup(None);
    write_destinations(&f);
    for query in [None, Some(""), Some("🦀 util")] {
        let mut input = json!({"operation":"workspaceSymbol","filePath":"main.rs"});
        if let Some(query) = query {
            input["query"] = json!(query);
        }
        f.review.targets.lock().unwrap().clear();
        let out = f.tool.execute(input, &f.ctx).await.unwrap();
        assert!(out.truncated);
        assert_eq!(
            serde_json::from_str::<Value>(&out.content).unwrap(),
            json!({"truncated":true,"locations":[
                {"name":"main","kind":"function","path":"src/lib file.rs","line":1,"column":4,"end_line":1,"end_column":8},
                {"name":"alias","kind":"variable","path":"src/lib file.rs","line":1,"column":4,"end_line":1,"end_column":8},
                {"name":"current","kind":"function","path":"src/main.rs","line":1,"column":4,"end_line":1,"end_column":8}
            ]})
        );
        let expected = ["main.rs", "denied.rs", "lib file.rs"]
            .map(|name| opencode_core::normalize_path(&f.ctx.working_dir.join(name)));
        assert_eq!(f.review.targets.lock().unwrap().as_slice(), expected);
    }
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 1);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn invalid_workspace_queries_do_not_activate_the_server_or_request_permission() {
    let f = setup(None);
    for (operation, query) in [
        ("documentSymbol", "one"),
        ("workspaceSymbol", "x\t"),
        ("workspaceSymbol", "x\u{202e}"),
        ("workspaceSymbol", &"🦀".repeat(129)),
    ] {
        let mut args = position(operation);
        args["query"] = json!(query);
        assert_eq!(
            f.tool.execute(args, &f.ctx).await.unwrap_err(),
            ToolError::InvalidArguments(NavigationError::Query.to_string())
        );
    }
    assert!(f.review.targets.lock().unwrap().is_empty());
    assert_eq!(f.server.starts.load(Ordering::SeqCst), 0);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn call_hierarchy_keeps_tokens_private_and_checks_sites_in_the_callers_file() {
    let f = setup(None);
    write_destinations(&f);
    let prepared = f
        .tool
        .execute(position("prepareCallHierarchy"), &f.ctx)
        .await
        .unwrap();
    let declared = json!({"name":"selected","kind":"function","path":"src/lib file.rs","line":1,"column":4,"end_line":1,"end_column":8});
    assert_eq!(
        serde_json::from_str::<Value>(&prepared.content).unwrap(),
        json!({"locations":[declared],"truncated":false})
    );
    assert_eq!(f.server.calls.load(Ordering::SeqCst), 0);
    for (operation, caller, truncated) in [
        ("incomingCalls", "src/main.rs", true),
        ("outgoingCalls", "src/lib file.rs", false),
    ] {
        f.review.targets.lock().unwrap().clear();
        let out = f.tool.execute(position(operation), &f.ctx).await.unwrap();
        let rows: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(
            rows,
            json!({"locations":[{
            "name":"other","kind":"function","path":"src/main.rs","line":1,"column":4,"end_line":1,"end_column":8,
            "caller_path":caller,"calls":[{"line":1,"column":9,"end_line":1,"end_column":11}]
        }],"truncated":truncated})
        );
        assert_eq!(out.truncated, truncated);
        let requested = f.review.targets.lock().unwrap();
        assert!(requested[0].ends_with("/main.rs"));
        assert!(requested[1].ends_with("/lib file.rs"));
        if truncated {
            assert!(requested[2].ends_with("/denied.rs"));
        }
        assert_eq!(requested.len(), if truncated { 3 } else { 2 });
    }
    assert_eq!(f.server.calls.load(Ordering::SeqCst), 2);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn rejected_or_unavailable_call_items_never_start_a_second_request() {
    let f = setup(None);
    write_destinations(&f);
    for column in [5, 6, 7, 9] {
        let mut input = position("incomingCalls");
        input["character"] = json!(column);
        let out = f.tool.execute(input, &f.ctx).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&out.content).unwrap(),
            json!({"locations":[],"truncated":column!=9})
        );
    }
    let mut input = position("outgoingCalls");
    input["character"] = json!(10);
    assert_eq!(
        f.tool.execute(input, &f.ctx).await.unwrap_err(),
        ToolError::Other(NavigationError::Invalid.to_string())
    );
    assert_eq!(f.server.calls.load(Ordering::SeqCst), 0);
    f.manager.shutdown().await;
}

#[tokio::test]
async fn a_changed_query_during_call_approval_never_echoes_the_opaque_identifier() {
    let f = setup(Some(|path| {
        if path.ends_with("lib file.rs") {
            std::fs::write(Path::new(path).with_file_name("main.rs"), "fn next() {}").unwrap();
        }
    }));
    write_destinations(&f);
    let err = f
        .tool
        .execute(position("outgoingCalls"), &f.ctx)
        .await
        .unwrap_err();
    assert_eq!(err, ToolError::Other(NavigationError::Changed.to_string()));
    assert_eq!(f.server.calls.load(Ordering::SeqCst), 0);
    f.manager.shutdown().await;
}
