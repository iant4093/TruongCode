use super::*;
use std::fs;
const PROFILE: &str = r#"{"keybinds":{
    "leader":{"name":"x","ctrl":true},
    "session.list":["none",{"key":{"name":"f7"},"event":"press","preventDefault":true,"fallthrough":false},"<leader>j"],
    "opencode.settings":{"name":"f4","meta":true,"shift":true,"hyper":false,"super":false},
    "input.word.forward":{"name":",","meta":true},
    "session.toggle.thinking":false,
    "agent.cycle":[],
    "session.new":["none","none"]
}}"#;

#[test]
fn pip_profile_limits_key_capture_to_scoped_controls_and_round_trips() {
    use crate::tui::media::pip::Control;
    use crossterm::event::{KeyCode, KeyModifiers as Mods};
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "leader":"f11",
        "media.pip.toggle":["<leader>p", {"name":"f5"}],
        "media.pip.expand":"<leader>o",
        "media.pip.close":false
    }}"#,
    )
    .unwrap();
    let keys = map.pip_keys(TranscriptDisplay::default());
    assert!(!keys.complete() && keys.uses_leader());
    assert_eq!(keys.label(Control::Play).as_deref(), Some("F11 P"));
    assert_eq!(keys.label(Control::Expand).as_deref(), Some("F11 O"));
    assert_eq!(keys.label(Control::Close), None);
    assert_eq!(keys.label(Control::Move).as_deref(), Some("Shift+F4"));
    assert!(keys.resolve(KeyEvent::from(KeyCode::F(5)), false) == Some(Control::Play));
    assert!(
        keys.resolve(KeyEvent::new(KeyCode::Char('P'), Mods::SHIFT), true) == Some(Control::Play)
    );
    assert!(keys
        .resolve(KeyEvent::from(KeyCode::Char('p')), false)
        .is_none());
    for action in [Action::PipToggle, Action::PipExpand, Action::PipClose] {
        let saved = map.revised(action, Some(&map.active(action))).unwrap();
        assert_eq!(saved.active(action), map.active(action));
        for stroke in saved.active(action) {
            assert_eq!(saved.bound(stroke), None);
            assert!(!saved.replaced(stroke));
        }
    }
    for invalid in [
        r#"{"media.pip.toggle":"p"}"#,
        r#"{"media.pip.expand":"enter"}"#,
        r#"{"media.pip.close":"<leader>return"}"#,
        r#"{"media.pip.toggle":"ctrl+c"}"#,
        r#"{"media.pip.close":"shift+f4"}"#,
        r#"{"media.pip.close":"f8"}"#,
        r#"{"media.pip.expand":"f11"}"#,
        r#"{"media.pip.toggle":"f5","media.pip.expand":"f5"}"#,
        r#"{"leader":"f5","media.pip.expand":"f5"}"#,
        r#"{"media.pip.toggle":"f5","session.list":"f5"}"#,
        r#"{"media.pip.toggle":"<leader>e","prompt.editor":"<leader>e"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn pip_profile_defaults_yield_to_other_keys_and_block_unreachable_media() {
    use crate::tui::media::pip::Control;
    let mut state = crate::tui::state::AppState::new(".");
    state.view.mouse_capture = false;
    state.keymap =
        serde_json::from_str(r#"{"session.list":"shift+f5","media.pip.close":"shift+f6"}"#)
            .unwrap();
    let keys = state.keymap.pip_keys(state.view);
    assert_eq!(keys.label(Control::Play).as_deref(), Some("Ctrl+⇧+F5"));
    assert_eq!(keys.label(Control::Expand).as_deref(), Some("Ctrl+⇧+F6"));
    assert_eq!(keys.label(Control::Close).as_deref(), Some("Shift+F6"));
    assert!(keys.complete() && !keys.uses_leader());
    assert!(state.pip_allowed());
    for disabled in [
        r#"{"media.pip.close":"none"}"#,
        r#"{"leader":"none","media.pip.close":"<leader>c"}"#,
    ] {
        state.keymap = serde_json::from_str(disabled).unwrap();
        assert!(!state.pip_allowed());
        state.view.mouse_capture = true;
        assert!(state.pip_allowed());
        state.view.mouse_capture = false;
    }
}

#[test]
fn chat_copy_profiles_support_only_explicit_leader_keys_and_known_imports() {
    let plain = Keymap::default();
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "messages_copy":["<leader>y","<leader>z"],
        "session_copy":"<leader>h",
        "session.copy.id":"<leader>i"
    }}"#,
    )
    .unwrap();
    for (alias, id, label) in [
        ("messages_copy", "messages.copy", "F11 Y / F11 Z"),
        ("session_copy", "session.copy", "F11 H"),
        ("session.copy.id", "session.copy.id", "F11 I"),
    ] {
        let action = Action::from_id(alias).unwrap();
        assert_eq!(action.id(), id);
        assert_eq!(map.label_for(action, "F11"), label);
        assert!(plain.active(action).is_empty());
        assert!(map
            .revised(action, Some(&[]))
            .unwrap()
            .active(action)
            .is_empty());
        let saved = map
            .1
            .as_ref()
            .unwrap()
            .encoded(Some((action, Some(&[]))))
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(value["keybinds"][alias], "none");
        if alias != id {
            assert!(value["keybinds"].get(id).is_none());
        }
        for key in [
            "y",
            "f5",
            "ctrl+y",
            "<leader>1",
            "<leader>enter",
            "<leader>tab",
            "alt+y",
        ] {
            assert!(action.parse(key).is_none(), "{id} accepted {key}");
        }
    }
    for invalid in [
        r#"{"messages_copy":"<leader>y","messages.copy":"<leader>z"}"#,
        r#"{"session.copy":"<leader>y","session.copy.id":"<leader>y"}"#,
        r#"{"session.copy":"<leader>z","session.list":"<leader>z"}"#,
        r#"{"session.copy.id":"<leader>z","media.pip.toggle":"<leader>z"}"#,
        r#"{"session_copy_id":"<leader>y"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn editor_context_clear_preserves_the_imported_spelling_and_other_actions() {
    let raw = r#"{"keybinds":{"prompt_editor_context_clear":["f5","<leader>z"],"editor_open":"<leader>e"}}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    let action = Action::ClearEditorContext;
    assert_eq!(Action::from_id("prompt_editor_context_clear"), Some(action));
    assert_eq!(action.id(), "prompt.editor_context.clear");
    assert_eq!(map.label_for(action, "F11"), "F5 / F11 Z");
    let saved = map
        .1
        .as_ref()
        .unwrap()
        .encoded(Some((action, Some(&[]))))
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(value["keybinds"]["prompt_editor_context_clear"], "none");
    assert_eq!(value["keybinds"]["editor_open"], "<leader>e");
    assert!(value["keybinds"].get(action.id()).is_none());
    let saved: Keymap = serde_json::from_slice(&saved).unwrap();
    assert!(saved.active(action).is_empty());
    assert_eq!(
        saved
            .revised(action, None)
            .unwrap()
            .label_for(action, "Ctrl+X"),
        "Ctrl+X H"
    );
    for invalid in [
        r#"{"prompt.editor_context.clear":"none","prompt_editor_context_clear":"none"}"#,
        r#"{"prompt.editor_context.clear":"<leader>z","session.list":"<leader>z"}"#,
        r#"{"prompt.editor_context.clear":"h"}"#,
        r#"{"prompt.editor_context.clear":"<leader>enter"}"#,
        r#"{"prompt.editor_context.clear":"ctrl+c"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn external_editor_profile_preserves_opencode_alias_and_rejects_duplicate_routes() {
    let raw = r#"{"keybinds":{"editor_open":["<leader>e","<leader>z"],"session.list":"f4"}}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    assert_eq!(Action::from_id("editor_open"), Some(Action::PromptEditor));
    assert_eq!(map.label_for(Action::PromptEditor, "F11"), "F11 E / F11 Z");
    let z = Stroke::parse("<leader>z").unwrap();
    let saved = map
        .1
        .as_ref()
        .unwrap()
        .encoded(Some((Action::PromptEditor, Some(&[z]))))
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(value["keybinds"]["editor_open"], "<leader>z");
    assert_eq!(value["keybinds"]["session.list"], "f4");
    assert!(value["keybinds"].get("prompt.editor").is_none());
    let saved: Keymap = serde_json::from_slice(&saved).unwrap();
    assert_eq!(saved.active(Action::PromptEditor), [z]);
    for invalid in [
        r#"{"prompt.editor":"none","editor_open":"<leader>e"}"#,
        r#"{"editor_open":"f5"}"#,
        r#"{"keybinds":{"editor_open":{"name":"e","ctrl":true}}}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn autocomplete_profile_accepts_popup_controls_without_binding_the_ordinary_prompt() {
    let raw = r#"{"keybinds":{
        "prompt.autocomplete.prev":["up",{"name":"p","ctrl":true}],
        "prompt.autocomplete.next":"down,ctrl+n",
        "prompt.autocomplete.hide":"escape,f4",
        "prompt.autocomplete.select":"return,f5",
        "prompt.autocomplete.complete":"tab,f6",
        "input.move.up":"up",
        "prompt.history.previous":"up",
        "prompt.steer.busy":"enter",
        "session.find.next":"enter",
        "session.new":"ctrl+n",
        "session.media.view":"f5"
    }}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    for (suffix, keys) in [
        ("prev", "Up / Ctrl+P"),
        ("next", "Down / Ctrl+N"),
        ("hide", "Esc / F4"),
        ("select", "Enter / F5"),
        ("complete", "Tab / F6"),
    ] {
        let action = Action::from_id(&format!("prompt.autocomplete.{suffix}")).unwrap();
        assert!(action.scope() != Scope::Prompt);
        assert_eq!(map.label_for(action, "Ctrl+X"), keys);
        let saved = map.revised(action, Some(&map.active(action))).unwrap();
        assert_eq!(saved.active(action), map.active(action));
    }
    assert_eq!(map.bound(Stroke::PLAIN_ENTER), None);
    assert!(!map.replaced(Stroke::PLAIN_ENTER));
    assert_eq!(map.bound(Stroke::parse("f5").unwrap()), Some(Action::Media));
    assert_eq!(
        map.bound(Stroke::parse("ctrl+n").unwrap()),
        Some(Action::New)
    );
    assert!(map.busy_enter_steers() && map.find_enter_cycles());
    for invalid in [
        r#"{"prompt.autocomplete.next":"enter"}"#,
        r#"{"prompt.autocomplete.select":"tab"}"#,
        r#"{"prompt.autocomplete.complete":"ctrl+p"}"#,
        r#"{"prompt.autocomplete.complete":"ctrl+q"}"#,
        r#"{"prompt.autocomplete.hide":"ctrl+c"}"#,
        r#"{"prompt.autocomplete.prev":"down"}"#,
        r#"{"prompt.autocomplete.prev":"x"}"#,
        r#"{"prompt.autocomplete.prev":"<leader>p"}"#,
        r#"{"prompt.autocomplete.next":"f7","prompt.autocomplete.hide":"f7"}"#,
        r#"{"prompt.autocomplete.next":"f5","leader":"f5"}"#,
        r#"{"prompt.autocomplete.select":"return","input.newline":"return"}"#,
        r#"{"prompt.autocomplete.hide":"escape","session.new":"escape"}"#,
        r#"{"session.list":"ctrl+p"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn prompt_navigation_profile_accepts_history_and_contextual_media_bindings() {
    let raw = r#"{"keybinds":{
        "prompt.history.previous":["up",{"name":"f5"}],
        "prompt.history.next":["down","<leader>n"],
        "prompt.images.view":["<leader>i","f6"],
        "session.media.view":["<leader>i","f7"]
    }}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    for (name, keys) in [
        ("prompt.history.previous", ["up", "f5"]),
        ("prompt.history.next", ["down", "<leader>n"]),
        ("prompt.images.view", ["<leader>i", "f6"]),
        ("session.media.view", ["<leader>i", "f7"]),
    ] {
        let action = Action::from_id(name).unwrap();
        assert_eq!(
            map.active(action),
            keys.map(|key| Stroke::parse(key).unwrap())
        );
    }
    for invalid in [
        r#"{"prompt.history.previous":"down"}"#,
        r#"{"prompt.history.next":"shift+down"}"#,
        r#"{"prompt.images.view":"up"}"#,
        r#"{"prompt.images.view":"ctrl+q"}"#,
        r#"{"prompt.history.previous":"f6","prompt.history.next":"f6"}"#,
        r#"{"prompt.images.view":"f6","prompt.history.next":"f6"}"#,
        r#"{"prompt.images.view":"f6","session.media.view":"f6","session.new":"f6"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn profile_supports_names_alternates_disabling_and_legacy_identifiers() {
    let map: Keymap = serde_json::from_str(PROFILE).unwrap();
    for (token, action) in [
        ("ctrl+x", Action::Leader),
        ("<leader>j", Action::Sessions),
        ("f7", Action::Sessions),
        ("alt+shift+f4", Action::Settings),
        ("alt+comma", Action::NextWord),
    ] {
        assert_eq!(map.bound(Stroke::parse(token).unwrap()), Some(action));
    }
    for action in [Action::Thinking, Action::Agent, Action::New] {
        assert!(map.get(action).unwrap().keys.is_empty());
    }
    for token in ["ctrl+n", "f6", "shift+tab"] {
        assert!(map.replaced(Stroke::parse(token).unwrap()));
    }
}

#[test]
fn queue_recovery_keys_ignore_stolen_aliases_and_missing_native_commands() {
    for (raw, native, queue, next) in [
        (r#"{}"#, false, Some("Ctrl+X Q"), Some("Down")),
        (
            r#"{"leader":"f11","prompt.history.next":"<leader>j"}"#,
            true,
            Some("F11 Q"),
            Some("F11 J"),
        ),
        (
            r#"{"leader":"none","prompt.history.next":"<leader>j"}"#,
            true,
            None,
            Some("Ctrl+Down"),
        ),
        (
            r#"{"session.queued_prompts":"f6"}"#,
            false,
            None,
            Some("Down"),
        ),
        (
            r#"{"session.queued_prompts":"f6,f7","input.undo":"f6"}"#,
            true,
            Some("F7"),
            Some("Down"),
        ),
        (
            r#"{"session.list":"<leader>q","prompt.history.next":"none","session.new":"ctrl+down"}"#,
            true,
            None,
            None,
        ),
    ] {
        let mut state = crate::tui::state::AppState::new(".");
        state.keymap = serde_json::from_str(raw).unwrap();
        assert_eq!(state.queue_review_key(native).as_deref(), queue, "{raw}");
        assert_eq!(state.next_prompt_key().as_deref(), next, "{raw}");
    }
}

#[test]
fn interruption_keys_skip_disabled_shadowed_and_unreachable_bindings() {
    for (raw, leader, undo) in [
        (r#"{"keybinds":{}}"#, Some("Ctrl+X S"), None),
        (r#"{"keybinds":{"leader":"f11"}}"#, Some("F11 S"), None),
        (r#"{"keybinds":{"leader":false}}"#, None, None),
        (
            r#"{"keybinds":{"leader":false,"session.undo":"f5"}}"#,
            None,
            Some("F5"),
        ),
        (
            r#"{"keybinds":{"leader":"f11","session.undo":"<leader>u"}}"#,
            Some("F11 S"),
            Some("F11 U"),
        ),
        (
            r#"{"keybinds":{"session.undo":"f5","input.undo":"f5"}}"#,
            Some("Ctrl+X S"),
            None,
        ),
        (
            r#"{"keybinds":{"session.undo":"<leader>s"}}"#,
            None,
            Some("Ctrl+X S"),
        ),
        (
            r#"{"keybinds":{"session.undo":false}}"#,
            Some("Ctrl+X S"),
            None,
        ),
    ] {
        let mut state = crate::tui::state::AppState::new(".");
        state.session_id = Some(uuid::Uuid::new_v4());
        state.keymap = serde_json::from_str(raw).unwrap();
        let (direct, saved) = state.interruption_keys(true);
        assert_eq!(
            (direct.as_deref(), saved.as_deref()),
            (leader, undo),
            "{raw}"
        );
        assert_eq!(
            state.interruption_keys(false),
            (direct.clone(), None),
            "{raw}"
        );
        state.active_agent = Some("custom".into());
        assert_eq!(state.interruption_keys(true), (direct, None), "{raw}");
    }
}

#[test]
fn session_turn_profile_overrides_prompt_chords_without_stealing_editor_or_queue_actions() {
    let profile = r#"{"keybinds":{
        "session.undo":["<leader>u","f5"],
        "session.redo":"<leader>r",
        "queued_prompt.undo":"f5",
        "input.undo":"f5"
    }}"#;
    let map: Keymap = serde_json::from_str(profile).unwrap();
    let undo = Action::from_id("session.undo").unwrap();
    let redo = Action::from_id("session.redo").unwrap();
    let f5 = KeyEvent::from(crossterm::event::KeyCode::F(5));
    assert_eq!(map.queued_action(f5), Some(Action::QueueUndo));
    assert_eq!(map.bound(Stroke::pressed(f5, false)), Some(Action::Undo));
    for (action, label, original) in [
        (undo, "Ctrl+X U", Action::ReopenTab),
        (redo, "Ctrl+X R", Action::Reload),
    ] {
        assert_eq!(Keymap::default().label_for(action, "Ctrl+X"), "Unbound");
        assert_eq!(map.label_for(action, "Ctrl+X"), label);
        assert!(!map.label_for(original, "Ctrl+X").contains(label));
        let reset = map.revised(action, None).unwrap();
        assert!(reset.label_for(original, "Ctrl+X").contains(label));
    }
    for raw in [
        r#"{"session.undo":"f5","session.redo":"f5"}"#,
        r#"{"session.undo":"<leader>u","session.tab.reopen":"<leader>u"}"#,
        r#"{"session.redo":"enter"}"#,
        r#"{"session.undo":"u"}"#,
        r#"{"session.undo":"ctrl+q"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(raw).is_err(), "{raw}");
    }
}

#[test]
fn queued_prompt_profile_scopes_shortcuts_to_the_picker_and_keeps_legacy_names() {
    let raw = r#"{"keybinds":{
        "queued_prompt.undo":[{"name":"f5"},"alt+j"],
        "queued_prompt_delete":{"name":"e","ctrl":true},
        "session.list":"f5","diff.mark_reviewed":"f5"
    }}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    let undo = Action::from_id("queued_prompt.undo").unwrap();
    let remove = Action::from_id("queued_prompt.delete").unwrap();
    assert_eq!(Action::from_id("queued_prompt_delete"), Some(remove));
    assert_eq!(map.label_for(undo, ""), "F5 / Alt+J");
    assert_eq!(map.label_for(remove, ""), "Ctrl+E");
    let f5 = Stroke::parse("f5").unwrap();
    assert_eq!(map.bound(f5), Some(Action::Sessions));
    assert_eq!(
        map.review_key(KeyEvent::from(crossterm::event::KeyCode::F(5))),
        Action::from_id("diff.mark_reviewed")
    );
    let saved = map
        .1
        .as_ref()
        .unwrap()
        .encoded(Some((remove, Some(&[]))))
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(doc["keybinds"]["queued_prompt_delete"], "none");
    assert!(doc["keybinds"].get("queued_prompt.delete").is_none());
    let map: Keymap = serde_json::from_slice(&saved).unwrap();
    assert!(map.active(remove).is_empty());
    assert_eq!(map.label_for(undo, ""), "F5 / Alt+J");
    for token in [
        "j",
        "shift+j",
        "1",
        "enter",
        "ctrl+enter",
        "delete",
        "tab",
        "up",
        "alt+down",
        "shift+up",
        "backspace",
        "ctrl+c",
        "ctrl+q",
        "ctrl+s",
        "ctrl+v",
        "ctrl+x",
        "ctrl+l",
        "ctrl+alt+j",
        "<leader>j",
        "f8",
        "f9",
        "f12",
    ] {
        for name in [undo.id(), remove.id()] {
            let text = format!(r#"{{"{name}":"{token}"}}"#);
            assert!(serde_json::from_str::<Keymap>(&text).is_err(), "{text}");
        }
    }
    for bad in [
        r#"{"queued_prompt.undo":"f6","queued_prompt.delete":"f6"}"#,
        r#"{"queued_prompt.delete":"ctrl+u","queued_prompt.undo":"ctrl+u"}"#,
        r#"{"queued_prompt.delete":"f5","queued_prompt_delete":"none"}"#,
        r#"{"leader":"f6","queued_prompt.undo":"f6"}"#,
        r#"{"queued_prompt.delete":"alt+k","leader":"alt+k"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn terminal_menu_enter_does_not_become_a_prompt_or_steering_key() {
    let map: Keymap = serde_json::from_str(r#"{"composer.terminal.select":"return"}"#).unwrap();
    let enter = Stroke::PLAIN_ENTER;
    assert_eq!(map.active(Action::TerminalSelect), [enter]);
    assert_eq!(map.bound(enter), None);
    assert!(!map.replaced(enter));
    assert!(!map.busy_enter_steers() && !map.queued_enter_steers());
    assert!(Action::TerminalSelect.scope() == Scope::TerminalMenu);
}

#[test]
fn busy_steer_enter_never_grants_an_ordinary_enter_binding() {
    assert!(Stroke::parse("enter").is_none());
    assert!(Stroke::parse("return").is_none());
    let enter = Stroke::PLAIN_ENTER;
    for action in Action::ALL {
        let scoped = matches!(
            action,
            Action::BusySteer
                | Action::QueuedSteer
                | Action::FindNext
                | Action::AutocompleteSelect
                | Action::WorkerSelect
                | Action::JobSelect
                | Action::TerminalSelect
                | Action::PickerSubmit
        );
        assert_eq!(enter.accepted_by(*action), scoped);
        assert_eq!(action.parse("enter").is_some(), scoped);
        assert!(!scoped || action.scope() != Scope::Prompt);
    }
    for raw in [
        r#"{"prompt.steer.busy":"enter"}"#,
        r#"{"keybinds":{"prompt.steer.busy":"Return","prompt.queue":"<leader>return"}}"#,
    ] {
        let keys: Keymap = serde_json::from_str(raw).unwrap();
        assert!(keys.busy_enter_steers());
        assert_eq!(keys.active(Action::BusySteer), [enter]);
        assert_eq!(keys.bound(enter), None);
        assert!(!keys.replaced(enter));
        assert_eq!(keys.label_for(Action::BusySteer, "F11"), "Enter");
        let reset = keys.revised(Action::BusySteer, None).unwrap();
        assert!(!reset.busy_enter_steers());
        let next = reset.revised(Action::BusySteer, Some(&[enter])).unwrap();
        assert!(next.busy_enter_steers());
        assert_eq!(
            keys.active(Action::QueuePrompt),
            next.active(Action::QueuePrompt)
        );
    }
    for bad in [
        r#"{"prompt.steer.busy":"enter,return"}"#,
        r#"{"prompt.steer.busy":"enter,ctrl+s"}"#,
        r#"{"prompt.steer.busy":"<leader>enter"}"#,
        r#"{"prompt.steer.busy":"shift+enter"}"#,
        r#"{"prompt.steer.busy":"f4"}"#,
        r#"{"prompt.steer.busy":"enter\n"}"#,
        r#"{"prompt.steer.busy":"enter","prompt.steer.busy":"none"}"#,
        r#"{"prompt.steer.busy":"enter","input.newline":"enter"}"#,
        r#"{"prompt.steer.busy":"enter","session.new":"return"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn model_favorite_profile_aliases_and_reset_keep_other_dialogs_independent() {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers as Mods};
    let find = KeyEvent::new(KeyCode::Char('f'), Mods::CONTROL);
    let f6 = KeyEvent::from(KeyCode::F(6));
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "model_favorite_toggle":[{"name":"f6"},"f10"],
        "session.pin.toggle":"f6","permission.prompt.fullscreen":"f6",
        "settings.open":"f6","session.find.next":"f6"
    }}"#,
    )
    .unwrap();
    let action = Action::ModelFavorite;
    assert_eq!(Action::from_id("model_favorite_toggle"), Some(action));
    assert_eq!(map.label_for(action, ""), "F6 / F10");
    assert_eq!(map.model_favorite_hint().as_deref(), Some("F6"));
    assert!(
        map.model_favorite_shortcut(f6)
            && map.model_favorite_shortcut(KeyEvent::from(KeyCode::F(10)))
    );
    assert!(!map.model_favorite_shortcut(find));
    assert!(!map.retain_help("Ctrl+F in Models"));
    assert!(map.session_pin_shortcut(f6) && map.permission_shortcut(f6));
    assert_eq!(
        map.bound(Stroke::pressed(f6, false)),
        Some(Action::Settings)
    );
    assert_eq!(map.find_step(f6), Some(1));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(!map.model_favorite_shortcut(KeyEvent::new_with_kind(f6.code, Mods::NONE, kind)));
    }
    let off = map.revised(action, Some(&[])).unwrap();
    assert!(off.model_favorite_hint().is_none());
    assert!(!off.model_favorite_shortcut(f6) && !off.model_favorite_shortcut(find));
    assert!(off.session_pin_shortcut(f6) && off.permission_shortcut(f6));
    let bytes = off.1.as_ref().unwrap().encoded(None).unwrap();
    assert_eq!(serde_json::from_slice::<Keymap>(&bytes).unwrap(), off);
    let reset = off.revised(action, None).unwrap();
    assert!(reset.model_favorite_shortcut(find) && !reset.model_favorite_shortcut(f6));
    assert!(reset.retain_help("Ctrl+F in Models") && reset.default_find());
    for key in [
        "ctrl+f",
        "f2",
        "f3",
        "f4",
        "f6",
        "f7",
        "f10",
        "ctrl+f,f4",
        "none",
    ] {
        let raw = format!(r#"{{"model.dialog.favorite":"{key}"}}"#);
        let custom: Keymap = serde_json::from_str(&raw).unwrap();
        assert!(
            custom.default_find()
                && custom.permission_shortcut(find)
                && custom.session_pin_shortcut(find)
        );
    }
    for key in [
        "f1",
        "f5",
        "f8",
        "f9",
        "f11",
        "f12",
        "f6,f6",
        "ctrl+f2",
        "shift+f2",
        "alt+f4",
        "ctrl+shift+f",
        "ctrl+a",
        "ctrl+c",
        "ctrl+u",
        "right",
        "left",
        "enter",
        "return",
        "tab",
        "esc",
        "delete",
        "backspace",
        "<leader>m",
        ".",
        "f",
    ] {
        let raw = format!(r#"{{"model.dialog.favorite":"{key}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{key}");
    }
    for raw in [
        r#"{"model.dialog.favorite":"f6","model_favorite_toggle":"f7"}"#,
        r#"{"keybinds":{"model.dialog.favorite":{"key":"f6","event":"release"}}}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(raw).is_err(), "{raw}");
    }
}

#[test]
fn session_pin_profile_aliases_roundtrip_without_stealing_keys_from_other_scopes() {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers as Mods};
    let ctrl_f = KeyEvent::new(KeyCode::Char('f'), Mods::CONTROL);
    let f6 = KeyEvent::from(KeyCode::F(6));
    let action = Action::SessionPin;
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "session_pin_toggle":[{"name":"f6"},"f10"],"permission.prompt.fullscreen":"f6",
        "session.find.next":"f6","settings.open":"f6"
    }}"#,
    )
    .unwrap();
    assert_eq!(Action::from_id("session_pin_toggle"), Some(action));
    assert_eq!(map.label_for(action, ""), "F6 / F10");
    assert_eq!(map.session_pin_hint().as_deref(), Some("F6"));
    assert!(
        map.session_pin_shortcut(f6) && map.session_pin_shortcut(KeyEvent::from(KeyCode::F(10)))
    );
    assert!(!map.session_pin_shortcut(ctrl_f));
    assert!(map.default_find() && map.permission_shortcut(f6));
    assert_eq!(map.find_step(f6), Some(1));
    assert_eq!(
        map.bound(Stroke::pressed(f6, false)),
        Some(Action::Settings)
    );
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        assert!(!map.session_pin_shortcut(KeyEvent::new_with_kind(f6.code, Mods::NONE, kind)));
    }
    assert!(!map.retain_help("Ctrl+F in Sessions"));
    let off = map.revised(action, Some(&[])).unwrap();
    assert!(off.session_pin_hint().is_none());
    assert!(!off.session_pin_shortcut(f6) && !off.session_pin_shortcut(ctrl_f));
    assert!(off.permission_shortcut(f6));
    let bytes = off.1.as_ref().unwrap().encoded(None).unwrap();
    assert_eq!(serde_json::from_slice::<Keymap>(&bytes).unwrap(), off);
    let reset = off.revised(action, None).unwrap();
    assert!(reset.session_pin_shortcut(ctrl_f) && !reset.session_pin_shortcut(f6));
    assert_eq!(reset.session_pin_hint().as_deref(), Some("Ctrl+F"));
    assert!(reset.retain_help("Ctrl+F in Sessions"));
    for key in ["ctrl+f", "f4", "f6", "f7", "f10", "ctrl+f,f7", "none"] {
        let profile = format!(r#"{{"session.pin.toggle":"{key}"}}"#);
        let custom: Keymap = serde_json::from_str(&profile).unwrap();
        assert!(custom.default_find() && custom.permission_shortcut(ctrl_f));
        assert!(
            custom.retain_help("Ctrl+F / Super+F")
                && custom.retain_help("Ctrl+F in a permission prompt")
        );
    }
    for key in [
        "f1",
        "f2",
        "f3",
        "f5",
        "f8",
        "f9",
        "f11",
        "f12",
        "f6,f6",
        "alt+f4",
        "shift+f7",
        "ctrl+f6",
        "ctrl+shift+f",
        "ctrl+a",
        "ctrl+g",
        "ctrl+r",
        "ctrl+u",
        "ctrl+c",
        "ctrl+n",
        "alt+1",
        "<leader>p",
        "p",
        "delete",
        "enter",
        "tab",
        "esc",
        "down",
        "backspace",
    ] {
        let profile = format!(r#"{{"session.pin.toggle":"{key}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&profile).is_err(), "{key}");
    }
    for profile in [
        r#"{"session.pin.toggle":"f6","session_pin_toggle":"f7"}"#,
        r#"{"keybinds":{"session.pin.toggle":{"key":"f7","event":"release"}}}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(profile).is_err(),
            "{profile}"
        );
    }
}

#[test]
fn permission_fullscreen_profile_is_local_to_the_modal_and_round_trips_safely() {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers as Mods};
    let ctrl_f = KeyEvent::new(KeyCode::Char('f'), Mods::CONTROL);
    let f5 = KeyEvent::from(KeyCode::F(5));
    let action = Action::PermissionFullscreen;
    let ordinary = Keymap::default();
    assert_eq!(ordinary.permission_hint().as_deref(), Some("Ctrl+F"));
    assert!(ordinary.permission_shortcut(ctrl_f));
    assert!(ordinary.default_find());
    assert!(ordinary.retain_help("Ctrl+F in a permission prompt"));
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "session.find":"ctrl+f",
        "permission.prompt.fullscreen":[{"name":"f5"},"f10"],
        "settings.open":"f5","session.find.next":"f5"
    }}"#,
    )
    .unwrap();
    assert_eq!(
        map.bound(Stroke::pressed(f5, false)),
        Some(Action::Settings)
    );
    assert_eq!(
        map.bound(Stroke::pressed(ctrl_f, false)),
        Some(Action::Find)
    );
    assert_eq!(map.find_step(f5), Some(1));
    assert_eq!(map.permission_hint().as_deref(), Some("F5"));
    assert!(map.permission_shortcut(f5));
    assert!(map.permission_shortcut(KeyEvent::from(KeyCode::F(10))));
    assert!(!map.permission_shortcut(ctrl_f));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(!map.permission_shortcut(KeyEvent::new_with_kind(KeyCode::F(5), Mods::NONE, kind,)));
    }
    assert_eq!(map.label_for(action, ""), "F5 / F10");
    assert!(!map.retain_help("Ctrl+F in a permission prompt"));
    let disabled = map.revised(action, Some(&[])).unwrap();
    assert!(!disabled.permission_shortcut(ctrl_f) && !disabled.permission_shortcut(f5));
    assert!(disabled.permission_hint().is_none());
    assert_eq!(disabled.find_step(f5), Some(1));
    let bytes = disabled.1.as_ref().unwrap().encoded(None).unwrap();
    assert_eq!(serde_json::from_slice::<Keymap>(&bytes).unwrap(), disabled);
    let reset = disabled.revised(action, None).unwrap();
    assert!(reset.permission_shortcut(ctrl_f) && !reset.permission_shortcut(f5));
    assert_eq!(reset.find_step(f5), Some(1));
    assert!(reset.retain_help("Ctrl+F in a permission prompt"));
    for shortcut in [
        "none",
        "ctrl+f",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f10",
        "f2,ctrl+f",
    ] {
        let raw = format!(r#"{{"permission.prompt.fullscreen":"{shortcut}"}}"#);
        let custom: Keymap = serde_json::from_str(&raw).unwrap();
        assert!(custom.default_find(), "{shortcut}");
        assert!(custom.retain_help("Ctrl+F / Super+F"), "{shortcut}");
    }
    for bad in [
        "y",
        "a",
        "n",
        "s",
        "r",
        "f",
        "ctrl+r",
        "ctrl+y",
        "ctrl+c",
        "ctrl+u",
        "ctrl+alt+f",
        "shift+f5",
        "alt+f4",
        "ctrl+f5",
        "<leader>f",
        "esc",
        "enter",
        "return",
        "backspace",
        "tab",
        "home",
        "down",
        "pageup",
        "f1",
        "f8",
        "f9",
        "f11",
        "f12",
        "f4,f4",
    ] {
        let raw = format!(r#"{{"permission.prompt.fullscreen":"{bad}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{bad}");
    }
    for bad in [
        r#"{"permission.prompt.fullscreen":"f5","permission.prompt.fullscreen":"f6"}"#,
        r#"{"keybinds":{"permission.prompt.fullscreen":{"key":"f5","event":"release"}}}"#,
        r#"{"permission_prompt_fullscreen":"f5"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn find_match_keys_are_reserved_to_search_and_preserve_other_owners_and_profiles() {
    use crossterm::event::{KeyCode, KeyModifiers as Mods};
    let plain = KeyEvent::from(KeyCode::Enter);
    let f3 = KeyEvent::from(KeyCode::F(3));
    let back = KeyEvent::new(KeyCode::F(3), Mods::SHIFT);
    let ordinary = Keymap::default();
    assert_eq!(ordinary.find_step(f3), Some(1));
    assert_eq!(ordinary.find_step(back), Some(-1));
    assert_eq!(ordinary.find_step(plain), None);
    assert!(!ordinary.find_enter_cycles());
    let map:Keymap=serde_json::from_str(r#"{"keybinds":{"session.find.next":["return",{"name":"G","ctrl":true}],"session.find.previous":"f3","settings.open":"f3","prompt.steer.busy":"enter","queued_prompt.undo":"f3"}}"#).unwrap();
    assert_eq!(map.find_step(plain), Some(1));
    assert!(map.find_enter_cycles() && map.busy_enter_steers());
    assert_eq!(map.find_step(f3), Some(-1));
    assert_eq!(map.find_step(back), None);
    assert_eq!(map.queued_action(f3), Some(Action::QueueUndo));
    assert_eq!(
        map.bound(Stroke::pressed(f3, false)),
        Some(Action::Settings)
    );
    assert_eq!(map.bound(Stroke::pressed(plain, false)), None);
    let reset = map.revised(Action::FindNext, None).unwrap();
    assert_eq!(reset.find_step(plain), None);
    assert!(reset.busy_enter_steers());
    assert_eq!(reset.find_step(f3), Some(-1));
    assert!(reset.active(Action::FindNext).is_empty());
    let disabled = reset.revised(Action::FindPrevious, Some(&[])).unwrap();
    assert_eq!(disabled.find_step(f3), Some(1));
    assert_eq!(disabled.find_step(back), None);
    assert_eq!(
        disabled.find_step(KeyEvent::new(KeyCode::Enter, Mods::SHIFT)),
        Some(-1)
    );
    for invalid in [
        r#"{"session.find.previous":"enter"}"#,
        r#"{"session.find.next":"enter,return"}"#,
        r#"{"session.find.next":"enter","session.find.next":"none"}"#,
        r#"{"session.find.next":"<leader>return"}"#,
        r#"{"session.find.next":"shift+enter"}"#,
        r#"{"session.find.next":"f4","session.find.previous":"f4"}"#,
        r#"{"session.find.next":"tab"}"#,
        r#"{"session.find.next":"ctrl+s"}"#,
        r#"{"session.find.next":"f8"}"#,
        r#"{"session.find.next":"ctrl+q"}"#,
        r#"{"session.find.next":"home"}"#,
        r#"{"session.find.previous":"ctrl+alt+g"}"#,
        r#"{"session.find.next":"f11"}"#,
        r#"{"session.find.next":"g"}"#,
        r#"{"session.find.next":"enter","prompt.queue":"enter"}"#,
    ] {
        assert!(
            serde_json::from_str::<Keymap>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn prompt_queue_profile_reserves_leader_return_for_one_action() {
    let raw = r#"{"keybinds":{"prompt_queue":["<leader>return","f6"],"session.list":"f4"}}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    let action = Action::from_id("prompt.queue").unwrap();
    assert_eq!(Action::from_id("prompt_queue"), Some(action));
    let chord = Stroke::parse("<leader>return").unwrap();
    assert_eq!(Keymap::default().active(action), [chord]);
    for alias in ["leader+enter", "<leader>return", "<leader>enter"] {
        assert_eq!(map.bound(Stroke::parse(alias).unwrap()), Some(action));
    }
    assert_eq!(map.label_for(action, "F11"), "F11 Enter / F6");
    let profile = map.1.as_ref().unwrap();
    let saved = profile.encoded(Some((action, Some(&[chord])))).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(value["keybinds"]["prompt_queue"], "<leader>enter");
    assert!(value["keybinds"].get("prompt.queue").is_none());
    assert_eq!(value["keybinds"]["session.list"], "f4");
    let map: Keymap = serde_json::from_slice(&saved).unwrap();
    assert_eq!(map.active(action), [chord]);
    for bad in [
        r#"{"prompt.queue":"return"}"#,
        r#"{"prompt.queue":"enter"}"#,
        r#"{"prompt.queue":"tab"}"#,
        r#"{"prompt.queue":"ctrl+enter"}"#,
        r#"{"prompt_queue":"alt+enter"}"#,
        r#"{"prompt.queue":"shift+enter"}"#,
        r#"{"prompt.queue":"<leader>ctrl+enter"}"#,
        r#"{"input.newline":"<leader>enter"}"#,
        r#"{"session.new":"<leader>return"}"#,
        r#"{"prompt.queue":"<leader>enter,<leader>return"}"#,
        r#"{"prompt.queue":"f6","prompt_queue":"none"}"#,
        r#"{"prompt.queue":"<leader>j","prompt.stash":"<leader>j"}"#,
        r#"{"prompt.queue":"ctrl+q"}"#,
        r#"{"prompt.queue":"ctrl+s"}"#,
        r#"{"prompt.queue":"ctrl+c"}"#,
        r#"{"prompt.queue":"ctrl+alt+a"}"#,
        r#"{"prompt.queue":"f8"}"#,
        r#"{"prompt.queue":"f9"}"#,
        r#"{"keybinds":{"prompt_queue":{"name":"return"}}}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn clear_prompt_aliases_cannot_override_protected_or_stash_shortcuts() {
    let name = Action::from_id("prompt.clear").unwrap();
    assert!(Keymap::default().active(name).is_empty());
    let profile: Keymap =
        serde_json::from_str(r#"{"keybinds":{"input_clear":{"name":"f7"}}}"#).unwrap();
    assert_eq!(profile.label_for(name, "F11"), "F7");
    let disabled = profile.revised(name, Some(&[])).unwrap();
    assert!(disabled.active(name).is_empty());
    for bad in [
        r#"{"prompt.clear":"f9"}"#,
        r#"{"prompt.clear":"shift+f9"}"#,
        r#"{"prompt.clear":"ctrl+c"}"#,
        r#"{"prompt.clear":"ctrl+v"}"#,
        r#"{"prompt.clear":"ctrl+alt+a"}"#,
        r#"{"prompt.clear":"enter"}"#,
        r#"{"input_clear":"a"}"#,
        r#"{"input_clear":"none","prompt.clear":"f3"}"#,
        r#"{"prompt.clear":"f5","prompt.stash":"f5"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn stash_profile_preserves_legacy_names_and_protected_f9_strokes() {
    let raw = r#"{"keybinds":{"prompt_stash":["f9","<leader>o"],"prompt_stash_pop":{"name":"f9","shift":true},"prompt_stash_list":false}}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    assert!(map.stash_on_f9());
    for (name, token) in [
        ("prompt.stash", "f9"),
        ("prompt_stash", "<leader>o"),
        ("prompt.stash.pop", "shift+f9"),
    ] {
        assert_eq!(
            map.bound(Stroke::parse(token).unwrap()),
            Action::from_id(name)
        );
    }
    assert!(map.active(Action::StashList).is_empty());
    let profile = map.1.as_ref().unwrap();
    let bytes = profile
        .encoded(Some((
            Action::RestorePrompt,
            Some(&[Stroke::parse("f6").unwrap()]),
        )))
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["keybinds"]["prompt_stash_pop"], "f6");
    assert!(json["keybinds"].get("prompt.stash.pop").is_none());
    assert_eq!(json["keybinds"]["prompt_stash_list"], false);
    let updated: Keymap = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(updated.label_for(Action::RestorePrompt, "F11"), "F6");
    assert!(updated.replaced(Stroke::parse("shift+f9").unwrap()));
    for bad in [
        r#"{"prompt.stash":"shift+f9"}"#,
        r#"{"prompt.stash.pop":"f9"}"#,
        r#"{"prompt.stash":"f8"}"#,
        r#"{"session.new":"shift+f9"}"#,
        r#"{"prompt.stash":"f9","terminal.title.toggle":"f9"}"#,
        r#"{"prompt.stash":"f5","prompt.stash.pop":"f5"}"#,
        r#"{"prompt.stash":"<leader>?"}"#,
        r#"{"prompt.stash":"ctrl+c"}"#,
        r#"{"prompt.stash.pop":"ctrl+v"}"#,
        r#"{"prompt.stash":"ctrl+p"}"#,
        r#"{"prompt_stash":"none","prompt.stash":"f5"}"#,
        r#"{"keybinds":{"prompt_stash_pop":false,"prompt.stash.pop":"none"}}"#,
        r#"{"prompt.stash.list":"f10","prompt_stash_list":"none"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn unsafe_or_ambiguous_profile_rejects_the_entire_change() {
    for item in [
        r#"true"#,
        r#"null"#,
        r#"[false]"#,
        r#"[["f7"]]"#,
        r#"{"key":["f7"]}"#,
        r#"[["f7","press"]]"#,
        r#"[{"name":"f4"},"f4"]"#,
        r#"["f3","f4","f5","f6","f7"]"#,
        r#"{"name":"p","ctrl":true}"#,
        r#"{"name":"x","ctrl":true,"meta":true}"#,
        r#"{"name":"f4","super":true}"#,
        r#"{"name":"f4","hyper":true}"#,
        r#"{"name":"f7","shift":"false"}"#,
        r#"{"name":"f7","ctrl":null}"#,
        r#"{"name":"f4","name":"f5"}"#,
        r#"{"key":"f7","key":"f5"}"#,
        r#"{"name":"f4","key":"f5"}"#,
        r#"{"name":"ctrl+n"}"#,
        r#"{"name":"f4,f7"}"#,
        r#"{"key":"f7","event":"release"}"#,
        r#"{"key":"f7","preventDefault":false}"#,
        r#"{"key":"f7","fallthrough":true}"#,
        r#"{"key":"f7","command":"session.new"}"#,
        r#"{"key":{"name":"f4","ctrl":true,"ctrl":false}}"#,
    ] {
        let raw = format!(r#"{{"keybinds":{{"session.list":"f2","session.new":{item}}}}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{raw}");
    }
    for raw in [
        r#"{"keybinds":{},"keybinds":{}}"#,
        r#"{"session.list":"f5","keybinds":{}}"#,
        r#"{"keybinds":{},"session.list":"f5"}"#,
        r#"{"keybinds":{"keybinds":{}}}"#,
        r#"{"keybinds":{"session.list":false,"session.list":"f5"}}"#,
        r#"{"keybinds":{"opencode.settings":"f7","settings.open":"f3"}}"#,
        r#"{"keybinds":{"session.new":"f3","session.list":["f3","f5"]}}"#,
        r#"{"keybinds":{"prompt.submit":{"name":"f3"}}}"#,
        r#"{"keybinds":{"leader":"<leader>l"}}"#,
        r#"{"keybinds":{"session.list":"ctrl+l"}}"#,
        r#"{"keybinds":{},"mcp":{"servers":{}}}"#,
        r#"{"session.list":false}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(raw).is_err(), "{raw}");
    }
}

#[test]
fn profile_save_preserves_nested_keys_and_refuses_structural_stale_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let data = dir.path().join("user");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&data).unwrap();
    let path = data.join(FILE);
    fs::write(&path, PROFILE).unwrap();
    let base = Keymap::read(&data, &root).unwrap();
    let next = base
        .revised(Action::Thinking, Some(&[Stroke::parse("f6").unwrap()]))
        .unwrap();
    let changed = PROFILE.replace(r#"{"name":"x","ctrl":true}"#, r#""ctrl+x""#);
    fs::write(&path, &changed).unwrap();
    assert!(next.save_if_current(&base, &data, &root).is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    fs::write(&path, PROFILE).unwrap();
    next.save_if_current(&base, &data, &root).unwrap();
    let mut expected: serde_json::Value = serde_json::from_str(PROFILE).unwrap();
    expected["keybinds"]["session.toggle.thinking"] = serde_json::json!("f6");
    let actual: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(Keymap::read(&data, &root), Some(next.clone()));
    let reset = next.revised(Action::Thinking, None).unwrap();
    reset.save_if_current(&next, &data, &root).unwrap();
    assert_eq!(Keymap::read(&data, &root), Some(reset));
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("session.toggle.thinking"));
    fs::write(root.join(FILE), PROFILE).unwrap();
    assert!(Keymap::read(&root, &root).is_none());
}

#[test]
fn empty_enter_requires_a_distinct_scoped_binding_and_cannot_shadow_draft_or_find() {
    let empty = Stroke::PLAIN_ENTER;
    let initial: Keymap =
        serde_json::from_str(r#"{"prompt.steer.busy":"enter","session.find.next":"enter"}"#)
            .unwrap();
    assert!(!initial.queued_enter_steers());
    let both:Keymap=serde_json::from_str(r#"{"keybinds":{"prompt.steer.busy":"enter","prompt.steer.queued":"return","session.find.next":"enter"}}"#).unwrap();
    assert!(both.busy_enter_steers() && both.queued_enter_steers() && both.find_enter_cycles());
    assert!(initial.enables_enter_steering(&both));
    assert!(!both.enables_enter_steering(&initial));
    assert_eq!(both.bound(empty), None);
    assert!(!both.replaced(empty));
    assert_eq!(both.active(Action::QueuedSteer), [empty]);
    assert_eq!(
        both.active(Action::QueuePrompt),
        initial.active(Action::QueuePrompt)
    );
    let off = both.revised(Action::BusySteer, None).unwrap();
    assert!(!off.busy_enter_steers() && off.queued_enter_steers());
    let reset = both.revised(Action::QueuedSteer, None).unwrap();
    assert!(reset.busy_enter_steers() && reset.find_enter_cycles() && !reset.queued_enter_steers());
    for bad in [
        r#"{"prompt.steer.queued":"enter,ctrl+s"}"#,
        r#"{"prompt.steer.queued":"<leader>enter"}"#,
        r#"{"prompt.steer.queued":"shift+enter"}"#,
        r#"{"prompt.steer.queued":"f5"}"#,
        r#"{"prompt.steer.queued":"enter","prompt.steer.queued":"none"}"#,
        r#"{"prompt.steer.queued":"enter","session.new":"return"}"#,
        r#"{"prompt.steer.queued":"enter","prompt.queue":"enter"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn dialog_select_profile_roundtrips_without_claiming_prompt_or_completion_keys() {
    let raw = r#"{"keybinds":{
      "dialog.select.prev":["up",{"name":"p","ctrl":true}],
      "dialog.select.next":"down,ctrl+n",
      "dialog.select.page_up":"pageup","dialog.select.page_down":"pagedown",
      "dialog.select.home":"home","dialog.select.end":"end",
      "session.new":"ctrl+n","prompt.autocomplete.next":"down,ctrl+n",
      "prompt.autocomplete.prev":"up,ctrl+p"
    }}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    for (suffix, label) in [
        ("next", "Down / Ctrl+N"),
        ("prev", "Up / Ctrl+P"),
        ("home", "Home"),
        ("end", "End"),
        ("page_up", "PageUp"),
        ("page_down", "PageDown"),
    ] {
        let action = Action::from_id(&format!("dialog.select.{suffix}")).unwrap();
        assert!(action.scope() == Scope::Picker);
        assert_eq!(map.label_for(action, "Ctrl+X"), label);
        let saved = map.revised(action, Some(&map.active(action))).unwrap();
        assert_eq!(saved.active(action), map.active(action));
    }
    for bad in [
        "enter",
        "escape",
        "ctrl+c",
        "ctrl+z",
        "ctrl+f",
        "ctrl+v",
        "f2",
        "y",
        "ctrl+alt+j",
        "<leader>n",
        "ctrl+p",
        "ctrl+shift+n",
    ] {
        let raw = format!(r#"{{"dialog.select.next":"{bad}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{bad}");
    }
    for bad in [
        r#"{"dialog.select.next":"alt+j","dialog.select.prev":"alt+j"}"#,
        r#"{"keybinds":{"dialog.select.prev":{"key":"up","event":"release"}}}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(bad).is_err(), "{bad}");
    }
}

#[test]
fn folder_and_per_reply_usage_keys_round_trip_and_remain_distinct_from_workspace_stats() {
    let mut map:Keymap=serde_json::from_str(r#"{"keybinds":{"usage.show":"f7","opencode.status":"f3","session.cd":"<leader>j","stats.show":"f4"}}"#).unwrap();
    for (name, action) in [
        ("usage.show", Action::UsageHistory),
        ("session.cd", Action::ChangeDirectory),
        ("opencode.status", Action::Status),
        ("stats.show", Action::Stats),
    ] {
        assert_eq!(Action::from_id(name), Some(action));
        let assigned = map.active(action);
        assert_eq!(assigned.len(), 1);
        assert_eq!(map.bound(assigned[0]), Some(action));
        map = map.revised(action, Some(&assigned)).unwrap();
        assert_eq!(map.active(action), assigned);
    }
    assert!(serde_json::from_str::<Keymap>(r#"{"session.cd":"f7","usage.show":"f7"}"#).is_err());
    assert!(serde_json::from_str::<Keymap>(r#"{"usage.show":"enter"}"#).is_err());
}

#[test]
fn provider_and_stash_profiles_are_independent_and_keep_other_modal_shortcuts() {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers as Mods};
    let raw = r#"{"keybinds":{"model.dialog.provider":"f6","model.dialog.favorite":"f7","stash.delete":"f6"}}"#;
    let map: Keymap = serde_json::from_str(raw).unwrap();
    let connect = Action::ModelConnect;
    let delete = Action::StashDelete;
    let f6 = KeyEvent::new(KeyCode::F(6), Mods::NONE);
    assert!(!map.model_favorite_shortcut(f6));
    assert!(map.model_favorite_shortcut(KeyEvent::new(KeyCode::F(7), Mods::NONE)));
    for (action, original) in [(connect, 'a'), (delete, 'd')] {
        assert_eq!(map.modal_hint(action).as_deref(), Some("F6"));
        assert!(map.modal_shortcut(action, f6));
        let previous = KeyEvent::new(KeyCode::Char(original), Mods::CONTROL);
        assert!(!map.modal_shortcut(action, previous));
        let disabled = map.revised(action, Some(&[])).unwrap();
        assert!(disabled.modal_hint(action).is_none());
        assert!(!disabled.modal_shortcut(action, previous));
        assert!(!disabled.modal_shortcut(action, f6));
        assert!(disabled
            .revised(action, None)
            .unwrap()
            .modal_shortcut(action, previous));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(!map.modal_shortcut(
                action,
                KeyEvent::new_with_kind(KeyCode::F(6), Mods::NONE, kind)
            ));
        }
        for invalid in [
            "ctrl+f",
            "ctrl+c",
            "ctrl+y",
            "enter",
            "esc",
            "delete",
            "tab",
            "ctrl+u",
            "f5",
            "<leader>a",
            "alt+f6",
            "ctrl+alt+a",
        ] {
            assert!(
                action.parse(invalid).is_none(),
                "{action:?} accepted {invalid}"
            );
        }
    }
    assert!(map
        .revised(connect, Some(&map.active(Action::ModelFavorite)))
        .is_none());
    assert!(serde_json::from_str::<Keymap>(
        r#"{"model.dialog.provider":"f6","model.dialog.favorite":"f6"}"#
    )
    .is_err());
    assert_eq!(map.modal_hint(delete).as_deref(), Some("F6"));
}

#[test]
fn mcp_toggle_profile_roundtrips_space_without_assigning_a_prompt_character() {
    use crossterm::event::{KeyCode as Code, KeyEvent, KeyModifiers as Mods};
    let space = KeyEvent::new(Code::Char(' '), Mods::NONE);
    let action = Action::McpToggle;
    let stock = Keymap::default();
    assert!(stock.modal_shortcut(action, space));
    assert!(stock.unassigned(space));
    assert_eq!(stock.mcp_toggle_hint(false).as_deref(), Some("Space"));
    assert!(stock.mcp_toggle_hint(true).is_none());
    let custom: Keymap = serde_json::from_str(
        r#"{"keybinds":{"dialog.mcp.toggle":["space","f6"],"model.dialog.favorite":"f6"}}"#,
    )
    .unwrap();
    assert_eq!(custom.mcp_toggle_hint(false).as_deref(), Some("Space"));
    assert_eq!(custom.mcp_toggle_hint(true).as_deref(), Some("F6"));
    let disabled = custom.revised(action, Some(&[])).unwrap();
    assert!(disabled.mcp_toggle_hint(false).is_none());
    assert!(!disabled.modal_shortcut(action, space));
    let restored = disabled
        .revised(action, Some(&custom.active(action)))
        .unwrap();
    assert_eq!(restored.active(action), custom.active(action));
    assert!(restored.model_favorite_shortcut(KeyEvent::new(Code::F(6), Mods::NONE)));
    for key in [
        " ",
        "ctrl+y",
        "ctrl+d",
        "ctrl+c",
        "enter",
        "ctrl+u",
        "tab",
        "alt+space",
        "shift+space",
        "f5",
        "escape",
        "<leader>m",
    ] {
        assert!(action.parse(key).is_none(), "accepted {key}");
    }
    assert!(Action::ModelFavorite.parse("space").is_none());
}

#[test]
fn theme_actions_have_independent_unbound_shortcuts_and_reject_collisions() {
    let mut map: Keymap = serde_json::from_str(
        r#"{"keybinds":{"theme.switch":"f7","theme.switch_mode":"f5","theme.mode.lock":"f6"}}"#,
    )
    .unwrap();
    for (name, action) in [
        ("theme.switch", Action::Themes),
        ("theme.switch_mode", Action::ThemeMode),
        ("theme.mode.lock", Action::ThemeLock),
    ] {
        assert_eq!(Action::from_id(name), Some(action));
        assert!(Keymap::default().active(action).is_empty());
        let active = map.active(action);
        assert_eq!(active.len(), 1);
        assert_eq!(map.bound(active[0]), Some(action));
        map = map.revised(action, Some(&active)).unwrap();
        assert_eq!(map.active(action), active);
    }
    for raw in [
        r#"{"theme.switch":"f5","theme.switch_mode":"f5"}"#,
        r#"{"theme.mode.lock":"f12"}"#,
        r#"{"theme.mode.lock":"enter"}"#,
        r#"{"theme.switch_mode":"x"}"#,
    ] {
        assert!(serde_json::from_str::<Keymap>(raw).is_err(), "{raw}");
    }
}

#[test]
fn terminal_menu_keys_are_distinct_from_shell_jobs_and_reject_fixed_actions() {
    let mut map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "composer.terminal.up":"down,j","composer.terminal.down":"up,k",
        "composer.terminal.select":"f7","composer.shell.select":"f7","settings.open":"f7"
    }}"#,
    )
    .unwrap();
    for (id, action, size) in [
        ("composer.terminal.up", Action::TerminalUp, 2),
        ("composer.terminal.down", Action::TerminalDown, 2),
        ("composer.terminal.select", Action::TerminalSelect, 1),
    ] {
        assert_eq!(Action::from_id(id), Some(action));
        let active = map.active(action);
        assert_eq!(active.len(), size);
        map = map.revised(action, Some(&active)).unwrap();
        assert_eq!(map.active(action), active);
    }
    assert_eq!(
        map.bound(Stroke::parse("f7").unwrap()),
        Some(Action::Settings)
    );
    assert!(map.bound(Stroke::parse("j").unwrap()).is_none());
    assert!(serde_json::from_str::<Keymap>(
        r#"{"composer.terminal.select":"f3","composer.terminal.up":"f3"}"#
    )
    .is_err());
    for action in [
        Action::TerminalUp,
        Action::TerminalDown,
        Action::TerminalSelect,
    ] {
        for input in [
            "f2",
            "f12",
            "1",
            "n",
            "x",
            "ctrl+c",
            "<leader>z",
            "esc",
            "shift+f5",
        ] {
            assert!(action.parse(input).is_none(), "{} {input}", action.id());
        }
    }
    assert!(Action::TerminalUp.parse("return").is_none());
    assert!(Action::TerminalSelect.parse("j").is_none());
    assert_eq!(
        Action::TerminalSelect.parse("return").unwrap(),
        [Stroke::PLAIN_ENTER]
    );
}

#[test]
fn picker_submit_profile_roundtrips_and_keeps_list_operations_distinct() {
    let key = Action::PickerSubmit;
    for (raw, label) in [
        (r#"{"dialog.select.submit":"return"}"#, Some("Enter")),
        (
            r#"{"dialog.select.submit":"ctrl+enter,f6"}"#,
            Some("Ctrl+Enter"),
        ),
        (
            r#"{"keybinds":{"dialog.select.submit":["f6","return"],"settings.open":"f6"}}"#,
            Some("F6"),
        ),
        (r#"{"keybinds":{"dialog.select.submit":false}}"#, None),
    ] {
        let map: Keymap = serde_json::from_str(raw).unwrap();
        assert_eq!(map.modal_hint(key).as_deref(), label);
        assert!(key.scope() == Scope::Picker);
        assert_eq!(map.bound(Stroke::PLAIN_ENTER), None);
        assert!(!map.replaced(Stroke::PLAIN_ENTER));
        assert!(!map.busy_enter_steers() && !map.queued_enter_steers());
        let next = map.revised(key, Some(&map.active(key))).unwrap();
        assert_eq!(map.active(key), next.active(key));
        assert_eq!(next.modal_hint(key), map.modal_hint(key));
    }
    for other in [
        "session.pin.toggle",
        "model.dialog.favorite",
        "model.dialog.provider",
        "dialog.move_session.new",
        "dialog.move_session.delete",
    ] {
        for raw in [
            format!(r#"{{"dialog.select.submit":"f6","{other}":"f6"}}"#),
            format!(r#"{{"{other}":"f6","dialog.select.submit":"f6"}}"#),
        ] {
            assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{raw}");
        }
    }
    for value in [
        "escape",
        "tab",
        "space",
        "j",
        "ctrl+n",
        "ctrl+p",
        "ctrl+alt+enter",
        "f2",
        "f3",
        "f5",
        "f8",
        "f9",
        "f12",
        "up",
        "down",
        "delete",
        "<leader>x",
    ] {
        let raw = format!(r#"{{"dialog.select.submit":"{value}"}}"#);
        assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{raw}");
    }
}

#[test]
fn side_thread_layout_and_close_are_local_to_the_modal_and_cannot_consume_text_or_decisions() {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers as Mods};
    let full = Action::AsideFullscreen;
    let close = Action::AsideClose;
    let standard = Keymap::default();
    assert_eq!(standard.modal_hint(full).as_deref(), Some("Ctrl+F"));
    assert_eq!(standard.modal_hint(close), None);
    assert!(standard.retain_help("Ctrl+F in /btw"));
    let map: Keymap = serde_json::from_str(
        r#"{"keybinds":{
        "btw.toggle_fullscreen":[{"name":"f5"},"f10"],"btw.close":"f6",
        "settings.open":"f5","session.find.next":"f6","permission.prompt.fullscreen":"f6"
    }}"#,
    )
    .unwrap();
    let f5 = KeyEvent::from(KeyCode::F(5));
    let f6 = KeyEvent::from(KeyCode::F(6));
    assert_eq!(
        map.bound(Stroke::pressed(f5, false)),
        Some(Action::Settings)
    );
    assert!(map.permission_shortcut(f6));
    assert_eq!(map.find_step(f6), Some(1));
    assert!(map.default_find());
    assert!(!map.retain_help("Ctrl+F in /btw"));
    assert!(!map.modal_shortcut(full, KeyEvent::new(KeyCode::Char('f'), Mods::CONTROL)));
    for (action, key) in [(full, 5), (close, 6), (full, 10)] {
        assert!(map.modal_shortcut(action, KeyEvent::from(KeyCode::F(key))));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(!map.modal_shortcut(
                action,
                KeyEvent::new_with_kind(KeyCode::F(key), Mods::NONE, kind)
            ));
        }
        let disabled = map.revised(action, Some(&[])).unwrap();
        assert!(disabled.modal_hint(action).is_none());
        let bytes = disabled.1.as_ref().unwrap().encoded(None).unwrap();
        assert_eq!(serde_json::from_slice::<Keymap>(&bytes).unwrap(), disabled);
        let reset = disabled.revised(action, None).unwrap();
        assert_eq!(reset.modal_hint(action), standard.modal_hint(action));
    }
    for action in [full, close] {
        for key in [
            "f",
            "s",
            "c",
            "h",
            "ctrl+s",
            "ctrl+d",
            "ctrl+c",
            "ctrl+y",
            "ctrl+l",
            "enter",
            "esc",
            "tab",
            "f8",
            "f9",
            "<leader>f",
        ] {
            let raw = format!(r#"{{"{}":"{key}"}}"#, action.id());
            assert!(serde_json::from_str::<Keymap>(&raw).is_err(), "{raw}");
        }
    }
    assert!(serde_json::from_str::<Keymap>(r#"{"btw.close":"ctrl+f"}"#).is_err());
    assert!(
        serde_json::from_str::<Keymap>(r#"{"btw.close":"f5","btw.toggle_fullscreen":"f5"}"#)
            .is_err()
    );
}
