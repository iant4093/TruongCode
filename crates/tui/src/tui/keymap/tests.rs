use super::*;
use crate::tui::{
    render,
    state::{AppState, Effect, Overlay, TabAction, UserShell},
};
use crossterm::event::{KeyCode, KeyEventKind, KeyEventState, KeyModifiers as Mods};
use opencode_core::permission::{PermissionAction, PermissionRequest};
use std::{fs, time::Instant};
use uuid::Uuid;

fn state(raw: &str) -> AppState {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.keymap = serde_json::from_str(raw).unwrap();
    state
}

fn press(state: &mut AppState, code: KeyCode, mods: Mods) -> Vec<Effect> {
    state.handle_key_with_recall(KeyEvent::new(code, mods), Instant::now(), || {
        panic!("no credentials")
    })
}
const CTRL: Mods = Mods::CONTROL;
const NONE: Mods = Mods::NONE;
const USER: &str = r#"{
    "leader":"ctrl+\\",
    "session.tab.next":"tab",
    "session.tab.previous":"shift+tab",
    "session.tab.close":"ctrl+w",
    "session.new":"ctrl+n",
    "agent.cycle":"none",
    "input.delete.word.backward":"ctrl+backspace,alt+backspace"
}"#;

#[test]
fn leader_and_user_tab_keys_preserve_the_focused_draft_and_legacy_controls() {
    let mut state = state(USER);
    let session = state.session_id.unwrap();
    state.composer.set_text("keep draft");
    for (code, mods, reverse) in [
        (KeyCode::Tab, NONE, false),
        (KeyCode::Tab, Mods::SHIFT, true),
        (KeyCode::BackTab, NONE, true),
        (KeyCode::BackTab, Mods::SHIFT, true),
    ] {
        assert_eq!(
            press(&mut state, code, mods),
            vec![Effect::Tab {
                session,
                action: TabAction::Cycle {
                    reverse,
                    unread: false
                }
            }]
        );
    }
    for (code, mods) in [
        (KeyCode::Char('x'), CTRL),
        (KeyCode::Char('X'), CTRL),
        (KeyCode::Tab, CTRL),
    ] {
        assert!(press(&mut state, code, mods).is_empty());
        assert!(!state.leader_pending());
    }
    for (ch, locks) in [
        ('\\', KeyEventState::NONE),
        ('\\', KeyEventState::NUM_LOCK),
        #[cfg(unix)]
        ('4', KeyEventState::NUM_LOCK),
    ] {
        let mut event = KeyEvent::new(KeyCode::Char(ch), CTRL);
        event.state = locks;
        assert!(state.handle_key(event, Instant::now()).is_empty());
        assert!(state.leader_pending());
        assert_eq!(
            press(&mut state, KeyCode::Char('t'), NONE),
            vec![Effect::Tab {
                session,
                action: TabAction::Browse {
                    query: String::new(),
                    focus: Some(session)
                }
            }]
        );
        assert!(!state.leader_pending());
    }
    assert_eq!(
        press(&mut state, KeyCode::Char('w'), CTRL),
        vec![Effect::Tab {
            session,
            action: TabAction::Close(session)
        }]
    );
    assert_eq!(state.composer.text(), "keep draft");
    assert_eq!(
        press(&mut state, KeyCode::Char('n'), CTRL),
        vec![Effect::NewSession]
    );
    for mods in [Mods::ALT, CTRL] {
        state.composer.set_text("keep draft");
        assert!(press(&mut state, KeyCode::Backspace, mods).is_empty());
        assert_eq!(state.composer.text(), "keep ");
    }
}

#[test]
fn focused_prompt_key_precedes_session_key_and_unbind_closes_the_old_route() {
    let mut state = state(
        r#"{"session.list":"f7","input.buffer.end":"f7","input.buffer.home":"ctrl+home","input.line.home":"home","input.line.end":"end"}"#,
    );
    state.composer.set_text("line1\nline2");
    for (key, mods, cursor) in [
        (KeyCode::Home, CTRL, 0),
        (KeyCode::End, NONE, 5),
        (KeyCode::F(7), NONE, 11),
        (KeyCode::Home, NONE, 6),
        (KeyCode::Char('e'), CTRL, 6),
        (KeyCode::Char('r'), CTRL, 6),
    ] {
        assert!(press(&mut state, key, mods).is_empty());
        assert_eq!(state.composer.cursor(), cursor);
    }
    assert!(!state.view.hide_tool_details);
    state.keymap = serde_json::from_str(r#"{"session.list":"f7,<leader>j"}"#).unwrap();
    assert_eq!(
        press(&mut state, KeyCode::F(7), NONE),
        vec![Effect::OpenSessions]
    );
    assert!(press(&mut state, KeyCode::Char('x'), CTRL).is_empty());
    assert_eq!(
        press(&mut state, KeyCode::Char('j'), NONE),
        vec![Effect::OpenSessions]
    );
    state.keymap = serde_json::from_str(r#"{"session.list":"none"}"#).unwrap();
    assert!(press(&mut state, KeyCode::Char('r'), CTRL).is_empty());
    assert!(press(&mut state, KeyCode::F(7), NONE).is_empty());
    assert!(state.view.hide_tool_details);
    assert_eq!(state.composer.text(), "line1\nline2");
}

#[test]
fn configured_shortcuts_never_approve_or_take_over_shells_pick_barriers_or_repeats() {
    let mut state =
        state(r#"{"leader":"f11","session.new":"f7,<leader>y","session.tab.close":"ctrl+w"}"#);
    state.composer.set_text("keep words");
    state.user_shell = UserShell::Editing;
    assert!(press(&mut state, KeyCode::Char('w'), CTRL).is_empty());
    assert_eq!(state.composer.text(), "keep ");
    state.user_shell = UserShell::Off;
    state.picker_barrier = true;
    assert!(press(&mut state, KeyCode::F(7), NONE).is_empty());
    state.picker_barrier = false;
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let event = KeyEvent::new_with_kind(KeyCode::F(7), NONE, kind);
        assert!(state.handle_key(event, Instant::now()).is_empty());
    }
    assert!(press(&mut state, KeyCode::F(11), NONE).is_empty());
    assert!(state.leader_pending());
    let session_id = state.session_id.unwrap();
    let id = Uuid::new_v4();
    state.present_permission(PermissionRequest {
        id,
        session_id,
        action: PermissionAction::Read,
        target: "local".into(),
        description: None,
    });
    assert!(!state.leader_pending());
    assert!(press(&mut state, KeyCode::Char('y'), NONE).is_empty());
    assert!(press(&mut state, KeyCode::F(7), NONE).is_empty());
    assert_eq!(state.pending_permission.as_ref().unwrap().request.id, id);
    assert!(matches!(state.overlay, Overlay::None));
}

#[test]
fn bad_or_hostile_shortcut_maps_are_rejected_as_one_update() {
    for action in Action::ALL {
        assert!(action.parse(action.defaults()).is_some(), "{action:?}");
    }
    for invalid in [
        r#"{"session.new":"x"}"#,
        r#"{"leader":"<leader>l"}"#,
        r#"{"session.new":"ctrl+c"}"#,
        r#"{"session.new":"alt+ctrl+@"}"#,
        r#"{"session.list":"f7","session.new":"f7"}"#,
        r#"{"leader":"ctrl+k","session.new":"ctrl+k"}"#,
        r#"{"session.new":"f4","session.new":"f7"}"#,
        r#"{"session.new":"ctrl+n,CTRL+N"}"#,
        r#"{"leader":"enter"}"#,
        r#"{"session.new":"f1"}"#,
        r#"{"session.new":"f12"}"#,
        r#"{"clipboard.paste":"ctrl+enter"}"#,
        r#"{"session.new":"ctrl+l"}"#,
        r#"{"session.list":"ctrl+p"}"#,
        r#"{"session.new":"f2\u001b[2J"}"#,
        r#"{"session.new":"<leader>?"}"#,
        r#"{"leader":"f11","shell.execute":"f10"}"#,
        r#"{"session.new":["f7"]}"#,
        r#"{"agent.cycle":"ctrl+k,"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let root = dir.join("project");
    fs::create_dir(&root).unwrap();
    let file = dir.join(FILE);
    fs::write(root.join(FILE), USER).unwrap();
    assert!(Keymap::read(&root, &root).is_none());
    assert_eq!(Keymap::read(&dir, &root), Some(Keymap::default()));
    fs::write(&file, USER).unwrap();
    assert_eq!(Keymap::read(&dir, &root), Some(state(USER).keymap));
    fs::write(&file, " ".repeat(MAX_BYTES as usize + 1)).unwrap();
    assert!(Keymap::read(&dir, &root).is_none());
    fs::remove_file(&file).unwrap();
    fs::hard_link(root.join(FILE), &file).unwrap();
    assert!(Keymap::read(&dir, &root).is_none());
}

#[test]
fn help_lists_live_shortcuts_and_omits_the_shadowed_defaults() {
    let mut state = state(
        r#"{"leader":"f11","session.list":"f7","agent.cycle":"none","input.buffer.home":"ctrl+home"}"#,
    );
    assert_eq!(state.leader_label(), "F11");
    assert_eq!(state.shortcut_text("Ctrl+X T"), "F11 T");
    assert!(!state.keymap.retain_help("Ctrl+L / Ctrl+R"));
    assert!(!state.keymap.retain_help("F7"));
    state.open_help();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(132, 40)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let screen = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    for expected in [
        "F7  ",
        "Find sessions",
        "Unbound",
        "F11",
        "Next primary agent",
        "Draft start",
    ] {
        assert!(screen.contains(expected), "missing {expected}");
    }
    assert!(!screen.contains("Ctrl+L / Ctrl+R"));
}
