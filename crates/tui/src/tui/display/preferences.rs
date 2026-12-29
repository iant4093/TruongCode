use super::*;
use crate::tui::render::{draw_interactive, footer_line};
use crate::tui::state::{ToolCard, UserShell};
use crate::tui::theme::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEventKind};
use opencode_core::permission::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, Terminal};
use uuid::Uuid;

fn screen(state: &mut AppState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| draw_interactive(frame, state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn old_preference_files_gain_defaults_and_invalid_numeric_values_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    std::fs::write(&path, r#"{"scrollbar":true,"markdown_source":true}"#).unwrap();
    let defaults = TranscriptDisplay::default();
    let mut view = TranscriptDisplay::load(dir.path());
    assert!(
        view.scrollbar
            && view.markdown_source
            && view.prompt_hints
            && view.mouse_capture
            && view.animations
    );
    assert_eq!(view.value(Setting::Speed), "3.00 lines");
    assert_eq!(view.value(Setting::Leader), "2000 ms");
    for reverse in [false, true] {
        for _ in 0..50 {
            view.change(Setting::Speed, reverse);
            view.change(Setting::Leader, reverse);
        }
        assert_eq!(view.wheel_quarters, if reverse { 1 } else { 40 });
        assert_eq!(view.leader_ms, if reverse { 250 } else { 10_000 });
        view.save(dir.path(), None).unwrap();
        assert_eq!(TranscriptDisplay::load(dir.path()), view);
    }
    for bad in [
        r#"{"scrollbar":true,"wheel_quarters":0}"#,
        r#"{"scrollbar":true,"wheel_quarters":41}"#,
        r#"{"scrollbar":true,"leader_ms":10250}"#,
        r#"{"scrollbar":true,"leader_ms":0}"#,
        r#"{"scrollbar":true,"leader_ms":555}"#,
        r#"{"scrollbar":true,"prompt":"must not load"}"#,
        r#"{"scrollbar":true,"diff_layout":"columns"}"#,
        r#"{"scrollbar":true,"mini_footer":"private details"}"#,
        r#"{"scrollbar":true,"diff_tree":"on"}"#,
    ] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(TranscriptDisplay::load(dir.path()), defaults);
    }
}

#[test]
fn wheel_distance_fractions_direction_and_acceleration_are_bounded() {
    let mut wheel = Wheel::default();
    let mut view = TranscriptDisplay {
        wheel_quarters: 1,
        ..Default::default()
    };
    let now = Instant::now();
    for expected in [0, 0, 0, 1, 0, 0] {
        assert_eq!(wheel.lines(view, true, now), expected);
    }
    // A reversal discards the half-line left over from scrolling up.
    for expected in [0, 0, 0, 1] {
        assert_eq!(wheel.lines(view, false, now), expected);
    }
    view.wheel_quarters = 40;
    for _ in 0..20 {
        assert_eq!(wheel.lines(view, true, now), 10);
    }
    view.acceleration = true;
    for expected in [10, 10, 20, 20, 30, 30, 40, 40, 40] {
        assert_eq!(wheel.lines(view, false, now), expected);
    }
    assert_eq!(wheel.lines(view, false, now + Duration::from_secs(1)), 10);
    assert_eq!(wheel.lines(view, true, now + Duration::from_secs(1)), 10);
}

#[test]
fn mouse_off_and_modals_never_scroll_the_transcript_or_skip_choices() {
    let mut state = AppState::new(".");
    state.view.acceleration = true;
    state.view.wheel_quarters = 1;
    state.handle_mouse(MouseEventKind::ScrollUp);
    assert!(state.follow_latest);
    state.open_view();
    for i in 1..=5 {
        state.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(state.overlay, Overlay::Transcript { selected: i });
    }
    state.change_view(Setting::Mouse, false);
    state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(state.overlay, Overlay::Transcript { selected: 5 });
    state.close_overlay();
    state.handle_mouse(MouseEventKind::ScrollUp);
    assert!(state.follow_latest);
    state.handle_key(
        KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
        Instant::now(),
    );
    assert!(!state.follow_latest);
    state.follow_latest();
    state.change_view(Setting::Mouse, false);
    state.view.acceleration = false;
    for _ in 0..3 {
        state.handle_mouse(MouseEventKind::ScrollUp);
    }
    assert!(state.follow_latest);
    state.handle_mouse(MouseEventKind::ScrollUp);
    assert_eq!(state.scroll_back, 1);
}

#[test]
fn keep_position_preserves_wrapped_rows_on_submit_and_following_still_works_at_the_bottom() {
    let mut state = AppState::new(".");
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "long line stretching across several columns ".repeat(100),
    });
    screen(&mut state, 54, 17);
    state.scroll_up(20);
    screen(&mut state, 54, 17);
    let anchor = (state.viewport_entry, state.viewport_line);
    assert!(anchor.1 > 0);
    state.change_view(Setting::OnSend, false);
    state.composer.set_text("add a test for this");
    assert_eq!(
        state.take_direct_prompt().as_deref(),
        Some("add a test for this")
    );
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "New material ".repeat(250),
    });
    screen(&mut state, 54, 17);
    assert!(!state.follow_latest && state.scroll_back > 20);
    assert_eq!((state.viewport_entry, state.viewport_line), anchor);
    state.follow_latest();
    state.on_submission();
    assert!(state.follow_latest);
    state.scroll_up(1);
    state.change_view(Setting::OnSend, false);
    state.on_submission();
    assert!(state.follow_latest && state.scroll_back == 0);
}

#[test]
fn queued_and_child_prompts_preserve_an_explicit_scroll_anchor() {
    let mut state = AppState::new(".");
    let id = Uuid::new_v4();
    state.session_id = Some(id);
    state.view.keep_position = true;
    state.transcript.push(TranscriptEntry::User {
        text: "earlier".into(),
    });
    state.jump_to_entry(0);
    state.followups.begin(id, 1, false);
    state.composer.set_text("follow up");
    state.queue_draft(id, 1);
    assert_eq!(
        state.finish_followups(id, 1, true).as_deref(),
        Some("follow up")
    );
    assert_eq!(state.pending_jump, Some(0));
    assert!(!state.follow_latest);
    state.begin_subtask("one", serde_json::json!({}));
    assert_eq!(state.pending_jump, Some(0));
    assert!(!state.follow_latest);
}

#[test]
fn timeout_applies_only_to_the_second_key_and_never_runs_a_delayed_action() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.view.leader_ms = 250;
    let prefix = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
    let second = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE);
    let now = Instant::now();
    state.handle_key(prefix, now);
    assert!(state
        .handle_key(second, now + Duration::from_millis(250))
        .is_empty());
    assert_eq!(state.composer.text(), "l");
    state.handle_key(prefix, now);
    state.handle_key(second, now + Duration::from_millis(249));
    assert!(matches!(state.overlay, Overlay::Diagnostics(_)));
    state.close_overlay();
    state.handle_key(prefix, now);
    state.handle_mouse(MouseEventKind::ScrollUp);
    state.handle_key(second, now + Duration::from_millis(20));
    assert_eq!(state.composer.text(), "ll");
}

#[test]
fn hiding_prompt_hints_still_shows_decision_and_cancellation_controls() {
    let mut state = AppState::new(".");
    let footer = |state: &AppState| footer_line(state, &Theme::default()).to_string();
    screen(&mut state, 96, 22);
    let before = state.viewport_rows;
    state.change_view(Setting::Hints, false);
    screen(&mut state, 96, 22);
    assert_eq!(state.viewport_rows, before + 1);
    assert!(footer(&state).is_empty());
    state.user_shell = UserShell::Editing;
    assert!(footer(&state).contains("run locally"));
    state.user_shell = UserShell::Off;
    state.busy = true;
    assert!(footer(&state).contains("cancel turn"));
    state.busy = false;
    state.open_view();
    assert!(footer(&state).contains("change"));
    state.close_overlay();
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        action: PermissionAction::Read,
        target: "demo".into(),
        description: None,
    });
    assert!(footer(&state).contains("allow once"));
}

#[test]
fn static_activity_indicators_stay_still_in_the_header_and_tool_rows() {
    let mut state = AppState::new(".");
    state.busy = true;
    state
        .transcript
        .push(TranscriptEntry::Tool(Box::new(ToolCard::new(
            "call",
            "read",
            serde_json::json!({}),
        ))));
    let initial = screen(&mut state, 118, 25);
    state.tick = 4;
    assert_ne!(screen(&mut state, 118, 25), initial);
    state.change_view(Setting::Animations, false);
    let still = screen(&mut state, 118, 25);
    assert!(still.matches('⋯').count() >= 2, "{still}");
    state.tick = 8;
    assert_eq!(screen(&mut state, 118, 25), still);
}

#[test]
fn enhanced_terminal_navigation_skips_non_user_rows_and_never_edits_the_draft() {
    let mut state = AppState::new(".");
    state.transcript = vec![
        TranscriptEntry::User {
            text: "alpha".into(),
        },
        TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "reply".into(),
        },
        TranscriptEntry::User {
            text: "beta".into(),
        },
    ];
    state.composer.set_text("draft");
    for (key, index) in [('[', 2), ('[', 0), (']', 2)] {
        assert!(state
            .handle_key(
                KeyEvent::new(KeyCode::Char(key), KeyModifiers::SUPER | KeyModifiers::ALT),
                Instant::now()
            )
            .is_empty());
        assert_eq!(state.navigation_cursor, Some(index));
    }
    assert_eq!(state.composer.text(), "draft");
    assert!(state.composer.history().is_empty());
}

#[test]
fn display_saves_merge_disjoint_edits_and_never_replace_unknown_or_busy_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    std::fs::write(&path, r#"{"animations":false}"#).unwrap();
    let old = TranscriptDisplay::load(dir.path());
    assert!(!old.animations && !old.terminal_title && old.file_context && old.paste_summary);
    let first = TranscriptDisplay {
        terminal_title: true,
        ..old
    };
    let second = TranscriptDisplay {
        file_context: false,
        ..old
    };
    first.save(dir.path(), Some(old)).unwrap();
    let lock = StoreLock::acquire(&dir.path().join(LOCK)).unwrap();
    assert!(second.save(dir.path(), Some(old)).is_err());
    assert_eq!(TranscriptDisplay::load(dir.path()), first);
    drop(lock);
    second.save(dir.path(), Some(old)).unwrap();
    assert_eq!(
        TranscriptDisplay::load(dir.path()),
        TranscriptDisplay {
            terminal_title: true,
            ..second
        }
    );
    for bad in [
        r#"{"future_setting":true}"#.to_owned(),
        "{".into(),
        " ".repeat(MAX_SETTINGS_BYTES as usize + 1),
    ] {
        std::fs::write(&path, &bad).unwrap();
        assert!(old.save(dir.path(), None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[cfg(unix)]
#[test]
fn display_preferences_reject_symlinked_data_and_lock_files() {
    let defaults = TranscriptDisplay::default();
    for name in [SETTINGS, LOCK] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outside");
        let text = r#"{"terminal_title":true}"#;
        std::fs::write(&path, text).unwrap();
        std::os::unix::fs::symlink(&path, dir.path().join(name)).unwrap();
        assert_eq!(TranscriptDisplay::load(dir.path()), defaults);
        assert!(defaults.save(dir.path(), None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn diff_source_defaults_are_local_explicit_and_merge_without_changing_other_options() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let path = dir.join(SETTINGS);
    std::fs::write(&path, r#"{"animations":false}"#).unwrap();
    let old = TranscriptDisplay::load(dir);
    assert_eq!(old.diff_source, ReviewSource::Session);
    let mut first = old;
    for (source, label) in [
        (ReviewSource::Uncommitted, "Worktree"),
        (ReviewSource::Branch, "Branch"),
        (ReviewSource::Committed, "Committed"),
        (ReviewSource::Session, "Session"),
    ] {
        first.change(Setting::DiffSource, false);
        assert_eq!(first.diff_source, source);
        assert_eq!(first.value(Setting::DiffSource), label);
    }
    first.change(Setting::DiffSource, true);
    first.save(dir, Some(old)).unwrap();
    let mut second = old;
    second.change(Setting::DiffTree, false);
    second.save(dir, Some(old)).unwrap();
    assert_eq!(
        TranscriptDisplay::load(dir),
        TranscriptDisplay {
            diff_source: ReviewSource::Committed,
            ..second
        }
    );
    old.save(dir, Some(first)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), second);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("diff_source"));
    for bad in [
        r#"{"diff_source":"future"}"#,
        r#"{"diff_source":" committed"}"#,
        r#"{"diff_source":true}"#,
        r#"{"diff_source":"committed","diff_source":"branch"}"#,
    ] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(
            TranscriptDisplay::load(dir).diff_source,
            ReviewSource::Session
        );
        assert!(first.save(dir, Some(old)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn diff_defaults_merge_disjoint_updates_without_losing_resets_or_unknown_data() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let path = dir.join(SETTINGS);
    std::fs::write(&path, r#"{"animations":false,"diff_wrap":"column"}"#).unwrap();
    let old = TranscriptDisplay::load(dir);
    assert_eq!(old.diff_layout, DiffLayout::Unified);
    assert!(old.diff_tree);
    let mut first = old;
    let mut second = old;
    first.change(Setting::DiffLayout, false);
    assert_eq!(first.diff_layout, DiffLayout::Auto);
    first.save(dir, Some(old)).unwrap();
    second.change(Setting::DiffTree, false);
    second.save(dir, Some(old)).unwrap();
    let both = TranscriptDisplay::load(dir);
    assert_eq!(
        both,
        TranscriptDisplay {
            diff_tree: false,
            ..first
        }
    );
    let lock = StoreLock::acquire(&dir.join(LOCK)).unwrap();
    assert!(old.save(dir, Some(first)).is_err());
    assert_eq!(TranscriptDisplay::load(dir), both);
    drop(lock);
    // Each terminal restores one default without knowing about the other.
    old.save(dir, Some(first)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), second);
    old.save(dir, Some(second)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), old);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("diff_layout") && !saved.contains("diff_tree"));
    for bad in [r#"{"diff_layout":"future"}"#, r#"{"diff_tree":"hidden"}"#] {
        std::fs::write(&path, bad).unwrap();
        assert!(both.save(dir, Some(old)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn continuous_diff_is_opt_in_and_merges_without_overwriting_a_second_terminal() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let path = dir.join(SETTINGS);
    let original = TranscriptDisplay::load(dir);
    assert!(!original.diff_continuous);
    let mut all = original;
    all.change(Setting::DiffContinuous, false);
    assert!(all.diff_continuous);
    all.save(dir, Some(original)).unwrap();
    let mut single = original;
    single.change(Setting::DiffTree, false);
    single.save(dir, Some(original)).unwrap();
    assert_eq!(
        TranscriptDisplay::load(dir),
        TranscriptDisplay {
            diff_continuous: true,
            ..single
        }
    );
    original.save(dir, Some(all)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), single);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("diff_continuous"));
    let bad = r#"{"diff_continuous":"all"}"#;
    std::fs::write(&path, bad).unwrap();
    assert!(all.save(dir, Some(original)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
}

#[test]
fn shortcut_preferences_merge_independently_and_omit_defaults_on_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    let base = TranscriptDisplay::default();
    let mut one = base;
    one.change(Setting::ExtraLeader, false);
    one.change(Setting::AltArrows, false);
    one.save(dir.path(), Some(base)).unwrap();
    let mut two = base;
    two.change(Setting::LeaderDigits, false);
    two.save(dir.path(), Some(base)).unwrap();
    let both = TranscriptDisplay::load(dir.path());
    assert!(both.f11_leader && both.alt_arrow_tabs && both.leader_pins);
    base.save(dir.path(), Some(both)).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    for field in ["f11_leader", "alt_arrow_tabs", "leader_pins"] {
        assert!(!raw.contains(field));
        let invalid = format!(r#"{{"{field}":"untrusted","mouse_capture":false}}"#);
        std::fs::write(&path, &invalid).unwrap();
        assert_eq!(TranscriptDisplay::load(dir.path()), base);
        assert!(one.save(dir.path(), Some(base)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
}

#[test]
fn cursor_settings_cycle_merge_and_restore_defaults_without_accepting_arbitrary_sequences() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join(SETTINGS);
    let initial = TranscriptDisplay::load(dir);
    assert_eq!(initial.cursor_shape, CursorShape::Default);
    assert!(!initial.cursor_blink);
    let mut first = initial;
    for reverse in [false, true] {
        let order = if reverse {
            ["Underline", "Bar", "Block", "Default"]
        } else {
            ["Block", "Bar", "Underline", "Default"]
        };
        for shape in order {
            first.change(Setting::CursorShape, reverse);
            assert_eq!(first.value(Setting::CursorShape), shape);
        }
        assert_eq!(first, initial);
    }
    first.change(Setting::CursorShape, false);
    let mut second = initial;
    second.change(Setting::CursorBlink, false);
    first.save(dir, Some(initial)).unwrap();
    second.save(dir, Some(initial)).unwrap();
    assert_eq!(
        TranscriptDisplay::load(dir),
        TranscriptDisplay {
            cursor_blink: true,
            ..first
        }
    );
    initial.save(dir, Some(first)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), second);
    initial.save(dir, Some(second)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), initial);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("cursor_"));
    for bad in [r#"{"cursor_shape":"\u001b[5 q"}"#, r#"{"cursor_blink":3}"#] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(TranscriptDisplay::load(dir), initial);
        assert!(first.save(dir, Some(initial)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn tab_width_follows_every_bounded_keyboard_value_and_rejects_invalid_settings() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join(SETTINGS);
    let base = TranscriptDisplay::default();
    let mut view = base;
    assert_eq!(view.value(Setting::TabWidth), "Auto");
    for width in TAB_WIDTH_MIN..=TAB_WIDTH_MAX {
        view.change(Setting::TabWidth, false);
        assert_eq!(view.tab_width, width);
    }
    view.change(Setting::TabWidth, false);
    assert_eq!(view, base);
    for width in (TAB_WIDTH_MIN..=TAB_WIDTH_MAX).rev() {
        view.change(Setting::TabWidth, true);
        assert_eq!(view.tab_width, width);
    }
    view.save(dir, None).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), view);
    base.save(dir, Some(view)).unwrap();
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("tab_width"));
    for width in [-1, 1, 4, 73, 65536] {
        let raw = format!(r#"{{"vertical_tabs":true,"tab_width":{width}}}"#);
        std::fs::write(&path, &raw).unwrap();
        assert_eq!(TranscriptDisplay::load(dir), base);
        assert!(view.save(dir, Some(base)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    }
}

#[test]
fn mini_footer_options_merge_across_terminals_and_omit_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    let original = TranscriptDisplay::default();
    let mut view = original;
    let footer = Setting::MiniFooter;
    assert_eq!(view.value(footer), "Standard");
    view.change(footer, false);
    assert_eq!(view.value(footer), "Compact");
    view.save(dir.path(), Some(original)).unwrap();
    let mut other = original;
    other.change(Setting::Animations, false);
    other.save(dir.path(), Some(original)).unwrap();
    let saved = TranscriptDisplay::load(dir.path());
    assert_eq!(saved.mini_footer, MiniFooter::Compact);
    assert_eq!(saved.animations, other.animations);
    view.change(footer, false);
    assert_eq!(view.value(footer), "Detailed");
    let before = TranscriptDisplay {
        mini_footer: MiniFooter::Compact,
        ..original
    };
    view.save(dir.path(), Some(before)).unwrap();
    let updated = TranscriptDisplay::load(dir.path());
    assert_eq!(updated.mini_footer, MiniFooter::Detailed);
    assert_eq!(updated.animations, other.animations);
    let previous = view;
    view.change(footer, false);
    assert_eq!(view, original);
    view.save(dir.path(), Some(previous)).unwrap();
    assert!(!std::fs::read_to_string(path)
        .unwrap()
        .contains("mini_footer"));
    view.change(footer, true);
    assert_eq!(view, previous);
}

#[test]
fn mini_startup_settings_merge_without_storing_scrollback_or_overwriting_other_terminals() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(SETTINGS);
    let defaults = TranscriptDisplay::default();
    assert_eq!(mini_defaults(root.path(), false), (200, false));
    assert_eq!(mini_defaults(root.path(), true), (200, false));
    assert_eq!(defaults.value(Setting::MiniReplies), "Normal");
    let mut view = defaults;
    for limit in [500, 1000, 0, 1, 10, 25, 50, 100, 200] {
        let prior = view;
        view.change(Setting::MiniReplay, false);
        assert_eq!(view.mini_replay_limit, limit);
        view.save(root.path(), Some(prior)).unwrap();
        assert_eq!(mini_defaults(root.path(), true), (limit, false));
        assert_eq!(TranscriptDisplay::load(root.path()), view);
    }
    let mut quiet = defaults;
    quiet.change(Setting::MiniReplies, false);
    quiet.save(root.path(), Some(defaults)).unwrap();
    view.change(Setting::MiniReplay, true);
    view.save(root.path(), Some(defaults)).unwrap();
    assert_eq!(mini_defaults(root.path(), true), (100, true));
    assert_eq!(view.value(Setting::MiniReplay), "Recent 100");
    let merged = TranscriptDisplay::load(root.path());
    assert_eq!(merged.value(Setting::MiniReplies), "Quiet");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("scrollback"));
    defaults.save(root.path(), Some(merged)).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    for key in ["mini_replay_limit", "mini_quiet", "scrollback"] {
        assert!(!saved.contains(key));
    }
}

#[test]
fn mini_replay_accepts_a_bounded_custom_value_between_presets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    std::fs::write(&path, r#"{"mini_replay_limit":999}"#).unwrap();
    let custom = TranscriptDisplay::load(dir.path());
    assert_eq!(custom.value(Setting::MiniReplay), "Recent 999");
    let mut changed = custom;
    changed.change(Setting::MiniReplies, false);
    changed.save(dir.path(), Some(custom)).unwrap();
    assert_eq!(mini_defaults(dir.path(), true), (999, true));
    for (reverse, want) in [(true, 500), (false, 1000)] {
        let mut view = custom;
        view.change(Setting::MiniReplay, reverse);
        assert_eq!(view.mini_replay_limit, want);
    }
}

#[cfg(unix)]
#[test]
fn linked_mini_startup_preferences_cannot_enable_scrollback_replay() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, r#"{"mini_replay_limit":1000,"mini_quiet":true}"#).unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join(SETTINGS)).unwrap();
    assert_eq!(mini_defaults(dir.path(), true), (0, false));
}

#[test]
fn invalid_mini_startup_preferences_never_enable_persistent_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SETTINGS);
    for bad in [
        r#"{"mini_replay_limit":-1}"#,
        r#"{"mini_replay_limit":1000000}"#,
        r#"{"mini_replay_limit":1001}"#,
        r#"{"mini_quiet":"false"}"#,
        r#"{"mini_scrollback":true}"#,
        "{",
    ] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(mini_defaults(dir.path(), true), (0, false));
        assert_eq!(mini_defaults(dir.path(), false), (200, false));
        assert!(TranscriptDisplay::default().save(dir.path(), None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn recent_chat_in_reviews_is_opt_in_mergeable_and_omitted_after_reset() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let path = dir.join(SETTINGS);
    let before = TranscriptDisplay::load(dir);
    assert_eq!(before.value(Setting::DiffChat), "Off");
    let mut dock = before;
    dock.change(Setting::DiffChat, false);
    assert_eq!(dock.value(Setting::DiffChat), "On");
    dock.save(dir, Some(before)).unwrap();
    let mut other = before;
    other.change(Setting::DiffTree, true);
    other.save(dir, Some(before)).unwrap();
    let current = TranscriptDisplay::load(dir);
    assert!(current.diff_chat && !current.diff_tree);
    before.save(dir, Some(dock)).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), other);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("diff_chat"));
    for invalid in [
        r#"{"diff_chat":"yes"}"#,
        r#"{"diff_chat":1}"#,
        r#"{"diff_chat":false,"diff_chat":true}"#,
    ] {
        std::fs::write(&path, invalid).unwrap();
        assert!(!TranscriptDisplay::load(dir).diff_chat);
        assert!(dock.save(dir, Some(before)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
}

#[test]
fn emoji_width_saves_only_explicit_changes_and_keeps_other_terminal_preferences() {
    let root = tempfile::tempdir().unwrap();
    let initial = TranscriptDisplay::load(root.path());
    assert_eq!(initial.value(Setting::EmojiWidth), "Clustered");
    // --wide-emoji applies at startup, before the first edit.
    let wide = TranscriptDisplay {
        wide_emoji: true,
        ..initial
    };
    let mut view = wide;
    view.change(Setting::CursorBlink, false);
    view.save(root.path(), Some(wide)).unwrap();
    let saved = TranscriptDisplay::read(root.path()).unwrap();
    assert!(saved.cursor_blink);
    assert!(!saved.wide_emoji);
    let mut other = initial;
    other.change(Setting::EmojiWidth, false);
    assert_eq!(other.value(Setting::EmojiWidth), "Wide");
    other.save(root.path(), Some(initial)).unwrap();
    let saved = TranscriptDisplay::read(root.path()).unwrap();
    assert!(saved.cursor_blink && saved.wide_emoji);
    initial.save(root.path(), Some(other)).unwrap();
    let bytes = std::fs::read(root.path().join(SETTINGS)).unwrap();
    assert_eq!(
        TranscriptDisplay::decode(&bytes).unwrap().wide_emoji,
        initial.wide_emoji
    );
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(doc.get("wide_emoji").is_none());
    assert!(TranscriptDisplay::decode(br#"{"wide_emoji":"false"}"#).is_err());
}
