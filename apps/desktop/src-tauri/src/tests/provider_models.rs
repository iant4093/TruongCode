use super::*;
use crate::app::{provider_models::Preview, EffortTarget};
use opencode_integrations::config::{
    catalog_for,
    discovery::{self, DiscoveredModel, Source},
};

const REMOTE: &str = "sample/new-language-model";
const KEY: &str = "public-list-local-only-test-937";

async fn start() -> (SetupFixture, Arc<AppRuntime>) {
    let mut fixture = SetupFixture::new("http://127.0.0.1:9");
    let external = fixture.paths.model_catalog.take().unwrap();
    // Keep the working chat on the private fixture. Only the gateway
    // descriptors come from the bundled catalog. No remote calls occur.
    std::fs::create_dir_all(&fixture.paths.global_config_dir).unwrap();
    let text = format!(
        "# keep user overlay\n{}",
        std::fs::read_to_string(external).unwrap()
    );
    opencode_tui::tui::commit_preference_change(
        &fixture.paths.user_model_catalog(),
        None,
        Some(&text),
    )
    .unwrap();
    std::fs::write(
        &fixture.paths.global_config,
        format!("default_model = '{TEST_MODEL}'\n"),
    )
    .unwrap();
    fixture
        .auth()
        .save_api_key("anthropic", "local-fixture-key")
        .unwrap();
    fixture.auth().save_api_key("openrouter", KEY).unwrap();
    fixture
        .auth()
        .save_api_key("vercel", "another-fixture-provider")
        .unwrap();
    let app = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    assert_eq!(app.snapshot().await.unwrap().model_id, TEST_MODEL);
    (fixture, app)
}

async fn target(app: &AppRuntime) -> EffortTarget {
    let view = app.snapshot().await.unwrap();
    EffortTarget {
        session_id: view.session.map(|s| s.id),
        workspace: view.workspace_path,
        agent: view.agent,
        model: view.model_id,
    }
}

fn sample(id: &str) -> discovery::Preview {
    discovery::Preview {
        source: Source::Models,
        omitted: 3,
        models: vec![DiscoveredModel {
            id: id.into(),
            upstream: None,
            context_window: Some(256_000),
            max_input: Some(220_000),
            max_output: Some(20_000),
            tools: Some(true),
            vision: Some(true),
            pdf: Some(true),
            reasoning: Some(false),
            efforts: None,
            input_cost_per_mtok: Some(0.012),
            output_cost_per_mtok: Some(0.05),
        }],
    }
}

async fn prepare(app: &AppRuntime, provider: &str) -> Preview {
    app.preview_provider_models_with(provider, target(app).await, |request| async move {
        request.project(sample(REMOTE))
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn public_model_addition_refreshes_choices_but_preserves_session_defaults_and_both_profiles()
{
    let (fixture, app) = start().await;
    let session = app.new_session().await.unwrap().session;
    let before = target(&app).await;
    let setup = app.setup_info().await.unwrap();
    let provider = setup
        .providers
        .iter()
        .find(|p| p.id == "openrouter")
        .unwrap();
    assert!(provider.public_models);
    assert!(
        !setup
            .providers
            .iter()
            .find(|p| p.id == "anthropic")
            .unwrap()
            .public_models
    );
    let path = fixture.paths.user_model_catalog();
    let original = std::fs::read(&path).unwrap();
    let global = fixture.global_config();
    let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
    let preview = prepare(&app, "openrouter").await;
    assert_eq!(preview.omitted, 3);
    let id = preview.review_id;
    let json = serde_json::to_value(preview).unwrap();
    assert_eq!(json["models"][0]["maxInput"], 220_000);
    assert_eq!(json["models"][0]["localId"], REMOTE);
    assert!(!json.to_string().contains(KEY));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let result = app.add_provider_model(id, REMOTE.into()).await.unwrap();
    assert_eq!(result.added_model_id, REMOTE);
    let row = result.models.iter().find(|m| m.id == REMOTE).unwrap();
    assert_eq!(
        (row.provider.as_str(), row.max_output, row.max_input),
        ("openrouter", 20_000, Some(220_000))
    );
    assert!(!row.pricing_unknown);
    let added = result
        .setup
        .providers
        .iter()
        .find(|p| p.id == "openrouter")
        .unwrap();
    assert!(added.models.iter().any(|m| m.id == REMOTE));
    assert_eq!(added.recommended_model, provider.recommended_model);
    assert_eq!(result.setup.configured_model, setup.configured_model);
    assert_eq!(target(&app).await, before);
    assert_eq!(
        app.snapshot().await.unwrap().session.unwrap().id,
        session.id
    );
    assert!(app.add_provider_model(id, REMOTE.into()).await.is_err());
    let prior = app.list_models().await.unwrap().len();
    let second = prepare(&app, "vercel").await;
    let alias = format!("vercel/{REMOTE}");
    assert_eq!(second.models[0].local_id(), alias);
    let second = app
        .add_provider_model(second.review_id, REMOTE.into())
        .await
        .unwrap();
    assert_eq!(second.added_model_id, alias);
    assert_eq!(app.list_models().await.unwrap().len(), prior + 1);
    let catalog = catalog_for(&fixture.paths).unwrap();
    assert_eq!(catalog.model(REMOTE).unwrap().provider, "openrouter");
    assert_eq!(
        catalog.provider("vercel").unwrap().model_aliases[&alias],
        REMOTE
    );
    assert_eq!(fixture.global_config(), global);
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
    assert_eq!(target(&app).await, before);
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(saved.contains("# keep user overlay") && !saved.contains(KEY));
    app.shutdown().await;
}

#[tokio::test]
async fn stale_provider_review_cannot_switch_accounts_projects_or_overwrite_comments() {
    let (fixture, app) = start().await;
    let path = fixture.paths.user_model_catalog();
    let original = std::fs::read_to_string(&path).unwrap();
    let stale = prepare(&app, "openrouter").await;
    let current = prepare(&app, "openrouter").await;
    app.cancel_model_setup(stale.review_id).await;
    assert!(app
        .add_provider_model(stale.review_id, REMOTE.into())
        .await
        .is_err());
    assert!(app
        .add_provider_model(current.review_id, "not-listed".into())
        .await
        .is_err());
    assert!(app
        .add_provider_model(current.review_id, REMOTE.into())
        .await
        .is_err());
    let switched = prepare(&app, "openrouter").await;
    app.new_session().await.unwrap();
    assert!(app
        .add_provider_model(switched.review_id, REMOTE.into())
        .await
        .is_err());
    let document = prepare(&app, "openrouter").await;
    app.disconnect_reviews(false);
    assert!(app
        .add_provider_model(document.review_id, REMOTE.into())
        .await
        .is_err());
    let profile = prepare(&app, "openrouter").await;
    fixture
        .auth()
        .save_api_key("openrouter", "a-different-profile")
        .unwrap();
    assert!(app
        .add_provider_model(profile.review_id, REMOTE.into())
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let changed = prepare(&app, "openrouter").await;
    let appended = format!("{original}\n# user edit\n");
    opencode_tui::tui::commit_preference_change(&path, Some(&original), Some(&appended)).unwrap();
    assert!(app
        .add_provider_model(changed.review_id, REMOTE.into())
        .await
        .is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), appended);
    assert!(app
        .list_models()
        .await
        .unwrap()
        .iter()
        .all(|m| m.id != REMOTE));
    app.shutdown().await;
}

#[tokio::test]
async fn anonymous_preview_rejects_wrong_routes_credential_labels_and_late_responses() {
    let (_fixture, app) = start().await;
    let t = target(&app).await;
    for provider in [
        "anthropic",
        "openrouter/",
        "https://openrouter.ai/api/v1",
        "missing",
    ] {
        assert!(app
            .preview_provider_models_with(provider, t.clone(), |_| async {
                panic!("non-public route reached discovery")
            })
            .await
            .is_err());
    }
    let blocked = app
        .preview_provider_models_with("openrouter", t.clone(), |request| async move {
            request.project(sample(&format!("sample/{KEY}")))
        })
        .await;
    assert!(blocked.is_err());
    let wait = app
        .preview_provider_models_with("openrouter", t, |request| async {
            let newer = prepare(&app, "vercel").await;
            app.cancel_model_setup(newer.review_id).await;
            request.project(sample(REMOTE))
        })
        .await;
    assert!(wait.is_err());
    assert!(app
        .list_models()
        .await
        .unwrap()
        .iter()
        .all(|m| m.id != REMOTE));
    app.shutdown().await;
}

// The synchronous mock IPC bridge blocks its caller while the command
// reloads the runtime. Keep workers available for the old display to retire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn main_ipc_uses_only_the_reviewed_model_and_honors_provider_cancel() {
    let (_fixture, runtime) = start().await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let complete = |id: Uuid| {
        invoke_ipc(
            &view,
            "add_provider_model",
            json!({"reviewId":id,"modelId":REMOTE}),
        )
    };
    let id = prepare(&runtime, "vercel").await.review_id;
    invoke_ipc(&view, "cancel_provider_models", json!({"reviewId":id})).unwrap();
    assert!(complete(id).is_err());
    let id = prepare(&runtime, "vercel").await.review_id;
    let result = complete(id).unwrap();
    assert_eq!(result["added_model_id"], REMOTE);
    assert!(result["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == REMOTE));
    assert!(!result.to_string().contains(KEY));
    assert!(complete(id).is_err());
    runtime.shutdown().await;
}
