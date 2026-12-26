use super::*;
use crate::tui::state::{AppState, Overlay, UserShell};
use crossterm::event::{
    KeyCode::{self, *},
    KeyEventKind, KeyModifiers as Mods,
};
use std::time::Instant;

fn draft(keys: &str) -> AppState {
    let mut state = AppState::new(".");
    state.session_id = Some(uuid::Uuid::new_v4());
    state.keymap = serde_json::from_str(keys).unwrap();
    state.composer.set_text("red 文\nblue fox");
    state
}
fn key(state: &mut AppState, code: KeyCode, mods: Mods) {
    assert!(
        state
            .handle_key(KeyEvent::new(code, mods), Instant::now())
            .is_empty(),
        "{code:?} {mods:?}"
    );
}

#[test]
fn remapped_draft_actions_match_editor_behavior_without_sending() {
    let shift = Mods::SHIFT;
    let ctrl = Mods::CONTROL;
    let alt = Mods::ALT;
    let none = Mods::NONE;
    for (name, code, mods) in [
        ("input.move.left", Left, none),
        ("input.move.right", Right, none),
        ("input.move.up", Up, none),
        ("input.move.down", Down, none),
        ("input.select.left", Left, shift),
        ("input.select.right", Right, shift),
        ("input.select.up", Up, shift),
        ("input.select.down", Down, shift),
        ("input.select.line.home", Char('A'), ctrl | shift),
        ("input.select.line.end", Char('E'), ctrl | shift),
        ("input.select.buffer.home", Home, shift),
        ("input.select.buffer.end", End, shift),
        ("input.visual.line.home", Char('a'), alt),
        ("input.visual.line.end", Char('e'), alt),
        ("input.select.visual.line.home", Char('A'), alt | shift),
        ("input.select.visual.line.end", Char('E'), alt | shift),
        ("input.select.word.forward", Right, ctrl | shift),
        ("input.select.word.backward", Left, ctrl | shift),
        ("input.select.all", Char('a'), Mods::SUPER),
        ("input.delete.line", Char('D'), ctrl | shift),
        ("input.delete.to.line.start", Char('u'), alt),
        ("input.delete.to.line.end", Char('k'), alt),
        ("input.delete", Delete, none),
        ("input.backspace", Backspace, none),
        ("input.newline", Enter, shift),
        ("input.undo", Char('-'), ctrl),
        ("input.redo", Char('.'), ctrl),
    ] {
        let mut ordinary = draft("{}");
        let mut custom = draft(&serde_json::json!({(name):"f10"}).to_string());
        for state in [&mut ordinary, &mut custom] {
            if name == "input.move.down" {
                key(state, Up, none);
            }
            state.composer.move_left();
            key(state, Char('x'), none);
            if name == "input.redo" {
                key(state, Char('-'), ctrl);
            }
        }
        key(&mut ordinary, code, mods);
        key(&mut custom, F(10), none);
        assert_eq!(custom.composer.text(), ordinary.composer.text(), "{name}");
        assert_eq!(
            custom.composer.cursor(),
            ordinary.composer.cursor(),
            "{name}"
        );
        assert_eq!(
            custom.composer.selection(),
            ordinary.composer.selection(),
            "{name}"
        );
        assert!(custom.overlay.is_none(), "{name}");
    }
}

#[test]
fn selection_delete_undo_and_chord_redo_keep_the_original_unicode_selection() {
    let mut state = draft(
        r#"{"input.select.word.backward":"f10","input.delete":"f7","input.undo":"f6","input.redo":"<leader>y"}"#,
    );
    key(&mut state, F(10), Mods::NONE);
    assert_eq!(state.composer.selection(), Some(11..14));
    key(&mut state, F(7), Mods::NONE);
    assert_eq!(state.composer.text(), "red 文\nblue ");
    key(&mut state, F(6), Mods::NONE);
    assert_eq!(state.composer.text(), "red 文\nblue fox");
    assert_eq!(state.composer.selection(), Some(11..14));
    key(&mut state, Char('x'), Mods::CONTROL);
    key(&mut state, Char('y'), Mods::NONE);
    assert_eq!(state.composer.text(), "red 文\nblue ");
    assert!(!state.leader_pending());
}

#[test]
fn draft_navigation_can_repeat_but_editing_actions_and_guarded_input_cannot() {
    let mut state = draft(r#"{"input.select.left":"f10","input.delete.line":"f7"}"#);
    key(&mut state, F(10), Mods::NONE);
    let repeat = |code| KeyEvent::new_with_kind(code, Mods::NONE, KeyEventKind::Repeat);
    assert!(state.handle_key(repeat(F(10)), Instant::now()).is_empty());
    assert_eq!(state.composer.selection(), Some(12..14));
    assert!(state.handle_key(repeat(F(7)), Instant::now()).is_empty());
    assert_eq!(state.composer.text(), "red 文\nblue fox");
    state.user_shell = UserShell::Editing;
    key(&mut state, F(7), Mods::NONE);
    assert_eq!(state.composer.text(), "red 文\nblue fox");
    state.user_shell = UserShell::Off;
    state.overlay = Overlay::Help;
    key(&mut state, F(7), Mods::NONE);
    assert_eq!(state.composer.text(), "red 文\nblue fox");
}

#[test]
fn plain_editing_keys_cannot_launch_commands_and_hidden_defaults_do_not_shadow_help() {
    for key in [
        "left",
        "right",
        "shift+left",
        "shift+down",
        "backspace",
        "delete",
        "ctrl+enter",
        "ctrl+j",
        "enter",
        "up",
        "down",
    ] {
        for name in ["leader", "session.new", "session.list"] {
            assert!(
                serde_json::from_value::<Keymap>(serde_json::json!({(name):key})).is_err(),
                "{name} {key}"
            );
        }
    }
    let mut state =
        draft(r#"{"input.select.left":"f10","input.newline":"none","input.delete.line":"none"}"#);
    assert!(!state.keymap.retain_help("Shift+arrows"));
    assert!(!state.keymap.retain_help("Shift+Enter / Alt+Enter"));
    let rows = state.keymap.rows(state.view, false);
    for (key, name) in [
        ("F10", "Select left"),
        ("Shift+Right", "Select right"),
        ("Unbound", "Insert line break"),
    ] {
        assert!(rows.iter().any(|(k, n)| k == key && *n == name), "{rows:?}");
    }
    for (code, mods) in [
        (Char('D'), Mods::CONTROL | Mods::SHIFT),
        (Enter, Mods::SHIFT),
        (Enter, Mods::CONTROL),
        (Char('j'), Mods::CONTROL),
    ] {
        key(&mut state, code, mods);
        assert_eq!(state.composer.text(), "red 文\nblue fox");
    }
}
