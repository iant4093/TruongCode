use super::*;
use crate::settings::{apply_imported_mcp_server, apply_mcp_server, set_mcp_server_enabled};

#[test]
fn mcp_skills_reset_on_registration_edit_import_and_disable() {
    let original = r#"
[mcp.servers.docs]
transport = "http"
url = "https://example.org/mcp"
skills = true
[mcp.servers.other]
transport = "stdio"
command = "other"
skills = true
"#;
    let input = mcp_http_input("docs", "https://example.org/mcp", &[], Some("docs"), true);
    for operation in ["edit", "replace", "rename", "import", "disable", "reenable"] {
        let mut config = original.parse::<toml::Table>().unwrap();
        match operation {
            "edit" => {
                apply_mcp_server(&mut config, &input).unwrap();
            }
            "replace" => {
                let changed = mcp_http_input(
                    "docs",
                    "https://example.org/new",
                    &[("X-Key", "updated")],
                    Some("docs"),
                    true,
                );
                apply_mcp_server(&mut config, &changed).unwrap();
            }
            "rename" => {
                let mut renamed = input.clone();
                renamed.name = "next".into();
                apply_mcp_server(&mut config, &renamed).unwrap();
            }
            "import" => assert!(apply_imported_mcp_server(&mut config, &input).unwrap()),
            "disable" => {
                assert!(set_mcp_server_enabled(&mut config, "docs", false).unwrap());
                assert!(set_mcp_server_enabled(&mut config, "docs", true).unwrap());
            }
            "reenable" => {
                config.get_mut("mcp").unwrap()["servers"]["docs"]
                    .as_table_mut()
                    .unwrap()
                    .insert("enabled".into(), false.into());
                assert!(set_mcp_server_enabled(&mut config, "docs", true).unwrap());
            }
            _ => unreachable!(),
        }
        let servers = mcp_servers_table(&config).unwrap();
        let name = if operation == "rename" {
            "next"
        } else {
            "docs"
        };
        assert!(servers[name].get("skills").is_none(), "{operation}");
        assert_eq!(servers["other"]["skills"].as_bool(), Some(true));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_skills_ipc_is_main_only_exact_global_and_reversible() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let mock = MockMcpHttp::start().await;
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = format!(
        r#"# retain this
[mcp.servers.docs]
transport = 'http'
url = '{}'
headers = {{ "X-Demo" = 'private-fixture' }}
[mcp.servers.disabled]
transport = 'stdio'
command = 'never-run'
enabled = false
[mcp.servers.'Older.Docs']
transport = 'stdio'
command = 'never-run'
enabled = false
skills = true
"#,
        mock.url()
    );
    std::fs::write(path, &original).unwrap();
    let project = format!(
        "{}\n[mcp.servers.project_only]\ntransport='stdio'\ncommand='never-run'\nskills=true\n",
        std::fs::read_to_string(&fixture.paths.project_config).unwrap()
    );
    std::fs::write(&fixture.paths.project_config, &project).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let read = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    let command = "set_mcp_server_skills";
    let row = |overview: &Value, name: &str| {
        overview["mcp_servers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap()
            .clone()
    };
    let change = |overview: &Value, name: &str, enabled: bool| {
        let revision = row(overview, name)["skills_revision"].clone();
        assert!(revision.is_string());
        json!({"edit":{"workspace_path":workspace,"name":name,"revision":revision,"enabled":enabled}})
    };
    let first = read();
    assert_eq!(first["mcp_servers"].as_array().unwrap().len(), 3);
    assert!(!first.to_string().contains("private-fixture"));
    assert!(!first.to_string().contains("project_only"));
    assert!(row(&first, "docs").get("skills").is_none());
    assert!(row(&first, "disabled").get("skills_revision").is_none());
    let enable = change(&first, "docs", true);
    assert_eq!(change(&read(), "docs", true), enable);
    assert!(invoke_ipc(&other, command, enable.clone()).is_err());
    for (key, value) in [
        ("workspace_path", json!("wrong")),
        ("revision", json!("wrong")),
        ("name", json!("disabled")),
        ("name", json!("project_only")),
        ("name", json!(" docs ")),
        ("name", json!("Older.Docs")),
        ("metadata", json!(true)),
    ] {
        let mut wrong = enable.clone();
        wrong["edit"][key] = value;
        assert!(invoke_ipc(&main, command, wrong).is_err());
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    runtime.disconnect_reviews(false);
    assert!(invoke_ipc(&main, command, enable).is_err());
    let old = change(&read(), "docs", true);
    let changed = original.replace("private-fixture", "rotated-fixture");
    std::fs::write(path, &changed).unwrap();
    let error = invoke_ipc(&main, command, old.clone()).unwrap_err();
    assert_eq!(error, crate::app::mcp_skills::CHANGED);
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    std::fs::write(path, &original).unwrap();
    assert!(invoke_ipc(&main, command, old).is_err());

    let enable = change(&read(), "docs", true);
    let reset_other = change(&read(), "Older.Docs", false);
    let update = runtime.try_lock_update().unwrap();
    assert!(invoke_ipc(&main, command, enable.clone()).is_err());
    drop(update);
    let enabled = invoke_ipc(&main, command, enable.clone()).unwrap();
    assert_eq!(row(&enabled, "docs")["skills"], true);
    assert!(!enabled.to_string().contains("private-fixture"));
    assert!(std::fs::read_to_string(path)
        .unwrap()
        .starts_with("# retain this"));
    let table = read_global_config(path).unwrap();
    assert_eq!(
        mcp_header(&table, "docs", "X-Demo").as_deref(),
        Some("private-fixture")
    );
    assert_eq!(
        table["mcp"]["servers"]["docs"]["skills"].as_bool(),
        Some(true)
    );
    assert!(invoke_ipc(&main, command, enable).is_err());
    assert!(invoke_ipc(&main, command, reset_other).is_err());

    let reset = change(&enabled, "Older.Docs", false);
    let removed = invoke_ipc(&main, command, reset).unwrap();
    assert!(row(&removed, "Older.Docs").get("skills").is_none());
    assert!(row(&removed, "Older.Docs").get("skills_revision").is_none());
    assert_eq!(row(&removed, "docs")["skills"], true);
    let disable = change(&removed, "docs", false);
    let final_overview = invoke_ipc(&main, command, disable).unwrap();
    assert!(row(&final_overview, "docs").get("skills").is_none());
    let table = read_global_config(path).unwrap();
    assert!(table["mcp"]["servers"]["docs"].get("skills").is_none());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
        project
    );
    assert_eq!(mock.count("resources/read"), 0);
    assert_eq!(mock.count("skills/get"), 0);
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    mock.stop().await;
    provider.shutdown().await;
}
