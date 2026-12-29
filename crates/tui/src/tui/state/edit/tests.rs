use super::*;
use crate::tui::state::AppState;

#[test]
fn single_line_down_uses_source_indices_and_keeps_wheel_wrap_and_fold_boundaries() {
    use crate::tui::state::QueueOrigin;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let down = |state: &mut AppState| {
        assert!(state
            .handle_key(
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                std::time::Instant::now()
            )
            .is_empty());
    };
    let mut state = AppState::new(".");
    state.composer_width = 64;
    for text in ["ab    cd", "界👩‍💻", "cafe\u{301}"] {
        state.composer.restore_queued(text, QueueOrigin::plain());
        state.composer.move_left();
        let before = state.composer.cursor();
        state.wheel_prompt(true);
        assert_eq!(state.composer.cursor(), before);
        down(&mut state);
        assert_eq!(state.composer.cursor(), text.chars().count());
        assert!(state.composer.selection().is_none());
        state.composer.insert_char('X');
        assert_eq!(state.composer.text(), format!("{text}X"));
        state.composer.undo_edit(false);
        assert_eq!(state.composer.cursor(), text.chars().count());
        assert_eq!(state.composer.take_prompt().as_deref(), Some(text));
    }
    let paste = "one\ntwo\nthree\nfour";
    state.handle_paste(paste);
    state.composer.buffer_edge(false, false);
    assert_eq!(state.editor_layout(64).rows.len(), 1);
    down(&mut state);
    assert_eq!(state.composer.cursor(), paste.chars().count());
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 4 lines]"
    );
    assert_eq!(state.composer.take_prompt().as_deref(), Some(paste));
    for (width, text, next) in [(4, "abcdefghij", 5), (30, "abcd\nefghij", 6)] {
        state.composer_width = width;
        state.composer.set_text(text);
        state.composer.place(1, false);
        down(&mut state);
        assert_eq!(state.composer.cursor(), next);
        assert_eq!(state.composer.text(), text);
    }
}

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
fn selected_file_mention_is_atomic_through_undo_redo_recall_and_selection() {
    let mut state = AppState::new(".");
    let path = "docs/界 文 @pair-beta";
    state.composer.set_text("read @docs");
    state.insert_workspace_file("docs", 0, 5, path);
    assert_eq!(state.composer.text(), format!("read {path} "));
    assert!(state.composer.backspace());
    let marked = format!("read {path}");
    assert_eq!(state.composer.text(), marked);
    assert!(state.composer.backspace());
    assert_eq!(state.composer.text(), "read ");
    state.composer.undo_edit(false);
    assert_eq!(state.composer.text(), marked);
    let delivery = state.composer.clone().take_submission().unwrap();
    assert_eq!(delivery.text, marked);
    assert_eq!(delivery.occupied.len(), 1);
    assert_eq!(delivery.occupied[0], 5..marked.len());
    state.composer.undo_edit(true);
    assert_eq!(state.composer.text(), "read ");
    state.composer.undo_edit(false);
    assert_eq!(
        state.composer.take_prompt().as_deref(),
        Some(marked.as_str())
    );
    assert!(state.composer.history_prev());
    state.composer.horizontal(false, false, true);
    assert_eq!(state.composer.selection(), Some(5..marked.chars().count()));
    state.composer.insert_char('Q');
    assert_eq!(state.composer.text(), "read Q");
    state.composer.undo_edit(false);
    state.composer.move_left();
    assert_eq!(state.composer.cursor(), 5);
    state.composer.move_right();
    assert_eq!(state.composer.cursor(), marked.chars().count());
    state.composer.move_left();
    assert!(state.composer.delete());
    assert_eq!(state.composer.text(), "read ");
}

#[test]
fn selected_file_mention_requires_a_complete_live_path_and_leaves_literal_text_alone() {
    for case in [
        "literal",
        "pasted",
        "excerpt",
        "wrong label",
        "joined",
        "command",
        "replaced",
    ] {
        let mut state = AppState::new(".");
        let path = "@pair-alpha";
        state.composer.set_text("see ");
        match case {
            "literal" => state.composer.insert_str(path),
            "pasted" => state.handle_paste(path),
            "excerpt" => {
                state.composer.insert_str(&format!("{path}  "));
                state.composer.note_file(4, path, true);
                state.composer.move_left();
                state.composer.move_left();
            }
            "wrong label" => {
                state.composer.insert_str(&format!("{path} "));
                state.composer.note_file(4, "other", false);
                state.composer.move_left();
            }
            _ => {
                state.composer.insert_str("@pair");
                state.insert_workspace_file("pair", 0, 4, path);
                state.composer.move_left();
                assert!(state.composer.at_file_end());
                match case {
                    "joined" => state.composer.replace_token(3, 4, "X"),
                    "command" => state.composer.replace_token(0, 0, "/review "),
                    "replaced" => state.composer.replace_token(4, 5, "@"),
                    _ => unreachable!(),
                }
                state.composer.end();
                state.composer.move_left();
            }
        }
        assert!(!state.composer.at_file_end(), "{case}");
        if matches!(case, "literal" | "pasted" | "replaced") {
            state.refresh_completion_overlay();
            assert!(
                matches!(state.overlay, crate::tui::state::Overlay::Files { .. }),
                "{case}"
            );
        }
        let before = state.composer.cursor();
        assert!(state.composer.backspace());
        assert_eq!(state.composer.cursor(), before - 1, "{case}");
        assert!(state.composer.text().contains("@pair-alph"), "{case}");
    }
}

#[test]
fn selected_file_mention_skips_soft_wraps_word_boundaries_and_wheel_rows() {
    let mut state = AppState::new(".");
    state.composer_width = 8;
    // An invisible joiner is refused by the real path filter. Passing
    // the same label here must not turn unverified text into a token.
    let rejected = "src/one two e\u{301} three 👩‍💻.rs";
    assert!(!crate::tui::excerpt::valid_relative(rejected));
    state.composer.set_text("界 @one");
    state.insert_workspace_file("one", 0, 2, rejected);
    state.composer.move_left();
    assert!(!state.composer.at_file_end());
    assert!(state.composer.backspace());
    assert_eq!(state.composer.text(), "界 src/one two e\u{301} three 👩‍💻.r ");
    let path = "src/one two e\u{301} three 💻.rs";
    assert!(crate::tui::excerpt::valid_relative(path));
    state.composer.set_text("界 @one");
    state.insert_workspace_file("one", 0, 2, path);
    state.composer.move_left();
    assert!(state.composer.at_file_end());
    let end = state.composer.cursor();
    state.wheel_prompt(false);
    assert_eq!(state.composer.cursor(), 2);
    state.wheel_prompt(true);
    assert_eq!(state.composer.cursor(), end);
    state.visual_edge(false, false);
    assert_eq!(state.composer.cursor(), 2);
    state.visual_edge(true, false);
    assert_eq!(state.composer.cursor(), end);
    state.composer.horizontal(false, true, false);
    assert_eq!(state.composer.cursor(), 2);
    state.composer.horizontal(true, true, false);
    assert_eq!(state.composer.cursor(), end);
    state.composer.delete_previous_word();
    assert_eq!(state.composer.text(), "界  ");
    state.composer.undo_edit(false);
    state.composer.move_left();
    state.composer.delete_word(true);
    assert_eq!(state.composer.text(), "界  ");
    state.composer.undo_edit(false);
    state.composer.replace_token(6, 9, "new");
    assert_eq!(
        state.composer.text(),
        "界 src/new two e\u{301} three 💻.rs "
    );
    assert!(!state.composer.at_file_end());
    state.composer.undo_edit(false);
    assert_eq!(state.composer.cursor(), 2);
    assert!(state.composer.delete());
    assert_eq!(state.composer.text(), "界  ");
    // A leading accent attaches to the preceding separator. Never let
    // deletion from the left consume the separator and the whole path.
    state.composer.set_text("see @f");
    state.insert_workspace_file("f", 0, 4, "\u{301}foo");
    state.composer.home();
    for _ in 0..3 {
        state.composer.move_right();
    }
    assert!(state.composer.delete());
    assert_eq!(state.composer.text(), "seefoo ");
}

#[test]
fn composer_wheel_preserves_visual_columns_through_unicode_and_folded_rows() {
    let mut state = AppState::new(".");
    state.composer_width = 4;
    let text = "a界ze\u{301}👩‍💻\n\nabc";
    state.composer.set_text(text);
    for (expected_row, expected_cursor) in [(2, 9), (1, 8), (0, 2), (0, 2)] {
        state.wheel_prompt(false);
        assert_eq!(state.editor_layout(4).row, expected_row);
        assert_eq!(state.composer.cursor(), expected_cursor);
        assert_eq!(state.composer.text(), text);
        assert!(state.composer.selection().is_none());
    }
    for expected_cursor in [8, 9, 13, 13] {
        state.wheel_prompt(true);
        assert_eq!(state.composer.cursor(), expected_cursor);
    }
    state.composer.clear();
    state.composer_width = 1;
    state.handle_paste("a\nb\nc");
    state.wheel_prompt(false);
    assert_eq!(state.composer.cursor(), 0);
    state.wheel_prompt(true);
    assert_eq!(state.composer.cursor(), 5);
    assert_eq!(
        state.projected_draft().chars.iter().collect::<String>(),
        "[Pasted 3 lines]"
    );
    state.composer.select_all();
    state.wheel_prompt(false);
    assert_eq!(state.composer.selection(), Some(0..5));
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

#[test]
fn wide_emoji_changes_visual_columns_without_splitting_selection_or_history() {
    let mut state = AppState::new(".");
    state.view.wide_emoji = true;
    for (text, width) in [
        ("👍🏽", 4),
        ("👩‍💻", 4),
        ("👨‍👩‍👧‍👦", 8),
        ("👩🏼‍⚕️", 6),
        ("☺️", 2),
        ("e\u{301}", 1),
        ("界", 2),
        ("🇨🇦", 2),
    ] {
        state.composer.set_text(&format!("a{text}"));
        let layout = state.editor_layout(24);
        assert_eq!(layout.column, width + 1, "{text}");
        let mut spans = Vec::new();
        state.paint_draft_text(
            text.to_owned(),
            ratatui::style::Style::default(),
            24,
            &mut spans,
        );
        assert_eq!(spans.iter().map(|span| span.width()).sum::<usize>(), width);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            text
        );
        if width > 2 {
            let mut small = Vec::new();
            state.paint_draft_text(
                text.to_owned(),
                ratatui::style::Style::default(),
                width - 1,
                &mut small,
            );
            assert_eq!(small.len(), 1);
            assert_eq!(small[0].content, "…");
        }
        state.composer.move_left();
        assert_eq!(state.composer.cursor(), 1);
        state.composer.move_right();
        assert!(state.composer.backspace());
        assert_eq!(state.composer.text(), "a");
        state.composer.undo_edit(false);
        assert_eq!(state.composer.text(), format!("a{text}"));
    }
    state.composer_width = 6;
    state.composer.set_text("abz👍🏽x");
    let layout = state.editor_layout(6);
    assert_eq!(layout.rows, [0..3, 3..6]);
    assert_eq!((layout.row, layout.column), (1, 5));
    state.composer.set_text("a👍🏽z\nb\n12345");
    assert!(state.vertical(false, false));
    assert_eq!(state.composer.cursor(), 6);
    assert!(state.vertical(false, true));
    assert_eq!(state.composer.cursor(), 3);
    assert_eq!(state.composer.selection(), Some(3..6));
    assert_eq!(state.editor_layout(6).column, 5);
}

#[test]
fn changing_emoji_width_reflows_the_held_draft_and_discards_the_old_vertical_column() {
    use crate::tui::display::Setting;
    let mut state = AppState::new(".");
    state.composer_width = 12;
    let text = "abcdef\n👍🏽\nxy";
    state.composer.set_text(text);
    assert!(state.vertical(false, false));
    assert_eq!(state.editor_layout(12).column, 2);
    assert_eq!(state.composer.cursor(), 9);
    state.change_view(Setting::EmojiWidth, false);
    assert_eq!(state.editor_layout(12).column, 4);
    assert_eq!(state.composer.cursor(), 9);
    assert!(state.vertical(false, true));
    assert_eq!(state.composer.cursor(), 4);
    assert_eq!(state.composer.selection(), Some(4..9));
    state.change_view(Setting::EmojiWidth, true);
    assert_eq!(state.composer.selection(), Some(4..9));
    assert_eq!(state.composer.text(), text);
    state.composer.set_text("A👍🏽B");
    assert_eq!(state.editor_layout(5).rows.len(), 1);
    state.change_view(Setting::EmojiWidth, true);
    assert_eq!(state.editor_layout(5).rows, [0..3, 3..4]);
    assert_eq!(state.composer.text(), "A👍🏽B");
}
