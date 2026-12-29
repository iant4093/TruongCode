use super::*;
use crate::dto::{CompactionSettings, SummaryBuffer};
use crate::settings::compaction::{edit, CHANGED, INVALID};

fn initial() -> CompactionSettings {
    CompactionSettings {
        native_models: Vec::new(),
        automatic: true,
        background: false,
        model: None,
        buffer: None,
        keep_tokens: None,
    }
}

fn custom() -> CompactionSettings {
    CompactionSettings {
        native_models: Vec::new(),
        automatic: false,
        background: true,
        model: Some(TEST_MODEL.to_owned()),
        buffer: Some(SummaryBuffer::Percentage("12.5%".to_owned())),
        keep_tokens: Some(0),
    }
}

#[test]
fn compaction_edits_preserve_other_toml_keys_comments_and_global_vetoes() {
    for source in [
        "",
        "\u{feff}# Head\r\n# No preferences\r\n",
        "compaction.other = 42\nagents.explore.model='keep'\n",
        "compaction = {keep={note='keep'}} # saved\nagents={explore={model='keep'}}\n",
        "[compaction]\nother = 42 # retain\n[agents.build]\nmodel='keep'\n",
        "auto_compaction=true # veto\nbackground_compaction = false\n[compaction]\nauto=true\nbackground=true\n",
        "[compaction.keep]\nnote='keep'\n[agents.compaction]\nother=true\n",
    ]{
        let saved=edit(source,initial(),custom()).unwrap().unwrap();
        assert_eq!(edit(&saved,custom(),custom()).unwrap(),None);
        assert_eq!(edit(&saved,initial(),custom()),Err(CHANGED));
        let parsed=saved.parse::<toml::Table>().unwrap();
        assert_eq!(parsed["compaction"]["buffer"].as_str(),Some("12.5%"));
        assert_eq!(parsed["compaction"]["keep"]["tokens"].as_integer(),Some(0));
        assert_eq!(parsed["agents"]["compaction"]["model"].as_str(),Some(TEST_MODEL));
        assert_eq!(saved.starts_with('\u{feff}'), source.starts_with('\u{feff}'));
        if source.contains("\r\n"){assert!(!saved.replace("\r\n","").contains('\n'));}
        for text in ["# Head","# saved","# veto","# retain","'keep'","other = 42","other=true"] {
            if source.contains(text){assert!(saved.contains(text),"{saved:?}");}
        }
        let reset=edit(&saved,custom(),initial()).unwrap().unwrap();
        assert_eq!(edit(&reset,initial(),initial()).unwrap(),None);
        if source.contains("auto_compaction="){
            assert!(reset.contains("auto_compaction=true # veto"));
            assert!(reset.contains("background=false"));
        }
    }
    let marked="# top\n[compaction]\n'buffer' = 4 # note\nkeep.tokens = 1\n[agents.explore]\nmodel='stable'\n";
    let mut old = initial();
    old.buffer = Some(SummaryBuffer::Tokens(4));
    old.keep_tokens = Some(1);
    let mut next = old.clone();
    next.buffer = Some(SummaryBuffer::Percentage("8.1250%".into()));
    let saved = edit(marked, old, next).unwrap().unwrap();
    assert_eq!(saved, marked.replace("4 # note", "\"8.125%\" # note"));
}

#[test]
fn compaction_ipc_requires_complete_typed_settings_and_decimal_percentages() {
    let input = serde_json::to_value(initial()).unwrap();
    for key in [
        "model",
        "automatic",
        "background",
        "keep_tokens",
        "buffer",
        "native_models",
    ] {
        let mut partial = input.clone();
        partial.as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<CompactionSettings>(partial).is_err(),
            "{key}"
        );
    }
    for (key, value) in [
        ("extra", json!({})),
        ("native_models", json!(true)),
        ("native_models", json!([true])),
        ("buffer", json!(-1)),
        ("keep_tokens", json!(4294967296_u64)),
        ("automatic", json!(0)),
        ("buffer", json!(3.2)),
    ] {
        let mut invalid = input.clone();
        invalid[key] = value;
        assert!(serde_json::from_value::<CompactionSettings>(invalid).is_err());
    }
    for raw in [
        "00%",
        "0.5%",
        "01%",
        "1e1%",
        "20",
        " 50%",
        "100%",
        "1.%",
        "99.99999999999999999999%",
    ] {
        let mut next = initial();
        next.buffer = Some(SummaryBuffer::Percentage(raw.to_owned()));
        assert_eq!(edit("", initial(), next), Err(INVALID));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_prompt_window_drives_both_manual_and_automatic_settings_previews() {
    for automatic in [true, false] {
        let provider = MockProvider::start(Vec::new()).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let path = &fixture.paths.global_config;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!("[compaction]\nauto={automatic}\nbuffer=16000\n"),
        )
        .unwrap();
        let catalog = fixture.paths.model_catalog.as_deref().unwrap();
        let source = std::fs::read_to_string(catalog).unwrap();
        let changed = source.replace(
            "context_window = 200000",
            "context_window = 200000\nmax_input = 120000",
        );
        std::fs::write(catalog, changed).unwrap();
        let (app, _) = start_runtime(&fixture).await;
        let board = app.bootstrap().await.unwrap();
        let selected = board.models.iter().find(|m| m.id == TEST_MODEL).unwrap();
        assert_eq!(
            (
                selected.context_window,
                selected.max_input,
                selected.max_output
            ),
            (200_000, Some(120_000), 16_384)
        );
        let overview = app.settings_overview().await.unwrap().compaction.unwrap();
        assert_eq!(overview.effective.automatic, automatic);
        assert_eq!(overview.window, Some(120_000));
        assert_eq!(overview.trigger_tokens, automatic.then_some(104_000));
        assert_eq!(provider.request_count(), 0);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_compaction_ipc_keeps_project_vetoes_and_verifies_the_workspace_and_previous_values(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let project=format!("{}\n[agents.compaction]\nmodel = 'untrusted-choice'\n[compaction]\nbackground=false\nkeep.tokens=840\nbuffer=12345\n",fixture.read_workspace_file("opencode.toml"));
    fixture.write_workspace_file("opencode.toml", &project);
    let path = &fixture.paths.global_config;
    let original = "# private-config\nlocal_artifacts = true\n[permissions]\nedit='ask'\n";
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, original).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let chat = runtime.new_session().await.unwrap().session.id;
    let overview = runtime
        .settings_overview()
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(overview.saved, initial());
    assert_eq!(overview.effective.model, None);
    assert_eq!(overview.trigger_tokens, Some(187_655));
    assert_eq!(overview.window, Some(200_000));
    let mut wanted = custom();
    wanted.automatic = true;
    let args = json!({"workspacePath":here,"expected":overview.saved,"settings":wanted});
    assert_eq!(
        invoke_ipc(&detached, "set_compaction", args.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    for bad in [
        json!({"workspacePath":"different","expected":overview.saved,"settings":wanted}),
        json!({"workspacePath":here,"expected":wanted,"settings":wanted}),
        json!({"workspacePath":here,"settings":wanted}),
        json!({"workspacePath":here,"expected":initial(),"settings":CompactionSettings{model:Some("ghost-model".into()),..custom()}}),
    ] {
        let error = invoke_ipc(&main, "set_compaction", bad).unwrap_err();
        assert!(!error.to_string().contains("private-config"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }
    let receipt = invoke_ipc(&main, "set_compaction", args.clone()).unwrap();
    let policy = &receipt["compaction"];
    assert_eq!(policy["saved"], serde_json::to_value(&wanted).unwrap());
    assert_eq!(policy["effective"]["background"], false);
    assert_eq!(policy["effective"]["automatic"], true);
    assert_eq!(policy["effective"]["buffer"], 12345);
    assert_eq!(policy["effective"]["keep_tokens"], 840);
    assert_eq!(policy["effective"]["model"], TEST_MODEL);
    assert_eq!(policy["model_available"], true);
    assert_eq!(policy["trigger_tokens"], 187655);
    assert!(!receipt.to_string().contains("private-config"));
    assert_eq!(runtime.bootstrap().await.unwrap().session.unwrap().id, chat);
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(saved.contains("# private-config") && saved.contains("edit='ask'"));
    assert_eq!(
        invoke_ipc(&main, "set_compaction", args).unwrap_err(),
        CHANGED
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
    assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
    let manual = runtime
        .set_compaction(&here, wanted, custom())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert!(!manual.effective.automatic && !manual.effective.background);
    assert_eq!(manual.trigger_tokens, None);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_summary_model_updates_the_active_runner_without_rerouting_chats_titles_or_explore(
) {
    let main = MockProvider::start(vec![ScriptedTurn::new(text_turn("First answer."))]).await;
    let summaries = MockProvider::start(vec![ScriptedTurn::new(text_turn("Compact facts."))]).await;
    let fixture = WorkspaceFixture::new(&main.base_url);
    write_title_provider_models(
        fixture.paths.model_catalog.as_deref().unwrap(),
        &main.base_url,
        &summaries.base_url,
    );
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "summary-test-key")
        .unwrap();
    let here = workspace_key(&fixture.workspace);
    let (runtime, sink) = start_runtime(&fixture).await;
    let chat = runtime.new_session().await.unwrap().session.id;
    let mut next = custom();
    next.model = Some("title-model".into());
    next.automatic = true;
    next.background = false;
    let overview = runtime
        .set_compaction(&here, initial(), next.clone())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(overview.saved, next);
    assert_eq!(overview.effective, next);
    assert_eq!(overview.trigger_tokens, Some(175000));
    let accepted = runtime.send_prompt("Explain recent tasks").await.unwrap();
    assert_eq!(accepted.session_id, chat);
    wait_for_turn_finished(&sink, chat, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    wait_for_event(&sink,|event|matches!(event, AgentEvent::SessionUpdated{session_id,title:Some(_),..} if *session_id==chat),EVENT_TIMEOUT).await.unwrap();
    assert!(runtime.compact_now().await.unwrap());
    assert!(!runtime.compact_now().await.unwrap());
    assert_eq!(non_title_requests(&main).len(), 1);
    let names = title_requests(&main);
    assert_eq!(names.len(), 1);
    assert!(names[0].contains(CHEAP_MODEL));
    let calls = non_title_requests(&summaries);
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("First answer.") && calls[0].contains("title-model"));
    assert!(title_requests(&summaries).is_empty());
    assert_eq!(runtime.bootstrap().await.unwrap().session.unwrap().id, chat);
    runtime.shutdown().await;
    main.shutdown().await;
    summaries.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_retired_compaction_route_can_be_kept_or_cleared_but_never_newly_selected() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let catalog = fixture.paths.model_catalog.as_deref().unwrap();
    let mut raw = std::fs::read_to_string(catalog).unwrap();
    raw.push_str("\n[[models]]\nid='old'\nprovider='anthropic'\ncontext_window=4096\nmax_output=1024\nretired_replacement='test-model'\n");
    std::fs::write(catalog, raw).unwrap();
    std::fs::write(path, "[agents.compaction]\nmodel = 'old' # retired\n").unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let here = workspace_key(&fixture.workspace);
    let old = app.settings_overview().await.unwrap().compaction.unwrap();
    assert_eq!(old.saved.model.as_deref(), Some("old"));
    assert_eq!(old.effective.model, None);
    assert!(!old.model_available);
    let next = CompactionSettings {
        keep_tokens: Some(300),
        ..old.saved.clone()
    };
    let kept = app
        .set_compaction(&here, old.saved, next.clone())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(kept.saved, next);
    assert!(!kept.model_available);
    let cleared = app
        .set_compaction(&here, next.clone(), initial())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(cleared.effective, initial());
    assert!(cleared.model_available);
    let stable = std::fs::read_to_string(path).unwrap();
    assert!(app.set_compaction(&here, initial(), next).await.is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), stable);
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_edits_guard_hidden_turns_external_changes_and_failed_rebuilds_without_leaking_config(
) {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("working"),
        Duration::from_secs(10),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let original = "# private contents\n";
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, original).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let here = workspace_key(&fixture.workspace);
    let id = app.new_session().await.unwrap().session.id;
    let other = create_history_session(&fixture, &here, "Other");
    let toggle = || {
        app.set_compaction(
            &here,
            initial(),
            CompactionSettings {
                keep_tokens: Some(50),
                ..initial()
            },
        )
    };
    app.send_prompt("working").await.unwrap();
    assert!(toggle().await.unwrap_err().contains("Finish running chats"));
    app.load_session(&other.to_string()).await.unwrap();
    assert!(!app.bootstrap().await.unwrap().busy);
    assert!(toggle().await.unwrap_err().contains("Finish running chats"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    app.load_session(&id.to_string()).await.unwrap();
    app.cancel_turn().await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    for source in [
        "[compaction]\nkeep.tokens=40\n",
        "[compaction]\nbuffer='private-value'\n",
        "[private contents",
    ] {
        std::fs::write(path, source).unwrap();
        let error = toggle().await.unwrap_err();
        assert!(!error.contains("private"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    }
    std::fs::write(path, original).unwrap();
    fixture
        .paths
        .auth_store()
        .remove_api_key("anthropic")
        .unwrap();
    let refused = toggle().await.unwrap_err();
    assert!(!refused.contains("private") && !refused.contains(TEST_API_KEY_ENV));
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    fixture.seed_auth();
    let saved = toggle().await.unwrap().compaction.unwrap();
    assert_eq!(saved.effective.keep_tokens, Some(50));
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, id);
    app.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn native_model_choices_require_full_distinct_exact_ids_and_preserve_toml_annotations() {
    let old = "# top\n[compaction]\nnative_models = [] # private route\nother = 'retained'\n";
    let next = CompactionSettings {
        native_models: vec!["gpt-6.3-astra".into(), "gpt-6-luna".into()],
        ..initial()
    };
    let new = edit(old, initial(), next.clone()).unwrap().unwrap();
    assert!(new.contains("# private route"));
    assert!(new.contains("other = 'retained'"));
    assert_eq!(edit(&new, initial(), initial()), Err(CHANGED));
    assert_eq!(edit(&new, next, initial()).unwrap().as_deref(), Some(old));
    for models in [
        vec!["model", "model"],
        vec![""],
        vec!["all*"],
        vec!["bad\nkey"],
    ] {
        let untrusted = CompactionSettings {
            native_models: models.into_iter().map(str::to_owned).collect(),
            ..initial()
        };
        assert_eq!(edit(old, initial(), untrusted), Err(INVALID));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_compaction_settings_bind_to_real_catalog_entries_and_keep_unknown_routes_private() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        "[compaction]\nnative_models=['private-inactive-model'] # unchanged\n",
    )
    .unwrap();
    let catalog = fixture.paths.model_catalog.as_deref().unwrap();
    let mut raw = std::fs::read_to_string(catalog).unwrap();
    raw.push_str(
        r#"
[[providers]]
id = "openai"
kind = "openai_compat"
base_url = "https://api.openai.com/v1/responses"
api_key_env = "TRUONGCODE_TEST_NATIVE_COMPACTION_KEY"
[[models]]
id = "gpt-6.3-astra"
provider = "openai"
context_window = 128000
max_output = 8192
[[models]]
id = "gpt-4.1"
provider = "openai"
context_window = 128000
max_output = 8192
"#,
    );
    std::fs::write(catalog, raw).unwrap();
    let here = workspace_key(&fixture.workspace);
    let (runtime, _) = start_runtime(&fixture).await;
    let current = runtime
        .settings_overview()
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(current.native_available, ["gpt-6.3-astra"]);
    assert!(current.native_hidden);
    assert!(!current.native_ready);
    assert!(!serde_json::to_string(&current)
        .unwrap()
        .contains("private-inactive-model"));
    let on = CompactionSettings {
        native_models: vec!["gpt-6.3-astra".into()],
        ..initial()
    };
    assert!(runtime
        .set_compaction(&here, initial(), on.clone())
        .await
        .is_err());
    fixture
        .paths
        .auth_store()
        .save_api_key("openai", "fake-route-credential")
        .unwrap();
    for model in ["gpt-4.1", "private-inactive-model", TEST_MODEL, "missing"] {
        let invalid = CompactionSettings {
            native_models: vec![model.into()],
            ..initial()
        };
        assert!(runtime
            .set_compaction(&here, initial(), invalid)
            .await
            .is_err());
    }
    let enabled = runtime
        .set_compaction(&here, initial(), on.clone())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert!(enabled.native_ready && enabled.native_hidden);
    assert!(!enabled.native_active);
    assert_eq!(enabled.saved, on);
    assert_eq!(enabled.effective.native_models, on.native_models);
    let safe = serde_json::to_string(&enabled).unwrap();
    assert!(!safe.contains("private-inactive-model") && !safe.contains("fake-route-credential"));
    let out = std::fs::read_to_string(path).unwrap();
    assert!(out.contains("private-inactive-model") && out.contains("# unchanged"));
    assert_eq!(
        runtime
            .set_compaction(&here, initial(), initial())
            .await
            .unwrap_err(),
        CHANGED
    );
    let cleared = runtime
        .set_compaction(&here, on, initial())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(cleared.saved, initial());
    let config = std::fs::read_to_string(path)
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert_eq!(
        config["compaction"]["native_models"].as_array().unwrap(),
        &[toml::Value::String("private-inactive-model".into())]
    );
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_compaction_validates_each_model_against_its_own_account() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let catalog = fixture.paths.model_catalog.as_deref().unwrap();
    let mut raw = std::fs::read_to_string(catalog).unwrap();
    for (name, base, id) in [
        (
            "openai",
            "https://api.openai.com/v1/responses",
            "gpt-6.3-astra",
        ),
        ("xai", "https://api.x.ai/v1", "grok-4.7"),
    ] {
        raw.push_str(&format!(
            r#"
[[providers]]
id = "{name}"
kind = "openai_compat"
base_url = "{base}"
api_key_env = "TRUONGCODE_TEST_NATIVE_{name}_KEY"
[[models]]
id = "{id}"
provider = "{name}"
context_window = 128000
max_output = 8192
"#
        ));
    }
    std::fs::write(catalog, raw).unwrap();
    let auth = fixture.paths.auth_store();
    auth.save_api_key("openai", "private-openai-test").unwrap();
    let here = workspace_key(&fixture.workspace);
    let (runtime, _) = start_runtime(&fixture).await;
    let current = runtime
        .settings_overview()
        .await
        .unwrap()
        .compaction
        .unwrap();
    let view = serde_json::to_value(&current).unwrap();
    assert!(current.native_ready);
    assert_eq!(current.native_routes.len(), 2);
    assert!(current
        .native_routes
        .iter()
        .any(|r| r.provider == "openai" && r.model == "gpt-6.3-astra" && r.ready));
    assert!(current
        .native_routes
        .iter()
        .any(|r| r.provider == "xai" && r.model == "grok-4.7" && !r.ready));
    assert!(!view.to_string().contains("private-openai-test"));
    let both = CompactionSettings {
        native_models: vec!["gpt-6.3-astra".into(), "grok-4.7".into()],
        ..initial()
    };
    assert!(runtime
        .set_compaction(&here, initial(), both.clone())
        .await
        .is_err());
    let after = runtime
        .settings_overview()
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(after.saved, initial());
    auth.save_api_key("xai", "private-grok-test").unwrap();
    let enabled = runtime
        .set_compaction(&here, initial(), both.clone())
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(enabled.effective.native_models, both.native_models);
    assert!(enabled.native_routes.iter().all(|r| r.ready && !r.active));
    assert!(!serde_json::to_string(&enabled)
        .unwrap()
        .contains("private-grok-test"));
    assert!(auth.remove_api_key("openai").unwrap());
    let partial = runtime
        .settings_overview()
        .await
        .unwrap()
        .compaction
        .unwrap();
    assert_eq!(partial.saved, both);
    assert_eq!(partial.effective.native_models, ["grok-4.7"]);
    assert!(partial.native_ready);
    assert!(partial
        .native_routes
        .iter()
        .any(|r| r.provider == "openai" && !r.ready));
    runtime
        .set_compaction(&here, both, initial())
        .await
        .unwrap();
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_ipc_requires_the_same_visible_chat_and_route_before_sending_history() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("A private reply.")),
        ScriptedTurn::new(text_turn("Summary of that reply.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let sent = runtime
        .send_prompt("Review a private change")
        .await
        .unwrap();
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::SessionUpdated { title: Some(_), .. }),
        EVENT_TIMEOUT,
    )
    .await
    .unwrap();
    let display = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let row = display.session.unwrap();
    let target = json!({
        "chat": { "session_id": row.id, "workspace": display.workspace_path, "agent": display.agent,
            "model": display.model_id },
        "created_at": row.created_at, "session_model": row.model_id, "mode": display.mode
    });
    let before = provider.request_count();
    let compact = |args| invoke_ipc(&webview, "compact_now", args);
    let check_rejected = |args| {
        let message = compact(args).unwrap_err();
        assert!(
            message
                .as_str()
                .is_some_and(|text| text.contains("chat changed")),
            "{message}"
        );
        assert_eq!(provider.request_count(), before);
    };
    check_rejected(json!({}));
    check_rejected(json!({"target": null}));
    for (key, value) in [
        ("/chat/session_id", json!(Uuid::new_v4())),
        ("/chat/workspace", json!("another checkout")),
        ("/chat/agent", json!("other")),
        ("/chat/model", json!("different-effective")),
        ("/session_model", json!("different-base")),
        ("/created_at", json!(row.created_at + 1)),
        ("/mode", json!("plan")),
    ] {
        let mut stale = target.clone();
        *stale.pointer_mut(key).unwrap() = value;
        check_rejected(json!({"target": stale}));
    }
    let db = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    let reviewed = json!({"target":target});
    db.set_session_archived(row.id, true).unwrap();
    check_rejected(reviewed.clone());
    db.set_session_archived(row.id, false).unwrap();
    db.update_session_mode(row.id, AgentMode::Plan).unwrap();
    check_rejected(reviewed.clone());
    db.update_session_mode(row.id, row.mode).unwrap();
    db.update_session_model(row.id, "different-stored-model")
        .unwrap();
    check_rejected(reviewed.clone());
    db.update_session_model(row.id, &row.model_id).unwrap();
    db.set_session_agent(row.id, Some("other")).unwrap();
    check_rejected(reviewed.clone());
    db.set_session_agent(row.id, None).unwrap();
    // A title-only update does not redirect history. A stale command must
    // not consume the summary or leave the display transition locked.
    db.update_session_title(row.id, "Renamed chat").unwrap();
    assert_eq!(compact(reviewed.clone()).unwrap(), json!(true));
    assert_eq!(provider.request_count(), before + 1);
    assert_eq!(compact(reviewed).unwrap(), json!(false));
    assert_eq!(provider.request_count(), before + 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_rechecks_a_reverted_edit_while_awaiting_a_summary_and_keeps_title_changes() {
    let (first, release) = ScriptedTurn::gated(text_turn("A stale summary."));
    let (retry, finish) = ScriptedTurn::gated(text_turn("Reviewed summary."));
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("A private reply.")),
        first,
        retry,
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let id = runtime
        .send_prompt("Summarize my change")
        .await
        .unwrap()
        .session_id;
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    let row = wait_until_idle(&runtime, EVENT_TIMEOUT)
        .await
        .session
        .unwrap();
    let db = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    let before = db.load_messages(id).unwrap();
    let begin = || {
        let display = Arc::clone(&runtime);
        tokio::spawn(async move { display.compact_now().await })
    };
    let pending = begin();
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert!(runtime
        .compact_now()
        .await
        .unwrap_err()
        .contains("in progress"));
    db.update_session_model(id, "other").unwrap();
    db.update_session_model(id, &row.model_id).unwrap();
    release.send(()).unwrap();
    let error = pending.await.unwrap().unwrap_err();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(db.load_messages(id).unwrap(), before);
    let pending = begin();
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    db.update_session_title(id, "A better title").unwrap();
    finish.send(()).unwrap();
    assert!(pending.await.unwrap().unwrap());
    let saved = db.load_messages(id).unwrap();
    assert_eq!(saved.len(), before.len() + 1);
    assert_eq!(&saved[..before.len()], before);
    assert!(
        matches!(saved.last().unwrap().parts.as_slice(), [MessagePart::Compaction{summary, ..}] if summary == "Reviewed summary.")
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_dropping_inflight_request_releases_transition_and_keeps_chat_usable() {
    let (pending, release) = ScriptedTurn::gated(text_turn("Cancelled summary."));
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("A reply.")),
        pending,
        ScriptedTurn::new(text_turn("New summary.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let id = runtime
        .send_prompt("Existing context")
        .await
        .unwrap()
        .session_id;
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let display = Arc::clone(&runtime);
    let task = tokio::spawn(async move { display.compact_now().await });
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let _ = release.send(());
    assert!(runtime.compact_now().await.unwrap());
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_shutdown_cancels_the_displayed_runner_without_accepting_a_late_summary() {
    let (pending, release) = ScriptedTurn::gated(text_turn("Summary after shutdown."));
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("A reply.")), pending]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let id = runtime
        .send_prompt("Keep this chat")
        .await
        .unwrap()
        .session_id;
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let db = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    let original = db.load_messages(id).unwrap();
    let display = Arc::clone(&runtime);
    let task = tokio::spawn(async move { display.compact_now().await });
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    let outcome = tokio::time::timeout(EVENT_TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();
    assert!(outcome.is_err(), "{outcome:?}");
    let _ = release.send(());
    assert_eq!(db.load_messages(id).unwrap(), original);
    assert!(runtime
        .compact_now()
        .await
        .unwrap_err()
        .contains("shut down"));
    provider.shutdown().await;
}
