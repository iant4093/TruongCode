use super::*;
use crate::settings::language_servers::{edit, CHANGED};

#[test]
fn navigation_edits_preserve_dotted_inline_and_commented_global_settings() {
    for before in [
        "",
        "\u{feff}# old\n",
        "lsp = true # enabled\n",
        "lsp={ python=false, tool=false } # inline\n",
        "lsp.tool=false # dotted\nlsp.pyright=false\n",
        "[lsp]\ntool=false # preference\n",
        "[lsp.rust]\ncommand=['analyzer','--stdio'] # custom\n",
        "[lsp]\npython=false\n[lsp.go]\nextensions=['go']\ncommand=['gopls']\n",
    ] {
        let source = format!("{before}[permissions]\nedit='ask' # keep\n");
        let next = edit(&source, true).unwrap().unwrap();
        assert_eq!(source.starts_with('\u{feff}'), next.starts_with('\u{feff}'));
        for line in source.lines() {
            if let Some((_, comment)) = line.split_once('#') {
                assert!(next.contains(comment), "{next}");
            }
        }
        assert!(next.contains("edit='ask' # keep"));
        assert!(edit(&next, true).unwrap().is_none());
        let off = edit(&next, false).unwrap().unwrap();
        assert!(!off.parse::<toml::Table>().unwrap()["lsp"]["tool"]
            .as_bool()
            .unwrap());
    }
    for invalid in [
        "lsp=false\n",
        "[lsp.tool]\ncommand=['private-command']\nextensions=['el']\n",
        "lsp.tool=['private']\n",
        "lsp=99\n",
        "lsp='private'\n",
        "[lsp]\ntool=true\ntool=false\n",
    ] {
        for enabled in [false, true] {
            let reason = edit(invalid, enabled).unwrap_err();
            assert!(!reason.contains("private"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigation_ipc_is_main_only_scoped_and_changes_the_live_tool_without_disclosing_server_options(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    let source = r#"# private-comment
[lsp]
tool=false # opt in
pyright=false
[lsp.custom]
command=["private-command", "private-arg"]
env={SECRET="private-value"}
extensions=[".Go"]
initialization={token="private-token"}
"#;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, source).unwrap();
    let here = workspace_key(&fixture.workspace);
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let session = host.new_session().await.unwrap().session.id;
    assert!(host.active_tool("lsp").await.is_none());
    let args = json!({"workspacePath":here,"enabled":true});
    let command = "set_lsp_navigation";
    assert_eq!(
        invoke_ipc(&detached, command, args.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    for invalid in [
        json!({"workspacePath":"other","enabled":true}),
        json!({"workspacePath":here,"enabled":"true"}),
        json!({"enabled":true}),
        json!({"workspacePath":here,"enabled":true,"source":"private"}),
    ] {
        let reply = invoke_ipc(&main, command, invalid).unwrap_err();
        assert!(!reply.to_string().contains("private"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    }
    for enabled in [true, true, false] {
        let reply = invoke_ipc(
            &main,
            command,
            json!({"workspacePath":here,"enabled":enabled}),
        )
        .unwrap();
        assert_eq!(reply["lsp_navigation"], enabled);
        assert_eq!(reply["lsp_navigation_locked"], false);
        assert_eq!(reply["lsp_navigation_blocked"], false);
        assert_eq!(reply["lsp_navigation_workspace"], here);
        let servers = reply["language_servers"].as_array().unwrap();
        assert_eq!(servers.len(), 4);
        assert!(servers.contains(&json!({"id":"custom","extensions":["go"],"disabled":false})));
        assert!(servers
            .iter()
            .any(|r| r["id"] == "pyright" && r["disabled"] == true));
        assert!(!reply.to_string().contains("private-"));
        assert_eq!(host.active_tool("lsp").await.is_some(), enabled);
        assert_eq!(host.bootstrap().await.unwrap().session.unwrap().id, session);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            source.replace("tool=false", &format!("tool={enabled}"))
        );
    }
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_language_server_vetoes_stay_effective_and_locked_servers_cannot_be_overwritten() {
    let provider = MockProvider::start(Vec::new()).await;
    for (source, locked) in [
        ("lsp=false\n", true),
        (
            "[lsp.tool]\ncommand=['user-server']\nextensions=['lang']\n",
            true,
        ),
        ("[lsp]\ntool=false\n", false),
    ] {
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let path = &fixture.paths.global_config;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
        let project=format!("{}\n[lsp]\ntool=false\nrust=false\n[lsp.rogue]\ncommand=['untrusted']\nextensions=['abc']\n",fixture.read_workspace_file("opencode.toml"));
        fixture.write_workspace_file("opencode.toml", &project);
        let (host, _) = start_runtime(&fixture).await;
        let here = workspace_key(&fixture.workspace);
        let overview = host.settings_overview().await.unwrap();
        assert_eq!(overview.lsp_navigation_locked, Some(locked));
        assert_eq!(overview.lsp_navigation_blocked, Some(true));
        let servers = overview.language_servers.unwrap();
        assert!(!servers.iter().any(|r| r.id == "rogue"));
        assert!(servers.iter().any(|r| r.id == "rust" && r.disabled));
        let toggled = host.set_lsp_navigation(&here, true).await;
        if locked {
            assert!(toggled.is_err());
            assert_eq!(std::fs::read_to_string(path).unwrap(), source);
        } else {
            let saved = toggled.unwrap();
            assert_eq!(saved.lsp_navigation, Some(true));
            assert_eq!(saved.lsp_navigation_blocked, Some(true));
        }
        assert!(host.active_tool("lsp").await.is_none());
        assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
        host.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigation_changes_refuse_hidden_turns_and_stale_servers_and_recover_from_failed_reload() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("working"),
        Duration::from_secs(10),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    let original = "[lsp]\ntool=false # private\n";
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, original).unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let here = workspace_key(&fixture.workspace);
    let id = host.new_session().await.unwrap().session.id;
    let other = create_history_session(&fixture, &here, "Other");
    host.send_prompt("working").await.unwrap();
    host.load_session(&other.to_string()).await.unwrap();
    assert!(!host.bootstrap().await.unwrap().busy);
    assert!(host
        .set_lsp_navigation(&here, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    host.load_session(&id.to_string()).await.unwrap();
    host.cancel_turn().await.unwrap();
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    let edited = format!("{original}[lsp.rust]\ncommand=['private-command']\n");
    std::fs::write(path, &edited).unwrap();
    assert_eq!(
        host.set_lsp_navigation(&here, true).await.unwrap_err(),
        CHANGED
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), edited);
    assert!(host
        .settings_overview()
        .await
        .unwrap()
        .language_servers
        .is_none());
    std::fs::write(path, original).unwrap();
    fixture
        .paths
        .auth_store()
        .remove_api_key("anthropic")
        .unwrap();
    let reason = host.set_lsp_navigation(&here, true).await.unwrap_err();
    assert!(!reason.contains("private") && !reason.contains(TEST_API_KEY_ENV));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    assert!(host.active_tool("lsp").await.is_none());
    fixture.seed_auth();
    host.set_lsp_navigation(&here, true).await.unwrap();
    assert!(host.active_tool("lsp").await.is_some());
    host.shutdown().await;
}
