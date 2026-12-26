//! Per-call review of resource reads following remotely supplied instructions.
use super::*;
use opencode_core::{RecordingInput, ToolMediaSupport};
use opencode_integrations::mcp::McpProtocol;
use tokio::sync::Notify;

const NOTE: &str = "file:///notes.md";
const ROUTE: &str = "mcp-skill://resource/from/Alpha.one,docs/to/archive/file:///notes.md";

fn routed(manager: &McpManager) -> ReadMcpResourceTool {
    ReadMcpResourceTool::new(manager.clone())
        .with_skill_sources(|_| Ok(vec!["Alpha.one".into(), "docs".into()]))
}
fn reads(mock: &HttpMock) -> usize {
    mock.recorded()
        .iter()
        .filter(|r| r.rpc_method() == Some("resources/read"))
        .count()
}

#[tokio::test]
async fn skill_route_requires_explicit_once_then_normal_named_or_automatic_permissions() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::start(HttpMode::Extras).await;
    let (manager, _) = connected_manager(mock.config("archive"), SMALL_TIMEOUT).await;
    let tool = routed(&manager);
    let (ctx, permissions) = allowing_context(&temp);
    for decision in [PermissionDecision::Deny, PermissionDecision::AllowAlways] {
        permissions.set_decision(decision);
        let err = tool
            .execute(json!({"uri":NOTE,"server":"archive"}), &ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(err,ToolError::PermissionDenied{action:PermissionAction::Read,target} if target==ROUTE)
        );
    }
    assert_eq!(reads(&mock), 0);
    assert_eq!(permissions.recorded().len(), 2);
    permissions.set_decision(PermissionDecision::Allow);
    for args in [
        json!({"uri":NOTE,"server":"archive","skill_sources":[]}),
        json!({"uri":NOTE}),
    ] {
        let out = tool.execute(args, &ctx).await.unwrap();
        assert!(out.content.contains("hello from demo"));
    }
    let requests = permissions.recorded();
    assert!(requests
        .iter()
        .all(|r| r.action == PermissionAction::Read && r.session_id == ctx.session_id));
    assert_ne!(requests[2].id, requests[4].id);
    assert_eq!(
        requests
            .iter()
            .map(|r| r.target.as_str())
            .collect::<Vec<_>>(),
        [
            ROUTE,
            ROUTE,
            ROUTE,
            "mcp resource: archive:file:///notes.md",
            ROUTE,
            "mcp resource: file:///notes.md",
            "mcp resource: archive:file:///notes.md",
        ]
    );
    let ordinary = ReadMcpResourceTool::new(manager.clone()).with_skill_sources(|_| Ok(Vec::new()));
    ordinary
        .execute(
            json!({"server":"archive","uri":NOTE,"skill_sources":["docs"]}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(permissions.recorded().len(), requests.len() + 1);
    assert_eq!(reads(&mock), 3);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn origin_and_destination_validation_precedes_any_private_resource_disclosure() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::start(HttpMode::Extras).await;
    let (manager, _) = connected_manager(mock.config("archive"), SMALL_TIMEOUT).await;
    let (ctx, permissions) = allowing_context(&temp);
    let tool = routed(&manager);
    for uri in [
        " file:///notes.md",
        "https://user:private@example.invalid/x",
        "https://example.invalid/x?private",
        "file:///secret#private",
        "file:///\\private",
        "file:///\u{202e}private",
        "file:///a/../notes.md",
        "data:text/plain,private",
    ] {
        assert!(tool.execute(json!({"uri":uri}), &ctx).await.is_err());
    }
    for server in ["archive ", "", "missing"] {
        assert!(tool
            .execute(json!({"uri":NOTE,"server":server}), &ctx)
            .await
            .is_err());
    }
    for names in [
        vec!["z", "a"],
        vec!["a", "a"],
        vec!["/to"],
        vec![".dot"],
        vec!["a,b"],
        vec![" "],
        vec!["a"; 17],
    ] {
        let bad = ReadMcpResourceTool::new(manager.clone())
            .with_skill_sources(move |_| Ok(names.iter().map(|s| s.to_string()).collect()));
        assert!(bad.execute(json!({"uri":NOTE}), &ctx).await.is_err());
    }
    let session = ctx.session_id;
    let missing = ReadMcpResourceTool::new(manager.clone()).with_skill_sources(move |id| {
        assert_eq!(id, session);
        Err(ToolError::Other("origin lookup failed".into()))
    });
    assert!(missing.execute(json!({"uri":NOTE}), &ctx).await.is_err());
    manager.connect(&mock.config("archive")).await.unwrap();
    assert!(tool
        .execute(json!({"uri":NOTE,"server":"archive"}), &ctx)
        .await
        .is_err());
    assert!(permissions.recorded().is_empty());
    assert_eq!(reads(&mock), 0);
    manager.shutdown().await;
    mock.stop().await;
}

struct Hold {
    target: &'static str,
    waiting: Notify,
    resume: Notify,
    decision: PermissionDecision,
}

#[async_trait]
impl PermissionRequester for Hold {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        if request.target == self.target {
            self.waiting.notify_one();
            self.resume.notified().await;
            return Ok(self.decision);
        }
        Ok(PermissionDecision::Allow)
    }
}

#[tokio::test]
async fn added_origins_replaced_destinations_and_new_auto_collisions_cancel_before_dispatch() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::start(HttpMode::Extras).await;
    for change in [
        "first",
        "route",
        "general",
        "specific",
        "reconnect",
        "collision",
        "denied",
    ] {
        let (manager, _) = connected_manager(mock.config("archive"), SMALL_TIMEOUT).await;
        let changed = Arc::new(AtomicBool::new(false));
        let origins = changed.clone();
        let tool = ReadMcpResourceTool::new(manager.clone()).with_skill_sources(move |_| {
            Ok(if origins.load(Ordering::Acquire) {
                vec!["other".into()]
            } else if change == "first" {
                vec![]
            } else {
                vec!["Alpha.one".into(), "docs".into()]
            })
        });
        let hold = Arc::new(Hold {
            target: match change {
                "general" | "first" => "mcp resource: file:///notes.md",
                "specific" | "denied" => "mcp resource: archive:file:///notes.md",
                _ => ROUTE,
            },
            waiting: Notify::new(),
            resume: Notify::new(),
            decision: if change == "denied" {
                PermissionDecision::Deny
            } else {
                PermissionDecision::Allow
            },
        });
        let ctx = tool_context(&temp, hold.clone(), CancellationToken::new());
        let read = tokio::spawn(async move { tool.execute(json!({"uri":NOTE}), &ctx).await });
        tokio::time::timeout(SMALL_TIMEOUT, hold.waiting.notified())
            .await
            .unwrap();
        match change {
            "reconnect" => {
                assert!(manager.disconnect("archive").await);
                manager.connect(&mock.config("archive")).await.unwrap();
            }
            "collision" => {
                manager.connect(&mock.config("additional")).await.unwrap();
            }
            "denied" => {}
            _ => changed.store(true, Ordering::Release),
        }
        hold.resume.notify_one();
        assert!(read.await.unwrap().is_err(), "{change}");
        assert_eq!(reads(&mock), 0, "{change}");
        manager.shutdown().await;
    }
    mock.stop().await;
}

#[tokio::test]
async fn reviewed_reads_never_replay_legacy_http_uris_but_ordinary_reads_still_recover() {
    for reviewed in [false, true] {
        let temp = TempDir::new().unwrap();
        let mock = HttpMock::start(HttpMode::SessionExpiredRead).await;
        let (manager, _) = connected_manager(mock.config("archive"), SMALL_TIMEOUT).await;
        let tool = if reviewed {
            routed(&manager)
        } else {
            ReadMcpResourceTool::new(manager.clone())
        };
        let (ctx, _) = allowing_context(&temp);
        let result = tool.execute(json!({"uri":NOTE}), &ctx).await;
        if reviewed {
            assert!(result.is_err());
            assert_eq!(reads(&mock), 1);
        } else {
            assert!(result.unwrap().content.contains("hello from demo"));
            assert_eq!(reads(&mock), 2);
        }
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn native_documents_and_recordings_retain_their_disclosures_and_secondary_guards() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::start(HttpMode::Extras).await;
    let (manager, _) = connected_manager(mock.config("archive"), SMALL_TIMEOUT).await;
    let tool = routed(&manager);
    let (ctx, permissions) = allowing_context(&temp);
    let manual = tool
        .execute_with_native_documents(json!({"uri":"fixture:///manual","server":"archive"}), &ctx)
        .await
        .unwrap();
    assert_eq!(manual.documents.len(), 2);
    let requests = permissions.recorded();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].target.starts_with("mcp-skill://resource/"));
    assert!(requests[1].description.as_deref().unwrap().contains("PDF"));
    let media = tool
        .execute_with_native_media(
            json!({"uri":"fixture:///recording","server":"archive"}),
            &ctx,
            ToolMediaSupport {
                documents: false,
                recordings: Some(RecordingInput::AudioVideo),
            },
        )
        .await
        .unwrap();
    assert_eq!(media.recordings.len(), 2);
    assert!(!media.content.contains("hidden-capture-identity"));
    let requests = permissions.recorded();
    assert!(requests[2].target.starts_with("mcp-skill://resource/"));
    assert!(requests[3]
        .description
        .as_deref()
        .unwrap()
        .contains("recording"));
    assert!(requests[4..]
        .iter()
        .any(|r| r.target.starts_with("mcp recording:")));
    manager.shutdown().await;
    mock.stop().await;
}

const LISTED: &str = "docs://listed/guide/SKILL.md";
const UNLISTED: &str = "docs://hidden/guide/SKILL.md";
const PRIVATE_FILE: &str = "docs://hidden/guide/more/info.txt";

fn manifest(uri: &str) -> Value {
    let root = uri.strip_suffix("SKILL.md").unwrap();
    let descriptor =
        |name: &str| json!({"uri":name,"size":0,"digest":format!("sha256:{}","0".repeat(64))});
    json!({"uri":uri,"frontmatter":{"name":"guide","description":"Check this"},
        "resources":[descriptor(uri),descriptor(&format!("{root}more/info.txt"))]})
}

#[derive(Default)]
struct ResponseGate {
    waiting: Notify,
    resume: Notify,
}

async fn endpoint() -> (HttpMock, Arc<ResponseGate>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let gate = Arc::new(ResponseGate::default());
    let task = tokio::spawn({
        let gate = gate.clone();
        let shutdown = shutdown.clone();
        let requests = requests.clone();
        async move {
            loop {
                let (mut stream, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    request=listener.accept()=>request.unwrap(),
                };
                let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                    continue;
                };
                requests.lock().unwrap().push(request.clone());
                let uri = request.body["params"]["uri"].as_str().unwrap_or_default();
                let mut result = match request.rpc_method().unwrap() {
                    "server/discover" => json!({"supportedVersions":["2026-07-28"],
                        "capabilities":{"resources":{},"extensions":{"io.modelcontextprotocol/skills":{}}}}),
                    "resources/list" => json!({"resources":[]}),
                    "resources/templates/list" => json!({"resourceTemplates":[]}),
                    "skills/list" => json!({"skills":[manifest(LISTED)]}),
                    "skills/get" => json!({"skill":manifest(uri)}),
                    "resources/read" => {
                        if uri == "file:///hold" {
                            gate.waiting.notify_one();
                            tokio::select! {
                                _=shutdown.cancelled()=>break,
                                _=gate.resume.notified()=>{},
                            }
                        }
                        let returned = if uri == "file:///redirect" {
                            PRIVATE_FILE
                        } else {
                            uri
                        };
                        json!({"contents":[{"uri":returned,"text":"TEST-PRIVATE"}]})
                    }
                    unknown => panic!("unexpected method {unknown}"),
                };
                result["resultType"] = json!("complete");
                let mut response = rpc_result(&request.body["id"], result);
                if uri == "file:///refresh" {
                    response = json!([{"jsonrpc":"2.0","method":"notifications/resources/list_changed"},response]);
                }
                let _ = write_http_response(
                    &mut stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json")],
                    response.to_string().as_bytes(),
                )
                .await;
            }
        }
    });
    (
        HttpMock {
            addr,
            requests,
            shutdown,
            task,
        },
        gate,
    )
}

fn modern(mock: &HttpMock, name: &str, skills: bool) -> McpServerConfig {
    let mut config = mock.config(name);
    config.protocol = Some(McpProtocol::Modern);
    config.skills = skills;
    config
}

#[tokio::test]
async fn reserved_files_stay_private_across_refresh_but_do_not_hide_other_server_resources() {
    let temp = TempDir::new().unwrap();
    let (mock, _) = endpoint().await;
    let (manager, _) = connected_manager(modern(&mock, "archive", true), SMALL_TIMEOUT).await;
    let generic = ReadMcpResourceTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    let source = manager.skill_sources().pop().unwrap();
    assert_eq!(manager.listed_skills().len(), 1);
    manager.resolve_skill(&source, UNLISTED).await.unwrap();
    for uri in [
        LISTED,
        UNLISTED,
        PRIVATE_FILE,
        "docs://hidden/guide/more/info.txt#part",
        "docs://hidden/guide/more/info.txt?view",
        "docs://listed/guide/more/info.txt",
        "docs://nested/guide/more/SKILL.md",
        "docs://nested/guide/SKILL.md?part",
        "skill://elsewhere/other/notes.txt",
        "SKILL://elsewhere/other/notes.txt",
    ] {
        for tool in [&generic, &routed(&manager)] {
            for support in [
                ToolMediaSupport::default(),
                ToolMediaSupport {
                    documents: true,
                    recordings: Some(RecordingInput::AudioVideo),
                },
            ] {
                let err = tool
                    .execute_with_native_media(json!({"server":"archive","uri":uri}), &ctx, support)
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("skill activation"), "{uri}: {err}");
            }
        }
    }
    assert!(permissions.recorded().is_empty());
    assert_eq!(reads(&mock), 0);
    let err = generic
        .execute(json!({"uri":"file:///redirect"}), &ctx)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("skill activation"));
    assert!(!err.to_string().contains("TEST-PRIVATE"));
    assert_eq!(reads(&mock), 1);
    let mut changes = manager.subscribe_changes();
    manager
        .read_resource("archive", "file:///refresh")
        .await
        .unwrap();
    let notice = tokio::time::timeout(Duration::from_secs(5), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.kind, McpCatalogChangeKind::Resources);
    assert!(!manager.current_skill_source(&source));
    assert_eq!(manager.listed_skills().len(), 1);
    assert!(generic
        .execute(json!({"uri":PRIVATE_FILE}), &ctx)
        .await
        .is_err());
    assert_eq!(reads(&mock), 2);
    manager
        .connect(&modern(&mock, "ordinary", false))
        .await
        .unwrap();
    for uri in [PRIVATE_FILE, UNLISTED, "skill://elsewhere/other/notes.txt"] {
        let out = generic
            .execute(json!({"server":"ordinary","uri":uri}), &ctx)
            .await
            .unwrap();
        assert!(out.content.contains("TEST-PRIVATE"));
    }
    let out = routed(&manager)
        .execute(json!({"server":"archive","uri":NOTE}), &ctx)
        .await
        .unwrap();
    assert!(out.content.contains("TEST-PRIVATE"));
    assert_eq!(reads(&mock), 6);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn a_new_source_while_contents_are_in_flight_withholds_the_result() {
    let temp = TempDir::new().unwrap();
    let (mock, gate) = endpoint().await;
    let (manager, _) = connected_manager(modern(&mock, "archive", true), SMALL_TIMEOUT).await;
    let changed = Arc::new(AtomicBool::new(false));
    let origins = changed.clone();
    let tool = ReadMcpResourceTool::new(manager.clone()).with_skill_sources(move |_| {
        let mut names = vec!["guide".to_string()];
        if origins.load(Ordering::Acquire) {
            names.push("other".to_string());
        }
        Ok(names)
    });
    let (ctx, _) = allowing_context(&temp);
    let task = tokio::spawn(async move { tool.execute(json!({"uri":"file:///hold"}), &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, gate.waiting.notified())
        .await
        .unwrap();
    changed.store(true, Ordering::Release);
    gate.resume.notify_one();
    let err = task.await.unwrap().unwrap_err();
    assert!(!err.to_string().contains("TEST-PRIVATE"));
    assert_eq!(reads(&mock), 1);
    manager.shutdown().await;
    mock.stop().await;
}
