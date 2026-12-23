use super::*;

const MANUAL: &str =
    "---\ndescription: Édition 東京\ndisable-model-invocation: true\n---\nPRIVATE_BODY";

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn unsubmitted(host: &Host) {
    assert!(host.state.composer.history().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn terminal_skill_menu_honors_first_live_manual_skill_and_requires_its_complete_id() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("compatible_skills = true\n[permissions]\nread = { \"*\" = \"allow\", \"skill:blocked\" = \"deny\", \"**/skills/restricted\" = \"deny\" }\n");
    let mut host = test_host(&fixture).await;
    assert!(!host
        .runner
        .config()
        .tools
        .iter()
        .any(|tool| tool.name() == "skill"));
    let id = format!("Deploy.{}", "a".repeat(57));
    fixture.write_workspace_file(&format!(".agents/skills/{id}.md"), MANUAL);
    fixture.write_workspace_file(
        ".opencode/skills/blocked/SKILL.md",
        "---\ndescription: DO_NOT_SHOW_THIS\n---\nPRIVATE_BLOCKED",
    );
    fixture.write_workspace_file(
        ".opencode/skills/restricted/SKILL.md",
        "---\ndescription: DO_NOT_SHOW_THIS\n---\nPRIVATE_RESTRICTED",
    );
    host.state.composer.set_text("Existing draft");
    press(&mut host, KeyCode::F(5)).await;
    let screen = fork_picker::draw(&mut host, 112, 18);
    assert!(
        screen.contains(&format!("@{id}"))
            && screen.contains("Manual")
            && screen.contains("Édition"),
        "{screen}"
    );
    assert!(screen.contains("Skills · 1 result"), "{screen}");
    for text in [
        "DO_NOT_SHOW_THIS",
        "PRIVATE_BODY",
        "PRIVATE_BLOCKED",
        "PRIVATE_RESTRICTED",
        "@blocked",
        "@restricted",
    ] {
        assert!(!screen.contains(text), "{text}: {screen}");
    }
    host.handle_terminal_event(Event::Paste("@dEpLoY.".into()))
        .await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Existing draft");
    let screen = fork_picker::draw(&mut host, 42, 12);
    assert!(screen.contains("Widen to view ID"), "{screen}");
    assert!(!screen.contains("@Deploy."));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Existing draft");
    assert!(fork_picker::draw(&mut host, 110, 17).contains(&id));
    host.handle_terminal_event(Event::Resize(24, 9)).await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Existing draft");
    assert!(fork_picker::draw(&mut host, 110, 17).contains(&id));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    )))
    .await;
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    assert_eq!(host.state.composer.text(), "Existing draft");
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), format!("Existing draft @{id} "));
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_skill_menu_rechecks_selected_body_scope_consent_and_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for reason in [
        "body",
        "override",
        "global",
        "project",
        "permission",
        "delete",
        "draft",
        "owner",
        "epoch",
    ] {
        let manifest = ".claude/skills/Review.v2.md";
        let native = ".opencode/skills/Review.v2/SKILL.md";
        let path = fixture.workspace.join(native);
        if path.exists() {
            std::fs::remove_file(&path).unwrap();
        }
        fixture.write_global_config("compatible_skills = true\n");
        fixture.write_workspace_file("opencode.toml", "default_model='test-model'\n");
        fixture.write_workspace_file(manifest, MANUAL);
        host.state.composer.set_text("my draft");
        press(&mut host, KeyCode::F(5)).await;
        let screen = fork_picker::draw(&mut host, 95, 22);
        assert!(
            screen.contains("@Review.v2") && !screen.contains("PRIVATE_BODY"),
            "{reason}: {screen}"
        );
        let epoch = host.state.transcript_epoch;
        match reason {
            "body" => fixture
                .write_workspace_file(manifest, &MANUAL.replace("PRIVATE_BODY", "CHANGED_BODY")),
            "override" => fixture.write_workspace_file(native, MANUAL),
            "global" => fixture.write_global_config("compatible_skills = false\n"),
            "project" => {
                fixture.write_workspace_file("opencode.toml", "compatible_skills = false\n")
            }
            "permission" => {
                fixture.write_workspace_file("opencode.toml", "[permissions]\nread='deny'\n")
            }
            "delete" => std::fs::remove_file(fixture.workspace.join(manifest)).unwrap(),
            "draft" => host.state.composer.set_text("new draft"),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            _ => unreachable!(),
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            if reason == "draft" {
                "new draft"
            } else {
                "my draft"
            },
            "{reason}"
        );
        assert!(host.state.overlay.is_none(), "{reason}");
        host.state.session_id = Some(host.session_id);
        host.state.transcript_epoch = epoch;
        unsubmitted(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_skill_menu_never_reuses_startup_entries_after_a_failed_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        ".opencode/skills/gone/SKILL.md",
        "---\ndescription: OLD_DESCRIPTION\n---\nOLD_PRIVATE_BODY",
    );
    let mut host = test_host(&fixture).await;
    std::fs::remove_file(fixture.paths.project_skills_dir.join("gone/SKILL.md")).unwrap();
    fixture.write_workspace_file(
        ".opencode/skills/broken/SKILL.md",
        "---\ndescription: BROKEN_PRIVATE\n",
    );
    host.runner.cancel();
    host.state.composer.set_text("keep");
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let screen = rendered_screen(&host.state);
    assert!(
        host.state.overlay.is_none() && screen.contains("Could not load skills"),
        "{screen}"
    );
    assert!(!host.runner.is_cancelled());
    assert!(!screen.contains("OLD_") && !screen.contains("BROKEN_PRIVATE"));
    fixture.write_workspace_file(".opencode/skills/broken/SKILL.md", MANUAL);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("@broken") && !screen.contains("@gone"),
        "{screen}"
    );
    fixture.write_workspace_file(
        ".opencode/skills/other/SKILL.md",
        "---\ndescription: BROKEN_PRIVATE\n",
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep");
    assert!(host.state.overlay.is_none());
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_skill_menu_enforces_custom_primary_tool_and_read_rules() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nread='allow'\n");
    fixture.write_workspace_file(".opencode/skills/Release.v3/SKILL.md", MANUAL);
    for (profile, flags) in [
        ("read-only", "tools: read"),
        ("coordinator", "tools: read, subagent"),
        ("noread", "tools: skill\npermission:\n  read: deny"),
        ("allowed", "tools: skill"),
    ] {
        fixture.write_project_agent(
            profile,
            &format!("---\nmode: primary\ndescription: Profile\n{flags}\n---\nPrimary agent"),
        );
    }
    let mut host = test_host(&fixture).await;
    for agent in ["read-only", "coordinator", "noread", "allowed"] {
        submit_draft(&mut host, &format!("/agent {agent}")).await;
        assert_eq!(host.active_agent.as_deref(), Some(agent));
        host_key_plain(&mut host, KeyCode::F(5)).await;
        let screen = rendered_screen(&host.state);
        if agent == "allowed" {
            assert!(screen.contains("@Release.v3"), "{screen}");
            let pending = host.state.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                Instant::now(),
            );
            assert_eq!(pending.len(), 1);
            host.state.close_overlay();
            host_key_plain(&mut host, KeyCode::F(5)).await;
            for effect in pending {
                host.execute_effect(effect).await;
            }
            assert!(matches!(host.state.overlay, Overlay::Skills { .. }));
            assert!(host.state.composer.text().is_empty());
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), "@Release.v3 ");
        } else {
            assert!(
                host.state.overlay.is_none() && screen.contains("No skills available"),
                "{agent} {screen}"
            );
            assert!(!screen.contains("@Release.v3"));
        }
        assert!(!screen.contains("PRIVATE_BODY"));
        unsubmitted(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_skill_menu_rejects_invisible_filters_and_pending_permission_keys() {
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(".opencode/skills/visible/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("my draft");
    for invalid in [
        "visible\n".to_owned(),
        "vis\u{202e}ible".into(),
        " ".repeat(257),
    ] {
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host.state.handle_paste(&invalid);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(rendered_screen(&host.state).contains("No matching skills"));
        assert_eq!(host.state.composer.text(), "my draft");
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let screen = fork_picker::draw(&mut host, 94, 16);
    assert!(screen.contains("@visible"), "{screen}");
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "request.txt".into(),
        description: None,
    });
    assert!(host.state.skill_menu.is_none());
    assert!(host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            Instant::now()
        )
        .is_empty());
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    let screen = fork_picker::draw(&mut host, 94, 16);
    assert!(screen.contains("request.txt") && !screen.contains("@visible"));
    assert_eq!(host.state.composer.text(), "my draft");
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_skill_menu_is_unavailable_when_the_current_model_cannot_use_tools() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let catalog = fixture._root.path().join("models.toml");
    let base = std::fs::read_to_string(&catalog).unwrap();
    std::fs::write(
        catalog,
        base.replace(
            "context_window = 200000",
            "context_window = 200000\nsupports_tools = false",
        ),
    )
    .unwrap();
    fixture.write_workspace_file(".opencode/skills/visible/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    assert_eq!(host.runner.config().model.supports_tools, Some(false));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    let screen = rendered_screen(&host.state);
    assert!(
        host.state.overlay.is_none()
            && screen.contains("No skills available")
            && !screen.contains("@visible"),
        "{screen}"
    );
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
