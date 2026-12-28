use super::*;
use crate::dto::ProviderProfiles;

async fn accounts(app: &AppRuntime) -> ProviderProfiles {
    app.settings_overview()
        .await
        .unwrap()
        .provider_profiles
        .unwrap()
}

#[tokio::test]
async fn profile_receipts_are_opaque_and_change_on_rotation_navigation_or_workspace_switch() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    let (app, _) = start_runtime(&fixture).await;
    let empty = app.settings_overview().await.unwrap();
    assert!(empty.provider_profiles.is_none());
    assert!(serde_json::to_value(&empty)
        .unwrap()
        .get("provider_profiles")
        .is_none());
    store
        .save_profile("anthropic", "work", "alternate-local-provider-key")
        .unwrap();
    let original = accounts(&app).await;
    assert_eq!(original.workspace_path, workspace_key(&fixture.workspace));
    let visible = serde_json::to_value(&original).unwrap();
    assert_eq!(visible["providers"][0]["provider_id"], "anthropic");
    assert_eq!(visible["providers"][0]["active"], "work");
    assert_eq!(visible["providers"][0]["environment_override"], false);
    let choices = visible["providers"][0]["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 2);
    assert!(choices.contains(&json!("default")) && choices.contains(&json!("work")));
    assert!(Uuid::parse_str(&original.revision).is_ok());
    assert!(!visible.to_string().contains("provider-key"));
    assert!(!visible.to_string().contains("desktop-test-key"));
    assert_eq!(accounts(&app).await, original);
    store
        .save_profile("anthropic", "work", "rotated-local-provider-key")
        .unwrap();
    let rotated = accounts(&app).await;
    assert_ne!(rotated.revision, original.revision);
    assert_eq!(rotated.providers, original.providers);
    app.disconnect_reviews(false);
    let reloaded = accounts(&app).await;
    assert_ne!(reloaded.revision, rotated.revision);
    let next = fixture.add_workspace("second");
    app.open_workspace(next.to_str().unwrap()).await.unwrap();
    let changed = accounts(&app).await;
    assert_ne!(changed.revision, reloaded.revision);
    assert_eq!(changed.workspace_path, workspace_key(&next));
    assert_eq!(changed.providers, rotated.providers);
    assert!(app.bootstrap().await.unwrap().sessions.is_empty());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

use crate::app::account_settings::{Selection, CHANGED};

fn switch(review: &ProviderProfiles, provider: &str, label: &str) -> Selection {
    Selection {
        workspace_path: review.workspace_path.clone(),
        revision: review.revision.clone(),
        provider_id: provider.into(),
        profile: label.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switch_profile_ipc_preserves_the_current_chat_and_routes_the_next_prompt_to_the_reviewed_account(
) {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("SUCCESS"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store
        .save_profile("anthropic", "work", "alternate-local-provider-key")
        .unwrap();
    let project = std::fs::read(&fixture.paths.project_config).unwrap();
    let desktop = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (app, sink) = start_runtime(&fixture).await;
    desktop.manage(Arc::clone(&app));
    let main = WebviewWindowBuilder::new(&desktop, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&desktop, "settings", Default::default())
        .build()
        .unwrap();
    let chat = app.new_session().await.unwrap().session.id;
    app.switch_mode(AgentMode::Plan).await.unwrap();
    let before = app.bootstrap().await.unwrap();
    let reviewed = accounts(&app).await;
    let args = json!({"request":{"workspace_path":reviewed.workspace_path,"revision":reviewed.revision,
        "provider_id":"anthropic","profile":"default"}});
    let command = "switch_provider_profile";
    assert_eq!(
        invoke_ipc(&detached, command, args.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    for (field, replacement) in [
        ("provider_id", "other"),
        ("provider_id", "Anthropic"),
        ("profile", "Default"),
        ("profile", " work"),
        ("profile", "alternate-local-provider-key"),
        ("revision", "other"),
        ("workspace_path", "other"),
    ] {
        let mut invalid = args.clone();
        invalid["request"][field] = json!(replacement);
        assert_eq!(invoke_ipc(&main, command, invalid).unwrap_err(), CHANGED);
        assert_eq!(
            store.load().unwrap().providers["anthropic"].active_profile(),
            "work"
        );
    }
    let receipt = invoke_ipc(&main, command, args.clone()).unwrap();
    assert_eq!(
        receipt["provider_profiles"]["providers"][0]["active"],
        "default"
    );
    assert_ne!(receipt["provider_profiles"]["revision"], reviewed.revision);
    for secret in ["desktop-test-key", "alternate-local-provider-key"] {
        assert!(!receipt.to_string().contains(secret));
    }
    assert_eq!(invoke_ipc(&main, command, args).unwrap_err(), CHANGED);
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "default"
    );
    assert!(!fixture.paths.global_config.exists());
    assert_eq!(
        std::fs::read(&fixture.paths.project_config).unwrap(),
        project
    );
    let after = app.bootstrap().await.unwrap();
    assert_eq!(after.session.unwrap().id, chat);
    assert_eq!(after.mode, AgentMode::Plan);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.model_id, before.model_id);
    assert!(after.messages.is_empty() && after.sessions.len() == 1);
    assert!(provider.requests().is_empty());
    let sent = app.send_prompt("Explain a change").await.unwrap();
    assert_eq!(sent.session_id, chat);
    wait_for_turn_finished(&sink, chat, EVENT_TIMEOUT).await;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let heads = provider.request_heads();
    assert!(!heads.is_empty());
    assert!(heads.iter().all(|head| head
        .to_ascii_lowercase()
        .contains("x-api-key: desktop-test-key")
        && !head.contains("alternate-local-provider-key")));
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_profile_switch_rejects_stale_account_bytes_catalog_changes_and_retired_windows() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store
        .save_profile("anthropic", "work", "alternate-local-provider-key")
        .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let row = accounts(&app).await;
    store
        .save_profile("anthropic", "work", "replacement-key-for-work")
        .unwrap();
    assert_eq!(
        app.switch_provider_profile(switch(&row, "anthropic", "default"))
            .await
            .unwrap_err(),
        CHANGED
    );
    let row = accounts(&app).await;
    let unchanged = app
        .switch_provider_profile(switch(&row, "anthropic", "work"))
        .await
        .unwrap();
    assert_eq!(unchanged.provider_profiles, Some(row.clone()));
    app.disconnect_reviews(false);
    assert_eq!(
        app.switch_provider_profile(switch(&row, "anthropic", "default"))
            .await
            .unwrap_err(),
        CHANGED
    );
    let row = accounts(&app).await;
    let path = fixture.paths.model_catalog.as_deref().unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    write_models(path, "http://127.0.0.1:1");
    assert_eq!(
        app.switch_provider_profile(switch(&row, "anthropic", "default"))
            .await
            .unwrap_err(),
        CHANGED
    );
    std::fs::write(path, text).unwrap();
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "work"
    );
    let next = fixture.add_workspace("other");
    app.open_workspace(next.to_str().unwrap()).await.unwrap();
    assert_eq!(
        app.switch_provider_profile(switch(&row, "anthropic", "default"))
            .await
            .unwrap_err(),
        CHANGED
    );
    let current = accounts(&app).await;
    let newer = app
        .switch_provider_profile(switch(&current, "anthropic", "default"))
        .await
        .unwrap();
    assert_eq!(
        newer.provider_profiles.unwrap().providers[0].active,
        "default"
    );
    assert!(app.bootstrap().await.unwrap().sessions.is_empty());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn switching_an_unrelated_provider_restores_its_exact_account_after_failed_chat_rebuild() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_title_provider_models(
        fixture.paths.model_catalog.as_deref().unwrap(),
        &provider.base_url,
        &provider.base_url,
    );
    let store = fixture.paths.auth_store();
    store
        .save_api_key("titleprov", "sample-title-provider-key")
        .unwrap();
    store
        .save_profile("titleprov", "work", "alternate-title-provider-key")
        .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let chat = app.new_session().await.unwrap().session.id;
    let row = accounts(&app).await;
    store.remove_api_key("anthropic").unwrap();
    let before = store.load().unwrap();
    let error = app
        .switch_provider_profile(switch(&row, "titleprov", "default"))
        .await
        .unwrap_err();
    assert!(error.contains("previous account"));
    assert!(!error.contains("provider-key") && !error.contains(TEST_API_KEY_ENV));
    assert_eq!(store.load().unwrap(), before);
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, chat);
    fixture.seed_auth();
    let current = accounts(&app).await;
    app.switch_provider_profile(switch(&current, "titleprov", "default"))
        .await
        .unwrap();
    assert_eq!(
        store.load().unwrap().providers["titleprov"].active_profile(),
        "default"
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_hidden_turn_blocks_account_changed_in_a_different_tab() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("waiting"),
        Duration::from_secs(12),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store
        .save_profile("anthropic", "work", "alternate-local-provider-key")
        .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let other = create_history_session(&fixture, &workspace_key(&fixture.workspace), "other");
    app.send_prompt("slow request").await.unwrap();
    app.load_session(&other.to_string()).await.unwrap();
    assert!(!app.bootstrap().await.unwrap().busy);
    let row = accounts(&app).await;
    let error = app
        .switch_provider_profile(switch(&row, "anthropic", "default"))
        .await
        .unwrap_err();
    assert!(error.contains("running chats"));
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "work"
    );
    app.load_session(&id.to_string()).await.unwrap();
    app.cancel_turn().await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    app.shutdown().await;
    provider.shutdown().await;
}
