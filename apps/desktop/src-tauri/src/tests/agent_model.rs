use super::*;

fn coach(model: &str) -> String {
    format!("---\ndescription: Custom\nmode: all\nmodel: {model}\n---\nPRIVATE_AGENT_BODY\n")
}

fn ambiguous_fixture(provider: &MockProvider) -> WorkspaceFixture {
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut raw = std::fs::read_to_string(path).unwrap();
    for limit in [2048, 4096] {
        raw.push_str(&format!(
            "\n[[models]]\nid='private-choice'\nprovider='anthropic'\ncontext_window={limit}\nmax_output=1024\n"
        ));
    }
    std::fs::write(path, raw).unwrap();
    write_custom_agent(&fixture, "coach", &coach("private-choice"));
    fixture
}

fn private_refusal(error: &str) {
    assert!(!error.is_empty());
    for marker in [
        "private",
        "coach",
        "anthropic",
        "secret",
        "http",
        "test-model",
        "cheap-model",
    ] {
        assert!(!error.to_lowercase().contains(marker), "{error}");
    }
}

async fn unchanged(runtime: &AppRuntime, before: &WorkspaceSnapshot, provider: &MockProvider) {
    let after = runtime.bootstrap().await.unwrap();
    assert_eq!(after.session, before.session);
    assert_eq!(after.sessions, before.sessions);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.model_id, before.model_id);
    assert!(!after.busy && after.running_session_ids.is_empty() && after.messages.is_empty());
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_primary_never_changes_the_saved_agent_or_pending_selection() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = ambiguous_fixture(&provider);
    let (runtime, _) = start_runtime(&fixture).await;
    let before = runtime.bootstrap().await.unwrap();
    private_refusal(&runtime.set_agent("coach").await.unwrap_err());
    unchanged(&runtime, &before, &provider).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let before = runtime.bootstrap().await.unwrap();
    private_refusal(&runtime.set_agent("coach").await.unwrap_err());
    unchanged(&runtime, &before, &provider).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    assert!(repo.get_session_agent(id).unwrap().is_none());
    runtime.shutdown().await;
    provider.shutdown().await;
}

async fn ambiguous_command(child: bool) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = ambiguous_fixture(&provider);
    let (runtime, _) = start_runtime(&fixture).await;
    for existing in [false, true] {
        if existing {
            runtime.new_session().await.unwrap();
        }
        let before = runtime.bootstrap().await.unwrap();
        let result = runtime
            .send_prompt_command(
                "PRIVATE_REQUEST",
                Vec::new(),
                Some(t91_overrides(Some("coach"), None, child)),
            )
            .await;
        private_refusal(&result.unwrap_err());
        unchanged(&runtime, &before, &provider).await;
    }
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_agent_blocks_primary_command_before_creating_a_chat() {
    ambiguous_command(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_agent_blocks_worker_command_before_creating_either_chat() {
    ambiguous_command(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn built_in_worker_roles_cannot_fall_through_an_ambiguous_model() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = ambiguous_fixture(&provider);
    let path = fixture.workspace.join("opencode.toml");
    let raw = std::fs::read_to_string(&path)
        .unwrap()
        .replace(CHEAP_MODEL, "private-choice");
    std::fs::write(
        path,
        format!("{raw}\n[agents.general]\nmodel='private-choice'\n"),
    )
    .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    let before = runtime.bootstrap().await.unwrap();
    for role in ["explore", "general"] {
        let result = runtime
            .send_prompt_command(
                "PRIVATE_REQUEST",
                Vec::new(),
                Some(t91_overrides(Some(role), None, true)),
            )
            .await;
        private_refusal(&result.unwrap_err());
        unchanged(&runtime, &before, &provider).await;
    }
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_provider_is_refused_even_when_its_model_id_is_unique() {
    let provider = MockProvider::start(Vec::new()).await;
    let other = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_deref().unwrap();
    let mut raw = std::fs::read_to_string(path).unwrap();
    for url in [&provider.base_url, &other.base_url] {
        raw.push_str(&format!(
            "\n[[providers]]\nid='private-provider'\nkind='anthropic'\nbase_url='{url}'\napi_key_env='PRIVATE_ENV'\n"
        ));
    }
    raw.push_str("\n[[models]]\nid='private-model'\nprovider='private-provider'\ncontext_window=2048\nmax_output=1024\n");
    std::fs::write(path, raw).unwrap();
    write_custom_agent(&fixture, "coach", &coach("private-model"));
    let (runtime, _) = start_runtime(&fixture).await;
    let before = runtime.bootstrap().await.unwrap();
    private_refusal(&runtime.set_agent("coach").await.unwrap_err());
    for child in [false, true] {
        let error = runtime
            .send_prompt_command(
                "PRIVATE_REQUEST",
                Vec::new(),
                Some(t91_overrides(Some("coach"), None, child)),
            )
            .await
            .unwrap_err();
        private_refusal(&error);
        unchanged(&runtime, &before, &provider).await;
        assert_eq!(other.request_count(), 0);
    }
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_selection_keeps_the_reviewed_agent_and_releases_the_next_send() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("AFTER_REFRESH"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(&fixture, "coach", &coach(CHEAP_MODEL));
    write_custom_agent(&fixture, "other", &coach(TEST_MODEL));
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let before = runtime.set_agent("coach").await.unwrap();
    write_custom_agent(&fixture, "other", &coach(CHEAP_MODEL));
    private_refusal(&runtime.set_agent("other").await.unwrap_err());
    write_custom_agent(&fixture, "coach", &coach(TEST_MODEL));
    private_refusal(&runtime.send_prompt("PRIVATE_REQUEST").await.unwrap_err());
    unchanged(&runtime, &before, &provider).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    assert_eq!(
        repo.get_session_agent(id).unwrap().as_deref(),
        Some("coach")
    );
    write_custom_agent(&fixture, "coach", &coach(CHEAP_MODEL));
    runtime.send_prompt("Reviewed").await.unwrap();
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after.agent, "coach");
    assert!(t91_has_text(&after.messages, "AFTER_REFRESH"));
    let requests = t91_turn_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert_eq!(t91_request_model(&requests[0]), CHEAP_MODEL);
    assert!(!requests[0].contains("PRIVATE_REQUEST"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_rechecks_agent_and_provider_changes_before_and_after_build() {
    let provider = MockProvider::start(Vec::new()).await;
    let other = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let agent = fixture.workspace.join(".opencode/agents/coach.md");
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(catalog).unwrap();
    let redirected = original.replace(
        provider.base_url.trim_end_matches('/'),
        other.base_url.trim_end_matches('/'),
    );
    assert_ne!(original, redirected);
    write_custom_agent(&fixture, "coach", &coach(CHEAP_MODEL));
    let (runtime, _) = start_runtime(&fixture).await;
    let before = runtime.bootstrap().await.unwrap();
    for path in [&agent, catalog] {
        let initial = std::fs::read_to_string(path).unwrap();
        let changed = if path == &agent {
            coach(TEST_MODEL)
        } else {
            redirected.clone()
        };
        for during_build in [false, true] {
            for child in [false, true] {
                if during_build {
                    let path = path.clone();
                    let changed = changed.clone();
                    runtime
                        .after_next_turn_build(move || std::fs::write(path, changed).unwrap())
                        .await;
                } else {
                    std::fs::write(path, &changed).unwrap();
                }
                let result = runtime
                    .send_prompt_command(
                        "PRIVATE_REQUEST",
                        Vec::new(),
                        Some(t91_overrides(Some("coach"), None, child)),
                    )
                    .await;
                std::fs::write(path, &initial).unwrap();
                private_refusal(&result.unwrap_err());
                unchanged(&runtime, &before, &provider).await;
                assert_eq!(other.request_count(), 0);
            }
        }
    }
    runtime.shutdown().await;
    provider.shutdown().await;
    other.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_saved_agent_cannot_retarget_an_in_flight_send() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(&fixture, "coach", &coach(CHEAP_MODEL));
    write_custom_agent(&fixture, "replacement", &coach(TEST_MODEL));
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    runtime.set_agent("coach").await.unwrap();
    let file = opencode_tui::runtime::database_path(&fixture.paths);
    let repo = opencode_storage::repository::SqliteRepository::open(&file).unwrap();
    assert_eq!(
        repo.get_session_agent(id).unwrap().as_deref(),
        Some("coach")
    );
    runtime
        .after_next_turn_build(move || {
            let db = opencode_storage::repository::SqliteRepository::open(file).unwrap();
            db.set_session_agent(id, Some("replacement")).unwrap();
        })
        .await;
    private_refusal(&runtime.send_prompt("PRIVATE_REQUEST").await.unwrap_err());
    assert_eq!(
        repo.get_session_agent(id).unwrap().as_deref(),
        Some("replacement")
    );
    let state = runtime.bootstrap().await.unwrap();
    assert!(state.messages.is_empty() && !state.busy);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_custom_model_keeps_the_visible_automatic_fallback() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ANSWER"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(&fixture, "coach", &coach("absent-model"));
    let (runtime, _) = start_runtime(&fixture).await;
    let selected = runtime.set_agent("coach").await.unwrap();
    assert_eq!(selected.model_id, TEST_MODEL);
    assert!(selected
        .warnings
        .iter()
        .any(|line| line.contains("using Automatic")));
    runtime
        .send_prompt("Use the reviewed fallback")
        .await
        .unwrap();
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after.agent, "coach");
    let request = t91_turn_requests(&provider);
    assert_eq!(request.len(), 1);
    assert_eq!(t91_request_model(&request[0]), TEST_MODEL);
    assert!(request_system_text(&request[0]).contains("PRIVATE_AGENT_BODY"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_command_reviews_only_the_target_projects_agent() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("HIDDEN_ANSWER"))]).await;
    let fixture = ambiguous_fixture(&provider);
    let other = fixture.add_workspace("other-agent-project");
    let agents = other.join(".opencode/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("coach.md"),
        coach(CHEAP_MODEL).replace("PRIVATE_AGENT_BODY", "OTHER_AGENT_BODY"),
    )
    .unwrap();
    let (runtime, sink) = start_runtime(&fixture).await;
    runtime
        .open_workspace(&other.to_string_lossy())
        .await
        .unwrap();
    let hidden = runtime.new_session().await.unwrap().session.id;
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .unwrap();
    let displayed = runtime.new_session().await.unwrap().session.id;
    let prompt = || Some(t91_overrides(Some("coach"), None, false));
    private_refusal(
        &runtime
            .send_prompt_command("PRIVATE_REQUEST", Vec::new(), prompt())
            .await
            .unwrap_err(),
    );
    let sent = runtime
        .send_prompt_to_session_command(&hidden.to_string(), "Hidden", prompt())
        .await
        .unwrap();
    assert_eq!(sent.session_id, hidden);
    wait_for_turn_finished(&sink, hidden, EVENT_TIMEOUT).await;
    let after = runtime.bootstrap().await.unwrap();
    assert_eq!(after.session.unwrap().id, displayed);
    assert!(after.messages.is_empty());
    let requests = t91_turn_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert_eq!(t91_request_model(&requests[0]), CHEAP_MODEL);
    assert!(request_system_text(&requests[0]).contains("OTHER_AGENT_BODY"));
    assert!(!requests[0].contains("PRIVATE_AGENT_BODY"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewed_explicit_model_still_wins_for_the_agent_and_worker() {
    for child in [false, true] {
        let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ANSWER"))]).await;
        let fixture = ambiguous_fixture(&provider);
        let (runtime, _) = start_runtime(&fixture).await;
        runtime
            .send_prompt_command(
                "Explicit choice",
                Vec::new(),
                Some(t91_overrides(Some("coach"), Some(CHEAP_MODEL), child)),
            )
            .await
            .unwrap();
        let after = t91_wait_for_parent_messages(&runtime, 2, EVENT_TIMEOUT).await;
        assert_eq!(after.agent, "build");
        assert_eq!(after.model_id, TEST_MODEL);
        let requests = t91_turn_requests(&provider);
        assert_eq!(requests.len(), 1);
        assert_eq!(t91_request_model(&requests[0]), CHEAP_MODEL);
        assert!(request_system_text(&requests[0]).contains("PRIVATE_AGENT_BODY"));
        assert_eq!(
            after
                .sessions
                .iter()
                .filter(|row| row.parent_id.is_some())
                .count(),
            usize::from(child)
        );
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_turns_refuse_a_repointed_provider_before_and_after_build() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ORIGINAL"))]).await;
    let changed = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.clone().unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    for existing in [false, true] {
        if existing {
            runtime.new_session().await.unwrap();
        }
        let before = runtime.bootstrap().await.unwrap();
        for during_build in [false, true] {
            for action in ["plain", "target", "child"] {
                if !existing && action == "target" {
                    continue;
                }
                if during_build {
                    let path = path.clone();
                    let other = changed.base_url.clone();
                    runtime
                        .after_next_turn_build(move || write_models(&path, &other))
                        .await;
                } else {
                    write_models(&path, &changed.base_url);
                }
                let result = match action {
                    "target" => {
                        runtime
                            .send_prompt_to_session(
                                &before.session.as_ref().unwrap().id.to_string(),
                                "PRIVATE_REQUEST",
                            )
                            .await
                    }
                    "child" => {
                        runtime
                            .send_prompt_command(
                                "PRIVATE_REQUEST",
                                Vec::new(),
                                Some(t91_overrides(Some("build"), None, true)),
                            )
                            .await
                    }
                    _ => runtime.send_prompt("PRIVATE_REQUEST").await,
                };
                std::fs::write(&path, &original).unwrap();
                private_refusal(&result.unwrap_err());
                unchanged(&runtime, &before, &provider).await;
                assert_eq!(changed.request_count(), 0);
            }
        }
    }
    // Editing a different model cannot invalidate the route we approved.
    let edited = original.replace("context_window = 100000", "context_window = 108000");
    assert_ne!(edited, original);
    std::fs::write(&path, &edited).unwrap();
    runtime.send_prompt("Reviewed").await.unwrap();
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(t91_has_text(&after.messages, "ORIGINAL"));
    assert_eq!(t91_turn_requests(&provider).len(), 1);
    assert_eq!(changed.request_count(), 0);
    runtime.shutdown().await;
    changed.shutdown().await;
    provider.shutdown().await;
}
