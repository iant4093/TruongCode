//! Exercise the exact interactive review flow with a synthetic public listing.
use super::*;
use crate::tui::models::gateway::Page;
use opencode_integrations::config::{
    catalog_for,
    discovery::{DiscoveredModel, Preview, Source},
};
use std::fs;

fn public_fixture() -> TuiFixture {
    let mut fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.paths.model_catalog = None;
    fs::write(
        &fixture.paths.project_config,
        "default_model='claude-sonnet-4-5'\n",
    )
    .unwrap();
    fixture
        .paths
        .auth_store()
        .save_api_key("openrouter", "synthetic-router-key")
        .unwrap();
    fixture
}
fn listing(ids: &[&str]) -> Preview {
    Preview {
        source: Source::Models,
        omitted: 2,
        models: ids
            .iter()
            .map(|id| DiscoveredModel {
                id: (*id).to_owned(),
                upstream: None,
                context_window: Some(2_000_000),
                max_input: Some(1_900_000),
                max_output: Some(1_000_000),
                tools: Some(true),
                pdf: Some(true),
                vision: Some(true),
                reasoning: Some(true),
                efforts: None,
                input_cost_per_mtok: Some(0.11),
                output_cost_per_mtok: Some(1.15),
            })
            .collect(),
    }
}
fn show(host: &mut Host) -> String {
    fork_picker::draw(host, 80, 24)
}
fn event(host: &mut Host, key: KeyCode) -> Vec<Effect> {
    press_key(&mut host.state, key)
}
fn ticket(host: &mut Host, key: KeyCode) -> Uuid {
    let effects = event(host, key);
    let [Effect::GatewayModels(id)] = effects.as_slice() else {
        panic!("expected gateway action, got {effects:?}")
    };
    *id
}
fn open(host: &mut Host) {
    host.state.open_models();
    let screen = show(host);
    assert!(screen.contains("F7 Find gateway models"), "{screen}");
    assert!(event(host, KeyCode::F(7)).is_empty());
    assert!(
        event(host, KeyCode::Enter).is_empty(),
        "buffered Enter fetched models"
    );
    let screen = show(host);
    assert!(
        screen.contains("OpenRouter")
            && screen.contains("No key or chat content")
            && screen.contains("Vercel"),
        "{screen}"
    );
}
async fn listed(host: &mut Host, rows: Preview) {
    let id = ticket(host, KeyCode::Enter);
    host.handle_gateway(id, move |request| async move { request.project(rows) });
    let screen = show(host);
    assert!(screen.contains("Fetching public"), "{screen}");
    let msg = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(msg, Background::GatewayModels(_)));
    host.handle_background(msg).await;
    assert!(event(host, KeyCode::Enter).is_empty());
}
fn confirm(host: &mut Host) {
    let screen = show(host);
    assert!(screen.contains("Enter Review"), "{screen}");
    assert!(event(host, KeyCode::Enter).is_empty());
    assert!(event(host, KeyCode::Char('a')).is_empty());
    let screen = show(host);
    assert!(
        screen.contains("a Add model")
            && screen.contains("Keeps this chat")
            && screen.contains("256,000"),
        "{screen}"
    );
    assert!(
        screen.contains("Tools · Images · PDFs · Reasoning")
            && screen.contains("$0.11")
            && screen.contains("$1.15"),
        "{screen}"
    );
}
#[tokio::test]
async fn add_requires_a_fresh_exact_review_and_does_not_switch_the_chat() {
    let fixture = public_fixture();
    let mut host = test_host(&fixture).await;
    let model = host.runtime.model.clone();
    let session = host.session_id;
    let auth = fs::read(&fixture.paths.auth_file).unwrap();
    let config = fs::read(&fixture.paths.project_config).unwrap();
    let path = fixture.paths.user_model_catalog();
    type_into(&mut host.state, "Parked draft");
    open(&mut host);
    listed(
        &mut host,
        listing(&["lab/test-fast", "lab/test-base", "~org/model-latest"]),
    )
    .await;
    host.state.handle_paste("model-latest");
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    confirm(&mut host);
    let screen = show(&mut host);
    assert!(
        screen.contains("Rolling alias") && screen.contains("openrouter/~org/model-latest"),
        "{screen}"
    );
    assert!(!path.exists());
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    assert!(!path.exists());
    fork_picker::draw(&mut host, 38, 8);
    assert!(event(&mut host, KeyCode::Char('a')).is_empty());
    show(&mut host);
    let id = ticket(&mut host, KeyCode::Char('a'));
    host.execute_effect(Effect::GatewayModels(id)).await;
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    let view = show(&mut host);
    assert!(view.contains("Added."), "{view}");
    assert_eq!(
        host.state.selected_model().unwrap().id,
        "openrouter/~org/model-latest"
    );
    let saved = fs::read(&path).unwrap();
    host.execute_effect(Effect::GatewayModels(id)).await;
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert_eq!(
        catalog_for(&fixture.paths).unwrap(),
        host.runtime.loaded.catalog
    );
    assert_eq!(fs::read(&fixture.paths.auth_file).unwrap(), auth);
    assert_eq!(fs::read(&fixture.paths.project_config).unwrap(), config);
    assert_eq!(host.runtime.model, model);
    assert_eq!(host.session_id, session);
    assert_eq!(host.state.composer.text(), "Parked draft");
    assert!(host.active_job.is_none());
}

#[tokio::test]
async fn model_listing_back_and_cancellation_ignore_stale_network_results() {
    let fixture = public_fixture();
    let mut host = test_host(&fixture).await;
    open(&mut host);
    event(&mut host, KeyCode::Down);
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    let screen = show(&mut host);
    assert!(screen.contains("› Vercel"), "{screen}");
    event(&mut host, KeyCode::Up);
    show(&mut host);
    let id = ticket(&mut host, KeyCode::Enter);
    host.handle_gateway(id, |req| async move { req.project(listing(&["lab/test"])) });
    let reply = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    event(&mut host, KeyCode::Esc);
    show(&mut host);
    let second = ticket(&mut host, KeyCode::Enter);
    host.handle_gateway(second, |_| std::future::pending());
    let task = host
        .state
        .model_menu
        .gateway
        .as_ref()
        .unwrap()
        .pending
        .clone()
        .unwrap();
    host.handle_background(reply).await;
    assert!(show(&mut host).contains("Fetching public"));
    event(&mut host, KeyCode::Esc);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(show(&mut host).contains("Enter Fetch"));
    event(&mut host, KeyCode::Esc);
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    assert!(show(&mut host).contains("Search models"));
    assert!(!fixture.paths.user_model_catalog().exists());
}

#[tokio::test]
async fn review_rejects_profile_catalog_and_workspace_changes_without_writes() {
    for change in [
        "profile",
        "catalog",
        "workspace",
        "config",
        "selection",
        "earlier ticket",
    ] {
        let fixture = public_fixture();
        let mut host = test_host(&fixture).await;
        let path = fixture.paths.user_model_catalog();
        open(&mut host);
        listed(&mut host, listing(&["lab/first", "lab/second"])).await;
        confirm(&mut host);
        let id = ticket(&mut host, KeyCode::Char('a'));
        match change {
            "profile" => fixture
                .paths
                .auth_store()
                .save_api_key("openrouter", "replacement-router-key")
                .unwrap(),
            "catalog" => {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, "# changed\n").unwrap();
            }
            "workspace" => host.state.workspace_root.push("other"),
            "config" => fs::write(
                &fixture.paths.project_config,
                "default_model='claude-haiku-4-5'\n",
            )
            .unwrap(),
            "selection" => {
                event(&mut host, KeyCode::Esc);
                event(&mut host, KeyCode::Down);
                confirm(&mut host);
            }
            _ => {
                event(&mut host, KeyCode::Esc);
                confirm(&mut host);
            }
        }
        host.execute_effect(Effect::GatewayModels(id)).await;
        if change == "catalog" {
            assert_eq!(fs::read_to_string(&path).unwrap(), "# changed\n");
        } else {
            assert!(!path.exists(), "{change}");
        }
    }
}

#[tokio::test]
async fn public_listing_rejects_private_ids_and_malformed_filters() {
    let fixture = public_fixture();
    let mut host = test_host(&fixture).await;
    open(&mut host);
    listed(&mut host, listing(&["lab/synthetic-router-key"])).await;
    let screen = show(&mut host);
    assert!(
        !screen.contains("synthetic-router-key") && screen.contains("private data"),
        "{screen}"
    );
    listed(&mut host, listing(&["lab/test"])).await;
    host.state.handle_paste("test\nsecond");
    assert!(show(&mut host).contains("one line"));
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    assert_eq!(
        host.state.model_menu.gateway.as_ref().unwrap().page,
        Page::Models
    );
    event(&mut host, KeyCode::Backspace);
    confirm(&mut host);
    assert!(!fixture.paths.user_model_catalog().exists());
}

#[tokio::test]
async fn model_listing_keyboard_preserves_parent_filter_and_handles_long_routes_in_both_layouts() {
    for mini in [false, true] {
        let fixture = public_fixture();
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        type_into(&mut host.state, "Question");
        host.state.open_models();
        host.state.handle_paste("claude-sonnet");
        let before = host.state.selected_model().unwrap().id.clone();
        show(&mut host);
        host_key_plain(&mut host, KeyCode::F(7)).await;
        let screen = show(&mut host);
        assert!(screen.contains("Enter Fetch"), "{screen}");
        let long = format!("lab/{}-test", "abc".repeat(53));
        listed(&mut host, listing(&[&long])).await;
        show(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        let narrow = fork_picker::draw(&mut host, 52, 10);
        assert!(narrow.contains("Enlarge to review"), "{narrow}");
        assert!(event(&mut host, KeyCode::Char('a')).is_empty());
        let review = show(&mut host);
        assert!(
            review.contains("lab/abc")
                && review.contains("abc-test")
                && review.contains("a Add model"),
            "{review}"
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(show(&mut host).contains("Enter Review"));
        host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        assert!(event(&mut host, KeyCode::Enter).is_empty());
        let screen = show(&mut host);
        assert!(screen.contains("claude-sonnet"), "{screen}");
        assert_eq!(host.state.selected_model().unwrap().id, before);
        assert_eq!(host.state.composer.text(), "Question");
        assert!(!fixture.paths.user_model_catalog().exists());
        assert!(host.active_job.is_none());
    }
}

#[tokio::test]
async fn model_listing_refuses_a_changed_active_account_and_rejects_late_private_content() {
    for scenario in ["credential", "private"] {
        let fixture = public_fixture();
        let mut host = test_host(&fixture).await;
        open(&mut host);
        let id = ticket(&mut host, KeyCode::Enter);
        host.handle_gateway(id, |request| async move {
            request.project(listing(&["lab/fresh-model"]))
        });
        let reply = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let (provider, value) = if scenario == "private" {
            ("vercel", "fresh-model")
        } else {
            ("anthropic", "other-test-key")
        };
        fixture
            .paths
            .auth_store()
            .save_api_key(provider, value)
            .unwrap();
        host.handle_background(reply).await;
        let screen = show(&mut host);
        assert!(!screen.contains("lab/fresh-model"), "{screen}");
        assert_eq!(
            host.state.model_menu.gateway.as_ref().unwrap().page,
            Page::Providers
        );
        assert!(!fixture.paths.user_model_catalog().exists());
    }
}

#[tokio::test]
async fn narrow_gateway_review_preserves_small_and_precise_nonzero_rates() {
    let fixture = public_fixture();
    let mut host = test_host(&fixture).await;
    open(&mut host);
    let mut models = listing(&["lab/precise"]);
    models.models[0].input_cost_per_mtok = Some(1.234567890123456e-80);
    models.models[0].output_cost_per_mtok = Some(0.001234567890123456);
    listed(&mut host, models).await;
    show(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let frame = fork_picker::draw(&mut host, 52, 23);
    assert!(
        frame.contains("Per 1M in · $1.234567890123456e-80")
            && frame.contains("Per 1M out · $0.001234567890123456")
            && frame.contains("a Add model"),
        "{frame}"
    );
    assert!(!fixture.paths.user_model_catalog().exists());
}

#[tokio::test]
async fn model_listing_yields_to_a_remapped_favorite_and_discards_stale_shortcuts() {
    let fixture = public_fixture();
    let mut host = test_host(&fixture).await;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"model.dialog.favorite":"f7"}}"#).unwrap();
    host.state.open_models();
    let frame = show(&mut host);
    assert!(frame.contains("F8 Find gateway models"), "{frame}");
    assert!(matches!(
        event(&mut host, KeyCode::F(7)).as_slice(),
        [Effect::FavoriteModel(_)]
    ));
    assert!(host.state.model_menu.gateway.is_none());
    show(&mut host);
    assert!(event(&mut host, KeyCode::F(8)).is_empty());
    assert!(show(&mut host).contains("Enter Fetch"));
    host.state.keymap = Default::default();
    assert!(event(&mut host, KeyCode::Enter).is_empty());
    assert!(host.state.model_menu.gateway.is_none());
    assert!(show(&mut host).contains("F7 Find gateway models"));
    assert!(!fixture.paths.user_model_catalog().exists());
}
