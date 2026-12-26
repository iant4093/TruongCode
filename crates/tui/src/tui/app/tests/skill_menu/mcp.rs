use super::*;

#[path = "../../../../../tests/support/mention_skills.rs"]
mod mention_skills;

async fn listed(fixture: &TuiFixture, name: &str) -> (Host, std::path::PathBuf) {
    let trace = fixture._root.path().join("methods");
    fixture.write_global_config(&mention_skills::config(&trace, name));
    let host = test_host(fixture).await;
    assert_eq!(
        host.runtime.mcp.skill_sources().len(),
        1,
        "{:?}",
        host.runtime.mcp_outcomes
    );
    (host, trace)
}

#[tokio::test]
async fn mcp_mention_completes_the_exact_qualified_token_with_no_fetch_or_submission() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, trace) = listed(&f, "docs").await;
    assert_eq!(
        host.runtime.mcp_skill_mentions(None),
        [
            ("docs:guide".into(), "docs".into()),
            ("docs:review".into(), "docs".into())
        ]
    );
    type_into(&mut host.state, "世界 @docs:re,");
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    press(&mut host, KeyCode::F(5)).await;
    let screen = fork_picker::draw(&mut host, 114, 24);
    assert!(
        screen.contains("@docs:review") && screen.contains("MCP docs"),
        "{screen}"
    );
    for hidden in [
        "@docs:guide",
        "HIDDEN_SERVER_INSTRUCTIONS",
        "hidden-parent",
        "skill://",
    ] {
        assert!(!screen.contains(hidden));
    }
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "世界 @docs:review, ");
    host.state.composer.undo_edit(false);
    assert_eq!(host.state.composer.text(), "世界 @docs:re,");
    host.state.composer.undo_edit(true);
    assert_eq!(host.state.composer.text(), "世界 @docs:review, ");
    unsubmitted(&host);
    host.runtime.mcp.shutdown().await;
    mention_skills::assert_list_only(&trace, 1);
}

#[tokio::test]
async fn mcp_mention_preserves_local_priority_and_the_legacy_skill_namespace() {
    for server in ["docs", "skill"] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        f.write_workspace_file(".opencode/skills/review/SKILL.md", MANUAL);
        let (mut host, trace) = listed(&f, server).await;
        type_into(&mut host.state, "Try @re");
        press(&mut host, KeyCode::F(5)).await;
        let screen = fork_picker::draw(&mut host, 114, 22);
        assert!(screen.contains("@review"), "{screen}");
        assert_eq!(
            screen.contains("@docs:review"),
            server == "docs",
            "{screen}"
        );
        assert!(!screen.contains("@skill:review"), "{screen}");
        assert_eq!(highlighted(&host), "review");
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Try @review ");
        host.state.composer.clear();
        type_into(&mut host.state, "Read @C:review");
        press(&mut host, KeyCode::F(5)).await;
        assert!(fork_picker::draw(&mut host, 114, 22).contains("@review"));
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Read @C:review @review ");
        unsubmitted(&host);
        host.runtime.mcp.shutdown().await;
        mention_skills::assert_list_only(&trace, 1);
    }
}

#[tokio::test]
async fn mcp_mention_requires_the_entire_server_badge_as_well_as_the_alias() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let server = "d".repeat(64);
    let (mut host, trace) = listed(&f, &server).await;
    let draft = format!("@{server}:");
    type_into(&mut host.state, &draft);
    press(&mut host, KeyCode::F(5)).await;
    let narrow = fork_picker::draw(&mut host, 94, 22);
    assert!(narrow.contains("Widen to view ID"), "{narrow}");
    assert!(!narrow.contains(&format!("{draft}guide")) && !narrow.contains("MCP "));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), draft);
    let wide = fork_picker::draw(&mut host, 170, 22);
    assert!(
        wide.contains(&format!("{draft}guide")) && wide.contains(&format!("MCP {server}")),
        "{wide}"
    );
    assert_eq!(highlighted(&host), format!("{server}:guide"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), format!("{draft}guide "));
    unsubmitted(&host);
    host.runtime.mcp.shutdown().await;
    mention_skills::assert_list_only(&trace, 1);
}

#[tokio::test]
async fn mcp_mention_slash_filter_and_exact_replacement_never_duplicate_or_send() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, trace) = listed(&f, "docs").await;
    submit_draft(&mut host, "/skills docs:guide").await;
    let screen = fork_picker::draw(&mut host, 100, 20);
    assert!(
        screen.contains("@docs:guide") && !screen.contains("@docs:review"),
        "{screen}"
    );
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@docs:guide ");
    for (draft, expected) in [
        ("@docs:guide", "@docs:guide "),
        ("@docs:guide; @docs:gu", "@docs:guide; @docs:gu"),
    ] {
        host.state.composer.clear();
        type_into(&mut host.state, draft);
        press(&mut host, KeyCode::F(5)).await;
        let screen = fork_picker::draw(&mut host, 100, 20);
        assert!(screen.contains("MCP docs"), "{screen}");
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), expected);
    }
    unsubmitted(&host);
    host.runtime.mcp.shutdown().await;
    mention_skills::assert_list_only(&trace, 1);
}

#[tokio::test]
async fn mcp_mention_rejects_identical_names_after_a_connection_replacement() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, trace) = listed(&f, "docs").await;
    let sources = host.runtime.mcp.skill_sources();
    let labels = host.runtime.mcp_skill_mentions(None);
    let cfg = host.runtime.loaded.config.mcp_servers["docs"].clone();
    type_into(&mut host.state, "Keep @docs:gu");
    press(&mut host, KeyCode::F(5)).await;
    let screen = fork_picker::draw(&mut host, 100, 20);
    assert!(screen.contains("@docs:guide"), "{screen}");
    assert!(host.runtime.mcp.disconnect("docs").await);
    host.runtime.mcp.connect(&cfg).await.unwrap();
    host.rebuild_runner();
    assert!(host.runtime.mcp.skill_sources() != sources);
    assert_eq!(host.runtime.mcp_skill_mentions(None), labels);
    press(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "Keep @docs:gu");
    unsubmitted(&host);
    host.runtime.mcp.shutdown().await;
    mention_skills::assert_list_only(&trace, 2);
}

#[tokio::test]
async fn mcp_mention_rechecks_the_live_chat_draft_and_every_listed_alias() {
    for change in [
        "policy",
        "registration",
        "archive",
        "model",
        "owner",
        "caret",
        "draft",
        "shadow",
        "other-alias",
        "workspace",
        "badge",
    ] {
        let f = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, trace) = listed(&f, "skill").await;
        type_into(&mut host.state, "Keep @skill:gu");
        press(&mut host, KeyCode::F(5)).await;
        let screen = fork_picker::draw(&mut host, 104, 22);
        assert!(screen.contains("@skill:guide"), "{change}: {screen}");
        match change {
            "policy" => f.write_workspace_file("opencode.toml", "[permissions]\nread='deny'\n"),
            "registration" => f.write_global_config(""),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "model" => host.state.model_id = "other-model".into(),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "caret" => host.state.composer.move_left(),
            "draft" => host.state.composer.set_text("replacement"),
            "shadow" => f.write_workspace_file(".opencode/skills/guide/SKILL.md", MANUAL),
            "other-alias" => f.write_workspace_file(".opencode/skills/review/SKILL.md", MANUAL),
            "workspace" => host.state.workspace_root = f._root.path().join("other"),
            "badge" => {
                let Overlay::Skills {
                    rows,
                    matches,
                    selected,
                    ..
                } = &mut host.state.overlay
                else {
                    panic!()
                };
                rows[matches[*selected]].1 = "MCP changed".into();
            }
            _ => unreachable!(),
        }
        let previous = host.state.composer.text();
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), previous, "{change}");
        unsubmitted(&host);
        host.runtime.mcp.shutdown().await;
        mention_skills::assert_list_only(&trace, 1);
    }
}

#[tokio::test]
async fn mcp_mention_filters_the_active_profile_tool_and_per_alias_read_policy() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let original = f.read_workspace_file("opencode.toml");
    f.write_workspace_file(
        "opencode.toml",
        &format!("{original}\n[permissions]\nread={{ 'skill:docs:review'='deny' }}\n"),
    );
    for (profile, flags) in [
        ("reader", "tools: read"),
        ("blocked", "tools: skill\npermission:\n  read: deny"),
        ("allowed", "tools: skill"),
    ] {
        f.write_project_agent(
            profile,
            &format!("---\nmode: primary\ndescription: Profile\n{flags}\n---\nPrimary"),
        );
    }
    let (mut host, trace) = listed(&f, "docs").await;
    for profile in ["reader", "blocked", "allowed"] {
        submit_draft(&mut host, &format!("/agent {profile}")).await;
        assert_eq!(host.active_agent.as_deref(), Some(profile));
        press(&mut host, KeyCode::F(5)).await;
        let screen = fork_picker::draw(&mut host, 110, 20);
        assert!(!screen.contains("@docs:review"), "{profile}: {screen}");
        assert_eq!(
            screen.contains("@docs:guide"),
            profile == "allowed",
            "{profile}: {screen}"
        );
        if profile != "allowed" {
            assert!(host.state.overlay.is_none());
        }
    }
    f.write_project_agent(
        "allowed",
        "---\nmode: primary\ndescription: Profile\ntools: read\n---\nPrimary",
    );
    press(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.composer.text().is_empty());
    unsubmitted(&host);
    host.runtime.mcp.shutdown().await;
    mention_skills::assert_list_only(&trace, 1);
}
