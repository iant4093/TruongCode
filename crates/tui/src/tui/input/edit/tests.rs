use super::*;
use crate::{
    secrets::PendingSecretRequest,
    tui::{
        render,
        state::{Effect, Overlay, UserShell},
        theme::{ColorMode, Theme},
    },
};
use opencode_core::{PermissionAction, PermissionRequest};
use opencode_integrations::env_secrets::EnvSecretScope;
use ratatui::{backend::TestBackend, style::Modifier, Terminal};
use std::time::Instant;
use uuid::Uuid;

const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
const SUPER: KeyModifiers = KeyModifiers::SUPER;
const NONE: KeyModifiers = KeyModifiers::NONE;

fn key(state: &mut AppState, code: KeyCode, mods: KeyModifiers) {
    assert!(
        state
            .handle_key(KeyEvent::new(code, mods), Instant::now())
            .is_empty(),
        "{code:?} {mods:?}"
    );
}

#[test]
fn plain_arrows_cross_one_visible_paste_and_keep_the_cjk_boundary() {
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.mini_replay = mini.then_some(8);
        state.composer_width = 11;
        let prefix = "a界";
        let a = "one\nemoji 👨‍👧\nthree";
        let b = "four\nfive\nsix";
        state.composer.insert_str(prefix);
        state.handle_paste(a);
        state.handle_paste(b);
        let middle = prefix.chars().count() + a.chars().count();
        let end = middle + b.chars().count();
        assert_eq!(state.editor_layout(80).preview.folds.len(), 2);
        key(&mut state, KeyCode::Left, NONE);
        assert_eq!(state.composer.cursor(), middle);
        key(&mut state, KeyCode::Left, NONE);
        assert_eq!(state.composer.cursor(), 2);
        assert_eq!(state.editor_layout(80).column, 3);
        assert_eq!(state.editor_layout(80).preview.folds.len(), 2);
        key(&mut state, KeyCode::Left, NONE);
        assert_eq!(state.composer.cursor(), 1);
        key(&mut state, KeyCode::Right, NONE);
        key(&mut state, KeyCode::Right, NONE);
        assert_eq!(state.composer.cursor(), middle);
        key(&mut state, KeyCode::Right, NONE);
        assert_eq!(state.composer.cursor(), end);
        key(&mut state, KeyCode::Left, NONE);
        key(&mut state, KeyCode::Char('X'), NONE);
        assert_eq!(state.composer.text(), format!("{prefix}{a}X{b}"));
        state.composer.undo_edit(false);
        assert_eq!(state.composer.cursor(), middle);
        assert_eq!(state.editor_layout(80).preview.folds.len(), 2);
        assert_eq!(
            state.composer.take_prompt(),
            Some(format!("{prefix}{a}{b}"))
        );
    }
}

#[test]
fn folded_arrows_leave_selection_modifiers_literals_and_open_ranges_alone() {
    let paste = "alpha\nbeta\ngamma";
    let end = paste.chars().count();
    for (mods, offset) in [
        (SHIFT, end - 1),
        (CTRL, end - 5),
        (ALT, end - 5),
        (SUPER, end - 1),
    ] {
        let mut state = AppState::new(".");
        state.handle_paste(paste);
        key(&mut state, KeyCode::Left, mods);
        assert_eq!(state.composer.cursor(), offset);
        assert_eq!(
            state.composer.selection(),
            (mods == SHIFT).then_some(end - 1..end)
        );
        assert!(state.editor_layout(80).preview.folds.is_empty());
    }
    let mut state = AppState::new(".");
    state.handle_paste(paste);
    state.view.paste_summary = false;
    key(&mut state, KeyCode::Left, NONE);
    assert_eq!(state.composer.cursor(), end - 1);
    state.view.paste_summary = true;
    key(&mut state, KeyCode::Left, NONE);
    assert_eq!(state.composer.cursor(), end - 2);
    state.composer.set_text("[Pasted 3 lines]");
    key(&mut state, KeyCode::Left, NONE);
    assert_eq!(state.composer.cursor(), 15);
    state.composer.set_text("e");
    state.handle_paste("\u{301}one\ntwo\nthree");
    let end = state.composer.cursor();
    key(&mut state, KeyCode::Left, NONE);
    assert_eq!(
        state.composer.cursor(),
        end - 1,
        "never split a merged grapheme"
    );
    state.composer.clear();
    state.handle_paste(paste);
    key(&mut state, KeyCode::Backspace, NONE);
    assert_eq!(state.composer.text(), "alpha\nbeta\ngamm");
    state.composer.undo_edit(false);
    assert_eq!(state.editor_layout(80).preview.folds.len(), 1);
    state.keymap =
        serde_json::from_str(r#"{"input.move.left":"f10","input.move.right":"none"}"#).unwrap();
    key(&mut state, KeyCode::Left, NONE);
    assert_eq!(state.composer.cursor(), paste.chars().count());
    key(&mut state, KeyCode::F(10), NONE);
    assert_eq!(state.composer.cursor(), 0);
    key(&mut state, KeyCode::Right, NONE);
    assert_eq!(state.composer.cursor(), 0);
}

#[test]
fn word_line_and_buffer_edits_preserve_the_workspace_undo_shortcut() {
    use KeyCode::*;
    let mut state = AppState::new(".");
    state.composer.set_text("red 文\nblue fox");
    key(&mut state, Left, CTRL | SHIFT);
    assert_eq!(state.composer.selection(), Some(11..14));
    key(&mut state, Char('q'), NONE);
    key(&mut state, Char('u'), NONE);
    key(&mut state, Char('x'), NONE);
    assert_eq!(state.composer.text(), "red 文\nblue qux");
    key(&mut state, Char('-'), CTRL);
    assert_eq!(state.composer.selection(), Some(11..14));
    key(&mut state, Char('.'), CTRL);
    assert_eq!(state.composer.text(), "red 文\nblue qux");
    key(&mut state, Char('z'), SUPER);
    key(&mut state, Char('Z'), SUPER | SHIFT);
    assert_eq!(state.composer.text(), "red 文\nblue qux");
    key(&mut state, Char('b'), ALT);
    key(&mut state, Char('u'), ALT);
    assert_eq!(state.composer.text(), "red 文\nqux");
    key(&mut state, Char('f'), ALT | SHIFT);
    assert_eq!(state.composer.selection(), Some(6..9));
    key(&mut state, Esc, NONE);
    assert_eq!(state.composer.selection(), None);
    key(&mut state, Char('D'), CTRL | SHIFT);
    assert_eq!(state.composer.text(), "red 文");
    key(&mut state, Char('A'), CTRL | SHIFT);
    assert_eq!(state.composer.selection(), Some(0..5));
    key(&mut state, Left, NONE);
    key(&mut state, Delete, CTRL);
    assert_eq!(state.composer.text(), " 文");
    key(&mut state, Char('E'), CTRL | SHIFT);
    key(&mut state, Char('w'), CTRL);
    assert!(state.composer.is_empty());
    key(&mut state, Char('-'), CTRL);
    assert_eq!(state.composer.selection(), Some(0..2));
    key(&mut state, Char('j'), CTRL);
    key(&mut state, Enter, CTRL);
    assert_eq!(state.composer.text(), "\n\n");
    let effects = state.handle_key(KeyEvent::new(Char('u'), CTRL), Instant::now());
    assert!(matches!(effects.as_slice(), [Effect::Undo]));
}

#[test]
fn vertical_movement_uses_rows_before_history_and_shift_never_recalls() {
    use KeyCode::*;
    let mut state = AppState::new(".");
    state.composer.record_prompt("prior");
    state.composer.set_text("abcdef\nβ");
    state.composer_width = 4;
    key(&mut state, Up, NONE);
    assert_eq!(state.composer.cursor(), 5);
    key(&mut state, Char('a'), ALT);
    assert_eq!(state.composer.cursor(), 4);
    key(&mut state, Char('E'), SHIFT | ALT);
    assert_eq!(state.composer.selection(), Some(4..6));
    key(&mut state, Left, NONE);
    key(&mut state, Up, NONE);
    assert_eq!(state.composer.cursor(), 0);
    key(&mut state, Up, SHIFT);
    assert_eq!(state.composer.text(), "abcdef\nβ");
    key(&mut state, Up, NONE);
    assert_eq!(state.composer.text(), "prior");
    key(&mut state, Down, NONE);
    assert_eq!(state.composer.text(), "abcdef\nβ");
    assert_eq!(state.composer.cursor(), 0);
    key(&mut state, Down, SHIFT);
    assert_eq!(state.composer.selection(), Some(0..4));
    key(&mut state, End, SHIFT);
    assert_eq!(state.composer.selection(), Some(0..8));
    key(&mut state, Home, SHIFT);
    assert_eq!(state.composer.selection(), None);
    key(&mut state, Char('a'), SUPER);
    state.handle_paste("replaced\r\nλ");
    assert_eq!(state.composer.text(), "replaced\nλ");
    key(&mut state, Char('-'), CTRL);
    assert_eq!(state.composer.selection(), Some(0..8));
}

#[test]
fn selection_closes_completion_and_undo_of_replacement_restores_the_selected_range() {
    use KeyCode::*;
    let mut state =
        AppState::new(".").with_workspace_files(vec!["foo.rs".into(), "folder.rs".into()]);
    state.composer.set_text("read @fo");
    state.refresh_completion_overlay();
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    key(&mut state, Down, NONE);
    assert_eq!(state.composer.cursor(), 8);
    key(&mut state, Left, SHIFT);
    assert!(state.overlay.is_none());
    assert_eq!(state.composer.selection(), Some(7..8));
    key(&mut state, Char('a'), NONE);
    assert_eq!(state.composer.text(), "read @fa");
    key(&mut state, Char('-'), CTRL);
    assert_eq!(state.composer.selection(), Some(7..8));
    assert!(state.overlay.is_none());
    key(&mut state, Right, NONE);
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    key(&mut state, Left, CTRL | SHIFT);
    assert!(state.overlay.is_none());
    let before = state.composer.text();
    state.handle_paste(&"x".repeat(65537));
    state.handle_paste("\x1b");
    assert_eq!(state.composer.text(), before);
    assert_eq!(state.composer.selection(), Some(5..8));
    state.handle_paste("note");
    assert_eq!(state.composer.text(), "read note");
}

#[test]
fn masked_prompts_and_shell_edits_never_enter_the_draft_journal() {
    use KeyCode::*;
    let mut state = AppState::new(".");
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.composer.insert_str("kept");
    key(&mut state, Home, SHIFT);
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Read,
        target: "read-me".into(),
        description: None,
    });
    key(&mut state, Char('-'), CTRL);
    key(&mut state, Char('z'), CTRL);
    key(&mut state, Char('Z'), CTRL | SHIFT);
    key(&mut state, Right, SHIFT);
    assert_eq!(state.composer.selection(), Some(0..4));
    state.pending_permission = None;
    state.present_secret_request(PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id,
        call_id: "key".into(),
        created_at: 1,
        name: "PRIVATE_KEY".into(),
        scope: EnvSecretScope::Project,
        reason: None,
    });
    state.handle_paste("masked_value");
    key(&mut state, Char('a'), SUPER);
    key(&mut state, Char('z'), SUPER);
    key(&mut state, Char('z'), CTRL);
    key(&mut state, Char('Z'), CTRL | SHIFT);
    assert_eq!(state.pending_secret.as_ref().unwrap().value, "masked_value");
    key(&mut state, Char('-'), CTRL);
    key(&mut state, Right, SHIFT);
    assert_eq!(state.composer.selection(), Some(0..4));
    state.pending_secret = None;
    key(&mut state, Char('-'), CTRL);
    assert!(state.composer.is_empty());
    key(&mut state, Char('.'), CTRL);
    assert_eq!(state.composer.text(), "kept");
    state.composer.clear();
    key(&mut state, Char('!'), NONE);
    state.handle_paste("sensitive shell input");
    key(&mut state, Char('z'), CTRL);
    key(&mut state, Char('Z'), CTRL | SHIFT);
    assert_eq!(state.composer.text(), "sensitive shell input");
    key(&mut state, Backspace, NONE);
    assert!(!state.composer.has_draft_edits());
    key(&mut state, Esc, NONE);
    assert_eq!(state.user_shell, UserShell::Off);
    key(&mut state, Char('-'), CTRL);
    assert!(state.composer.is_empty());
    state.handle_paste("/secret PRIVATE_KEY prohibited_value");
    assert!(state.composer.rejected_setup);
    key(&mut state, Char('z'), CTRL);
    assert!(state.composer.rejected_setup);
    key(&mut state, Esc, NONE);
    key(&mut state, Char('-'), CTRL);
    key(&mut state, Char('.'), CTRL);
    assert!(state.composer.is_empty());
}

#[test]
fn media_review_keeps_the_selected_draft_and_undo_does_not_replace_staged_files() {
    use KeyCode::*;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("original.pdf");
    std::fs::write(&path, b"%PDF-1.7\nlocal\n%%EOF").unwrap();
    let mut state = AppState::new(root.path());
    let id = Uuid::new_v4();
    state.session_id = Some(id);
    state.pending_files.append(&path).unwrap();
    let labels = state
        .file_labels()
        .map(|(_, name)| name.to_string())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["original.pdf"]);
    state.composer.insert_str("kept");
    key(&mut state, Home, SHIFT);
    state.open_media(id, false);
    assert!(matches!(state.overlay, Overlay::Media(_)));
    key(&mut state, Char('-'), CTRL);
    key(&mut state, Right, SHIFT);
    state.close_media();
    assert_eq!(state.composer.selection(), Some(0..4));
    key(&mut state, Char('λ'), NONE);
    key(&mut state, Char('-'), CTRL);
    assert_eq!(state.composer.selection(), Some(0..4));
    assert_eq!(state.file_labels().collect::<Vec<_>>().len(), 1);
    assert_eq!(state.file_labels().next().unwrap().1, "original.pdf");
}

#[test]
fn real_frames_keep_the_active_edge_visible_in_fullscreen_mini_and_monochrome() {
    for compact in [false, true] {
        for mono in [false, true] {
            let mut state = AppState::new(".");
            state.mini_replay = compact.then_some(0);
            state.colors.choice = Some(if mono {
                ColorMode::Never
            } else {
                ColorMode::Always
            });
            state.composer.set_text("a界e\u{301}\n\nbcd\\\n末");
            key(&mut state, KeyCode::Home, SHIFT);
            for (width, height) in [(20, 12), (7, 11), (3, 8), (1, 5), (42, 4), (70, 20)] {
                let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
                term.draw(|frame| render::draw_interactive(frame, &mut state))
                    .unwrap();
                let position = term.get_cursor_position().unwrap();
                let buffer = term.backend().buffer();
                let cell = buffer.cell(position).unwrap();
                assert_eq!(cell.symbol(), "a", "{compact} {width}×{height}");
                if mono {
                    assert!(cell.modifier.contains(Modifier::BOLD | Modifier::REVERSED));
                } else {
                    assert_eq!(cell.bg, Theme::default().selection_bg);
                }
                if width >= 20 && height >= 12 {
                    let blank = buffer.cell((position.x, position.y + 1)).unwrap();
                    assert_eq!(blank.symbol(), " ");
                    if mono {
                        assert!(blank.modifier.contains(Modifier::REVERSED));
                    } else {
                        assert_eq!(blank.bg, Theme::default().selection_bg);
                    }
                }
            }
        }
    }
}

#[test]
fn folded_preview_highlights_a_whole_range_and_partial_selection_reveals_the_caret() {
    let mut state = AppState::new(".");
    state.composer.insert_str("before ");
    state.handle_paste("first\nsecond\nthird");
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    key(&mut state, KeyCode::Home, SHIFT);
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let position = terminal.get_cursor_position().unwrap();
    let buffer = terminal.backend().buffer();
    for (index, expected) in "before [Pasted 3 lines]".chars().enumerate() {
        let cell = buffer
            .cell((position.x + index as u16, position.y))
            .unwrap();
        assert_eq!(cell.symbol(), expected.to_string());
        assert_eq!(cell.bg, Theme::default().selection_bg);
    }
    key(&mut state, KeyCode::Right, NONE);
    key(&mut state, KeyCode::Left, SHIFT);
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let caret = terminal.get_cursor_position().unwrap();
    let cell = terminal.backend().buffer().cell(caret).unwrap();
    assert_eq!(cell.symbol(), "d");
    assert_eq!(cell.bg, Theme::default().selection_bg);
    assert_eq!(state.composer.text(), "before first\nsecond\nthird");
}

#[test]
fn one_column_viewport_keeps_wide_character_selection_visible() {
    let mut state = AppState::new(".");
    state.colors.choice = Some(ColorMode::Always);
    state.composer.set_text("界");
    key(&mut state, KeyCode::Left, SHIFT);
    let mut term = Terminal::new(TestBackend::new(1, 6)).unwrap();
    term.draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let pos = term.get_cursor_position().unwrap();
    let cell = term.backend().buffer().cell(pos).unwrap();
    assert_eq!(cell.symbol(), "…");
    assert_eq!(cell.bg, Theme::default().selection_bg);
    assert_eq!(state.composer.text(), "界");
}

#[test]
fn help_lists_draft_shortcuts_and_scrolling_it_preserves_the_active_selection() {
    let mut state = AppState::new(".");
    state.composer.set_text("selected draft");
    key(&mut state, KeyCode::Home, SHIFT);
    state.open_help();
    let mut term = Terminal::new(TestBackend::new(150, 48)).unwrap();
    let mut visible = String::new();
    for _ in 0..12 {
        term.draw(|frame| render::draw_interactive(frame, &mut state))
            .unwrap();
        visible.extend(term.backend().buffer().content.iter().map(|c| c.symbol()));
        if visible.contains("Editing a draft") && visible.contains("Ctrl+- / Ctrl+.") {
            break;
        }
        key(&mut state, KeyCode::PageDown, NONE);
    }
    for expected in [
        "Editing a draft",
        "Shift+arrows",
        "Alt+A / E",
        "Ctrl+- / Ctrl+.",
    ] {
        assert!(visible.contains(expected), "{expected}");
    }
    assert_eq!(state.composer.selection(), Some(0..14));
}

#[test]
fn windows_undo_redo_respects_the_selection_and_committed_unicode() {
    use KeyCode::*;
    let mut state = AppState::new(".");
    let undo = KeyEvent::new(Char('z'), CTRL);
    let redo = KeyEvent::new(Char('Z'), CTRL | SHIFT);
    // Empty history stays empty, including after a platform redo.
    assert!(state.edit_draft(undo, true));
    assert!(state.edit_draft(redo, true));
    assert!(!state.composer.has_draft_edits());
    state.composer.set_text("猫と犬");
    key(&mut state, Left, SHIFT);
    state.handle_paste("いぬ\nいぬ");
    assert_eq!(state.composer.text(), "猫といぬ\nいぬ");
    assert!(!state.edit_draft(undo, false));
    assert!(!state.edit_draft(redo, false));
    assert!(!state.edit_draft(KeyEvent::new(Char('z'), CTRL | ALT), true));
    assert!(!state.edit_draft(KeyEvent::new(Char('Z'), CTRL | ALT | SHIFT), true));
    assert!(!state.edit_draft(KeyEvent::new(Char('z'), NONE), true));
    assert_eq!(state.composer.text(), "猫といぬ\nいぬ");
    assert!(state.edit_draft(undo, true));
    assert_eq!(state.composer.text(), "猫と犬");
    assert_eq!(state.composer.selection(), Some(2..3));
    assert!(state.edit_draft(redo, true));
    assert_eq!(state.composer.text(), "猫といぬ\nいぬ");
    assert_eq!(state.composer.selection(), None);
    assert!(state.edit_draft(KeyEvent::new(Char('Z'), CTRL), true));
    assert_eq!(state.composer.text(), "猫と犬");
    assert!(state.edit_draft(KeyEvent::new(Char('z'), CTRL | SHIFT), true));
    assert_eq!(state.composer.text(), "猫といぬ\nいぬ");
}

#[test]
fn windows_undo_does_not_edit_a_worker_cancelling_prompt_or_held_key() {
    use crossterm::event::KeyEventKind;
    let mut state = AppState::new(".");
    state.composer.insert_str("keep");
    let undo = KeyEvent::new(KeyCode::Char('z'), CTRL);
    state.worker_parent = Some(Uuid::new_v4());
    assert!(state.edit_draft(undo, true));
    state.worker_parent = None;
    state.cancelling = true;
    assert!(state.edit_draft(undo, true));
    state.cancelling = false;
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(state.edit_draft(KeyEvent { kind, ..undo }, true));
    }
    assert_eq!(state.composer.text(), "keep");
    state.busy = true;
    assert!(state.edit_draft(undo, true));
    assert!(state.composer.is_empty());
}

#[test]
fn draft_help_identifies_this_platform_and_keeps_portable_bindings() {
    use crate::tui::input::{EDIT_BINDINGS, KEY_BINDINGS};
    assert_eq!(
        EDIT_BINDINGS
            .iter()
            .any(|(keys, _)| *keys == "Ctrl+Z / Ctrl+Shift+Z"),
        cfg!(windows)
    );
    assert_eq!(
        KEY_BINDINGS.iter().any(|(keys, _)| *keys == "Ctrl+Z"),
        cfg!(unix)
    );
    assert!(EDIT_BINDINGS
        .iter()
        .any(|(keys, _)| *keys == "Super+Z / Super+Shift+Z"));
    assert!(EDIT_BINDINGS
        .iter()
        .any(|(keys, _)| *keys == "Ctrl+- / Ctrl+."));
}

fn ctrl_alt(state: &mut AppState, ch: char, windows: bool) -> Vec<Effect> {
    state.handle_platform_key(
        KeyEvent::new(KeyCode::Char(ch), CTRL | ALT),
        Instant::now(),
        windows,
        || panic!("unexpected credential lookup"),
    )
}

#[test]
fn win32_graphics_are_text_not_shell_help_or_a_typed_command_prefix() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    for ch in ['!', '?', '@', '/', '{', '\\', '€', 'ę'] {
        assert!(ctrl_alt(&mut state, ch, false).is_empty());
        assert!(state.composer.is_empty());
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
        assert_eq!(state.composer.text(), ch.to_string());
        assert!(state.overlay.is_none());
        assert_eq!(state.user_shell, UserShell::Off);
        assert!(state.direct_command_id().is_none());
        state.composer.clear();
    }
    for ch in [
        '\n', '\t', '\0', '\u{1b}', '\u{80}', '\u{ad}', '\u{202e}', '\u{2066}', '\u{200b}',
        '\u{200d}', '\u{feff}', '\u{fe0f}', ' ', '\u{a0}',
    ] {
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
    }
    assert!(state.composer.is_empty());
    assert!(ctrl_alt(&mut state, '/', true).is_empty());
    for ch in "cd folder".chars() {
        key(&mut state, KeyCode::Char(ch), NONE);
    }
    assert_eq!(state.composer.text(), "/cd folder");
    assert!(state.direct_command_id().is_none());
    state.composer.clear();
    state.close_overlay();
    for ch in "/cd folder".chars() {
        key(&mut state, KeyCode::Char(ch), NONE);
    }
    assert!(state.direct_command_id().is_some());
    for ch in "\\zł".chars() {
        if ch == 'z' {
            key(&mut state, KeyCode::Char(ch), NONE);
        } else {
            assert!(ctrl_alt(&mut state, ch, true).is_empty());
        }
    }
    assert_eq!(state.composer.text(), "/cd folder\\zł");
    assert!(state.direct_command_id().is_some());
}

#[test]
fn win32_altgr_preserves_shortcuts_selection_leader_release_and_held_keys() {
    use crossterm::event::KeyEventKind;
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.viewport_rows = 20;
    state.composer.set_text("intact");
    for (ch, distance) in [
        ('y', 1),
        ('u', 11),
        ('b', 31),
        ('e', 30),
        ('d', 20),
        ('f', 0),
        ('g', 0),
        ('z', 0),
        ('1', 0),
    ] {
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
        assert_eq!(state.scroll_back, distance);
        assert_eq!(state.composer.text(), "intact");
    }
    key(&mut state, KeyCode::Home, SHIFT);
    state.suppress_repeat = true;
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(state
            .handle_platform_key(
                KeyEvent::new_with_kind(KeyCode::Char('ę'), CTRL | ALT, kind),
                Instant::now(),
                true,
                || unreachable!()
            )
            .is_empty());
    }
    assert_eq!(state.composer.selection(), Some(0..6));
    assert!(ctrl_alt(&mut state, 'ę', true).is_empty());
    assert!(state.composer.selection().is_none());
    assert_eq!(state.composer.text(), "ę");
    key(&mut state, KeyCode::Char('-'), CTRL);
    assert_eq!(state.composer.text(), "intact");
    key(&mut state, KeyCode::Char('x'), CTRL);
    assert!(state.leader_pending());
    let actions = ctrl_alt(&mut state, '@', true);
    assert_eq!(actions.len(), 1);
    assert!(matches!(state.overlay, Overlay::Excerpt(_)));
    assert_eq!(state.composer.text(), "intact");
}

#[test]
fn win32_altgr_only_edits_the_visible_owner_and_never_answers_a_permission() {
    let mut state = AppState::new(".");
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.composer.set_text("kept");
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Read,
        target: "read-me".into(),
        description: None,
    });
    for ch in "@{!€ńya".chars() {
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
        assert!(state
            .pending_permission
            .as_ref()
            .unwrap()
            .answered
            .is_none());
    }
    assert_eq!(state.composer.text(), "kept");
    state.pending_permission = None;
    state.present_secret_request(PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id,
        call_id: "key".into(),
        created_at: 1,
        name: "TEST_KEY".into(),
        scope: EnvSecretScope::Project,
        reason: None,
    });
    for ch in "@{€ń".chars() {
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
    }
    let secret = state.pending_secret.as_ref().unwrap();
    assert_eq!(secret.value, "@{€ń");
    assert!(!secret.submitting);
    assert_eq!(state.composer.text(), "kept");
    state.pending_secret = None;
    state.cancelling = true;
    assert!(ctrl_alt(&mut state, '€', true).is_empty());
    state.cancelling = false;
    state.worker_parent = Some(Uuid::new_v4());
    assert!(ctrl_alt(&mut state, '}', true).is_empty());
    state.worker_parent = None;
    assert_eq!(state.composer.text(), "kept");
    state.composer.clear();
    key(&mut state, KeyCode::Char('!'), NONE);
    assert_eq!(state.user_shell, UserShell::Editing);
    for ch in "{|}".chars() {
        assert!(ctrl_alt(&mut state, ch, true).is_empty());
    }
    assert_eq!(state.composer.text(), "{|}");
    state.user_shell = UserShell::Running;
    assert!(ctrl_alt(&mut state, 'ł', true).is_empty());
    assert_eq!(state.composer.text(), "{|}");
}

#[test]
fn composer_newlines_keep_a_typed_goal_and_never_promote_control_or_pasted_input() {
    use KeyCode::*;
    for (code, mods) in [
        (Char('j'), CTRL),
        (Enter, CTRL),
        (Enter, SHIFT),
        (Enter, ALT),
    ] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        for ch in "/goal first".chars() {
            key(&mut state, Char(ch), NONE);
        }
        let id = state.composer.goal_id().unwrap();
        key(&mut state, code, mods);
        assert_eq!(state.composer.text(), "/goal first\n");
        assert_ne!(state.composer.goal_id().unwrap(), id, "{code:?} {mods:?}");
        assert!(!state.busy);
        state.composer.clear();
        state.composer.inherit_prompt("/goal recalled");
        assert!(state.composer.history_prev());
        key(&mut state, code, mods);
        assert_eq!(state.composer.text(), "/goal recalled\n");
        assert!(state.composer.goal_id().is_none());
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        for line in [
            "/goal first",
            "/copy dir",
            "/paste-image",
            "/context",
            "/cd src",
            "/init",
            "/review",
        ] {
            state.composer.clear();
            state.handle_paste(line);
            key(&mut state, code, mods);
            assert_eq!(state.composer.text(), format!("{line}\n"));
            assert_eq!(state.composer.goal_id(), None);
            assert!(state.composer.copy_intent.is_none());
            assert!(state.direct_command_id().is_none());
            assert!(state.composer.history().is_empty());
        }
    }
}

#[test]
fn composer_newlines_preserve_command_marks_and_skip_selected_completions() {
    use KeyCode::*;
    for code in [Enter, Char('j')] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        key(&mut state, Char('/'), NONE);
        key(&mut state, Down, NONE);
        assert!(matches!(state.overlay,Overlay::Slash{selected,..} if selected>0));
        key(&mut state, code, CTRL);
        assert_eq!(state.composer.text(), "/\n");
        assert!(state.composer.history().is_empty());
        state.close_overlay();
        state.composer.clear();
        state.handle_paste("/new");
        state.composer.mark_clipboard_command();
        key(&mut state, code, CTRL);
        assert_eq!(state.composer.text(), "/new\n");
        assert!(state.composer.clipboard_command());
        key(&mut state, Char('-'), CTRL);
        assert_eq!(state.composer.text(), "/new");
        key(&mut state, Enter, NONE);
        assert_eq!(state.composer.text(), "/new");
        assert!(state.composer.history().is_empty() && !state.busy);
    }
}

#[test]
fn composer_newlines_leave_higher_priority_shell_leader_and_modal_owners_in_charge() {
    use KeyCode::*;
    for code in [Char('j'), Enter] {
        let mut state = AppState::new(".");
        let session_id = Uuid::new_v4();
        state.session_id = Some(session_id);
        state.composer.set_text("original");
        // Plain j belongs to the leader. Modified characters such as
        // Ctrl+J cancel the leader and retain their normal editing action.
        // Enter is the exception: the leader consumes a modified Enter.
        key(&mut state, Char('x'), CTRL);
        assert!(state.leader_pending());
        key(&mut state, Char('j'), NONE);
        assert!(!state.leader_pending());
        assert_eq!(state.composer.text(), "original");
        key(&mut state, Char('x'), CTRL);
        assert!(state.leader_pending());
        key(&mut state, code, CTRL);
        assert!(!state.leader_pending());
        if code == Char('j') {
            assert_eq!(state.composer.text(), "original\n");
            key(&mut state, Char('-'), CTRL);
        }
        assert_eq!(state.composer.text(), "original");
        state.open_help();
        key(&mut state, code, CTRL);
        assert_eq!(state.composer.text(), "original");
        state.close_overlay();
        state.present_permission(PermissionRequest {
            id: Uuid::new_v4(),
            session_id,
            action: PermissionAction::Read,
            target: "test".into(),
            description: None,
        });
        key(&mut state, code, CTRL);
        assert!(state.pending_permission.is_some());
        state.pending_permission = None;
        state.present_question(crate::questions::PendingQuestion {
            mcp: None,
            id: Uuid::new_v4(),
            session_id,
            call_id: "ask".into(),
            created_at: 1,
            questions: vec![crate::questions::QuestionPrompt {
                question: "Which?".into(),
                header: None,
                options: Vec::new(),
                multiple: false,
                custom: true,
            }],
        });
        key(&mut state, code, CTRL);
        assert!(state.pending_question.is_some());
        assert_eq!(state.composer.text(), "original");
        state.pending_question = None;
        state.composer.clear();
        key(&mut state, Char('!'), NONE);
        state.composer.insert_str("pwd");
        key(&mut state, code, CTRL);
        assert_eq!(state.composer.text(), "pwd");
        assert_eq!(state.user_shell, UserShell::Editing);
    }
}

#[test]
fn narrow_prompt_help_shows_both_enhanced_and_raw_newline_keys() {
    let mut state = AppState::new(".");
    state.open_help();
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    let mut seen = String::new();
    for _ in 0..10 {
        term.draw(|frame| render::draw_interactive(frame, &mut state))
            .unwrap();
        seen.extend(
            term.backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol()),
        );
        if seen.contains("Ctrl+Enter") {
            break;
        }
        key(&mut state, KeyCode::PageDown, NONE);
    }
    for expected in ["Shift+Enter", "Alt+Enter", "Ctrl+J", "Ctrl+Enter"] {
        assert!(seen.contains(expected), "missing {expected}");
    }
}
