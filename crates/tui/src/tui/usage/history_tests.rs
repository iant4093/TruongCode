use super::*;
use crate::tui::{completions::SlashCommand, render, state::ToolCard, usage::Profile};
use opencode_core::{Message, MessagePart, ProviderKind, Role, TokenUsage};
use ratatui::{backend::TestBackend, Terminal};
use std::time::Instant;

fn chat() -> AppState {
    let mut state = AppState::new("workspace");
    state.session_id = Some(Uuid::new_v4());
    for (id, kind) in [
        ("cached", ProviderKind::Anthropic),
        ("inclusive", ProviderKind::OpenAiCompat),
    ] {
        state
            .usage
            .routes
            .insert(id.to_owned(), Profile::new(id, kind, 100));
    }
    state
}

fn reply(s: &mut AppState, model: &str) -> Uuid {
    measured_reply(
        s,
        model,
        TokenUsage {
            input_tokens: 20,
            output_tokens: 5,
            cache_read_tokens: 10,
            cache_write_tokens: 3,
        },
    )
}

fn measured_reply(s: &mut AppState, model: &str, usage: TokenUsage) -> Uuid {
    let id = Uuid::new_v4();
    s.transcript.push(TranscriptEntry::Assistant {
        message_id: id,
        text: "visible reply".into(),
    });
    s.usage_step(id, model, usage, 0.1234);
    id
}

fn view(s: &AppState) -> &History {
    let Overlay::UsageHistory(menu) = &s.overlay else {
        panic!("missing history")
    };
    menu
}
fn key(s: &mut AppState, code: KeyCode) {
    assert!(s
        .handle_key(KeyEvent::new(code, KeyModifiers::NONE), Instant::now())
        .is_empty());
}
fn screen(s: &mut AppState, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| render::draw_interactive(f, s)).unwrap();
    term.backend()
        .buffer()
        .content()
        .chunks(usize::from(w))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn terminal_usage_history_reports_actual_independent_context_and_jumps_without_sending() {
    let mut state = chat();
    reply(&mut state, "cached");
    let second = reply(&mut state, "inclusive");
    state.transcript.push(TranscriptEntry::Assistant {
        message_id: second,
        text: "continued".into(),
    });
    state.usage_step(second, "inclusive", TokenUsage::default(), 9.0);
    state.composer.set_text("/usage history");
    key(&mut state, KeyCode::Enter);
    assert!(state.composer.is_empty());
    assert_eq!(state.tokens.steps, 2);
    assert_eq!(view(&state).len(), 2);
    let full = screen(&mut state, 100, 30);
    assert!(
        full.contains("Step usage · 1 / 2")
            && full.contains("Context 25 / 100")
            && full.contains("Cache 10 read / 3 written")
            && full.contains("$0.1234"),
        "{full}"
    );
    key(&mut state, KeyCode::Down);
    let narrow = screen(&mut state, 48, 18);
    assert!(
        narrow.contains("Context 38 / 100") && narrow.contains("In 33 · Out 5"),
        "{narrow}"
    );
    key(&mut state, KeyCode::Enter);
    assert!(state.overlay.is_none());
    assert_eq!(state.pending_jump, Some(0));
    assert_eq!(state.navigation_cursor, Some(0));
}

#[test]
fn history_meter_reserves_the_last_cell_and_reports_exact_window_space() {
    for (tokens, rate, filled, space) in [
        (1, "<1%", 1, "199999 left"),
        (100000, "50%", 6, "100000 left"),
        (184000, "92%", 11, "16000 left"),
        (199999, ">99%", 11, "1 left"),
        (200000, "100%", 12, "0 left"),
        (200001, ">100%", 12, "1 over"),
        (240000, "120%", 12, "40000 over"),
    ] {
        let mut s = crate::tui::usage::tests::bound();
        measured_reply(
            &mut s,
            "metered",
            TokenUsage {
                input_tokens: tokens,
                ..TokenUsage::default()
            },
        );
        assert_eq!(s.meter().unwrap().context, rate);
        assert!(s
            .usage_details()
            .contains(&format!("{rate} of 200000 model tokens · {space}")));
        s.open_usage_history();
        let bar = "━".repeat(filled) + &"·".repeat(12 - filled);
        for (width, height) in [(62, 8), (92, 25)] {
            let frame = screen(&mut s, width, height);
            assert!(frame.contains(&format!(" {rate}  {bar}")), "{frame}");
            assert!(
                frame.contains(&format!("Context {tokens} / 200000 · {space}")),
                "{frame}"
            );
        }
    }
}

#[test]
fn history_narrow_window_details_keep_the_limit_and_step_selection_on_resize() {
    let mut s = chat();
    s.usage.routes.insert(
        "large".into(),
        Profile::new("large", ProviderKind::Anthropic, 200000),
    );
    reply(&mut s, "cached");
    measured_reply(
        &mut s,
        "large",
        TokenUsage {
            input_tokens: 180000,
            output_tokens: 1000,
            cache_read_tokens: 3000,
            ..Default::default()
        },
    );
    s.open_usage_history();
    for width in [25, 26, 27, 37, 61] {
        let frame = screen(&mut s, width, 20);
        let pair = if width < 27 {
            "Ctx 184000/200000"
        } else {
            "Context 184000 / 200000"
        };
        assert!(
            frame.contains(pair) && frame.contains("16000 left"),
            "{frame}"
        );
        assert!(frame.contains("92%") && !frame.contains('━'), "{frame}");
        assert_eq!(view(&s).selected, 0);
    }
    assert!(screen(&mut s, 25, 8).contains("Ctx 184000/200000"));
    assert!(screen(&mut s, 24, 8).contains("Resize for usage"));
    key(&mut s, KeyCode::Down);
    let prior = screen(&mut s, 48, 18);
    assert!(prior.contains("Context 38 / 100 · 62 left"), "{prior}");
    key(&mut s, KeyCode::Enter);
    assert_eq!(s.pending_jump, Some(0));
}

#[test]
fn history_keeps_extreme_context_counters_whole_in_a_compact_panel() {
    let mut s = chat();
    s.usage.routes.insert(
        "large".into(),
        Profile::new("large", ProviderKind::Anthropic, u32::MAX),
    );
    measured_reply(
        &mut s,
        "large",
        TokenUsage {
            input_tokens: u32::MAX,
            output_tokens: u32::MAX,
            cache_read_tokens: u32::MAX,
            cache_write_tokens: u32::MAX,
        },
    );
    s.open_usage_history();
    let frame = screen(&mut s, 25, 20);
    assert!(
        frame.contains("Window 4294967295") && frame.contains("Used 17179869180"),
        "{frame}"
    );
    assert!(screen(&mut s, 26, 8).contains("17179869180/4294967295"));
}

#[test]
fn history_never_infers_remaining_space_from_unknown_windows_or_missing_counts() {
    for (window, input, pair) in [(0, 45, "45 / —"), (200000, 0, "— / 200000")] {
        let mut s = chat();
        s.usage.routes.insert(
            "known".into(),
            Profile::new("known", ProviderKind::Anthropic, window),
        );
        measured_reply(
            &mut s,
            "known",
            TokenUsage {
                input_tokens: input,
                ..Default::default()
            },
        );
        s.open_usage_history();
        for width in [25, 92] {
            let frame = screen(&mut s, width, 20);
            assert!(frame.contains(&format!("Context {pair}")), "{frame}");
            assert!(
                !frame.contains(" left") && !frame.contains(" over") && !frame.contains('━'),
                "{frame}"
            );
        }
    }
}

#[test]
fn usage_history_restore_and_live_deduplicate_and_never_display_foreign_model_ids() {
    let mut s = chat();
    let session = s.session_id.unwrap();
    for (role, id) in [
        (Role::User, session),
        (Role::Assistant, Uuid::new_v4()),
        (Role::Assistant, session),
    ] {
        let mut message = Message::text(id, role, "reply", 0);
        message.parts.push(MessagePart::StepMeta {
            model_id: "private\x1b[2J".into(),
            input_tokens: 30,
            output_tokens: 1,
            cache_read_tokens: 20,
            cache_write_tokens: 0,
            cost_usd: f64::NAN,
        });
        s.transcript.push(TranscriptEntry::Assistant {
            message_id: message.id,
            text: "ok".into(),
        });
        s.restore_usage(&message);
        s.restore_usage(&message);
        if role == Role::Assistant && id == session {
            s.usage_step(message.id, "cached", TokenUsage::default(), 1.);
        }
    }
    s.open_usage_history();
    assert_eq!(s.tokens.steps, 1);
    assert_eq!(view(&s).len(), 1);
    let display = screen(&mut s, 91, 24);
    assert!(
        display.contains("Unknown model") && display.contains("Context — / —"),
        "{display}"
    );
    assert!(!display.contains("private") && !display.contains("NaN"));
    assert!(!format!("{:?}", s.overlay).contains("private"));
}

#[test]
fn history_rechecks_the_session_epoch_and_exact_target_before_jumping() {
    for change in 0..4 {
        let mut state = chat();
        reply(&mut state, "cached");
        state.open_usage_history();
        match change {
            0 => state.transcript_epoch += 1,
            1 => state.session_id = Some(Uuid::new_v4()),
            2 => {
                state.transcript[0] = TranscriptEntry::User {
                    text: "different".into(),
                }
            }
            _ => state.cancelling = true,
        }
        state.usage_history_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(state.overlay.is_none());
        assert_eq!(state.pending_jump, None);
    }
}

#[test]
fn history_excludes_private_and_unloaded_mini_steps_and_targets_visible_tool_cards() {
    let mut state = chat();
    let first = reply(&mut state, "cached");
    let mut tool = ToolCard::new("call", "edit", serde_json::json!({}));
    tool.message_id = Some(first);
    state.transcript.clear();
    state.transcript.push(TranscriptEntry::Tool(Box::new(tool)));
    let hidden = reply(&mut state, "cached");
    let mut tool = ToolCard::new("call2", "read", serde_json::json!({}));
    tool.message_id = Some(hidden);
    state.transcript.push(TranscriptEntry::Tool(Box::new(tool)));
    state.usage_step(Uuid::new_v4(), "cached", TokenUsage::default(), 0.);
    state.mini_replay = Some(3);
    state.mini_quiet = true;
    state.open_usage_history();
    assert_eq!(view(&state).len(), 0);
    assert!(screen(&mut state, 80, 17).contains("No usage reported"));
    key(&mut state, KeyCode::Esc);
    state.mini_quiet = false;
    state.open_usage_history();
    assert_eq!(view(&state).len(), 2);
    key(&mut state, KeyCode::End);
    key(&mut state, KeyCode::Enter);
    assert_eq!(state.pending_jump, Some(0));
    assert_eq!(state.selected_tool, Some(0));
}

#[test]
fn history_respects_custom_aliases_and_preserves_multiline_and_off_cursor_drafts() {
    let mut state = chat();
    state
        .commands
        .push(SlashCommand::custom("usage", "custom", "prompt"));
    state.composer.set_text("/usage history");
    assert_eq!(state.typed_navigation(), None);
    assert_eq!(state.composer.text(), "/usage history");
    state.composer.set_text("/status history\n");
    assert_eq!(state.typed_navigation(), Some(vec![]));
    assert!(!state.overlay.is_modal());
    assert_eq!(state.composer.text(), "/status history\n");
    state.composer.set_text("/status history");
    key(&mut state, KeyCode::Left);
    assert_eq!(state.typed_navigation(), Some(vec![]));
    assert_eq!(state.composer.text(), "/status history");
    assert!(!state.overlay.is_modal());
}

#[test]
fn history_handles_paging_resizing_and_wide_model_labels_without_unbounded_rendering() {
    let mut state = chat();
    let label = "雪\u{202e}🧊".repeat(160);
    state.usage.routes.insert(
        "wide".into(),
        Profile::new(&label, ProviderKind::Anthropic, 0),
    );
    for _ in 0..45 {
        reply(&mut state, "wide");
    }
    state.open_usage_history();
    key(&mut state, KeyCode::PageDown);
    assert_eq!(view(&state).selected, 8);
    state.move_overlay_selection(3);
    assert_eq!(view(&state).selected, 11);
    for (w, h) in [(16, 5), (34, 11), (49, 16), (82, 22), (172, 40)] {
        let display = screen(&mut state, w, h);
        assert!(!display.contains('\u{202e}'));
        if w >= 49 {
            assert!(
                display.contains("12 / 45") && display.contains('雪'),
                "{display}"
            );
        }
    }
    key(&mut state, KeyCode::Home);
    assert_eq!(view(&state).selected, 0);
    key(&mut state, KeyCode::End);
    assert_eq!(view(&state).selected, 44);
    key(&mut state, KeyCode::Esc);
    assert_eq!(state.pending_jump, None);
}

#[test]
fn estimated_categories_are_separate_from_usage_and_follow_only_the_selected_visible_step() {
    let mut s = chat();
    reply(&mut s, "cached");
    let id = reply(&mut s, "inclusive");
    let estimate = opencode_core::agent::ContextEstimate {
        instructions: 11,
        tool_definitions: 12,
        conversation: 13,
        tool_inputs: 14,
        file_results: 15,
        worker_results: 16,
        tool_results: 17,
        media: 18,
        summaries: 19,
        ..Default::default()
    };
    s.usage.reports.get_mut(&id).unwrap().estimate = Some(Box::new(estimate));
    let cost = s.tokens.cost_usd;
    s.composer.set_text("/usage history");
    key(&mut s, KeyCode::Enter);
    let normal = screen(&mut s, 90, 25);
    assert!(
        normal.contains("Tab for estimate") && normal.contains("Context 25 / 100"),
        "{normal}"
    );
    key(&mut s, KeyCode::Tab);
    for width in [28, 40, 92] {
        let details = screen(&mut s, width, 20);
        for piece in [
            "Estimated input",
            "Instructions",
            "Tool schemas",
            "Conversation",
            "Workers",
            "Media",
            "Summaries",
            "135",
            "Tab usage",
        ] {
            let piece = if piece == "Workers" && width >= 40 {
                "Worker results"
            } else {
                piece
            };
            assert!(details.contains(piece), "{piece}: {details}");
        }
        // Billing remains visible in the underlying status bar, never in
        // the input-only modal. Check the entire rendered panel.
        let panel_width = usize::from((width - 2).min(56));
        let panel = details
            .lines()
            .skip((20 - 15) / 2)
            .take(15)
            .map(|row| {
                row.chars()
                    .skip((usize::from(width) - panel_width) / 2)
                    .take(panel_width)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            panel.contains("Estimated input")
                && panel.contains("Tab usage")
                && !panel.contains('$'),
            "{panel} on {details}"
        );
    }
    assert!(screen(&mut s, 35, 8).contains("Resize"));
    assert_eq!(s.tokens.cost_usd, cost);
    assert_eq!(s.tokens.steps, 2);
    key(&mut s, KeyCode::Down);
    assert!(!view(&s).estimate_open);
    assert!(view(&s).estimate(&s).is_none());
    key(&mut s, KeyCode::Tab);
    assert!(screen(&mut s, 90, 25).contains("Context 38 / 100"));
    key(&mut s, KeyCode::Up);
    key(&mut s, KeyCode::Tab);
    assert!(view(&s).estimate_open);
    s.transcript.clear();
    assert!(!screen(&mut s, 90, 25).contains("Estimated input"));
    assert!(view(&s).estimate(&s).is_none());
}

#[test]
fn replayed_step_preserves_only_the_owned_pending_estimate_and_never_rebills() {
    use opencode_core::{agent::ContextEstimate, AgentEvent, TurnStopReason};
    let estimate = ContextEstimate {
        conversation: 19,
        ..Default::default()
    };
    for measured in [false, true] {
        let mut s = chat();
        let session_id = s.session_id.unwrap();
        let past = Uuid::new_v4();
        let current = Uuid::new_v4();
        let usage = if measured {
            TokenUsage {
                input_tokens: 12,
                output_tokens: 3,
                ..Default::default()
            }
        } else {
            TokenUsage::default()
        };
        let report = |message_id, cost_usd| AgentEvent::StepFinished {
            session_id,
            message_id,
            model_id: "inclusive".into(),
            step: 1,
            usage,
            cost_usd,
        };
        s.busy = true;
        s.apply_event(&report(past, 0.125));
        let previous = s.tokens;
        s.transcript.push(TranscriptEntry::Assistant {
            message_id: current,
            text: "new reply".into(),
        });
        s.apply_event(&AgentEvent::ContextEstimated {
            session_id,
            message_id: current,
            estimate,
        });
        for _ in 0..2 {
            s.apply_event(&report(past, 99.0));
            assert_eq!(s.tokens, previous);
            assert!(s.usage.awaiting_step_receipt());
        }
        s.apply_event(&report(current, 0.25));
        assert!(!s.usage.awaiting_step_receipt());
        s.apply_event(&report(current, 99.0));
        s.apply_event(&AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        });
        assert_eq!(s.usage.reports[&past].cost, Some(0.125));
        assert!(s.usage.reports[&past].estimate.is_none());
        assert_eq!(s.usage.reports[&current].cost, Some(0.25));
        assert_eq!(s.tokens.steps, 2);
        assert_eq!(s.tokens.cost_usd, 0.375);
        assert_eq!(s.tokens.input_tokens, 2 * u64::from(usage.input_tokens));
        assert_eq!(s.tokens.output_tokens, 2 * u64::from(usage.output_tokens));
        s.open_usage_history();
        assert_eq!(view(&s).estimate(&s), Some(estimate));
        assert!(screen(&mut s, 90, 25).contains("Tab for estimate"));
    }
}

#[test]
fn replayed_step_rejects_estimate_after_cancellation_or_an_invalidated_owner() {
    use opencode_core::{agent::ContextEstimate, AgentEvent};
    for fault in ["cancel", "idle", "worker", "changed owner", "new report"] {
        let mut s = chat();
        let past = reply(&mut s, "inclusive");
        let session_id = s.session_id.unwrap();
        let current = Uuid::new_v4();
        s.busy = true;
        s.stage_estimate(
            session_id,
            current,
            ContextEstimate {
                conversation: 13,
                ..Default::default()
            },
        );
        assert!(s.usage.awaiting_step_receipt());
        match fault {
            "cancel" => s.cancelling = true,
            "idle" => s.busy = false,
            "worker" => s.worker_parent = Some(Uuid::new_v4()),
            "changed owner" => s.session_id = Some(Uuid::new_v4()),
            _ => {}
        }
        s.apply_event(&AgentEvent::StepFinished {
            session_id: s.session_id.unwrap(),
            message_id: if fault == "new report" {
                Uuid::new_v4()
            } else {
                past
            },
            model_id: "inclusive".into(),
            step: 1,
            usage: Default::default(),
            cost_usd: 0.5,
        });
        assert!(!s.usage.awaiting_step_receipt(), "{fault}");
        assert_eq!(s.tokens.steps, if fault == "new report" { 2 } else { 1 });
        s.busy = true;
        s.cancelling = false;
        s.worker_parent = None;
        s.session_id = Some(session_id);
        s.live_usage_step(current, "inclusive", Default::default(), 0.0);
        assert!(s.usage.reports[&current].estimate.is_none(), "{fault}");
    }
}

#[test]
fn only_a_live_exact_success_can_adopt_request_estimates() {
    use opencode_core::{agent::ContextEstimate, AgentEvent};
    let estimate = ContextEstimate {
        conversation: 18,
        ..ContextEstimate::default()
    };
    for case in [
        "live",
        "cancel",
        "foreign",
        "restored",
        "lag",
        "compacted",
        "miss",
        "finished",
        "idle",
        "duplicate",
        "changed",
        "reset",
    ] {
        let mut s = chat();
        let owner = s.session_id.unwrap();
        let id = Uuid::new_v4();
        let meta = AgentEvent::ContextEstimated {
            session_id: if case == "foreign" {
                Uuid::new_v4()
            } else {
                owner
            },
            message_id: if case == "miss" { Uuid::new_v4() } else { id },
            estimate,
        };
        let finished = AgentEvent::StepFinished {
            session_id: owner,
            message_id: id,
            model_id: "inclusive".into(),
            step: 1,
            usage: TokenUsage {
                input_tokens: 9,
                output_tokens: 1,
                ..TokenUsage::default()
            },
            cost_usd: 0.25,
        };
        s.busy = case != "idle";
        if case == "duplicate" {
            s.apply_event(&finished);
        }
        s.apply_event(&meta);
        if case != "duplicate" {
            assert_eq!(s.tokens.steps, 0);
            assert_eq!(s.tokens.cost_usd, 0.);
            assert!(s.transcript.is_empty());
        }
        match case {
            "cancel" => s.cancelling = true,
            "restored" => {
                let mut message = Message::text(owner, Role::Assistant, "reply", 0);
                message.id = id;
                message
                    .parts
                    .push(MessagePart::step_meta("inclusive", 9, 1, 0, 0, 0.25));
                s.restore_usage(&message);
            }
            "lag" => s.usage.missed(),
            "compacted" => s.usage.compacted(Uuid::new_v4()),
            "finished" => {
                s.finish_turn_with_error("interrupted");
                s.busy = true;
            }
            "idle" => s.busy = true,
            "changed" => s.usage.changed(),
            "reset" => s.usage.reset(),
            _ => {}
        }
        s.apply_event(&finished);
        let report = s.usage.reports.get(&id).unwrap();
        assert_eq!(
            report.estimate.as_deref(),
            (case == "live").then_some(&estimate),
            "{case}"
        );
        assert_eq!(report.usage.input_tokens, 9);
        assert_eq!(s.tokens.steps, 1);
        assert_eq!(s.tokens.cost_usd, 0.25);
        assert!(s.usage.pending_estimate.is_none(), "{case}");
    }
}

#[test]
fn estimated_input_sources_fit_or_regroup_without_losing_a_token() {
    let mut s = chat();
    let id = reply(&mut s, "inclusive");
    let estimate = opencode_core::agent::ContextEstimate {
        instructions: 11,
        tool_definitions: 12,
        conversation: 13,
        tool_inputs: 14,
        file_results: 15,
        worker_results: 16,
        tool_results: 17,
        media: 18,
        summaries: 19,
        reasoning: 20,
        shell_results: 21,
        web_results: 22,
        skill_results: 23,
        resource_results: 24,
    };
    s.usage.reports.get_mut(&id).unwrap().estimate = Some(Box::new(estimate));
    s.composer.set_text("/usage history");
    key(&mut s, KeyCode::Enter);
    key(&mut s, KeyCode::Tab);
    for (width, height) in [(28, 20), (40, 20), (90, 25), (70, 14), (38, 13), (41, 20)] {
        let text = screen(&mut s, width, height);
        let check = |name: &str, value: &str| {
            assert!(
                text.lines().any(|line| line
                    .split_once(name)
                    .is_some_and(|(_, tail)| tail.trim_start().starts_with(value))),
                "missing {name} {value} in {text}"
            );
        };
        check("Total", "245");
        assert!(text.contains("Tab usage"), "{text}");
        if height >= 18 {
            check("Reasoning", "20");
            check("Shell output", "21");
            check("Web results", "22");
            check("Skills", "23");
            check(
                if width < 29 {
                    "MCP data"
                } else {
                    "MCP resources"
                },
                "24",
            );
            check("Conversation", "13");
            check("Other tools", "17");
        } else {
            assert!(text.contains("grouped"), "{text}");
            check("Conversation", "33");
            check("Other tools", "107");
            assert!(!text.contains("Shell output"), "{text}");
        }
    }
    assert_eq!(view(&s).estimate(&s), Some(estimate));
}

#[test]
fn history_prices_fit_both_widths_and_distinguish_zero_invalid_and_tiny_receipts() {
    let mut state = chat();
    assert_eq!(state.total_cost(4), "$0.0000");
    assert!(!state.usage_details().contains("without a reported price"));
    for amount in [f64::NAN, 0.0, 0.000038] {
        let id = Uuid::new_v4();
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: id,
            text: "fixture".into(),
        });
        state.usage_step(
            id,
            "cached",
            TokenUsage {
                input_tokens: 12,
                output_tokens: 1,
                ..Default::default()
            },
            amount,
        );
    }
    state.open_usage_history();
    let history = view(&state);
    assert_eq!(history.len(), 3);
    for (row, price) in ["<$0.0001", "unpriced", "—"].into_iter().enumerate() {
        assert_eq!(history.sample(&state, row).unwrap().cost(), price);
    }
    for width in [48, 92] {
        let display = screen(&mut state, width, 18);
        assert!(
            display.contains("<$0.0001") && display.contains("unpriced"),
            "{display}"
        );
        assert!(!display.contains("$0.0000") && !display.contains("NaN"));
    }
    assert!(state.usage_details().contains("cost unavailable"));
    assert!(!state.usage_details().contains("partial cost"));
    assert_eq!(money(0.0001, 4), "$0.0001");
    assert_eq!(money(0.00001, 5), "$0.00001");
    assert_eq!(money(0.00000001, 5), "<$0.00001");
}
