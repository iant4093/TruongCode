use super::*;
use crossterm::event::KeyEventKind;

const FILE: &str = "tui-model-favorites.json";

fn extra_models(fixture: &TuiFixture) {
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(path).unwrap();
    catalog.push_str(
        r#"
[[providers]]
id = "missing"
kind = "anthropic"
base_url = "http://127.0.0.1:9"
api_key_env = "T372_NO_SUCH_PROVIDER_KEY"

[[models]]
id = "third"
provider = "anthropic"
context_window = 8192
max_output = 1024

[[models]]
id = "offline"
provider = "missing"
context_window = 8192
max_output = 1024

[[models]]
id = "retired"
provider = "anthropic"
retired_replacement = "third"
context_window = 8192
max_output = 1024
"#,
    );
    std::fs::write(path, catalog).unwrap();
}

fn ids(host: &Host) -> Vec<&str> {
    host.state.favorites.ids().collect()
}

fn selected(host: &Host) -> Option<&str> {
    host.state.selected_model().map(|model| model.id.as_str())
}

fn favorite_event(host: &mut Host) -> Effect {
    host.state
        .handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap()
}

async fn star(host: &mut Host) {
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn model_favorite_profile_delayed_action_cannot_replace_an_effort_review() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let path = fixture.paths.data_dir.join(FILE);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("unsent");
        host.state.open_models();
        host_type(&mut host, "test-cheap").await;
        assert!(fork_picker::draw(&mut host, 110, 30).contains("→ Effort"));
        let delayed = favorite_event(&mut host);
        host_key_plain(&mut host, KeyCode::Right).await;
        assert!(fork_picker::draw(&mut host, 110, 30).contains("Reasoning effort"));
        host.execute_effect(delayed).await;
        assert!(!path.exists() && ids(&host).is_empty());
        assert!(fork_picker::draw(&mut host, 110, 30).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.model_menu.query, "test-cheap");
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent");
        assert_eq!(host.runtime.model.id, "test-model");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_favorite_profile_live_picker_tracks_remap_reset_owner_and_route() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        let path = fixture.paths.data_dir.join(FILE);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        let profile = r#"{"keybinds":{"model.dialog.favorite":["f6","f3"],"settings.open":"f6","model.cycle_favorite":"f4","model.cycle_favorite_reverse":"f7"}}"#;
        let disabled = r#"{"keybinds":{"model_favorite_toggle":false,"model.cycle_favorite":false,"model.cycle_favorite_reverse":false}}"#;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let owner = host.session_id;
        host.state.composer.set_text("pending model question");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host_key_plain(&mut host, KeyCode::F(4)).await;
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(
            text.contains("No available favorites. Press F6") && !text.contains("Ctrl+F"),
            "{text}"
        );
        host_type(&mut host, "test-cheap").await;
        let text = fork_picker::draw(&mut host, 110, 30);
        for label in [
            "F6 Add favorite",
            "→ Effort",
            "Ctrl+A Connect",
            "F4 next / F7 prev",
            "F6  favorite",
        ] {
            assert!(text.contains(label), "{label}: {text}");
        }
        assert!(!text.contains("Ctrl+X .") && !text.contains("Ctrl+F"));
        let compact = fork_picker::draw(&mut host, 41, 14);
        assert!(
            compact.contains("F6 Add favorite") && !compact.contains("F4 next"),
            "{compact}"
        );
        host.state.keymap = serde_json::from_str(
            r#"{
                "model.dialog.favorite":"f6",
                "model.cycle_favorite":"none",
                "model.cycle_favorite_reverse":"f7"
            }"#,
        )
        .unwrap();
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(
            text.contains("In chat F7 previous favorite") && !text.contains("F4 next"),
            "{text}"
        );
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let tiny = fork_picker::draw(&mut host, 18, 14);
        assert!(tiny.contains("F6 +★"), "{tiny}");
        let _ = fork_picker::draw(&mut host, 110, 30);
        star(&mut host).await;
        for (kind, mods) in [
            (KeyEventKind::Repeat, KeyModifiers::NONE),
            (KeyEventKind::Release, KeyModifiers::NONE),
            (KeyEventKind::Press, KeyModifiers::SHIFT),
            (KeyEventKind::Press, KeyModifiers::CONTROL),
            (KeyEventKind::Press, KeyModifiers::ALT),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::F(6), mods, kind);
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{key:?}"
            );
        }
        let delayed = press_key(&mut host.state, KeyCode::F(6)).pop().unwrap();
        host.state.keymap = serde_json::from_str(disabled).unwrap();
        host.execute_effect(delayed.clone()).await;
        let text = fork_picker::draw(&mut host, 110, 30);
        for stale in [
            "F6 Add favorite",
            "Ctrl+F",
            "F6  favorite",
            "F4 next",
            "F7 prev",
            "Ctrl+X .",
        ] {
            assert!(!text.contains(stale), "{stale}: {text}");
        }
        star(&mut host).await;
        host_key_plain(&mut host, KeyCode::F(6)).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        host.execute_effect(delayed).await;
        let stale = press_key(&mut host.state, KeyCode::F(6)).pop().unwrap();
        host.state.session_id = Some(Uuid::new_v4());
        host.execute_effect(stale).await;
        host.state.session_id = Some(owner);
        let stale = press_key(&mut host.state, KeyCode::F(6)).pop().unwrap();
        host_key_plain(&mut host, KeyCode::Backspace).await;
        host_key_plain(&mut host, KeyCode::Char('p')).await;
        host.execute_effect(stale).await;
        assert!(!path.exists() && ids(&host).is_empty());
        assert_eq!(selected(&host), Some("test-cheap"));
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert_eq!(ids(&host), ["test-cheap"]);
        let favorite = std::fs::read(&path).unwrap();
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(
            text.contains("F6 Remove favorite") && text.contains("F6  unfavorite"),
            "{text}"
        );
        host_key_plain(&mut host, KeyCode::Right).await;
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(
            text.contains("Reasoning effort") && !text.contains("F6 Remove"),
            "{text}"
        );
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(host.state.model_menu.effort.is_some());
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(std::fs::read(&path).unwrap(), favorite);
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert!(ids(&host).is_empty());
        host.state.keymap = Default::default();
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(
            text.contains("Ctrl+F Add favorite") && !text.contains("F6  favorite"),
            "{text}"
        );
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(ids(&host).is_empty());
        star(&mut host).await;
        assert_eq!(ids(&host), ["test-cheap"]);
        assert_eq!(selected(&host), Some("test-cheap"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.session_id, owner);
        assert_eq!(host.state.composer.text(), "pending model question");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.runtime.model.id, "test-model");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn model_picker_keeps_independent_prompt_context_and_output_limits_distinct() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(path).unwrap();
    catalog.push_str(
        r#"
[[models]]
id = "separate-limits"
provider = "anthropic"
context_window = 400000
max_input = 272000
max_output = 128000
release = {name="Separate limits", released="2026-09-01",family="limits"}
"#,
    );
    std::fs::write(path, catalog).unwrap();
    let mut host = test_host(&fixture).await;
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("separate-limits");
    assert_eq!(selected(&host), Some("separate-limits"));
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("400000 ctx · 272000 input · 128000 output"),
        "{screen}"
    );
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn model_picker_capability_queries_require_confirmed_routes_and_preserve_literals_and_efforts(
) {
    use opencode_core::{ImageInput, InputMedia, PdfInput, RecordingInput};
    let fixture = variant_fixture("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let proto = host.state.catalog_models[0].clone();
    let state = &mut host.state;
    let route = |id: &str, input: Option<InputMedia>| {
        let mut row = proto.clone();
        row.id = id.to_owned();
        row.input_media = input;
        row.input_cost_per_mtok = 0.;
        row.output_cost_per_mtok = 0.;
        row
    };
    state.catalog_models = vec![
        route("test-model", None),
        route("advertised-free", Some(Default::default())),
        route(
            "blocked",
            Some(InputMedia {
                images: Some(Default::default()),
                pdf: Some(PdfInput::Unsupported),
                ..Default::default()
            }),
        ),
        route(
            "native",
            Some(InputMedia {
                images: Some([ImageInput::Png, ImageInput::Jpeg].into_iter().collect()),
                pdf: Some(PdfInput::Native),
                recordings: Some(RecordingInput::Audio),
                ..Default::default()
            }),
        ),
        route(
            "gateway",
            Some(InputMedia {
                pdf: Some(PdfInput::Gateway),
                ..Default::default()
            }),
        ),
        route(
            "cinema",
            Some(InputMedia {
                images: Some([ImageInput::Webp].into_iter().collect()),
                pdf: Some(PdfInput::Parsed),
                recordings: Some(RecordingInput::AudioVideo),
                ..Default::default()
            }),
        ),
    ];
    state.catalog_models[0].input_cost_per_mtok = 1.;
    let mut retired = state.catalog_models.last().unwrap().clone();
    retired.id = "retired".into();
    retired.retired_replacement = Some("native".into());
    state.catalog_models.push(retired);
    state.usage.free_routes = [
        ("native".to_owned(), "anthropic".to_owned()),
        ("test-model".to_owned(), "anthropic".to_owned()),
        ("cinema".to_owned(), "another-provider".to_owned()),
    ]
    .into_iter()
    .collect();
    let search = |state: &mut AppState, query: &str| {
        state.close_overlay();
        state.open_models();
        state.edit_model_query(Some(query));
        state
            .model_picker_rows()
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(search(state, "is:free"), ["native"]);
    assert_eq!(search(state, "is:image"), ["native", "cinema"]);
    assert_eq!(search(state, "IS:PDF"), ["native", "gateway", "cinema"]);
    assert_eq!(search(state, "is:audio"), ["native", "cinema"]);
    assert_eq!(search(state, "is:video"), ["cinema"]);
    assert_eq!(
        search(state, "is:pdf is:audio is:image is:free"),
        ["native"]
    );
    assert!(search(state, "is:free is:video").is_empty());
    assert_eq!(search(state, "anthropic/cinema IS:VIDEO high"), ["cinema"]);
    assert_eq!(
        state.model_menu.requested_effort(),
        Some(opencode_core::ReasoningEffort::High)
    );
    assert_eq!(search(state, "free"), ["advertised-free"]);
    // Even custom IDs that look like filters are still routable.
    state.catalog_models.push(route("is:pdf", None));
    state.catalog_models.push(route("is:audio high", None));
    for query in ["is:pdf", "ANTHROPIC/IS:PDF"] {
        assert_eq!(search(state, query)[0], "is:pdf");
    }
    assert_eq!(search(state, "is:audio high")[0], "is:audio high");
    assert!(state.model_menu.requested_effort().is_none());
}

#[tokio::test]
async fn model_series_keep_variants_ambiguous_labels_and_every_protected_route() {
    let fixture = variant_fixture("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let proto = host.state.catalog_models[0].clone();
    let mut rows = Vec::new();
    let mut expected = Vec::new();
    for (id, name, month, provider, family) in [
        ("old", "Granite 2.9 Flash", 1, "anthropic", "granite"),
        ("new", "Granite 2.10 Flash", 2, "anthropic", "granite"),
        ("mini", "Granite 2.8 Flash Mini", 1, "anthropic", "granite"),
        ("size-small", "Granite 20B", 1, "anthropic", "granite"),
        ("size-big", "Granite 120B", 2, "anthropic", "granite"),
        ("space-small", "Granite 7 B", 1, "anthropic", "granite"),
        ("space-big", "Granite 8 B", 2, "anthropic", "granite"),
        ("twice", "Granite 2 Instruct 7", 1, "anthropic", "granite"),
        (
            "twice-new",
            "Granite 3 Instruct 8",
            2,
            "anthropic",
            "granite",
        ),
        ("missing", "Granite 1 Flash", 1, "anthropic", ""),
        ("elsewhere", "Granite 1 Flash", 1, "elsewhere", "granite"),
        ("another", "Granite 1 Flash", 1, "anthropic", "other"),
        ("tie", "Quartz 1", 1, "anthropic", "quartz"),
        ("tie-next", "Quartz 2", 1, "anthropic", "quartz"),
        ("same", "Marble 3", 1, "anthropic", "marble"),
        ("same-again", "Marble 3", 2, "anthropic", "marble"),
        ("reissue", "Agate 2", 1, "anthropic", "agate"),
        ("backport", "Agate 1", 2, "anthropic", "agate"),
        ("test-model", "Gem 1", 1, "anthropic", "gem"),
        ("test-cheap", "Gem 2", 2, "anthropic", "gem"),
        ("stored", "Gem 3", 3, "anthropic", "gem"),
        ("recent", "Gem 4", 4, "anthropic", "gem"),
        ("favorite", "Gem 5", 5, "anthropic", "gem"),
        ("earlier", "Gem 6", 6, "anthropic", "gem"),
        ("latest", "Gem 7", 7, "anthropic", "gem"),
        ("second-old", "Gem 1", 1, "other", "gem"),
        ("second-new", "Gem 2", 2, "other", "gem"),
    ] {
        let mut model = proto.clone();
        model.id = id.to_owned();
        model.provider = provider.to_owned();
        model.release = Some(opencode_core::model::ModelRelease {
            name: name.to_owned(),
            released: format!("2026-{month:02}-01"),
            family: (!family.is_empty()).then(|| family.to_owned()),
        });
        rows.push(model);
        if !matches!(id, "old" | "earlier" | "second-old") {
            expected.push(id);
        }
    }
    host.state.catalog_models = rows;
    host.state.model_menu.stored_model = "stored".to_owned();
    host.state.active_agent = Some("coach".to_owned());
    host.state.recent_models = vec!["recent".to_owned()];
    let models = &host.state.catalog_models;
    host.state.favorites = crate::tui::favorites::Favorites::set(
        &fixture.paths.data_dir,
        models,
        models.iter().find(|m| m.id == "favorite").unwrap(),
        true,
    )
    .unwrap();
    host.state.open_models();
    assert_eq!(host.state.displayed_model(), "test-cheap");
    assert_eq!(selected(&host), Some("test-cheap"));
    let entries = host.state.model_picker_entries();
    let mut visible = entries
        .iter()
        .filter_map(|row| row.model().map(|model| model.id.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(visible[..2], ["favorite", "recent"]);
    expected.sort_unstable();
    visible.sort_unstable();
    assert_eq!(visible, expected);
    let groups = entries
        .iter()
        .filter_map(|row| match row {
            crate::tui::models::PickerRow::More(group) => Some(group.label()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(groups, ["+2 more · anthropic", "+1 more · other"]);
    host.state.edit_model_query(Some("Gem"));
    let entries = host.state.model_picker_entries();
    for route in ["earlier", "second-old", "latest"] {
        assert!(entries
            .iter()
            .any(|row| row.model().is_some_and(|model| model.id == route)));
    }
    assert!(entries.iter().all(|row| row.model().is_some()));
}

#[tokio::test]
async fn model_series_keep_focus_after_unstarring_and_refreshing_older_releases() {
    let fixture = model_effort::grouped_fixture();
    let mut host = test_host(&fixture).await;
    host.state.open_models();
    host.state.handle_paste("granite-old");
    star(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.open_models();
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(selected(&host), Some("granite-old"));
    star(&mut host).await;
    assert!(ids(&host).is_empty());
    assert_eq!(selected(&host), Some("granite-old"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.open_models();
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(
        host.state.selected_group().unwrap().label(),
        "+2 more · anthropic"
    );
    let models = &host.state.catalog_models;
    for model in models
        .iter()
        .filter(|row| matches!(row.id.as_str(), "granite-mid" | "granite-old"))
    {
        crate::tui::favorites::Favorites::set(&fixture.paths.data_dir, models, model, true)
            .unwrap();
    }
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(ids(&host).len(), 2);
    assert!(host.state.selected_group().is_none());
    assert_eq!(selected(&host), Some("granite-mid"));
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(fork_picker::draw(&mut host, 110, 30).contains("granite-old"));
    assert_eq!(host.runner.config().model.id, "test-model");
}

#[tokio::test]
async fn model_picker_releases_keep_favorites_recents_and_variants_on_exact_routes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(path).unwrap();
    for (id, name, day) in [
        ("series-new", "Current edition", "2026-09-01"),
        ("series-old", "test-model", "2025-06-04"),
    ] {
        catalog.push_str(&format!(
            r#"
[[models]]
id = "{id}"
provider = "anthropic"
context_window = 16384
max_output = 1024
supports_thinking = true
release = {{name="{name}", released="{day}", family="opal-core"}}
"#
        ));
    }
    std::fs::write(path, catalog).unwrap();
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("preserve this draft");
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("OPAL-CORE 2025");
    assert_eq!(selected(&host), Some("series-old"));
    star(&mut host).await;
    assert_eq!(ids(&host), ["series-old"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("TEST-MODEL");
    assert_eq!(selected(&host), Some("test-model"));
    let ordered: Vec<_> = host
        .state
        .model_picker_rows()
        .into_iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(ordered, ["test-model", "series-old"]);
    let stale = favorite_event(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    host.execute_effect(stale).await;
    assert_eq!(ids(&host), ["series-old"]);
    assert_eq!(selected(&host), Some("series-old"));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(selected(&host), Some("series-old"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.displayed_model(), "series-old");
    assert_eq!(
        host.state.recent_models.first().map(String::as_str),
        Some("series-old")
    );
    assert_eq!(
        host.runtime
            .repository
            .get_session(host.session_id)
            .unwrap()
            .unwrap()
            .model_id,
        "series-old"
    );
    host_key(&mut host, KeyCode::Char('t'), KeyModifiers::CONTROL).await;
    assert!(host.runner.config().reasoning_effort.is_some());
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("opal-core");
    assert_eq!(selected(&host), Some("series-old"));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!(selected(&host), Some("series-new"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let saved = std::fs::read_to_string(fixture.paths.data_dir.join(FILE)).unwrap();
    assert!(
        saved.contains("series-old")
            && !saved.contains("test-model")
            && !saved.contains("opal-core")
    );
    assert_eq!(host.state.composer.text(), "preserve this draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn favorite_filtering_order_focus_and_persistence_are_independent_of_drafts() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    extra_models(&fixture);
    let mut host = test_host(&fixture).await;
    let path = fixture.paths.data_dir.join(FILE);
    workspace_shortcut(&mut host, '.').await;
    assert!(rendered_screen(&host.state).contains("No available favorites"));
    assert!(!path.exists() && ids(&host).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    fixture.write_workspace_file("notes.pdf", "%PDF-1.7\nlocal\n%%EOF");
    submit_draft(&mut host, "/attach notes.pdf").await;
    host.state.composer.set_text("keep my draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'm').await;
    assert_eq!(selected(&host), Some("test-model"));
    let screen = rendered_screen(&host.state);
    for label in ["Ctrl+F", "Type to filter", "current", "200000 ctx"] {
        assert!(screen.contains(label), "{screen}");
    }
    assert!(!screen.contains("retired"));
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!(selected(&host), Some("test-cheap"));
    let stale = favorite_event(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    host.execute_effect(stale).await;
    assert!(!path.exists());
    host_key_plain(&mut host, KeyCode::Up).await;
    let once = favorite_event(&mut host);
    host.execute_effect(once.clone()).await;
    host.execute_effect(once).await;
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    assert_eq!(ids(&host), ["test-cheap"]);
    assert_eq!(selected(&host), Some("test-cheap"));
    assert!(rendered_screen(&host.state).contains("★"));
    host.state.handle_paste("third\n/fast");
    assert!(rendered_screen(&host.state).contains("one line"));
    host.state.handle_paste("THIRD anth");
    assert_eq!(selected(&host), Some("third"));
    star(&mut host).await;
    assert_eq!(ids(&host), ["third", "test-cheap"]);
    assert_eq!(selected(&host), Some("third"));
    assert_eq!(host.state.recent_models, ["test-model"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "keep my draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "notes.pdf")));
    assert!(host.state.composer.history().is_empty());
    assert!(!fixture.workspace.join(FILE).exists());
    let file = std::fs::read_to_string(&path).unwrap();
    for hidden in [
        "keep my draft",
        "notes.pdf",
        "tui-test-key",
        "base_url",
        "127.0.0.1",
    ] {
        assert!(!file.contains(hidden));
    }
    let mut reloaded = test_host(&fixture).await;
    assert_eq!(ids(&reloaded), ["third", "test-cheap"]);
    submit_draft(&mut reloaded, "/model").await;
    let order: Vec<_> = reloaded
        .state
        .model_picker_rows()
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(order, ["third", "test-cheap", "test-model", "offline"]);
    assert_eq!(selected(&reloaded), Some("test-model"));
    host_key_plain(&mut reloaded, KeyCode::Home).await;
    assert_eq!(selected(&reloaded), Some("third"));
    star(&mut reloaded).await;
    assert_eq!(selected(&reloaded), Some("third"));
    assert_eq!(ids(&reloaded), ["test-cheap"]);
    workspace_shortcut(&mut host, 'm').await;
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(ids(&host), ["test-cheap"]);
    assert_eq!(selected(&host), Some("test-model"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(selected(&host), Some("offline"));
    star(&mut host).await;
    assert_eq!(ids(&host), ["test-cheap"]);
    assert!(rendered_screen(&host.state).contains("No available model"));
    host_type(&mut host, "zzzz").await;
    assert!(selected(&host).is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("No matching models"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cycling_skips_unavailable_retired_and_reassigned_ids_and_keeps_queue_local() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    extra_models(&fixture);
    let path = fixture.paths.data_dir.join(FILE);
    let original = r#"{"favorites":[{"provider":"missing","model":"test-model"},{"provider":"anthropic","model":"retired"},{"provider":"missing","model":"offline"},{"provider":"anthropic","model":"third"},{"provider":"anthropic","model":"test-cheap"}]}"#;
    std::fs::write(&path, original).unwrap();
    let mut host = test_host(&fixture).await;
    assert_eq!(ids(&host), ["offline", "third", "test-cheap"]);
    let id = host.session_id;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "waiting").await;
    workspace_shortcut(&mut host, 'q').await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.handle_background(synthetic_turn(&host, TurnStopReason::Completed))
        .await;
    host.state.composer.set_text("private draft");
    workspace_shortcut(&mut host, '.').await;
    assert_eq!(host.runtime.model.id, "third");
    assert_eq!(host.state.recent_models, ["third", "test-model"]);
    host_key(&mut host, KeyCode::F(2), KeyModifiers::CONTROL).await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert_eq!(
        host.state.recent_models,
        ["test-cheap", "third", "test-model"]
    );
    host_key(
        &mut host,
        KeyCode::F(2),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
    .await;
    assert_eq!(host.runtime.model.id, "third");
    workspace_shortcut(&mut host, ',').await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(ids(&host), ["offline", "third", "test-cheap"]);
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    assert_eq!(host.state.composer.text(), "private draft");
    assert_eq!(host.state.queued().unwrap()[0], "waiting");
    assert!(!host.state.followups.running(id));
    assert!(host
        .runtime
        .repository
        .load_messages(id)
        .unwrap()
        .is_empty());
    let record = host.runtime.repository.get_session(id).unwrap().unwrap();
    assert_eq!(record.model_id, "test-cheap");
    host.new_session();
    host.execute_effect(Effect::CycleFavorite {
        session: id,
        reverse: false,
    })
    .await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(host.state.queued().is_none());
    host.load_session(id).await;
    assert_eq!(host.state.queued().unwrap()[0], "waiting");
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn failed_saves_and_ineligible_favorite_requests_keep_the_last_good_choice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let path = fixture.paths.data_dir.join(FILE);
    host.state.open_models();
    star(&mut host).await;
    assert_eq!(ids(&host), ["test-model"]);
    std::fs::write(&path, "broken data").unwrap();
    host_key_plain(&mut host, KeyCode::Down).await;
    star(&mut host).await;
    assert!(rendered_screen(&host.state).contains("Could not save"));
    assert_eq!(ids(&host), ["test-model"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken data");
    std::fs::remove_file(&path).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let stale = favorite_event(&mut host);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.open_models();
    host.execute_effect(stale).await;
    assert!(!path.exists());
    host.state.busy = true;
    star(&mut host).await;
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    star(&mut host).await;
    host.state.worker_parent = None;
    host.state.user_shell = UserShell::Editing;
    star(&mut host).await;
    host.state.user_shell = UserShell::Off;
    assert!(!path.exists());
    assert!(ids(&host).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    prepare_queue_job(&mut host);
    host_key(&mut host, KeyCode::F(2), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fixed_primary_models_remain_in_effect_and_automatic_agents_follow_favorites() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_project_agent(
        "fixed",
        "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nInspect",
    );
    fixture.write_project_agent("flex", "---\nmode: primary\ntools: read\n---\nInspect");
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/agent fixed").await;
    workspace_shortcut(&mut host, 'm').await;
    assert_eq!(selected(&host), Some("test-cheap"));
    assert!(rendered_screen(&host.state).contains("current test-cheap"));
    star(&mut host).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    star(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    workspace_shortcut(&mut host, '.').await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(host.state.displayed_model(), "test-cheap");
    assert!(rendered_screen(&host.state).contains("selects its own model"));
    submit_draft(&mut host, "/agent flex").await;
    workspace_shortcut(&mut host, '.').await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.state.displayed_model(), "test-cheap");
    assert_eq!(host.active_agent.as_deref(), Some("flex"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn explicit_selection_repairs_an_unavailable_history_row_but_rejects_concurrent_changes() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let repo = host.runtime.repository.clone();
    let legacy = repo
        .create_session(&NewSession::new(&host.runtime.workspace_key, "absent"))
        .unwrap();
    host.load_session(legacy.id).await;
    assert_eq!(host.state.model_id, "test-model");
    assert_eq!(
        repo.get_session(legacy.id).unwrap().unwrap().model_id,
        "absent"
    );
    host.state.open_models();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        repo.get_session(legacy.id).unwrap().unwrap().model_id,
        "test-model"
    );
    host.state.open_models();
    host_key_plain(&mut host, KeyCode::Down).await;
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    repo.update_session_model(legacy.id, "external").unwrap();
    host.execute_effect(stale).await;
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(
        repo.get_session(legacy.id).unwrap().unwrap().model_id,
        "external"
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn reload_reads_global_stars_and_never_replays_project_preferences_or_changes_drafts() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file(
        FILE,
        r#"{"favorites":[{"provider":"anthropic","model":"test-model"}]}"#,
    );
    host.state.composer.set_text("untouched");
    let id = host.session_id;
    let path = fixture.paths.data_dir.join(FILE);
    std::fs::write(
        &path,
        r#"{"favorites":[{"provider":"anthropic","model":"test-cheap"}]}"#,
    )
    .unwrap();
    workspace_shortcut(&mut host, 'r').await;
    assert_eq!(ids(&host), ["test-cheap"]);
    assert_eq!(host.session_id, id);
    assert_eq!(host.state.composer.text(), "untouched");
    std::fs::write(&path, "malformed").unwrap();
    workspace_shortcut(&mut host, 'r').await;
    assert_eq!(ids(&host), ["test-cheap"]);
    assert!(host.state.model_menu.load_failed);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "malformed");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

// Each layer that awaits a keypress stores its future inline. A workspace
// rebuild used to triple this size and overflow the Windows debug test stack
// when opening favorites after a model switch. Keep room for nested callers.
#[tokio::test]
async fn shortcut_future_leaves_stack_space_for_nested_key_handlers() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let size = std::mem::size_of_val(&workspace_shortcut(&mut host, '.'));
    assert!(size < 16 * 1024, "shortcut future uses {size} bytes");
    endpoint.shutdown();
}

// Both the synchronous event loop and composed shortcuts retain these
// futures. A complete staged workspace must stay outside either dispatcher.
#[tokio::test]
async fn workspace_and_effect_dispatchers_leave_stack_for_windows_reload() {
    use crate::tui::workspace::WorkspaceAction;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let workspace = std::mem::size_of_val(&host.workspace_action(id, WorkspaceAction::Reload));
    let effect = std::mem::size_of_val(&host.execute_effect(Effect::OpenVariants));
    assert!(
        workspace < 8 * 1024,
        "workspace dispatcher uses {workspace} bytes"
    );
    assert!(effect < 4 * 1024, "effect dispatcher uses {effect} bytes");
    endpoint.shutdown();
}
