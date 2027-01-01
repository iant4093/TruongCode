use super::*;
use crate::app::{model_setup::Preview, EffortTarget};
use crate::setup::KeySource;

async fn start(fixture: &SetupFixture) -> Arc<AppRuntime> {
    let app = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    app.complete_setup(
        "anthropic",
        TEST_MODEL,
        Some("first-key"),
        &fixture.workspace_arg(),
    )
    .await
    .unwrap();
    app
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

async fn prepare(app: &AppRuntime) -> Preview {
    app.prepare_model_setup("openai", SETUP_OPENAI_MODEL, target(app).await)
        .await
        .unwrap()
}

#[tokio::test]
async fn model_setup_exposes_only_the_origin_and_reuses_the_selected_primary() {
    let fixture = SetupFixture::new("http://127.0.0.1:9/private-path");
    let app = start(&fixture).await;
    let current = app.new_session().await.unwrap().session;
    let before = fixture.global_config();
    let review = prepare(&app).await;
    let id = review.review_id;
    assert_eq!(
        serde_json::to_value(review).unwrap(),
        json!({
            "review_id":id,"provider":"openai","model_id":SETUP_OPENAI_MODEL,
            "origin":"http://127.0.0.1:9","key_source":"missing","key_required":true
        })
    );
    assert_eq!(fixture.global_config(), before);
    assert!(fixture.auth().stored_api_key("openai").unwrap().is_none());
    let result = app
        .complete_model_setup(id, Some("  second-key  "))
        .await
        .unwrap();
    assert_eq!(result.model_id, SETUP_OPENAI_MODEL);
    let same = result.session.unwrap();
    assert_eq!(same.id, current.id);
    assert_eq!(same.created_at, current.created_at);
    assert_eq!(same.model_id, SETUP_OPENAI_MODEL);
    assert_eq!(
        fixture.auth().stored_api_key("openai").unwrap().as_deref(),
        Some("second-key")
    );
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .unwrap()
            .as_deref(),
        Some("first-key")
    );
    assert_eq!(
        load_config(&fixture.paths)
            .unwrap()
            .default_model
            .as_deref(),
        Some(SETUP_OPENAI_MODEL)
    );
    assert!(app.complete_model_setup(id, Some("changed")).await.is_err());
    app.shutdown().await;
}

#[tokio::test]
async fn model_setup_supersession_cancel_reload_and_draft_ownership() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let app = start(&fixture).await;
    let old = prepare(&app).await;
    let current = prepare(&app).await;
    app.cancel_model_setup(old.review_id).await;
    assert!(app
        .complete_model_setup(old.review_id, Some("stale"))
        .await
        .is_err());
    app.cancel_model_setup(current.review_id).await;
    assert!(app
        .complete_model_setup(current.review_id, Some("cancelled"))
        .await
        .is_err());
    let disconnected = prepare(&app).await;
    app.disconnect_reviews(false);
    assert!(app
        .complete_model_setup(disconnected.review_id, Some("reloaded"))
        .await
        .is_err());
    let former = prepare(&app).await;
    let primary = app.new_session().await.unwrap().session;
    assert!(app
        .complete_model_setup(former.review_id, Some("other"))
        .await
        .is_err());
    assert!(fixture.auth().stored_api_key("openai").unwrap().is_none());
    assert_eq!(
        app.snapshot().await.unwrap().session.unwrap().id,
        primary.id
    );
    app.shutdown().await;
}

#[tokio::test]
async fn model_setup_keeps_pending_draft_and_rejects_implicit_key_replacement() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let app = start(&fixture).await;
    let missing = prepare(&app).await;
    assert!(app
        .complete_model_setup(missing.review_id, Some("  "))
        .await
        .is_err());
    assert!(app
        .complete_model_setup(missing.review_id, Some("retry"))
        .await
        .is_err());
    let before_edit = prepare(&app).await;
    fixture
        .auth()
        .save_api_key("openai", "other-editor")
        .unwrap();
    assert!(app
        .complete_model_setup(before_edit.review_id, Some("earlier"))
        .await
        .is_err());
    let stored = prepare(&app).await;
    assert_eq!(stored.key_source, KeySource::Stored);
    assert!(app
        .complete_model_setup(stored.review_id, Some("wrong"))
        .await
        .is_err());
    let stored = prepare(&app).await;
    let current = prepare(&app).await;
    app.cancel_model_setup(stored.review_id).await;
    let result = app
        .complete_model_setup(current.review_id, None)
        .await
        .unwrap();
    assert!(result.session.is_none());
    assert_eq!(result.model_id, SETUP_OPENAI_MODEL);
    assert_eq!(
        fixture.auth().stored_api_key("openai").unwrap().as_deref(),
        Some("other-editor")
    );
    app.shutdown().await;
}

#[tokio::test]
async fn model_setup_rejects_api_only_changes_before_saving_a_key() {
    use opencode_core::model::{ModelCatalog, ProviderApi};
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut rows: ModelCatalog = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let index = rows
        .providers
        .iter()
        .position(|p| p.id == "openai")
        .unwrap();
    rows.providers[index].api = Some(ProviderApi::Responses("private/infer".into()));
    let original = toml::to_string(&rows).unwrap();
    std::fs::write(path, &original).unwrap();
    let app = start(&fixture).await;
    let before = fixture.global_config();
    let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
    for api in [
        ProviderApi::Responses("private/moved".into()),
        ProviderApi::ChatCompletions("private/infer".into()),
    ] {
        let route = prepare(&app).await;
        assert!(!serde_json::to_string(&route).unwrap().contains("private"));
        rows.providers[index].api = Some(api);
        std::fs::write(path, toml::to_string(&rows).unwrap()).unwrap();
        let error = app
            .complete_model_setup(route.review_id, Some("private-key"))
            .await
            .unwrap_err();
        assert!(!error.contains("private"));
        assert_eq!(fixture.global_config(), before);
        assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
        std::fs::write(path, &original).unwrap();
    }
    app.shutdown().await;
}

#[tokio::test]
async fn model_setup_detects_catalog_project_and_session_edits_before_persisting() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let app = start(&fixture).await;
    let session = app.new_session().await.unwrap().session;
    let before = fixture.global_config();
    let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
    for (provider, id) in [
        ("anthropic", SETUP_OPENAI_MODEL),
        ("openai", "unknown"),
        (" openai", SETUP_OPENAI_MODEL),
    ] {
        assert!(app
            .prepare_model_setup(provider, id, target(&app).await)
            .await
            .is_err());
    }
    let route = prepare(&app).await;
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let catalog = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, catalog.replace(":9/v1", ":9/private-endpoint")).unwrap();
    let error = app
        .complete_model_setup(route.review_id, Some("private-key"))
        .await
        .unwrap_err();
    assert!(!error.contains("private"));
    assert!(app
        .prepare_model_setup("openai", SETUP_OPENAI_MODEL, target(&app).await)
        .await
        .is_err());
    std::fs::write(path, catalog).unwrap();
    let project = prepare(&app).await;
    std::fs::write(&fixture.paths.project_config, "max_steps_per_turn = 5\n").unwrap();
    assert!(app
        .complete_model_setup(project.review_id, Some("stale"))
        .await
        .is_err());
    let global = prepare(&app).await;
    let changed = format!("# another editor\n{}", before.as_deref().unwrap());
    std::fs::write(&fixture.paths.global_config, &changed).unwrap();
    assert!(app
        .complete_model_setup(global.review_id, Some("stale"))
        .await
        .is_err());
    let chat = prepare(&app).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .unwrap();
    repo.update_session_model(session.id, CHEAP_MODEL).unwrap();
    assert!(app
        .complete_model_setup(chat.review_id, Some("stale"))
        .await
        .is_err());
    assert_eq!(
        repo.get_session(session.id).unwrap().unwrap().model_id,
        CHEAP_MODEL
    );
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
    assert_eq!(fixture.global_config(), Some(changed));
    app.shutdown().await;
}

#[tokio::test]
async fn model_setup_rolls_back_both_files_if_rebuilding_the_chat_fails() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let app = start(&fixture).await;
    let session = app.new_session().await.unwrap().session;
    let before = fixture.global_config();
    let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
    let review = prepare(&app).await;
    // Instructions are read by Runtime::build after preference and key writes.
    std::fs::write(&fixture.paths.global_instructions, [0xff, 0xfe]).unwrap();
    let failed = app
        .complete_model_setup(review.review_id, Some("do-not-display"))
        .await
        .unwrap_err();
    assert!(!failed.contains("do-not-display"));
    assert!(!failed.contains("AGENTS.md"));
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
    assert_eq!(fixture.global_config(), before);
    let view = app.snapshot().await.unwrap();
    assert_eq!(view.session.unwrap().id, session.id);
    assert_eq!(view.model_id, TEST_MODEL);
    std::fs::remove_file(&fixture.paths.global_instructions).unwrap();
    let retry = prepare(&app).await;
    assert_eq!(
        app.complete_model_setup(retry.review_id, Some("valid"))
            .await
            .unwrap()
            .model_id,
        SETUP_OPENAI_MODEL
    );
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_setup_main_ipc_consumes_only_the_displayed_review() {
    let fixture = SetupFixture::new("http://localhost:9999");
    let runtime = start(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let t = target(&runtime).await;
    let open = || {
        invoke_ipc(&view,"prepare_model_setup",json!({
        "modelId":SETUP_OPENAI_MODEL,"provider":"openai",
        "target":{"session_id":t.session_id,"model":t.model,"workspace":t.workspace,"agent":t.agent}
    })).unwrap()
    };
    let review = open();
    assert_eq!(review["origin"], "http://localhost:9999");
    invoke_ipc(
        &view,
        "cancel_model_setup",
        json!({"reviewId":review["review_id"]}),
    )
    .unwrap();
    let apply = |preview: &Value| {
        invoke_ipc(
            &view,
            "complete_model_setup",
            json!({"reviewId":preview["review_id"],"apiKey":"private-canary"}),
        )
    };
    assert!(apply(&review).is_err());
    let next = open();
    let selected = apply(&next).unwrap();
    assert_eq!(selected["model_id"], SETUP_OPENAI_MODEL);
    assert!(selected["session"].is_null());
    assert!(!selected.to_string().contains("private-canary"));
    assert!(apply(&next).is_err());
    runtime.shutdown().await;
}

#[tokio::test]
async fn model_setup_only_adds_credentials_over_https_or_loopback() {
    for (base, safe) in [
        ("http://127.23.4.5:8090/v1", true),
        ("http://[::1]:9000", true),
        ("https://provider.invalid/endpoint", true),
        ("http://localhost.example.com:8999/v1", false),
        ("http://192.0.2.1/v1", false),
    ] {
        let fixture = SetupFixture::new(base);
        let app = start(&fixture).await;
        let review = prepare(&app).await;
        let result = app
            .complete_model_setup(review.review_id, Some("reviewed-key"))
            .await;
        assert_eq!(result.is_ok(), safe, "{base}");
        assert_eq!(
            fixture.auth().stored_api_key("openai").unwrap().is_some(),
            safe
        );
        app.shutdown().await;
    }
}

#[tokio::test]
async fn model_setup_optional_custom_route_and_invalid_origins() {
    let fixture = SetupFixture::new("http://127.0.0.1:9000");
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let custom = original.replace("\"openai\"", "\"local\"");
    std::fs::write(path, &custom).unwrap();
    let app = start(&fixture).await;
    let review = app
        .prepare_model_setup("local", SETUP_OPENAI_MODEL, target(&app).await)
        .await
        .unwrap();
    assert_eq!(review.key_source, KeySource::Missing);
    assert!(!review.key_required);
    let result = app
        .complete_model_setup(review.review_id, None)
        .await
        .unwrap();
    assert_eq!(result.model_id, SETUP_OPENAI_MODEL);
    assert_eq!(
        fixture.auth().stored_api_key("local").unwrap().as_deref(),
        Some(crate::setup::CUSTOM_LOCAL_KEY_PLACEHOLDER)
    );
    app.shutdown().await;

    for invalid in [
        "https://canary@provider.invalid/v1",
        "https://provider.invalid/v1?secret=canary",
    ] {
        let fixture = SetupFixture::new("http://127.0.0.1:9000");
        let path = fixture.paths.model_catalog.as_ref().unwrap();
        std::fs::write(path, original.replace("http://127.0.0.1:9000/v1", invalid)).unwrap();
        let app = start(&fixture).await;
        let result = app
            .prepare_model_setup("openai", SETUP_OPENAI_MODEL, target(&app).await)
            .await;
        assert!(result.is_err_and(|error| !error.contains("canary")));
        app.shutdown().await;
    }
}

#[test]
fn model_setup_receipt_cannot_undo_another_instances_key() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let auth = fixture.auth();
    let receipt = auth.save_setup_key("openai", "first", None).unwrap();
    assert!(receipt.is_current().unwrap());
    auth.save_api_key("openai", "replacement").unwrap();
    assert!(!receipt.is_current().unwrap());
    assert!(!receipt.rollback().unwrap());
    assert_eq!(
        auth.stored_api_key("openai").unwrap().as_deref(),
        Some("replacement")
    );
}

fn environment_only_route(fixture: &SetupFixture, provider: &str) {
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let source = std::fs::read_to_string(path)
        .unwrap()
        .replace("\"openai\"", &format!("\"{provider}\""))
        .replace(
            &format!("api_key_env = \"{SETUP_OPENAI_ENV}\""),
            &format!("api_key_env = \"{SETUP_OPENAI_ENV}\"\nenv_only = true"),
        );
    std::fs::write(path, source).unwrap();
}

#[tokio::test]
async fn environment_only_missing_refuses_paste_placeholder_and_saved_accounts() {
    for provider in ["openai", "local"] {
        let fixture = SetupFixture::new("http://127.0.0.1:9");
        environment_only_route(&fixture, provider);
        fixture
            .auth()
            .save_api_key(provider, "ignored-old-account")
            .unwrap();
        let app = start(&fixture).await;
        let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
        let config = fixture.global_config();
        let setup = app.setup_info().await.unwrap();
        let row = &setup.providers[1];
        assert!(row.env_only && row.key_required);
        assert_eq!(row.key_source, KeySource::Missing);
        assert_eq!(row.env_var, SETUP_OPENAI_ENV);
        assert!(row.key_url.is_none() && row.key_placeholder.is_empty());
        assert_eq!(serde_json::to_value(row).unwrap()["env_only"], true);
        assert!(serde_json::to_value(&setup.providers[0])
            .unwrap()
            .get("env_only")
            .is_none());
        for key in [None, Some("  "), Some("unreviewed-paste")] {
            let reason = app
                .complete_setup(provider, SETUP_OPENAI_MODEL, key, &fixture.workspace_arg())
                .await
                .unwrap_err();
            assert!(
                !reason.contains("unreviewed-paste") && !reason.contains("ignored-old-account")
            );
            assert!(reason.contains(SETUP_OPENAI_ENV) || reason.contains("environment key"));
            let review = app
                .prepare_model_setup(provider, SETUP_OPENAI_MODEL, target(&app).await)
                .await
                .unwrap();
            assert!(review.env_only && review.key_required);
            assert_eq!(review.key_source, KeySource::Missing);
            assert_eq!(serde_json::to_value(&review).unwrap()["env_only"], true);
            assert!(app
                .complete_model_setup(review.review_id, key)
                .await
                .is_err());
            assert_eq!(app.snapshot().await.unwrap().model_id, TEST_MODEL);
            assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
            assert_eq!(fixture.global_config(), config);
        }
        app.shutdown().await;
    }
}

#[tokio::test]
async fn environment_only_change_expires_existing_credential_reviews() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let app = start(&fixture).await;
    let review = prepare(&app).await;
    assert!(!review.env_only);
    let config = fixture.global_config();
    environment_only_route(&fixture, "openai");
    assert!(app
        .complete_model_setup(review.review_id, Some("stale-account"))
        .await
        .is_err());
    assert!(app
        .prepare_model_setup("openai", SETUP_OPENAI_MODEL, target(&app).await)
        .await
        .is_err());
    assert_eq!(fixture.global_config(), config);
    assert!(fixture.auth().stored_api_key("openai").unwrap().is_none());
    app.shutdown().await;
}

#[tokio::test]
async fn environment_only_present_uses_only_the_binding_in_both_setup_flows() {
    const CHILD: &str = "TRUONGCODE_ENVIRONMENT_SETUP_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::model_setup::environment_only_present_uses_only_the_binding_in_both_setup_flows"])
            .env(CHILD, "1")
            .env(SETUP_OPENAI_ENV, "private-only-fixture")
            .env_remove(SETUP_ANTHROPIC_ENV)
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        return;
    }
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    environment_only_route(&fixture, "openai");
    let app = start(&fixture).await;
    let before = std::fs::read(&fixture.paths.auth_file).unwrap();
    let info = app.setup_info().await.unwrap();
    assert_eq!(info.providers[1].key_source, KeySource::Environment);
    assert!(!serde_json::to_string(&info)
        .unwrap()
        .contains("private-only-fixture"));
    let rejected = prepare(&app).await;
    assert!(app
        .complete_model_setup(rejected.review_id, Some("replacement"))
        .await
        .is_err());
    let review = prepare(&app).await;
    assert!(review.env_only && review.key_required);
    assert_eq!(review.key_source, KeySource::Environment);
    assert_eq!(
        app.complete_model_setup(review.review_id, None)
            .await
            .unwrap()
            .model_id,
        SETUP_OPENAI_MODEL
    );
    assert!(app
        .complete_setup(
            "openai",
            SETUP_OPENAI_MODEL,
            Some("replacement"),
            &fixture.workspace_arg()
        )
        .await
        .is_err());
    assert_eq!(
        app.complete_setup("openai", SETUP_OPENAI_MODEL, None, &fixture.workspace_arg())
            .await
            .unwrap()
            .model_id,
        SETUP_OPENAI_MODEL
    );
    assert_eq!(before, std::fs::read(&fixture.paths.auth_file).unwrap());
    app.shutdown().await;
}
