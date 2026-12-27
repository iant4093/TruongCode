use super::{tests::bound, turns::by_reply, *};
use crate::tui::{
    display::TurnTokens,
    render::transcript_lines,
    state::{ToolCard, TranscriptEntry},
    theme::Theme,
};

fn prompt(state: &mut AppState) {
    state.transcript.push(TranscriptEntry::User {
        text: "Why does the parser fail?".into(),
    });
}

fn answer(state: &mut AppState, id: Uuid) {
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: id,
        text: "The **last** token.".into(),
    });
}

fn sample(state: &mut AppState, name: &str, counts: [u32; 4]) -> Uuid {
    let id = Uuid::new_v4();
    let [input_tokens, output_tokens, cache_read_tokens, cache_write_tokens] = counts;
    state.usage_step(
        id,
        name,
        TokenUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        },
        0.0,
    );
    id
}

fn screen(state: &AppState, width: usize) -> String {
    transcript_lines(state, width, &Theme::default())
        .0
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn turn_tokens_use_one_report_per_visible_step_and_normalize_inclusive_input() {
    let mut state = bound();
    state.usage.routes.insert(
        "inclusive".into(),
        Profile::new("inclusive", ProviderKind::OpenAiCompat, 200000),
    );
    prompt(&mut state);
    let id = sample(&mut state, "metered", [100, 50, 99_900, 0]);
    let mut card = ToolCard::new("read-1", "read", serde_json::json!({}));
    card.message_id = Some(id);
    answer(&mut state, id);
    state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    answer(&mut state, id);
    let last = sample(&mut state, "inclusive", [100, 50, 40, 10]);
    answer(&mut state, last);
    assert!(!screen(&state, 100).contains("Tokens "));
    state.view.turn_tokens = TurnTokens::Enabled(true);
    let compact = screen(&state, 100);
    assert!(
        compact.contains("Tokens 100,200 · 2 steps · 40.0% cached on last step"),
        "{compact}"
    );
    assert!(!compact.contains("Cached"));
    state.view.turn_tokens = TurnTokens::Verbose;
    let visible = screen(&state, 110);
    assert_eq!(visible.matches("Tokens ").count(), 1);
    let tight = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(tight.contains("Step Input Output Cached Hit Total 1 100,000 50 99,900 99.9% 100,050 2 100 50 40 40.0% 150"),"{visible}");
    assert!(!visible.contains("inclusive"));
    state.view.hide_tool_details = true;
    assert!(screen(&state, 110).contains("Tokens 100,200"));
    let other = sample(&mut state, "metered", [0, 50, 0, 0]);
    answer(&mut state, other);
    let last = screen(&state, 110);
    assert!(!last.contains("cached on last step"));
    assert!(
        last.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("3 0 50 0 — 50"),
        "{last}"
    );
}

#[test]
fn turn_tokens_bound_verbose_history_and_never_clip_numbers_at_narrow_widths() {
    let mut state = bound();
    state.view.turn_tokens = TurnTokens::Verbose;
    prompt(&mut state);
    for _ in 0..14 {
        let id = sample(
            &mut state,
            "metered",
            [u32::MAX, u32::MAX, u32::MAX, u32::MAX],
        );
        answer(&mut state, id);
    }
    let wide = screen(&state, 120);
    assert!(wide.contains("Last 12 of 14 steps"), "{wide}");
    assert_eq!(wide.matches("17,179,869,180").count(), 12);
    for width in 1..120 {
        let shown = screen(&state, width);
        if let Some((_, tail)) = shown.split_once("Tokens ") {
            assert!(tail.starts_with("240,518,168,520"));
            for line in tail.lines().skip(1) {
                assert!(line.chars().count() <= width, "{width} {line}");
            }
        }
    }
}

#[test]
fn turn_tokens_skip_hidden_history_and_do_not_transfer_reports_across_boundaries() {
    let mut state = bound();
    state.view.turn_tokens = TurnTokens::Verbose;
    let clipped = sample(&mut state, "metered", [2, 3, 11, 7]);
    answer(&mut state, clipped);
    prompt(&mut state);
    let id = sample(&mut state, "metered", [37, 1, 0, 0]);
    answer(&mut state, id);
    state.busy = true;
    assert!(by_reply(&state).is_empty());
    state.busy = false;
    assert_eq!(by_reply(&state).len(), 1);
    state.mini_replay = Some(3);
    state.mini_quiet = true;
    assert!(by_reply(&state).is_empty());
    state.mini_quiet = false;
    state.worker_parent = Some(Uuid::new_v4());
    assert!(by_reply(&state).is_empty());
    state.worker_parent = None;
    prompt(&mut state);
    answer(&mut state, id);
    let unknown = sample(&mut state, "bad\u{1b}private_model", [900, 1, 10, 9]);
    answer(&mut state, unknown);
    let known = sample(&mut state, "metered", [100, 5, 0, 5]);
    answer(&mut state, known);
    let view = screen(&state, 100);
    assert!(
        view.contains("Tokens 38") && view.contains("Tokens ≥110") && view.contains("incomplete"),
        "{view}"
    );
    assert!(
        !view.contains("private_model") && !view.contains("900") && !view.contains("Tokens 23")
    );
    state.transcript.push(TranscriptEntry::Compaction {
        summary: "compressed".into(),
    });
    let other = sample(&mut state, "metered", [11, 9, 0, 0]);
    answer(&mut state, other);
    assert!(!screen(&state, 100).contains("Tokens 20"));
}

#[test]
fn turn_tokens_refuse_inconsistent_cache_rates_and_unreported_zero_steps() {
    let mut state = bound();
    state.usage.routes.insert(
        "inclusive".into(),
        Profile::new("inclusive", ProviderKind::OpenAiCompat, 100),
    );
    state.view.turn_tokens = TurnTokens::Verbose;
    prompt(&mut state);
    let id = sample(&mut state, "inclusive", [0; 4]);
    answer(&mut state, id);
    assert!(by_reply(&state).is_empty());
    prompt(&mut state);
    let id = sample(&mut state, "inclusive", [10, 2, 9, 4]);
    answer(&mut state, id);
    let rows = by_reply(&state);
    let row = rows.get(&3).unwrap();
    assert_eq!(row.total, 12);
    assert_eq!(row.recent.back().unwrap().cached, None);
    assert!(row.recent.back().unwrap().hit().is_none());
}
