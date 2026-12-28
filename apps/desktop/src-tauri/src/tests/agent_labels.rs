use super::*;
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};

#[tokio::test]
async fn agent_labels_keep_private_names_and_implicit_descriptions_out_of_read_only_views() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\nmode: primary\ndescription: Safe label\n---\nPRIVATE_COACH_BODY\n",
    );
    write_custom_agent(
        &fixture,
        "planner",
        "---\nmode: primary\n---\n# PRIVATE_PLANNER_BODY\nOther instructions",
    );
    write_custom_agent(
        &fixture,
        "helper",
        "---\nmode: primary\ndescription: Type desktop-test-key here\n---\nPRIVATE_INSTRUCTIONS",
    );
    write_custom_agent(
        &fixture,
        "desk-desktop-test-key",
        "---\nmode: all\ndescription: PRIVATE_NAME_DETAIL\n---\nPRIVATE_NAME_BODY",
    );
    write_custom_agent(
        &fixture,
        "old",
        "---\nmode: primary\nmodel: missing-desktop-test-key\n---\nPRIVATE_MODEL_BODY",
    );
    let (app, _sink) = start_runtime(&fixture).await;
    let boot = app.bootstrap().await.unwrap();
    let overview = app.settings_overview().await.unwrap();
    for rows in [&boot.agents, &overview.custom_agents] {
        assert_eq!(
            rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            ["coach", "helper", "planner"]
        );
        assert_eq!(rows[0].description, "Safe label");
        assert_eq!(rows[1].description, "Custom agent");
        assert_eq!(rows[2].description, "Custom agent");
    }
    let summaries = serde_json::to_string(&(
        &boot.agents,
        &boot.warnings,
        &overview.custom_agents,
        &overview.custom_agent_notices,
    ))
    .unwrap();
    assert!(
        !summaries.contains("PRIVATE_") && !summaries.contains("desktop-test-key"),
        "{summaries}"
    );
    // The user-owned source editor is distinct from the two summaries.
    assert!(serde_json::to_string(&overview.custom_agent_rows)
        .unwrap()
        .contains("PRIVATE_PLANNER_BODY"));
    for id in ["desk-desktop-test-key", "missing-desktop-test-key", "old"] {
        let err = app.set_agent(id).await.unwrap_err();
        assert!(!err.contains("desktop-test-key") && !err.contains("PRIVATE_"));
        assert_eq!(app.bootstrap().await.unwrap().agent, "build");
    }
    let unknown = app.set_agent("ghost").await.unwrap_err();
    assert!(
        unknown.contains("build, coach, helper, planner") && !unknown.contains("desktop-test-key"),
        "{unknown}"
    );
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn agent_labels_recheck_live_secrets_after_the_picker_opened() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "team-lead",
        "---\nmode: primary\ndescription: Team lead\n---\nPrivate system text",
    );
    write_custom_agent(
        &fixture,
        "mentor",
        "---\nmode: primary\ndescription: Read the team-lead notes\n---\nPrivate system text",
    );
    let (app, _sink) = start_runtime(&fixture).await;
    let boot = app.bootstrap().await.unwrap();
    assert_eq!(boot.agents.len(), 2);
    let secrets = EnvSecretStore::from_paths(&fixture.paths);
    secrets
        .set(
            &fixture.workspace,
            "LABEL_TEST_VALUE",
            "team-lead",
            EnvSecretScope::Project,
        )
        .unwrap();
    assert!(app.set_agent("team-lead").await.is_err());
    let after = app.bootstrap().await.unwrap();
    assert_eq!(after.agent, "build");
    assert_eq!(after.agents.len(), 1);
    assert_eq!(after.agents[0].name, "mentor");
    assert_eq!(after.agents[0].description, "Custom agent");
    assert!(!app
        .set_agent("ghost")
        .await
        .unwrap_err()
        .contains("team-lead"));
    let settings = app.settings_overview().await.unwrap();
    assert_eq!(after.agents, settings.custom_agents);
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn agent_labels_recheck_inactive_keys_and_fail_closed_on_unreadable_auth() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Desk team noteletter\nmode: primary\n---\nSource instructions",
    );
    let (app, _sink) = start_runtime(&fixture).await;
    assert_eq!(
        app.bootstrap().await.unwrap().agents[0].description,
        "Desk team noteletter"
    );
    let store = fixture.paths.auth_store();
    store
        .save_profile("anthropic", "secondary", "noteletter")
        .unwrap();
    store
        .save_profile("anthropic", "main", "ordinary-current")
        .unwrap();
    assert_eq!(
        app.bootstrap().await.unwrap().agents[0].description,
        "Custom agent"
    );
    std::fs::write(&fixture.paths.auth_file, "private-broken [").unwrap();
    assert!(app.bootstrap().await.unwrap().agents.is_empty());
    let err = app.set_agent("coach").await.unwrap_err();
    assert!(!err.contains("private-broken") && !err.contains("noteletter"));
    assert_eq!(provider.request_count(), 0);
}
