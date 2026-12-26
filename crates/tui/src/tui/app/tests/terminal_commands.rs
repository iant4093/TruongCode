use super::*;
use crossterm::event::KeyEventKind;
use opencode_tools::terminal::ALLOWED_SHELL_IDS;

fn chat() -> AppState {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state
}

fn key(state: &mut AppState, code: KeyCode, mods: KeyModifiers) -> Vec<Effect> {
    state.handle_key(KeyEvent::new(code, mods), Instant::now())
}

fn plain(state: &mut AppState, code: KeyCode) -> Vec<Effect> {
    key(state, code, KeyModifiers::NONE)
}

fn type_text(state: &mut AppState, value: &str) {
    for c in value.chars() {
        assert!(plain(state, KeyCode::Char(c)).is_empty());
    }
}

fn expected(state: &AppState, action: Option<&str>) -> Vec<Effect> {
    vec![Effect::OpenTerminal {
        session: state.session_id.unwrap(),
        action: action.map(str::to_owned),
    }]
}

#[test]
fn typed_terminal_emits_only_session_controls_and_curated_shell_ids() {
    for arg in std::iter::once(None).chain(
        ["new", "list", "hide", "close", "1", "2", "3", "4"]
            .into_iter()
            .chain(ALLOWED_SHELL_IDS.iter().copied())
            .map(Some),
    ) {
        let mut state = chat();
        type_text(&mut state, "/terminal");
        if let Some(arg) = arg {
            type_text(&mut state, &format!(" {arg}"));
        }
        let effects = plain(&mut state, KeyCode::Enter);
        assert_eq!(effects, expected(&state, arg.or(Some("new"))), "{arg:?}");
        assert!(state.composer.is_empty() && state.overlay.is_none());
        assert!(!state.composer.history_prev());
        assert!(state.transcript.is_empty());
    }
}

#[test]
fn slash_completion_only_prepares_a_verb_and_rechecks_physical_origin() {
    let mut state = chat();
    type_text(&mut state, "/term");
    assert!(plain(&mut state, KeyCode::Tab).is_empty());
    assert_eq!(state.composer.text(), "/terminal");
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let event = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
        assert!(state.handle_key(event, Instant::now()).is_empty());
    }
    assert_eq!(
        plain(&mut state, KeyCode::Enter),
        expected(&state, Some("new"))
    );

    // Ctrl+Enter is a real editor newline, never a terminal shortcut.
    type_text(&mut state, "/terminal");
    assert!(key(&mut state, KeyCode::Enter, KeyModifiers::CONTROL).is_empty());
    assert_eq!(state.composer.text(), "/terminal\n");
    assert!(plain(&mut state, KeyCode::Enter).is_empty());
    assert_eq!(state.composer.text(), "/terminal\n");

    for origin in 0..6 {
        let mut state = chat();
        match origin {
            0 => state.handle_paste("/terminal new"),
            1 => state.composer.set_external_prompt("/terminal new"),
            2 => {
                state.composer.record_prompt("/terminal new");
                assert!(state.composer.history_prev());
            }
            3 => {
                type_text(&mut state, "/terminal ");
                state.handle_paste("new");
            }
            4 => {
                type_text(&mut state, "/terminal new");
                state.session_id = Some(Uuid::new_v4());
            }
            _ => {
                type_text(&mut state, "/terminal new");
                state.composer.move_left();
            }
        }
        assert!(plain(&mut state, KeyCode::Enter).is_empty(), "{origin}");
        assert_eq!(state.composer.text(), "/terminal new");
        assert!(state.take_direct_prompt().is_none());
    }
}

#[test]
fn terminal_rejects_arbitrary_text_and_blocked_chats_without_losing_drafts() {
    for draft in [
        "/terminal new echo private",
        "/terminal /bin/sh",
        "/terminal sh -c true",
        "/terminal focus",
        "/terminal toggle",
        "/terminal 0",
        "/terminal 5",
        "/TERMINAL new;exit",
        " /terminal",
    ] {
        let mut state = chat();
        type_text(&mut state, draft);
        assert!(plain(&mut state, KeyCode::Enter).is_empty(), "{draft}");
        assert_eq!(state.composer.text(), draft);
        assert!(state.take_direct_prompt().is_none());
    }
    for reason in 0..7 {
        let mut state = chat();
        type_text(&mut state, "/terminal new");
        match reason {
            0 => state.busy = true,
            1 => state.cancelling = true,
            2 => state.mode = AgentMode::Plan,
            3 => state.mode = AgentMode::Explore,
            4 => state.worker_parent = Some(Uuid::new_v4()),
            5 => state.picker_barrier = true,
            _ => state.session_id = None,
        }
        assert!(plain(&mut state, KeyCode::Enter).is_empty(), "{reason}");
        assert_eq!(state.composer.text(), "/terminal new");
        assert!(!state.terminal_available());
    }
}

fn chord(state: &mut AppState, suffix: char) -> Vec<Effect> {
    assert!(key(state, KeyCode::Char('x'), KeyModifiers::CONTROL).is_empty());
    plain(state, KeyCode::Char(suffix))
}

#[test]
fn slash_requests_new_while_the_binding_and_palette_toggle_the_existing_pane() {
    let mut state = chat();
    type_text(&mut state, "/terminal");
    assert_eq!(
        plain(&mut state, KeyCode::Enter),
        expected(&state, Some("new"))
    );
    assert_eq!(chord(&mut state, ';'), expected(&state, None));
    for query in ["Toggle interactive terminal", "terminal.toggle"] {
        state.open_palette();
        state.handle_paste(query);
        assert_eq!(plain(&mut state, KeyCode::Enter), expected(&state, None));
    }
    state.open_palette();
    state.handle_paste("New terminal");
    assert_eq!(
        plain(&mut state, KeyCode::Enter),
        expected(&state, Some("new"))
    );
}

#[test]
fn optional_dock_focus_leaves_worker_navigation_intact_and_never_requests_a_launch() {
    use crate::tui::state::RelativeSession;
    let mut state = chat();
    state.keymap = serde_json::from_str(r#"{"pane.focus.right":"f7"}"#).unwrap();
    assert!(key(&mut state, KeyCode::Char('x'), KeyModifiers::CONTROL).is_empty());
    assert_eq!(
        plain(&mut state, KeyCode::Right),
        vec![Effect::OpenRelative {
            session: state.session_id.unwrap(),
            relative: RelativeSession::NextSibling
        }]
    );
    type_text(&mut state, "keep draft");
    assert_eq!(
        plain(&mut state, KeyCode::F(7)),
        expected(&state, Some("focus"))
    );
    state.worker_parent = Some(Uuid::new_v4());
    assert!(plain(&mut state, KeyCode::F(7)).is_empty());
    state.worker_parent = None;
    state.picker_barrier = true;
    assert!(plain(&mut state, KeyCode::F(7)).is_empty());
    state.picker_barrier = false;
    state.commands.retain(|row| row.name != "terminal");
    assert!(plain(&mut state, KeyCode::F(7)).is_empty());
    assert_eq!(state.composer.text(), "keep draft");
}

fn mapped_chat() -> AppState {
    let mut state = chat();
    state.keymap = serde_json::from_str(
        r#"{"terminal.select":"f4","terminal.close":"f6","session.terminal":"f7"}"#,
    )
    .unwrap();
    state
}

#[test]
fn terminal_palette_and_optional_bindings_share_non_destructive_actions() {
    let mut state = mapped_chat();
    type_text(&mut state, "keep this draft");
    for (id, title, verb, key) in [
        ("terminal.select", "Select terminal", "list", 4),
        ("terminal.close", "Hide terminal", "hide", 6),
        ("session.terminal", "New terminal", "new", 7),
    ] {
        for query in [id, title, &format!("/terminal {verb}")] {
            state.open_palette();
            state.handle_paste(query);
            let Overlay::Palette(menu) = &state.overlay else {
                panic!("missing {query} palette");
            };
            let row = &menu.rows[0];
            assert_eq!(row.title, title);
            assert_eq!(row.shortcut_hint(&state), format!("F{key}"));
            assert_eq!(row.command, format!("terminal {verb}"));
            if id == "terminal.close" {
                assert!(row.hint().contains("leave the shell running"));
            }
            assert_eq!(
                plain(&mut state, KeyCode::Enter),
                expected(&state, Some(verb))
            );
            assert_eq!(state.composer.text(), "keep this draft");
        }
        assert_eq!(
            plain(&mut state, KeyCode::F(key)),
            expected(&state, Some(verb))
        );
        assert_eq!(state.composer.text(), "keep this draft");
    }
}

#[test]
fn terminal_bindings_leave_worker_chords_intact_and_recheck_authority() {
    use crate::tui::state::RelativeSession;
    let mut state = mapped_chat();
    for (code, relative) in [
        (KeyCode::Down, RelativeSession::FirstChild),
        (KeyCode::Up, RelativeSession::Parent),
    ] {
        if relative == RelativeSession::Parent {
            state.worker_parent = Some(Uuid::new_v4());
        }
        assert!(key(&mut state, KeyCode::Char('x'), KeyModifiers::CONTROL).is_empty());
        assert_eq!(
            plain(&mut state, code),
            vec![Effect::OpenRelative {
                session: state.session_id.unwrap(),
                relative
            }]
        );
    }
    for f in [4, 6, 7] {
        assert!(plain(&mut state, KeyCode::F(f)).is_empty());
    }
    state.worker_parent = None;
    type_text(&mut state, "unchanged");
    for f in [4, 6, 7] {
        state.busy = true;
        assert!(plain(&mut state, KeyCode::F(f)).is_empty());
        state.busy = false;
        state.mode = AgentMode::Plan;
        assert!(plain(&mut state, KeyCode::F(f)).is_empty());
        state.mode = AgentMode::Build;
        let repeat =
            KeyEvent::new_with_kind(KeyCode::F(f), KeyModifiers::NONE, KeyEventKind::Repeat);
        assert!(state.handle_key(repeat, Instant::now()).is_empty());
    }
    state.open_palette();
    state.handle_paste("Select terminal");
    state.commands.retain(|row| row.name != "terminal");
    assert!(plain(&mut state, KeyCode::Enter).is_empty());
    assert!(matches!(state.overlay, Overlay::Palette(_)));
    state.close_overlay();
    for f in [4, 6, 7] {
        assert!(plain(&mut state, KeyCode::F(f)).is_empty());
    }
    assert_eq!(state.composer.text(), "unchanged");
}

#[test]
fn default_and_remapped_terminal_keys_preserve_the_draft_and_follow_focus() {
    let mut state = chat();
    type_text(&mut state, "keep draft");
    state.composer.move_left();
    let cursor = state.composer.cursor();
    assert_eq!(chord(&mut state, ';'), expected(&state, None));
    state.keymap = serde_json::from_str(r#"{"terminal.toggle":"<leader>z"}"#).unwrap();
    assert!(chord(&mut state, ';').is_empty());
    assert_eq!(chord(&mut state, 'z'), expected(&state, None));
    state.open_palette();
    state.handle_paste("terminal");
    let Overlay::Palette(menu) = &state.overlay else {
        panic!("no palette")
    };
    assert_eq!(menu.rows[0].title, "Toggle interactive terminal");
    assert_eq!(menu.rows[0].shortcut_hint(&state), "Ctrl+X Z");
    assert_eq!(plain(&mut state, KeyCode::Enter), expected(&state, None));
    state.open_palette();
    state.handle_paste("terminal");
    state.mode = AgentMode::Plan;
    assert!(plain(&mut state, KeyCode::Enter).is_empty());
    assert!(matches!(state.overlay, Overlay::Palette(_)));
    state.close_overlay();
    assert!(chord(&mut state, 'z').is_empty());
    assert_eq!(state.composer.text(), "keep draft");
    assert_eq!(state.composer.cursor(), cursor);
}

#[tokio::test]
async fn terminal_never_launches_via_startup_queue_alias_or_a_custom_template() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command("Terminal", "---\ndescription: alias\n---\nignored");
    fixture.write_command("indirect", "---\ndescription: indirect\n---\n/terminal new");
    let mut host = test_host(&fixture).await;
    let mut rows = host
        .state
        .commands
        .iter()
        .filter(|row| row.name.eq_ignore_ascii_case("terminal"));
    assert!(rows.next().unwrap().is_builtin());
    assert!(rows.next().is_none());
    host.submit_initial("/terminal new").await;
    host.start_turn("/TERMINAL close".into(), TurnSource::Queue);
    assert!(host.active_job.is_none() && host.state.composer.is_empty());
    submit_draft(&mut host, "/indirect").await;
    assert_eq!(host.state.composer.text(), "/indirect");
    submit_draft(&mut host, " argument").await;
    assert_eq!(host.state.composer.text(), "/indirect argument");
    assert!(host.active_job.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_palette_keeps_staged_files_while_typed_commands_require_an_empty_batch() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nbody\n%%EOF");
    submit_draft(&mut host, "/attach keep.pdf").await;
    let state = &mut host.state;
    assert!(state.has_files());
    let original = state.pending_files.batch_id();
    type_text(state, "/terminal");
    assert!(plain(state, KeyCode::Enter).is_empty());
    assert_eq!(state.composer.text(), "/terminal");
    state.close_overlay();
    state.open_palette();
    state.handle_paste("terminal");
    assert_eq!(plain(state, KeyCode::Enter), expected(state, None));
    assert_eq!(state.composer.text(), "/terminal");
    assert_eq!(state.pending_files.batch_id(), original);
}
