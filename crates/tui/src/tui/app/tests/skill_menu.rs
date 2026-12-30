use super::*;

mod mcp;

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
async fn picker_barrier_preserves_escape_typing_and_multiline_while_unpainted() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(".opencode/skills/demo/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("inspect");
    let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let escape = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!host.choosing_from_picker(&enter));
    press(&mut host, KeyCode::F(5)).await;
    let screen = fork_picker::draw(&mut host, 100, 26);
    assert!(screen.contains("@demo"));
    assert!(host.choosing_from_picker(&enter));
    assert!(!host.choosing_from_picker(&escape));
    host.handle_terminal_event(enter).await;
    assert_eq!(host.state.composer.text(), "inspect @demo ");
    host.state.picker_barrier = true;
    assert!(host.awaiting_confirmation_frame());
    let mode = host.state.mode;
    for (code, mods) in [
        (KeyCode::Enter, KeyModifiers::NONE),
        (KeyCode::F(8), KeyModifiers::NONE),
        (KeyCode::Char('q'), KeyModifiers::CONTROL),
        (KeyCode::Char('s'), KeyModifiers::CONTROL),
        (KeyCode::Tab, KeyModifiers::NONE),
    ] {
        host_key(&mut host, code, mods).await;
        assert_eq!(host.state.composer.text(), "inspect @demo ");
        assert_eq!(host.state.mode, mode);
        assert!(host.state.overlay.is_none() && host.active_job.is_none());
    }
    host_key(&mut host, KeyCode::Enter, KeyModifiers::CONTROL).await;
    press(&mut host, KeyCode::Char('α')).await;
    assert_eq!(host.state.composer.text(), "inspect @demo \nα");
    press(&mut host, KeyCode::F(5)).await;
    assert!(matches!(host.state.overlay, Overlay::Skills { .. }));
    host.handle_terminal_event(escape).await;
    assert!(host.state.overlay.is_none() && host.state.picker_barrier);
    fork_picker::draw(&mut host, 18, 7);
    press(&mut host, KeyCode::Enter).await;
    assert!(host.state.picker_barrier && host.active_job.is_none());
    fork_picker::draw(&mut host, 99, 26);
    assert!(!host.state.picker_barrier);
    assert_eq!(host.state.composer.text(), "inspect @demo \nα");
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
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
async fn skill_filter_grapheme_edit_shows_only_the_allowed_result_after_backspace() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_workspace_file(".opencode/skills/visible/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("stay unsent");
    press(&mut host, KeyCode::F(5)).await;
    assert!(fork_picker::draw(&mut host, 92, 18).contains("@visible"));
    host.state.handle_paste("visible👩‍💻e\u{301}");
    for expected in ["visible👩‍💻", "visible"] {
        press(&mut host, KeyCode::Backspace).await;
        assert!(matches!(&host.state.overlay,Overlay::Skills{query,..} if query==expected));
    }
    press(&mut host, KeyCode::Enter).await;
    let view = fork_picker::draw(&mut host, 81, 15);
    assert!(
        view.contains("@visible") && !view.contains("PRIVATE_BODY"),
        "{view}"
    );
    assert_eq!(host.state.composer.text(), "stay unsent");
    unsubmitted(&host);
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
        "v".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
    ] {
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(fork_picker::draw(&mut host, 94, 16).contains("@visible"));
        host.state.handle_paste(&invalid);
        assert!(fork_picker::draw(&mut host, 94, 16).contains("No matching skills"));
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

#[tokio::test]
async fn typed_skill_is_bound_to_this_prompt_without_exposing_its_instructions() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("one"), text_sse("two")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        "[permissions]\nread = { \"*\"=\"allow\", \"skill:forbidden\"=\"deny\" }\n",
    );
    for id in ["Deploy.v3", "quiet", "forbidden", "other"] {
        fixture.write_workspace_file(&format!(".opencode/skills/{id}/SKILL.md"), MANUAL);
    }
    let mut host = test_host(&fixture).await;
    let first="Try @Deploy.v3, also\u{3000}@quiet.) and @Deploy.v3! Skip @forbidden @missing @other/sub a@other (@other) @OTHER today";
    for prompt in [first, "ordinary follow-up"] {
        submit_draft(&mut host, prompt).await;
        next_turn(&mut host).await;
    }
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 2);
    let descriptions = requests
        .iter()
        .map(|body| {
            let req = request_json(body);
            assert!(!body.contains("PRIVATE_BODY"));
            let system = system_text(&req);
            assert!(
                !system.contains("Deploy.v3")
                    && !system.contains("quiet")
                    && !system.contains("Édition")
            );
            req["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == "skill")
                .unwrap()["description"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        descriptions[0],
        format!(
            "{}\nThe current user message mentions Deploy.v3, quiet.",
            descriptions[1]
        )
    );
    assert!(!descriptions[1].contains("Deploy.v3"));
    let saved = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    assert!(matches!(&saved[0].parts[..],[opencode_core::MessagePart::Text{text}] if text==first));
    assert!(!serde_json::to_string(&saved)
        .unwrap()
        .contains("current user message mentions"));
    provider.shutdown();
}

#[tokio::test]
async fn file_skill_collisions_preserve_the_exact_prompt_and_typed_mentions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for id in ["pair-alpha", "pair-beta", "pair-manual"] {
        fixture.write_workspace_file(&format!(".opencode/skills/{id}/SKILL.md"), MANUAL);
    }
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "collision fixture".into());
    host.state.composer.set_text("  \u{3000}東京 👋 ");
    for path in ["@pair-alpha", "docs/文 @pair-beta suffix", "@pair-alpha"] {
        let start = host.state.composer.cursor();
        host.state.composer.insert_str("@pair");
        host.state.insert_workspace_file("pair", 0, start, path);
    }
    host.state.composer.insert_str("@pair-manual, please.  ");
    let first = "東京 👋 @pair-alpha docs/文 @pair-beta suffix @pair-alpha @pair-manual, please.";
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;

    // An unmarked mention still counts even when an earlier file selection
    // uses the exact same spelling. History keeps its original selections.
    assert!(host.state.composer.history_prev());
    assert_eq!(host.state.composer.text(), first);
    host.state.composer.insert_str(" @pair-beta! again");
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;

    // Rebuilding the exact same prompt by hand must not inherit any ranges.
    host.state.composer.set_text(first);
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 3);
    for (body, ids) in requests.iter().zip([
        "pair-manual",
        "pair-manual, pair-beta",
        "pair-alpha, pair-beta, pair-manual",
    ]) {
        assert!(!body.contains("PRIVATE_BODY"));
        let request = request_json(body);
        let description = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "skill")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(
            description.ends_with(&format!("\nThe current user message mentions {ids}.")),
            "{description}"
        );
    }
    let messages = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    let users = messages
        .iter()
        .filter(|m| m.role == Role::User)
        .collect::<Vec<_>>();
    let second = format!("{first} @pair-beta! again");
    assert_eq!(users.len(), 3);
    for (user, expected) in users.iter().zip([first, &second, first]) {
        assert_eq!(user.parts, [MessagePart::text(expected)]);
    }
    provider.shutdown();
}

#[tokio::test]
async fn remapped_mention_skills_replaces_only_the_live_typed_word() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(".opencode/skills/Review.v2/SKILL.md", MANUAL);
    fixture.write_workspace_file(".opencode/skills/other/SKILL.md", MANUAL);
    fixture.write_workspace_file("Review.md", "PRIVATE_FILE");
    for (profile, hint, leader, key) in [
        (
            r#"{"prompt.skills":"f7"}"#,
            "F7 skills",
            false,
            KeyCode::F(7),
        ),
        (
            r#"{"prompt.skills":"pageup,<leader>h"}"#,
            "Ctrl+X H skills",
            true,
            KeyCode::Char('h'),
        ),
    ] {
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        file_search::type_query(&mut host, "世界 @Rev,").await;
        file_search::finish(&mut host).await;
        let screen = fork_picker::draw(&mut host, 115, 24);
        assert!(
            screen.contains(hint) && !screen.contains("F5 skills"),
            "{screen}"
        );
        assert!(!screen.contains("PRIVATE_FILE") && !screen.contains("PRIVATE_BODY"));
        let small = fork_picker::draw(&mut host, 31, 20);
        assert!(!small.contains("skills") && !small.contains("Ctrl+X H"));
        fork_picker::draw(&mut host, 115, 24);
        press(&mut host, KeyCode::F(5)).await;
        assert!(matches!(&host.state.overlay, Overlay::Files { query, .. } if query == "Rev,"));
        if leader {
            press(&mut host, KeyCode::PageUp).await;
            assert!(matches!(host.state.overlay, Overlay::Files { .. }));
            host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        }
        press(&mut host, key).await;
        let view = fork_picker::draw(&mut host, 115, 24);
        assert!(
            matches!(&host.state.overlay, Overlay::Skills { query, matches, .. } if query == "Rev" && matches.len() == 1),
            "{view}"
        );
        assert!(view.contains("@Review.v2") && !view.contains("PRIVATE_BODY"));
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "世界 @Review.v2, ");
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), "世界 @Rev,");
        unsubmitted(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn remapped_mention_skills_omits_unusable_bindings_and_rejects_a_stale_row_owner() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_workspace_file(".opencode/skills/demo/SKILL.md", MANUAL);
    fixture.write_workspace_file("demo.rs", "PRIVATE_FILE");
    for profile in [
        r#"{"keybinds":{"prompt.skills":false}}"#,
        r#"{"session.list":"f5"}"#,
        r#"{"prompt.skills":"pageup,ctrl+tab"}"#,
        r#"{"leader":"none","prompt.skills":"<leader>h"}"#,
    ] {
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        file_search::type_query(&mut host, "Read @de").await;
        file_search::finish(&mut host).await;
        let screen = fork_picker::draw(&mut host, 115, 24);
        assert!(
            screen.contains("demo.rs") && !screen.contains(" skills"),
            "{profile} {screen}"
        );
        press(&mut host, KeyCode::F(5)).await;
        assert!(matches!(host.state.overlay, Overlay::Files { .. }));
        assert_eq!(host.state.composer.text(), "Read @de");
        unsubmitted(&host);
    }

    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"prompt.skills":"f7"}"#).unwrap();
    file_search::type_query(&mut host, "Read @de").await;
    file_search::finish(&mut host).await;
    assert!(fork_picker::draw(&mut host, 115, 24).contains("F7 skills"));
    assert!(host.state.file_menu.row_owner.is_some());
    host.state.session_id = Some(Uuid::new_v4());
    assert!(!fork_picker::draw(&mut host, 115, 24).contains("F7 skills"));
    assert!(press_key(&mut host.state, KeyCode::F(7)).is_empty());
    assert_eq!(host.state.composer.text(), "Read @de");
    unsubmitted(&host);
}

#[tokio::test]
async fn file_completion_switches_to_a_live_skill_filter_and_fills_only_the_at_token() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(".opencode/skills/Review.v2/SKILL.md", MANUAL);
    fixture.write_workspace_file(".opencode/skills/other/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "世界 👋 @Rev,");
    assert!(matches!(host.state.overlay, Overlay::Files { .. }));
    assert!(fork_picker::draw(&mut host, 115, 24).contains("F5 skills"));
    press(&mut host, KeyCode::F(5)).await;
    let view = fork_picker::draw(&mut host, 115, 24);
    assert!(
        matches!(&host.state.overlay,Overlay::Skills{query,matches,..} if query=="Rev" && matches.len()==1),
        "{view}"
    );
    assert!(view.contains("@Review.v2") && !view.contains("PRIVATE_BODY"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "世界 👋 @Review.v2, ");
    host.state.composer.undo_edit(false);
    assert_eq!(host.state.composer.text(), "世界 👋 @Rev,");
    host.state.composer.undo_edit(true);
    press(&mut host, KeyCode::F(5)).await;
    host.handle_terminal_event(Event::Paste("Review".into()))
        .await;
    assert!(fork_picker::draw(&mut host, 115, 24).contains("@Review.v2"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.state.composer.text(),
        "世界 👋 @Review.v2, ",
        "punctuation is not a second skill"
    );
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_filter_does_not_replace_a_path_or_an_edited_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(".opencode/skills/review/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "Read @docs/page");
    press(&mut host, KeyCode::F(5)).await;
    assert!(fork_picker::draw(&mut host, 115, 24).contains("@review"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "Read @docs/page @review ");
    host.state.composer.clear();
    type_into(&mut host.state, "Read @rev");
    press(&mut host, KeyCode::F(5)).await;
    assert!(fork_picker::draw(&mut host, 115, 24).contains("@review"));
    host.state.composer.set_text("newer draft");
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "newer draft");
    unsubmitted(&host);
    provider.shutdown();
}

fn skill_row(frame: &ratatui::buffer::Buffer, id: &str) -> (u16, u16) {
    let token = format!("@{id}");
    for y in 0..frame.area.height {
        for x in 0..frame.area.width.saturating_sub(token.len() as u16) {
            if token
                .chars()
                .enumerate()
                .all(|(i, c)| frame[(x + i as u16, y)].symbol() == c.to_string())
            {
                return (x, y);
            }
        }
    }
    panic!("missing complete skill {id}");
}

fn highlighted(host: &Host) -> &str {
    let Overlay::Skills {
        rows,
        matches,
        selected,
        ..
    } = &host.state.overlay
    else {
        panic!("lost skill menu");
    };
    &rows[matches[*selected]].0
}

fn long_description(tail: &str) -> String {
    format!(
        "---\ndescription: Plan a release for 東京 and compare the candidate with the previous build before publishing {tail}\n---\nPRIVATE_BODY"
    )
}

#[tokio::test]
async fn skill_detail_pages_only_filtered_matches_and_never_acts_on_a_buffered_enter() {
    use super::slash_pointer::{event, paint};
    use crossterm::event::MouseEventKind::ScrollDown;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for index in 0..=12 {
        fixture.write_workspace_file(
            &format!(".opencode/skills/part-{index:02}/SKILL.md"),
            &long_description(&format!("TAIL_{index:02}")),
        );
        fixture.write_workspace_file(
            &format!(".opencode/skills/part-{index:02}-other/SKILL.md"),
            MANUAL,
        );
    }
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(5);
        host.state.composer.set_text("preserved");
        press(&mut host, KeyCode::F(5)).await;
        host.handle_terminal_event(Event::Paste("candidate".into()))
            .await;
        let screen = fork_picker::draw(&mut host, 54, 20);
        assert!(screen.contains("Skills · 13 results"), "{screen}");
        assert!(screen.contains("TAIL_00"), "{screen}");
        assert!(!screen.contains("TAIL_01") && !screen.contains("PRIVATE_BODY"));
        host_key(&mut host, KeyCode::End, KeyModifiers::SHIFT).await;
        host_key(&mut host, KeyCode::PageDown, KeyModifiers::ALT).await;
        assert_eq!(highlighted(&host), "part-00");
        for (code, target) in [
            (KeyCode::PageDown, 10),
            (KeyCode::PageDown, 0),
            (KeyCode::PageUp, 12),
            (KeyCode::PageUp, 2),
            (KeyCode::End, 12),
            (KeyCode::Home, 0),
        ] {
            press(&mut host, code).await;
            assert_eq!(highlighted(&host), format!("part-{target:02}"));
            assert!(host.awaiting_confirmation_frame());
            press(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), "preserved");
            let screen = fork_picker::draw(&mut host, 54, 20);
            assert!(screen.contains(&format!("TAIL_{target:02}")), "{screen}");
            assert!(!screen.contains("-other") && !screen.contains("PRIVATE_BODY"));
        }
        let point = skill_row(&paint(&mut host, 54, 20), "part-01");
        host.handle_terminal_event(event(ScrollDown, point)).await;
        assert_eq!(highlighted(&host), "part-01");
        let screen = fork_picker::draw(&mut host, 54, 20);
        assert!(
            screen.contains("TAIL_01") && !screen.contains("TAIL_00"),
            "{screen}"
        );
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "preserved @part-01 ");
        unsubmitted(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_detail_never_reveals_an_unreadable_id_or_a_filtered_field() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for (id, tail) in [
        ("clear", "api_key=WITHHOLD_CREDENTIAL"),
        ("hidden", "\u{202e}WITHHOLD_BIDI"),
        ("wide-identifier-for-clipped-description", "VISIBLE_DETAIL"),
    ] {
        fixture.write_workspace_file(
            &format!(".opencode/skills/{id}/SKILL.md"),
            &long_description(tail),
        );
    }
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unchanged");
    press(&mut host, KeyCode::F(5)).await;
    for id in ["clear", "hidden"] {
        let screen = fork_picker::draw(&mut host, 55, 20);
        assert_eq!(highlighted(&host), id);
        assert!(screen.contains(&format!("@{id}")), "{screen}");
        assert!(!screen.contains("WITHHOLD") && !screen.contains('\u{202e}'));
        assert!(!screen.contains("PRIVATE_BODY") && !screen.contains("VISIBLE_DETAIL"));
        press(&mut host, KeyCode::Down).await;
    }
    let wide = fork_picker::draw(&mut host, 92, 20);
    assert!(wide.contains("VISIBLE_DETAIL"), "{wide}");
    host.handle_terminal_event(Event::Resize(34, 20)).await;
    let narrow = fork_picker::draw(&mut host, 34, 20);
    assert!(narrow.contains("Widen to view ID"), "{narrow}");
    assert!(!narrow.contains("VISIBLE_DETAIL") && !narrow.contains("@wide-"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "unchanged");
    host.handle_terminal_event(Event::Paste("unmatched".to_owned()))
        .await;
    for key in [
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::End,
        KeyCode::Home,
    ] {
        press(&mut host, key).await;
        let empty = fork_picker::draw(&mut host, 92, 20);
        assert!(empty.contains("No matching skills") && !empty.contains("VISIBLE_DETAIL"));
    }
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "unchanged");
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_detail_cannot_rearm_after_focus_loss_or_become_a_pointer_target() {
    use super::slash_pointer::{click, event, paint, DOWN, UP};
    use crossterm::event::MouseEventKind::ScrollDown;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        ".opencode/skills/first/SKILL.md",
        &long_description("@DETAIL_ONLY"),
    );
    fixture.write_workspace_file(".opencode/skills/second/SKILL.md", MANUAL);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep");
    press(&mut host, KeyCode::F(5)).await;
    let second = skill_row(&paint(&mut host, 56, 20), "second");
    let pending = host.state.handle_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        Instant::now(),
    );
    assert_eq!(pending.len(), 1);
    host.handle_terminal_event(event(DOWN, second)).await;
    host.handle_terminal_event(Event::FocusLost).await;
    let hidden = fork_picker::draw(&mut host, 56, 20);
    assert!(!hidden.contains("DETAIL_ONLY") && !hidden.contains("@first"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep");
    press(&mut host, KeyCode::End).await;
    click(&mut host, second).await;
    assert_eq!(highlighted(&host), "first");
    host.handle_terminal_event(Event::FocusGained).await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep");
    let detail = skill_row(&paint(&mut host, 56, 20), "DETAIL_ONLY");
    for effect in pending {
        host.execute_effect(effect).await;
    }
    assert_eq!(host.state.composer.text(), "keep");
    host.handle_terminal_event(event(UP, second)).await;
    paint(&mut host, 56, 20);
    host.handle_terminal_event(event(ScrollDown, detail)).await;
    assert_eq!(highlighted(&host), "first");
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep");
    paint(&mut host, 56, 20);
    click(&mut host, second).await;
    assert_eq!(highlighted(&host), "second");
    let screen = fork_picker::draw(&mut host, 56, 20);
    assert!(!screen.contains("DETAIL_ONLY") && !screen.contains("PRIVATE_BODY"));
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "keep @second ");
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_pointer_highlights_before_an_explicit_press_in_either_layout() {
    use super::slash_pointer::{event, paint, DOWN, UP};
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for id in ["pair-alpha", "pair-beta", "pair-gamma"] {
        fixture.write_workspace_file(&format!(".opencode/skills/{id}/SKILL.md"), MANUAL);
    }
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(5);
        let draft = "日本語 👋 @pair,";
        host_type(&mut host, draft).await;
        press(&mut host, KeyCode::F(5)).await;
        let point = skill_row(&paint(&mut host, 116, 24), "pair-beta");
        host.handle_terminal_event(event(DOWN, point)).await;
        assert_eq!(highlighted(&host), "pair-alpha");
        paint(&mut host, 116, 24);
        host.handle_terminal_event(event(UP, point)).await;
        assert_eq!(highlighted(&host), "pair-beta");
        assert!(host.awaiting_confirmation_frame());
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), draft);
        let screen = paint(&mut host, 116, 24);
        assert_eq!(screen[(point.0 - 2, point.1)].symbol(), "›");
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            key.kind = kind;
            host.handle_terminal_event(Event::Key(key)).await;
            assert_eq!(highlighted(&host), "pair-beta");
        }
        press(&mut host, KeyCode::Enter).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "日本語 👋 @pair-beta, ");
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), draft);
        unsubmitted(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_pointer_scroll_owns_only_painted_rows_and_keeps_the_transcript_still() {
    use super::slash_pointer::{click, event, paint, DOWN, UP};
    use crossterm::event::{
        MouseButton,
        MouseEventKind::{Drag, ScrollDown, ScrollUp},
    };
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for id in ["a", "b", "c"] {
        fixture.write_workspace_file(&format!(".opencode/skills/{id}/SKILL.md"), MANUAL);
    }
    let mut host = test_host(&fixture).await;
    host.state.transcript = (0..65)
        .map(|i| TranscriptEntry::User {
            text: format!("notice {i}"),
        })
        .collect();
    host.state.scroll_up(11);
    host_type(&mut host, "/skills").await;
    press(&mut host, KeyCode::Enter).await;
    let frame = paint(&mut host, 120, 30);
    let row = skill_row(&frame, "b");
    let offset = host.state.scroll_back;
    assert!(offset > 0);
    for (kind, p, expected) in [
        (ScrollDown, (0, 0), "a"),
        (ScrollDown, (row.0, row.1 - 2), "a"),
        (ScrollDown, row, "b"),
        (ScrollDown, row, "c"),
        (ScrollUp, row, "b"),
    ] {
        host.handle_terminal_event(event(kind, p)).await;
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(highlighted(&host), expected);
        paint(&mut host, 120, 30);
        assert_eq!(host.state.scroll_back, offset);
    }
    let other = skill_row(&frame, "c");
    host.handle_terminal_event(event(DOWN, other)).await;
    host.handle_terminal_event(event(Drag(MouseButton::Left), row))
        .await;
    host.handle_terminal_event(event(UP, other)).await;
    assert_eq!(highlighted(&host), "b");
    paint(&mut host, 120, 30);
    click(&mut host, (other.0 + 65, other.1)).await;
    assert_eq!(highlighted(&host), "b");
    host.state.view.mouse_capture = false;
    paint(&mut host, 120, 30);
    click(&mut host, other).await;
    host.handle_terminal_event(event(ScrollUp, row)).await;
    assert_eq!(highlighted(&host), "b");
    assert_eq!(host.state.scroll_back, offset);
    host.state.view.mouse_capture = true;
    host.handle_terminal_event(Event::Paste("東京".to_owned()))
        .await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(highlighted(&host), "a");
    paint(&mut host, 120, 30);
    press(&mut host, KeyCode::Down).await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(highlighted(&host), "b");
    paint(&mut host, 120, 30);
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "@b ");
    assert_eq!(host.state.scroll_back, offset);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_pointer_rejects_incomplete_rows_and_stale_screen_route_and_manifest() {
    use super::slash_pointer::{click, event, paint, DOWN, UP};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let id = "tooling-previous-version";
    let path = format!(".opencode/skills/{id}/SKILL.md");
    fixture.write_workspace_file(".opencode/skills/current/SKILL.md", MANUAL);
    fixture.write_workspace_file(&path, MANUAL);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("draft");
    press(&mut host, KeyCode::F(5)).await;
    let width = (id.len() + 7) as u16;
    let p = skill_row(&paint(&mut host, width, 18), id);
    let cropped = paint(&mut host, width - 1, 18);
    assert!(cropped
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>()
        .contains("Widen to view ID"));
    click(&mut host, p).await;
    assert_eq!(highlighted(&host), "current");
    let p = skill_row(&paint(&mut host, 115, 22), id);
    host.handle_terminal_event(event(DOWN, p)).await;
    host.handle_terminal_event(Event::Resize(115, 23)).await;
    paint(&mut host, 115, 23);
    host.handle_terminal_event(event(UP, p)).await;
    assert_eq!(highlighted(&host), "current");
    paint(&mut host, 115, 22);
    host.state
        .skill_menu
        .as_mut()
        .unwrap()
        .pointer
        .check_screen(ratatui::layout::Size::new(116, 22));
    click(&mut host, p).await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(highlighted(&host), "current");
    paint(&mut host, 115, 22);
    host.state.transcript_epoch += 1;
    click(&mut host, p).await;
    host.state.transcript_epoch -= 1;
    assert_eq!(highlighted(&host), "current");
    paint(&mut host, 115, 22);
    if let Overlay::Skills { rows, .. } = &mut host.state.overlay {
        rows.swap(0, 1);
    }
    click(&mut host, p).await;
    if let Overlay::Skills { rows, .. } = &mut host.state.overlay {
        rows.swap(0, 1);
    }
    assert_eq!(highlighted(&host), "current");
    paint(&mut host, 115, 22);
    click(&mut host, p).await;
    assert_eq!(highlighted(&host), id);
    paint(&mut host, width - 1, 18);
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(highlighted(&host), id);
    skill_row(&paint(&mut host, width, 18), id);
    fixture.write_workspace_file(&path, &MANUAL.replace("PRIVATE_BODY", "REPLACED_BODY"));
    press(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert!(rendered_screen(&host.state).contains("Skill or access changed"));
    assert_eq!(host.state.composer.text(), "draft");
    unsubmitted(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
