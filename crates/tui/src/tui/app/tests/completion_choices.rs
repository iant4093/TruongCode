use super::slash_pointer::{key, paint};
use super::*;
use crossterm::event::KeyEventKind;

fn fixture(provider: &MockAnthropic) -> TuiFixture {
    let f = TuiFixture::new(&provider.base_url);
    f.write_project_agent("coach","---\ndescription: Release guide\nmode: primary\ntools: read, glob\n---\nPRIVATE_COACH_BODY");
    f.write_command("review", "---\ndescription: Inspect\nagent: coach\nmodel: test-cheap\n---\nProject review for $ARGUMENTS");
    f
}

async fn typed(host: &mut Host, text: &str) {
    for ch in text.chars() {
        key(host, KeyCode::Char(ch)).await;
    }
}

fn hint(host: &mut Host, width: u16) -> bool {
    paint(host, width, 30)
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
        .contains("→ args")
}

#[test]
fn builtin_help_shortcut_keeps_complete_chords_and_never_rewrites_source_text() {
    use crate::tui::completions::{BuiltinCommand as B, SlashCommand, SlashCommandKind};
    let mut state = AppState::new(".");
    for builtin in B::ALL.iter().copied().filter(|b| *b != B::Agent) {
        let command = SlashCommand::builtin(builtin);
        assert_eq!(
            state.command_description(&command, None),
            command.description
        );
    }
    state.keymap =
        serde_json::from_str(r#"{"leader":"f11","prompt.skills":"<leader>z","session.list":"f3"}"#)
            .unwrap();
    let command = SlashCommand::builtin(B::Skills);
    let current = "Insert a skill mention · F11 Z";
    for width in 0..=current.chars().count() + 3 {
        let shown = state.command_description(&command, Some(width));
        assert_eq!(
            shown,
            if width >= current.chars().count() {
                "Insert a skill mention · F11 Z or /skills filter"
            } else {
                "Insert a skill mention · /skills filter"
            }
        );
    }
    assert_eq!(
        state.command_description(&SlashCommand::builtin(B::View), None),
        "Display and input · /settings [filter]"
    );
    let mut edited = command.clone();
    edited.description.push_str(" (local override)");
    let custom = SlashCommand::custom(command.name.clone(), command.description.clone(), "unused");
    let mut external = command.clone();
    external.kind = SlashCommandKind::McpPrompt(crate::tui::mcp_prompt::Binding {
        connection: Uuid::new_v4(),
        info: std::sync::Arc::new(opencode_integrations::mcp::McpPromptInfo {
            server: "local".into(),
            name: "skills".into(),
            title: None,
            description: Some(command.description.clone()),
            arguments: Vec::new(),
            command: "local:skills".into(),
        }),
    });
    let mut renamed = command;
    renamed.name = "local:skills".into();
    for literal in [custom, external, edited, renamed] {
        for width in [None, Some(6)] {
            assert_eq!(
                state.command_description(&literal, width),
                literal.description
            );
        }
    }
}

#[test]
fn builtin_help_shortcut_slash_query_keeps_exact_custom_names_ahead_of_live_hints() {
    use crate::tui::completions::{filter_slash_commands, BuiltinCommand, SlashCommand};
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.keymap = serde_json::from_str(
        r#"{"prompt.skills":"f4","settings.open":"none","session.find":"none","leader":"none"}"#,
    )
    .unwrap();
    let mut custom = SlashCommand::custom("f4", "Literal F5 (T98)", "DO_NOT_INSERT");
    custom.agent = Some("coach".into());
    state.commands.push(custom);
    let registry = state.commands.clone();
    let rows = |state: &mut AppState, query: &str| {
        state.composer.clear();
        type_into(state, query);
        let Overlay::Slash { matches, .. } = &state.overlay else {
            panic!("{query}")
        };
        matches
            .iter()
            .map(|index| state.commands[*index].name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&mut state, "/f4"), ["f4", "skills"]);
    let shown = rendered_screen(&state);
    assert!(shown.contains("Literal F5 (T98)") && shown.contains("agent: coach"));
    assert!(
        shown.contains("Insert a skill mention · F4 or /skills filter"),
        "{shown}"
    );
    assert!(!shown.contains("DO_NOT_INSERT"));
    assert_eq!(rows(&mut state, "/f5"), ["f4"]);
    assert!(rows(&mut state, "/f3").is_empty());
    assert!(rows(&mut state, "/ctrl+x").is_empty());
    assert!(!rows(&mut state, "/t98").contains(&"agent".to_owned()));
    assert_eq!(rows(&mut state, "/agent")[0], "agent");
    let shown = rendered_screen(&state);
    assert!(shown.contains("Switch the active primary agent") && !shown.contains("(T98)"));
    assert_eq!(state.commands, registry);
    assert!(filter_slash_commands(&registry, "f5")
        .iter()
        .any(|i| registry[*i].name == BuiltinCommand::Skills.name()));
}

#[tokio::test]
async fn argument_choice_requires_a_fresh_visible_row_same_draft_and_owner() {
    let provider = MockAnthropic::start().await;
    for change in [
        "unpainted",
        "resize",
        "clipped",
        "epoch",
        "job",
        "workspace",
        "replacement",
        "cursor",
        "definition",
        "duplicate",
        "repeat",
        "worker",
        "busy",
        "files",
        "protected",
        "focus",
        "binding",
        "selection",
    ] {
        let f = fixture(&provider);
        let mut host = test_host(&f).await;
        typed(&mut host, "/rev").await;
        if change != "unpainted" {
            assert!(hint(&mut host, 120), "{change}");
        }
        let mut right = KeyEvent::new(KeyCode::Right, KeyModifiers::NONE);
        match change {
            "unpainted" => {}
            "clipped" => assert!(!hint(&mut host, 28)),
            "resize" => host
                .state
                .command_input
                .as_mut()
                .unwrap()
                .check_size(ratatui::layout::Size::new(118, 30)),
            "epoch" => host.state.transcript_epoch += 1,
            "job" => host.job_seq += 1,
            "workspace" => host.checkout_owner = std::sync::Arc::new(()),
            "replacement" => host.state.composer.set_text("/rev"),
            "cursor" => host.state.composer.move_left(),
            "definition" => {
                host.state
                    .commands
                    .iter_mut()
                    .find(|cmd| cmd.name == "review")
                    .unwrap()
                    .template = Some("Different request".into())
            }
            "duplicate" => {
                let row = host
                    .state
                    .commands
                    .iter()
                    .find(|cmd| cmd.name == "review")
                    .unwrap()
                    .clone();
                host.state.commands.push(row);
            }
            "repeat" => right.kind = KeyEventKind::Repeat,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "busy" => host.state.busy = true,
            "files" => {
                f.write_workspace_file("input.pdf", "%PDF-1.7\nlocal\n%%EOF");
                host.state
                    .pending_files
                    .append(&f.workspace.join("input.pdf"))
                    .unwrap();
            }
            "protected" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "ROTATED_KEY",
                        "Project review for",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "binding" => {
                host.state.keymap = serde_json::from_str(r#"{"input.move.right":"f10"}"#).unwrap()
            }
            "selection" => {
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Left,
                    KeyModifiers::SHIFT,
                )))
                .await;
            }
            _ => unreachable!(),
        }
        host.handle_terminal_event(Event::Key(right)).await;
        assert_eq!(host.state.composer.text(), "/rev", "{change}");
        assert!(host.active_job.is_none(), "{change}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pasted_recalled_and_synthetic_prefixes_do_not_offer_arguments() {
    let provider = MockAnthropic::start().await;
    let f = fixture(&provider);
    for origin in [
        "paste",
        "partial",
        "recall",
        "synthetic",
        "ime",
        "modified",
        "undo",
    ] {
        let mut host = test_host(&f).await;
        match origin {
            "paste" => {
                host.handle_terminal_event(Event::Paste("/rev".into()))
                    .await;
            }
            "partial" => {
                host.handle_terminal_event(Event::Paste("/re".into())).await;
                typed(&mut host, "v").await;
            }
            "recall" => {
                host.state.composer.record_prompt("/rev");
                host.state.composer.set_text("saved");
                assert!(host.state.composer.history_prev());
            }
            "synthetic" => host_type(&mut host, "/rev").await,
            "ime" => {
                host.state.composer.set_text("/re");
                typed(&mut host, "v").await;
            }
            "modified" => {
                typed(&mut host, "/rev").await;
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Right,
                    KeyModifiers::SHIFT,
                )))
                .await;
            }
            "undo" => {
                typed(&mut host, "/rev").await;
                assert!(hint(&mut host, 120));
                host.state.composer.replace_token(0, 4, "other");
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Char('-'),
                    KeyModifiers::CONTROL,
                )))
                .await;
            }
            _ => unreachable!(),
        }
        assert_eq!(host.state.composer.text(), "/rev", "{origin}");
        assert!(!hint(&mut host, 120), "{origin}");
        key(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.composer.text(), "/rev", "{origin}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn typed_short_alias_wins_and_only_right_chooses_arguments_after_resize_or_navigation() {
    let provider = MockAnthropic::start().await;
    let f = fixture(&provider);
    f.write_command("q", "Short question $ARGUMENTS");
    f.write_command("zzalpha", "First $ARGUMENTS");
    f.write_command("zzbravo", "Second $ARGUMENTS");
    for action in [KeyCode::Enter, KeyCode::Tab, KeyCode::Right] {
        let mut host = test_host(&f).await;
        host.state.view.mouse_capture = false;
        typed(&mut host, "/q").await;
        assert!(hint(&mut host, 120));
        host.handle_terminal_event(Event::Resize(28, 30)).await;
        assert!(!hint(&mut host, 28));
        host.handle_terminal_event(Event::Resize(130, 30)).await;
        assert!(hint(&mut host, 130));
        key(&mut host, action).await;
        assert_eq!(
            host.state.composer.text(),
            if action == KeyCode::Right {
                "/q "
            } else {
                "Short question $ARGUMENTS"
            }
        );
        assert!(!host.quitting);
        assert!(host.active_job.is_none());
    }
    let mut host = test_host(&f).await;
    typed(&mut host, "/zz").await;
    assert!(hint(&mut host, 120));
    key(&mut host, KeyCode::Down).await;
    assert!(hint(&mut host, 120));
    let Overlay::Slash {
        matches, selected, ..
    } = &host.state.overlay
    else {
        panic!("expected slash choices")
    };
    let expected = host.state.commands[matches[*selected]].name.clone();
    assert_eq!(*selected, 1);
    key(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.composer.text(), format!("/{expected} "));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn fuzzy_built_in_subtask_and_unsafe_candidates_do_not_offer_invocation() {
    let provider = MockAnthropic::start().await;
    let f = fixture(&provider);
    f.write_command("customjob", "---\nsubtask: true\n---\nDelegated $ARGUMENTS");
    f.write_command(
        "brokencmd",
        "---\nmodel: unknown-id\n---\nInspect $ARGUMENTS",
    );
    f.write_command("protectedcmd", "api_key=$ARGUMENTS");
    f.write_command("shellcmd", "! echo $ARGUMENTS");
    for value in [
        "/rvw",
        "/plan",
        "/customjob",
        "/brokencmd",
        "/protectedcmd",
        "/shellcmd",
    ] {
        let mut host = test_host(&f).await;
        typed(&mut host, value).await;
        assert!(!hint(&mut host, 120), "{value}");
        key(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.composer.text(), value);
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn right_prepares_a_painted_invocation_but_only_the_next_intentional_enter_runs_it() {
    for mini in [false, true] {
        let provider = MockAnthropic::start().await;
        let f = fixture(&provider);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(8);
        typed(&mut host, "/rev").await;
        assert!(hint(&mut host, 120));
        key(&mut host, KeyCode::Right).await;
        assert_eq!(host.state.composer.text(), "/review ");
        assert_eq!(host.state.composer.cursor(), 8);
        assert!(host.state.overlay.is_none());
        key(&mut host, KeyCode::Enter).await;
        paint(&mut host, 120, 30);
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert_eq!(host.state.composer.text(), "/review ");
        assert!(host.active_job.is_none());
        assert!(provider.turn_requests().is_empty());
        typed(&mut host, "parser").await;
        paint(&mut host, 120, 30);
        provider.queue(text_sse("OK"));
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let wire = provider.turn_requests();
        assert_eq!(wire.len(), 1);
        let request = request_json(&wire[0]);
        assert_eq!(request_model(&request), "test-cheap");
        assert!(system_text(&request).contains("PRIVATE_COACH_BODY"));
        assert_eq!(last_user_text(&request), "Project review for parser");
        assert!(host.active_agent.is_none());
        provider.shutdown();
    }
}
