use super::*;
use crate::tui::state::AppState;

#[test]
fn grapheme_navigation_never_slices_combining_marks_or_joined_emoji() {
    let mut composer = Composer::default();
    composer.set_text("e\u{301}👩‍💻界\n文");
    composer.home();
    assert_eq!(composer.cursor(), 7);
    composer.move_left();
    assert_eq!(composer.cursor(), 6);
    composer.move_left();
    assert_eq!(composer.cursor(), 5);
    composer.move_left();
    assert_eq!(composer.cursor(), 2);
    assert!(composer.backspace());
    assert_eq!(composer.text(), "👩‍💻界\n文");
    assert!(composer.delete());
    assert_eq!(composer.text(), "界\n文");
    composer.undo_edit(false);
    composer.undo_edit(false);
    composer.move_right();
    assert_eq!(composer.cursor(), 5);
    composer.horizontal(false, false, true);
    assert_eq!(composer.selection(), Some(2..5));
    composer.insert_char('💡');
    assert_eq!(composer.text(), "e\u{301}💡界\n文");
    composer.undo_edit(false);
    assert_eq!(composer.selection(), Some(2..5));
    composer.move_right();
    assert_eq!(composer.cursor(), 5);
    assert_eq!(composer.selection(), None);
}

#[test]
fn journal_is_bounded_coalesces_typing_and_forgets_replaced_or_submitted_drafts() {
    let mut composer = Composer::default();
    for ch in "deleted_secret".chars() {
        composer.insert_char(ch);
    }
    assert_eq!(composer.edit.undo.len(), 1);
    composer.undo_edit(false);
    assert!(composer.is_empty());
    assert!(!format!("{composer:?}").contains("deleted_secret"));
    composer.insert_char('x');
    composer.undo_edit(true);
    assert_eq!(composer.text(), "x");
    assert_eq!(composer.take_prompt().as_deref(), Some("x"));
    composer.undo_edit(false);
    assert!(composer.is_empty());
    for _ in 0..MAX_EDITS + 10 {
        composer.insert_str("x");
    }
    assert_eq!(composer.edit.undo.len(), MAX_EDITS);
    for _ in 0..MAX_EDITS + 10 {
        composer.undo_edit(false);
    }
    assert_eq!(composer.chars.len(), 10);
    composer.set_text("kept");
    composer.undo_edit(true);
    assert_eq!(composer.text(), "kept");
    composer.insert_str(&"b".repeat(MAX_CHANGED_CHARS + 1));
    assert!(!composer.has_draft_edits());
    composer.insert_str("x");
    composer.undo_edit(false);
    assert_eq!(composer.chars.len(), MAX_CHANGED_CHARS + 5);
    composer.clear();
    composer.undo_edit(true);
    assert!(composer.is_empty());
}

#[test]
fn recall_undo_rejoins_only_the_original_journal_root_and_restores_parked_marks() {
    let mut state = AppState::new(".");
    // The file picker appends a separating space before recording the mark.
    state.composer.set_text("read @file ");
    state.composer.note_file(5, "file", false);
    assert!(state.context_hint().unwrap().contains("file"));
    assert_eq!(state.composer.take_prompt().as_deref(), Some("read @file"));
    state.handle_paste("one\ntwo\nthree");
    state.composer.insert_str(" @local ");
    state
        .composer
        .note_file(state.composer.cursor() - 7, "local", false);
    state.composer.horizontal(false, true, true);
    let cursor = state.composer.cursor();
    let selection = state.composer.selection();
    let draft = state.composer.text();
    assert!(state.composer.history_prev());
    assert!(state.context_hint().unwrap().contains("file"));
    for c in "abc".chars() {
        state.composer.insert_char(c);
    }
    state.composer.insert_str(" more");
    state.composer.undo_edit(false);
    assert_eq!(state.composer.text(), "read @fileabc");
    assert!(!state.composer.history_next());
    state.composer.undo_edit(false);
    assert!(state.composer.has_recall_draft());
    assert!(state.context_hint().unwrap().contains("file"));
    state.composer.undo_edit(true);
    assert!(!state.composer.has_recall_draft());
    assert!(!state.composer.history_next());
    state.composer.undo_edit(false);
    assert!(state.composer.history_next());
    assert_eq!(state.composer.text(), draft);
    assert_eq!(state.composer.cursor(), cursor);
    assert_eq!(state.composer.selection(), selection);
    assert!(state.context_hint().unwrap().contains("local"));
    state.composer.undo_edit(false);
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 3 lines]"
    );
    assert!(!state.composer.history_next());
}

#[test]
fn recall_undo_cannot_resurrect_a_replaced_draft_even_with_identical_text() {
    fn editing() -> Composer {
        let mut c = Composer::default();
        c.record_prompt("previous");
        c.set_text("earlier private draft");
        assert!(c.history_prev());
        c.insert_char('X');
        c
    }
    let mut c = editing();
    c.backspace();
    assert_eq!(c.text(), "previous");
    assert!(!c.history_next());
    c.undo_edit(false);
    assert!(!c.history_next());
    // New navigation parks the edited branch, never a chain of parked drafts.
    assert!(c.history_prev());
    assert!(c.history_next());
    assert_eq!(c.text(), "previousX");
    c.undo_edit(false);
    assert_eq!(c.text(), "previous");
    assert!(!c.history_next());
    for cause in [
        "clear",
        "replace",
        "submit",
        "shell",
        "duplicate",
        "foreign",
        "evict",
    ] {
        let mut c = editing();
        match cause {
            "clear" => c.clear(),
            "replace" => c.set_text("previousX"),
            "submit" => assert_eq!(c.take_prompt().as_deref(), Some("previousX")),
            "shell" => c.start_shell_edit(),
            "duplicate" => c.record_prompt("previous"),
            "foreign" => c.inherit_prompt("previous"),
            _ => {
                for i in 0..60 {
                    c.record_prompt(&format!("queued {i}"));
                }
            }
        }
        c.undo_edit(false);
        assert!(!c.history_next(), "{cause}");
        assert_ne!(c.text(), "earlier private draft", "{cause}");
    }
    let mut c = editing();
    c.record_prompt("newer");
    c.undo_edit(false);
    assert!(c.history_next());
    assert_eq!(c.text(), "newer");
    assert!(c.history_next());
    assert_eq!(c.text(), "earlier private draft");
}

#[test]
fn recall_undo_forgets_the_parked_editor_when_its_original_edit_is_trimmed() {
    for oversize in [false, true] {
        let mut composer = Composer::default();
        composer.record_prompt("origin");
        composer.set_text("unseen old draft");
        assert!(composer.history_prev());
        composer.replace_token(0, 6, "origin");
        assert!(composer.parked.is_some());
        assert!(!format!("{composer:?}").contains("unseen old draft"));
        if oversize {
            composer.insert_str(&"z".repeat(MAX_CHANGED_CHARS));
        } else {
            for _ in 0..MAX_EDITS {
                composer.insert_str("z");
            }
        }
        assert!(composer.parked.is_none());
        while !composer.edit.undo.is_empty() {
            composer.undo_edit(false);
        }
        assert_eq!(composer.text(), "origin");
        assert!(!composer.history_next());
    }
}

#[test]
fn folded_ranges_round_trip_source_indices_and_history_restores_draft_selection() {
    let mut state = AppState::new(".");
    state.composer.record_prompt("prior");
    state.composer.set_text("ξ ");
    state.handle_paste("a\nb\nc");
    state.composer.insert_str(" / ");
    state.handle_paste(&"文".repeat(153));
    let original = state.composer.text();
    let folded = "ξ [Pasted 3 lines] / [Pasted 153 chars]";
    state.composer.select_all();
    let preview = state.projected_draft();
    assert_eq!(preview.chars.iter().collect::<String>(), folded);
    assert_eq!(preview.selected, Some(0..folded.chars().count()));
    for (shown, raw) in [(0, 0), (2, 2), (18, 7), (21, 10), (39, 163)] {
        for direction in [false, true] {
            assert_eq!(preview.source_offset(shown, direction), raw);
        }
    }
    assert!(state.composer.history_prev());
    assert_eq!(state.composer.selection(), None);
    assert!(state.composer.history_next());
    assert_eq!(state.composer.selection(), Some(0..163));
    state.handle_paste("Ω");
    assert_eq!(state.composer.text(), "Ω");
    state.composer.undo_edit(false);
    assert_eq!(state.composer.text(), original);
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        folded
    );
    state.composer.undo_edit(true);
    assert_eq!(state.composer.text(), "Ω");
    state.composer.undo_edit(false);
    state.composer.move_left();
    state.composer.horizontal(true, false, true);
    state.composer.horizontal(true, false, true);
    state.composer.horizontal(true, false, true);
    assert!(state
        .projected_draft()
        .chars
        .iter()
        .collect::<String>()
        .starts_with("ξ a\nb\nc"));
}

#[test]
fn visual_rows_use_display_cells_and_remember_columns_across_short_rows() {
    let mut state = AppState::new(".");
    state.composer_width = 5;
    state.composer.set_text("ab界x文yz\nx\nuvw");
    state.composer.home();
    state.composer.move_right();
    state.composer.move_right();
    state.composer.move_right();
    assert!(state.vertical(false, false));
    assert_eq!(state.composer.cursor(), 9);
    assert!(state.vertical(false, false));
    assert_eq!(state.composer.cursor(), 6);
    assert!(state.vertical(false, true));
    assert_eq!(state.composer.selection(), Some(2..6));
    assert_eq!(state.editor_layout(5).column, 2);
    state.visual_edge(true, false);
    assert_eq!(state.composer.cursor(), 4);
    assert_eq!(state.editor_layout(5).row, 0);
    state.visual_edge(false, false);
    assert_eq!(state.composer.cursor(), 0);
    state.composer.end();
    assert_eq!(state.composer.cursor(), 7);
    state.visual_edge(false, true);
    assert_eq!(state.composer.selection(), Some(4..7));
    state.composer.set_text("abc界xyz");
    state.composer_width = 4;
    state.composer.place(3, false);
    let layout = state.editor_layout(4);
    assert_eq!((layout.row, layout.column), (1, 0));
}

#[test]
fn file_labels_survive_undo_redo_and_stash_without_crossing_drafts() {
    let mut state = AppState::new(".");
    state.composer.set_text("read @f");
    state.composer.replace_token(5, 7, "@foo.rs ");
    state.composer.note_file(5, "foo.rs", false);
    assert!(state.context_hint().unwrap().contains("foo.rs"));
    state.composer.undo_edit(false);
    assert_eq!(state.composer.text(), "read @f");
    assert!(state.context_hint().is_none());
    state.composer.undo_edit(true);
    state.composer.horizontal(false, true, true);
    let selected = state.composer.selection();
    state.stash_draft();
    assert!(state.composer.is_empty());
    assert!(state.context_hint().is_none());
    state.restore_stash(0);
    assert_eq!(state.composer.selection(), selected);
    assert!(state.context_hint().unwrap().contains("foo.rs"));
    state.composer.delete();
    assert!(state.context_hint().is_none());
    state.composer.undo_edit(false);
    assert!(state.context_hint().unwrap().contains("foo.rs"));
}

#[test]
fn narrow_rows_move_past_folded_labels_without_getting_stuck_inside_them() {
    let mut state = AppState::new(".");
    state.composer_width = 3;
    state.handle_paste("a\nb\nc");
    assert!(state.vertical(false, false));
    assert_eq!(state.composer.cursor(), 0);
    assert!(state.vertical(true, true));
    assert_eq!(state.composer.selection(), Some(0..5));
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 3 lines]"
    );
    assert!(state.vertical(false, true));
    assert_eq!(state.composer.cursor(), 0);
    assert_eq!(state.composer.selection(), None);
}
