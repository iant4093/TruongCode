use super::*;
use crate::tui::state::{NoticeKind, ToolCard};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};
use std::time::Instant;
use uuid::Uuid;

fn state() -> AppState {
    let mut state = AppState::new("/search");
    state.session_id = Some(Uuid::new_v4());
    state
}
fn draw(state: &mut AppState, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, state))
        .unwrap();
    terminal.backend().buffer().clone()
}
fn screen(buffer: &Buffer) -> String {
    buffer
        .content()
        .chunks(usize::from(buffer.area.width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
fn entries(state: &AppState) -> &[usize] {
    let Overlay::Navigation { matches, .. } = &state.overlay else {
        panic!("expected Find")
    };
    matches
}

#[test]
fn unicode_case_folding_preserves_utf8_offsets_and_literal_metacharacters() {
    for (query, text, matched) in [
        ("  RÉSUMÉ  ", "開始 Résumé done", "Résumé"),
        ("[a+b]?", " [a+b]? ", "[a+b]?"),
        ("kΣ", "Kς", "Kς"),
        ("éß", "Éẞ", "Éẞ"),
        ("😺ar", "🐱😺Ar", "😺Ar"),
        ("İ", "Iİ", "İ"),
        ("abaabc", "ababaabc", "abaabc"),
    ] {
        let range = Pattern::new(query).first(text).unwrap();
        assert_eq!(&text[range], matched);
    }
    assert!(Pattern::new("i").first("İı").is_none());
    assert!(Pattern::new("a.*b").first("abc").is_none());
}

#[test]
fn snippets_center_the_real_match_and_do_not_copy_long_messages() {
    let mut state = state();
    let text = format!(
        "{}before \u{202e}résumé🌊 then {}",
        "a".repeat(2_000_000),
        "after ".repeat(100)
    );
    state.transcript.push(TranscriptEntry::User { text });
    let rows = search(&state, false, "RÉSUMÉ🌊", 70);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert!(matches!(row.text, Cow::Borrowed(_)));
    for width in [8, 14, 18, 28, 40, 80] {
        let line = row.line(true, width, &Theme::default());
        assert!(line.width() <= width);
        let plain = line.to_string();
        assert!(!plain.contains('\u{202e}'));
        if width >= 14 {
            assert!(plain.contains("résumé🌊"), "{width}: {plain}");
        }
        if width >= 40 {
            assert!(plain.contains("before") && plain.contains("then"));
        }
    }
}

#[test]
fn quiet_search_revalidates_pending_tool_text_and_hides_all_private_sources() {
    let mut state = state();
    state.mini_quiet = true;
    state.mini_replay = Some(100);
    let id = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: id,
        text: "REDACTED_PREFIX hidden suffix".into(),
    });
    state.open_navigation(false, "hidden suffix");
    assert_eq!(entries(&state), [0]);
    let mut tool = ToolCard::new(
        "call",
        "PRIVATE_TOOL",
        serde_json::json!({"raw":"PRIVATE_ARGUMENT"}),
    );
    tool.message_id = Some(id);
    state.transcript.extend([
        TranscriptEntry::Tool(Box::new(tool)),
        TranscriptEntry::Reasoning {
            message_id: id,
            text: "PRIVATE_THOUGHT".into(),
        },
        TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "public answer".into(),
        },
    ]);
    assert!(state.accept_overlay_selection().is_empty());
    assert!(entries(&state).is_empty() && state.pending_jump.is_none());
    for query in ["hidden suffix", "PRIVATE", "private_tool"] {
        state.open_navigation(false, query);
        let rendered = screen(&draw(&mut state, 88, 24));
        assert!(rendered.contains("No matching messages"));
        for private in [
            "REDACTED_PREFIX",
            "PRIVATE_ARGUMENT",
            "PRIVATE_TOOL",
            "PRIVATE_THOUGHT",
        ] {
            assert!(!rendered.contains(private));
        }
    }
    state.open_navigation(false, "");
    assert_eq!(entries(&state), [3]);
    state.mini_inspect = true;
    state.open_navigation(false, "hidden suffix");
    assert_eq!(entries(&state), [0]);
    state.mini_inspect = false;
    let rendered = screen(&draw(&mut state, 88, 24));
    assert!(!rendered.contains("REDACTED_PREFIX"));
    assert!(entries(&state).is_empty());
}

#[test]
fn folded_and_truncated_summaries_do_not_expose_their_text_in_a_hit_or_snippet() {
    let mut state = state();
    state.transcript.push(TranscriptEntry::Compaction {
        summary: format!("{}visible token\nPRIVATE_TAIL", "context\n".repeat(15)),
    });
    draw(&mut state, 100, 25);
    assert!(state.summary_preview(0));
    state.open_navigation(false, "private");
    assert!(entries(&state).is_empty());
    state.open_navigation(false, "token");
    let frame = draw(&mut state, 100, 25);
    assert_eq!(entries(&state), [0]);
    assert!(!screen(&frame).contains("PRIVATE_TAIL"));
    state.folded_summaries.insert(0, true);
    let frame = draw(&mut state, 100, 25);
    assert!(entries(&state).is_empty());
    assert!(!screen(&frame).contains("visible token"));
}

#[test]
fn super_find_highlights_context_and_checks_owner_without_reading_drafts_or_secrets() {
    let mut state = state();
    state.transcript.extend([
        TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: format!("{}context marker tail", "prefix ".repeat(65)),
        },
        TranscriptEntry::Notice {
            kind: NoticeKind::Info,
            text: "notice marker".into(),
        },
    ]);
    state.composer.set_text("draft marker");
    let key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::SUPER);
    assert!(state
        .handle_key_with_recall(key, Instant::now(), || panic!("credential lookup"))
        .is_empty());
    state.handle_paste("MARKER");
    let frame = draw(&mut state, 72, 20);
    assert_eq!(entries(&state), [0]);
    assert!(screen(&frame).contains("context marker tail"));
    let highlight: String = frame
        .content()
        .iter()
        .filter(|cell| {
            cell.modifier.contains(Modifier::UNDERLINED) && cell.bg == Theme::default().accent
        })
        .map(|cell| cell.symbol())
        .collect();
    assert!(highlight.contains("marker"));
    state.open_navigation(false, "PRIVATE_QUERY");
    state.transcript_epoch += 1;
    assert!(!screen(&draw(&mut state, 72, 20)).contains("PRIVATE_QUERY"));
    assert!(state.accept_overlay_selection().is_empty());
    assert!(state.overlay.is_none() && state.pending_jump.is_none());
    state.open_navigation(false, "marker");
    state.session_id = Some(Uuid::new_v4());
    state.edit_navigation(Some("l"));
    assert!(state.overlay.is_none());
    assert_eq!(state.composer.text(), "draft marker");
}
#[test]
fn clipped_diff_fences_never_match_the_unpainted_tail() {
    let mut state = state();
    state.view.diff_wrap = crate::tui::display::DiffWrap::Off;
    let fenced = TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: format!("```diff\n+ token {}PRIVATE_TAIL\n```", "x".repeat(140)),
    };
    state.transcript.push(fenced);
    draw(&mut state, 70, 16);
    state.open_navigation(false, "private");
    assert!(entries(&state).is_empty());
    state.open_navigation(false, "token");
    let frame = draw(&mut state, 70, 16);
    assert!(!screen(&frame).contains("PRIVATE_TAIL"));
    assert_eq!(entries(&state), [0]);
    state.view.diff_wrap = crate::tui::display::DiffWrap::Word;
    state.open_navigation(false, "private");
    assert_eq!(entries(&state), [0]);
}

fn press(state: &mut AppState, code: KeyCode, modifiers: KeyModifiers) {
    let effects =
        state.handle_key_with_recall(KeyEvent::new(code, modifiers), Instant::now(), || {
            panic!("unexpected credential lookup")
        });
    assert!(effects.is_empty());
}

fn marked(buffer: &Buffer, skip_footer: usize) -> String {
    buffer
        .content()
        .chunks(usize::from(buffer.area.width))
        .take(usize::from(buffer.area.height).saturating_sub(skip_footer))
        .flatten()
        .filter(|cell| {
            cell.modifier.contains(Modifier::UNDERLINED) && cell.bg == Theme::default().accent
        })
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn repeated_hits_cycle_in_the_same_reply_and_cancel_restores_the_old_anchor() {
    use crossterm::event::MouseEventKind;
    let mut state = state();
    state.view.mouse_capture = true;
    let lines = "ordinary paragraph\n".repeat(30);
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: format!("{lines}first **κΣ** marker\n{lines}second **κς** marker\n{lines}"),
    });
    state.composer.set_text("keep my draft");
    draw(&mut state, 58, 16);
    state.scroll_up(10);
    draw(&mut state, 58, 16);
    let anchor = (state.viewport_entry, state.viewport_line, state.scroll_back);
    state.open_navigation(false, "κσ");
    let first = draw(&mut state, 58, 16);
    assert!(screen(&first).contains("1/2"));
    assert_eq!(marked(&first, 3), "κΣ");
    press(&mut state, KeyCode::Down, KeyModifiers::NONE);
    let second = draw(&mut state, 50, 15);
    assert!(screen(&second).contains("2/2"));
    assert_eq!(marked(&second, 3), "κς");
    state.handle_paste(" ");
    assert!(screen(&draw(&mut state, 58, 16)).contains("2/2"));
    // A newer reply changes the ordinal, but not the chosen occurrence.
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "new κσ".into(),
    });
    let update = draw(&mut state, 58, 16);
    assert!(screen(&update).contains("3/3"));
    assert_eq!(marked(&update, 3), "κς");
    press(&mut state, KeyCode::Enter, KeyModifiers::SHIFT);
    assert_eq!(marked(&draw(&mut state, 58, 16), 3), "κΣ");
    press(&mut state, KeyCode::F(3), KeyModifiers::SHIFT);
    assert_eq!(marked(&draw(&mut state, 58, 16), 3), "κσ");
    state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(marked(&draw(&mut state, 58, 16), 3), "κΣ");
    press(&mut state, KeyCode::F(3), KeyModifiers::NONE);
    assert_eq!(marked(&draw(&mut state, 58, 16), 3), "κς");
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!state.follow_latest && state.overlay.is_none());
    assert_eq!(
        anchor,
        (state.viewport_entry, state.viewport_line, state.scroll_back)
    );
    let restored = draw(&mut state, 58, 16);
    assert!(marked(&restored, 0).is_empty());
    assert_eq!(
        (state.viewport_entry, state.viewport_line),
        (anchor.0, anchor.1)
    );
    assert_eq!(state.composer.text(), "keep my draft");
}

#[test]
fn find_match_keys_cycle_only_session_text_and_tab_commits_one_fresh_hit() {
    use crossterm::event::KeyEventKind;
    let none = KeyModifiers::NONE;
    for mini in [false, true] {
        let mut state = state();
        state.mini_replay = mini.then_some(20);
        state.keymap = serde_json::from_str(r#"{"session.find.next":"enter,f6","session.find.previous":"ctrl+g","prompt.steer.busy":"enter"}"#).unwrap();
        state.composer.set_text("private draft");
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "**Needle** and needle\n\n~~~ts\nconst NEEDLE = 1\n~~~".to_owned(),
        });
        state.open_navigation(false, "needle");
        press(&mut state, KeyCode::Tab, none);
        assert!(active(&state) && state.find_focus.is_none());
        let first = screen(&draw(&mut state, 132, 22));
        for expected in [
            "1/3",
            "Enter  next",
            "Tab  jump",
            "F6  next",
            "Ctrl+G  previous",
            "Shift+Enter  previous",
        ] {
            assert!(first.contains(expected), "{expected} {first}");
        }
        assert!(!first.contains("F3") && !first.contains("Enter  jump"));
        for (code, modifiers) in [
            (KeyCode::F(3), none),
            (KeyCode::F(3), KeyModifiers::SHIFT),
            (KeyCode::Tab, KeyModifiers::SHIFT),
            (KeyCode::Enter, KeyModifiers::SUPER),
        ] {
            press(&mut state, code, modifiers);
            assert!(screen(&draw(&mut state, 100, 22)).contains("1/3"));
        }
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            for code in [KeyCode::Tab, KeyCode::Enter] {
                let key = KeyEvent::new_with_kind(code, none, kind);
                assert!(state.handle_key(key, Instant::now()).is_empty());
                assert!(screen(&draw(&mut state, 100, 22)).contains("1/3"));
            }
        }
        for (key, mods, target) in [
            (KeyCode::Enter, none, "2/3"),
            (KeyCode::F(6), none, "3/3"),
            (KeyCode::Enter, none, "1/3"),
            (KeyCode::Char('g'), KeyModifiers::CONTROL, "3/3"),
            (KeyCode::Enter, KeyModifiers::SHIFT, "2/3"),
        ] {
            press(&mut state, key, mods);
            // The next occurrence has not yet been painted.
            press(&mut state, KeyCode::Tab, none);
            assert!(active(&state) && state.find_focus.is_none());
            let shown = screen(&draw(&mut state, 108, 22));
            assert!(shown.contains(target), "{target} {shown}");
        }
        state.directory_blurred = true;
        press(&mut state, KeyCode::Enter, none);
        press(&mut state, KeyCode::Tab, none);
        state.directory_blurred = false;
        assert!(screen(&draw(&mut state, 108, 22)).contains("2/3"));
        state.check_navigation_screen(ratatui::layout::Size::new(64, 17));
        press(&mut state, KeyCode::Tab, none);
        assert!(active(&state) && state.find_focus.is_none());
        let _ = draw(&mut state, 64, 17);
        let TranscriptEntry::Assistant { text, .. } = &mut state.transcript[0] else {
            unreachable!()
        };
        text.push_str("\nNEEDLE");
        press(&mut state, KeyCode::Tab, none);
        assert!(active(&state) && state.find_focus.is_none());
        assert!(screen(&draw(&mut state, 73, 18)).contains("2/4"));
        press(&mut state, KeyCode::Tab, none);
        assert!(state.overlay.is_none() && state.find_focus.is_some());
        assert_eq!(marked(&draw(&mut state, 74, 18), 0), "needle");
        assert_eq!(state.composer.text(), "private draft");
    }
}

#[test]
fn find_match_keys_hide_disabled_or_clipped_shortcuts_and_preserve_escape_and_editing() {
    let mut state = state();
    state.keymap =
        serde_json::from_str(r#"{"session.find.next":"none","session.find.previous":"shift+f6"}"#)
            .unwrap();
    state.composer.set_text("never submitted");
    state.transcript.push(TranscriptEntry::User {
        text: "yes and yes".into(),
    });
    state.open_navigation(false, "ye");
    press(&mut state, KeyCode::Char('s'), KeyModifiers::NONE);
    for width in 24..128 {
        let view = screen(&draw(&mut state, width, 18));
        assert!(
            view.contains("1/2") && view.contains("Enter  jump"),
            "{width} {view}"
        );
        assert!(!view.contains("F3") && !view.contains("Tab  jump"));
        let mut footer = view
            .lines()
            .find(|line| line.contains("Enter  jump"))
            .unwrap();
        while let Some((_, tail)) = footer.split_once("Shift") {
            assert!(
                tail.starts_with("+F6  previous") || tail.starts_with("+Enter  previous"),
                "{width} {footer}"
            );
            footer = tail;
        }
    }
    for key in [KeyCode::F(3), KeyCode::Tab] {
        press(&mut state, key, KeyModifiers::NONE);
        assert!(screen(&draw(&mut state, 110, 18)).contains("1/2"));
    }
    press(&mut state, KeyCode::F(6), KeyModifiers::SHIFT);
    assert!(screen(&draw(&mut state, 110, 18)).contains("2/2"));
    press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
    assert!(state.overlay.is_none() && state.find_focus.is_none());
    assert_eq!(state.composer.text(), "never submitted");
}

#[test]
fn navigation_overflow_cannot_match_a_clipped_query_or_a_filtered_control() {
    for mini in [false, true] {
        for timeline in [false, true] {
            let mut state = state();
            state.mini_replay = mini.then_some(8);
            state.view.fold_prompts = false;
            let prefix = "🦊".repeat(256);
            state.transcript.push(TranscriptEntry::User {
                text: format!("entry {prefix}X"),
            });
            state.composer.set_text("unchanged draft");
            state.open_navigation(timeline, &prefix);
            assert_eq!(entries(&state), [0]);
            for query in [
                format!("{prefix}Y"),
                "ent\u{202e}ry".into(),
                "en\ntry".into(),
                "en\u{1b}try".into(),
            ] {
                state.open_navigation(timeline, &query);
                assert!(entries(&state).is_empty());
                let body = screen(&draw(&mut state, 52, 14));
                assert!(
                    body.contains("Filter rejected") && body.contains("Ctrl+U"),
                    "{body}"
                );
                assert!(!body.contains("Tab Preview") && !body.contains("1 result"));
                assert!(entries(&state).is_empty());
                assert!(Preview::new(&state, 50).is_none());
                for code in [
                    KeyCode::Home,
                    KeyCode::PageDown,
                    KeyCode::Down,
                    KeyCode::Tab,
                    KeyCode::Enter,
                ] {
                    press(&mut state, code, KeyModifiers::NONE);
                }
                assert!(state.pending_jump.is_none() && state.find_focus.is_none());
                assert!(entries(&state).is_empty());
                press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
                assert!(state.overlay.is_none() && state.composer.text() == "unchanged draft");
            }
        }
    }
}

#[test]
fn navigation_overflow_checks_the_whole_command_and_clear_cannot_transfer_ownership() {
    for name in ["find", "timeline"] {
        let mut state = state();
        state.transcript.push(TranscriptEntry::User {
            text: "entry".into(),
        });
        for invalid in [
            "\nentry".to_owned(),
            " entry\r".into(),
            format!(" entry{}", " ".repeat(252)),
        ] {
            state.composer.set_text(&format!("/{name}{invalid}"));
            assert_eq!(state.typed_navigation(), Some(Vec::new()));
            assert!(state.composer.is_empty());
            assert!(entries(&state).is_empty());
            let page = screen(&draw(&mut state, 24, 10));
            assert!(
                page.contains("Ctrl+U") && page.contains("Filter rejected"),
                "{page}"
            );
            state.transcript_epoch = state.transcript_epoch.wrapping_add(1);
            press(&mut state, KeyCode::Char('u'), KeyModifiers::CONTROL);
            assert!(state.overlay.is_none() && state.pending_jump.is_none());
        }
        state.composer.set_text(&format!("/{name}  entry "));
        assert_eq!(state.typed_navigation(), Some(Vec::new()));
        assert_eq!(entries(&state), [0]);
    }
}

#[test]
fn navigation_overflow_requires_deliberate_clear_and_repaint_before_enter() {
    use crossterm::event::KeyEventKind;
    for timeline in [false, true] {
        let mut state = state();
        let full = format!("{}e\u{301}", "東".repeat(254));
        state
            .transcript
            .push(TranscriptEntry::User { text: full.clone() });
        for overflow in [
            "z".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
            String::from("z"),
            "z\u{2066}".into(),
        ] {
            let too_large = overflow.len() > crate::tui::paste::MAX_PASTE_BYTES;
            state.open_navigation(timeline, "");
            state.handle_paste(if too_large { "東" } else { &full });
            draw(&mut state, 80, 15);
            assert_eq!(entries(&state), [0]);
            if overflow == "z" {
                press(&mut state, KeyCode::Char('z'), KeyModifiers::NONE);
            } else {
                state.handle_paste(&overflow);
            }
            press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
            assert!(
                state.pending_jump.is_none(),
                "jumped to {:?} after {} input bytes",
                state.pending_jump,
                overflow.len()
            );
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                let key = KeyEvent::new_with_kind(KeyCode::Char('u'), KeyModifiers::CONTROL, kind);
                assert!(state.handle_key(key, Instant::now()).is_empty());
            }
            press(&mut state, KeyCode::Backspace, KeyModifiers::NONE);
            state.handle_paste("東");
            let text = screen(&draw(&mut state, 40, 12));
            assert!(text.contains("Filter rejected"), "{text}");
            assert!(entries(&state).is_empty());
            press(&mut state, KeyCode::Char('u'), KeyModifiers::CONTROL);
            press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
            assert!(state.pending_jump.is_none());
            state.handle_paste(&full);
            draw(&mut state, 74, 19);
            assert_eq!(entries(&state), [0]);
        }
        press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(state.pending_jump, Some(0));
    }
}

#[test]
fn enter_keeps_exact_utf8_hit_across_reflow_and_manual_scrolling_releases_it() {
    for mini in [false, true] {
        let mut state = state();
        state.mini_replay = mini.then_some(20);
        let long = "x".repeat(981);
        let query = "RéSuMé界q12345678901234567890";
        state.transcript.push(TranscriptEntry::User {
            text: format!("first {query}\n{long}{query}{long}"),
        });
        state.open_navigation(false, &query.to_lowercase());
        press(&mut state, KeyCode::Up, KeyModifiers::NONE);
        let narrow = draw(&mut state, 24, 14);
        assert!(screen(&narrow).contains("2/2"));
        assert_eq!(marked(&narrow, 3), query);
        press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        assert!(state.overlay.is_none() && !state.follow_latest);
        for width in [24, 88, 35, 51] {
            let screen = draw(&mut state, width, 14);
            assert_eq!(marked(&screen, 0), query, "{width}");
            assert!(state.viewport_line > 0, "{width}");
        }
        state.scroll_down(1);
        assert!(marked(&draw(&mut state, 51, 14), 0).is_empty());
    }
}

#[test]
fn committed_anchor_never_highlights_a_new_owner_or_hidden_mini_tool_turn() {
    let mut state = state();
    state.mini_quiet = true;
    state.mini_replay = Some(100);
    let id = Uuid::new_v4();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: id,
        text: "candidate hit".into(),
    });
    state.open_navigation(false, "hit");
    press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(marked(&draw(&mut state, 70, 18), 0), "hit");
    let session = state.session_id;
    state.session_id = Some(Uuid::new_v4());
    assert!(marked(&draw(&mut state, 70, 18), 0).is_empty());
    state.session_id = session;
    let mut tool = ToolCard::new("id", "read", serde_json::json!({}));
    tool.message_id = Some(id);
    state.transcript.push(TranscriptEntry::Tool(Box::new(tool)));
    let hidden = draw(&mut state, 70, 18);
    assert!(!screen(&hidden).contains("candidate") && marked(&hidden, 0).is_empty());
    state.transcript.pop();
    state.transcript_epoch += 1;
    assert!(marked(&draw(&mut state, 70, 18), 0).is_empty());
}

#[test]
fn find_tracks_git_graph_labels_or_literal_source_after_resize_in_both_layouts() {
    let text = concat!(
        "~~~mermaid\ngitGraph\ncommit id: root\nbranch topic\ncommit id: change\n",
        "checkout main\ncommit id: before\nmerge topic id: integrate\n~~~"
    );
    let label = "main:integrate";
    let command = "merge topic";
    for mini in [false, true] {
        for wrap in [
            crate::tui::display::DiffWrap::Column,
            crate::tui::display::DiffWrap::Off,
        ] {
            let mut state = state();
            state.mini_replay = mini.then_some(20);
            state.view.diff_wrap = wrap;
            state.transcript.push(TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: text.into(),
            });
            for (source, width, shown, hidden) in [
                (false, 110, label, command),
                (false, 48, command, label),
                (false, 110, label, command),
                (true, 110, command, label),
            ] {
                state.view.markdown_source = source;
                assert!(search(&state, false, hidden, width).is_empty());
                assert_eq!(search(&state, false, shown, width)[0].count, 1);
                state.open_navigation(false, shown);
                let frame = draw(&mut state, width as u16, 30);
                assert_eq!(marked(&frame, 3), shown, "{}", screen(&frame));
                assert!(!screen(&frame).contains(hidden));
            }
        }
    }
}

#[test]
fn count_occurrences_without_a_hit_allocation_per_character_or_timeline_duplicates() {
    let mut state = state();
    state.transcript.push(TranscriptEntry::User {
        text: "a".repeat(250_001),
    });
    let results = search(&state, false, "aa", 60);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].count, 125_000);
    assert_eq!(search(&state, true, "aa", 60)[0].count, 1);
}

#[test]
fn fence_heading_skips_the_language_before_prose_and_the_first_literal_code_token() {
    for mini in [false, true] {
        for wrap in [
            crate::tui::display::DiffWrap::Column,
            crate::tui::display::DiffWrap::Off,
        ] {
            let mut state = state();
            state.mini_replay = mini.then_some(20);
            state.view.diff_wrap = wrap;
            let text =
                "~~~typescript private.invalid\nconst x = 1\n~~~\n\nWe use typescript, **foo**bar.";
            state.transcript.push(TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: text.into(),
            });
            assert_eq!(search(&state, false, "typescript", 70)[0].count, 1);
            assert_eq!(search(&state, false, "foobar", 70)[0].count, 1);
            assert!(search(&state, false, "private.invalid", 70).is_empty());
            assert_eq!(
                markdown::search_text(text, false)
                    .matches("typescript")
                    .count(),
                2
            );
            state.view.markdown_source = true;
            assert_eq!(search(&state, false, "typescript", 70)[0].count, 2);
            assert_eq!(search(&state, false, "private.invalid", 70)[0].count, 1);
            state.view.markdown_source = false;
            state.transcript[0] = TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "~~~typescript\ntypescript row\n~~~\n╭─ typescript".into(),
            };
            state.open_navigation(false, "typescript");
            for width in [70, 30, 52] {
                let frame = draw(&mut state, width, 24);
                let visible = screen(&frame);
                assert!(visible.contains("1/2"), "{visible}");
                assert_eq!(marked(&frame, 3), "typescript");
                let row = visible
                    .lines()
                    .position(|line| line.contains("typescript row"))
                    .unwrap();
                let highlighted: String = frame
                    .content()
                    .chunks(usize::from(width))
                    .nth(row)
                    .unwrap()
                    .iter()
                    .filter(|cell| cell.modifier.contains(Modifier::UNDERLINED))
                    .map(|cell| cell.symbol())
                    .collect();
                assert_eq!(highlighted, "typescript", "{visible}");
            }
        }
    }
}

#[test]
fn fence_heading_never_reappears_in_clipped_summaries_or_unnamed_code() {
    let mut state = state();
    state.transcript.push(TranscriptEntry::Compaction {
        summary: format!(
            "~~~rust\nlet visible = 1;\n~~~\n~~~\nhello\n~~~\n{}PRIVATE_TAIL",
            "context\n".repeat(16)
        ),
    });
    draw(&mut state, 80, 25);
    assert!(state.summary_preview(0));
    for hidden in ["rust", "code", "PRIVATE_TAIL"] {
        state.open_navigation(false, hidden);
        let frame = draw(&mut state, 80, 25);
        assert!(entries(&state).is_empty(), "{hidden}");
        assert!(marked(&frame, 3).is_empty());
    }
    state.open_navigation(false, "visible");
    let frame = draw(&mut state, 80, 25);
    assert_eq!(marked(&frame, 3), "visible");
    assert!(!screen(&frame).contains("PRIVATE_TAIL"));
}

#[test]
fn styled_phrases_span_inline_styles_but_hidden_fence_metadata_stays_out_of_find() {
    let mut state = state();
    let filler = "prefix text\n".repeat(30);
    let text=format!("{filler}### Hello **βeta** feature\n{filler}\u{60}\u{60}\u{60}RUST private.invalid/unshown\nlet literal = \"**raw**\";\n\u{60}\u{60}\u{60}\n{filler}");
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text,
    });
    state.open_navigation(false, "HELLO ΒETA FEATURE");
    let preview = draw(&mut state, 60, 16);
    assert!(screen(&preview).contains("1/1"));
    assert_eq!(marked(&preview, 3).replace(' ', ""), "Helloβetafeature");
    state.open_navigation(false, "private.invalid");
    assert!(entries(&state).is_empty());
    let empty = screen(&draw(&mut state, 60, 16));
    assert!(empty.contains("No matching messages") && !empty.contains("/unshown"));
    state.open_navigation(false, "**raw**");
    assert_eq!(marked(&draw(&mut state, 60, 16), 3), "**raw**");
    state.view.markdown_source = true;
    state.open_navigation(false, "private.invalid");
    assert_eq!(entries(&state), [0]);
}

#[test]
fn source_and_rendered_links_search_only_their_own_displayed_text() {
    let mut state = state();
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: Uuid::new_v4(),
        text: "See [the **green** line](https://example.invalid/visible) to continue".into(),
    });
    state.open_navigation(false, "the green line");
    assert_eq!(entries(&state), [0]);
    let visible = draw(&mut state, 46, 13);
    assert_eq!(marked(&visible, 3).replace(' ', ""), "thegreenline");
    state.open_navigation(false, "](");
    assert!(entries(&state).is_empty());
    state.view.markdown_source = true;
    state.open_navigation(false, "](");
    assert_eq!(entries(&state), [0]);
}

#[test]
fn markdown_tables_find_cells_in_reading_order_after_reflow_in_both_layouts() {
    for mini in [false, true] {
        let mut state = state();
        state.mini_replay = mini.then_some(20);
        state.transcript.push(TranscriptEntry::Assistant {
            message_id:Uuid::new_v4(),
            text: "| First | Second | Third | Fourth |\n|---:|:---|:---:|---|\n| many words wrap before a **κΣ** | κς followed by more words | `a|b` | other |\nend".into()
        });
        state.open_navigation(false, "κσ");
        let preview = draw(&mut state, 43, 24);
        assert!(screen(&preview).contains("1/2"));
        assert_eq!(marked(&preview, 3), "κΣ");
        press(&mut state, KeyCode::Down, KeyModifiers::NONE);
        let preview = draw(&mut state, 43, 24);
        assert!(screen(&preview).contains("2/2"));
        assert_eq!(marked(&preview, 3), "κς");
        press(&mut state, KeyCode::Enter, KeyModifiers::NONE);
        for width in [24, 80, 41, 24] {
            let buffer = draw(&mut state, width, 30);
            assert_eq!(marked(&buffer, 0), "κς", "{mini} {width}");
            if width == 24 {
                assert!(screen(&buffer).contains("2 · κς"));
            }
        }
        state.open_navigation(false, "a|b");
        assert_eq!(marked(&draw(&mut state, 46, 24), 3), "a|b");
        for hidden in ["┬", ":---:", "2 ·"] {
            state.open_navigation(false, hidden);
            draw(&mut state, 24, 30);
            assert!(entries(&state).is_empty(), "{hidden}");
        }
        state.view.markdown_source = true;
        state.open_navigation(false, ":---:");
        assert_eq!(marked(&draw(&mut state, 80, 24), 3), ":---:");
    }
}

#[test]
fn markdown_tables_find_cannot_expose_a_clipped_cell_or_mark_a_generated_border() {
    let mut state = state();
    state.transcript.push(TranscriptEntry::Compaction {
        summary: format!(
            "{}Left | Right\n:--- | ---:\nshown | real\nhidden | PRIVATE_CELL",
            "top\n".repeat(12)
        ),
    });
    draw(&mut state, 80, 25);
    assert!(state.summary_preview(0));
    state.open_navigation(false, "real");
    let frame = draw(&mut state, 80, 25);
    assert_eq!(marked(&frame, 3), "real");
    for hidden in ["PRIVATE_CELL", "hidden", "─", "---"] {
        state.open_navigation(false, hidden);
        let frame = draw(&mut state, 80, 25);
        assert!(entries(&state).is_empty(), "{hidden}");
        assert!(marked(&frame, 3).is_empty());
    }
    // Unstyled user content that resembles a grid must retain ordinary indexing.
    state.transcript.push(TranscriptEntry::User {
        text: "│ literal ── │".into(),
    });
    state.open_navigation(false, "──");
    let frame = draw(&mut state, 80, 25);
    assert_eq!(entries(&state), [1]);
    assert_eq!(marked(&frame, 3), "──");
}
