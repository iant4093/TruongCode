//! Changes can arrive before the first list, during it, or while a refresh is in flight.

use super::*;
use opencode_integrations::mcp::McpProtocol;
use tokio::sync::Notify;

const LISTS: [&str; 4] = [
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
];

fn catalog(id: &Value, method: &str, revision: usize) -> Value {
    let result = match method {
        "tools/list" => json!({"tools":[live_tool(&format!("tool_{revision}"))]}),
        "prompts/list" => json!({"prompts":[live_prompt(&format!("prompt_{revision}"))]}),
        "resources/list" => {
            json!({"resources":[live_resource(&format!("file:///r{revision}"),"doc")]})
        }
        "resources/templates/list" => {
            json!({"resourceTemplates":[{"name":format!("template_{revision}"),"uriTemplate":"file:///{name}"}]})
        }
        _ => return rpc_error(id, -32601, "unexpected method"),
    };
    rpc_result(id, result)
}

// More notifications than the worker's wake-up queue can hold. In particular the
// last notification for a new kind must survive a full queue of other changes.
fn burst() -> Vec<Value> {
    live_notifications()
        .into_iter()
        .take(3)
        .flat_map(|item| std::iter::repeat_n(item, 128))
        .collect()
}

pub(super) fn stdio() {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", Value::Array(burst())).unwrap();
    out.flush().unwrap();
    let mut visits = BTreeMap::new();
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let method = message["method"].as_str().unwrap();
        let count = visits.entry(method.to_owned()).or_insert(0);
        *count += 1;
        let response = if method == "initialize" {
            live_response("live", id, method, &message["params"], false)
        } else {
            if method == "tools/list" && *count == 2 {
                writeln!(out, "{}", Value::Array(burst())).unwrap();
            }
            catalog(id, method, *count)
        };
        writeln!(out, "{response}").unwrap();
        out.flush().unwrap();
    }
}

fn assert_catalog(manager: &McpManager, revision: usize) {
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from([format!("early_tool_{revision}")])
    );
    assert_eq!(manager.prompts()[0].name, format!("prompt_{revision}"));
    assert_eq!(
        manager.cached_resources(None)[0].uri,
        format!("file:///r{revision}")
    );
    assert_eq!(
        manager.cached_resource_templates(None)[0].name,
        format!("template_{revision}")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_immediate_and_mid_refresh_bursts_each_relist_all_catalogs_once() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    manager
        .connect(&stdio_config("early", "early_catalog", None))
        .await
        .unwrap();
    let applied = collect_catalog_changes(&mut changes, 6).await;
    assert_eq!(applied.len(), 6);
    assert_catalog(&manager, 3);
    manager.shutdown().await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    NoTools,
    InvalidCapabilities,
    Buffered,
    Burst,
    Hold,
    Quiet,
    Fallback,
}

#[derive(Default)]
struct Gate {
    reached: Notify,
    resume: Notify,
    sent: Notify,
}

async fn endpoint(mode: Mode) -> (HttpMock, Arc<Gate>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let gate = Arc::new(Gate::default());
    let task = tokio::spawn({
        let shutdown = shutdown.clone();
        let requests = requests.clone();
        let gate = gate.clone();
        async move {
            let mut visits = BTreeMap::new();
            loop {
                let (mut stream, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    accept=listener.accept()=>accept.unwrap()
                };
                let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                    continue;
                };
                requests.lock().unwrap().push(request.clone());
                let method = request.rpc_method().unwrap_or_default();
                let id = &request.body["id"];
                let count = visits.entry(method.to_owned()).or_insert(0);
                *count += 1;
                let mut mime = "application/json";
                let held = mode == Mode::Hold && method == "tools/list" && *count == 2;
                let body = if method == "server/discover" {
                    let caps = match mode {
                        Mode::NoTools => json!({"prompts":{},"resources":{}}),
                        Mode::InvalidCapabilities => {
                            json!({"tools":{},"prompts":false,"resources":false})
                        }
                        _ => json!({"tools":{},"prompts":{},"resources":{}}),
                    };
                    let discovery = rpc_result(
                        id,
                        json!({"supportedVersions":["2026-07-28"],"capabilities":caps}),
                    );
                    let notes = live_notifications();
                    match mode {
                        Mode::Burst | Mode::Quiet => discovery.to_string(),
                        Mode::Fallback => {
                            // The first reply is authoritative even if followed
                            // by a duplicate success. No old flags may migrate.
                            mime = "text/event-stream";
                            let rejected = rpc_error(id, -32601, "use initialize");
                            format!(
                                "data: {}\n\ndata: {rejected}\n\ndata: {discovery}\n\ndata: {}\n\n",
                                notes[0], notes[1]
                            )
                        }
                        // The compatibility decoder gets the complete body in one
                        // buffer even when TCP divides the message into chunks.
                        Mode::Buffered => format!(
                            "data: {}\n\ndata: {discovery}\n\ndata: {}\n\ndata: {}\n\n",
                            notes[2], notes[0], notes[1]
                        ),
                        _ => json!([notes[0], discovery, notes[1], notes[2]]).to_string(),
                    }
                } else if method == "initialize" {
                    let legacy = live_response("live", id, method, &request.body["params"], false);
                    json!([legacy, live_notifications()[2]]).to_string()
                } else if method == "notifications/initialized" {
                    String::new()
                } else {
                    let reply = catalog(id, method, *count);
                    if held {
                        gate.reached.notify_one();
                        tokio::select! {
                            _=shutdown.cancelled()=>break,
                            _=gate.resume.notified()=>{}
                        }
                    }
                    if (mode == Mode::Burst && method == "tools/list" && *count <= 2) || held {
                        let mut batch = burst();
                        batch.insert(0, reply);
                        mime = "text/event-stream";
                        format!("data: {}\n\n", Value::Array(batch))
                    } else {
                        reply.to_string()
                    }
                };
                let _ = write_http_response(
                    &mut stream,
                    200,
                    "OK",
                    &[("Content-Type", mime)],
                    body.as_bytes(),
                )
                .await;
                if held {
                    gate.sent.notify_one();
                }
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

fn config(mock: &HttpMock) -> McpServerConfig {
    let mut config = mock.config("early");
    config.protocol = Some(McpProtocol::Modern);
    config
}

fn visits(mock: &HttpMock) -> [usize; 4] {
    let requests = mock.recorded();
    LISTS.map(|method| {
        requests
            .iter()
            .filter(|r| r.rpc_method() == Some(method))
            .count()
    })
}

#[tokio::test]
async fn discovery_notifications_cannot_add_an_unadvertised_capability() {
    let (mock, _) = endpoint(Mode::NoTools).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    let info = manager.connect(&config(&mock)).await.unwrap();
    assert_eq!(info.tool_count, 0);
    wait_for_catalog_change(&mut changes, "resource refresh", |change| {
        change.kind == McpCatalogChangeKind::Resources
    })
    .await;
    assert_eq!(visits(&mock), [0, 2, 2, 2]);
    assert!(manager.tools().is_empty());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn invalid_capabilities_do_not_authorize_initial_or_notified_lists() {
    let (mock, _) = endpoint(Mode::InvalidCapabilities).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    manager.connect(&config(&mock)).await.unwrap();
    collect_catalog_changes(&mut changes, 1).await;
    assert_eq!(visits(&mock), [2, 0, 0, 0]);
    assert!(manager.prompts().is_empty());
    assert!(manager.cached_resources(None).is_empty());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn complete_sse_changes_after_the_matching_reply_survive_discovery() {
    let (mock, _) = endpoint(Mode::Buffered).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    manager.connect(&config(&mock)).await.unwrap();
    wait_for_catalog_change(&mut changes, "resource refresh", |change| {
        change.kind == McpCatalogChangeKind::Resources
    })
    .await;
    assert_eq!(visits(&mock), [2; 4]);
    assert_catalog(&manager, 2);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_initial_list_and_mid_refresh_bursts_relist_each_catalog_once() {
    let (mock, _) = endpoint(Mode::Burst).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    manager.connect(&config(&mock)).await.unwrap();
    collect_catalog_changes(&mut changes, 6).await;
    assert_eq!(visits(&mock), [3; 4]);
    assert_catalog(&manager, 3);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn replacing_an_owner_cancels_its_inflight_refresh_and_queued_changes() {
    let (old, gate) = endpoint(Mode::Hold).await;
    let (new, _) = endpoint(Mode::Quiet).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&config(&old)).await.unwrap();
    tokio::time::timeout(SMALL_TIMEOUT, gate.reached.notified())
        .await
        .unwrap();
    assert!(manager.disconnect("early").await);
    manager.connect(&config(&new)).await.unwrap();
    let generation = manager.catalog_generation();
    gate.resume.notify_one();
    tokio::time::timeout(SMALL_TIMEOUT, gate.sent.notified())
        .await
        .unwrap();
    old.stop().await;
    assert_catalog(&manager, 1);
    assert_eq!(manager.catalog_generation(), generation);
    assert_eq!(visits(&new), [1; 4]);
    manager.shutdown().await;
    new.stop().await;
}

#[tokio::test]
async fn negotiation_fallback_keeps_only_the_accepted_connection_changes() {
    let (mock, _) = endpoint(Mode::Fallback).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut changes = manager.subscribe_changes();
    let mut auto = config(&mock);
    auto.protocol = Some(McpProtocol::Auto);
    manager.connect(&auto).await.unwrap();
    let applied = wait_for_catalog_change(&mut changes, "resources", |change| {
        change.kind == McpCatalogChangeKind::Resources
    })
    .await;
    assert_eq!(applied.generation, 1);
    assert_eq!(visits(&mock), [1, 1, 2, 2]);
    assert_eq!(
        manager.cached_resource_templates(None)[0].name,
        "template_2"
    );
    manager.shutdown().await;
    mock.stop().await;
}
