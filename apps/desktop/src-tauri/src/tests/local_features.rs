use super::*;
use crate::settings::LocalFeature;

#[test]
fn local_features_edit_only_the_explicit_top_level_boolean() {
    use LocalFeature::{AnthropicThinkingTitles as Titles, McpAppViews as Apps};
    let source="\u{feff}# Keep 世界\r\n'other' = '''\r\nmcp_app_views = false\r\n'''\r\n\"anthropic_thinking_titles\"\t= false  # note\r\n[project]\r\nmcp_app_views = false\r\n";
    let changed = Titles.edit(source, true).unwrap().unwrap();
    assert_eq!(changed, source.replace("\t= false", "\t= true"));
    assert_eq!(
        Titles.edit(&changed, false).unwrap().as_deref(),
        Some(source)
    );
    assert!(Titles.edit(&changed, true).unwrap().is_none());
    assert!(Apps.edit(&changed, false).unwrap().is_none());
    let added = Apps.edit(&changed, true).unwrap().unwrap();
    assert_eq!(
        added,
        changed.replace("# Keep", "mcp_app_views = true\r\n# Keep")
    );
    assert_eq!(
        Apps.edit("", true).unwrap().as_deref(),
        Some("mcp_app_views = true\n")
    );
    for bad in [
        "mcp_app_views='private-value'",
        "mcp_app_views.invalid=true",
        "mcp_app_views=[true]",
        "other=private-value",
    ] {
        let error = Apps.edit(bad, true).unwrap_err();
        assert!(!error.contains("private-value"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_features_are_independent_global_only_main_window_choices_with_project_veto() {
    let provider = MockProvider::start(Vec::new()).await;
    for block_titles in [false, true] {
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let here = workspace_key(&fixture.workspace);
        let project = std::fs::read_to_string(&fixture.paths.project_config).unwrap();
        let project = format!(
            "anthropic_thinking_titles = {}\nmcp_app_views = {block_titles}\n{project}",
            !block_titles
        );
        fixture.write_workspace_file("opencode.toml", &project);
        let original="# Keep this\r\nauto_resume = false\r\n'mcp_app_views'  =  false # note\r\nlocal_artifacts = true\r\n";
        let path = &fixture.paths.global_config;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, original).unwrap();
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        app.manage(Arc::clone(&runtime));
        let view = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let settings = WebviewWindowBuilder::new(&app, "settings", Default::default())
            .build()
            .unwrap();
        let id = runtime.new_session().await.unwrap().session.id;
        let before = runtime.bootstrap().await.unwrap();
        let initial = runtime.settings_overview().await.unwrap();
        assert!(!initial.anthropic_thinking_titles && !initial.thinking_titles_blocked);
        assert!(!initial.mcp_app_views && !initial.mcp_app_views_blocked);
        let args = |feature: &str, enabled: bool| json!({"workspacePath":here,"feature":feature,"enabled":enabled});
        let apps = "mcp_app_views";
        let titles = "anthropic_thinking_titles";
        assert_eq!(
            invoke_ipc(&settings, "set_local_feature", args(apps, true)).unwrap_err(),
            "This command is unavailable from this window."
        );
        for bad in [
            args("permissions", true),
            args("mcp.servers", true),
            json!({"workspacePath":"/different","feature":titles,"enabled":true}),
            json!({"workspacePath":here,"feature":apps,"enabled":"true"}),
            json!({"feature":titles,"enabled":true}),
        ] {
            assert!(invoke_ipc(&view, "set_local_feature", bad).is_err());
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
        for (title, view_enabled) in [(true, false), (true, true), (false, true), (false, false)] {
            let feature = if title == view_enabled { apps } else { titles };
            let payload = args(feature, if feature == apps { view_enabled } else { title });
            for _ in 0..2 {
                let result = invoke_ipc(&view, "set_local_feature", payload.clone()).unwrap();
                assert_eq!(result[titles], title);
                assert_eq!(result["thinking_titles_blocked"], title && block_titles);
                assert_eq!(result[apps], view_enabled);
                assert_eq!(
                    result["mcp_app_views_blocked"],
                    view_enabled && !block_titles
                );
                assert_eq!(result["auto_resume"], false);
                assert_eq!(result["local_artifacts"], true);
                let expected = format!(
                    "{titles} = {title}\r\n{}",
                    original.replace("false # note", &format!("{view_enabled} # note"))
                );
                assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
                assert_eq!(
                    std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
                    project
                );
                let snapshot = runtime.bootstrap().await.unwrap();
                assert_eq!(snapshot.session.unwrap().id, id);
                assert_eq!(snapshot.agent, before.agent);
                assert_eq!(snapshot.model_id, before.model_id);
                assert_eq!(snapshot.mode, before.mode);
            }
        }
        runtime.shutdown().await;
    }
    assert_eq!(provider.request_count(), 0);
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_features_refuse_even_hidden_work_and_restore_failed_rebuild_without_echoing_config()
{
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("working"),
        Duration::from_secs(10),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "mcp_app_views = true\n";
    std::fs::write(path, original).unwrap();
    let here = workspace_key(&fixture.workspace);
    let (app, _) = start_runtime(&fixture).await;
    let background = app.new_session().await.unwrap().session.id;
    let visible = create_history_session(&fixture, &here, "Unrelated");
    app.send_prompt("working").await.unwrap();
    let before = app.bootstrap().await.unwrap();
    assert!(before.busy);
    let toggle = || app.set_local_feature(&here, LocalFeature::McpAppViews, false);
    assert!(toggle().await.unwrap_err().contains("Finish running chats"));
    app.load_session(&visible.to_string()).await.unwrap();
    assert!(!app.bootstrap().await.unwrap().busy);
    assert!(toggle().await.unwrap_err().contains("Finish running chats"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    app.load_session(&background.to_string()).await.unwrap();
    assert!(app.bootstrap().await.unwrap().busy);
    app.cancel_turn().await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    for broken in [
        "mcp_app_views = true\nreasoning_effort = 'private bogus'\n",
        "mcp_app_views='private bogus'\n",
        "[private bogus",
    ] {
        std::fs::write(path, broken).unwrap();
        let error = toggle().await.unwrap_err();
        assert!(!error.contains("private"), "{error}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
    }
    // Even a prior external opt-out must retire a stale enabled runtime.
    std::fs::write(
        path,
        "mcp_app_views = false\nreasoning_effort = 'invalid'\n",
    )
    .unwrap();
    assert!(toggle().await.is_err());
    let saved = "# already disabled\nmcp_app_views = false\n";
    std::fs::write(path, saved).unwrap();
    let response = toggle().await.unwrap();
    assert!(!response.mcp_app_views && !response.mcp_app_views_blocked);
    assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
    assert_eq!(
        app.bootstrap().await.unwrap().session.unwrap().id,
        background
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compatible_skills_require_main_window_consent_and_return_only_relative_read_only_metadata()
{
    let provider = MockProvider::start(Vec::new()).await;
    let f = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&f.workspace);
    let project = f.read_workspace_file("opencode.toml");
    f.write_workspace_file(
        "opencode.toml",
        &format!("compatible_skills = true\n{project}"),
    );
    let global = &f.paths.global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    let original =
        "# Keep this layout\r\n'compatible_skills' = false    # opt-in\r\nauto_resume=false\r\n";
    std::fs::write(global, original).unwrap();
    let supplemental = ".agents/skills/feature/note/SKILL.md";
    let native = ".opencode/skills/normal/SKILL.md";
    for (path,content) in [
        (native, "Native body"),
        (supplemental, "---\nname: Notes\ndescription: Supplemental advice\ndisable-model-invocation: true\n---\nPRIVATE_SUPPLEMENTAL_BODY"),
    ] {
        std::fs::create_dir_all(f.workspace.join(path).parent().unwrap()).unwrap();
        f.write_workspace_file(path,content);
    }
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&f).await;
    app.manage(Arc::clone(&runtime));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let id = runtime.new_session().await.unwrap().session.id;
    let cmd = "set_compatible_skills";
    let payload = |enabled: bool| json!({"workspacePath":here,"enabled":enabled});
    let read = || invoke_ipc(&view, "get_settings_overview", json!({})).unwrap();
    let before = read();
    assert_eq!(before["compatible_skills"], false);
    assert_eq!(before["compatible_skills_workspace"], here);
    assert_eq!(before["compatible_skills_blocked"], false);
    assert_eq!(before["compatible_skill_rows"], json!([]));
    assert_eq!(before["custom_skill_rows"][0]["id"], "normal");
    assert_eq!(runtime.composer_menu().await.unwrap().skills.len(), 1);
    assert!(invoke_ipc(&other, cmd, payload(true)).is_err());
    for bad in [
        json!({"workspacePath":"elsewhere","enabled":true}),
        json!({"workspacePath":here,"enabled":"true"}),
        json!({"enabled":true}),
    ] {
        assert!(invoke_ipc(&view, cmd, bad).is_err());
    }
    assert!(invoke_ipc(
        &view,
        "set_local_feature",
        json!({"workspacePath":here,"feature":"compatible_skills","enabled":true})
    )
    .is_err());
    assert_eq!(std::fs::read_to_string(global).unwrap(), original);
    for _ in 0..2 {
        let enabled = invoke_ipc(&view, cmd, payload(true)).unwrap();
        assert_eq!(enabled["compatible_skills"], true);
        assert_eq!(enabled["compatible_skills_workspace"], here);
        assert_eq!(enabled["compatible_skills_blocked"], false);
        assert_eq!(enabled["custom_skill_rows"], before["custom_skill_rows"]);
        assert_eq!(
            enabled["compatible_skill_rows"],
            json!([{"id":"note","name":"Notes","autoinvoke":false,"path":supplemental}])
        );
        assert!(!enabled.to_string().contains("PRIVATE_SUPPLEMENTAL_BODY"));
        assert_eq!(
            std::fs::read_to_string(global).unwrap(),
            original.replacen("false", "true", 1)
        );
        assert_eq!(runtime.composer_menu().await.unwrap().skills.len(), 2);
    }
    // A live project veto must hide skills even when settings were saved earlier.
    f.write_workspace_file(
        "opencode.toml",
        &format!("compatible_skills = false\n{project}"),
    );
    let blocked = read();
    assert_eq!(blocked["compatible_skills_blocked"], true);
    assert_eq!(blocked["compatible_skill_rows"], json!([]));
    assert_eq!(runtime.composer_menu().await.unwrap().skills.len(), 1);
    f.write_workspace_file("opencode.toml", &project);
    assert_eq!(read()["compatible_skills_blocked"], false);
    assert_eq!(runtime.composer_menu().await.unwrap().skills.len(), 2);
    let disabled = invoke_ipc(&view, cmd, payload(false)).unwrap();
    assert_eq!(disabled["compatible_skills"], false);
    assert_eq!(disabled["compatible_skills_blocked"], false);
    assert_eq!(disabled["compatible_skill_rows"], json!([]));
    assert_eq!(runtime.composer_menu().await.unwrap().skills.len(), 1);
    assert_eq!(std::fs::read_to_string(global).unwrap(), original);
    assert_eq!(runtime.bootstrap().await.unwrap().session.unwrap().id, id);
    assert!(f
        .read_workspace_file(supplemental)
        .contains("PRIVATE_SUPPLEMENTAL_BODY"));
    let broken = "compatible_skills='private-value'\n";
    std::fs::write(global, broken).unwrap();
    assert!(!invoke_ipc(&view, cmd, payload(true))
        .unwrap_err()
        .to_string()
        .contains("private-value"));
    assert_eq!(std::fs::read_to_string(global).unwrap(), broken);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compatible_skills_menu_omits_denied_entries_and_never_revives_a_stale_registry() {
    let provider = MockProvider::start(Vec::new()).await;
    let f = WorkspaceFixture::new(&provider.base_url);
    let global = &f.paths.global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(
        global,
        "compatible_skills = true\n[permissions]\nread = { \"skill:forbidden\" = \"deny\" }\n",
    )
    .unwrap();
    std::fs::create_dir_all(f.workspace.join(".claude/skills")).unwrap();
    for id in ["visible", "forbidden"] {
        f.write_workspace_file(&format!(".claude/skills/{id}.md"), "USER_BODY");
    }
    let (runtime, _) = start_runtime(&f).await;
    let menu = runtime.composer_menu().await.unwrap();
    assert_eq!(menu.skills.len(), 1);
    assert_eq!(menu.skills[0].id, "visible");
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .unwrap()
            .compatible_skill_rows
            .len(),
        2
    );
    // A stale fallback on a later discovery error would reveal both names.
    std::fs::write(global, "compatible_skills = false\n").unwrap();
    std::fs::create_dir_all(f.paths.project_skills_dir.parent().unwrap()).unwrap();
    std::fs::write(&f.paths.project_skills_dir, "Unlistable").unwrap();
    assert!(runtime.composer_menu().await.unwrap().skills.is_empty());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_skill_path_denials_survive_workspace_alias_and_reload() {
    let provider = MockProvider::start(Vec::new()).await;
    let mut fixture = WorkspaceFixture::new(&provider.base_url);
    let root = workspace_key(&fixture.workspace);
    for id in ["visible", "forbidden"] {
        let dir = fixture.paths.project_skills_dir.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "Sample instructions").unwrap();
    }
    let denied = format!("{root}/.opencode/skills/forbidden/SKILL.md");
    let global = &fixture.paths.global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(
        global,
        format!("[permissions]\nread = {{ {denied:?} = \"deny\" }}\n"),
    )
    .unwrap();
    let alias = fixture.workspace.with_file_name("project-link");
    std::os::unix::fs::symlink(&fixture.workspace, &alias).unwrap();
    fixture.workspace = alias;
    let (runtime, _) = start_runtime(&fixture).await;
    for enable in [None, Some(true), Some(false)] {
        if let Some(value) = enable {
            let settings = runtime
                .set_local_feature(&root, LocalFeature::CompatibleSkills, value)
                .await
                .unwrap();
            assert_eq!(
                settings.compatible_skills_workspace.as_deref(),
                Some(root.as_str())
            );
            assert_eq!(settings.compatible_skills, value);
        }
        let menu = runtime.composer_menu().await.unwrap();
        assert_eq!(menu.skills.len(), 1);
        assert_eq!(menu.skills[0].id, "visible");
        assert_eq!(
            menu.skills[0].path,
            format!("{root}/.opencode/skills/visible/SKILL.md")
        );
    }
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
