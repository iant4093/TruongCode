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
