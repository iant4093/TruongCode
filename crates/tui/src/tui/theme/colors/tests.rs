use super::*;
use crate::tui::{
    render,
    state::{NoticeKind, Overlay, TranscriptEntry},
};
use opencode_core::permission::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, buffer::Buffer, style::Color, Terminal};
use uuid::Uuid;

fn draw(state: &mut AppState, interactive: bool) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(116, 33)).unwrap();
    terminal
        .draw(|frame| {
            if interactive {
                render::draw_interactive(frame, state)
            } else {
                render::draw(frame, state)
            }
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn compare(state: &mut AppState, interactive: bool) -> (Buffer, Buffer) {
    state.colors.choice = Some(ColorMode::Always);
    let normal = draw(state, interactive);
    state.colors.choice = Some(ColorMode::Never);
    let mono = draw(state, interactive);
    assert!(normal
        .content()
        .iter()
        .any(|cell| cell.fg == Theme::default().accent));
    for (before, after) in normal.content().iter().zip(mono.content()) {
        assert_eq!(before.symbol(), after.symbol());
        assert_eq!(after.fg, Color::Reset);
        assert_eq!(after.bg, Color::Reset);
        let mut expected = ratatui::buffer::Cell::default();
        expected.set_style(Style::reset().add_modifier(after.modifier));
        assert_eq!(after.style(), expected.style());
    }
    (normal, mono)
}

#[test]
fn explicit_color_overrides_saved_modes_and_auto_observes_nonempty_no_color() {
    use ColorMode::*;
    for (input, expected) in [
        (None, false),
        (Some(""), false),
        (Some("0"), true),
        (Some("1"), true),
    ] {
        let mut colors = LaunchColors::from_env(input.map(OsStr::new));
        assert_eq!(colors.monochrome(Auto), expected);
        assert!(colors.monochrome(Never));
        assert!(!colors.monochrome(Always));
        assert!(!colors.monochrome(Contrast));
        colors.choice = Some(Contrast);
        assert!(!colors.monochrome(Never));
        colors.choice = Some(Auto);
        assert_eq!(colors.monochrome(Never), expected);
        colors.choice = Some(Always);
        assert!(!colors.monochrome(Never));
        colors.choice = Some(Never);
        assert!(colors.monochrome(Always));
    }
}

#[test]
fn mono_frames_keep_code_text_focus_status_and_warning_cues() {
    let mut state = AppState::new(".");
    let theme = Theme::default();
    state.composer.set_text("caret 文 ↔");
    let cursor = state.composer.cursor();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "```rust\nlet value = 42;\n```\n**untouched 文**".into(),
    });
    state.push_notice(NoticeKind::Error, "danger");
    state.push_notice(NoticeKind::Warning, "check");
    for interactive in [false, true] {
        let (normal, mono) = compare(&mut state, interactive);
        let text = mono
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(text.contains("let value = 42;") && text.contains("untouched 文"));
        assert!(text.contains("danger") && text.contains("check"));
        for (color, accent) in [
            (theme.error, Modifier::UNDERLINED | Modifier::BOLD),
            (theme.warning, Modifier::UNDERLINED | Modifier::BOLD),
            (theme.border_focus, Modifier::BOLD),
        ] {
            let mut found = 0;
            for (a, b) in normal
                .content()
                .iter()
                .zip(mono.content())
                .filter(|(a, _)| a.fg == color && !a.symbol().trim().is_empty())
            {
                assert!(b.modifier.contains(accent), "{a:?} -> {b:?}");
                found += 1;
            }
            assert!(found > 0, "{color:?}");
        }
        assert!(mono
            .content()
            .iter()
            .any(|cell| cell.modifier.contains(Modifier::REVERSED)));
        assert_eq!(state.composer.cursor(), cursor);
    }
}

#[test]
fn mono_frames_keep_picker_selection_and_permission_controls_visible() {
    let mut state = AppState::new(".");
    state.overlay = Overlay::Transcript { selected: 0 };
    let (normal, mono) = compare(&mut state, true);
    let mut selected = 0;
    for (_, b) in normal
        .content()
        .iter()
        .zip(mono.content())
        .filter(|(a, _)| a.bg == Theme::default().selection_bg)
    {
        assert!(b.modifier.contains(Modifier::REVERSED | Modifier::BOLD));
        selected += 1;
    }
    assert!(selected > 6);
    state.close_overlay();
    let session_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Shell,
        target: "cargo test".to_owned(),
        description: None,
    });
    let (_, mono) = compare(&mut state, true);
    let text = mono
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    for hint in [
        "permission required",
        "cargo test",
        "allow once",
        "Esc",
        "deny",
    ] {
        assert!(text.contains(hint), "{hint}");
    }
    assert!(mono
        .content()
        .iter()
        .any(|c| c.modifier.contains(Modifier::UNDERLINED)));
    state
        .pending_permission
        .as_mut()
        .unwrap()
        .request
        .session_id = Uuid::new_v4();
    let (_, delegated) = compare(&mut state, true);
    let text = delegated
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    for hint in [
        "subagent permission",
        "cargo test",
        "allow once",
        "deny",
        "Esc",
    ] {
        assert!(text.contains(hint), "{hint}");
    }
}

#[test]
fn concurrent_terminal_edits_preserve_explicit_color_and_resets() {
    use crate::tui::display::TranscriptDisplay;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let prefs = path.join("tui-view.json");
    std::fs::write(&prefs, r#"{"mouse_capture":false}"#).unwrap();
    let old = TranscriptDisplay::load(path);
    assert!(!old.mouse_capture);
    assert_eq!(old.colors, ColorMode::Auto);
    let mut mono = old;
    mono.colors = ColorMode::Never;
    mono.save(path, Some(old)).unwrap();
    let mut other = old;
    other.animations = false;
    other.save(path, Some(old)).unwrap();
    let updated = TranscriptDisplay::load(path);
    assert_eq!(updated.colors, ColorMode::Never);
    assert!(!updated.animations && !updated.mouse_capture);
    old.save(path, Some(mono)).unwrap();
    let mut concurrent = updated;
    concurrent.scrollbar = true;
    concurrent.save(path, Some(updated)).unwrap();
    let final_view = TranscriptDisplay::load(path);
    assert!(final_view.scrollbar);
    assert!(!final_view.mouse_capture && !final_view.animations);
    assert_eq!(final_view.colors, ColorMode::Auto);
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&prefs).unwrap()).unwrap();
    assert!(raw.get("colors").is_none());
}

#[test]
fn compact_mono_permission_uses_ascii_controls_without_changing_unicode_targets() {
    let mut state = AppState::new(".");
    state.colors.choice = Some(ColorMode::Never);
    let owner = Uuid::new_v4();
    state.session_id = Some(owner);
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: owner,
        action: PermissionAction::Shell,
        target: "printf 'é→✓ · ☑'".to_owned(),
        description: Some("Keep ▲ and ▼ intact".into()),
    });
    let mut terminal = Terminal::new(TestBackend::new(50, 14)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    for value in [
        "+ permission required ",
        "printf 'é→✓ · ☑'",
        "Keep ▲ and ▼ intact",
        "allow once",
        "allow always",
        "deny",
        "Ctrl+F",
    ] {
        assert!(text.contains(value), "{value} {text}");
    }
    let (_, delegated) = compare(&mut state, true);
    let large = delegated
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(large.contains("◆ permission required"));
}

#[test]
fn automatic_mono_reflows_prompts_only_in_the_live_terminal() {
    use ColorMode::*;
    let mut colors = LaunchColors::from_env(Some(OsStr::new("1")));
    assert!(colors.monochrome(Auto));
    assert!(!colors.compact_chrome(Auto));
    assert!(colors.compact_chrome(Never));
    colors.interactive = true;
    assert!(colors.compact_chrome(Auto));
    assert!(!colors.compact_chrome(Always));
    colors.choice = Some(Always);
    assert!(!colors.compact_chrome(Never));
}

#[test]
fn contrast_improves_the_ink_muted_code_diff_and_selection_pairs() {
    let ratio = |a, b| {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let t = Theme::default();
    let pairs = [
        (t.text, t.ink),
        (t.muted, t.surface),
        (t.border, t.ink),
        (t.accent, t.surface_alt),
        (t.text, t.selection_bg),
        (t.muted, t.selection_bg),
        (t.ink, t.accent),
        (t.ink, t.explore),
        (t.reasoning, t.ink),
        (t.user, t.ink),
        (t.code_fg, t.inline_code_bg),
        (Color::Rgb(101, 115, 126), t.code_bg),
        (t.warning, t.surface),
        (t.error, t.surface),
        (t.diff_add, t.diff_add_bg),
        (t.diff_remove, t.diff_remove_bg),
        (t.diff_hunk, t.diff_hunk_bg),
    ];
    let mut terminal = Terminal::new(TestBackend::new(pairs.len() as u16, 1)).unwrap();
    terminal
        .draw(|frame| {
            for (c, (a, b)) in frame.buffer_mut().content.iter_mut().zip(pairs) {
                c.set_symbol("a").set_style(
                    Style::new()
                        .fg(a)
                        .bg(b)
                        .add_modifier(Modifier::DIM | Modifier::UNDERLINED),
                );
            }
            contrast::finish(frame);
            let first = frame.buffer_mut().clone();
            contrast::finish(frame);
            assert_eq!(frame.buffer_mut(), &first);
        })
        .unwrap();
    for ((a, b), cell) in pairs.into_iter().zip(terminal.backend().buffer().content()) {
        let current = ratio(cell.fg, cell.bg);
        assert!(
            current > ratio(a, b) && current >= 7.,
            "{a:?} on {b:?} changed to {cell:?} ratio {current}"
        );
        assert_eq!(cell.modifier, Modifier::UNDERLINED);
    }
}

#[test]
fn contrast_changes_cached_code_and_menu_colors_without_moving_text_cursor_or_changing_a_draft() {
    use crate::tui::display::Setting;
    let mut state = AppState::new(".");
    state.composer.set_text("draft with 文");
    let cursor = state.composer.cursor();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "__Keep this__\n\n```rust\nlet answer = 42; // note\n```\n".into(),
    });
    for interactive in [false, true] {
        state.view.colors = ColorMode::Always;
        let before = draw(&mut state, interactive);
        state.change_view(Setting::Colors, true);
        assert_eq!(state.view.colors, ColorMode::Contrast);
        let after = draw(&mut state, interactive);
        let mut tokens = std::collections::HashSet::new();
        for (a, b) in before.content().iter().zip(after.content()) {
            assert_eq!(a.symbol(), b.symbol());
            if a.bg == Theme::default().code_bg && !a.symbol().trim().is_empty() {
                assert_ne!(a.fg, b.fg);
                assert_ne!(a.bg, b.bg);
                tokens.insert(b.fg);
            }
        }
        assert!(tokens.len() >= 3, "syntax {tokens:?}");
        state.change_view(Setting::Colors, false);
        assert_eq!(draw(&mut state, interactive), before);
    }
    state.overlay = Overlay::Transcript { selected: 0 };
    let original = draw(&mut state, true);
    state.colors.choice = Some(ColorMode::Contrast);
    let contrast = draw(&mut state, true);
    let mut selection = 0;
    for (a, b) in original.content().iter().zip(contrast.content()) {
        assert_eq!(a.symbol(), b.symbol());
        if a.bg == Theme::default().selection_bg {
            assert_ne!(a.bg, b.bg);
            selection += 1;
        }
    }
    assert!(selection > 0);
    assert_eq!(state.composer.cursor(), cursor);
    assert_eq!(state.composer.text(), "draft with 文");
}

fn luminance(color: Color) -> f64 {
    let Color::Rgb(r, g, b) = color else {
        panic!("expected RGB")
    };
    let linear = |c: u8| {
        let x = f64::from(c) / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

#[test]
fn light_auto_requires_an_unambiguous_terminal_hint_and_preserves_explicit_overrides() {
    use ColorMode::*;
    for input in ["0;15", "0;7", "8;default;15", "0;255", "232;231", "0; 250 "] {
        assert!(light::background_hint(Some(input)), "{input}");
    }
    for input in [
        "15",
        "0;0;15",
        "0;default",
        "7;0",
        "7;8",
        "15;15",
        "0;256",
        "15;234",
        "15;0;15;0",
        "x;7",
        "0;\x1b]10;15",
        "0;9999999999999999999999999999999",
    ] {
        assert!(!light::background_hint(Some(input)), "{input:?}");
    }
    assert!(!light::background_hint(None));
    let mut launch = LaunchColors {
        light_background: true,
        ..Default::default()
    };
    assert_eq!(launch.active(Auto), Light);
    assert_eq!(launch.active(Always), Always);
    launch.no_color = true;
    assert_eq!(launch.active(Auto), Never);
    assert_eq!(launch.active(Light), Light);
    launch.choice = Some(Auto);
    assert_eq!(launch.active(Light), Never);
    launch.choice = Some(Light);
    assert_eq!(launch.active(Never), Light);
    assert!(!launch.compact_chrome(Never));
}

#[test]
fn copper_tide_light_keeps_text_readable_on_canvas_selection_and_diff_surfaces() {
    let t = Theme::default();
    let labels = [
        t.text,
        t.muted,
        t.user,
        t.accent,
        t.accent_soft,
        t.secondary,
        t.warning,
        t.success,
        t.error,
        t.explore,
        t.reasoning,
        t.code_fg,
        t.diff_remove,
    ];
    let surfaces = [
        t.ink,
        t.surface,
        t.surface_alt,
        t.selection_bg,
        t.diff_add_bg,
        t.diff_remove_bg,
        t.diff_hunk_bg,
        t.code_bg,
        t.inline_code_bg,
    ];
    let mut terminal =
        Terminal::new(TestBackend::new(labels.len() as u16, surfaces.len() as u16)).unwrap();
    terminal
        .draw(|frame| {
            for (cell, (fg, bg)) in frame.buffer_mut().content.iter_mut().zip(
                surfaces
                    .into_iter()
                    .flat_map(|bg| labels.into_iter().map(move |fg| (fg, bg))),
            ) {
                cell.set_symbol("L").set_fg(fg).set_bg(bg);
            }
            light::finish(frame);
        })
        .unwrap();
    for cell in terminal.backend().buffer().content() {
        let contrast = (luminance(cell.bg) + 0.05) / (luminance(cell.fg) + 0.05);
        assert!(contrast >= 4.5, "{cell:?} ratio {contrast}");
    }
}

#[test]
fn copper_tide_light_preserves_the_draft_and_cached_syntax_through_a_preview_and_cancel() {
    use crate::tui::display::Setting;
    let mut state = AppState::new(".");
    state.composer.set_text("draft 文");
    let cursor = state.composer.cursor();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "```rust\nlet answer = 42; // note λ\n```\n".into(),
    });
    for interactive in [false, true] {
        state.view.colors = ColorMode::Contrast;
        let before = draw(&mut state, interactive);
        state.change_view(Setting::Colors, true);
        assert_eq!(state.view.colors, ColorMode::Light);
        let after = draw(&mut state, interactive);
        let mut syntax = std::collections::HashSet::new();
        for (previous, cell) in before.content().iter().zip(after.content()) {
            assert_eq!(previous.symbol(), cell.symbol());
            if cell.bg == Color::Rgb(239, 241, 246) && !cell.symbol().trim().is_empty() {
                assert!((luminance(cell.bg) + 0.05) / (luminance(cell.fg) + 0.05) >= 4.5);
                syntax.insert(cell.fg);
            }
        }
        assert!(syntax.len() >= 3, "{syntax:?}");
        state.view.colors = ColorMode::Always;
        state.open_themes("light");
        assert_eq!(state.frame_colors(), ColorMode::Light);
        assert_eq!(state.view.colors, ColorMode::Always);
        state.overlay = Overlay::None;
        assert_eq!(state.frame_colors(), ColorMode::Always);
        assert_eq!(state.composer.cursor(), cursor);
        assert_eq!(state.composer.text(), "draft 文");
    }
}

#[test]
fn theme_actions_follow_automatic_color_and_respect_mono_and_launch_flags() {
    use ColorMode::*;
    use ModeAction::*;
    for (light, auto, opposite) in [(false, Always, Light), (true, Light, Always)] {
        let mut state = AppState::new(".");
        state.colors = LaunchColors {
            light_background: light,
            ..LaunchColors::from_env(None)
        };
        state.view.colors = Auto;
        let original = state.view;
        assert_eq!(Lock.label(&state), "Lock theme mode");
        Lock.apply(&mut state);
        assert_eq!(state.view.colors, auto);
        assert_eq!(Lock.label(&state), "Unlock theme mode");
        state.colors.light_background = !light;
        assert_eq!(state.colors.active(state.view.colors), auto);
        Lock.apply(&mut state);
        assert_eq!(state.view, original);
        assert_eq!(state.colors.active(state.view.colors), opposite);
        Switch.apply(&mut state);
        assert_eq!(state.view.colors, auto);
        Switch.apply(&mut state);
        assert_eq!(state.view.colors, opposite);
        state.colors = LaunchColors::from_env(Some(OsStr::new("1")));
        state.view.colors = Auto;
        Switch.apply(&mut state);
        assert_eq!(state.view, original);
        assert_eq!(state.colors.active(state.view.colors), Never);
        Lock.apply(&mut state);
        assert_eq!(state.view.colors, Never);
        Lock.apply(&mut state);
        assert_eq!(state.view, original);
        for flag in [Never, Always, Light, Contrast, Auto] {
            state.colors.choice = Some(flag);
            assert!(Switch.blocked(&state).is_some());
            assert!(Lock.blocked(&state).is_some());
            Switch.apply(&mut state);
            Lock.apply(&mut state);
            assert_eq!(state.view, original);
        }
    }
}

#[test]
fn system_palette_keeps_native_surfaces_semantic_slots_and_selection_cues() {
    use Color::{Indexed, Reset, Rgb};
    let t = Theme::default();
    let pairs = [
        (t.text, t.ink, Reset),
        (t.code_fg, t.code_bg, Reset),
        (t.accent, t.surface, Indexed(5)),
        (t.secondary, t.surface_alt, Indexed(6)),
        (t.diff_add, t.diff_add_bg, Indexed(2)),
        (t.diff_remove, t.diff_remove_bg, Indexed(1)),
        (t.diff_hunk, t.diff_hunk_bg, Indexed(6)),
        (t.warning, t.surface, Indexed(3)),
        (t.error, t.surface, Indexed(1)),
        (t.user, t.surface, Indexed(4)),
        (t.ink, t.success, Indexed(2)),
        (t.text, t.selection_bg, Reset),
        (Rgb(170, 170, 168), t.code_bg, Reset),
        (Rgb(236, 52, 28), t.code_bg, Indexed(1)),
        (Indexed(46), t.code_bg, Indexed(2)),
        (Indexed(244), t.code_bg, Reset),
    ];
    let mut term = Terminal::new(TestBackend::new(pairs.len() as u16, 1)).unwrap();
    term.draw(|frame| {
        for (cell, (fg, bg, _)) in frame.buffer_mut().content.iter_mut().zip(pairs) {
            cell.set_symbol("a").set_style(
                Style::new()
                    .fg(fg)
                    .bg(bg)
                    .add_modifier(Modifier::UNDERLINED | Modifier::DIM),
            );
            cell.underline_color = t.user;
        }
        system::finish(frame);
        let first = frame.buffer_mut().clone();
        system::finish(frame);
        assert_eq!(frame.buffer_mut(), &first);
    })
    .unwrap();
    for ((fg, bg, expected), cell) in pairs.into_iter().zip(term.backend().buffer().content()) {
        assert_eq!(
            (cell.fg, cell.bg, cell.underline_color),
            (expected, Reset, Indexed(4))
        );
        assert!(cell.modifier.contains(Modifier::UNDERLINED));
        let reversed = bg == t.selection_bg || bg == t.success;
        assert_eq!(cell.modifier.contains(Modifier::REVERSED), reversed);
        if reversed || fg == t.error || fg == t.warning || fg == t.accent {
            assert!(cell.modifier.contains(Modifier::BOLD));
            assert!(!cell.modifier.contains(Modifier::DIM));
        }
    }
}

#[test]
fn system_theme_preview_and_launch_override_leave_copper_tide_preferences_intact() {
    let mut state = AppState::new(".");
    state.colors = LaunchColors::from_env(None);
    state.composer.set_text("Never lose my selection");
    let original = draw(&mut state, true);
    for query in ["system", "ansi", "terminal palette"] {
        state.open_themes(query);
        assert_eq!(state.frame_colors(), ColorMode::System);
        let preview = draw(&mut state, true);
        assert!(preview.content().iter().all(|cell| cell.bg == Color::Reset));
        assert!(preview
            .content()
            .iter()
            .any(|cell| cell.fg == Color::Indexed(5)));
        state.overlay = Overlay::None;
        assert_eq!(state.view.colors, ColorMode::Auto);
        assert_eq!(draw(&mut state, true), original);
    }
    use crate::tui::display::Setting;
    for mode in [
        ColorMode::Never,
        ColorMode::System,
        ColorMode::Light,
        ColorMode::Contrast,
        ColorMode::Always,
        ColorMode::Auto,
    ] {
        state.change_view(Setting::Colors, false);
        assert_eq!(state.view.colors, mode);
    }
    state.view.colors = ColorMode::System;
    state.colors.choice = Some(ColorMode::Always);
    assert_eq!(draw(&mut state, true), original);
    assert_eq!(state.view.colors, ColorMode::System);
}
