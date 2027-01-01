use super::session_effort::picker_target;
use super::*;
use crate::app::PickerTarget;
use crate::remote::{RemoteBackend, RemoteModelChoice};

fn reviewed(snapshot: &WorkspaceSnapshot) -> PickerTarget {
    PickerTarget {
        owner: picker_target(snapshot),
        picker: Some(snapshot.picker.clone().unwrap()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picker_owner_ipc_checks_the_rendered_mode_agent_effort_and_generation() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(
        &fixture,
        "critic",
        "---\ndescription: Review drafts\nmode: primary\n---\nCheck the details.\n",
    );
    let (app, _) = start_runtime(&fixture).await;
    let draft = app.begin_new_thread().await.unwrap();
    let detail = app.new_session().await.unwrap();
    let view = app.bootstrap().await.unwrap();
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(detail.picker, view.picker);
    assert_ne!(draft.picker.as_ref().unwrap().owner, picker.owner);
    assert_eq!(draft.picker.as_ref().unwrap().catalog, picker.catalog);
    for value in [&picker.owner, &picker.catalog] {
        assert_eq!(value.len(), 64);
        assert!(value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
    }
    let host = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    host.manage(Arc::clone(&app));
    let window = WebviewWindowBuilder::new(&host, "main", Default::default())
        .build()
        .unwrap();
    let target = json!({"session_id": detail.session.id, "workspace": view.workspace_path,
        "agent": view.agent, "model": view.model_id});
    let requests = [
        ("set_model", json!({"modelId": TEST_MODEL})),
        ("set_model", json!({"modelId": CHEAP_MODEL})),
        ("set_agent", json!({"agentId": "critic"})),
        ("set_reasoning_effort", json!({"effort": "high"})),
    ];
    let settings = std::fs::read(&fixture.paths.global_config).ok();
    for (name, mut args) in requests.clone() {
        args["picker"] = json!(picker);
        assert!(invoke_ipc(&window, name, args.clone()).is_err());
        args["target"] = target.clone();
        args["picker"]["owner"] = json!("f".repeat(64));
        assert!(invoke_ipc(&window, name, args).is_err());
    }
    app.switch_mode(AgentMode::Plan).await.unwrap();
    let planned = app.bootstrap().await.unwrap();
    assert_ne!(planned.picker, view.picker);
    assert_eq!(picker_target(&planned), picker_target(&view));
    for (name, mut args) in requests {
        args["picker"] = json!(picker);
        args["target"] = target.clone();
        assert!(invoke_ipc(&window, name, args).is_err());
    }
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), settings);
    let changed = invoke_ipc(
        &window,
        "set_reasoning_effort",
        json!({
            "target":target, "picker":planned.picker, "effort":"high"
        }),
    )
    .unwrap();
    assert_eq!(changed["reasoning_effort"], "high");
    assert_ne!(changed["picker"], json!(planned.picker));
    assert!(invoke_ipc(
        &window,
        "set_agent",
        json!({
            "target":target, "picker":planned.picker, "agentId":"critic"
        })
    )
    .is_err());
    let selected = invoke_ipc(
        &window,
        "set_agent",
        json!({
            "target":target, "picker":changed["picker"], "agentId":"critic"
        }),
    )
    .unwrap();
    assert_eq!(selected["agent"], "critic");
    assert_ne!(selected["picker"], changed["picker"]);
    let live = app.bootstrap().await.unwrap();
    app.remember_previous_creation().await;
    assert!(app
        .select_agent("build", Some(reviewed(&live)))
        .await
        .is_err());
    assert!(app.bootstrap().await.unwrap().picker.is_none());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picker_owner_permits_a_price_and_title_refresh_without_renewing_approval() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    app.new_session().await.unwrap();
    let before = app.bootstrap().await.unwrap();
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let cheaper = original.replace("input_cost_per_mtok = 0.5", "input_cost_per_mtok = 0.25");
    assert_ne!(original, cheaper);
    std::fs::write(path, cheaper).unwrap();
    app.rename_session("A better title").await.unwrap();
    let refreshed = app.reload_workspace(picker_target(&before)).await.unwrap();
    assert_ne!(refreshed.models, before.models);
    assert_eq!(refreshed.picker, before.picker);
    let result = app
        .select_model(CHEAP_MODEL, None, Some(reviewed(&before)))
        .await
        .unwrap();
    assert_eq!(result.model_id, CHEAP_MODEL);
    assert_ne!(result.picker, before.picker);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picker_owner_refuses_replaced_destination_and_active_routes_even_if_ids_match() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    app.new_session().await.unwrap();
    let before = app.bootstrap().await.unwrap();
    let settings = std::fs::read(&fixture.paths.global_config).ok();
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let change_provider = |id: &str| {
        let old = format!("id = \"{id}\"\nprovider = \"anthropic\"");
        let new = format!("id = \"{id}\"\nprovider = \"openai\"");
        let text = original.replace(&old, &new);
        assert_ne!(text, original);
        std::fs::write(path, text).unwrap();
    };
    change_provider(CHEAP_MODEL);
    // The effort affects the active route only. A rebuild that silently
    // changes the other displayed route must still abort and roll back.
    assert!(app
        .select_effort(Some("high"), Some(reviewed(&before)))
        .await
        .is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), settings);
    let destination = app.reload_workspace(picker_target(&before)).await.unwrap();
    assert_eq!(picker_target(&destination), picker_target(&before));
    assert_eq!(
        destination.picker.as_ref().unwrap().owner,
        before.picker.as_ref().unwrap().owner
    );
    assert_ne!(
        destination.picker.as_ref().unwrap().catalog,
        before.picker.as_ref().unwrap().catalog
    );
    assert!(app
        .apply_model_choice(
            reviewed(&before),
            RemoteModelChoice::Model {
                id: CHEAP_MODEL.into(),
                preset: None
            }
        )
        .await
        .is_err());
    change_provider(TEST_MODEL);
    let active = app
        .reload_workspace(picker_target(&destination))
        .await
        .unwrap();
    assert_eq!(picker_target(&active), picker_target(&before));
    assert_ne!(
        active.picker.as_ref().unwrap().owner,
        before.picker.as_ref().unwrap().owner
    );
    assert!(app
        .select_model(TEST_MODEL, None, Some(reviewed(&before)))
        .await
        .is_err());
    assert!(app
        .apply_model_choice(
            reviewed(&before),
            RemoteModelChoice::Effort(Some("high".into()))
        )
        .await
        .is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), settings);
    app.apply_model_choice(
        reviewed(&active),
        RemoteModelChoice::Effort(Some("high".into())),
    )
    .await
    .unwrap();
    assert_eq!(
        app.bootstrap().await.unwrap().reasoning_effort,
        Some(ReasoningEffort::High)
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}
