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
fn prompt_navigation_profile_skips_untrusted_entries_and_restores_the_edit() {
    use crate::tui::editor::ProtectedValues;
    use KeyCode::*;
    let mut s = state(r#"{"prompt.history.previous":"f5","prompt.history.next":"<leader>n"}"#);
    s.composer.record_prompt("safe @draft");
    s.composer.record_prompt("/new");
    s.composer.record_prompt("!echo unsafe");
    s.composer.record_prompt("name with hidden-key");
    s.composer.inherit_prompt("foreign");
    s.composer.set_text("first\nsecond");
    assert!(press(&mut s, F(5), NONE).is_empty());
    assert_eq!(s.composer.cursor(), 5);
    assert!(press(&mut s, F(5), NONE).is_empty());
    assert_eq!(s.composer.cursor(), 0);
    assert!(s
        .handle_key_with_recall(KeyEvent::from(F(5)), Instant::now(), || Err("blocked"))
        .is_empty());
    assert_eq!(s.composer.text(), "first\nsecond");
    assert!(s
        .handle_key_with_recall(KeyEvent::from(F(5)), Instant::now(), || {
            Ok(ProtectedValues::from_values(vec!["hidden-key".into()]))
        })
        .is_empty());
    assert_eq!(s.composer.text(), "safe @draft");
    assert!(s.overlay.is_none() && s.picker_barrier);
    s.picker_barrier = false;
    assert!(press(&mut s, Char('x'), CTRL).is_empty());
    assert!(s
        .handle_key_with_recall(KeyEvent::from(Char('n')), Instant::now(), || {
            Ok(ProtectedValues::from_values(vec!["hidden-key".into()]))
        })
        .is_empty());
    assert_eq!(s.composer.text(), "first\nsecond");
    assert_eq!(s.composer.cursor(), 0);
    assert!(s.overlay.is_none() && s.picker_barrier);
}

#[test]
fn prompt_navigation_profile_respects_wrapping_popup_ownership_and_repeat_guards() {
    use KeyCode::*;
    for key in [F(5), Up] {
        let mut s = state(r#"{"prompt.history.previous":"f5,up","prompt.history.next":"f6,down"}"#);
        s.composer_width = 4;
        s.composer.record_prompt("prior");
        s.composer.set_text("abcdefghij");
        for cursor in [6, 2, 0] {
            assert!(press(&mut s, key, NONE).is_empty());
            assert_eq!(s.composer.cursor(), cursor);
        }
        assert!(s
            .handle_key_with_recall(KeyEvent::from(key), Instant::now(), || Ok(
                Default::default()
            ))
            .is_empty());
        assert_eq!(s.composer.text(), "prior");
        assert!(press(&mut s, Enter, NONE).is_empty());
        assert_eq!(s.composer.text(), "prior");
        s.picker_barrier = false;
        s.composer_width = 80;
        assert!(s
            .handle_key_with_recall(KeyEvent::from(Down), Instant::now(), || Ok(
                Default::default()
            ))
            .is_empty());
        assert_eq!(s.composer.text(), "abcdefghij");
        assert_eq!(s.composer.cursor(), 0);
        s.picker_barrier = false;
        s.composer.set_text("/rev");
        s.refresh_completion_overlay();
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(matches!(s.overlay, Overlay::Slash { .. }));
        assert_eq!(s.composer.text(), "/rev");
    }
    let mut s = state(r#"{"prompt.history.previous":"f5"}"#);
    s.composer.record_prompt("hidden");
    s.composer.set_text("draft");
    for blocked in ["worker", "cancelling", "approval", "repeat", "barrier"] {
        s.worker_parent = (blocked == "worker").then(Uuid::new_v4);
        s.cancelling = blocked == "cancelling";
        s.picker_barrier = blocked == "barrier";
        if blocked == "approval" {
            s.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: s.session_id.unwrap(),
                action: PermissionAction::Read,
                target: "example".into(),
                description: None,
            });
        }
        let kind = if blocked == "repeat" {
            KeyEventKind::Repeat
        } else {
            KeyEventKind::Press
        };
        assert!(s
            .handle_key_with_recall(
                KeyEvent::new_with_kind(F(5), NONE, kind),
                Instant::now(),
                || panic!("blocked history guard")
            )
            .is_empty());
        assert_eq!(s.composer.text(), "draft");
        assert!(s.overlay.is_none());
        s.pending_permission = None;
    }
}

#[test]
fn prompt_navigation_profile_never_inherits_a_displaced_media_default() {
    let mut s = state(r#"{"prompt.images.view":"<leader>i"}"#);
    assert_eq!(s.key_hint("prompt.images.view", ""), "Ctrl+X I");
    assert!(s.key_hint("session.media.view", "Ctrl+X I").is_empty());
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(press(&mut s, KeyCode::Char('i'), NONE).is_empty());
    assert!(s.overlay.is_none() && s.composer.is_empty());
}

#[test]
fn prompt_navigation_profile_pairs_only_matching_plain_motion_and_history_keys() {
    use editor::{Decision, Editor, Page};
    use KeyCode::*;
    let shared = r#"{"keybinds":{
        "input.move.up":"up", "prompt.history.previous":"up",
        "input.move.down":"down", "prompt.history.next":"down"
    }}"#;
    let mut s = state(shared);
    for (action, key) in [
        (Action::MoveUp, Up),
        (Action::MoveDown, Down),
        (Action::HistoryPrevious, Up),
        (Action::HistoryNext, Down),
    ] {
        assert_eq!(
            s.keymap.active(action),
            [Stroke::pressed(KeyEvent::from(key), false)]
        );
        let base = s.keymap.revised(action, None).unwrap();
        let mut edit = Editor::new(&base, s.view, s.session_id);
        for letter in action.id().chars() {
            edit.input(KeyEvent::from(Char(letter)), true);
        }
        let enter = KeyEvent::from(Enter);
        edit.input(enter, true);
        edit.input(KeyEvent::from(key), true);
        assert!(matches!(edit.page(), Page::Review { .. }), "{action:?}");
        assert!(matches!(edit.input(enter, false), Decision::Stay));
        assert!(matches!(edit.input(enter, true), Decision::Save));
    }
    s.composer.record_prompt("old");
    s.composer.set_text("row\nrow");
    assert!(press(&mut s, Up, NONE).is_empty());
    assert_eq!(s.composer.cursor(), 3);
    assert!(press(&mut s, Up, NONE).is_empty());
    assert_eq!(s.composer.cursor(), 0);
    assert!(s
        .handle_key_with_recall(
            KeyEvent::from(Up),
            Instant::now(),
            || Ok(Default::default())
        )
        .is_empty());
    assert_eq!(s.composer.text(), "old");
    s.picker_barrier = false;
    assert!(s
        .handle_key_with_recall(KeyEvent::from(Down), Instant::now(), || Ok(
            Default::default()
        ))
        .is_empty());
    assert_eq!(s.composer.text(), "row\nrow");
    assert_eq!(s.composer.cursor(), 0);
    for bad in [
        r#"{"input.move.up":"down"}"#,
        r#"{"input.move.down":"up"}"#,
        r#"{"input.move.up":"up","prompt.history.next":"up"}"#,
        r#"{"input.move.up":"up","session.list":"up"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
    // Ordinary shortcuts still give the explicit editor action priority.
    let mut s = state(r#"{"input.move.up":"f5","prompt.history.previous":"f5"}"#);
    s.composer.record_prompt("unavailable");
    s.composer.set_text("edit");
    assert!(press(&mut s, F(5), NONE).is_empty());
    assert_eq!(s.composer.text(), "edit");
    assert_eq!(s.composer.cursor(), 4);
    assert!(s.keymap.active(Action::HistoryPrevious).is_empty());
}

#[test]
fn prompt_navigation_profile_disables_history_without_taking_away_visual_arrows() {
    use KeyCode::*;
    for value in ["none", "f5"] {
        let mut s = state(&format!(
            r#"{{"prompt.history.previous":"{value}","prompt.history.next":"none"}}"#
        ));
        s.composer.record_prompt("previous");
        s.composer.set_text("one\nnext");
        for (key, cursor) in [(Up, 3), (Up, 0), (Up, 0), (Down, 4), (Down, 8)] {
            assert!(press(&mut s, key, NONE).is_empty());
            assert_eq!(s.composer.cursor(), cursor);
            assert_eq!(s.composer.text(), "one\nnext");
        }
        s.composer.set_text("line");
        assert!(press(&mut s, Up, NONE).is_empty());
        assert_eq!(s.composer.cursor(), 0);
        assert!(s
            .handle_key_with_recall(KeyEvent::new(Up, CTRL), Instant::now(), || Ok(
                Default::default()
            ))
            .is_empty());
        assert_eq!(s.composer.text(), "previous");
        s.picker_barrier = false;
        assert!(press(&mut s, Down, NONE).is_empty());
        assert_eq!(s.composer.text(), "previous");
        assert!(s
            .handle_key_with_recall(KeyEvent::new(Down, CTRL), Instant::now(), || Ok(
                Default::default()
            ))
            .is_empty());
        assert_eq!(s.composer.text(), "line");
    }
}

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
fn session_alias_keys_never_revive_displaced_defaults_or_edit_the_draft() {
    let shifted = CTRL | Mods::SHIFT;
    for profile in [
        r#"{"session.list":"none","session.new":"none"}"#,
        r#"{"session.list":"f3","session.new":"f4"}"#,
    ] {
        let mut s = state(profile);
        s.composer.set_text("Keep café 中");
        s.composer.move_left();
        let cursor = s.composer.cursor();
        assert!(!s.keymap.retain_help("Ctrl+L / Ctrl+R"));
        assert!(!s.keymap.retain_help("Ctrl+N"));
        let mut unexpected = Vec::new();
        for ch in ['l', 'R', 'n'] {
            for mods in [CTRL, shifted] {
                let effects = press(&mut s, KeyCode::Char(ch), mods);
                if !effects.is_empty() {
                    unexpected.push((ch, mods, effects));
                }
            }
        }
        assert!(unexpected.is_empty(), "{profile} {unexpected:?}");
        assert_eq!(s.composer.text(), "Keep café 中");
        assert_eq!(s.composer.cursor(), cursor);
        assert!(s.overlay.is_none());
    }
}

#[test]
fn session_alias_keys_preserve_other_owners_and_independent_defaults() {
    let shifted = CTRL | Mods::SHIFT;
    let mut s = state(r#"{"settings.open":"ctrl+r"}"#);
    assert!(press(&mut s, KeyCode::Char('r'), shifted).is_empty());
    for mods in [CTRL, shifted] {
        assert_eq!(
            press(&mut s, KeyCode::Char('L'), mods),
            vec![Effect::OpenSessions]
        );
        assert_eq!(
            press(&mut s, KeyCode::Char('n'), mods),
            vec![Effect::NewSession]
        );
    }
    assert!(press(&mut s, KeyCode::Char('r'), CTRL).is_empty());
    assert!(matches!(s.overlay, Overlay::Transcript { .. }));

    let mut custom = state(
        r#"{"session.new":"ctrl+shift+r","session.list":"ctrl+shift+n","input.delete":"ctrl+shift+l"}"#,
    );
    custom.composer.set_text("draft!");
    custom.composer.move_left();
    assert!(press(&mut custom, KeyCode::Char('l'), shifted).is_empty());
    assert_eq!(custom.composer.text(), "draft");
    assert_eq!(
        press(&mut custom, KeyCode::Char('n'), shifted),
        vec![Effect::OpenSessions]
    );
    assert_eq!(
        press(&mut custom, KeyCode::Char('r'), shifted),
        vec![Effect::NewSession]
    );
    custom.open_help();
    assert!(press(&mut custom, KeyCode::Char('n'), shifted).is_empty());
    assert!(matches!(custom.overlay, Overlay::Help));
    assert_eq!(custom.composer.text(), "draft");
}

#[test]
fn session_alias_keys_ignore_repeats_and_cancelled_or_unpainted_owners() {
    for ch in ['n', 'l', 'r'] {
        let code = KeyCode::Char(ch);
        for mods in [CTRL, CTRL | Mods::SHIFT] {
            let mut s = state("{}");
            let repeat = KeyEvent::new_with_kind(code, mods, KeyEventKind::Repeat);
            assert!(s.handle_key(repeat, Instant::now()).is_empty());
            s.picker_barrier = true;
            assert!(press(&mut s, code, mods).is_empty());
            s.picker_barrier = false;
            s.clipboard_barrier = true;
            assert!(press(&mut s, code, mods).is_empty());
            s.clipboard_barrier = false;
            s.cancelling = true;
            assert!(press(&mut s, code, mods).is_empty());
        }
    }
}

#[test]
fn visibility_shortcuts_ignore_extra_modifiers_and_held_keys_in_the_prompt_and_view() {
    for menu in [false, true] {
        for profile in [
            "{}",
            r#"{"session.thinking.toggle":"none","session.tool.details":"none"}"#,
            r#"{"session.thinking.toggle":"f4","session.tool.details":"f5"}"#,
        ] {
            let mut s = state(profile);
            s.view.hide_thinking = true;
            s.view.hide_tool_details = true;
            s.composer.set_text("Private draft");
            if menu {
                s.open_view();
            }
            let previous = s.view;
            for code in [KeyCode::F(6), KeyCode::F(7)] {
                for modifier in [Mods::SUPER, Mods::META, Mods::HYPER, Mods::SHIFT] {
                    assert!(press(&mut s, code, modifier).is_empty());
                    assert_eq!(s.view, previous, "{menu} {code:?} {modifier:?}");
                }
                for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                    let key = KeyEvent::new_with_kind(code, NONE, kind);
                    assert!(s.handle_key(key, Instant::now()).is_empty());
                    assert_eq!(s.view, previous);
                }
            }
            assert_eq!(s.composer.text(), "Private draft");
            assert_eq!(matches!(s.overlay, Overlay::Transcript { .. }), menu);
        }
    }
}

#[test]
fn visibility_shortcuts_do_not_route_other_prompt_actions_into_the_unfiltered_view() {
    let mut s = state(
        r#"{"session.new":"f6","session.list":"f7","session.thinking.toggle":"ctrl+shift+t","session.tool.details":"<leader>z"}"#,
    );
    s.composer.set_text("Keep this");
    s.open_view();
    let before = s.view;
    for (code, mods) in [
        (KeyCode::F(6), NONE),
        (KeyCode::F(7), NONE),
        (KeyCode::Char('t'), CTRL | Mods::SHIFT),
        (KeyCode::Char('x'), CTRL),
    ] {
        assert!(press(&mut s, code, mods).is_empty());
        assert!(matches!(s.overlay, Overlay::Transcript { .. }));
        assert_eq!(s.view, before);
        assert!(!s.leader_pending());
    }
    assert!(press(&mut s, KeyCode::F(3), NONE).is_empty());
    assert!(s.overlay.is_none());
    assert_eq!(press(&mut s, KeyCode::F(6), NONE), vec![Effect::NewSession]);
    assert_eq!(
        press(&mut s, KeyCode::F(7), NONE),
        vec![Effect::OpenSessions]
    );
    assert!(press(&mut s, KeyCode::Char('t'), CTRL | Mods::SHIFT).is_empty());
    assert_ne!(s.view.hide_thinking, before.hide_thinking);
    assert_eq!(s.composer.text(), "Keep this");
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
fn session_turn_palette_hints_follow_the_current_profile_and_keep_slash_fallbacks() {
    for (profile, undo, redo) in [
        ("{}", "/undo turn", "/redo turn"),
        (
            r#"{"session.undo":"<leader>u","session.redo":"f6"}"#,
            "Ctrl+X U",
            "F6",
        ),
        (
            r#"{"session.undo":"none","session.redo":"none"}"#,
            "/undo turn",
            "/redo turn",
        ),
    ] {
        let mut s = state(profile);
        for (query, hint) in [("session.undo", undo), ("session.redo", redo)] {
            s.open_palette();
            s.edit_palette_query(Some(query));
            let Overlay::Palette(menu) = &s.overlay else {
                panic!("Expected palette")
            };
            assert_eq!(menu.rows[menu.selected].shortcut_hint(&s), hint);
            s.close_palette();
        }
    }
}

#[test]
fn session_turn_shortcuts_preserve_focus_drafts_and_unanswered_permissions() {
    let mut s = state(r#"{"session.undo":"f5,<leader>u","session.redo":"f6"}"#);
    for key in [KeyCode::F(5), KeyCode::F(6)] {
        s.composer.set_text("keep these words");
        for shell in [UserShell::Editing, UserShell::Off] {
            s.user_shell = shell;
            assert!(press(&mut s, key, NONE).is_empty());
            assert!(s.overlay.is_none());
            assert_eq!(s.composer.text(), "keep these words");
        }
        s.composer.clear();
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let event = KeyEvent::new_with_kind(key, NONE, kind);
            assert!(s.handle_key(event, Instant::now()).is_empty());
            assert!(s.overlay.is_none());
        }
        s.busy = true;
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(s.overlay.is_none());
        s.busy = false;
        s.open_help();
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(matches!(s.overlay, Overlay::Help));
        s.close_overlay();
    }
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    let id = Uuid::new_v4();
    s.present_permission(PermissionRequest {
        id,
        session_id: s.session_id.unwrap(),
        action: PermissionAction::Read,
        target: "note.txt".into(),
        description: None,
    });
    for key in [KeyCode::Char('u'), KeyCode::F(5), KeyCode::F(6)] {
        assert!(press(&mut s, key, NONE).is_empty());
        assert_eq!(s.pending_permission.as_ref().unwrap().request.id, id);
        assert!(s.overlay.is_none() && s.composer.is_empty());
    }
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

fn plain_find_open(s: &AppState) -> bool {
    matches!(&s.overlay, Overlay::Navigation { owner, prompts_only: false, query, .. }
        if *owner == (s.session_id, s.transcript_epoch) && query.is_empty())
}

#[test]
fn enhanced_find_follows_the_effective_default_pair_and_never_edits_a_draft() {
    for (profile, expected) in [
        ("{}", true),
        (r#"{"settings.open":"f10"}"#, true),
        (r#"{"session.find":"none"}"#, false),
        (r#"{"session.find":"f4"}"#, false),
        (r#"{"settings.open":"ctrl+f"}"#, false),
    ] {
        for (code, mods) in [
            (KeyCode::Char('f'), Mods::SUPER),
            (KeyCode::Char('F'), CTRL | Mods::SHIFT),
        ] {
            let mut s = state(profile);
            assert_eq!(
                s.keymap.retain_help("Ctrl+F / Super+F"),
                expected,
                "{profile}"
            );
            s.composer.set_text("Keep café 隐");
            s.composer.move_left();
            let cursor = s.composer.cursor();
            assert!(press(&mut s, code, mods).is_empty());
            assert_eq!(plain_find_open(&s), expected, "{profile} {mods:?}");
            if expected {
                assert!(press(&mut s, KeyCode::Esc, NONE).is_empty());
            }
            assert!(s.overlay.is_none());
            assert_eq!(s.composer.text(), "Keep café 隐");
            assert_eq!(s.composer.cursor(), cursor);
        }
    }
}

#[test]
fn enhanced_find_keeps_other_owners_and_real_remaps_ahead_of_the_alias() {
    let mut custom = state(r#"{"session.find":"f4","settings.open":"ctrl+f"}"#);
    custom.composer.set_text("Keep this draft");
    assert!(press(&mut custom, KeyCode::Char('f'), CTRL).is_empty());
    assert!(matches!(custom.overlay, Overlay::Transcript { .. }));
    assert!(press(&mut custom, KeyCode::Esc, NONE).is_empty());
    assert!(press(&mut custom, KeyCode::F(4), NONE).is_empty());
    assert!(plain_find_open(&custom));
    assert!(press(&mut custom, KeyCode::Esc, NONE).is_empty());
    assert_eq!(custom.composer.text(), "Keep this draft");

    let mut alternate = state(r#"{"session.find":"ctrl+shift+f"}"#);
    assert!(press(&mut alternate, KeyCode::Char('F'), CTRL | Mods::SHIFT).is_empty());
    assert!(plain_find_open(&alternate));

    let mut chord = state(r#"{"session.find":"<leader>f"}"#);
    chord.composer.set_text("Draft only");
    assert!(press(&mut chord, KeyCode::Char('x'), CTRL).is_empty());
    assert!(chord.leader_pending());
    assert!(press(&mut chord, KeyCode::Char('f'), NONE).is_empty());
    assert!(plain_find_open(&chord));
    assert_eq!(chord.composer.text(), "Draft only");

    let mut guarded = state("{}");
    guarded.composer.set_text("Keep this draft");
    guarded.cancelling = true;
    for mods in [CTRL, Mods::SUPER] {
        assert!(press(&mut guarded, KeyCode::Char('f'), mods).is_empty());
        assert!(guarded.overlay.is_none());
    }
    guarded.cancelling = false;
    guarded.picker_barrier = true;
    assert!(press(&mut guarded, KeyCode::Char('f'), Mods::SUPER).is_empty());
    assert!(guarded.overlay.is_none());
    guarded.picker_barrier = false;
    guarded.clipboard_barrier = true;
    assert!(press(&mut guarded, KeyCode::Char('f'), CTRL).is_empty());
    assert!(guarded.overlay.is_none());
    guarded.clipboard_barrier = false;
    guarded.busy = true;
    let repeat = KeyEvent::new_with_kind(KeyCode::Char('f'), Mods::SUPER, KeyEventKind::Repeat);
    assert!(guarded.handle_key(repeat, Instant::now()).is_empty());
    assert!(guarded.overlay.is_none());
    assert!(press(&mut guarded, KeyCode::Char('f'), Mods::SUPER).is_empty());
    assert!(plain_find_open(&guarded));
    assert_eq!(guarded.composer.text(), "Keep this draft");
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

#[test]
fn physical_shortcuts_round_trip_without_expanding_control_aliases() {
    for action in Action::ALL {
        for key in action.parse(action.defaults()).unwrap() {
            assert_eq!(Stroke::parse(&key.token().unwrap()), Some(key));
        }
    }
    for name in [
        "ctrl+comma",
        "<leader>comma",
        "ctrl+\\",
        "ctrl+shift+w",
        "<leader>tab",
        "alt+pageup",
        "ctrl+home",
    ] {
        let key = Stroke::parse(name).unwrap();
        assert_eq!(key.token().as_deref(), Some(name));
    }
    for (code, mods) in [
        (KeyCode::Char('p'), Mods::CONTROL),
        (KeyCode::Char('λ'), Mods::CONTROL),
        (KeyCode::Char('x'), Mods::ALT | Mods::CONTROL),
        (KeyCode::Char('a'), Mods::NONE),
        (KeyCode::Char('a'), Mods::SUPER),
        (KeyCode::F(12), Mods::NONE),
    ] {
        assert!(Stroke::pressed(KeyEvent::new(code, mods), false)
            .token()
            .is_none());
    }
}

#[test]
fn shortcut_writer_preserves_unrelated_alternates_and_rejects_busy_stale_and_project_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    let dir = tmp.path().join("prefs");
    for folder in [&root, &dir] {
        fs::create_dir(folder).unwrap();
    }
    let path = dir.join(FILE);
    let original=br#"{"session.list":"<leader>comma,f10","input.word.forward":"ctrl+comma,alt+right","leader":"ctrl+\\"}"#;
    fs::write(&path, original).unwrap();
    let base = Keymap::read(&dir, &root).unwrap();
    let next = base
        .revised(Action::Tabs, Some(&[Stroke::parse("f7").unwrap()]))
        .unwrap();
    assert!(next.save_if_current(&base, &root, &root).is_none());
    let lock = preference_store::StoreLock::acquire(&dir.join(".tui-keys.lock")).unwrap();
    assert!(next.save_if_current(&base, &dir, &root).is_none());
    drop(lock);
    assert_eq!(fs::read(&path).unwrap(), original);
    next.save_if_current(&base, &dir, &root).unwrap();
    assert_eq!(Keymap::read(&dir, &root), Some(next.clone()));
    for b in &base.0 {
        assert_eq!(next.get(b.action), Some(b));
    }
    assert_eq!(next.revised(Action::Tabs, None).unwrap(), base);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o077, 0);
    }
    for bytes in [b"{}".as_slice(), b"INVALID_PRIVATE", br#"{"leader":"f7"}"#] {
        fs::write(&path, bytes).unwrap();
        assert!(next.save_if_current(&base, &dir, &root).is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    #[cfg(unix)]
    {
        let outside = tmp.path().join("other");
        fs::write(&outside, original).unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(next.save_if_current(&base, &dir, &root).is_none());
        assert!(path.is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), original);
    }
}

#[test]
fn numbered_history_and_unread_shortcuts_validate_real_session_and_slot() {
    use crate::tui::state::PinSource;
    for number in 1..=10 {
        let mut s = state(&format!(r#"{{"session.tab.select.{number}":"f5"}}"#));
        s.composer.set_text("private draft");
        let session = s.session_id.unwrap();
        assert_eq!(
            press(&mut s, KeyCode::F(5), NONE),
            vec![Effect::Tab {
                session,
                action: TabAction::Slot(number - 1)
            }]
        );
        let digit = char::from_digit((number % 10) as u32, 10).unwrap();
        assert!(press(&mut s, KeyCode::Char(digit), CTRL).is_empty());
        if number <= 9 {
            s.keymap = serde_json::from_str(&format!(
                r#"{{"session.quick_switch.{number}":"<leader>j"}}"#
            ))
            .unwrap();
            assert!(press(&mut s, KeyCode::Char(digit), Mods::ALT).is_empty());
            assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
            assert_eq!(
                press(&mut s, KeyCode::Char('j'), NONE),
                vec![Effect::OpenPin {
                    session,
                    slot: number - 1,
                    source: PinSource::Shortcut
                }]
            );
        }
        assert_eq!(s.composer.text(), "private draft");
    }
    let mut s = state(
        r#"{"session.tab.history.back":"f7","session.tab.previous_unread":"f4","session.tab.next_unread":"none"}"#,
    );
    let session = s.session_id.unwrap();
    assert_eq!(
        press(&mut s, KeyCode::F(7), NONE),
        vec![Effect::Tab {
            session,
            action: TabAction::History { forward: false }
        }]
    );
    assert_eq!(
        press(&mut s, KeyCode::F(4), NONE),
        vec![Effect::Tab {
            session,
            action: TabAction::Cycle {
                reverse: true,
                unread: true
            }
        }]
    );
    assert!(press(&mut s, KeyCode::Down, Mods::ALT | Mods::SHIFT).is_empty());
    s.session_id = None;
    assert!(press(&mut s, KeyCode::F(7), NONE).is_empty());
}

#[test]
fn remapped_mention_skills_requires_a_live_typed_token_and_a_plain_press() {
    let fixture = || {
        let mut s = state(r#"{"prompt.skills":"f7"}"#);
        s.composer.set_text("read @demo");
        s.refresh_completion_overlay();
        assert!(matches!(s.overlay, Overlay::Files { .. }));
        s
    };
    let mut s = fixture();
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let key = KeyEvent::new_with_kind(KeyCode::F(7), NONE, kind);
        assert!(s.handle_key(key, Instant::now()).is_empty());
    }
    assert_eq!(
        press(&mut s, KeyCode::F(7), NONE),
        vec![Effect::OpenSkills(String::new())]
    );

    for guard in [
        "busy",
        "worker",
        "blur",
        "cancel",
        "stale",
        "paste",
        "selection",
        "directory",
        "protected",
        "command",
        "modal",
        "context",
        "path",
        "missing",
        "shortcuts",
        "barrier",
    ] {
        let mut s = fixture();
        match guard {
            "busy" => s.busy = true,
            "worker" => s.worker_parent = Some(Uuid::new_v4()),
            "blur" => s.directory_blurred = true,
            "cancel" => s.cancelling = true,
            "stale" => s.composer.set_text("read @other"),
            "paste" => {
                s.composer.clear();
                s.composer.insert_paste("read @demo");
                s.refresh_completion_overlay();
            }
            "selection" => s.composer.select_all(),
            "directory" => s.file_menu.directory = true,
            "protected" => s.composer.note_file(5, "@demo", false),
            "command" => {
                s.composer.set_text("/sk");
                s.refresh_completion_overlay();
            }
            "context" | "path" => {
                s.composer.set_text(if guard == "context" {
                    "/context @demo"
                } else {
                    "read @docs/page"
                });
                s.refresh_completion_overlay();
            }
            "modal" => s.overlay = Overlay::Help,
            "missing" => s.session_id = None,
            "shortcuts" => s.commands.clear(),
            "barrier" => s.picker_barrier = true,
            _ => unreachable!(),
        }
        let before = s.composer.text();
        assert!(press(&mut s, KeyCode::F(7), NONE).is_empty(), "{guard}");
        assert_eq!(s.composer.text(), before, "{guard}");
        assert!(
            !s.view.hide_tool_details && !matches!(s.overlay, Overlay::Skills { .. }),
            "{guard}"
        );
    }
}

#[test]
fn configurable_picker_and_model_keys_recheck_commands_pending_turns_and_workers() {
    let mut s = state(
        r#"{"prompt.skills":"f7","model.cycle_recent_reverse":"f4","opencode.status":"<leader>j","variant.list":"f3"}"#,
    );
    s.composer.set_text("keep this");
    assert_eq!(
        press(&mut s, KeyCode::F(7), NONE),
        vec![Effect::OpenSkills(String::new())]
    );
    assert_eq!(
        press(&mut s, KeyCode::F(4), NONE),
        vec![Effect::CycleModel { reverse: true }]
    );
    assert_eq!(
        press(&mut s, KeyCode::F(3), NONE),
        vec![Effect::OpenVariants]
    );
    s.busy = true;
    for key in [3, 4, 7] {
        assert!(press(&mut s, KeyCode::F(key), NONE).is_empty());
    }
    s.busy = false;
    s.worker_parent = Some(Uuid::new_v4());
    for key in [3, 4, 7] {
        assert!(press(&mut s, KeyCode::F(key), NONE).is_empty());
    }
    s.worker_parent = None;
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert_eq!(
        press(&mut s, KeyCode::Char('j'), NONE),
        vec![Effect::ShowStatus]
    );
    s.commands.clear();
    assert!(press(&mut s, KeyCode::F(7), NONE).is_empty());
    assert_eq!(s.composer.text(), "keep this");
    assert!(s.overlay.is_none());
}

#[test]
fn configurable_navigation_rejects_stale_pickers_and_never_replays_typed_commands() {
    let mut s = state(
        r#"{"session.child.open":"f6","session.parent":"<leader>h","command.palette.show":"f4","session.page.up":"f5","session.last":"f7"}"#,
    );
    s.composer.set_text("/exit");
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(press(&mut s, KeyCode::Down, NONE).is_empty());
    assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
    assert!(!s.follow_latest);
    assert!(press(&mut s, KeyCode::F(7), NONE).is_empty());
    assert!(s.follow_latest);
    s.picker_barrier = true;
    assert!(press(&mut s, KeyCode::F(4), NONE).is_empty());
    assert!(s.overlay.is_none());
    s.picker_barrier = false;
    assert!(press(&mut s, KeyCode::F(4), NONE).is_empty());
    assert!(matches!(s.overlay, Overlay::Palette(_)));
    assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
    assert!(s.follow_latest);
    assert_eq!(s.composer.text(), "/exit");
}

#[test]
fn palette_help_and_settings_aliases_follow_live_shortcuts_without_stale_defaults() {
    let mut s = state(
        r#"{"session.toggle.thinking":"f7","opencode.settings":"<leader>z","session.page.up":"f4","session.media.view":"none","model.cycle_recent":"f3"}"#,
    );
    let thinking = s.view.hide_thinking;
    assert!(press(&mut s, KeyCode::F(7), NONE).is_empty());
    assert_ne!(s.view.hide_thinking, thinking);
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert_ne!(s.view.hide_thinking, thinking);
    assert!(!s.keymap.retain_help("Ctrl+X I or /media"));
    assert!(!s.keymap.retain_help("PgUp / PgDn"));
    assert!(!s.keymap.retain_help("F2 / Shift+F2"));
    assert_eq!(s.key_hint("session.page.up", "PgUp"), "F4");
    assert!(s.key_hint("session.media.view", "Ctrl+X I").is_empty());
    let rows = s.keymap.rows(s.view, false);
    assert!(rows
        .iter()
        .any(|(key, label)| key == "PageDown" && *label == "Page down in chat"));
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(press(&mut s, KeyCode::Char('z'), NONE).is_empty());
    assert!(matches!(s.overlay, Overlay::Transcript { .. }));
    for duplicate in [
        r#"{"session.toggle.thinking":"f2","session.thinking.toggle":"none"}"#,
        r#"{"opencode.settings":"f2","settings.open":"f5"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(duplicate).is_err());
    }
    for key in [
        "session.delete",
        "prompt.submit",
        "app.exit",
        "session.share",
        "prompt.editor",
        "shell.execute",
    ] {
        assert!(serde_json::from_str::<Keymap>(&format!(r#"{{"{key}":"f5"}}"#)).is_err());
    }
}

#[test]
fn review_accelerators_cannot_steal_plain_typing_editing_or_global_shortcuts() {
    let mut s = state(
        r#"{"keybinds":{"diff.help":"x","diff.down":"f5","diff.up":"ctrl+b","input.buffer.end":"f5","session.new":"f5","diff.first":"ctrl+x"}}"#,
    );
    let map = &s.keymap;
    for (key, mods, expected) in [
        (KeyCode::Char('x'), NONE, Action::DiffHelp),
        (KeyCode::Char('x'), CTRL, Action::DiffFirst),
        (KeyCode::Char('b'), CTRL, Action::DiffUp),
        (KeyCode::F(5), NONE, Action::DiffDown),
        (KeyCode::Char('G'), NONE, Action::DiffLast),
        (KeyCode::Char('g'), Mods::SHIFT, Action::DiffLast),
    ] {
        assert_eq!(map.review_key(KeyEvent::new(key, mods)), Some(expected));
    }
    assert_eq!(map.review_key(KeyEvent::new(KeyCode::Down, NONE)), None);
    assert_eq!(
        map.review_key(KeyEvent::new(KeyCode::Char('?'), Mods::SHIFT)),
        None
    );
    for c in "jxb".chars() {
        assert!(press(&mut s, KeyCode::Char(c), NONE).is_empty());
    }
    assert_eq!(s.composer.text(), "jxb");
    assert!(press(&mut s, KeyCode::Home, NONE).is_empty());
    assert_eq!(s.composer.cursor(), 0);
    assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
    assert_eq!(s.composer.cursor(), 3);
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(s.leader_pending());
}

#[test]
fn review_overrides_keep_find_approval_and_text_keys_reserved() {
    for name in [
        "enter",
        "shift+enter",
        "ctrl+j",
        "ctrl+c",
        "f7",
        "f12",
        "/",
        "shift+m",
        "shift+f",
        "shift+a",
        "shift+d",
        "shift+b",
        "<leader>c",
        "left",
        "alt+pageup",
    ] {
        let text = format!(r#"{{"diff.mark_reviewed":"{name}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&text).is_err(), "{text}");
    }
    for name in ["j", "q", "down", "up", "ctrl+b", "shift+g", "?", "]"] {
        for action in ["session.new", "input.buffer.end", "leader", "diff.open"] {
            let text = format!(r#"{{"{action}":"{name}"}}"#);
            assert!(serde_json::from_str::<Keymap>(&text).is_err(), "{text}");
        }
    }
    assert!(serde_json::from_str::<Keymap>(r#"{"diff.help":"k","diff.down":"k"}"#).is_err());
    let keys = Keymap::default();
    for &action in Action::ALL.iter().filter(|a| a.review()) {
        for key in keys.active(action) {
            assert!(key.accepted_by(action));
            assert_eq!(keys.bound(key), None);
        }
    }
}

fn visible_hint_frame(state: &mut AppState) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(162, 100)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .chunks(162)
        .map(|line| line.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn pip_profile_recording_and_chat_shortcuts_stay_in_separate_scopes() {
    use super::editor::{Decision, Editor, Page};
    use crate::tui::state::TranscriptEntry;
    use crate::tui::workspace::{WorkspaceAction, WorkspaceList};
    use KeyCode::*;
    let mut s = state(
        r#"{"media.pip.toggle":"<leader>p","media.pip.expand":"<leader>o","media.pip.close":"f5"}"#,
    );
    s.composer.set_text("regular chat");
    assert!(press(&mut s, Char('x'), CTRL).is_empty());
    assert!(matches!(
        press(&mut s, Char('p'), NONE).as_slice(),
        [Effect::Workspace {
            action: WorkspaceAction::Browse {
                list: WorkspaceList::Projects,
                ..
            },
            ..
        }]
    ));
    assert!(press(&mut s, Char('x'), CTRL).is_empty());
    assert!(press(&mut s, Char('o'), NONE).is_empty());
    assert!(
        matches!(s.transcript.last(), Some(TranscriptEntry::Notice { text, .. })
        if text == crate::tui::tool_output::STALE)
    );
    assert!(matches!(
        press(&mut s, F(5), NONE).as_slice(),
        [Effect::OpenSkills(_)]
    ));
    assert_eq!(s.composer.text(), "regular chat");

    let mut edit = Editor::new(&Keymap::default(), s.view, s.session_id);
    for letter in "media.pip.toggle".chars() {
        edit.input(KeyEvent::from(Char(letter)), true);
    }
    let enter = KeyEvent::from(Enter);
    edit.input(enter, true);
    assert!(matches!(edit.page(),Page::Record{ref prefix,..} if prefix == "Ctrl+X"));
    edit.input(KeyEvent::new(Char('x'), CTRL), true);
    assert!(matches!(edit.page(), Page::Record { chord: true, .. }));
    edit.input(KeyEvent::from(Char('p')), true);
    let Page::Review { lines, .. } = edit.page() else {
        panic!("missing PiP review")
    };
    let body = lines.join(" ");
    assert!(
        body.contains("Ctrl+X P") && body.contains("picture-in-picture"),
        "{body}"
    );
    assert!(!body.contains("Browse projects"));
    assert!(matches!(edit.input(enter, false), Decision::Stay));
    assert!(matches!(edit.input(enter, true), Decision::Save));
}

#[test]
fn mapped_chat_copy_keeps_the_image_paste_default_unless_explicitly_reassigned() {
    use crate::tui::state::CopyTarget;
    use KeyCode::*;
    for raw in [
        "{}",
        r#"{"messages.copy":"none"}"#,
        r#"{"messages.copy":"<leader>z"}"#,
    ] {
        let mut s = state(raw);
        let session = s.session_id.unwrap();
        assert!(press(&mut s, Char('x'), CTRL).is_empty());
        assert_eq!(
            press(&mut s, Char('y'), NONE),
            [Effect::PasteImage {
                session,
                slash: false
            }]
        );
        assert_eq!(s.key_hint("", "Ctrl+X Y"), "Ctrl+X Y");
    }
    let mut s = state(
        r#"{"leader":"f11","messages.copy":"<leader>y","session.copy":"<leader>h","session.copy.id":"<leader>i"}"#,
    );
    s.composer.set_text("draft");
    assert!(s.key_hint("", "Ctrl+X Y").is_empty());
    assert_eq!(
        s.keymap
            .help_group("Ctrl+X Y or /paste-image", "Image only")
            .0,
        "/paste-image"
    );
    for (suffix, target) in [
        ('y', CopyTarget::Reply),
        ('h', CopyTarget::Chat),
        ('i', CopyTarget::Id),
    ] {
        visible_hint_frame(&mut s);
        assert!(press(&mut s, F(11), NONE).is_empty());
        assert_eq!(press(&mut s, Char(suffix), NONE), [Effect::Copy(target)]);
        assert_eq!(s.composer.text(), "draft");
    }
    assert!(s.composer.history().is_empty());
}

#[test]
fn live_attachment_hints_keep_file_labels_and_paste_text_independent_of_key_names() {
    use KeyCode::*;
    for mini in [false, true] {
        let mut s = state(r#"{"keybinds":{"leader":["f11","ctrl+x"]}}"#);
        s.mini_replay = mini.then_some(30);
        s.composer.set_text("λ @foo");
        s.insert_workspace_file("foo", 0, 2, "Ctrl+X G tips.txt");
        let file = s.composer.text();
        let paste = "first\nsecond\nthird";
        s.handle_paste(paste);
        let draft = s.composer.text();
        assert_eq!(draft, format!("{file}{paste}"));
        let footer = "Path only · Ctrl+X G tips.txt · F11 G   F11 V show paste";
        assert_eq!(s.context_hint().as_deref(), Some(footer));
        let boundary = "Path only · Ctrl+X G tips.txt · F11 G";
        assert_eq!(
            s.context_hint_for(boundary.chars().count()).as_deref(),
            Some(boundary)
        );
        let narrow = s.context_hint_for(boundary.chars().count() - 1).unwrap();
        assert!(!narrow.contains("F11"));
        assert!(narrow.contains("Ctrl+X G tips.txt"));
        let frame = visible_hint_frame(&mut s);
        assert!(frame.contains("Ctrl+X G tips.txt · F11 G") && frame.contains("F11 V show paste"));
        assert!(!frame.contains("second"));
        assert!(press(&mut s, F(11), NONE).is_empty());
        assert!(press(&mut s, Char('v'), NONE).is_empty());
        let shown = visible_hint_frame(&mut s);
        assert!(shown.contains("F11 V fold paste") && shown.contains("second"));
        assert!(press(&mut s, F(11), NONE).is_empty());
        assert!(press(&mut s, Char('g'), NONE).is_empty());
        assert_eq!(s.composer.cursor(), 2);
        assert_eq!(s.composer.text(), draft);
        assert!(s.composer.history().is_empty());
        for profile in [
            r#"{"leader":"none"}"#,
            r#"{"session.copy.id":"<leader>g","session.copy":"<leader>v"}"#,
        ] {
            s.keymap = serde_json::from_str(profile).unwrap();
            assert_eq!(
                s.context_hint().as_deref(),
                Some("Path only · Ctrl+X G tips.txt   Expanded paste")
            );
            let frame = visible_hint_frame(&mut s);
            assert!(!frame.contains("Ctrl+X V") && !frame.contains("tips.txt · Ctrl+X G"));
            assert_eq!(s.composer.text(), draft);
            assert_eq!(s.composer.cursor(), 2);
        }
    }
}

#[test]
fn live_attachment_hints_rank_the_current_session_draft_and_paste_shortcuts() {
    use crate::tui::{
        completions::{BuiltinCommand, SlashCommand},
        display::{settings::Labels, Setting},
    };
    let cmd = SlashCommand::builtin(BuiltinCommand::Media);
    let shared = state(r#"{"session.media.view":"<leader>i","prompt.images.view":"<leader>i"}"#);
    assert!(shared
        .keymap
        .rows(shared.view, true)
        .iter()
        .any(|(key, label)| {
            key == "Ctrl+X I" && label.contains("shared keys prefer staged files")
        }));
    let mut s = state(r#"{"leader":"f11","prompt.images.view":"f5","session.media.view":"f6"}"#);
    assert_eq!(s.command_description(&cmd, None), "Browse attachments · F6");
    assert_eq!(s.command_description(&cmd, Some(21)), "Browse attachments");
    let labels = Labels::new(&s);
    for (setting, key) in [
        (Setting::ImagePreviews, "F5"),
        (Setting::SessionImages, "F6"),
        (Setting::PasteSummary, "F11 V"),
    ] {
        let hint = labels.hint(setting, s.view);
        assert!(hint.contains(key) && !hint.contains("Ctrl+X"), "{hint}");
        assert!(setting
            .navigation_score(&key.to_lowercase(), labels.get(setting), Some(hint))
            .is_some());
        assert!(setting
            .navigation_score("ctrl+x", labels.get(setting), Some(hint))
            .is_none());
    }
    s.keymap = serde_json::from_str(
        r#"{"leader":"none","session.media.view":"<leader>i","prompt.images.view":"none"}"#,
    )
    .unwrap();
    let labels = Labels::new(&s);
    for setting in [
        Setting::ImagePreviews,
        Setting::SessionImages,
        Setting::PasteSummary,
    ] {
        let hint = labels.hint(setting, s.view);
        assert!(
            !hint.contains("Ctrl+X") && !hint.contains("Unbound"),
            "{hint}"
        );
    }
    assert_eq!(s.command_description(&cmd, None), "Browse attachments");
    assert!(s.overlay.is_none() && s.composer.is_empty());
}

#[test]
fn model_favorite_profile_recorder_and_cycle_hints_follow_only_reachable_keys() {
    use super::editor::{Decision, Editor, Page};
    use KeyCode::*;
    let s = state(
        r#"{"keybinds":{
        "model.dialog.favorite":"f3","settings.open":"f6",
        "leader":["f11","ctrl+x"],"model.cycle_favorite":"<leader>n","model.cycle_favorite_reverse":"none"
    }}"#,
    );
    assert_eq!(s.favorite_cycle_keys(), [Some("F11 N".into()), None]);
    let plain = state(r#"{"leader":"none"}"#);
    let rows = plain.keymap.rows(plain.view, false);
    for (key, action) in [
        ("Ctrl+F2", Action::Favorite),
        ("Ctrl+Shift+F2", Action::FavoriteReverse),
    ] {
        assert!(rows
            .iter()
            .any(|(label, name)| label == key && *name == action.label()));
    }
    let mut editor = Editor::new(&s.keymap, s.view, s.session_id);
    for c in "model_favorite_toggle".chars() {
        editor.input(KeyEvent::from(Char(c)), true);
    }
    let enter = KeyEvent::from(Enter);
    editor.input(enter, true);
    let Page::Record {
        modal_keys: Some((keys, note)),
        prefix,
        ..
    } = editor.page()
    else {
        panic!("expected model favorite recorder")
    };
    assert!(prefix.is_empty() && note.contains("model picker"));
    assert_eq!(keys, "Ctrl+F, F2, F3, F4, F6, F7, F10");
    editor.input(KeyEvent::from(F(5)), true);
    assert!(matches!(editor.page(), Page::Find { note: Some(_), .. }));
    editor.input(enter, true);
    editor.input(KeyEvent::from(F(6)), true);
    let Page::Review {
        lines,
        opt_in: false,
        ..
    } = editor.page()
    else {
        panic!("expected model favorite review")
    };
    let review = lines.join(" ");
    assert!(
        review.contains("Only in the model picker")
            && review.contains("F5 refreshes favorites")
            && !review.contains("Takes priority")
    );
    assert!(review.contains("Current · F3") && review.contains("New · F6"));
    assert!(matches!(editor.input(enter, false), Decision::Stay));
    assert!(matches!(editor.input(enter, true), Decision::Save));
    assert!(s
        .keymap
        .rows(s.view, false)
        .iter()
        .any(|(key, label)| key == "F3" && *label == Action::ModelFavorite.label()));
    let disabled = state(
        r#"{"leader":"none","model.cycle_favorite":"<leader>n","model.cycle_favorite_reverse":"f10"}"#,
    );
    assert_eq!(disabled.favorite_cycle_keys(), [None, Some("F10".into())]);
}

#[test]
fn session_pin_profile_recorder_distinguishes_session_operations_from_chats() {
    use super::editor::{Decision, Editor, Page};
    use KeyCode::*;
    let s = state(r#"{"session.pin.toggle":"f7","settings.open":"f6"}"#);
    let mut editor = Editor::new(&s.keymap, s.view, s.session_id);
    for c in Action::SessionPin.id().chars() {
        editor.input(KeyEvent::from(Char(c)), true);
    }
    let enter = KeyEvent::from(Enter);
    editor.input(enter, true);
    let Page::Record {
        modal_keys: Some((keys, note)),
        prefix,
        ..
    } = editor.page()
    else {
        panic!("expected session pin recorder")
    };
    assert!(prefix.is_empty() && note.contains("selected chat in Sessions"));
    assert_eq!(keys, "Ctrl+F, F4, F6, F7, F10");
    editor.input(KeyEvent::from(F(3)), true);
    assert!(matches!(editor.page(), Page::Find { note: Some(_), .. }));
    editor.input(enter, true);
    editor.input(KeyEvent::from(F(6)), true);
    let Page::Review {
        lines,
        opt_in: false,
        ..
    } = editor.page()
    else {
        panic!("expected session pin review")
    };
    let review = lines.join(" ");
    assert!(
        review.contains("Only in Sessions")
            && review.contains("F3 archives or restores")
            && !review.contains("Takes priority")
    );
    assert!(review.contains("Current · F7") && review.contains("New · F6"));
    assert!(matches!(editor.input(enter, false), Decision::Stay));
    assert!(matches!(editor.input(enter, true), Decision::Save));
    assert!(s
        .keymap
        .rows(s.view, false)
        .iter()
        .any(|(key, label)| key == "F7" && *label == Action::SessionPin.label()));
    assert!(s
        .keymap
        .rows(s.view, true)
        .iter()
        .all(|(_, label)| *label != Action::SessionPin.label()));
}

#[test]
fn permission_fullscreen_profile_shows_only_safe_modal_keys_in_the_recorder_and_help() {
    use super::editor::{Decision, Editor, Page};
    use KeyCode::*;
    let mut s = state(r#"{"permission.prompt.fullscreen":"f5","session.thinking.toggle":"f5"}"#);
    let view = s.view;
    s.composer.set_text("never sent");
    assert!(press(&mut s, F(5), NONE).is_empty());
    assert_ne!(view, s.view);
    assert_eq!(s.composer.text(), "never sent");
    let rows = s.keymap.rows(s.view, false);
    assert!(rows
        .iter()
        .any(|(key, action)| key == "F5" && *action == Action::PermissionFullscreen.label()));
    assert!(s
        .keymap
        .rows(s.view, true)
        .iter()
        .all(|(_, action)| *action != Action::PermissionFullscreen.label()));
    let mut editor = Editor::new(&s.keymap, s.view, s.session_id);
    for ch in Action::PermissionFullscreen.id().chars() {
        editor.input(KeyEvent::from(Char(ch)), true);
    }
    let enter = KeyEvent::from(Enter);
    editor.input(enter, true);
    let Page::Record {
        modal_keys: Some((allowed, "Only changes the permission prompt layout.")),
        prefix,
        ..
    } = editor.page()
    else {
        panic!("expected permission shortcut recorder")
    };
    assert!(prefix.is_empty());
    assert_eq!(allowed, "Ctrl+F, F2, F3, F4, F5, F6, F7, F10");
    editor.input(KeyEvent::from(Char('y')), true);
    assert!(matches!(editor.page(), Page::Find { note: Some(_), .. }));
    editor.input(enter, true);
    editor.input(KeyEvent::from(F(6)), true);
    let Page::Review {
        lines,
        opt_in: false,
        ..
    } = editor.page()
    else {
        panic!("expected permission shortcut review")
    };
    let review = lines.join(" ");
    assert!(review.contains("Current · F5") && review.contains("New · F6"));
    assert!(review.contains("leaves the request unanswered"));
    assert!(!review.contains("Takes priority") && !review.contains("Toggle thinking"));
    assert!(matches!(editor.input(enter, false), Decision::Stay));
    assert!(matches!(editor.input(enter, true), Decision::Save));
}

#[test]
fn editor_context_shortcuts_reflect_displaced_disabled_and_active_leaders() {
    use crate::tui::editor_context::Action as Context;
    let mut s = state(
        r#"{"keybinds":{"leader":["f11","ctrl+x"],"prompt.editor_context.clear":"<leader>z","session.list":"<leader>n"}}"#,
    );
    assert_eq!(
        s.editor_context_key(Context::Clear).as_deref(),
        Some("F11 Z")
    );
    assert_eq!(
        s.editor_context_key(Context::Review).as_deref(),
        Some("F11 A")
    );
    assert!(s.editor_context_key(Context::Next).is_none());
    assert!(!s.keymap.retain_help("Ctrl+X A / N / H"));
    let rows = s.keymap.rows(s.view, false);
    assert!(rows
        .iter()
        .any(|(shortcut, label)| *label == "Clear editor context" && shortcut.ends_with(" Z")));
    assert!(!rows
        .iter()
        .any(|(_, label)| *label == "Clear editor selection" || *label == "Next editor selection"));
    s.keymap = serde_json::from_str(
        r#"{"keybinds":{"leader":"none","prompt.editor_context.clear":["<leader>z","f5"]}}"#,
    )
    .unwrap();
    assert_eq!(s.editor_context_key(Context::Clear).as_deref(), Some("F5"));
    assert!(s.editor_context_key(Context::Review).is_none());
    assert!(s.editor_context_key(Context::Next).is_none());
    s.keymap = serde_json::from_str(r#"{"session.list":"<leader>h"}"#).unwrap();
    assert!(s.editor_context_key(Context::Clear).is_none());
    assert!(!s.file_context_hint().contains("clear"));
}

#[test]
fn external_editor_profile_requires_a_live_leader_and_updates_the_guide() {
    use crate::tui::state::TerminalAction;
    use KeyCode::*;
    let mut s = state(r#"{"leader":"f11","prompt.editor":"<leader>z"}"#);
    s.composer.set_text("edit λ");
    assert_eq!(s.key_hint("prompt.editor", "Ctrl+X E"), "F11 Z");
    assert!(!s.keymap.retain_help("Ctrl+X E"));
    assert!(press(&mut s, F(11), NONE).is_empty());
    let page = visible_hint_frame(&mut s);
    assert!(page.contains("Z  editor") && !page.contains("E  editor"));
    assert!(press(&mut s, Char('e'), NONE).is_empty());
    assert!(press(&mut s, F(11), NONE).is_empty());
    assert_eq!(
        press(&mut s, Char('z'), NONE),
        vec![Effect::Terminal(TerminalAction::Editor { slash: false })]
    );
    assert_eq!(s.composer.text(), "edit λ");
    assert!(s.composer.history().is_empty());
    let mut disabled = state(r#"{"prompt.editor":"none"}"#);
    assert_eq!(
        disabled.short_hint("prompt.editor", "Ctrl+X E", "/editor"),
        "/editor"
    );
    assert!(press(&mut disabled, Char('x'), CTRL).is_empty());
    assert!(!visible_hint_frame(&mut disabled).contains("E  editor"));
    assert!(press(&mut disabled, Char('e'), NONE).is_empty());
    assert!(disabled.composer.text().is_empty());
    for invalid in [
        r#"{"prompt.editor":"ctrl+e"}"#,
        r#"{"prompt.editor":"f5"}"#,
        r#"{"prompt.editor":"<leader>enter"}"#,
        r#"{"prompt.editor":"<leader>1"}"#,
        r#"{"prompt.editor":"<leader>z","session.new":"<leader>z"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn external_editor_profile_does_not_act_on_unready_or_hidden_prompts() {
    use KeyCode::*;
    for change in 0..7 {
        let mut s = state(r#"{"prompt.editor":"<leader>z"}"#);
        s.composer.set_text("draft");
        match change {
            0 => s.busy = true,
            1 => s.cancelling = true,
            2 => s.worker_parent = Some(Uuid::new_v4()),
            3 => s.directory_blurred = true,
            4 => s.history_barrier = true,
            5 => {
                s.composer.set_text("/mode");
                s.refresh_completion_overlay();
                assert!(s.overlay.is_completion());
            }
            _ => s.picker_barrier = true,
        }
        let before = s.composer.text();
        assert!(press(&mut s, Char('x'), CTRL).is_empty());
        assert!(!s
            .leader_controls()
            .iter()
            .any(|(_, label)| *label == "editor"));
        assert!(press(&mut s, Char('z'), NONE).is_empty());
        assert_eq!(s.composer.text(), before);
    }
}

#[test]
fn pending_prefix_only_offers_live_suffixes_and_does_not_edit_the_draft() {
    let mut s = state(
        r#"{"leader":"f11","session.list":"<leader>e","session.tab.list":"f3,<leader>z","model.list":"f4","session.queued_prompts":"none"}"#,
    );
    s.composer.set_text("literal Ctrl+X T with Ctrl+X Q");
    assert!(press(&mut s, KeyCode::F(11), Mods::empty()).is_empty());
    assert_eq!(s.leader_controls(), vec![("Z".to_owned(), "tabs")]);
    let page = visible_hint_frame(&mut s);
    assert!(page.contains("F11") && page.contains("Z  tabs") && page.contains("guide"));
    for wrong in ["T  tabs", "M  models", "Q  queue", "E  editor", "F3  tabs"] {
        assert!(!page.contains(wrong), "{wrong}");
    }
    assert_eq!(
        s.short_hint("session.queued_prompts", "Ctrl+X Q", "/queue"),
        "/queue"
    );
    assert_eq!(s.live_tab_key(11), "F3");
    assert_eq!(s.composer.text(), "literal Ctrl+X T with Ctrl+X Q");
    assert_eq!(
        press(&mut s, KeyCode::Char('e'), Mods::empty()),
        vec![Effect::OpenSessions]
    );
}

#[test]
fn changing_one_digit_or_group_member_never_keeps_a_phantom_range() {
    let mut s = state(
        r#"{"leader":"f11","session.list":"<leader>1","session.new":"<leader>r","prompt.skills":"<leader>h","session.tab.select.2":"f4","model.list":"f3"}"#,
    );
    assert_eq!(s.live_tab_key(1), "Ctrl+1");
    assert_eq!(s.live_tab_key(2), "F11 2");
    s.view.leader_pins = true;
    assert_eq!(s.live_tab_key(2), "F4");
    assert_eq!(s.live_tab_key(10), "F11 0");
    assert_eq!(s.live_tab_key(11), "F11 T");
    let rows = s.keymap.rows(s.view, true);
    assert!(rows.contains(&("F11 P".into(), "Browse projects")));
    assert!(rows.contains(&("F11 A".into(), "Review editor selection")));
    assert!(!rows
        .iter()
        .any(|(_, label)| matches!(*label, "Reload workspace" | "Clear editor selection")));
    assert!(!s.keymap.retain_help("Ctrl+X T / 1…0"));
    assert_eq!(
        s.keymap.help_group("F3 then Ctrl+K", "Edit keys").0,
        "Settings · Ctrl+K"
    );
    s.open_help();
    let page = visible_hint_frame(&mut s);
    for wrong in [
        "F3 then Ctrl+K",
        "P / W / R",
        "A / N / H",
        "T / 1…0",
        "Ctrl+1…0",
    ] {
        assert!(!page.contains(wrong), "{wrong}");
    }
    assert!(page.contains("F11 R") && page.contains("F11 H"));
}

#[test]
fn disabled_leader_never_advertises_dead_chords_or_masks_alternates() {
    let mut s = state(
        r#"{"leader":"none","session.tab.select.1":"<leader>v,f3","session.tab.select.2":"none","session.media.view":"<leader>n","diagnostics.list":"f4","session.list":"none","session.new":"f6"}"#,
    );
    assert_eq!(s.live_tab_key(1), "F3");
    assert_eq!(s.live_tab_key(2), "/tabs");
    assert_eq!(s.live_tab_key(11), "/tabs");
    assert_eq!(
        s.short_hint("session.media.view", "Ctrl+X I", "/media"),
        "/media"
    );
    assert_eq!(
        s.short_hint("diagnostics.list", "Ctrl+X L", "/problems"),
        "F4"
    );
    let screen = visible_hint_frame(&mut s);
    assert!(screen.contains("F6  new"));
    assert!(!screen.contains("Ctrl+N  new") && !screen.contains("Ctrl+L  sessions"));
    s.open_help();
    let page = visible_hint_frame(&mut s);
    assert!(page.contains("Unbound") && page.contains("Shortcut prefix"));
    assert!(
        !page.contains("Unbound shortcuts")
            && !page.contains("Unbound T")
            && !page.contains("Unbound E")
    );
}

#[test]
fn grouped_shortcuts_show_effective_keys_and_unassigned_actions_without_executing_them() {
    let mut s = state(
        r#"{"which-key.toggle":"f5","session.new":"f6","session.list":"none","diff.help":"f6","leader":"f11"}"#,
    );
    s.composer.set_text("LOCAL_DIAGNOSTIC_TEXT");
    assert!(press(&mut s, KeyCode::F(5), Mods::empty()).is_empty());
    assert!(matches!(s.overlay, Overlay::Help));
    let compact = visible_hint_frame(&mut s);
    assert!(compact.contains("All keys") && compact.contains("Compact"));
    assert!(compact.contains("F6   New session") && compact.contains("Custom"));
    for key in [KeyCode::Char('o'), KeyCode::F(6)] {
        assert!(press(&mut s, key, Mods::empty()).is_empty());
        assert!(matches!(s.overlay, Overlay::Help));
    }
    assert!(press(&mut s, KeyCode::Right, Mods::empty()).is_empty());
    let changed = visible_hint_frame(&mut s);
    assert!(
        changed.contains("Changes") && changed.contains("Disabled") && changed.contains("Inactive")
    );
    assert!(changed.contains("Find sessions") && changed.contains("Toggle thinking"));
    assert!(press(&mut s, KeyCode::Char(' '), Mods::empty()).is_empty());
    let details = visible_hint_frame(&mut s);
    assert!(
        details.contains("Details")
            && details.contains("diff.help")
            && details.contains("which-key.toggle")
    );
    assert!(press(&mut s, KeyCode::Left, Mods::empty()).is_empty());
    assert!(press(&mut s, KeyCode::Left, Mods::empty()).is_empty());
    let unassigned = visible_hint_frame(&mut s);
    assert!(
        unassigned.contains("Unbound")
            && unassigned.contains("session.list")
            && !unassigned.contains("session.new")
    );
    assert!(press(&mut s, KeyCode::F(5), Mods::empty()).is_empty());
    assert!(s.overlay.is_none());
    assert_eq!(s.composer.text(), "LOCAL_DIAGNOSTIC_TEXT");
}

#[test]
fn shortcut_groups_preserve_help_position_and_confine_filter_keys_to_the_overlay() {
    let mut s = state(r#"{"session.list":"<leader>z,f6","diff.up":"f5","leader":"f11"}"#);
    s.composer.set_text("PRIVATE_DRAFT");
    s.open_help();
    s.help_scroll.offset = 4;
    assert!(press(&mut s, KeyCode::Tab, Mods::empty()).is_empty());
    assert_eq!(s.help_scroll.offset, 0);
    for _ in 0..2 {
        assert!(press(&mut s, KeyCode::Right, Mods::empty()).is_empty());
    }
    let prefix = visible_hint_frame(&mut s);
    assert!(
        prefix.contains("Prefix") && prefix.contains("F11 Z") && prefix.contains("Find sessions")
    );
    assert!(!prefix.contains("F6") && !prefix.contains("README online"));
    assert!(press(&mut s, KeyCode::Char('/'), Mods::empty()).is_empty());
    for ch in "session.list".chars() {
        assert!(press(&mut s, KeyCode::Char(ch), Mods::empty()).is_empty());
    }
    assert!(press(&mut s, KeyCode::Tab, Mods::empty()).is_empty());
    assert!(press(&mut s, KeyCode::Left, Mods::empty()).is_empty());
    let filtered = visible_hint_frame(&mut s);
    assert!(
        filtered.contains("Find help")
            && filtered.contains("Find sessions")
            && filtered.contains(" · session.list")
    );
    assert!(!filtered.contains("README online") && !filtered.contains("Next tab"));
    assert!(press(&mut s, KeyCode::Esc, Mods::empty()).is_empty());
    assert!(visible_hint_frame(&mut s).contains("Prefix"));
    assert!(press(&mut s, KeyCode::Tab, Mods::empty()).is_empty());
    assert_eq!(s.help_scroll.offset, 4);
    assert!(s.help_scroll.browser.is_none());
    assert!(press(&mut s, KeyCode::Esc, Mods::empty()).is_empty());
    assert_eq!(s.composer.text(), "PRIVATE_DRAFT");
    assert!(s.overlay.is_none());
}

#[test]
fn shortcut_groups_handle_narrow_terminals_paging_and_repeated_keys() {
    let mut s = state("{}");
    s.open_help();
    press(&mut s, KeyCode::Tab, Mods::empty());
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(36, 11)).unwrap();
    let draw = |term: &mut ratatui::Terminal<_>, s: &mut AppState| {
        term.draw(|frame| render::draw_interactive(frame, s))
            .unwrap();
    };
    draw(&mut terminal, &mut s);
    assert!(s.help_scroll.max > 10);
    let first = s.help_scroll.page;
    press(&mut s, KeyCode::PageDown, Mods::empty());
    assert_eq!(s.help_scroll.offset, first);
    press(&mut s, KeyCode::End, Mods::empty());
    draw(&mut terminal, &mut s);
    assert_eq!(s.help_scroll.offset, s.help_scroll.max);
    press(&mut s, KeyCode::Home, Mods::empty());
    assert_eq!(s.help_scroll.offset, 0);
    let repeated = KeyEvent::new_with_kind(KeyCode::Tab, Mods::empty(), KeyEventKind::Repeat);
    assert!(s.handle_key(repeated, Instant::now()).is_empty());
    assert!(s.help_scroll.browser.is_some());
    let mut groups = std::collections::BTreeSet::new();
    for _ in 0..9 {
        let group = s.help_scroll.browser.unwrap();
        groups.insert(group.label());
        assert!(press(&mut s, KeyCode::Right, Mods::empty()).is_empty());
        draw(&mut terminal, &mut s);
    }
    assert_eq!(groups.len(), 9);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "All keys");
    assert!(s.composer.is_empty());
}

#[test]
fn workspace_reload_key_reuses_idle_checks_and_releases_the_old_leader_binding() {
    use crate::tui::workspace::WorkspaceAction;
    let mut s = state(r#"{"keybinds":{"location.reload":"f4"}}"#);
    let id = s.session_id.unwrap();
    s.composer.set_text("draft with /reload");
    assert_eq!(s.key_hint("location.reload", "Ctrl+X R"), "F4");
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(press(&mut s, KeyCode::Char('r'), NONE).is_empty());
    for (busy, parent) in [(true, None), (false, Some(Uuid::new_v4()))] {
        s.busy = busy;
        s.worker_parent = parent;
        assert!(press(&mut s, KeyCode::F(4), NONE).is_empty());
        assert_eq!(s.composer.text(), "draft with /reload");
    }
    s.busy = false;
    s.worker_parent = None;
    assert_eq!(
        press(&mut s, KeyCode::F(4), NONE),
        [Effect::Workspace {
            session: id,
            action: WorkspaceAction::Reload
        }]
    );
    assert_eq!(s.composer.text(), "draft with /reload");
}

#[test]
fn queued_prompt_bindings_leave_editor_and_diff_defaults_alone_and_explain_the_scope() {
    use editor::{Decision, Editor, Page};
    let mut s = state(r#"{"queued_prompt.undo":"f5","queued_prompt.delete":"f6"}"#);
    assert!(s.keymap.retain_help("Ctrl+U"));
    assert!(s.keymap.retain_help("Ctrl+D"));
    assert_eq!(
        s.keymap
            .help_group("Enter or Ctrl+U in /queue", "Restore draft")
            .0,
        "Enter in /queue"
    );
    s.composer.set_text("ab");
    s.composer.move_left();
    assert!(press(&mut s, KeyCode::Char('d'), CTRL).is_empty());
    assert_eq!(s.composer.text(), "a");
    assert!(matches!(
        press(&mut s, KeyCode::F(5), NONE).as_slice(),
        [Effect::OpenSkills(_)]
    ));
    let s = state(r#"{"input.delete":"ctrl+u","session.new":"ctrl+d"}"#);
    assert_eq!(s.key_hint("queued_prompt.undo", "Ctrl+U"), "Ctrl+U");
    assert_eq!(s.key_hint("queued_prompt.delete", "Ctrl+D"), "Ctrl+D");
    for (id, explanation) in [
        ("queued_prompt.undo", "append"),
        ("queued_prompt.delete", "again after review"),
    ] {
        let mut edit = Editor::new(&s.keymap, s.view, s.session_id);
        for letter in id.chars() {
            edit.input(KeyEvent::from(KeyCode::Char(letter)), true);
        }
        let enter = KeyEvent::from(KeyCode::Enter);
        edit.input(enter, true);
        assert!(matches!(edit.page(),Page::Record{ref prefix,..} if prefix.is_empty()));
        edit.input(KeyEvent::from(KeyCode::F(5)), false);
        assert!(matches!(edit.page(), Page::Record { .. }));
        edit.input(KeyEvent::from(KeyCode::F(5)), true);
        let Page::Review { lines, .. } = edit.page() else {
            panic!("missing queue review")
        };
        let body = lines.join(" ");
        assert!(
            body.contains("Queue only") && body.contains(explanation) && body.contains("F5"),
            "{body}"
        );
        assert!(!body.contains("priority over") && !body.contains("Skills"));
        assert!(matches!(edit.input(enter, false), Decision::Stay));
        assert!(matches!(edit.input(enter, true), Decision::Save));
    }
}

#[test]
fn find_match_keys_have_contextual_review_and_do_not_cut_across_ordinary_input() {
    use super::editor::{Decision, Editor, Page};
    use crate::tui::state::TranscriptEntry;
    let mut s =
        state(r#"{"session.find.next":"ctrl+g","settings.open":"f3","session.tab.next":"tab"}"#);
    let mut editor = Editor::new(&s.keymap, s.view, s.session_id);
    for ch in "session.find.next".chars() {
        editor.input(KeyEvent::from(KeyCode::Char(ch)), true);
    }
    let enter = KeyEvent::from(KeyCode::Enter);
    editor.input(enter, true);
    assert!(matches!(
        editor.page(),
        Page::Record {
            find_hint: Some(_),
            ..
        }
    ));
    editor.input(enter, true);
    let Page::Review {
        lines,
        opt_in: false,
        ..
    } = editor.page()
    else {
        panic!("Find-only review missing")
    };
    let body = lines.join(" ");
    for text in [
        "Current · Ctrl+G",
        "New · Enter",
        "Only in session Find",
        "Tab jumps",
        "Shift+Enter",
    ] {
        assert!(body.contains(text), "{text} {body}");
    }
    assert!(!body.contains("priority over") && !body.contains("steer"));
    assert!(matches!(editor.input(enter, false), Decision::Stay));
    assert!(matches!(editor.input(enter, true), Decision::Save));
    s.keymap = serde_json::from_str(
        r#"{"session.find.next":"enter,ctrl+g","settings.open":"f3","session.tab.next":"tab"}"#,
    )
    .unwrap();
    let rows = s.keymap.rows(s.view, false);
    assert!(rows
        .iter()
        .any(|(keys, title)| keys == "Enter / Ctrl+G" && title.contains("Next match")));
    s.composer.set_text("keep draft");
    s.transcript.push(TranscriptEntry::User {
        text: "word word".to_owned(),
    });
    s.open_navigation(false, "word");
    assert!(visible_hint_frame(&mut s).contains("1/2"));
    let id = s.session_id.take();
    assert!(press(&mut s, KeyCode::Tab, NONE).is_empty());
    assert!(press(&mut s, KeyCode::Char('g'), CTRL).is_empty());
    assert!(s.find_focus.is_none());
    s.session_id = id;
    s.close_overlay();
    s.open_navigation(true, "word");
    assert!(press(&mut s, KeyCode::Char('g'), CTRL).is_empty());
    assert!(matches!(
        s.overlay,
        Overlay::Navigation {
            prompts_only: true,
            ..
        }
    ));
    s.close_overlay();
    assert!(s.picker_barrier);
    assert!(press(&mut s, KeyCode::Tab, NONE).is_empty());
    visible_hint_frame(&mut s);
    assert!(!s.picker_barrier);
    assert!(matches!(
        press(&mut s, KeyCode::Tab, NONE).as_slice(),
        [Effect::Tab {
            action: TabAction::Cycle {
                reverse: false,
                unread: false
            },
            ..
        }]
    ));
    assert!(press(&mut s, KeyCode::F(3), NONE).is_empty());
    assert!(matches!(s.overlay, Overlay::Transcript { selected: 0 }));
    assert_eq!(s.composer.text(), "keep draft");
}

#[test]
fn busy_steer_enter_needs_a_separate_confirmation_and_an_active_host() {
    use super::editor::{Decision, Editor, Page};
    let mut s = state("{}");
    let mut editor = Editor::new(&s.keymap, s.view, s.session_id);
    for ch in "prompt.steer.busy".chars() {
        editor.input(KeyEvent::from(KeyCode::Char(ch)), true);
    }
    let enter = KeyEvent::from(KeyCode::Enter);
    let yes = KeyEvent::new(KeyCode::Char('y'), CTRL);
    editor.input(enter, true);
    assert!(matches!(editor.page(), Page::Record { busy: true, .. }));
    editor.input(enter, true);
    let Page::Review {
        lines,
        opt_in: true,
        ..
    } = editor.page()
    else {
        panic!("expected opt-in")
    };
    let body = lines.join(" ");
    for part in [
        "Current · Unbound",
        "New · Enter",
        "Enter steers this turn",
        "model costs",
    ] {
        assert!(body.contains(part), "{part} {body}");
    }
    assert!(matches!(editor.input(enter, true), Decision::Stay));
    assert!(matches!(editor.input(yes, false), Decision::Stay));
    let mut repeat = yes;
    repeat.kind = KeyEventKind::Repeat;
    assert!(matches!(editor.input(repeat, true), Decision::Stay));
    assert!(matches!(editor.input(yes, true), Decision::Save));
    let keys: Keymap = serde_json::from_str(r#"{"prompt.steer.busy":"enter"}"#).unwrap();
    let rows = keys.rows(s.view, false);
    assert!(rows
        .iter()
        .any(|(key, action)| key == "Enter" && action.contains("Steer an active turn")));
    s.keymap = keys;
    s.busy = true;
    s.turn_finished_seen = false;
    s.followups.begin(s.session_id.unwrap(), 1, false);
    for ch in "unreviewed".chars() {
        assert!(press(&mut s, KeyCode::Char(ch), NONE).is_empty());
    }
    assert!(press(&mut s, KeyCode::Enter, NONE).is_empty());
    assert_eq!(s.composer.text(), "unreviewed");
}

#[test]
fn custom_queue_chords_obey_help_replacement_and_protected_draft_guards() {
    let profile = r#"{"leader":"f11","prompt.queue":"f5,<leader>j"}"#;
    let mut s = state(profile);
    s.busy = true;
    let owner = s.session_id.unwrap();
    s.followups.begin(owner, 7, false);
    assert!(!s.keymap.retain_help("Ctrl+X Enter"));
    assert_eq!(s.key_hint("prompt.queue", "Ctrl+X Enter"), "F5 / F11 J");
    assert!(s
        .keymap
        .rows(s.view, false)
        .contains(&("F5 / F11 J".into(), "Queue prompt during a turn")));
    assert_eq!(s.key_hint("session.queued_prompts", "Ctrl+X Q"), "F11 Q");
    let disabled = state(r#"{"prompt_queue":"none"}"#);
    assert!(disabled.key_hint("prompt.queue", "Ctrl+X Enter").is_empty());
    assert!(!disabled.keymap.retain_help("Ctrl+X Enter"));
    for draft in ["", "    ", "/compact ", "/new", " /agent test"] {
        s.composer.set_text(draft);
        assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
        assert_eq!(s.composer.text(), draft);
    }
    let text = "waiting";
    s.composer.set_text(text);
    for guard in ["review", "clipboard", "worker", "cancelling", "idle"] {
        s.picker_barrier = guard == "review";
        s.clipboard_barrier = guard == "clipboard";
        s.worker_parent = (guard == "worker").then(Uuid::new_v4);
        s.cancelling = guard == "cancelling";
        s.busy = guard != "idle";
        assert!(press(&mut s, KeyCode::F(5), NONE).is_empty(), "{guard}");
        assert!(press(&mut s, KeyCode::F(11), NONE).is_empty());
        assert!(
            press(&mut s, KeyCode::Char('j'), NONE).is_empty(),
            "{guard}"
        );
        assert_eq!(s.composer.text(), text);
    }
    s.busy = true;
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let key = KeyEvent::new_with_kind(KeyCode::F(5), NONE, kind);
        assert!(s.handle_key(key, Instant::now()).is_empty());
    }
    assert!(s.composer.history().is_empty());
    assert!(s.queued().is_none());
    let expected = press(&mut s, KeyCode::Char('q'), CTRL);
    assert!(matches!(&expected[..], [Effect::Queue(_)]));
    assert_eq!(press(&mut s, KeyCode::F(5), NONE), expected);
    assert!(press(&mut s, KeyCode::F(11), NONE).is_empty());
    assert_eq!(press(&mut s, KeyCode::Char('j'), NONE), expected);

    let draft = s.composer.take_accepted_steer(text.into());
    s.composer.restore_steer(draft, true);
    assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
    assert!(press(&mut s, KeyCode::F(11), NONE).is_empty());
    assert!(press(&mut s, KeyCode::Char('j'), NONE).is_empty());
    assert_eq!(s.composer.text(), text);

    let mut s = state(r#"{"prompt.queue":"alt+a"}"#);
    s.busy = true;
    s.followups.begin(s.session_id.unwrap(), 9, false);
    s.composer.set_text("keep ");
    assert!(s
        .handle_platform_key(
            KeyEvent::new(KeyCode::Char('€'), CTRL | Mods::ALT),
            Instant::now(),
            true,
            || panic!("AltGr must stay in the editor")
        )
        .is_empty());
    assert_eq!(s.composer.text(), "keep €");
}

#[test]
fn clear_prompt_leaves_altgr_and_priority_inputs_to_their_original_owner() {
    let mut s = state(r#"{"prompt.clear":"alt+a,f6"}"#);
    s.composer.set_text("typing ");
    let altgr = KeyEvent::new(KeyCode::Char('€'), CTRL | Mods::ALT);
    assert!(s
        .handle_platform_key(altgr, Instant::now(), true, || panic!(
            "AltGr never asks for credentials"
        ))
        .is_empty());
    assert_eq!(s.composer.text(), "typing €");
    let key = KeyCode::F(6);
    for guard in [
        "busy",
        "blur",
        "worker",
        "clipboard",
        "history",
        "review",
        "shell",
    ] {
        s.busy = guard == "busy";
        s.directory_blurred = guard == "blur";
        s.worker_parent = (guard == "worker").then(Uuid::new_v4);
        s.clipboard_barrier = guard == "clipboard";
        s.history_barrier = guard == "history";
        s.picker_barrier = guard == "review";
        s.user_shell = if guard == "shell" {
            UserShell::Editing
        } else {
            UserShell::Off
        };
        assert!(press(&mut s, key, NONE).is_empty(), "{guard}");
        assert_eq!(s.composer.text(), "typing €", "{guard}");
        assert_eq!(s.stash_len(), 0, "{guard}");
    }
}

#[test]
fn prompt_clear_is_opt_in_keeps_interrupts_and_only_checks_credentials_on_use() {
    let mut s = state(r#"{"input_clear":"f5","prompt.stash.pop":"f6"}"#);
    s.composer.set_text("keep these words");
    s.composer.select_drag(3..9, true);
    let now = Instant::now();
    assert!(s
        .handle_key(KeyEvent::new(KeyCode::F(5), NONE), now)
        .is_empty());
    assert_eq!(s.composer.text(), "keep these words");
    assert_eq!(s.stash_len(), 0);
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let event = KeyEvent::new_with_kind(KeyCode::F(5), NONE, kind);
        assert!(s
            .handle_key_with_recall(event, now, || panic!("inert key read credentials"))
            .is_empty());
    }
    assert!(s
        .handle_key_with_recall(KeyEvent::new(KeyCode::F(5), NONE), now, || Err("offline"))
        .is_empty());
    assert_eq!(s.composer.text(), "keep these words");
    assert_eq!(s.stash_len(), 0);
    let mut checks = 0;
    assert!(s
        .handle_key_with_recall(KeyEvent::new(KeyCode::F(5), NONE), now, || {
            checks += 1;
            Ok(Default::default())
        })
        .is_empty());
    assert_eq!(checks, 1);
    assert!(s.composer.is_empty() && s.stash_len() == 1);
    assert!(s.picker_barrier);
    assert!(press(&mut s, KeyCode::Enter, NONE).is_empty());
    visible_hint_frame(&mut s);
    assert!(!s.picker_barrier);
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert_eq!(s.composer.text(), "keep these words");
    assert_eq!(s.composer.selection(), Some(3..9));
    assert!(s.composer.history().is_empty());
    s.composer.deselect();
    assert!(press(&mut s, KeyCode::Char('c'), CTRL).is_empty());
    assert!(s.quit_armed);
    assert_eq!(s.composer.text(), "keep these words");
    assert_eq!(press(&mut s, KeyCode::Char('c'), CTRL), vec![Effect::Quit]);
    s.busy = true;
    assert_eq!(
        press(&mut s, KeyCode::Char('c'), CTRL),
        vec![Effect::CancelTurn]
    );
    assert_eq!(s.stash_len(), 0);
}

#[test]
fn restore_needs_a_painted_frame_before_the_next_submit_or_shortcut() {
    let draft = "wait for the redraw";
    for (keys, code, modifiers) in [
        (r#"{"prompt.stash":"f9"}"#, KeyCode::F(9), Mods::SHIFT),
        (
            r#"{"prompt.stash":"f9","prompt.stash.pop":"f6"}"#,
            KeyCode::F(6),
            NONE,
        ),
    ] {
        let mut s = state(keys);
        s.composer.set_text(draft);
        s.stash_draft();
        assert!(press(&mut s, code, modifiers).is_empty());
        assert_eq!(s.composer.text(), draft);
        for (code, modifiers) in [
            (KeyCode::Enter, NONE),
            (KeyCode::F(8), NONE),
            (KeyCode::Char('s'), CTRL),
            (KeyCode::Char('q'), CTRL),
            (KeyCode::Char('n'), CTRL),
            (KeyCode::F(9), NONE),
        ] {
            assert!(press(&mut s, code, modifiers).is_empty(), "{code:?}");
            assert_eq!(s.composer.text(), draft);
            assert_eq!(s.stash_len(), 0);
            assert!(s.composer.history().is_empty());
        }
        assert!(s.picker_barrier);
        assert!(visible_hint_frame(&mut s).contains(draft));
        assert!(!s.picker_barrier);
        assert_eq!(
            press(&mut s, KeyCode::Enter, NONE),
            vec![Effect::SendPrompt(draft.to_owned())]
        );
    }
    let mut empty = state("{}");
    assert!(press(&mut empty, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert!(!empty.picker_barrier);
    empty.composer.set_text(draft);
    empty.stash_draft();
    empty.composer.set_text("newer");
    assert!(press(&mut empty, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert!(!empty.picker_barrier);
    assert_eq!(empty.composer.text(), "newer");
    assert_eq!(empty.stash_len(), 1);
    empty.composer.clear();
    assert!(press(&mut empty, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert!(press(&mut empty, KeyCode::Enter, NONE).is_empty());
    assert_eq!(empty.composer.text(), draft);
    assert!(empty.picker_barrier);
}

#[test]
fn stash_shortcuts_follow_remaps_disable_and_restore_the_exact_local_draft() {
    let mut s =
        state(r#"{"prompt.stash":"f5","prompt.stash.pop":"<leader>r","prompt.stash.list":"none"}"#);
    let draft = "review 界 later";
    s.composer.set_text(draft);
    s.composer.move_left();
    let cursor = s.composer.cursor();
    for key in [KeyCode::F(9), KeyCode::F(10)] {
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(s.overlay.is_none() && s.stash_len() == 0);
        assert_eq!(s.composer.text(), draft);
    }
    assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
    assert!(s.composer.is_empty() && s.stash_len() == 1);
    assert!(press(&mut s, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert!(s.composer.is_empty() && s.stash_len() == 1);
    assert!(press(&mut s, KeyCode::Char('x'), CTRL).is_empty());
    assert!(press(&mut s, KeyCode::Char('r'), NONE).is_empty());
    assert_eq!(s.composer.text(), draft);
    assert_eq!(s.composer.cursor(), cursor);
    assert!(s.stash_len() == 0 && s.composer.history().is_empty());
    assert!(!s.keymap.stash_on_f9());
    assert_eq!(s.key_hint("prompt.stash", "F9"), "F5");
    assert_eq!(s.key_hint("prompt.stash.pop", "Shift+F9"), "Ctrl+X R");
    assert!(s.key_hint("prompt.stash.list", "F10").is_empty());
    let rows = s.keymap.rows(s.view, false);
    assert!(rows.contains(&("F5".into(), "Stash prompt")));
    assert!(rows.contains(&("Ctrl+X R".into(), "Restore latest stashed prompt")));
    assert!(!s.keymap.retain_help("F9 / Shift+F9 / F10"));
}

#[test]
fn disabled_stash_strokes_and_private_states_cannot_consume_drafts() {
    let mut s = state(r#"{"keybinds":{"prompt.stash":false,"prompt_stash_pop":"none"}}"#);
    s.composer.set_text("unsent");
    assert!(press(&mut s, KeyCode::F(9), NONE).is_empty());
    assert_eq!(s.composer.text(), "unsent");
    assert_eq!(s.stash_len(), 0);
    s.stash_draft();
    assert!(press(&mut s, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert!(s.composer.is_empty() && s.stash_len() == 1);
    s.keymap = serde_json::from_str(r#"{"prompt.stash":"f5","prompt.stash.pop":"f6"}"#).unwrap();
    for guard in ["picker", "clipboard", "shell", "worker"] {
        s.picker_barrier = guard == "picker";
        s.clipboard_barrier = guard == "clipboard";
        s.user_shell = if guard == "shell" {
            UserShell::Editing
        } else {
            UserShell::Off
        };
        s.worker_parent = (guard == "worker").then(Uuid::new_v4);
        assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
        assert!(s.composer.is_empty() && s.stash_len() == 1, "{guard}");
        s.composer.set_text("do not stash");
        assert!(press(&mut s, KeyCode::F(5), NONE).is_empty());
        assert_eq!(s.composer.text(), "do not stash", "{guard}");
        assert_eq!(s.stash_len(), 1);
        s.composer.clear();
    }
    s.worker_parent = None;
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert_eq!(s.composer.text(), "unsent");
    assert_eq!(s.stash_len(), 0);
}

#[test]
fn function_key_toggles_leave_queue_stash_restore_and_other_modifiers_protected() {
    let mut s = state(
        r#"{"app.toggle.paste_summary":"f8","terminal.title.toggle":"f9","opencode.settings":"f10"}"#,
    );
    assert_eq!(
        s.keymap.help_group("Ctrl+Q or F8 / Ctrl+K", "queue").0,
        "Ctrl+Q / Ctrl+K"
    );
    assert_eq!(
        s.keymap.help_group("F9 / Shift+F9 / F10", "drafts").0,
        "Shift+F9"
    );
    for forbidden in [
        r#"{"session.new":"f8"}"#,
        r#"{"session.new":"f9"}"#,
        r#"{"app.toggle.diffwrap":"shift+f9"}"#,
        r#"{"app.toggle.animations":"alt+f8"}"#,
        r#"{"app.toggle.file_context":"<leader>f9"}"#,
        r#"{"terminal.title.toggle":"f12"}"#,
        r#"{"opencode.settings":"f1"}"#,
        r#"{"location.reload":"f8"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(forbidden).is_err(),
            "{forbidden}"
        );
    }
    s.composer.set_text("keep draft");
    s.busy = true;
    let view = s.view;
    assert!(press(&mut s, KeyCode::F(8), NONE).is_empty());
    assert_ne!(s.view.paste_summary, view.paste_summary);
    assert_eq!(s.composer.text(), "keep draft");
    assert!(matches!(
        press(&mut s, KeyCode::Char('q'), CTRL).as_slice(),
        [Effect::Queue(_)]
    ));
    s.busy = false;
    assert!(press(&mut s, KeyCode::F(9), NONE).is_empty());
    assert_ne!(s.view.terminal_title, view.terminal_title);
    assert_eq!(s.stash_len(), 0);
    assert_eq!(s.composer.text(), "keep draft");
    s.stash_draft();
    assert_eq!(s.stash_len(), 1);
    assert!(s.composer.is_empty());
    assert!(press(&mut s, KeyCode::F(9), Mods::SHIFT).is_empty());
    assert_eq!(s.stash_len(), 0);
    assert_eq!(s.composer.text(), "keep draft");
    let defaults = Keymap::default();
    assert!(defaults.queue_on_f8() && defaults.stash_on_f9());
}

#[test]
fn empty_enter_review_needs_fresh_opt_in_even_with_typed_steering_enabled() {
    use super::editor::{Decision, Editor, Page};
    let state = state(r#"{"prompt.steer.busy":"enter"}"#);
    let mut editor = Editor::new(&state.keymap, state.view, state.session_id);
    for ch in "prompt.steer.queued".chars() {
        editor.input(KeyEvent::from(KeyCode::Char(ch)), true);
    }
    let enter = KeyEvent::from(KeyCode::Enter);
    let yes = KeyEvent::new(KeyCode::Char('y'), CTRL);
    editor.input(enter, true);
    assert!(matches!(editor.page(), Page::Record { busy: true, .. }));
    editor.input(enter, true);
    let Page::Review {
        lines,
        opt_in: true,
        ..
    } = editor.page()
    else {
        panic!("expected opt-in")
    };
    let body = lines.join(" ");
    for s in [
        "empty draft",
        "Enter steers queued",
        "full text",
        "model costs",
    ] {
        assert!(body.contains(s), "{body}");
    }
    let mut repeat = yes;
    repeat.kind = KeyEventKind::Repeat;
    for (key, painted) in [(enter, true), (yes, false), (repeat, true)] {
        assert!(matches!(editor.input(key, painted), Decision::Stay));
    }
    assert!(matches!(editor.input(yes, true), Decision::Save));
}

#[test]
fn key_browser_profiles_stay_local_to_read_only_help_and_round_trip() {
    let raw = r#"{"keybinds":{
        "which-key.group.next":"f6",
        "which-key.group.previous":"none",
        "which-key.layout.toggle":"f7",
        "which-key.pending.toggle":"ctrl+alt+shift+p",
        "session.new":"f6"
    }}"#;
    let mut s = state(raw);
    s.composer.set_text("never execute");
    for action in Action::ALL.iter().filter(|a| a.browser_keys().is_some()) {
        for stroke in s.keymap.active(*action) {
            let token = stroke.config_token().unwrap();
            assert_eq!(action.parse(&token).unwrap(), [stroke]);
            assert_eq!(
                s.keymap
                    .revised(*action, Some(&[stroke]))
                    .unwrap()
                    .active(*action),
                [stroke]
            );
        }
    }
    for invalid in [
        r#"{"which-key.layout.toggle":"a"}"#,
        r#"{"which-key.layout.toggle":"<leader>k"}"#,
        r#"{"which-key.layout.toggle":"ctrl+c"}"#,
        r#"{"which-key.group.next":"f6","which-key.layout.toggle":"f6"}"#,
        r#"{"which-key.toggle":"f6","which-key.layout.toggle":"f6"}"#,
        r#"{"which-key.layout.toggle":"ctrl+alt+o"}"#,
        r#"{"session.new":"ctrl+alt+n"}"#,
        r#"{"diff.up":"ctrl+alt+up"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
    s.open_help();
    let alt = CTRL | Mods::ALT;
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert!(s.help_scroll.browser.is_none());
    press(&mut s, KeyCode::Tab, NONE);
    assert!(press(&mut s, KeyCode::F(6), NONE).is_empty());
    assert!(visible_hint_frame(&mut s).contains("Changes"));
    press(&mut s, KeyCode::Left, alt);
    press(&mut s, KeyCode::Right, alt);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "Changes");
    press(&mut s, KeyCode::F(7), NONE);
    let details = visible_hint_frame(&mut s);
    assert!(details.contains("Details") && details.contains("which-key.group.next"));
    press(&mut s, KeyCode::Char('/'), NONE);
    press(&mut s, KeyCode::F(6), NONE);
    press(&mut s, KeyCode::F(7), NONE);
    assert!(s.help_filter.is_some());
    press(&mut s, KeyCode::Esc, NONE);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "Changes");
    assert!(s.help_scroll.browser.unwrap().detailed);
    press(&mut s, KeyCode::Esc, NONE);
    assert!(s.overlay.is_none());
    assert_eq!(s.composer.text(), "never execute");
    assert_eq!(
        s.keymap.bound(Stroke::parse("f6").unwrap()),
        Some(Action::New)
    );
}

#[test]
fn key_browser_scoped_navigation_preserves_the_page_and_never_arms_a_leader() {
    let mut s = state("{}");
    let alt = CTRL | Mods::ALT;
    let shifted = alt | Mods::SHIFT;
    s.open_help();
    press(&mut s, KeyCode::Tab, NONE);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut draw = |state: &mut AppState| {
        terminal
            .draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
    };
    draw(&mut s);
    let step = s.help_scroll.page;
    let max = s.help_scroll.max;
    assert!(max > step);
    for (key, target) in [
        (KeyCode::Down, 1),
        (KeyCode::Char('n'), 2),
        (KeyCode::Char('p'), 1),
        (KeyCode::Up, 0),
        (KeyCode::End, max),
        (KeyCode::Home, 0),
        (KeyCode::PageDown, step),
        (KeyCode::PageUp, 0),
        (KeyCode::PageDown, step),
    ] {
        assert!(press(&mut s, key, alt).is_empty());
        assert_eq!(s.help_scroll.offset, target, "{key:?}");
    }
    press(&mut s, KeyCode::Char('p'), shifted);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "Prefix");
    assert!(!s.leader_pending());
    assert_eq!(s.help_scroll.offset, 0);
    draw(&mut s);
    press(&mut s, KeyCode::Char('p'), shifted);
    draw(&mut s);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "All keys");
    assert_eq!(s.help_scroll.offset, step);
    press(&mut s, KeyCode::Char('k'), shifted);
    assert!(s.help_scroll.browser.unwrap().detailed);
    assert_eq!(s.help_scroll.offset, 0);
    press(&mut s, KeyCode::Right, alt);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "Changes");
    press(&mut s, KeyCode::Left, alt);
    assert_eq!(s.help_scroll.browser.unwrap().label(), "All keys");
    assert!(s.composer.is_empty());
    assert!(!s.leader_pending());
}

#[test]
fn browser_brackets_preserve_windows_altgr_text_outside_the_unfiltered_list() {
    let bracket = |state: &mut AppState, key: char, kind, windows| {
        let event = KeyEvent::new_with_kind(KeyCode::Char(key), CTRL | Mods::ALT, kind);
        assert!(state
            .handle_platform_key(event, Instant::now(), windows, || panic!("no secrets"))
            .is_empty());
    };
    for windows in [true, false] {
        let mut s = state("{}");
        s.composer.set_text("unsent");
        s.open_help();
        press(&mut s, KeyCode::Tab, NONE);
        bracket(&mut s, ']', KeyEventKind::Press, windows);
        assert_eq!(s.help_scroll.browser.unwrap().label(), "Changes");
        bracket(&mut s, ']', KeyEventKind::Repeat, windows);
        bracket(&mut s, '[', KeyEventKind::Release, windows);
        assert_eq!(s.help_scroll.browser.unwrap().label(), "Changes");
        bracket(&mut s, '[', KeyEventKind::Press, windows);
        assert_eq!(s.help_scroll.browser.unwrap().label(), "All keys");
        assert_eq!(s.composer.text(), "unsent");
    }
    let mut s = state("{}");
    bracket(&mut s, '[', KeyEventKind::Press, true);
    assert_eq!(s.composer.text(), "[");
    s.open_help();
    press(&mut s, KeyCode::Tab, NONE);
    press(&mut s, KeyCode::Char('/'), NONE);
    bracket(&mut s, ']', KeyEventKind::Press, true);
    assert_eq!(s.help_filter.as_ref().unwrap().query, "]");
    assert_eq!(s.help_scroll.browser.unwrap().label(), "All keys");
    assert_eq!(s.composer.text(), "[");
    for invalid in [
        "ctrl+alt+]\n".to_owned(),
        " ".repeat(50) + "ctrl+alt+[",
        "ctrl+alt+]\u{2002}".to_owned(),
    ] {
        assert!(Action::KeysNext.parse(&invalid).is_none());
    }
}

fn picker_tabs(state: &mut AppState) {
    let ids = (0..15).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    state.overlay = Overlay::Tabs {
        closed: false,
        painted: Some(ids[0]),
        query: "private".to_owned(),
        filter_rejected: false,
        matches: ids,
        selected: 0,
    };
}

fn selected_tab(state: &AppState) -> usize {
    let Overlay::Tabs {
        selected, query, ..
    } = &state.overlay
    else {
        panic!("tabs unexpectedly closed")
    };
    assert_eq!(query, "private");
    *selected
}

#[test]
fn picker_control_steps_keep_session_and_palette_keys_local_to_visible_browsing() {
    use KeyCode::*;
    let mut s = state("{}");
    s.composer.set_text("kept draft");
    let id = s.session_id;
    picker_tabs(&mut s);
    for (key, want) in [('n', 1), ('N', 2), ('p', 1), ('P', 0), ('p', 14)] {
        assert!(press(&mut s, Char(key), CTRL).is_empty());
        assert_eq!(selected_tab(&s), want, "{key}");
        assert!(matches!(s.overlay, Overlay::Tabs { painted: None, .. }));
    }
    assert!(s
        .handle_key(
            KeyEvent::new_with_kind(Char('n'), CTRL, KeyEventKind::Release),
            Instant::now()
        )
        .is_empty());
    assert_eq!(selected_tab(&s), 14);
    assert!(press(&mut s, Enter, NONE).is_empty());
    assert_eq!(s.session_id, id);
    assert_eq!(s.composer.text(), "kept draft");
    s.close_overlay();
    // An unpainted dismissal must not deliver buffered shortcuts to the
    // prompt either. Once it has drawn, Ctrl+P belongs to the palette again.
    assert!(press(&mut s, Char('p'), CTRL).is_empty());
    assert!(s.overlay.is_none());
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 34)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut s))
        .unwrap();
    assert!(press(&mut s, Char('p'), CTRL).is_empty());
    assert!(matches!(s.overlay, Overlay::Palette(_)));
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut s))
        .unwrap();
    assert!(press(&mut s, Char('p'), CTRL).is_empty());
    assert!(s.overlay.is_none());
    s.open_sessions(Vec::new());
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut s))
        .unwrap();
    assert!(matches!(
        press(&mut s, Char('n'), CTRL).as_slice(),
        [Effect::NewSession]
    ));
    assert_eq!(s.composer.text(), "kept draft");
}

#[test]
fn picker_remaps_consume_displaced_keys_and_clear_row_approval_before_navigation() {
    use KeyCode::*;
    let mut s = state(
        r#"{"keybinds":{
        "dialog.select.prev":"alt+k","dialog.select.next":"alt+j",
        "dialog.select.home":"end","dialog.select.end":"home",
        "dialog.select.page_up":"pagedown","dialog.select.page_down":"pageup"
    }}"#,
    );
    picker_tabs(&mut s);
    for (code, mods) in [
        (Char('p'), CTRL),
        (Char('n'), CTRL),
        (Up, NONE),
        (Down, NONE),
    ] {
        assert!(press(&mut s, code, mods).is_empty());
        assert_eq!(selected_tab(&s), 0);
    }
    for (code, mods, expected) in [
        (Char('k'), Mods::ALT, 14),
        (Char('j'), Mods::ALT, 0),
        (Home, NONE, 14),
        (End, NONE, 0),
        (PageUp, NONE, 10),
        (PageDown, NONE, 0),
    ] {
        assert!(press(&mut s, code, mods).is_empty());
        assert_eq!(selected_tab(&s), expected, "{code:?}");
        assert!(matches!(s.overlay, Overlay::Tabs { painted: None, .. }));
    }
    assert!(press(&mut s, Enter, NONE).is_empty());
    assert_eq!(selected_tab(&s), 0);
}

#[test]
fn picker_motion_does_not_own_forms_masks_or_hidden_filters() {
    use KeyCode::*;
    let mut s = state("{}");
    let step = KeyEvent::new(Char('n'), CTRL);
    for overlay in [Overlay::None, Overlay::ConfirmExit, Overlay::Help] {
        s.overlay = overlay;
        assert_eq!(s.picker_navigation(step), Some(step));
    }
    picker_tabs(&mut s);
    s.directory_blurred = true;
    assert_eq!(s.picker_navigation(step), Some(step));
    s.directory_blurred = false;
    let mut repeated = step;
    repeated.kind = KeyEventKind::Repeat;
    let moved = s.picker_navigation(repeated).unwrap();
    assert_eq!(moved.code, Down);
    assert_eq!(moved.kind, KeyEventKind::Repeat);
    for mods in [
        CTRL | Mods::SHIFT,
        CTRL | Mods::ALT,
        Mods::SHIFT,
        Mods::SUPER,
    ] {
        let other = KeyEvent::new(Char('n'), mods);
        assert_eq!(s.picker_navigation(other), Some(other));
    }
    let id = Uuid::new_v4();
    s.present_permission(PermissionRequest {
        id,
        session_id: s.session_id.unwrap(),
        action: PermissionAction::Read,
        target: "note.txt".into(),
        description: None,
    });
    assert_eq!(s.picker_navigation(step), Some(step));
    assert_eq!(s.pending_permission.as_ref().unwrap().request.id, id);
}

#[test]
fn picker_ctrl_n_keeps_the_checkout_form_and_requires_an_explicit_agent_override() {
    use crate::tui::workspace::{WorkspaceList, WorkspaceMenu};
    let step = KeyEvent::new(KeyCode::Char('n'), CTRL);
    for (raw, agent_next) in [
        ("{}", false),
        (r#"{"dialog.select.next":"alt+j"}"#, false),
        (r#"{"keybinds":{"dialog.select.next":"down,ctrl+n"}}"#, true),
    ] {
        let mut s = state(raw);
        s.overlay = Overlay::Agent { selected: 0 };
        assert_eq!(s.keymap.agent_ctrl_n_moves(), agent_next);
        let agent_code = if agent_next { KeyCode::Down } else { step.code };
        assert_eq!(s.picker_navigation(step).unwrap().code, agent_code);
        s.overlay = Overlay::Workspaces(WorkspaceMenu::new(
            s.session_id.unwrap(),
            WorkspaceList::Worktrees,
            vec![],
            "",
            None,
        ));
        assert_eq!(s.picker_navigation(step), Some(step));
        assert!(press(&mut s, step.code, CTRL).is_empty());
        assert!(matches!(s.overlay,Overlay::Workspaces(ref menu) if menu.checkout.is_some()));
    }
}

const FOLDER_USAGE: &str = r#"{"keybinds":{"session.cd":"f6","usage.show":"f7","opencode.status":"f3","stats.show":"f4"}}"#;

#[test]
fn session_cd_only_prepares_the_builtin_on_an_idle_empty_prompt_after_a_fresh_key() {
    use KeyCode::*;
    for guard in [
        "worker",
        "no-owner",
        "busy",
        "cancelling",
        "hidden",
        "blur",
        "picker",
        "replay",
        "draft",
        "clipboard",
        "shell",
        "hidden-command",
        "plain",
    ] {
        let mut s = state(FOLDER_USAGE);
        match guard {
            "worker" => s.worker_parent = Some(Uuid::new_v4()),
            "no-owner" => s.session_id = None,
            "busy" => s.busy = true,
            "cancelling" => s.cancelling = true,
            "hidden" => s.overlay = Overlay::Help,
            "blur" => s.directory_blurred = true,
            "picker" => s.picker_barrier = true,
            "replay" => s.history_barrier = true,
            "draft" => s.composer.set_text("untouched"),
            "clipboard" => s.clipboard_barrier = true,
            "shell" => s.user_shell = UserShell::ChangingDirectory,
            "hidden-command" => s.commands.clear(),
            _ => {}
        }
        let original = s.composer.text();
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(s
                .handle_key(KeyEvent::new_with_kind(F(6), NONE, kind), Instant::now())
                .is_empty());
            assert_eq!(s.composer.text(), original, "{guard}");
        }
        assert!(press(&mut s, F(6), NONE).is_empty(), "{guard}");
        if guard == "plain" {
            assert_eq!(s.composer.text(), "/cd ");
            assert!(s.picker_barrier);
            assert!(press(&mut s, Enter, NONE).is_empty());
            assert_eq!(s.composer.text(), "/cd ");
        } else {
            assert_eq!(s.composer.text(), original, "{guard}");
        }
    }
}

#[test]
fn usage_show_keeps_a_multiline_draft_and_a_parked_recall_both_before_and_during_work() {
    use crate::tui::editor::ProtectedValues;
    use KeyCode::*;
    for busy in [false, true] {
        for recall in [false, true] {
            let mut s = state(FOLDER_USAGE);
            s.composer.record_prompt("the saved question");
            s.composer.set_text("first\nsecond");
            if recall {
                let step = KeyEvent::new(Up, NONE);
                for _ in 0..3 {
                    if s.composer.has_recall_draft() {
                        break;
                    }
                    assert!(s
                        .handle_key_with_recall(step, Instant::now(), || Ok(
                            ProtectedValues::from_values(vec![])
                        ))
                        .is_empty());
                }
                assert!(s.composer.has_recall_draft());
                assert_eq!(s.composer.text(), "the saved question");
                s.picker_barrier = false;
                assert!(press(&mut s, F(6), NONE).is_empty());
            } else {
                assert!(press(&mut s, Left, NONE).is_empty());
            }
            s.busy = busy;
            let before = (s.composer.text(), s.composer.cursor());
            assert!(press(&mut s, F(7), NONE).is_empty());
            assert!(
                matches!(s.overlay, Overlay::UsageHistory(_)),
                "busy={busy}, recall={recall}"
            );
            assert!(press(&mut s, Esc, NONE).is_empty());
            assert!(s.overlay.is_none());
            assert_eq!((s.composer.text(), s.composer.cursor()), before);
            assert_eq!(s.composer.has_recall_draft(), recall);
            s.picker_barrier = false;
            assert_eq!(press(&mut s, F(3), NONE), vec![Effect::ShowStatus]);
        }
    }
}

#[test]
fn folder_and_usage_bindings_preserve_pending_files_and_reject_missing_owners() {
    use KeyCode::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("pending.png");
    image::RgbaImage::from_pixel(2, 1, image::Rgba([2, 37, 80, 255]))
        .save(&path)
        .unwrap();
    let mut s = state(FOLDER_USAGE);
    s.pending_files.append(&path).unwrap();
    let batch = s.pending_files.batch_id();
    fs::remove_file(path).unwrap();
    assert!(press(&mut s, F(6), NONE).is_empty());
    assert!(s.composer.is_empty() && s.overlay.is_none());
    assert!(press(&mut s, F(7), NONE).is_empty());
    assert!(matches!(s.overlay, Overlay::UsageHistory(_)));
    assert!(press(&mut s, Esc, NONE).is_empty());
    assert!(s.has_files());
    assert_eq!(s.pending_files.batch_id(), batch);
    for guard in [
        "owner",
        "worker",
        "picker",
        "commands",
        "cancelling",
        "blur",
    ] {
        let mut t = state(FOLDER_USAGE);
        match guard {
            "owner" => t.session_id = None,
            "worker" => t.worker_parent = Some(Uuid::new_v4()),
            "picker" => t.picker_barrier = true,
            "commands" => t.commands.clear(),
            "cancelling" => t.cancelling = true,
            _ => t.directory_blurred = true,
        }
        assert!(press(&mut t, F(7), NONE).is_empty());
        assert!(t.overlay.is_none(), "{guard}");
    }
}

#[test]
fn activity_profiles_route_the_same_strokes_only_in_the_focused_panel() {
    use Activity::*;
    use KeyCode::*;
    let s = state(
        r#"{"keybinds":{
        "composer.subagent.up":"alt+k","composer.subagent.down":"alt+j",
        "composer.subagent.select":"f6","composer.subagent.interrupt":"f7",
        "composer.shell.up":"down","composer.shell.down":"up",
        "composer.shell.select":"f7","composer.shell.kill":"f6"
    }}"#,
    );
    let m = &s.keymap;
    let plain = |code| KeyEvent::new(code, NONE);
    let stop = KeyEvent::new(Char('d'), CTRL);
    for (activity, up, down, open, review, hint) in [
        (
            Workers,
            KeyEvent::new(Char('k'), Mods::ALT),
            KeyEvent::new(Char('j'), Mods::ALT),
            F(6),
            F(7),
            "Alt+K/Alt+J",
        ),
        (Jobs, plain(Down), plain(Up), F(7), F(6), "Down/Up"),
    ] {
        assert_eq!(activity.event(m, up, true), Some(plain(Up)));
        assert_eq!(activity.event(m, down, true), Some(plain(Down)));
        assert_eq!(activity.event(m, plain(open), true), Some(plain(Enter)));
        assert_eq!(activity.event(m, plain(review), true), Some(stop));
        assert_eq!(activity.event(m, plain(review), false), Some(stop));
        // Native scroll keys in details and output keep their direction.
        for code in [Up, Down, Enter, open] {
            assert_eq!(activity.event(m, plain(code), false), Some(plain(code)));
        }
        assert_eq!(activity.event(m, plain(Enter), true), None);
        assert_eq!(activity.event(m, stop, true), None);
        assert_eq!(activity.event(m, stop, false), None);
        assert_eq!(activity.hints(m).movement, hint);
        let repeat = KeyEvent::new_with_kind(review, NONE, KeyEventKind::Repeat);
        assert_eq!(
            activity.event(m, repeat, true).unwrap().kind,
            KeyEventKind::Repeat
        );
    }
    assert_eq!(Workers.event(m, plain(Down), true), None);
    assert_eq!(Workers.hints(m).stop.as_deref(), Some("F7"));
    assert_eq!(Jobs.hints(m).select.as_deref(), Some("F7"));
    assert_eq!(m.bound(Stroke::pressed(plain(F(6)), false)), None);
    assert_eq!(m.bound(Stroke::pressed(plain(F(7)), false)), None);
    let reviewed = m.revised(Action::WorkerSelect, None).unwrap();
    assert_eq!(Workers.hints(&reviewed).select.as_deref(), Some("Enter"));
    assert_eq!(Jobs.hints(&reviewed).stop.as_deref(), Some("F6"));
}

#[test]
fn activity_binding_validation_protects_review_paging_and_cross_panel_controls() {
    for action in [
        Action::WorkerUp,
        Action::WorkerDown,
        Action::WorkerSelect,
        Action::WorkerStop,
        Action::WorkerActivity,
        Action::JobUp,
        Action::JobDown,
        Action::JobSelect,
        Action::JobStop,
    ] {
        for invalid in [
            "ctrl+y",
            "ctrl+c",
            "ctrl+p",
            "escape",
            "<leader>j",
            "tab",
            "left",
            "right",
            "f5",
            "pageup",
            "o",
            "ctrl+a",
            "t",
            "ctrl+alt+k",
            "shift+enter",
        ] {
            assert!(
                action.parse(invalid).is_none(),
                "{action:?} unexpectedly accepted {invalid}"
            );
        }
        for valid in ["f2", "f3", "f4", "f6", "f7", "f10"] {
            assert!(action.parse(valid).is_some(), "{action:?} rejected {valid}");
        }
        assert_eq!(
            action.parse("ctrl+d").is_some(),
            matches!(action, Action::WorkerStop | Action::JobStop)
        );
        assert_eq!(
            action.parse("enter").is_some(),
            matches!(action, Action::WorkerSelect | Action::JobSelect)
        );
    }
    for prefix in ["composer.subagent", "composer.shell"] {
        let raw = format!(r#"{{"{prefix}.up":"f4","{prefix}.select":"f4"}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err());
    }
    let m = state(
        r#"{"keybinds":{"composer.subagent.up":false,"composer.subagent.down":false,
       "composer.subagent.select":false,"composer.subagent.interrupt":false}}"#,
    )
    .keymap;
    let w = Activity::Workers;
    let h = w.hints(&m);
    assert_eq!(h.movement, "PgUp/PgDn");
    assert!(h.select.is_none() && h.stop.is_none());
    let jobs = Activity::Jobs.hints(&m);
    assert_eq!(jobs.select.as_deref(), Some("Enter"));
    assert_eq!(jobs.stop.as_deref(), Some("Ctrl+D"));
    assert_eq!(jobs.movement, "↑↓");
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Enter] {
        assert_eq!(w.event(&m, KeyEvent::new(code, NONE), true), None);
    }
    assert_eq!(
        w.event(&m, KeyEvent::new(KeyCode::Char('d'), CTRL), true),
        None
    );
}

#[test]
fn worktree_bindings_preserve_contextual_defaults_and_never_translate_a_confirmation() {
    use Action::*;
    use KeyCode::*;
    let map = state(
        r#"{"keybinds":{
        "dialog.worktree.generate":"f6","dialog.move_session.new":"f6",
        "dialog.move_session.move":"f2","dialog.move_session.refresh":"f3",
        "dialog.move_session.delete":"f7"
    }}"#,
    )
    .keymap;
    let plain = |code| KeyEvent::new(code, NONE);
    let ctrl = |ch| KeyEvent::new(Char(ch), CTRL);
    for (action, default, mapped) in [
        (WorktreeNew, ctrl('a'), F(6)),
        (WorktreeMove, ctrl('m'), F(2)),
        (WorktreeRefresh, plain(F(5)), F(3)),
        (WorktreeDelete, ctrl('d'), F(7)),
    ] {
        assert_eq!(map.worktree_key(default), None);
        assert_eq!(map.worktree_key(plain(mapped)), Some(default));
        assert_eq!(
            map.revised(action, None).unwrap().worktree_key(default),
            Some(default)
        );
        let repeated = KeyEvent::new_with_kind(mapped, NONE, KeyEventKind::Repeat);
        assert_eq!(
            map.worktree_key(repeated).unwrap().kind,
            KeyEventKind::Repeat
        );
        for token in [
            "<leader>n",
            "ctrl+n",
            "ctrl+y",
            "delete",
            "enter",
            "tab",
            "esc",
            "ctrl+alt+a",
            "y",
            "up",
            "ctrl+u",
        ] {
            assert!(action.parse(token).is_none(), "{action:?} accepted {token}");
        }
    }
    assert!(map.modal_shortcut(WorktreeGenerate, plain(F(6))));
    assert!(!map.modal_shortcut(WorktreeGenerate, plain(Tab)));
    assert_eq!(map.worktree_key(ctrl('r')), None);
    for code in [Tab, Enter, Char('y'), Esc] {
        assert_eq!(map.worktree_key(plain(code)), Some(plain(code)));
    }
    assert_eq!(map.worktree_key(ctrl('n')), Some(ctrl('n')));
    assert!(map
        .revised(WorktreeNew, Some(&map.active(WorktreeMove)))
        .is_none());
    let exact = map
        .revised(WorktreeMove, Some(&[Stroke::MOVE_REVIEW]))
        .unwrap();
    assert_eq!(exact.modal_hint(WorktreeMove).as_deref(), Some("Ctrl+M"));
    assert_eq!(exact.worktree_key(plain(Enter)), Some(plain(Enter)));
    assert!(Stroke::parse("ctrl+m").is_none());
    assert!(WorktreeNew.parse("ctrl+m").is_none());
    let disabled=state(r#"{"keybinds":{"dialog.worktree.generate":false,"dialog.move_session.delete":false,"dialog.move_session.refresh":false}}"#).keymap;
    assert!(!disabled.modal_shortcut(WorktreeGenerate, plain(Tab)));
    assert!(disabled.modal_hint(WorktreeDelete).is_none());
    for key in [ctrl('d'), ctrl('r'), plain(F(5))] {
        assert_eq!(disabled.worktree_key(key), None);
    }
}

#[test]
fn picker_submit_normalizes_only_fresh_keys_over_the_current_tabs_and_keeps_prompt_enter() {
    let mut s = state(r#"{"dialog.select.submit":"f7,ctrl+enter","dialog.select.next":"alt+j"}"#);
    let f7 = KeyEvent::new(KeyCode::F(7), NONE);
    let ctrl = KeyEvent::new(KeyCode::Enter, CTRL);
    let enter = KeyEvent::new(KeyCode::Enter, NONE);
    assert_eq!(s.picker_submit_key(f7, false), Some(f7));
    assert_eq!(s.picker_submit_key(enter, false), Some(enter));
    picker_tabs(&mut s);
    assert_eq!(s.picker_submit_hint().as_deref(), Some("F7"));
    assert_eq!(s.picker_submit_key(enter, false), None);
    assert_eq!(s.picker_submit_key(f7, true), None);
    assert_eq!(s.picker_submit_key(f7, false), Some(enter));
    assert_eq!(s.picker_submit_key(ctrl, false), Some(enter));
    let repeat = KeyEvent {
        kind: KeyEventKind::Repeat,
        ..f7
    };
    assert_eq!(s.picker_submit_key(repeat, false), None);
    let release = KeyEvent {
        kind: KeyEventKind::Release,
        ..f7
    };
    assert_eq!(s.picker_submit_key(release, false), Some(release));
    s.directory_blurred = true;
    assert_eq!(s.picker_submit_key(f7, false), None);
    s.directory_blurred = false;
    assert_eq!(s.picker_navigation(enter), Some(enter));
    press(&mut s, KeyCode::Char('j'), Mods::ALT);
    assert_eq!(selected_tab(&s), 1);
    assert_eq!(s.picker_submit_key(f7, false), None);
    assert!(s.paging_chats);
    s.keymap = serde_json::from_str(r#"{"dialog.select.submit":"none"}"#).unwrap();
    assert_eq!(s.picker_submit_hint(), None);
    assert_eq!(s.picker_submit_key(enter, false), None);
    s.close_overlay();
    assert_eq!(s.picker_submit_key(enter, false), Some(enter));
}

#[test]
fn session_management_ids_and_legacy_names_keep_palette_fallbacks() {
    for (profile, rename, compact, stats) in [
        ("{}", "/rename", "session.compact", ""),
        (
            r#"{"session.rename":"f7","session.compact":"f5","stats.open":"f6"}"#,
            "F7",
            "F5",
            "F6",
        ),
        (
            r#"{"keybinds":{"session_rename":"f7","session_compact":"f5","stats.show":"f6"}}"#,
            "F7",
            "F5",
            "F6",
        ),
        (
            r#"{"session.rename":"none","session.compact":"none","stats.open":"none"}"#,
            "/rename",
            "session.compact",
            "",
        ),
    ] {
        let mut s = state(profile);
        for (query, hint) in [
            ("session.rename", rename),
            ("session.compact", compact),
            ("stats.open", stats),
            ("stats.show", stats),
        ] {
            s.open_palette();
            s.edit_palette_query(Some(query));
            let Overlay::Palette(menu) = &s.overlay else {
                panic!("Expected palette")
            };
            let row = &menu.rows[menu.selected];
            assert_eq!(row.shortcut_hint(&s), hint, "{query} {profile}");
            if query.starts_with("stats.") {
                assert_eq!(row.title, "Workspace usage statistics");
            }
            s.close_palette();
        }
    }
}

#[test]
fn session_management_shortcuts_consume_blocked_keys_without_opening_a_picker() {
    let mut s =
        state(r#"{"session.rename":"f5","session.compact":"f6","session.compaction.toggle":"f7"}"#);
    let keys = [KeyCode::F(5), KeyCode::F(6), KeyCode::F(7)];
    s.composer.set_text("keep this selection");
    s.composer.select_drag(1..7, true);
    for key in keys {
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let event = KeyEvent::new_with_kind(key, NONE, kind);
            assert!(s.handle_key(event, Instant::now()).is_empty());
            assert!(s.overlay.is_none());
        }
        s.busy = true;
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(s.overlay.is_none());
        s.busy = false;
        s.open_help();
        assert!(press(&mut s, key, NONE).is_empty());
        assert!(matches!(s.overlay, Overlay::Help));
        s.close_overlay();
        s.picker_barrier = true;
        assert!(press(&mut s, key, NONE).is_empty());
        s.picker_barrier = false;
        assert!(s.overlay.is_none());
    }
    let id = Uuid::new_v4();
    s.present_permission(PermissionRequest {
        id,
        session_id: s.session_id.unwrap(),
        action: PermissionAction::Read,
        target: "note.txt".into(),
        description: None,
    });
    for key in keys {
        assert!(press(&mut s, key, NONE).is_empty());
        assert_eq!(s.pending_permission.as_ref().unwrap().request.id, id);
        assert!(s.overlay.is_none());
        assert_eq!(s.composer.text(), "keep this selection");
        assert_eq!(s.composer.selection(), Some(1..7));
    }
}

#[test]
fn worker_activity_binding_is_scoped_to_the_list_and_never_generates_stop_or_confirmation() {
    let map = state(
        r#"{"keybinds":{"composer.subagent.toggle-activity":"f6","composer.shell.select":"f6"}}"#,
    )
    .keymap;
    let list = Activity::Workers;
    let switch = KeyEvent::new(KeyCode::F(6), NONE);
    let physical = KeyEvent::new(KeyCode::Char('a'), CTRL);
    assert_eq!(list.hints(&map).switch_workers.as_deref(), Some("F6"));
    assert_eq!(list.event(&map, switch, true), Some(physical));
    assert_eq!(list.event(&map, switch, false), Some(switch));
    assert_eq!(list.event(&map, physical, true), Some(physical));
    assert_eq!(Activity::Jobs.hints(&map).switch_workers, None);
    assert_eq!(
        Activity::Jobs.event(&map, switch, true),
        Some(KeyEvent::new(KeyCode::Enter, NONE))
    );
    assert!(map.bound(Stroke::pressed(switch, false)).is_none());
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let key = KeyEvent::new_with_kind(KeyCode::F(6), NONE, kind);
        assert_eq!(list.event(&map, key, true).unwrap().kind, kind);
    }
    for setting in [None, Some(&[][..])] {
        let cleared = map.revised(Action::WorkerActivity, setting).unwrap();
        assert_eq!(list.hints(&cleared).switch_workers, None);
        assert_eq!(list.event(&cleared, switch, true), Some(switch));
        assert_eq!(list.event(&cleared, physical, true), Some(physical));
    }
}
