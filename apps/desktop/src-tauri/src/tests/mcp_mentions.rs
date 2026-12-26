use super::*;
use sha2::{Digest, Sha256};

async fn catalog() -> MockMcpHttp {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let methods = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::clone(&methods);
    let task = tokio::spawn(async move {
        let body = "---\nname: guide\ndescription: Private description\n---\n\nPrivate body\n";
        let uri = "skill://docs/guide/SKILL.md";
        let digest = format!("sha256:{:x}", Sha256::digest(body.as_bytes()));
        while let Ok((mut stream, _)) = listener.accept().await {
            let Some(request) = read_mock_http_request(&mut stream).await.unwrap() else {
                continue;
            };
            let method = request.body["method"].as_str().unwrap_or_default();
            calls.lock().unwrap().push(method.to_owned());
            let result = match method {
                "server/discover" => json!({
                    "supportedVersions":["2026-07-28"], "capabilities":{
                        "resources":{},"extensions":{"io.modelcontextprotocol/skills":{}}
                    }
                }),
                "resources/list" => json!({"resources":[]}),
                "resources/templates/list" => json!({"resourceTemplates":[]}),
                "skills/list" => json!({"skills":[{
                    "uri":uri, "frontmatter":{"name":"guide","description":"Private description"},
                    "resources":[{"uri":uri,"size":body.len(),"digest":digest}]
                }]}),
                _ => Value::Null,
            };
            let data = serde_json::to_vec(&json!({
                "jsonrpc": "2.0", "id": request.body["id"], "result": result
            }))
            .unwrap();
            let _ = write_mock_http(&mut stream, 200, "OK", None, &data).await;
        }
    });
    MockMcpHttp {
        addr,
        methods,
        task,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_mentions_bind_the_active_catalog_agent_chat_and_main_document() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let mock = catalog().await;
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source = format!(
        r#"[mcp.servers.docs]
transport = 'http'
url = '{}'
protocol = '2026-07-28'
skills = true
"#,
        mock.url()
    );
    std::fs::write(path, &source).unwrap();
    write_custom_agent(
        &fixture,
        "observer",
        "---\ndescription: No skills\nmode: primary\ntools: read\n---\nRead only.\n",
    );
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options(),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let command = "list_mcp_skill_mentions";
    let args = json!({"expectedWorkspace": workspace});
    let read = || invoke_ipc(&main, command, args.clone());
    let empty = json!({"workspace_path":workspace, "revision":null, "items":[]});
    let before = mock.recorded();
    assert_eq!(mock.count("skills/list"), 1, "{before:?}");
    assert!(invoke_ipc(&other, command, args.clone()).is_err());
    assert!(invoke_ipc(&main, command, json!({"expectedWorkspace":"/elsewhere"})).is_err());
    let first = read().unwrap();
    let revision = first["revision"].as_str().unwrap();
    assert!(Uuid::parse_str(revision).is_ok());
    assert_eq!(
        first,
        json!({"workspace_path":workspace,"revision":revision,
        "items":[{"id":"docs:guide","server":"docs"}]})
    );
    assert_eq!(read().unwrap(), first);
    let reload = runtime.clone();
    runtime
        .after_review_read(move || reload.disconnect_reviews(false))
        .await;
    assert!(read().is_err());
    let fresh = read().unwrap();
    assert_eq!(fresh["items"], first["items"]);
    assert_ne!(fresh["revision"], revision);
    assert_eq!(
        mock.recorded(),
        before,
        "the picker must never contact an MCP server"
    );

    runtime.new_session().await.unwrap();
    let next = read().unwrap();
    assert_eq!(next["items"], first["items"]);
    assert_ne!(next["revision"], fresh["revision"]);
    runtime.set_agent("observer").await.unwrap();
    assert_eq!(read().unwrap(), empty);
    runtime.set_agent("build").await.unwrap();
    let resumed = read().unwrap();
    assert_eq!(resumed["items"], first["items"]);
    assert_ne!(resumed["revision"], next["revision"]);

    std::fs::write(path, source.replace("skills = true", "skills = false")).unwrap();
    assert_eq!(read().unwrap(), empty);
    std::fs::write(path, &source).unwrap();
    assert_ne!(read().unwrap()["revision"], resumed["revision"]);
    runtime.set_mcp_server_enabled("docs", false).await.unwrap();
    assert_eq!(read().unwrap(), empty);
    runtime.set_mcp_server_enabled("docs", true).await.unwrap();
    assert_eq!(read().unwrap(), empty);
    assert_eq!(mock.count("skills/get"), 0);
    assert_eq!(mock.count("resources/read"), 0);
    runtime.shutdown().await;
    mock.stop().await;
    provider.shutdown().await;
}
