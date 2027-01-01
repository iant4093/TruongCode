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

#[test]
fn claude_progress_updates_edit_only_the_global_boolean() {
    let updates = LocalFeature::AnthropicThinkingUpdates;
    let source = "\u{feff}# keep\r\n'anthropic_thinking_updates' = false # opt in\r\nanthropic_thinking_titles = true\r\n[other]\r\nanthropic_thinking_updates = false\r\n";
    let edited = updates.edit(source, true).unwrap().unwrap();
    assert_eq!(edited, source.replacen("false", "true", 1));
    assert!(updates.edit(&edited, true).unwrap().is_none());
    assert_eq!(
        updates.edit(&edited, false).unwrap().as_deref(),
        Some(source)
    );
    assert!(updates.edit("", false).unwrap().is_none());
    for bad in ["'private-value'", "[true]", "{ enabled = true }"] {
        let error = updates
            .edit(&format!("anthropic_thinking_updates = {bad}"), true)
            .unwrap_err();
        assert!(!error.contains("private-value"));
    }
}

#[test]
fn responses_websocket_edits_preserve_toml_and_reject_invalid_global_preferences() {
    let setting = LocalFeature::OpenAiResponsesWebSocket;
    let source = "# keep\r\n'openai_responses_websocket' = false # opt in\r\n[other]\r\nopenai_responses_websocket = false\r\n";
    let edited = setting.edit(source, true).unwrap().unwrap();
    assert_eq!(edited, source.replacen("false", "true", 1));
    assert!(setting.edit(&edited, true).unwrap().is_none());
    assert_eq!(
        setting.edit(&edited, false).unwrap().as_deref(),
        Some(source)
    );
    for bad in ["'private-value'", "[true]", "{ enabled = true }"] {
        let error = setting
            .edit(&format!("openai_responses_websocket = {bad}"), true)
            .unwrap_err();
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
            "anthropic_thinking_titles = {}\nanthropic_thinking_updates = {block_titles}\nmcp_app_views = {block_titles}\nopenai_responses_websocket = {block_titles}\nopenai_concise_responses = {block_titles}\n{project}",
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
        assert!(!initial.anthropic_thinking_updates && !initial.thinking_updates_blocked);
        assert!(!initial.mcp_app_views && !initial.mcp_app_views_blocked);
        assert!(!initial.openai_responses_websocket && !initial.openai_responses_websocket_blocked);
        assert!(!initial.openai_concise_responses && !initial.openai_concise_responses_blocked);
        let args = |feature: &str, enabled: bool| json!({"workspacePath":here,"feature":feature,"enabled":enabled});
        let apps = "mcp_app_views";
        let titles = "anthropic_thinking_titles";
        let updates = "anthropic_thinking_updates";
        let socket = "openai_responses_websocket";
        let concise = "openai_concise_responses";
        assert_eq!(
            invoke_ipc(&settings, "set_local_feature", args(concise, true)).unwrap_err(),
            "This command is unavailable from this window."
        );
        assert_eq!(
            invoke_ipc(&settings, "set_local_feature", args(updates, true)).unwrap_err(),
            "This command is unavailable from this window."
        );
        assert_eq!(
            invoke_ipc(&settings, "set_local_feature", args(socket, true)).unwrap_err(),
            "This command is unavailable from this window."
        );
        assert_eq!(
            invoke_ipc(&settings, "set_local_feature", args(apps, true)).unwrap_err(),
            "This command is unavailable from this window."
        );
        for bad in [
            args("permissions", true),
            args("mcp.servers", true),
            args("open_ai_responses_web_socket", true),
            args("open_ai_concise_responses", true),
            json!({"workspacePath":"/different","feature":concise,"enabled":true}),
            json!({"workspacePath":here,"feature":concise,"enabled":"true"}),
            json!({"workspacePath":"/different","feature":socket,"enabled":true}),
            json!({"workspacePath":here,"feature":socket,"enabled":"true"}),
            json!({"workspacePath":"/different","feature":titles,"enabled":true}),
            json!({"workspacePath":"/different","feature":updates,"enabled":true}),
            json!({"workspacePath":here,"feature":updates,"enabled":"true"}),
            json!({"feature":updates,"enabled":true}),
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
                assert_eq!(result[updates], false);
                assert_eq!(result["thinking_updates_blocked"], false);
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
        let preserved = std::fs::read_to_string(path).unwrap();
        for enabled in [true, false] {
            let saved = invoke_ipc(&view, "set_local_feature", args(socket, enabled)).unwrap();
            assert_live_settings_keys(&saved, &here);
            assert_eq!(saved[updates], false);
            assert_eq!(saved["thinking_updates_blocked"], false);
            assert_eq!(saved[socket], enabled);
            assert_eq!(
                saved["openai_responses_websocket_blocked"],
                enabled && !block_titles
            );
            assert_eq!(saved["openai_decisions"], false);
            assert_eq!(saved[titles], false);
            assert_eq!(saved[apps], false);
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                format!("{socket} = {enabled}\r\n{preserved}")
            );
            assert_eq!(
                std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
                project
            );
            let active = runtime.bootstrap().await.unwrap();
            assert_eq!(active.session.unwrap().id, id);
            assert_eq!(active.model_id, before.model_id);
        }
        let before_concise = std::fs::read_to_string(path).unwrap();
        for enabled in [true, true, false] {
            let saved = invoke_ipc(&view, "set_local_feature", args(concise, enabled)).unwrap();
            assert_live_settings_keys(&saved, &here);
            assert_eq!(saved[concise], enabled);
            assert_eq!(
                saved["openai_concise_responses_blocked"],
                enabled && !block_titles
            );
            assert_eq!(saved[socket], false);
            assert_eq!(saved["openai_decisions"], false);
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                format!("{concise} = {enabled}\r\n{before_concise}")
            );
            assert_eq!(
                std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
                project
            );
            let active = runtime.bootstrap().await.unwrap();
            assert_eq!(active.session.unwrap().id, id);
            assert_eq!(active.model_id, before.model_id);
            assert_eq!(active.reasoning_effort, before.reasoning_effort);
        }
        invoke_ipc(&view, "set_local_feature", args(titles, true)).unwrap();
        let kept = std::fs::read_to_string(path).unwrap();
        for enabled in [true, true, false] {
            let saved = invoke_ipc(&view, "set_local_feature", args(updates, enabled)).unwrap();
            assert_eq!(saved[updates], enabled);
            assert_eq!(saved["thinking_updates_blocked"], enabled && !block_titles);
            assert_eq!(saved[titles], true);
            assert_eq!(saved["thinking_titles_blocked"], block_titles);
            assert_eq!(saved[apps], false);
            assert_eq!(saved[socket], false);
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                format!("{updates} = {enabled}\r\n{kept}")
            );
            assert_eq!(
                std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
                project
            );
            let active = runtime.bootstrap().await.unwrap();
            assert_eq!(active.session.unwrap().id, id);
            assert_eq!(active.model_id, before.model_id);
            assert_eq!(active.reasoning_effort, before.reasoning_effort);
        }
        runtime.shutdown().await;
    }
    assert_eq!(provider.request_count(), 0);
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_progress_updates_recheck_the_project_on_an_unchanged_save() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let project = std::fs::read_to_string(&fixture.paths.project_config).unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    let save = || runtime.set_local_feature(&here, LocalFeature::AnthropicThinkingUpdates, true);
    let initial = save().await.unwrap();
    assert!(initial.anthropic_thinking_updates && !initial.thinking_updates_blocked);
    let saved = std::fs::read(&fixture.paths.global_config).unwrap();
    for allowed in [false, true] {
        let policy = format!("anthropic_thinking_updates = {allowed}\n{project}");
        fixture.write_workspace_file("opencode.toml", &policy);
        let result = save().await.unwrap();
        assert!(result.anthropic_thinking_updates);
        assert_eq!(result.thinking_updates_blocked, !allowed);
        assert_eq!(std::fs::read(&fixture.paths.global_config).unwrap(), saved);
        assert_eq!(
            std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
            policy
        );
    }
    runtime.shutdown().await;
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
    assert!(app
        .set_local_feature(&here, LocalFeature::OpenAiResponsesWebSocket, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::GoogleDecisions, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::OpenAiDecisions, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_openai_decisions(true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    app.load_session(&visible.to_string()).await.unwrap();
    assert!(!app.bootstrap().await.unwrap().busy);
    assert!(toggle().await.unwrap_err().contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::AnthropicThinkingUpdates, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::OpenAiResponsesWebSocket, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::GoogleDecisions, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_local_feature(&here, LocalFeature::OpenAiDecisions, true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
    assert!(app
        .set_openai_decisions(true)
        .await
        .unwrap_err()
        .contains("Finish running chats"));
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

#[test]
fn google_decisions_preserve_other_provider_keys_and_reject_non_boolean_consent() {
    let setting = LocalFeature::GoogleDecisions;
    let body = "\u{feff}# Keep 世界\r\nopenai_decisions = true\r\n'google_decisions'\t= false # note\r\n[other]\r\ngoogle_decisions = false\r\n";
    let enabled = setting.edit(body, true).unwrap().unwrap();
    assert_eq!(enabled, body.replace("\t= false", "\t= true"));
    assert_eq!(
        setting.edit(&enabled, false).unwrap().as_deref(),
        Some(body)
    );
    assert!(setting.edit(body, false).unwrap().is_none());
    assert!(setting.edit("", false).unwrap().is_none());
    assert_eq!(
        setting
            .edit("openai_decisions = true\n", true)
            .unwrap()
            .unwrap(),
        "google_decisions = true\nopenai_decisions = true\n"
    );
    for invalid in [
        "google_decisions = 'private value'",
        "google_decisions = [true]",
        "google_decisions.enabled = true",
        "google_decisions = 1",
    ] {
        for requested in [false, true] {
            assert_eq!(
                setting.edit(invalid, requested).unwrap_err(),
                "Check your global config before changing this setting."
            );
        }
    }
    let offline =
        crate::settings::build_settings_overview(Path::new("offline"), &toml::Table::new());
    assert!(!offline.google_decisions && !offline.google_decisions_blocked);
    assert!(offline.google_decisions_workspace.is_none());
    let mut legacy = serde_json::to_value(offline).unwrap();
    let fields = legacy.as_object_mut().unwrap();
    assert_eq!(
        fields.remove("openai_decisions_workspace"),
        Some(Value::Null)
    );
    fields.remove("google_decisions");
    fields.remove("google_decisions_blocked");
    let old: crate::dto::SettingsOverview = serde_json::from_value(legacy).unwrap();
    assert!(!old.google_decisions && !old.google_decisions_blocked);
    assert!(old.google_decisions_workspace.is_none());
    assert!(old.openai_decisions_workspace.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn google_decisions_accept_only_the_exact_main_window_request_for_the_current_project() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = fixture.add_workspace("elsewhere");
    let cmd = "set_google_decisions";
    let args = |enabled: bool| json!({"workspacePath":here,"enabled":enabled});
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let path = &fixture.paths.global_config;
    assert!(!path.exists());
    for label in ["settings", "browser-untrusted"] {
        let view = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        assert_eq!(
            invoke_ipc(&view, cmd, args(true)).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    for invalid in [
        json!({}),
        json!({"enabled":true}),
        json!({"workspacePath":here}),
        json!({"workspacePath":"", "enabled":true}),
        json!({"workspacePath":null, "enabled":true}),
        json!({"workspace_path":here, "enabled":true}),
        json!({"workspacePath":here,"enabled":"private value"}),
        json!({"workspacePath":here,"enabled":1}),
        json!({"workspacePath":here,"enabled":null}),
        json!({"workspacePath":here,"enabled":true,"model":"private value"}),
        json!({"workspacePath":workspace_key(&other),"enabled":true}),
    ] {
        let error = invoke_ipc(&main, cmd, invalid).unwrap_err().to_string();
        assert!(!error.contains("private") && !error.contains(&here));
    }
    assert!(invoke_ipc(
        &main,
        "set_local_feature",
        json!({
            "workspacePath":here,"enabled":true,"feature":"google_decisions"
        })
    )
    .is_err());
    let off = invoke_ipc(&main, cmd, args(false)).unwrap();
    assert_eq!(off["google_decisions"], false);
    assert_eq!(off["google_decisions_workspace"], here);
    assert!(!path.exists());
    host.open_workspace(&other.to_string_lossy()).await.unwrap();
    assert!(invoke_ipc(&main, cmd, args(true))
        .unwrap_err()
        .to_string()
        .contains("project changed"));
    assert!(!path.exists());
    let result = invoke_ipc(
        &main,
        cmd,
        json!({"workspacePath":workspace_key(&other),"enabled":true}),
    )
    .unwrap();
    assert_eq!(result["google_decisions"], true);
    assert_eq!(result["google_decisions_workspace"], workspace_key(&other));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "google_decisions = true\n"
    );
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn google_decisions_track_independent_live_vetoes_and_reload_only_the_saved_preference() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let project = fixture.read_workspace_file("opencode.toml");
    let project_config = |choice: &str| format!("google_decisions = {choice}\n{project}");
    fixture.write_workspace_file("opencode.toml", &project_config("true"));
    let original =
        "openai_decisions = true\r\n'google_decisions'  = false # keep\r\nauto_resume = false\r\n";
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, original).unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let id = host.new_session().await.unwrap().session.id;
    let before = host.bootstrap().await.unwrap();
    let request = |enabled: bool| {
        invoke_ipc(
            &main,
            "set_google_decisions",
            json!({"workspacePath":here,"enabled":enabled}),
        )
    };
    let read = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    // A project cannot opt in. A veto or malformed local setting must take
    // effect on the next settings read, even without a runtime reload.
    assert_eq!(read()["google_decisions"], false);
    assert_eq!(host.classification_consent().await, Some((true, false)));
    let enabled = original.replace("false # keep", "true # keep");
    for (choice, blocked) in [
        ("true", false),
        ("false", true),
        ("'not consent'", true),
        ("true", false),
    ] {
        let local = project_config(choice);
        fixture.write_workspace_file("opencode.toml", &local);
        assert_eq!(read()["google_decisions_blocked"], blocked);
        for _ in 0..2 {
            let saved = request(true).unwrap();
            assert_eq!(saved["google_decisions"], true);
            assert_eq!(saved["google_decisions_blocked"], blocked);
            assert_eq!(saved["google_decisions_workspace"], here);
            assert_eq!(saved["openai_decisions"], true);
            assert_eq!(saved["decisions_blocked"], false);
            assert_eq!(saved["auto_resume"], false);
            assert!(!saved.to_string().contains("not consent"));
            assert_eq!(host.classification_consent().await, Some((true, !blocked)));
            assert_eq!(std::fs::read_to_string(path).unwrap(), enabled);
            assert_eq!(fixture.read_workspace_file("opencode.toml"), local);
        }
    }
    std::fs::write(path, original).unwrap();
    // An external save already disabled the switch. An explicit opt-out
    // still has to retire the runtime which was enabled before that save.
    assert_eq!(request(false).unwrap()["google_decisions"], false);
    assert_eq!(host.classification_consent().await, Some((true, false)));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    request(true).unwrap();
    let result = host.set_openai_decisions(false).await.unwrap();
    assert!(!result.openai_decisions && result.google_decisions);
    assert_eq!(host.classification_consent().await, Some((false, true)));
    assert_eq!(request(false).unwrap()["openai_decisions"], false);
    assert_eq!(host.classification_consent().await, Some((false, false)));
    let after = host.bootstrap().await.unwrap();
    assert_eq!(after.session.unwrap().id, id);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.model_id, before.model_id);
    assert_eq!(after.mode, before.mode);
    for broken in [
        "google_decisions = false\nreasoning_effort = 'private bogus'\n",
        "google_decisions = 'private bogus'\n",
        "[private bogus",
    ] {
        std::fs::write(path, broken).unwrap();
        assert!(!request(true).unwrap_err().to_string().contains("private"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
        assert_eq!(host.classification_consent().await, Some((false, false)));
    }
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_decisions_reject_unknown_fields_stale_projects_and_untrusted_windows() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = fixture.add_workspace("next");
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let legacy = "set_openai_decisions";
    let bound = "set_openai_decisions_here";
    let choice = json!({"enabled":true});
    let current = json!({"workspacePath":here,"enabled":true});
    for label in ["settings", "browser-untrusted"] {
        let view = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        for (cmd, args) in [(legacy, &choice), (bound, &current)] {
            assert_eq!(
                invoke_ipc(&view, cmd, args.clone()).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
    for cmd in [legacy, bound] {
        for invalid in [
            json!({}),
            json!({"workspacePath":here}),
            json!({"workspacePath":"","enabled":true}),
            json!({"workspacePath":here,"enabled":"private value"}),
            json!({"workspacePath":here,"enabled":true,"route":"private value"}),
            json!({"enabled":"private value"}),
            json!({"enabled":1}),
            json!({"enabled":null}),
            json!({"enabled":true,"workspace_path":here}),
        ] {
            let error = invoke_ipc(&main, cmd, invalid).unwrap_err().to_string();
            assert!(!error.contains("private") && !error.contains(&here));
        }
    }
    assert!(invoke_ipc(&main, bound, choice.clone()).is_err());
    assert!(invoke_ipc(&main, legacy, current.clone()).is_err());
    assert!(invoke_ipc(
        &main,
        "set_local_feature",
        json!({
            "workspacePath":here,"feature":"openai_decisions","enabled":true
        })
    )
    .is_err());
    assert!(invoke_ipc(&main, "set_classification_here", current.clone()).is_err());
    host.open_workspace(&other.to_string_lossy()).await.unwrap();
    assert!(invoke_ipc(&main, bound, current.clone())
        .unwrap_err()
        .to_string()
        .contains("project changed"));
    assert!(invoke_ipc(&main, legacy, current).is_err());
    let path = &fixture.paths.global_config;
    assert!(!path.exists());
    let saved = invoke_ipc(&main, legacy, choice).unwrap();
    assert_eq!(saved["openai_decisions_workspace"], workspace_key(&other));
    assert_eq!(saved["openai_decisions"], true);
    assert_eq!(saved["google_decisions"], false);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "openai_decisions = true\n"
    );
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openai_decisions_preserve_exact_global_bytes_and_refresh_both_project_vetoes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let project = fixture.read_workspace_file("opencode.toml");
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let preserved = "# Keep 世界\r\n'openai_decisions'  = false # saved\r\ngoogle_decisions = true\r\n[permissions]\r\nshell = 'ask'\r\n";
    let enabled = preserved.replace("false # saved", "true # saved");
    std::fs::write(path, preserved).unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let id = host.new_session().await.unwrap().session.id;
    let before = host.bootstrap().await.unwrap();
    let read = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    let request = |enabled: bool| {
        invoke_ipc(
            &main,
            "set_openai_decisions_here",
            json!({"workspacePath":here,"enabled":enabled}),
        )
    };
    let legacy =
        |enabled: bool| invoke_ipc(&main, "set_openai_decisions", json!({"enabled":enabled}));
    assert_eq!(request(true).unwrap()["openai_decisions"], true);
    assert_eq!(host.classification_consent().await, Some((true, true)));
    for (openai, google, allowed) in [
        ("false", true, false),
        ("true", false, true),
        ("true", true, true),
        ("'private malformed'", false, false),
        ("true", true, true),
    ] {
        let local = format!("openai_decisions = {openai}\ngoogle_decisions = {google}\n{project}");
        fixture.write_workspace_file("opencode.toml", &local);
        let live = read();
        assert_eq!(live["decisions_blocked"], !allowed);
        assert_eq!(live["google_decisions_blocked"], !google);
        for use_legacy in [false, true] {
            let saved = if use_legacy {
                legacy(true)
            } else {
                request(true)
            }
            .unwrap();
            assert_eq!(saved["openai_decisions_workspace"], here);
            assert_eq!(saved["google_decisions_workspace"], here);
            assert_eq!(saved["openai_decisions"], true);
            assert_eq!(saved["google_decisions"], true);
            assert_eq!(saved["decisions_blocked"], !allowed);
            assert_eq!(saved["google_decisions_blocked"], !google);
            assert!(!saved.to_string().contains("private malformed"));
            assert_eq!(host.classification_consent().await, Some((allowed, google)));
            assert_eq!(std::fs::read_to_string(path).unwrap(), enabled);
            assert_eq!(fixture.read_workspace_file("opencode.toml"), local);
        }
    }
    legacy(false).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), preserved);
    assert_eq!(host.classification_consent().await, Some((false, true)));
    request(true).unwrap();
    std::fs::write(path, preserved).unwrap();
    // An earlier external opt-out must retire the stale loaded choice.
    legacy(false).unwrap();
    assert_eq!(host.classification_consent().await, Some((false, true)));
    assert_eq!(std::fs::read_to_string(path).unwrap(), preserved);
    let after = host.bootstrap().await.unwrap();
    assert_eq!(after.session.unwrap().id, id);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.model_id, before.model_id);
    assert_eq!(after.mode, before.mode);
    for broken in [
        "openai_decisions = false\nreasoning_effort = 'private bogus'\n",
        "openai_decisions = 'private bogus'\n",
        "[private bogus",
    ] {
        std::fs::write(path, broken).unwrap();
        for error in [request(true), legacy(true)] {
            assert!(!error.unwrap_err().to_string().contains("private"));
            assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
            assert_eq!(host.classification_consent().await, Some((false, true)));
        }
    }
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
