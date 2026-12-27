use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::ReasoningEffort::{High, Low, Medium};

fn paint(host: &mut Host) -> String {
    host.state.model_menu.current_effort = host.runner.config().reasoning_effort;
    fork_picker::draw(host, 110, 30)
}

async fn detail(host: &mut Host, route: &str) {
    host.state.open_models();
    host_type(host, route).await;
    let list = paint(host);
    assert!(list.contains("→ Effort"), "{list}");
    host_key_plain(host, KeyCode::Right).await;
    let shown = paint(host);
    for expected in [
        "Reasoning effort",
        route,
        "anthropic",
        "Default",
        "Low",
        "Medium",
        "High",
        "Enter Apply model",
    ] {
        assert!(shown.contains(expected), "{expected} {shown}");
    }
}

async fn choose(host: &mut Host, model: &str, steps: usize) -> Effect {
    detail(host, model).await;
    host_key_plain(host, KeyCode::Home).await;
    for _ in 0..steps {
        host_key_plain(host, KeyCode::Down).await;
    }
    let screen = paint(host);
    let effect = press_key(&mut host.state, KeyCode::Enter)
        .pop()
        .unwrap_or_else(|| panic!("{screen}"));
    assert!(matches!(effect, Effect::ApplyModelEffort(_)));
    effect
}

#[tokio::test]
async fn combined_model_selection_keeps_the_plan_and_draft_and_applies_the_reviewed_effort_to_one_route(
) {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host_key_plain(&mut host, KeyCode::Tab).await;
    let draft = "unsent prompt λ";
    host.state.composer.set_text(draft);
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let ticket = choose(&mut host, "test-cheap", 2).await;
    host.execute_effect(ticket).await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(host.state.composer.text(), draft);
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(provider.turn_requests().is_empty());
    let db = host.runtime.repository.clone();
    let row = db.get_session(id).unwrap().unwrap();
    assert_eq!(row.model_id, "test-cheap");
    assert_eq!(
        db.session_effort(&row, "build", "test-cheap").unwrap(),
        Some(Some(Medium))
    );
    assert!(db.load_messages(id).unwrap().is_empty());
    drop(host);

    let mut host = test_host(&fixture).await;
    host.load_session(id).await;
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    host_key_plain(&mut host, KeyCode::Tab).await;
    submit_draft(&mut host, "compute").await;
    next_turn(&mut host).await;
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        request_json(&requests[0])["thinking"]["budget_tokens"],
        4096
    );
    let ticket = choose(&mut host, "test-cheap", 0).await;
    host.execute_effect(ticket).await;
    assert_eq!(host.runner.config().reasoning_effort, None);
    assert_eq!(
        db.session_effort(&row, "build", "test-cheap").unwrap(),
        Some(None)
    );
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn effort_detail_ignores_unpainted_resized_pasted_and_repeated_choices_and_returns_to_the_filter(
) {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        host.state.composer.set_text("untouched");
        detail(&mut host, "test-cheap").await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(fork_picker::draw(&mut host, 33, 11).contains("Enlarge"));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        host.state
            .model_menu
            .check_screen(ratatui::layout::Size::new(109, 30));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        host.state.handle_paste("High");
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        paint(&mut host);
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let key = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
        }
        host_key(&mut host, KeyCode::Enter, KeyModifiers::CONTROL).await;
        assert!(paint(&mut host).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Left).await;
        assert_eq!(host.state.model_menu.query, "test-cheap");
        assert!(paint(&mut host).contains("switch model"));
        host_key_plain(&mut host, KeyCode::Right).await;
        assert!(paint(&mut host).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(paint(&mut host).contains("switch model"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "untouched");
        assert_eq!(host.runner.config().model.id, "test-model");
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        assert!(host.state.overlay.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_new_conflict_blocks_saving_a_favorite_and_applying_a_highlighted_model() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let db = host.runtime.repository.clone();
    let before = db.get_session(id).unwrap().unwrap();
    type_into(&mut host.state, "keep this draft");
    host.state.open_models();
    host_type(&mut host, "test-cheap").await;
    assert_eq!(host.state.selected_model().unwrap().id, "test-cheap");
    let file = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(file).unwrap();
    let changed = format!("{original}\n[[models]]\nid='test-cheap'\nprovider='anthropic'\ncontext_window=8192\nmax_output=256\n");
    std::fs::write(file, changed).unwrap();
    host_key(&mut host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
    assert!(host.state.favorites.ids().next().is_none());
    assert!(host
        .state
        .model_menu
        .notice
        .is_some_and(|notice| notice.contains("No available model")));
    assert!(!fixture
        .paths
        .data_dir
        .join("tui-model-favorites.json")
        .exists());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, id);
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(db.get_session(id).unwrap().unwrap(), before);
    assert_eq!(host.state.composer.text(), "keep this draft");
    std::fs::write(file, original).unwrap();
    host.switch_model("test-cheap".to_owned(), true).await;
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn stale_effort_selection_cannot_follow_an_owner_change_a_write_failure_or_a_replayed_key() {
    let provider = MockAnthropic::start().await;
    for case in [
        "busy",
        "write",
        "owner",
        "catalog",
        "new chat",
        "fixed",
        "history",
        "detached",
        "duplicate model",
        "duplicate provider",
        "disk collision",
        #[cfg(unix)]
        "linked catalog",
    ] {
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        if case == "fixed" {
            host.switch_agent(Some("coach".into()));
        }
        let id = host.session_id;
        let db = host.runtime.repository.clone();
        let row = db.get_session(id).unwrap().unwrap();
        let ticket = choose(&mut host, "test-cheap", 3).await;
        let path = crate::runtime::database_path(&fixture.paths);
        let client = rusqlite::Connection::open(&path).unwrap();
        let original = host.runtime.snapshot_manager.clone();
        match case {
            "busy" => host.state.busy = true,
            "detached" => {
                let other = fixture.state_root.join("other.db");
                let _other_db = SqliteRepository::open(&other).unwrap();
                host.runtime.snapshot_manager =
                    opencode_storage::snapshots::GitSnapshotManager::new(
                        host.runtime.workspace_root.clone(),
                        fixture.state_root.clone(),
                        other,
                    )
                    .unwrap();
            }
            "write" => {
                client
                    .execute_batch(
                        "CREATE TRIGGER reject_pick BEFORE INSERT ON session_efforts
                         BEGIN SELECT RAISE(IGNORE); END;",
                    )
                    .unwrap();
            }
            "owner" => {
                db.set_session_agent(id, Some("coach")).unwrap();
            }
            "duplicate model" => {
                let catalog = &mut host.runtime.loaded.catalog;
                let duplicate = catalog.model("test-cheap").unwrap().clone();
                catalog.models.push(duplicate);
            }
            "duplicate provider" => {
                let catalog = &mut host.runtime.loaded.catalog;
                let duplicate = catalog.provider("anthropic").unwrap().clone();
                catalog.providers.push(duplicate);
            }
            "disk collision" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let mut text = std::fs::read_to_string(file).unwrap();
                text.push_str("\n[[models]]\nid='test-cheap'\nprovider='anthropic'\ncontext_window=8192\nmax_output=256\n");
                std::fs::write(file, text).unwrap();
            }
            #[cfg(unix)]
            "linked catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let moved = file.with_extension("moved");
                std::fs::rename(file, &moved).unwrap();
                std::os::unix::fs::symlink(&moved, file).unwrap();
            }
            "catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let text = std::fs::read_to_string(file).unwrap();
                std::fs::write(file, text.replace("max_output = 8192", "max_output = 4096"))
                    .unwrap();
            }
            "new chat" => host.new_session(),
            "history" => {
                client
                    .execute(
                        "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                        [id.to_string()],
                    )
                    .unwrap();
            }
            _ => {}
        }
        host.execute_effect(ticket.clone()).await;
        match case {
            "busy" => host.state.busy = false,
            "detached" => host.runtime.snapshot_manager = original,
            "write" => client.execute_batch("DROP TRIGGER reject_pick;").unwrap(),
            "owner" => {
                db.set_session_agent(id, None).unwrap();
            }
            "new chat" => host.load_session(id).await,
            "history" => {
                client
                    .execute(
                        "UPDATE sessions SET created_at=?1 WHERE id=?2",
                        rusqlite::params![row.created_at, id.to_string()],
                    )
                    .unwrap();
            }
            _ => {}
        }
        host.execute_effect(ticket).await;
        assert_eq!(
            db.get_session(id).unwrap().unwrap().model_id,
            row.model_id,
            "{case}"
        );
        assert_eq!(host.runtime.model.id, "test-model", "{case}");
        assert_eq!(host.runner.config().reasoning_effort, Some(Low), "{case}");
        assert_eq!(
            db.session_effort(&row, "build", "test-model").unwrap(),
            None
        );
        assert!(provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[tokio::test]
async fn combined_model_effort_respects_a_temporary_project_override_and_an_automatic_primary() {
    let provider = MockAnthropic::start().await;
    for project in [false, true] {
        let fixture = variant_fixture(&provider.base_url);
        fixture.write_project_agent("writer", "---\nmode: primary\ntools: read\n---\nReview.");
        if project {
            let config = std::fs::read_to_string(&fixture.paths.project_config).unwrap();
            fixture.write_workspace_file(
                "opencode.toml",
                &format!("reasoning_effort = 'low'\n{config}"),
            );
        }
        let mut host = test_host(&fixture).await;
        host.switch_agent(Some("writer".into()));
        let ticket = choose(&mut host, "test-cheap", 3).await;
        host.execute_effect(ticket).await;
        let row = host.current_session_record().unwrap();
        let db = host.runtime.repository.clone();
        assert_eq!(row.model_id, "test-cheap");
        assert_eq!(
            db.get_session_agent(row.id).unwrap().as_deref(),
            Some("writer")
        );
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert_eq!(
            db.session_effort(&row, "writer", "test-cheap").unwrap(),
            (!project).then_some(Some(High))
        );
        host.new_session();
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
