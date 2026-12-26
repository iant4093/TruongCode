//! Locally served, negotiated skill manifests. No real account, profile,
//! network service or unreviewed file execution is involved.
use super::*;
use opencode_integrations::mcp::{McpProtocol, McpSkillBinding};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

const EXT: &str = "io.modelcontextprotocol/skills";
const URI: &str = "skill://docs/guide/SKILL.md";
const HIDDEN: &str = "skill://help/guide/SKILL.md";
const BODY: &str = "---\nname: guide\ndescription: Explain the build\n---\n\nPRIVATE_BODY\n";
const FILE: &str = "PRIVATE_FILE";

fn descriptor(uri: &str, text: &str) -> Value {
    json!({"uri":uri,"size":text.len(),"digest":format!("sha256:{:x}",Sha256::digest(text.as_bytes()))})
}

fn manifest(uri: &str, rotate: bool) -> Value {
    let root = uri.strip_suffix("SKILL.md").unwrap();
    let support = if rotate { "CHANGED_FILE" } else { FILE };
    json!({"uri":uri,"frontmatter":{"name":"guide","description":"Explain the build"},
        "resources":[descriptor(uri,BODY),descriptor(&format!("{root}more/info.txt"),support)]})
}

#[derive(Default)]
struct Gate {
    rotate: AtomicBool,
    corrupt: AtomicBool,
    hold: AtomicBool,
    reached: Notify,
    resume: Notify,
}

impl Gate {
    fn reply(&self, method: &str, params: &Value, mode: &str) -> Value {
        let mut result = match method {
            "server/discover" => json!({
                "supportedVersions":["2026-07-28"],
                "capabilities":{"resources":{},"extensions":{(EXT):{}}}
            }),
            "resources/list" => json!({"resources":[]}),
            "resources/templates/list" => json!({"resourceTemplates":[]}),
            "skills/list" => match mode {
                "cycle" => json!({"skills":[],"nextCursor":"same"}),
                "duplicate" => json!({"skills":[manifest(URI,false),manifest(URI,false)]}),
                "collision" => json!({"skills":[{"uri":URI},manifest(URI,false)]}),
                "hidden" => {
                    json!({"skills":[manifest(URI,false)],"annotations":{"audience":["user"]}})
                }
                "broken" => json!({"skills":{}}),
                "empty" => json!({"skills":[]}),
                "oversize" => json!({"skills":vec![Value::Null;257]}),
                "hostile" => json!({"skills":[manifest(URI,false)],"nextCursor":"\u{1b}unsafe"}),
                _ if params.get("cursor").is_none() => {
                    json!({"skills":[{"malformed":true},manifest(URI,false)],"nextCursor":"more"})
                }
                _ if params["cursor"] == "more" => {
                    json!({"skills":[manifest("skill://other/guide/SKILL.md",false)]})
                }
                _ => panic!("unexpected continuation"),
            },
            "skills/get" => {
                let uri = if mode == "wrong" {
                    HIDDEN
                } else {
                    params["uri"].as_str().unwrap()
                };
                if mode == "hidden_get" {
                    json!({"skill":manifest(uri,false),"annotations":{"audience":["user"]}})
                } else {
                    json!({"skill":manifest(uri,self.rotate.load(Ordering::Acquire))})
                }
            }
            "resources/read" => {
                let name = params["uri"].as_str().unwrap();
                let text = if self.corrupt.load(Ordering::Acquire) {
                    "SECRET_NOT_FOR_LOGS"
                } else if name.ends_with("SKILL.md") {
                    BODY
                } else {
                    FILE
                };
                json!({"contents":[{"uri":name,"text":text}]})
            }
            _ => panic!("unexpected method {method}"),
        };
        result["resultType"] = json!("complete");
        result["cacheScope"] = json!("private");
        result["ttlMs"] = json!(0);
        result
    }
}

async fn endpoint(mode: &'static str) -> (HttpMock, Arc<Gate>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let gate = Arc::new(Gate::default());
    let task = tokio::spawn({
        let gate = gate.clone();
        let requests = requests.clone();
        let shutdown = shutdown.clone();
        async move {
            loop {
                let (mut stream, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    accept=listener.accept()=>accept.unwrap(),
                };
                let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                    continue;
                };
                requests.lock().unwrap().push(request.clone());
                let method = request.rpc_method().unwrap();
                let params = &request.body["params"];
                if method == "resources/read" && gate.hold.swap(false, Ordering::AcqRel) {
                    gate.reached.notify_one();
                    tokio::select! {
                        _=shutdown.cancelled()=>break,
                        _=gate.resume.notified()=>{}
                    }
                }
                let mut body = rpc_result(&request.body["id"], gate.reply(method, params, mode));
                if method == "skills/get"
                    && mode == "notify"
                    && gate.rotate.swap(false, Ordering::AcqRel)
                {
                    body = json!([{"jsonrpc":"2.0","method":"notifications/resources/list_changed"},body]);
                }
                let _ = write_http_response(
                    &mut stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json")],
                    body.to_string().as_bytes(),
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

fn config(mock: &HttpMock, name: &str) -> McpServerConfig {
    let mut config = mock.config(name);
    config.protocol = Some(McpProtocol::Modern);
    config.skills = true;
    config
}

fn calls(mock: &HttpMock, method: &str) -> usize {
    mock.recorded()
        .iter()
        .filter(|r| r.rpc_method() == Some(method))
        .count()
}

fn find(manager: &McpManager, name: &str) -> McpSkillBinding {
    manager
        .listed_skills()
        .into_iter()
        .find(|b| b.source().server() == name && b.entry().uri() == URI)
        .unwrap()
}

#[tokio::test]
async fn skill_catalog_is_opt_in_paged_and_file_reads_are_lazy_verified_and_origin_bound() {
    let (mock, gate) = endpoint("current").await;
    let manager = McpManager::new();
    let mut disabled = config(&mock, "disabled");
    disabled.skills = false;
    manager.connect(&disabled).await.unwrap();
    assert!(manager.skill_sources().is_empty());
    assert_eq!(calls(&mock, "skills/list"), 0);
    for name in ["a", "b"] {
        manager.connect(&config(&mock, name)).await.unwrap();
    }
    assert_eq!(manager.skill_sources().len(), 2);
    assert_eq!(manager.listed_skills().len(), 4);
    assert_eq!(calls(&mock, "skills/list"), 4);
    assert_eq!(calls(&mock, "skills/get"), 0);
    assert_eq!(calls(&mock, "resources/read"), 0);
    let a = find(&manager, "a");
    let b = find(&manager, "b");
    assert_ne!(a.entry().version(), b.entry().version());
    assert_eq!(a.entry().files().collect::<Vec<_>>(), ["more/info.txt"]);
    for file in ["unlisted", "SKILL.md", "../more/info.txt", HIDDEN] {
        assert!(manager.read_skill_file(&a, Some(file)).await.is_err());
    }
    assert_eq!(calls(&mock, "skills/get"), 0);
    let first = manager.read_skill_file(&a, None).await.unwrap();
    assert_eq!(first.as_ref(), BODY.as_bytes());
    let second = manager.read_skill_file(&a, None).await.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(calls(&mock, "resources/read"), 1);
    assert_eq!(calls(&mock, "skills/get"), 2);
    let support = manager
        .read_skill_file(&a, Some("more/info.txt"))
        .await
        .unwrap();
    assert_eq!(support.as_ref(), FILE.as_bytes());
    assert_eq!(calls(&mock, "resources/read"), 2);
    gate.corrupt.store(true, Ordering::Release);
    let err = manager.read_skill_file(&b, None).await.unwrap_err();
    assert!(!err.to_string().contains("SECRET_NOT_FOR_LOGS"));
    assert_eq!(calls(&mock, "resources/read"), 3);
    gate.corrupt.store(false, Ordering::Release);
    gate.rotate.store(true, Ordering::Release);
    // Replacing only a supporting file revokes the old main file as well.
    assert!(manager.read_skill_file(&a, None).await.is_err());
    assert_eq!(calls(&mock, "resources/read"), 3);
    assert!(manager.disconnect("a").await);
    manager.connect(&config(&mock, "a")).await.unwrap();
    assert!(!manager.current_skill_source(a.source()));
    assert!(manager.read_skill_file(&a, None).await.is_err());
    assert!(manager.current_skill_source(b.source()));
    assert_ne!(&a, &find(&manager, "a"));
    assert_eq!(calls(&mock, "resources/read"), 3);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn uri_only_skills_require_exact_confirmation_even_after_an_incomplete_or_invalid_listing() {
    for mode in [
        "empty",
        "cycle",
        "duplicate",
        "broken",
        "hostile",
        "oversize",
        "wrong",
        "collision",
        "hidden",
        "hidden_get",
    ] {
        let (mock, _) = endpoint(mode).await;
        let manager = McpManager::new();
        manager.connect(&config(&mock, "server")).await.unwrap();
        let origin = manager.skill_sources().pop().unwrap();
        if !matches!(mode, "wrong" | "hidden_get") {
            assert!(manager.listed_skills().is_empty(), "{mode}");
        }
        assert!(calls(&mock, "skills/list") <= 2);
        assert!(manager
            .resolve_skill(&origin, "skill://../SKILL.md")
            .await
            .is_err());
        assert_eq!(calls(&mock, "skills/get"), 0);
        if matches!(mode, "wrong" | "hidden_get") {
            assert!(manager.resolve_skill(&origin, URI).await.is_err());
            assert!(manager
                .read_skill_file(&find(&manager, "server"), None)
                .await
                .is_err());
            assert_eq!(calls(&mock, "resources/read"), 0);
        } else {
            let entry = manager.resolve_skill(&origin, HIDDEN).await.unwrap();
            assert_eq!(entry.entry().uri(), HIDDEN);
            assert_eq!(calls(&mock, "resources/read"), 0);
            assert_eq!(
                manager
                    .read_skill_file(&entry, None)
                    .await
                    .unwrap()
                    .as_ref(),
                BODY.as_bytes()
            );
            assert_eq!(calls(&mock, "resources/read"), 1);
            assert!(manager.listed_skills().is_empty());
        }
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn disconnect_while_a_skill_read_is_in_flight_drops_the_response() {
    let (mock, gate) = endpoint("current").await;
    let manager = McpManager::new();
    manager.connect(&config(&mock, "server")).await.unwrap();
    let entry = find(&manager, "server");
    gate.hold.store(true, Ordering::Release);
    let request = manager.read_skill_file(&entry, None);
    tokio::pin!(request);
    tokio::select! {
        reached=tokio::time::timeout(Duration::from_secs(5),gate.reached.notified())=>reached.unwrap(),
        _=&mut request=>panic!("response arrived before release")
    }
    assert_eq!(calls(&mock, "resources/read"), 1);
    assert!(manager.disconnect("server").await);
    gate.resume.notify_one();
    assert!(request.await.is_err());
    assert!(!manager.current_skill_source(entry.source()));
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn resource_change_replaces_skill_handles_and_discards_cached_files() {
    let (mock, gate) = endpoint("notify").await;
    let manager = McpManager::new();
    manager.connect(&config(&mock, "server")).await.unwrap();
    let entry = find(&manager, "server");
    let before = manager.read_skill_file(&entry, None).await.unwrap();
    let mut changes = manager.subscribe_changes();
    gate.rotate.store(true, Ordering::Release);
    assert!(manager.read_skill_file(&entry, None).await.is_err());
    let notice = tokio::time::timeout(Duration::from_secs(5), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice.kind, McpCatalogChangeKind::Resources);
    assert_eq!(notice.server, "server");
    assert_eq!(calls(&mock, "skills/list"), 4);
    assert!(!manager.current_skill_source(entry.source()));
    let calls_before = mock.recorded().len();
    assert!(manager.read_skill_file(&entry, None).await.is_err());
    assert_eq!(mock.recorded().len(), calls_before);
    let replacement = find(&manager, "server");
    assert_ne!(entry, replacement);
    let after = manager.read_skill_file(&replacement, None).await.unwrap();
    assert_eq!(before, after);
    assert!(!Arc::ptr_eq(&before, &after));
    assert_eq!(calls(&mock, "resources/read"), 2);
    manager.shutdown().await;
    mock.stop().await;
}
