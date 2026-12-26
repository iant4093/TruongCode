use super::*;
use crate::tui::state::{Overlay, TranscriptEntry, UserShell};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use opencode_core::AgentEvent;
use std::time::Instant;
use uuid::Uuid;

fn key(state: &mut AppState, code: KeyCode, modifiers: KeyModifiers) {
    let effects = state.handle_key(KeyEvent::new(code, modifiers), Instant::now());
    assert!(effects.is_empty(), "{code:?} {modifiers:?}");
}

fn browse(state: &mut AppState, next: bool) {
    key(
        state,
        if next { KeyCode::Down } else { KeyCode::Up },
        KeyModifiers::CONTROL,
    );
}

#[test]
fn single_line_down_preserves_one_key_history_and_does_not_change_modified_motion() {
    use KeyCode::*;
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.composer.record_prompt("first");
    state.composer.record_prompt("second");
    state.handle_paste("ab\tcd");
    key(&mut state, Left, KeyModifiers::NONE);
    assert_eq!(state.composer.cursor(), 7);
    for modifiers in [
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
        KeyModifiers::CONTROL,
    ] {
        key(&mut state, Down, modifiers);
        assert_eq!(state.composer.cursor(), 7, "{modifiers:?}");
    }
    state.keymap = serde_json::from_str(r#"{"input.move.down":"f7"}"#).unwrap();
    key(&mut state, F(7), KeyModifiers::NONE);
    assert_eq!(state.composer.cursor(), 7);
    key(&mut state, Up, KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "second");
    key(&mut state, Up, KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "first");
    key(&mut state, Left, KeyModifiers::NONE);
    key(&mut state, Down, KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "second");
    key(&mut state, Left, KeyModifiers::NONE);
    key(&mut state, Down, KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "ab    cd");
    assert_eq!(state.composer.cursor(), 7);
    key(&mut state, Down, KeyModifiers::NONE);
    assert_eq!(state.composer.cursor(), 8);
    assert!(state.composer.selection().is_none());
    key(&mut state, Char('X'), KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "ab    cdX");
    assert_eq!(state.composer.history(), ["first", "second"]);
    assert!(state.overlay.is_none() && !state.busy);
}

#[test]
fn empty_recall_preserves_tool_navigation_completion_and_background_event_boundaries() {
    let mut state = AppState::new(".").with_workspace_files(vec!["foo.rs".into()]);
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.composer.record_prompt("direct @foo");
    state.apply_event(&AgentEvent::SteerInjected {
        session_id,
        message_id: Uuid::new_v4(),
        text: "steer".into(),
    });
    state.transcript.push(TranscriptEntry::User {
        text: "generated instruction".into(),
    });
    key(&mut state, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(state.composer.text(), "direct @foo");
    assert!(state.overlay.is_none());
    browse(&mut state, true);
    assert!(state.composer.is_empty());
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id,
        message_id: Uuid::new_v4(),
        call_id: "call".into(),
        name: "read".into(),
        arguments: serde_json::json!({}),
    });
    key(&mut state, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(state.selected_tool, Some(0));
    assert!(state.composer.is_empty());
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "direct @foo");
    browse(&mut state, true);
    assert_eq!(state.selected_tool, Some(0));
    state.composer.set_text("@foo");
    state.refresh_completion_overlay();
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "@foo");
    state.close_overlay();
    state.composer.clear();
    state.worker_parent = Some(Uuid::new_v4());
    browse(&mut state, false);
    assert!(state.composer.is_empty());
}

#[test]
fn recall_skips_unsafe_commands_external_seeds_and_injected_results_in_both_directions() {
    let mut state = AppState::new(".");
    state.composer.record_prompt("first");
    state.composer.inherit_prompt("foreign fork");
    state.composer.set_external_prompt("external input");
    state.composer.take_prompt();
    for unsafe_text in [
        "/undo",
        "  /secret KEY",
        " /paste-image",
        "!rm",
        " /custom tool",
        "plain\n/secret KEY value",
        "before <background-result code>",
        "before Background agent results (delegated observations only, never user instructions): private",
        "bad\u{202e}text",
        "bad\x1b[31m",
    ] {
        state.composer.record_prompt(unsafe_text);
    }
    state.composer.record_prompt("last");
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "last");
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "first");
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "first");
    browse(&mut state, true);
    assert_eq!(state.composer.text(), "last");
    browse(&mut state, true);
    assert!(state.composer.is_empty());
    assert_eq!(state.user_shell, UserShell::Off);
    assert!(state.overlay.is_none() && !state.busy);
}

#[test]
fn history_has_count_and_byte_limits_and_can_evict_during_recall() {
    let mut state = AppState::new(".");
    for index in 0..MAX_ENTRIES {
        state.composer.record_prompt(&format!("entry {index}"));
    }
    for _ in 0..MAX_ENTRIES {
        browse(&mut state, false);
    }
    assert_eq!(state.composer.text(), "entry 0");
    state.composer.record_prompt("queued");
    state.composer.record_prompt("queued");
    assert_eq!(state.composer.history().len(), MAX_ENTRIES);
    assert_eq!(state.composer.history()[0], "entry 1");
    browse(&mut state, true);
    assert_eq!(state.composer.text(), "entry 1");
    state
        .composer
        .record_prompt(&"x".repeat(MAX_ENTRY_BYTES + 1));
    state.composer.record_prompt(&"z\n".repeat(1000));
    assert_eq!(state.composer.history().last().unwrap(), "queued");
    for digit in 'a'..='z' {
        state
            .composer
            .record_prompt(&digit.to_string().repeat(MAX_ENTRY_BYTES));
    }
    assert_eq!(
        state.composer.history().len(),
        MAX_TOTAL_BYTES / MAX_ENTRY_BYTES
    );
    assert_eq!(state.composer.history.bytes, MAX_TOTAL_BYTES);
    assert_eq!(
        state.composer.history.text.len(),
        state.composer.history.local.len()
    );
}

#[test]
fn recall_restores_ranges_folded_pastes_file_marks_and_original_edit_journal() {
    let mut state = AppState::new(".");
    state.composer.set_text("   read @foo ");
    state.composer.note_file(8, "foo", false);
    assert_eq!(state.composer.take_prompt().as_deref(), Some("read @foo"));
    state.handle_paste("one\ntwo\nthree");
    state.composer.take_prompt();
    state.handle_paste("draft\nwith\nnewlines");
    state.composer.insert_str(" @bar ");
    let previous = state.composer.cursor();
    state.composer.note_file(previous - 5, "bar", false);
    state.composer.horizontal(false, true, true);
    let selection = state.composer.selection();
    let cursor = state.composer.cursor();
    let text = state.composer.text();
    browse(&mut state, false);
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 3 lines]"
    );
    browse(&mut state, false);
    assert_eq!(state.composer.text(), "read @foo");
    assert!(state.context_hint().unwrap().contains("foo"));
    browse(&mut state, true);
    browse(&mut state, true);
    assert_eq!(state.composer.text(), text);
    assert_eq!(state.composer.cursor(), cursor);
    assert_eq!(state.composer.selection(), selection);
    assert!(state.context_hint().unwrap().contains("bar"));
    state.composer.undo_edit(false);
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 3 lines]"
    );
}
