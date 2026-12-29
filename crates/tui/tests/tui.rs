//! Deterministic integration tests for the T2.E2 Ratatui interface.
//!
//! No real terminal, TTY, network or API key is required:
//!
//! * rendering runs against `ratatui::backend::TestBackend` and inspects the
//!   cell buffer (text + colors);
//! * the event reducer and key handling are pure state transitions;
//! * the permission modal is wired to a real `PermissionEngine` over an
//!   `EventBus`, proving `y` / `a` / `n` / `Esc` reach the right decision path;
//! * `undo_last_snapshot` runs against a real `Runtime` with SQLite and the
//!   hidden-directory snapshot manager in private temp roots.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::Color;
use ratatui::Terminal;
use tempfile::TempDir;
use uuid::Uuid;

use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::file_tracker::FileTracker;
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester,
};
use opencode_core::snapshot::SnapshotManager;
use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::EnvSecretScope;
use opencode_storage::repository::SessionRecord;
use opencode_tui::questions::{
    PendingQuestion, QuestionAnswerInput, QuestionOption, QuestionPrompt, QuestionResolution,
    QuestionResolved,
};
use opencode_tui::runtime::{Runtime, RuntimeOptions};
use opencode_tui::secrets::{PendingSecretRequest, SecretRequestResolution, SecretRequestResolved};
use opencode_tui::tui::completions::{
    filter_files, fuzzy_match, list_workspace_files, tui_builtin_commands, SlashCommand,
    MAX_WORKSPACE_FILES,
};
use opencode_tui::tui::input::KEY_BINDINGS;
use opencode_tui::tui::markdown;
use opencode_tui::tui::render;
use opencode_tui::tui::state::{
    AgentChoice, AppState, Effect, NoticeKind, Overlay, PermissionModal, ToolStatus,
    TranscriptEntry,
};
use opencode_tui::tui::terminal::TerminalGuard;
use opencode_tui::tui::theme::Theme;
use opencode_tui::tui::{undo_last_snapshot, UndoError};

#[path = "tui/snapshot_owner.rs"]
mod snapshot_owner;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn model_spec(id: &str) -> ModelSpec {
    ModelSpec {
        id: id.to_owned(),
        provider: "anthropic".to_owned(),
        context_window: 200_000,
        max_input: None,
        max_output: 16_384,
        supports_thinking: false,
        reasoning_efforts: None,
        retired_replacement: None,
        input_media: None,
        supports_tools: None,
        release: None,
        edit_tools: None,
        supports_caching: false,
        input_cost_per_mtok: 1.0,
        output_cost_per_mtok: 2.0,
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn press_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn ctrl(ch: char) -> KeyEvent {
    press_mod(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn type_text(state: &mut AppState, text: &str, now: Instant) {
    for ch in text.chars() {
        state.handle_key(press(KeyCode::Char(ch)), now);
    }
}

/// Base state with a model catalog, slash palette and workspace files.
fn dashboard_state() -> AppState {
    let session = Uuid::new_v4();
    let mut state = AppState::new("/tmp/opencode-workbench")
        .with_mode(AgentMode::Build)
        .with_model("test-model")
        .with_catalog(vec![model_spec("test-model"), model_spec("other-model")])
        .with_commands(tui_builtin_commands())
        .with_workspace_files(vec![
            "README.md".to_owned(),
            "crates/tui/src/main.rs".to_owned(),
            "crates/tui/src/render.rs".to_owned(),
            "crates/tui/src/tui.rs".to_owned(),
        ]);
    state.session_id = Some(session);
    state.session_title = "Fix the greeting".to_owned();
    state
}

fn agent_row(id: &str, description: &str, model: &str, tools: &str, primary: bool) -> AgentChoice {
    AgentChoice {
        id: id.to_owned(),
        description: description.to_owned(),
        model: model.to_owned(),
        tools: tools.to_owned(),
        primary,
    }
}

/// T98 state: Build + a custom primary (`coach`) + a subagent-only definition
/// (`reviewer`), plus custom commands exercising agent/model/subtask hints and
/// validation failures.
fn agent_dashboard_state() -> AppState {
    let mut commands = tui_builtin_commands();
    let mut review = SlashCommand::custom(
        "review",
        "Review the pending diff",
        "Review this carefully: $ARGUMENTS",
    );
    review.agent = Some("coach".to_owned());
    review.model = Some("other-model".to_owned());
    commands.push(review);
    commands.push(SlashCommand::custom(
        "standup",
        "Standup summary",
        "Summarize today.",
    ));
    let mut child = SlashCommand::custom("child", "Run a child task", "Explore: $ARGUMENTS");
    child.agent = Some("explore".to_owned());
    child.subtask = true;
    commands.push(child);
    let mut bad_agent = SlashCommand::custom("bad-agent", "Bad agent", "Nope");
    bad_agent.agent = Some("ghost".to_owned());
    commands.push(bad_agent);
    let mut bad_model = SlashCommand::custom("bad-model", "Bad model", "Nope");
    bad_model.model = Some("ghost-model".to_owned());
    commands.push(bad_model);
    let mut plan_subtask = SlashCommand::custom("plan-subtask", "Plan child", "Nope");
    plan_subtask.agent = Some("plan".to_owned());
    plan_subtask.subtask = true;
    commands.push(plan_subtask);
    let mut sub_main = SlashCommand::custom("sub-main", "Sub main", "Nope");
    sub_main.agent = Some("reviewer".to_owned());
    commands.push(sub_main);
    dashboard_state().with_commands(commands).with_agents(vec![
        agent_row(
            "build",
            "Default coding agent",
            "test-model",
            "Full toolset",
            true,
        ),
        agent_row(
            "coach",
            "Coach description",
            "other-model",
            "Only: read, glob",
            true,
        ),
        agent_row(
            "reviewer",
            "Reviewer description",
            "test-model",
            "Only: read",
            false,
        ),
    ])
}

/// State populated through the same key/event paths the live app uses: a sent
/// prompt, streamed reasoning + Markdown, an edit tool card with a unified
/// diff, one `StepFinished` and `TurnFinished`.
fn populated_state() -> AppState {
    let mut state = dashboard_state();
    let session = state.session_id.expect("session id");
    let now = Instant::now();
    type_text(&mut state, "Please update greeting.txt", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::SendPrompt("Please update greeting.txt".to_owned())]
    );
    let message = Uuid::new_v4();
    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id: session,
        message_id: message,
        delta: "The user wants a friendlier greeting.".to_owned(),
    });
    state.apply_event(&AgentEvent::TextDelta {
        session_id: session,
        message_id: message,
        delta: "## Plan\n\nI will edit `greeting.txt`.\n\n".to_owned(),
    });
    state.apply_event(&AgentEvent::TextDelta {
        session_id: session,
        message_id: message,
        delta: "- Keep it short\n- Run the check".to_owned(),
    });
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: session,
        message_id: message,
        call_id: "call-1".to_owned(),
        name: "edit".to_owned(),
        arguments: serde_json::json!({"path": "greeting.txt"}),
    });
    state.apply_event(&AgentEvent::ToolCallProgress {
        session_id: session,
        call_id: "call-1".to_owned(),
        delta: "applying patch".to_owned(),
    });
    state.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: session,
        message_id: message,
        call_id: "call-1".to_owned(),
        name: "edit".to_owned(),
        output: "edited greeting.txt".to_owned(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: Some(
            "--- a/greeting.txt\n+++ b/greeting.txt\n@@ -1,2 +1,2 @@\n-hello world\n+hello friend\n"
                .to_owned(),
        ),
        images: Vec::new(),
    });
    state.apply_event(&AgentEvent::StepFinished {
        session_id: session,
        message_id: message,
        step: 1,
        model_id: "test-model".to_owned(),
        usage: opencode_core::message::TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            ..Default::default()
        },
        cost_usd: 0.0042,
    });
    state.apply_event(&AgentEvent::TurnFinished {
        session_id: session,
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    state
}

fn render_at(state: &AppState, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, state))
        .expect("draw test frame");
    terminal.backend().buffer().clone()
}

fn render_with_cursor(state: &AppState, width: u16, height: u16) -> (Buffer, bool, Position) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, state))
        .expect("draw test frame");
    let backend = terminal.backend();
    (
        backend.buffer().clone(),
        backend.cursor_visible(),
        backend.cursor_position(),
    )
}

fn buffer_text(buffer: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let mut line = String::new();
        for x in 0..buffer.area.width {
            if let Some(cell) = buffer.cell((x, y)) {
                line.push_str(cell.symbol());
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn assert_contains(text: &str, needles: &[&str], context: &str) {
    for needle in needles {
        assert!(
            text.contains(needle),
            "{context}: expected rendered text to contain {needle:?}\n--- rendered ---\n{text}"
        );
    }
}

/// Find the first cell with `symbol` on a row whose text contains `row_contains`.
fn find_cell(buffer: &Buffer, row_contains: &str, symbol: &str) -> Option<(Color, Color)> {
    for y in 0..buffer.area.height {
        let mut row = String::new();
        for x in 0..buffer.area.width {
            if let Some(cell) = buffer.cell((x, y)) {
                row.push_str(cell.symbol());
            }
        }
        if !row.contains(row_contains) {
            continue;
        }
        for x in 0..buffer.area.width {
            if let Some(cell) = buffer.cell((x, y)) {
                if cell.symbol() == symbol {
                    return Some((cell.fg, cell.bg));
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 1. Rendering with TestBackend
// ---------------------------------------------------------------------------

#[test]
fn dashboard_render_shows_status_transcript_cards_and_footer() {
    let state = populated_state();
    let buffer = render_at(&state, 150, 40);
    let text = buffer_text(&buffer);
    assert_contains(
        &text,
        &[
            "opencode-rs",
            "BUILD",
            "test-model",
            "tok 120",
            "$0.0042",
            "opencode-workbench",
            "Fix the greeting",
            "you",
            "Please update greeting.txt",
            "thinking",
            "The user wants a friendlier greeting.",
            "assistant",
            "Plan",
            "I will edit greeting.txt.",
            "Keep it short",
            "Run the check",
            "edit",
            "greeting.txt",
            "hello friend",
            "hello world",
            "Turn complete · 1 step",
            "prompt",
            "Ask opencode-rs",
            "Tab",
            "Enter",
            "Shift+Enter",
            "Ctrl+N",
            "Ctrl+L",
            "Ctrl+U",
            "help",
            "quit",
        ],
        "populated dashboard",
    );

    // Diff rows are tinted full-width: additions green, removals red.
    let theme = Theme::default();
    assert_eq!(
        find_cell(&buffer, "+hello friend", "+"),
        Some((theme.diff_add, theme.diff_add_bg)),
        "added diff line should use the green diff colors"
    );
    assert_eq!(
        find_cell(&buffer, "-hello world", "-"),
        Some((theme.diff_remove, theme.diff_remove_bg)),
        "removed diff line should use the red diff colors"
    );

    // PLAN mode badge.
    let mut plan_state = populated_state();
    plan_state.mode = AgentMode::Plan;
    let plan_text = buffer_text(&render_at(&plan_state, 150, 40));
    assert_contains(&plan_text, &["PLAN", "test-model"], "plan mode status");
}

#[test]
fn empty_state_renders_welcome_workspace_model_and_hints() {
    let mut state = AppState::new("/tmp/opencode-workbench")
        .with_mode(AgentMode::Plan)
        .with_model("test-model")
        .with_commands(tui_builtin_commands());
    state.session_id = Some(Uuid::new_v4());
    let buffer = render_at(&state, 140, 32);
    let text = buffer_text(&buffer);
    assert_contains(
        &text,
        &[
            "opencode-rs",
            "local coding workbench",
            "/tmp/opencode-workbench",
            "test-model",
            "PLAN",
            "Start with a prompt",
            "/plan",
            "/model",
            "/sessions",
            "@file",
            "?",
            "Tab",
            "Enter",
            "Ctrl+N",
        ],
        "empty state welcome",
    );
}

#[test]
fn empty_home_stacks_the_wordmark_below_44_cells_and_shows_the_release_when_wide() {
    let mut state = AppState::new("/tmp/workbench").with_model("test-model");
    state.session_id = Some(Uuid::new_v4());
    let version = format!("opencode-rs {}", opencode_tui::cli::CLI_VERSION);
    let theme = Theme::default();
    for width in [43, 44, 100] {
        let lines = render::transcript_lines(&state, width, &theme).0;
        if width < 44 {
            assert_eq!(lines[0].to_string(), " Truong");
            assert_eq!(lines[1].to_string(), " Code");
            assert!(!lines.iter().any(|l| l.to_string().contains(&version)));
        } else {
            assert_eq!(lines[0].to_string(), "  TruongCode");
            assert_eq!(lines.last().unwrap().to_string().trim(), version);
        }
        assert!(lines
            .iter()
            .any(|l| l.to_string().contains("Start with a prompt")));
    }
    let wide = buffer_text(&render_at(&state, 120, 32));
    assert_contains(
        &wide,
        &["TruongCode", &version, "Start with a prompt", "test-model"],
        "wide home",
    );
    let short = buffer_text(&render_at(&state, 85, 12));
    assert!(short.contains("TruongCode"), "{short}");
    let compact = buffer_text(&render_at(&state, 40, 20));
    assert!(compact.lines().any(|l| l.trim() == "Truong"), "{compact}");
    assert!(compact.lines().any(|l| l.trim() == "Code"), "{compact}");
    assert!(!compact.contains(&version), "{compact}");
}

#[test]
fn empty_home_fits_every_row_and_never_emits_controls_from_long_unicode_labels() {
    let state = AppState::new(format!("/tmp/{}-suffix", "👩‍💻橋".repeat(20))).with_model(format!(
        "unsafe\u{1b}]0;bad\u{7}\n\u{202e}{}-model",
        "界".repeat(128)
    ));
    let complete = format!("  workspace  {}", state.workspace_root.display());
    let natural = ratatui::text::Span::raw(complete.as_str()).width();
    assert!(natural > 44 && natural < 132);
    for width in 1..=132 {
        let lines = render::transcript_lines(&state, width, &Theme::default()).0;
        for line in lines {
            assert!(line.width() <= width, "over {width} cells: {line}");
            let visible = line.to_string();
            assert!(!visible.chars().any(|c| c.is_control() || c == '\u{202e}'));
            if width >= 44 && visible.contains("workspace") {
                assert!(visible.ends_with("-suffix"), "{visible}");
                if width < natural {
                    assert!(
                        visible.contains('…'),
                        "missing truncation at {width}: {visible}"
                    );
                } else {
                    assert_eq!(visible, complete, "unnecessary truncation at {width}");
                }
            }
        }
    }
}

#[test]
fn very_small_terminals_do_not_panic_in_any_overlay_state() {
    let mut typed = dashboard_state();
    type_text(&mut typed, "hello world\nsecond line", Instant::now());
    let mut slash = dashboard_state();
    type_text(&mut slash, "/pl", Instant::now());
    let mut files = dashboard_state();
    type_text(&mut files, "read @tui", Instant::now());
    let mut models = dashboard_state();
    models.open_models();
    let mut sessions = dashboard_state();
    sessions.open_sessions(vec![session_record(
        Uuid::new_v4(),
        "A session",
        AgentMode::Build,
    )]);
    let mut help = dashboard_state();
    help.open_help();
    let mut agents = agent_dashboard_state();
    agents.set_active_agent(Some("coach".to_owned()));
    agents.open_agents();
    let mut modal = dashboard_state();
    modal.pending_permission = Some(PermissionModal {
        request: PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Edit,
            target: "greeting.txt".to_owned(),
            description: None,
        },
        answered: None,
    });
    let mut busy = populated_state();
    busy.busy = true;
    busy.cancelling = true;
    busy.follow_latest = false;
    busy.scroll_back = 40;
    busy.quit_armed = true;

    let states = [
        typed, slash, files, models, sessions, agents, help, modal, busy,
    ];
    for state in &states {
        for (width, height) in [
            (1u16, 1u16),
            (2, 2),
            (4, 2),
            (5, 3),
            (8, 4),
            (12, 5),
            (20, 6),
            (30, 8),
            (40, 10),
            (60, 15),
        ] {
            let buffer = render_at(state, width, height);
            assert_eq!(buffer.area.width, width);
            assert_eq!(buffer.area.height, height);
        }
    }
    // A tiny frame is still allowed to show the status rail's brand.
    let tiny = render_at(&states[0], 20, 3);
    assert!(buffer_text(&tiny).contains("opencode"));
}

#[test]
fn busy_scrolled_and_quit_states_render_indicators() {
    let mut state = dashboard_state();
    state.busy = true;
    let busy_text = buffer_text(&render_at(&state, 140, 24));
    assert_contains(
        &busy_text,
        &["running", "running…", "cancel turn"],
        "busy state",
    );

    state.cancelling = true;
    let cancelling_text = buffer_text(&render_at(&state, 140, 24));
    assert_contains(
        &cancelling_text,
        &["cancelling", "cancelling…"],
        "cancelling state",
    );

    state.busy = false;
    state.cancelling = false;
    state.follow_latest = false;
    state.scroll_back = 12;
    let scrolled_text = buffer_text(&render_at(&state, 140, 24));
    assert_contains(&scrolled_text, &["▲ scrolled"], "scrolled state");

    state.quit_armed = true;
    let quit_text = buffer_text(&render_at(&state, 140, 24));
    assert_contains(
        &quit_text,
        &["Esc again to quit", "again to quit"],
        "quit armed state",
    );

    state.quit_armed = false;
    state.last_stop = Some(TurnStopReason::Error);
    let error_text = buffer_text(&render_at(&state, 140, 24));
    assert_contains(&error_text, &["error"], "error status");
}

// ---------------------------------------------------------------------------
// 2. Event reducer
// ---------------------------------------------------------------------------

#[test]
fn preparing_tool_input_is_visible_only_before_executing_the_call() {
    let mut state = dashboard_state();
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    state.session_id = Some(session_id);
    state.busy = true;
    state.apply_event(&AgentEvent::ToolInputProgress {
        session_id,
        message_id,
        pending_calls: 1,
        argument_bytes: 55,
    });
    let screen = |state: &AppState| buffer_text(&render_at(state, 155, 32));
    assert!(screen(&state).contains("Preparing tool call · 55 B"));
    state.cancelling = true;
    assert!(!screen(&state).contains("Preparing"));
    state.cancelling = false;
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "read-1".into(),
        name: "read".into(),
        arguments: serde_json::json!({"file_path":"demo.rs"}),
    });
    assert!(!screen(&state).contains("Preparing"));
    assert!(screen(&state).contains("demo.rs"));
}

#[test]
fn event_reducer_streams_text_reasoning_tools_usage_and_turn_end() {
    let mut state = AppState::new("/tmp/opencode-workbench").with_model("test-model");
    let session = Uuid::new_v4();
    state.session_id = Some(session);
    state.busy = true;
    let message = Uuid::new_v4();

    state.apply_event(&AgentEvent::TextDelta {
        session_id: session,
        message_id: message,
        delta: "Hel".to_owned(),
    });
    state.apply_event(&AgentEvent::TextDelta {
        session_id: session,
        message_id: message,
        delta: "lo".to_owned(),
    });
    match &state.transcript[0] {
        TranscriptEntry::Assistant { text, .. } => assert_eq!(text, "Hello"),
        other => panic!("expected assistant entry, got {other:?}"),
    }

    state.apply_event(&AgentEvent::ReasoningDelta {
        session_id: session,
        message_id: message,
        delta: "step by step".to_owned(),
    });
    match &state.transcript[1] {
        TranscriptEntry::Reasoning { text, .. } => assert_eq!(text, "step by step"),
        other => panic!("expected reasoning entry, got {other:?}"),
    }

    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: session,
        message_id: message,
        call_id: "c1".to_owned(),
        name: "edit".to_owned(),
        arguments: serde_json::json!({"path": "greeting.txt"}),
    });
    state.apply_event(&AgentEvent::ToolCallProgress {
        session_id: session,
        call_id: "c1".to_owned(),
        delta: "patching".to_owned(),
    });
    {
        let card = state.tool_card(0).expect("running card");
        assert_eq!(card.status, ToolStatus::Running);
        assert_eq!(card.progress, "patching");
        assert!(!card.expanded);
    }
    state.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: session,
        message_id: message,
        call_id: "c1".to_owned(),
        name: "edit".to_owned(),
        output: "ok".to_owned(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: Some("@@ -1 +1 @@\n-old\n+new".to_owned()),
        images: Vec::new(),
    });
    {
        let card = state.tool_card(0).expect("completed card");
        assert_eq!(card.status, ToolStatus::Completed);
        assert!(card.expanded, "diff cards expand");
        assert_eq!(card.output, "ok");
        assert!(card.diff.is_some());
        assert!(card.duration_ms.is_some());
    }

    state.apply_event(&AgentEvent::StepFinished {
        session_id: session,
        message_id: message,
        step: 1,
        model_id: "test-model".to_owned(),
        usage: opencode_core::message::TokenUsage {
            input_tokens: 70,
            output_tokens: 30,
            cache_read_tokens: 4,
            cache_write_tokens: 2,
        },
        cost_usd: 0.0123,
    });
    let totals = state.tokens;
    assert_eq!(totals.input_tokens, 70);
    assert_eq!(totals.output_tokens, 30);
    assert_eq!(totals.cache_read_tokens, 4);
    assert_eq!(totals.cache_write_tokens, 2);
    assert_eq!(totals.tokens(), 100);
    assert!((totals.cost_usd - 0.0123).abs() < 1e-12);
    assert_eq!(state.transcript.len(), 3);

    state.apply_event(&AgentEvent::TurnFinished {
        session_id: session,
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    assert!(!state.busy, "TurnFinished ends busy");
    assert_eq!(state.last_stop, Some(TurnStopReason::Completed));
    assert!(matches!(
        state.transcript.last(),
        Some(TranscriptEntry::Notice {
            kind: NoticeKind::Success,
            ..
        })
    ));

    // Rendering the reducer state keeps status, usage and diff colors.
    let buffer = render_at(&state, 120, 36);
    let text = buffer_text(&buffer);
    assert_contains(
        &text,
        &[
            "tok 100",
            "$0.0123",
            "ready",
            "edit",
            "greeting.txt",
            "+new",
            "-old",
        ],
        "reducer state render",
    );
    let theme = Theme::default();
    assert_eq!(
        find_cell(&buffer, "+new", "+"),
        Some((theme.diff_add, theme.diff_add_bg))
    );
    assert_eq!(
        find_cell(&buffer, "-old", "-"),
        Some((theme.diff_remove, theme.diff_remove_bg))
    );
}

// ---------------------------------------------------------------------------
// 3. Key handling
// ---------------------------------------------------------------------------

#[test]
fn keyboard_shortcuts_cover_mode_send_newline_cancel_and_double_tap_quit() {
    let mut state = dashboard_state();
    let now = Instant::now();

    // Tab toggles BUILD <-> PLAN.
    assert_eq!(
        state.handle_key(press(KeyCode::Tab), now),
        vec![Effect::SetMode(AgentMode::Plan)]
    );
    assert_eq!(state.mode, AgentMode::Plan);
    assert_eq!(
        state.handle_key(press(KeyCode::Tab), now),
        vec![Effect::SetMode(AgentMode::Build)]
    );

    // Multi-line composer: Enter sends, Shift/Alt+Enter insert newlines.
    type_text(&mut state, "line one", now);
    state.handle_key(press_mod(KeyCode::Enter, KeyModifiers::SHIFT), now);
    type_text(&mut state, "line two", now);
    state.handle_key(press_mod(KeyCode::Enter, KeyModifiers::ALT), now);
    type_text(&mut state, "line three", now);
    assert_eq!(state.composer.text(), "line one\nline two\nline three");
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::SendPrompt(
            "line one\nline two\nline three".to_owned()
        )]
    );
    assert!(state.composer.is_empty());
    assert!(state.busy);
    assert!(matches!(
        state.transcript.last(),
        Some(TranscriptEntry::User { text }) if text == "line one\nline two\nline three"
    ));

    // Esc while busy cancels and never quits.
    assert_eq!(
        state.handle_key(press(KeyCode::Esc), now),
        vec![Effect::CancelTurn]
    );
    assert!(state.cancelling);
    assert!(!state.quit_armed);
    assert_eq!(state.handle_key(ctrl('c'), now), vec![Effect::CancelTurn]);
    state.apply_event(&AgentEvent::TurnFinished {
        session_id: state.session_id.expect("session"),
        steps: 0,
        reason: TurnStopReason::Cancelled,
    });
    assert!(!state.busy);

    // Idle double-tap within the window quits; after it expires a new pair is needed.
    let first = Instant::now();
    assert!(state.handle_key(press(KeyCode::Esc), first).is_empty());
    assert!(state.quit_armed);
    let late = first + Duration::from_millis(1_500);
    assert!(state.handle_key(press(KeyCode::Esc), late).is_empty());
    assert_eq!(
        state.handle_key(press(KeyCode::Esc), late + Duration::from_millis(100)),
        vec![Effect::Quit]
    );
    assert!(!state.quit_armed);
}

#[test]
fn keyboard_shortcuts_cover_new_session_sessions_undo_history_and_cards() {
    let now = Instant::now();

    let mut state = dashboard_state();
    assert_eq!(state.handle_key(ctrl('n'), now), vec![Effect::NewSession]);
    assert_eq!(state.handle_key(ctrl('l'), now), vec![Effect::OpenSessions]);
    assert_eq!(state.handle_key(ctrl('r'), now), vec![Effect::OpenSessions]);
    assert_eq!(state.handle_key(ctrl('u'), now), vec![Effect::Undo]);

    // Undo is refused while a turn is active (no effect, inline notice).
    state.busy = true;
    assert!(state.handle_key(ctrl('u'), now).is_empty());
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Warning,
            ..
        }
    )));
    state.busy = false;

    // `?` opens help; Esc closes it without touching prompt text.
    state.composer.set_text("");
    assert!(state.handle_key(key_char('?'), now).is_empty());
    assert!(matches!(state.overlay, Overlay::Help));
    assert!(state.handle_key(press(KeyCode::Esc), now).is_empty());
    assert!(matches!(state.overlay, Overlay::None));
    assert!(!state.quit_armed);

    // Prompt history with Up / Down on a non-empty composer.
    state.composer.set_text("first prompt");
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::SendPrompt("first prompt".to_owned())]
    );
    state.apply_event(&AgentEvent::TurnFinished {
        session_id: state.session_id.expect("session"),
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    type_text(&mut state, "draft", now);
    state.handle_key(press(KeyCode::Up), now);
    assert_eq!(state.composer.text(), "first prompt");
    state.handle_key(press(KeyCode::Down), now);
    assert_eq!(state.composer.text(), "draft");
    state.composer.clear();

    // Tool-card selection and collapse (empty composer).
    let mut cards = dashboard_state();
    for (call_id, name) in [("c1", "read"), ("c2", "edit")] {
        cards.apply_event(&AgentEvent::ToolCallStarted {
            session_id: cards.session_id.expect("session"),
            message_id: Uuid::new_v4(),
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: serde_json::json!({"path": "greeting.txt"}),
        });
    }
    cards.handle_key(press(KeyCode::Up), now);
    assert_eq!(cards.selected_tool, Some(1));
    cards.handle_key(press(KeyCode::Enter), now);
    assert!(cards.tool_card(1).expect("card").expanded);
    cards.handle_key(press(KeyCode::Char('t')), now);
    assert!(!cards.tool_card(1).expect("card").expanded);
    cards.handle_key(ctrl('o'), now);
    assert!(cards.tool_card(1).expect("card").expanded);
    // Typing `t` with text in the composer stays text.
    cards.composer.set_text("note");
    cards.handle_key(press(KeyCode::Char('t')), now);
    assert_eq!(cards.composer.text(), "notet");
}

fn key_char(ch: char) -> KeyEvent {
    press(KeyCode::Char(ch))
}

// ---------------------------------------------------------------------------
// 4. Slash palette + model picker + help
// ---------------------------------------------------------------------------

#[test]
fn new_alias_preserves_an_existing_custom_command() {
    let now = Instant::now();
    let mut state = dashboard_state();
    state.commands.push(SlashCommand::custom(
        "new",
        "Custom command",
        "Existing template",
    ));
    type_text(&mut state, "/new", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.composer.text(), "Existing template");
}

#[test]
fn slash_palette_lists_builtins_filters_and_runs_each_command() {
    let mut state = dashboard_state().with_commands({
        let mut commands = tui_builtin_commands();
        commands.push(SlashCommand::custom(
            "review",
            "Review the pending diff",
            "Review this diff carefully: $ARGUMENTS",
        ));
        commands
    });
    let names: Vec<&str> = state
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    for expected in [
        "plan", "build", "compact", "undo", "redo", "clear", "model", "sessions", "agent",
    ] {
        assert!(names.contains(&expected), "builtin {expected} missing");
    }
    let now = Instant::now();

    // `/` opens the full palette; the popup renders every built-in.
    state.handle_key(press(KeyCode::Char('/')), now);
    match &state.overlay {
        Overlay::Slash {
            query,
            selected,
            matches,
        } => {
            assert_eq!(query, "");
            assert_eq!(*selected, 0);
            assert_eq!(matches.len(), state.commands.len());
        }
        other => panic!("expected slash popup, got {other:?}"),
    }
    let popup = buffer_text(&render_at(&state, 130, 34));
    assert_contains(
        &popup,
        &[
            "commands",
            "/plan",
            "/build",
            "/compact",
            "/undo",
            "/redo",
            "/clear",
            "/model",
            "/sessions",
            "/fork",
            "/review",
            "Review the pending diff",
            "/highlights",
            "What's new in this version",
        ],
        "slash popup",
    );

    // Typing filters; Enter executes `/plan` and switches mode.
    type_text(&mut state, "pl", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(effects, vec![Effect::SetMode(AgentMode::Plan)]);
    assert_eq!(state.mode, AgentMode::Plan);
    assert!(state.composer.is_empty());
    assert!(matches!(state.overlay, Overlay::None));

    // `/build` switches back.
    type_text(&mut state, "/build", now);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::SetMode(AgentMode::Build)]
    );
    assert_eq!(state.mode, AgentMode::Build);

    // `/compact`, `/undo`, `/redo`, `/clear`, `/sessions` map to their effects.
    for (text, expected) in [
        ("/compact", Effect::Compact),
        ("/undo", Effect::Undo),
        ("/redo", Effect::Redo),
        ("/clear", Effect::NewSession),
        ("/new", Effect::NewSession),
        ("/sessions", Effect::OpenSessions),
    ] {
        state.composer.clear();
        type_text(&mut state, text, now);
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert_eq!(effects, vec![expected], "command {text}");
        assert!(matches!(state.overlay, Overlay::None));
    }

    // `/model` opens the picker listing every catalog model; Down + Enter
    // selects the other one.
    state.composer.clear();
    type_text(&mut state, "/model", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    match &state.overlay {
        Overlay::Model { selected } => {
            assert_eq!(*selected, 0);
            assert_eq!(state.catalog_models.len(), 2);
        }
        other => panic!("expected model picker, got {other:?}"),
    }
    let picker = buffer_text(&render_at(&state, 110, 30));
    assert_contains(
        &picker,
        &[
            "switch model",
            "test-model",
            "other-model",
            "anthropic",
            "current",
        ],
        "model picker",
    );
    state.handle_key(press(KeyCode::Down), now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(effects, vec![Effect::SwitchModel("other-model".to_owned())]);
    assert!(matches!(state.overlay, Overlay::None));

    // A custom command loads its template into the composer for editing.
    state.composer.clear();
    type_text(&mut state, "/review", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(
        state.composer.text(),
        "Review this diff carefully: $ARGUMENTS"
    );
    assert!(matches!(state.overlay, Overlay::None));
}

fn released(id: &str, provider: &str, name: &str, day: &str, family: &str) -> ModelSpec {
    let mut model = model_spec(id);
    model.provider = provider.into();
    model.release = Some(opencode_core::model::ModelRelease {
        name: name.into(),
        released: day.into(),
        family: Some(family.into()),
    });
    model
}

#[test]
fn model_picker_release_search_keeps_each_active_version_and_resolves_exact_ids() {
    let old = released(
        "keep-old",
        "vercel",
        "Élan 東京",
        "2025-02-15",
        "bright-ray",
    );
    let new = released(
        "keep-new",
        "vercel",
        "Élan 東京",
        "2026-05-14",
        "bright-ray",
    );
    let mut hidden = old.clone();
    hidden.id = "never-expose".into();
    hidden.retired_replacement = Some(new.id.clone());
    let alias = released(
        "label-only",
        "different",
        "test-model",
        "2025-02-15",
        "different",
    );
    let catalog = vec![
        hidden,
        alias,
        new,
        old,
        model_spec("test-model"),
        model_spec("Test-Model"),
    ];
    let now = Instant::now();
    for (query, expected) in [
        ("VERCEL AI Gateway 2025-02", "keep-old"),
        ("BRIGHT-RAY 2026", "keep-new"),
        ("élan 東京 2025", "keep-old"),
        ("kpnw", "keep-new"),
        ("VERCEL/KEEP-OLD", "keep-old"),
        ("test-model", "test-model"),
        ("Test-Model", "Test-Model"),
        ("anthropic/Test-Model", "Test-Model"),
        ("different test-model", "label-only"),
    ] {
        let mut state = dashboard_state().with_catalog(catalog.clone());
        state.open_models();
        type_text(&mut state, query, now);
        let screen = buffer_text(&render_at(&state, 115, 22));
        assert!(
            screen.contains(expected) && !screen.contains("never-expose"),
            "{query} {screen}"
        );
        assert_eq!(
            state.handle_key(press(KeyCode::Enter), now),
            vec![Effect::SwitchModel(expected.to_string())],
            "{query} {screen}"
        );
    }
    let mut state = dashboard_state().with_catalog(catalog);
    state.open_models();
    type_text(&mut state, "2025-05", now);
    assert!(buffer_text(&render_at(&state, 110, 28)).contains("No matching models"));
    state.handle_key(press(KeyCode::Esc), now);
    state.open_models();
    type_text(&mut state, "bright-ray", now);
    let screen = buffer_text(&render_at(&state, 110, 28));
    assert_contains(
        &screen,
        &[
            "keep-old",
            "keep-new",
            "2026-05-14",
            "bright-ray",
            "Élan",
            "東",
            "京",
        ],
        "model family",
    );
    assert!(!screen.contains("never-expose"));
    state.handle_key(press(KeyCode::End), now);
    assert!(buffer_text(&render_at(&state, 110, 28)).contains("2025-02-15"));
    assert_eq!(
        state.handle_key(press(KeyCode::Tab), now),
        vec![Effect::SwitchModel("keep-old".into())]
    );
}

#[test]
fn model_picker_shows_complete_fractional_rates_or_hides_the_quote_at_every_width() {
    let mut model = model_spec("fractional");
    model.input_cost_per_mtok = 0.024;
    model.output_cost_per_mtok = 0.144;
    let mut state = dashboard_state().with_catalog(vec![model]);
    state.open_models();
    for cols in 12..=124 {
        let frame = buffer_text(&render_at(&state, cols, 18));
        // Inspect the centered picker separately from header spend.
        let picker = frame
            .lines()
            .skip(3)
            .take(12)
            .collect::<Vec<_>>()
            .join("\n");
        let shown = picker.contains("$0.024 in / $0.144 out per 1M");
        assert_eq!(
            picker.matches('$').count(),
            if shown { 2 } else { 0 },
            "{cols}: {frame}"
        );
        if cols >= 40 {
            assert!(shown, "{cols}: {frame}");
        }
    }
    let mut model = model_spec("openrouter/free");
    model.provider = "openrouter".into();
    model.input_cost_per_mtok = 0.0;
    model.output_cost_per_mtok = 0.0;
    let mut state = dashboard_state().with_catalog(vec![model]);
    state.open_models();
    let frame = buffer_text(&render_at(&state, 114, 18));
    assert!(frame.contains("Pricing unavailable"), "{frame}");
    assert!(
        !frame.contains("Free") && !frame.contains("$0.00 in"),
        "{frame}"
    );
}

#[test]
fn model_picker_release_details_resize_without_hiding_costs_or_switching_aliases() {
    let route = "provider/deployment-containing-a-long-prefix-and-a-distinct-suffix-134";
    let mut model = released(route, "anthropic", "Fjord mini", "2026-03-08", "northern");
    model.supports_tools = Some(false);
    let mut state = dashboard_state().with_catalog(vec![model, model_spec("test-model")]);
    state.open_models();
    let now = Instant::now();
    type_text(&mut state, "fj mini", now);
    let wide = buffer_text(&render_at(&state, 130, 32));
    assert_contains(
        &wide,
        &[
            route,
            "Fjord mini · northern · 2026-03-08",
            "anthropic",
            "Chat only",
            "200000 ctx",
            "16384 output",
            "$1.00 in / $2.00 out",
            "Ctrl+A Connect",
            "Ctrl+F Add favorite",
        ],
        "selected release",
    );
    let narrow = buffer_text(&render_at(&state, 40, 10));
    assert_contains(
        &narrow,
        &[
            "provider/deployment",
            "distinct-suffix-134",
            "Fjord mini",
            "2026-03-08",
            "Chat only",
            "Ctrl+A",
        ],
        "compact route",
    );
    for (width, height) in [
        (10, 4),
        (12, 6),
        (22, 9),
        (40, 8),
        (54, 10),
        (58, 11),
        (110, 28),
    ] {
        let frame = render_at(&state, width, height);
        assert_eq!(frame.area.width, width);
        assert_eq!(frame.area.height, height);
    }
    let restored = buffer_text(&render_at(&state, 130, 32));
    assert_eq!(wide, restored);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::SwitchModel(route.to_owned())]
    );
}

#[test]
fn model_picker_session_switcher_and_help_overlays_render_and_select() {
    let now = Instant::now();

    // Model picker.
    let mut state = dashboard_state();
    state.open_models();
    let picker = buffer_text(&render_at(&state, 110, 30));
    assert_contains(
        &picker,
        &["switch model", "test-model", "other-model", "current"],
        "model picker",
    );
    state.handle_key(press(KeyCode::Esc), now);
    assert!(matches!(state.overlay, Overlay::None));

    // Session switcher: newest first, current marked, select returns LoadSession.
    let current = state.session_id.expect("session");
    let newer = session_record(Uuid::new_v4(), "Newest task", AgentMode::Plan);
    let older = session_record(current, "Current task", AgentMode::Build);
    state.open_sessions(vec![newer.clone(), older.clone()]);
    let sessions = buffer_text(&render_at(&state, 130, 30));
    assert_contains(
        &sessions,
        &[
            "sessions · newest first",
            "Newest task",
            "Current task",
            "[PLAN]",
            "[BUILD]",
            "test-model",
            "current",
        ],
        "session switcher",
    );
    state.handle_key(press(KeyCode::Down), now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(effects, vec![Effect::LoadSession(older.id)]);
    assert!(matches!(state.overlay, Overlay::None));

    // Help overlay lists the keymap and slash commands; Esc closes.
    state.open_help();
    let help = buffer_text(&render_at(&state, 150, 48));
    assert_contains(
        &help,
        &[
            "help · keymap & commands",
            "Keymap",
            "Slash commands",
            "Ctrl+N",
            "Ctrl+L",
            "Ctrl+U",
            "Permission modal",
            "/plan",
            "/sessions",
            "/agent",
            "/attach",
            "/detach",
            "Press Esc to close",
        ],
        "help overlay",
    );
    assert!(state.handle_key(press(KeyCode::Esc), now).is_empty());
    assert!(matches!(state.overlay, Overlay::None));
    for (key, _) in KEY_BINDINGS {
        assert!(!key.is_empty());
    }
    let key_labels: Vec<&str> = KEY_BINDINGS.iter().map(|(key, _)| *key).collect();
    for expected in [
        "Tab",
        "Enter",
        "Shift+Enter / Alt+Enter",
        "Esc / Ctrl+C",
        "Ctrl+N",
        "Ctrl+L / Ctrl+R",
        "Ctrl+U",
        "?",
    ] {
        assert!(
            key_labels.contains(&expected),
            "missing keymap entry {expected}"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. @file fuzzy completion
// ---------------------------------------------------------------------------

#[test]
fn at_file_popup_filters_ranks_and_inserts_paths() {
    let mut state = dashboard_state();
    let now = Instant::now();

    // Pure matcher and ranking helpers.
    assert!(fuzzy_match("render", "crates/tui/src/render.rs").is_some());
    assert!(fuzzy_match("zzzz", "crates/tui/src/render.rs").is_none());
    let files: Vec<String> = ["src/main.rs", "crates/tui/src/main.rs", "README.md"]
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
    let ranked = filter_files(&files, "main", 8);
    assert_eq!(ranked.first().map(|m| m.path.as_str()), Some("src/main.rs"));
    assert_eq!(ranked.len(), 2);

    // Typing `@render` opens the popup with one fuzzy match and renders it.
    type_text(&mut state, "read @render", now);
    match &state.overlay {
        Overlay::Files {
            query,
            selected,
            matches,
            token_start,
        } => {
            assert_eq!(query, "render");
            assert_eq!(*selected, 0);
            assert_eq!(*token_start, 5);
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].path, "crates/tui/src/render.rs");
        }
        other => panic!("expected file popup, got {other:?}"),
    }
    let popup = buffer_text(&render_at(&state, 120, 32));
    assert_contains(
        &popup,
        &["@render", "crates/tui/src/render.rs", "insert path"],
        "file popup",
    );

    // Enter accepts and replaces the @token with the path + trailing space.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert!(effects.is_empty());
    assert_eq!(state.composer.text(), "read crates/tui/src/render.rs ");
    assert!(matches!(state.overlay, Overlay::None));

    // Multiple matches: Down moves the selection and Tab inserts the chosen one.
    state.composer.set_text("open @tui");
    state.refresh_completion_overlay();
    let (selected_before, expected_path) = match &state.overlay {
        Overlay::Files {
            selected, matches, ..
        } => {
            assert!(matches.len() >= 2, "expected several tui matches");
            (*selected, matches[0].path.clone())
        }
        other => panic!("expected file popup, got {other:?}"),
    };
    assert_eq!(selected_before, 0);
    state.handle_key(press(KeyCode::Down), now);
    let expected_second = match &state.overlay {
        Overlay::Files {
            selected, matches, ..
        } => {
            assert_eq!(*selected, 1);
            matches[1].path.clone()
        }
        other => panic!("expected file popup, got {other:?}"),
    };
    assert_ne!(expected_path, expected_second);
    assert!(state.handle_key(press(KeyCode::Tab), now).is_empty());
    assert_eq!(state.composer.text(), format!("open {expected_second} "));
    assert!(matches!(state.overlay, Overlay::None));

    // Esc closes the popup and leaves the typed token intact.
    state.composer.set_text("look @main");
    state.refresh_completion_overlay();
    assert!(matches!(state.overlay, Overlay::Files { .. }));
    state.handle_key(press(KeyCode::Esc), now);
    assert!(matches!(state.overlay, Overlay::None));
    assert_eq!(state.composer.text(), "look @main");
    assert!(!state.quit_armed, "Esc closing a popup must not arm quit");
}

#[test]
fn workspace_file_listing_respects_gitignore_and_limit() {
    let root = TempDir::new().expect("tempdir");
    let workspace = root.path();
    std::fs::create_dir_all(workspace.join("src")).expect("mkdir src");
    std::fs::create_dir_all(workspace.join("target")).expect("mkdir target");
    std::fs::write(workspace.join("src/main.rs"), "fn main() {}").expect("write");
    std::fs::write(workspace.join("README.md"), "# demo").expect("write");
    std::fs::write(workspace.join("target/ignored.txt"), "").expect("write");
    std::fs::write(workspace.join(".gitignore"), "target/\n").expect("write");
    let files = list_workspace_files(workspace, MAX_WORKSPACE_FILES);
    assert!(files.contains(&"src/main.rs".to_owned()));
    assert!(files.contains(&"README.md".to_owned()));
    assert!(!files.iter().any(|path| path.starts_with("target/")));
    assert_eq!(list_workspace_files(workspace, 1).len(), 1);
}

// ---------------------------------------------------------------------------
// 6. Permission modal against a real PermissionEngine
// ---------------------------------------------------------------------------

fn spawn_permission(
    engine: &Arc<PermissionEngine>,
    request: PermissionRequest,
) -> tokio::task::JoinHandle<Result<PermissionDecision, PermissionError>> {
    let engine = Arc::clone(engine);
    tokio::spawn(async move { engine.request(request).await })
}

async fn next_permission_request(
    events: &mut tokio::sync::broadcast::Receiver<AgentEvent>,
) -> PermissionRequest {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("permission event before timeout")
            .expect("event on the bus");
        if let AgentEvent::PermissionRequested { request } = event {
            return request;
        }
    }
}

async fn next_permission_resolved(
    events: &mut tokio::sync::broadcast::Receiver<AgentEvent>,
) -> (Uuid, PermissionDecision) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("permission resolved before timeout")
            .expect("event on the bus");
        if let AgentEvent::PermissionResolved {
            request_id,
            decision,
        } = event
        {
            return (request_id, decision);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_modal_renders_isolates_keys_and_answers_the_engine() {
    let bus = EventBus::new(64);
    let mut events = bus.subscribe();
    let engine = Arc::new(
        PermissionEngine::new(bus.clone(), Vec::new(), PermissionMode::Interactive)
            .expect("interactive permission engine"),
    );
    let mut state = dashboard_state();
    let session = state.session_id.expect("session id");
    state.busy = true;

    let request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session,
        action: PermissionAction::Shell,
        target: "cargo test --lib".to_owned(),
        description: Some("Run the test suite".to_owned()),
    };
    let pending = spawn_permission(&engine, request.clone());
    let presented = next_permission_request(&mut events).await;
    assert_eq!(presented.id, request.id);
    state.apply_event(&AgentEvent::PermissionRequested {
        request: presented.clone(),
    });
    assert!(state.pending_permission.is_some());

    // Modal rendering: action, target, description and the three choices.
    let modal = buffer_text(&render_at(&state, 120, 36));
    assert_contains(
        &modal,
        &[
            "permission required",
            "SHELL",
            "cargo test --lib",
            "Run the test suite",
            "allow once",
            "allow always",
            "deny",
        ],
        "permission modal",
    );
    assert!(modal.contains("y") && modal.contains("a") && modal.contains("n / Esc"));

    // While the modal is open, keys never reach the composer, mode or quit.
    let now = Instant::now();
    for ch in "hello world".chars() {
        let effects = state.handle_key(press(KeyCode::Char(ch)), now);
        assert!(effects.is_empty(), "typing must be swallowed by the modal");
    }
    assert!(state.composer.is_empty());
    assert!(state.handle_key(press(KeyCode::Tab), now).is_empty());
    assert_eq!(state.mode, AgentMode::Build);
    assert!(!state.quit_armed);
    assert!(state.pending_permission.is_some());

    // `a` -> AllowAlways through PermissionEngine::respond.
    let effects = state.handle_key(press(KeyCode::Char('a')), now);
    let (request_id, decision) = match effects.as_slice() {
        [Effect::AnswerPermission {
            request_id,
            decision,
        }] => (*request_id, *decision),
        other => panic!("unexpected effects: {other:?}"),
    };
    assert_eq!(request_id, request.id);
    assert_eq!(decision, PermissionDecision::AllowAlways);
    // Answered modal shows a pending state and ignores repeat keys.
    assert!(state.handle_key(press(KeyCode::Char('n')), now).is_empty());
    let answered_text = buffer_text(&render_at(&state, 120, 36));
    assert_contains(
        &answered_text,
        &["answered: allow always"],
        "answered modal",
    );
    assert!(engine.respond(request_id, decision).await);
    assert_eq!(
        pending
            .await
            .expect("join pending permission")
            .expect("decision"),
        PermissionDecision::AllowAlways
    );
    let (resolved_id, resolved_decision) = next_permission_resolved(&mut events).await;
    assert_eq!((resolved_id, resolved_decision), (request.id, decision));
    state.apply_event(&AgentEvent::PermissionResolved {
        request_id: resolved_id,
        decision: resolved_decision,
    });
    assert!(state.pending_permission.is_none());
    // AllowAlways installed a project-scoped allow rule for this exact target.
    assert_eq!(
        engine.evaluate(PermissionAction::Shell, "cargo test --lib"),
        PermissionEffect::Allow
    );
    let no_modal = buffer_text(&render_at(&state, 120, 36));
    assert!(!no_modal.contains("permission required"));

    // `y` -> Allow (this occurrence only).
    let request2 = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session,
        action: PermissionAction::Edit,
        target: "greeting.txt".to_owned(),
        description: None,
    };
    let pending2 = spawn_permission(&engine, request2.clone());
    let presented2 = next_permission_request(&mut events).await;
    state.apply_event(&AgentEvent::PermissionRequested {
        request: presented2.clone(),
    });
    let effects = state.handle_key(press(KeyCode::Char('y')), now);
    let (id2, decision2) = match effects.as_slice() {
        [Effect::AnswerPermission {
            request_id,
            decision,
        }] => (*request_id, *decision),
        other => panic!("unexpected effects: {other:?}"),
    };
    assert_eq!((id2, decision2), (request2.id, PermissionDecision::Allow));
    assert!(engine.respond(id2, decision2).await);
    assert_eq!(
        pending2.await.expect("join").expect("decision"),
        PermissionDecision::Allow
    );
    let (resolved2, decision2) = next_permission_resolved(&mut events).await;
    state.apply_event(&AgentEvent::PermissionResolved {
        request_id: resolved2,
        decision: decision2,
    });
    assert!(state.pending_permission.is_none());

    // `n` -> Deny.
    let request3 = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session,
        action: PermissionAction::Edit,
        target: "other.txt".to_owned(),
        description: None,
    };
    let pending3 = spawn_permission(&engine, request3.clone());
    let presented3 = next_permission_request(&mut events).await;
    state.apply_event(&AgentEvent::PermissionRequested {
        request: presented3.clone(),
    });
    let effects = state.handle_key(press(KeyCode::Char('n')), now);
    let (id3, decision3) = match effects.as_slice() {
        [Effect::AnswerPermission {
            request_id,
            decision,
        }] => (*request_id, *decision),
        other => panic!("unexpected effects: {other:?}"),
    };
    assert_eq!((id3, decision3), (request3.id, PermissionDecision::Deny));
    assert!(engine.respond(id3, decision3).await);
    assert_eq!(
        pending3.await.expect("join").expect("decision"),
        PermissionDecision::Deny
    );
    let (resolved3, decision3) = next_permission_resolved(&mut events).await;
    state.apply_event(&AgentEvent::PermissionResolved {
        request_id: resolved3,
        decision: decision3,
    });
    assert!(state.pending_permission.is_none());

    // Esc -> Deny as well.
    let request4 = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session,
        action: PermissionAction::Webfetch,
        target: "https://example.com/docs".to_owned(),
        description: None,
    };
    let pending4 = spawn_permission(&engine, request4.clone());
    let presented4 = next_permission_request(&mut events).await;
    state.apply_event(&AgentEvent::PermissionRequested {
        request: presented4.clone(),
    });
    let effects = state.handle_key(press(KeyCode::Esc), now);
    let (id4, decision4) = match effects.as_slice() {
        [Effect::AnswerPermission {
            request_id,
            decision,
        }] => (*request_id, *decision),
        other => panic!("unexpected effects: {other:?}"),
    };
    assert_eq!((id4, decision4), (request4.id, PermissionDecision::Deny));
    assert!(engine.respond(id4, decision4).await);
    assert_eq!(
        pending4.await.expect("join").expect("decision"),
        PermissionDecision::Deny
    );
    let (resolved4, decision4) = next_permission_resolved(&mut events).await;
    state.apply_event(&AgentEvent::PermissionResolved {
        request_id: resolved4,
        decision: decision4,
    });
    assert!(state.pending_permission.is_none());

    // MCP tools use the dedicated `mcp` action whose target is the namespaced
    // tool name; the modal renders "MCP" and the full target with its case and
    // hyphen preserved, and answers the engine like any other action.
    let request5 = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: session,
        action: PermissionAction::Mcp,
        target: "qastdio_get-Token".to_owned(),
        description: None,
    };
    let pending5 = spawn_permission(&engine, request5.clone());
    let presented5 = next_permission_request(&mut events).await;
    assert_eq!(presented5.action, PermissionAction::Mcp);
    assert_eq!(presented5.target, "qastdio_get-Token");
    state.apply_event(&AgentEvent::PermissionRequested {
        request: presented5.clone(),
    });
    let modal = buffer_text(&render_at(&state, 120, 36));
    assert_contains(
        &modal,
        &["MCP", "qastdio_get-Token", "allow once", "deny"],
        "MCP permission modal",
    );
    let effects = state.handle_key(press(KeyCode::Char('y')), now);
    let (id5, decision5) = match effects.as_slice() {
        [Effect::AnswerPermission {
            request_id,
            decision,
        }] => (*request_id, *decision),
        other => panic!("unexpected effects: {other:?}"),
    };
    assert_eq!((id5, decision5), (request5.id, PermissionDecision::Allow));
    assert!(engine.respond(id5, decision5).await);
    assert_eq!(
        pending5.await.expect("join").expect("decision"),
        PermissionDecision::Allow
    );
    let (resolved5, decision5) = next_permission_resolved(&mut events).await;
    state.apply_event(&AgentEvent::PermissionResolved {
        request_id: resolved5,
        decision: decision5,
    });
    assert!(state.pending_permission.is_none());

    // A request id that is no longer active is handled gracefully.
    let lost = Uuid::new_v4();
    state.permission_response_lost(lost);
    assert!(state.pending_permission.is_none());
}

// ---------------------------------------------------------------------------
// 7. Markdown / diff / wrapping helpers
// ---------------------------------------------------------------------------

#[test]
fn markdown_diff_and_code_highlight_helpers_behave() {
    let theme = Theme::default();

    // Unified diff colors: additions green, removals red, hunks mint.
    let diff = "--- a/greeting.txt\n+++ b/greeting.txt\n@@ -1,2 +1,2 @@\n-hello old\n+hello new\n unchanged";
    let lines = markdown::render_diff(diff, 60, &theme);
    let all: String = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_contains(
        &all,
        &["+hello new", "-hello old", "@@ -1,2 +1,2 @@"],
        "diff text",
    );
    let added_span = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains("hello new"))
        .expect("added span");
    assert_eq!(added_span.style.fg, Some(theme.diff_add));
    assert_eq!(added_span.style.bg, Some(theme.diff_add_bg));
    let removed_span = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains("hello old"))
        .expect("removed span");
    assert_eq!(removed_span.style.fg, Some(theme.diff_remove));
    assert_eq!(removed_span.style.bg, Some(theme.diff_remove_bg));
    let hunk_span = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains("@@"))
        .expect("hunk span");
    assert_eq!(hunk_span.style.fg, Some(theme.diff_hunk));

    // Long lines wrap in diffs and prose.
    let long_diff = format!("+{}", "q".repeat(90));
    let wrapped = markdown::render_diff(&long_diff, 24, &theme);
    assert!(wrapped.len() > 1);
    assert!(wrapped.iter().all(|line| line.width() <= 24));
    let long_prose = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
    let prose = markdown::render_markdown(long_prose, 20, &theme);
    assert!(prose.len() > 1);
    assert!(prose.iter().all(|line| line.width() <= 20));

    // Fenced code highlighting does not panic and keeps the code text; a
    // diff fence routes through the colored diff renderer.
    let markdown_text = "## Heading\n\n- item with `inline`\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n```diff\n-old\n+new\n```\n";
    let rendered = markdown::render_markdown(markdown_text, 72, &theme);
    let rendered_text: String = rendered
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_contains(
        &rendered_text,
        &[
            "Heading",
            "item with inline",
            "fn main()",
            "println!",
            "+new",
            "-old",
        ],
        "markdown helpers",
    );
    let diff_fence_added = rendered
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains("+new"))
        .expect("diff fence span");
    assert_eq!(diff_fence_added.style.fg, Some(theme.diff_add));

    // Highlighting unknown languages and an unclosed fence still renders.
    let _ = markdown::render_markdown("```nope\nx = 1\n```", 40, &theme);
    let _ = markdown::render_markdown("```\nunclosed", 40, &theme);
    let _ = markdown::highlight_code_lines("fn x() {}", Some("rust"), &theme);

    // ANSI escapes in tool output are stripped before reaching the buffer.
    let mut state = dashboard_state();
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: state.session_id.expect("session"),
        message_id: Uuid::new_v4(),
        call_id: "c".to_owned(),
        name: "bash".to_owned(),
        arguments: serde_json::json!({"command": "echo"}),
    });
    state.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: state.session_id.expect("session"),
        message_id: Uuid::new_v4(),
        call_id: "c".to_owned(),
        name: "bash".to_owned(),
        output: "\u{1b}[31mred\u{1b}[0m output".to_owned(),
        is_error: true,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: Vec::new(),
    });
    let buffer = render_at(&state, 100, 24);
    let text = buffer_text(&buffer);
    assert_contains(&text, &["[31mred[0m output"], "sanitized tool output");
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn tool_result_images_render_as_image_markers_in_tool_cards() {
    use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};

    let image = ToolResultImage::new(
        "image/png",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
        Some("browser-screenshot.png".to_owned()),
    );

    // Persisted transcript path: ToolResult images rebuild the card with the
    // image markers and expand the card so they are visible.
    let mut state = dashboard_state();
    let session = state.session_id.expect("session");
    state.load_messages(&[
        Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "c1",
                "browser_screenshot",
                serde_json::json!({}),
            )],
            1,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "c1",
                "browser_screenshot",
                "Screenshot of Fixture — 800×600, attached as tool-result image.",
                false,
                false,
                vec![image.clone()],
            )],
            2,
        ),
    ]);
    let card = state.tool_card(0).expect("tool card");
    assert_eq!(card.images, vec![image.clone()]);
    assert!(card.expanded, "image cards expand by default");
    let text = buffer_text(&render_at(&state, 120, 30));
    assert_contains(
        &text,
        &[
            "[image: browser-screenshot.png]",
            "Screenshot of Fixture — 800×600, attached as tool-result image.",
        ],
        "persisted tool-result image marker",
    );

    // Live event path: ToolCallCompleted images land on the card; an unnamed
    // image renders the bare `[image]` marker.
    let mut live = dashboard_state();
    let live_session = live.session_id.expect("session");
    live.apply_event(&AgentEvent::ToolCallStarted {
        session_id: live_session,
        message_id: Uuid::new_v4(),
        call_id: "live-shot".to_owned(),
        name: "browser_screenshot".to_owned(),
        arguments: serde_json::json!({}),
    });
    live.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: live_session,
        message_id: Uuid::new_v4(),
        call_id: "live-shot".to_owned(),
        name: "browser_screenshot".to_owned(),
        output: "Screenshot attached.".to_owned(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: vec![ToolResultImage::new("image/png", "iVBORw0KGgo=", None)],
    });
    let live_card = live.tool_card(0).expect("live card");
    assert_eq!(live_card.images.len(), 1);
    assert!(live_card.expanded);
    let live_text = buffer_text(&render_at(&live, 120, 30));
    assert_contains(
        &live_text,
        &["[image]", "Screenshot attached."],
        "live tool-result image marker",
    );
}

#[test]
fn read_tool_result_images_render_as_markers_with_the_read_output() {
    // T100: a persisted `read` of a PNG is an image-only tool result. The TUI
    // has no image renderer, so the card shows `[image: red.png]` beside the
    // `Read image successfully: …` output (mirrors the T75 marker contract).
    use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};

    let image = ToolResultImage::new(
        "image/png",
        "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGN8oKDAwMDAxAAGAA5qASS8MdRUAAAAAElFTkSuQmCC",
        Some("red.png".to_owned()),
    );
    let expected_output = "Read image successfully: red.png (image/png, 75 bytes)";
    let mut state = dashboard_state();
    let session = state.session_id.expect("session");
    state.load_messages(&[
        Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "c-read-image",
                "read",
                serde_json::json!({"path": "red.png"}),
            )],
            1,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "c-read-image",
                "read",
                expected_output,
                false,
                false,
                vec![image.clone()],
            )],
            2,
        ),
    ]);
    let card = state.tool_card(0).expect("read tool card");
    assert_eq!(card.name, "read");
    assert_eq!(card.images, vec![image]);
    assert!(card.expanded, "image-only read cards expand by default");
    let text = buffer_text(&render_at(&state, 120, 30));
    assert_contains(
        &text,
        &["read", "[image: red.png]", expected_output],
        "read image marker and text output",
    );
    // The TUI never tries to print raw image bytes or base64 data.
    assert!(
        !text.contains("iVBORw0KGgo"),
        "no base64 payload in the TUI"
    );
}

#[test]
fn read_tool_result_pdf_text_renders_page_markers_in_the_tool_card() {
    // T108: a persisted `read` of a PDF is a text-only tool result. Expanding
    // the card shows the extracted page text with `--- Page N ---` markers;
    // there is no image marker and no raw PDF/binary payload.
    use opencode_core::message::{Message, MessagePart, Role};

    let expected_output =
        "--- Page 1 ---\nT108_PDF_MARKER_7Q\n\n--- Page 2 ---\nT108_PAGE_TWO_MARKER_9X\n";
    let mut state = dashboard_state();
    let session = state.session_id.expect("session");
    state.load_messages(&[
        Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "c-read-pdf",
                "read",
                serde_json::json!({"path": "report.pdf"}),
            )],
            1,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                "c-read-pdf",
                "read",
                expected_output,
                false,
                false,
            )],
            2,
        ),
    ]);
    let card = state.tool_card(0).expect("read PDF tool card");
    assert_eq!(card.name, "read");
    assert!(card.images.is_empty(), "PDF reads are text, not images");
    assert!(!card.expanded, "text tool cards start collapsed");
    assert!(state.toggle_tool_card(0), "expand the read card");
    let text = buffer_text(&render_at(&state, 120, 30));
    assert_contains(
        &text,
        &[
            "read",
            "--- Page 1 ---",
            "T108_PDF_MARKER_7Q",
            "--- Page 2 ---",
            "T108_PAGE_TWO_MARKER_9X",
        ],
        "read PDF page markers in the tool card",
    );
    assert!(!text.contains("[image"), "a PDF read has no image marker");
    assert!(!text.contains("%PDF-"), "raw PDF bytes are never shown");

    // Live event path: the same extracted text lands on the card when
    // `tool_call_completed` arrives (no images attached).
    let mut live = dashboard_state();
    let live_session = live.session_id.expect("session");
    live.apply_event(&AgentEvent::ToolCallStarted {
        session_id: live_session,
        message_id: Uuid::new_v4(),
        call_id: "live-read-pdf".to_owned(),
        name: "read".to_owned(),
        arguments: serde_json::json!({"path": "report.pdf"}),
    });
    live.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: live_session,
        message_id: Uuid::new_v4(),
        call_id: "live-read-pdf".to_owned(),
        name: "read".to_owned(),
        output: expected_output.to_owned(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: Vec::new(),
    });
    let live_card = live.tool_card(0).expect("live read PDF card");
    assert!(live_card.images.is_empty());
    assert!(!live_card.expanded);
    assert!(live.toggle_tool_card(0));
    let live_text = buffer_text(&render_at(&live, 120, 30));
    assert_contains(
        &live_text,
        &[
            "--- Page 1 ---",
            "T108_PDF_MARKER_7Q",
            "--- Page 2 ---",
            "T108_PAGE_TWO_MARKER_9X",
        ],
        "live read PDF page markers",
    );
}

// ---------------------------------------------------------------------------
// 8. Composer layout + cursor
// ---------------------------------------------------------------------------

#[test]
fn composer_multiline_layout_places_the_cursor_and_wraps_long_input() {
    let mut state = dashboard_state();
    let now = Instant::now();
    type_text(&mut state, "first line", now);
    state.handle_key(press_mod(KeyCode::Enter, KeyModifiers::SHIFT), now);
    type_text(&mut state, "second line", now);
    let buffer = render_at(&state, 80, 24);
    let text = buffer_text(&buffer);
    assert_contains(
        &text,
        &["first line", "second line", "prompt"],
        "multiline composer",
    );

    // Layout for 80x24: status 1 + transcript 18 + composer 4 (2 rows + border)
    // + footer 1. The inner composer starts at x=1,y=20; the cursor sits after
    // "second line" on the second inner row.
    let (_, visible, position) = render_with_cursor(&state, 80, 24);
    assert!(visible, "cursor should be visible while editing");
    assert_eq!(position, Position { x: 12, y: 21 });

    // Long single-line input hard-wraps inside the composer box (does not panic).
    state.composer.set_text(&"x".repeat(90));
    let wrapped = render_at(&state, 80, 24);
    let wrapped_text = buffer_text(&wrapped);
    assert!(
        wrapped_text.contains(&"x".repeat(30)),
        "long input wrapped into rows"
    );
    let (_, visible, position) = render_with_cursor(&state, 80, 24);
    assert!(visible);
    assert!(position.x < 80 && position.y < 24);

    // While a popup is open the terminal cursor is hidden.
    state.composer.set_text("/");
    state.refresh_completion_overlay();
    let (_, visible, _) = render_with_cursor(&state, 80, 24);
    assert!(!visible, "cursor hidden while a popup owns the keyboard");
}

// ---------------------------------------------------------------------------
// 9. Terminal guard (panic-restore helper)
// ---------------------------------------------------------------------------

#[test]
fn terminal_guard_restores_exactly_once_on_drop_and_explicit_restore() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    {
        let mut guard = TerminalGuard::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!guard.is_restored());
        guard.restore();
        assert!(guard.is_restored());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    {
        let _guard = TerminalGuard::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 10. Undo against a real Runtime
// ---------------------------------------------------------------------------

fn session_record(id: Uuid, title: &str, mode: AgentMode) -> SessionRecord {
    SessionRecord {
        id,
        parent_id: None,
        title: title.to_owned(),
        workspace_path: "/tmp/opencode-workbench".to_owned(),
        mode,
        model_id: "test-model".to_owned(),
        created_at: 1,
        updated_at: 2,
    }
}

async fn temp_runtime() -> (TempDir, Runtime) {
    let root = TempDir::new().expect("temp root");
    let workspace = root.path().join("workspace");
    let config_home = root.path().join("config-home");
    let data_home = root.path().join("data-home");
    let state_home = root.path().join("state-home");
    for dir in [&workspace, &config_home, &data_home, &state_home] {
        std::fs::create_dir_all(dir).expect("create temp dir");
    }
    let models_path = root.path().join("models.toml");
    std::fs::write(
        &models_path,
        "[[providers]]\n\
         id = \"anthropic\"\n\
         kind = \"anthropic\"\n\
         base_url = \"http://127.0.0.1:9\"\n\
         api_key_env = \"ANTHROPIC_API_KEY\"\n\n\
         [[models]]\n\
         id = \"test-model\"\n\
         provider = \"anthropic\"\n\
         context_window = 200000\n\
         max_output = 16384\n\
         input_cost_per_mtok = 1.0\n\
         output_cost_per_mtok = 2.0\n",
    )
    .expect("write models.toml");
    std::fs::write(
        workspace.join("opencode.toml"),
        "default_model = \"test-model\"\n\n\
         [agents.build]\n\
         model = \"test-model\"\n\n\
         [agents.plan]\n\
         model = \"test-model\"\n\n\
         [agents.explore]\n\
         model = \"test-model\"\n",
    )
    .expect("write opencode.toml");
    let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
        .with_model_catalog(&models_path);
    paths
        .auth_store()
        .save_api_key("anthropic", "tui-test-key")
        .expect("seed temp auth");
    let runtime = Runtime::build(
        RuntimeOptions::new(&workspace)
            .with_paths(paths)
            .with_state_root(&state_home)
            .with_permission_mode(PermissionMode::Interactive),
    )
    .await
    .expect("build temp runtime");
    (root, runtime)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_last_snapshot_restores_the_workspace_through_the_runtime() {
    let (_root, runtime) = temp_runtime().await;
    let file = runtime.workspace_root.join("greeting.txt");
    std::fs::write(&file, "hello before\n").expect("write file");

    let session = runtime.create_session().expect("create session");
    let snapshot = runtime
        .snapshot_manager
        .snapshot(session.id, Uuid::new_v4(), std::slice::from_ref(&file))
        .await
        .expect("capture snapshot");
    assert_eq!(snapshot.files, vec!["greeting.txt".to_owned()]);

    // Simulate a completed edit and a tracker entry that is now stale.
    std::fs::write(&file, "hello after\n").expect("modify file");
    runtime.file_tracker.record(&file, "stale-hash");
    assert!(runtime.file_tracker.get(&file).is_some());

    let outcome = undo_last_snapshot(&runtime, session.id)
        .await
        .expect("undo succeeds");
    assert_eq!(outcome.snapshot_id, snapshot.id);
    assert_eq!(outcome.files, vec!["greeting.txt".to_owned()]);
    assert_eq!(
        std::fs::read_to_string(&file).expect("read restored file"),
        "hello before\n",
        "undo restores the file captured before the edit"
    );
    assert!(
        runtime.file_tracker.get(&file).is_none(),
        "the shared file tracker is cleared after undo"
    );

    // The workspace's own `.git` was never created or touched.
    assert!(!runtime.workspace_root.join(".git").exists());

    // A session with no snapshot yields the typed NoSnapshot error.
    let other = runtime.create_session().expect("second session");
    match undo_last_snapshot(&runtime, other.id).await {
        Err(UndoError::NoSnapshot) => {}
        other_result => panic!("expected NoSnapshot, got {other_result:?}"),
    }

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_and_session_records_round_trip_against_sqlite() {
    let (_root, runtime) = temp_runtime().await;
    let session = runtime.create_session().expect("create session");
    let messages = vec![opencode_core::message::Message::text(
        session.id,
        opencode_core::message::Role::User,
        "hello from history",
        1,
    )];
    let record = runtime
        .repository
        .get_session(session.id)
        .expect("get")
        .expect("row");
    let mut state = dashboard_state();
    state.begin_session(&record, &messages);
    assert_eq!(state.session_id, Some(session.id));
    assert_eq!(state.transcript.len(), 1);
    assert!(matches!(
        &state.transcript[0],
        TranscriptEntry::User { text } if text == "hello from history"
    ));
    let buffer = render_at(&state, 120, 24);
    assert_contains(
        &buffer_text(&buffer),
        &["hello from history", "test-model", "BUILD"],
        "loaded session render",
    );
    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// T81: background shell tool results render through the transcript
// ---------------------------------------------------------------------------

#[test]
fn background_shell_tool_results_render_as_tool_cards_in_the_transcript() {
    let mut state = dashboard_state();
    let session = state.session_id.expect("session");
    let calls: [(&str, &str, serde_json::Value, &str); 4] = [
        (
            "bg-1",
            "bash",
            serde_json::json!({"command": "sleep 2; printf 'BGDONE\\n'", "background": true}),
            "Background shell started; the command is running.\nShell ID: sh_1a2b3c4d\nPID: 4242\nStatus: running",
        ),
        (
            "bg-2",
            "bash_output",
            serde_json::json!({"shell_id": "sh_1a2b3c4d"}),
            "Shell: sh_1a2b3c4d\nStatus: running\nOutput: (no output yet)",
        ),
        (
            "bg-3",
            "bash_wait",
            serde_json::json!({"shell_id": "sh_1a2b3c4d", "timeout_ms": 15000}),
            "Wait result: the shell finished.\nShell: sh_1a2b3c4d\nStatus: exited\nExit code: 0\nOutput tail (7 bytes):\nBGDONE",
        ),
        (
            "bg-4",
            "bash_kill",
            serde_json::json!({"shell_id": "sh_1a2b3c4d"}),
            "Kill result: terminated.\nShell: sh_1a2b3c4d\nStatus: killed",
        ),
    ];
    for (call_id, name, arguments, output) in calls {
        state.apply_event(&AgentEvent::ToolCallStarted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments,
        });
        state.apply_event(&AgentEvent::ToolCallCompleted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            output: output.to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: Vec::new(),
        });
    }
    assert_eq!(state.tool_count(), 4);
    for ordinal in 0..4 {
        if state.tool_card(ordinal).is_some_and(|card| !card.expanded) {
            assert!(
                state.toggle_tool_card(ordinal),
                "expand background card {ordinal}"
            );
        }
    }
    let text = buffer_text(&render_at(&state, 140, 72));
    assert_contains(
        &text,
        &[
            "bash_wait",
            "bash_output",
            "bash_kill",
            "BGDONE",
            "Exit code: 0",
            "Status: killed",
            "sh_1a2b3c4d",
        ],
        "background shell tool results in the TUI transcript",
    );
}

// ---------------------------------------------------------------------------
// T98: primary-agent picker + typed role selection
// ---------------------------------------------------------------------------

#[test]
fn private_agent_labels_leave_explicit_selection_and_unsent_drafts_intact() {
    let now = Instant::now();
    let mut state = agent_dashboard_state();
    let private = "sk-private-agent";
    state.agents.push(agent_row(
        private,
        "Confidential",
        "sk-private-model",
        "read",
        true,
    ));
    state.agents.push(agent_row(
        "task-guide",
        "General helper",
        "test-model",
        "read",
        true,
    ));
    assert_eq!(state.primary_agent_indices(), vec![0, 1, 4]);
    type_text(&mut state, "/agent nope", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.composer.text(), "/agent nope");
    let text = buffer_text(&render_at(&state, 138, 26));
    assert!(text.contains("available primary agents: build, coach, task-guide"));
    assert!(!text.contains(private));
    state.composer.clear();
    assert_eq!(
        state.switch_agent(private),
        vec![Effect::SetAgent(Some(private.to_owned()))]
    );
    assert_eq!(state.active_agent_label(), private);
    assert!(state.switch_agent(private).is_empty());
    let text = buffer_text(&render_at(&state, 138, 26));
    assert_contains(
        &text,
        &["Already using agent `(hidden)`", "agent: (hidden)"],
        "protected active identity",
    );
    assert!(!text.contains("sk-private"));
    state.open_agents();
    let menu = buffer_text(&render_at(&state, 138, 26));
    assert_contains(
        &menu,
        &["agent · current (hidden)", "coach", "task-guide"],
        "protected picker",
    );
    assert!(!menu.contains("sk-private") && !menu.contains("Confidential"));
}

#[test]
fn agent_picker_typed_selection_status_rail_and_errors() {
    let now = Instant::now();
    let mut state = agent_dashboard_state();

    // Build is the implicit default: no agent span on the status rail.
    assert_eq!(state.active_agent, None);
    assert_eq!(state.active_agent_label(), "build");
    let default_render = buffer_text(&render_at(&state, 120, 30));
    assert!(!default_render.contains("agent: "), "Build stays implicit");
    assert!(default_render.contains("BUILD"));

    // `/agent` + Enter opens the picker through the builtin palette path.
    type_text(&mut state, "/agent", now);
    assert!(matches!(state.overlay, Overlay::Slash { .. }));
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(matches!(state.overlay, Overlay::Agent { selected: 0 }));
    let picker = buffer_text(&render_at(&state, 120, 32));
    assert_contains(
        &picker,
        &[
            "agent · current build",
            "build",
            "Default coding agent",
            "model: test-model",
            "tools: Full toolset",
            "coach",
            "Coach description",
            "model: other-model",
            "tools: Only: read, glob",
            "● current",
        ],
        "agent picker",
    );
    assert!(
        !picker.contains("reviewer"),
        "subagent-only agents are not offered by /agent: {picker}"
    );
    assert!(state.composer.is_empty(), "the `/agent` draft was consumed");

    // Down + Enter selects coach: Effect::SetAgent(Some("coach")).
    state.handle_key(press(KeyCode::Down), now);
    assert!(matches!(state.overlay, Overlay::Agent { selected: 1 }));
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(effects, vec![Effect::SetAgent(Some("coach".to_owned()))]);
    assert_eq!(state.active_agent.as_deref(), Some("coach"));
    assert!(matches!(state.overlay, Overlay::None));
    let active = buffer_text(&render_at(&state, 120, 30));
    assert_contains(
        &active,
        &["BUILD", "agent: coach", "test-model"],
        "status rail with active agent",
    );

    // `/agent build` clears back to Build (status span disappears).
    type_text(&mut state, "/agent build", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(effects, vec![Effect::SetAgent(None)]);
    assert_eq!(state.active_agent, None);
    assert!(state.composer.is_empty());
    let reset = buffer_text(&render_at(&state, 120, 30));
    assert!(!reset.contains("agent: coach"));

    // `/agent coach` direct select, then `/agent default` clears.
    type_text(&mut state, "/agent coach", now);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::SetAgent(Some("coach".to_owned()))]
    );
    type_text(&mut state, "/agent default", now);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::SetAgent(None)]
    );
    assert_eq!(state.active_agent, None);

    // Unknown agent: clean error notice, no change, draft preserved.
    type_text(&mut state, "/agent nope", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.active_agent, None);
    assert_eq!(state.composer.text(), "/agent nope");
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Error,
            text
        } if text.contains("Unknown agent `nope`")
            && text.contains("available primary agents: build, coach")
    )));
    state.composer.clear();

    // Subagent-only custom + built-in names: clean errors, no change.
    for (draft, needle) in [
        ("/agent reviewer", "subagent-only"),
        ("/agent explore", "subagent-only"),
        ("/agent general", "subagent-only"),
    ] {
        type_text(&mut state, draft, now);
        assert!(
            state.handle_key(press(KeyCode::Enter), now).is_empty(),
            "{draft}"
        );
        assert_eq!(state.active_agent, None, "{draft}");
        assert_eq!(state.composer.text(), draft, "{draft} keeps the draft");
        assert!(
            state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Notice {
                    kind: NoticeKind::Error,
                    text
                } if text.contains(needle)
            )),
            "{draft}: {:?}",
            state.transcript
        );
        state.composer.clear();
    }

    // Busy policy: a running turn refuses `/agent <name>` with a clear warning,
    // keeps the draft and never changes the selection; bare `/agent` does not
    // open the picker either.
    state.busy = true;
    type_text(&mut state, "/agent coach", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.active_agent, None);
    assert_eq!(
        state.composer.text(),
        "/agent coach",
        "draft kept while busy"
    );
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Warning,
            text
        } if text.contains("Cannot switch agents while a turn is running")
    )));
    state.composer.clear();
    state.overlay = Overlay::None;
    type_text(&mut state, "/agent", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(
        matches!(state.overlay, Overlay::None),
        "the picker is refused while busy: {:?}",
        state.overlay
    );
    state.busy = false;

    // Only Build loaded: the picker still opens and explains how to add one.
    let mut only_build = dashboard_state().with_agents(vec![agent_row(
        "build",
        "Default coding agent",
        "test-model",
        "Full toolset",
        true,
    )]);
    type_text(&mut only_build, "/agent", now);
    assert!(only_build.handle_key(press(KeyCode::Enter), now).is_empty());
    let render = buffer_text(&render_at(&only_build, 120, 32));
    assert_contains(
        &render,
        &[
            "agent · current build",
            "Default coding agent",
            "No custom primary agents loaded",
        ],
        "build-only picker",
    );
}

// ---------------------------------------------------------------------------
// T98: typed custom command expansion + per-invocation overrides
// ---------------------------------------------------------------------------

#[test]
fn typed_custom_commands_expand_agents_models_subtasks_and_preserve_t33_prefill() {
    let now = Instant::now();

    // Palette rows show agent/model/subtask hints for custom commands.
    let mut state = agent_dashboard_state();
    type_text(&mut state, "/", now);
    let palette = buffer_text(&render_at(&state, 140, 36));
    assert_contains(
        &palette,
        &[
            "/review",
            "Review the pending diff",
            "agent: coach",
            "model: other-model",
        ],
        "palette hints for a custom command",
    );
    state.composer.clear();
    state.overlay = Overlay::None;
    type_text(&mut state, "/child", now);
    let palette = buffer_text(&render_at(&state, 140, 30));
    assert_contains(
        &palette,
        &["/child", "Run a child task", "agent: explore", "subtask"],
        "subtask palette row",
    );
    state.composer.clear();
    state.overlay = Overlay::None;

    // T33 preserved: selecting from the popup still only prefills the raw
    // template; pressing Enter then sends that template literally (no double
    // expansion, no command re-run).
    type_text(&mut state, "/review", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert!(
        effects.is_empty(),
        "popup selection does not run the command"
    );
    assert_eq!(state.composer.text(), "Review this carefully: $ARGUMENTS");
    assert!(matches!(state.overlay, Overlay::None));
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::SendPrompt(
            "Review this carefully: $ARGUMENTS".to_owned()
        )],
        "a prefilled template is sent literally, never expanded twice"
    );
    assert!(state.busy);

    // Typed `/review args` expands `$ARGUMENTS` and carries overrides.
    let mut state = agent_dashboard_state();
    type_text(&mut state, "/review focus on parser", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    let [Effect::SendCommand(invocation)] = effects.as_slice() else {
        panic!("expected Effect::SendCommand, got {effects:?}");
    };
    assert_eq!(invocation.name, "review");
    assert_eq!(invocation.prompt, "Review this carefully: focus on parser");
    assert_eq!(invocation.agent.as_deref(), Some("coach"));
    assert_eq!(invocation.model.as_deref(), Some("other-model"));
    assert!(!invocation.subtask);
    assert_eq!(invocation.draft, "/review focus on parser");
    assert!(state.busy, "the command starts a turn");
    assert!(state.composer.is_empty());
    assert!(matches!(state.overlay, Overlay::None));
    assert_eq!(state.active_agent, None);
    assert_eq!(
        state
            .transcript
            .iter()
            .filter(|entry| matches!(entry, TranscriptEntry::User { .. }))
            .count(),
        0,
        "the host adds the expanded user entry only once the turn starts"
    );

    // Append fallback when the template has no placeholder.
    let mut state = agent_dashboard_state();
    type_text(&mut state, "/standup extra notes", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    let [Effect::SendCommand(invocation)] = effects.as_slice() else {
        panic!("expected Effect::SendCommand, got {effects:?}");
    };
    assert_eq!(invocation.prompt, "Summarize today.\n\nextra notes");
    assert_eq!(invocation.agent, None);
    assert_eq!(invocation.title, "Standup summary");

    // Subtask command carries subtask + agent + child title.
    let mut state = agent_dashboard_state();
    type_text(&mut state, "/child notes", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    let [Effect::SendCommand(invocation)] = effects.as_slice() else {
        panic!("expected Effect::SendCommand, got {effects:?}");
    };
    assert!(invocation.subtask);
    assert_eq!(invocation.agent.as_deref(), Some("explore"));
    assert_eq!(invocation.prompt, "Explore: notes");
    assert_eq!(invocation.title, "Run a child task");

    // Invalid agent/model/subtask combinations: clean error notice, no turn
    // started, composer text preserved for edit.
    for (draft, needle) in [
        ("/bad-agent go", "agent `ghost` is not loaded"),
        (
            "/bad-model go",
            "model `ghost-model` is not in the current catalog",
        ),
        ("/sub-main go", "subagent-only"),
        ("/plan-subtask go", "cannot run as a subtask"),
    ] {
        let mut state = agent_dashboard_state();
        type_text(&mut state, draft, now);
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert!(effects.is_empty(), "{draft}: {effects:?}");
        assert!(!state.busy, "{draft} must not start a turn");
        assert_eq!(
            state.composer.text(),
            draft,
            "{draft} keeps the composer draft for editing"
        );
        assert_eq!(
            state
                .transcript
                .iter()
                .filter(|entry| matches!(entry, TranscriptEntry::User { .. }))
                .count(),
            0,
            "{draft} adds no user entry"
        );
        assert!(
            state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Notice {
                    kind: NoticeKind::Error,
                    text
                } if text.contains("Cannot run") && text.contains(needle)
            )),
            "{draft}: {:?}",
            state.transcript
        );
    }

    // Busy: a typed custom command is refused with a clear warning and keeps
    // the draft (no queueing in the TUI; Esc cancels the running turn first).
    let mut state = agent_dashboard_state();
    state.busy = true;
    type_text(&mut state, "/review focus", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.composer.text(), "/review focus");
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Warning,
            text
        } if text.contains("Cannot run a command while a turn is running")
    )));
}

// ---------------------------------------------------------------------------
// T101: interactive ask-user question overlay (state + TestBackend render)
// ---------------------------------------------------------------------------

fn qp(
    question: &str,
    header: Option<&str>,
    options: &[(&str, Option<&str>)],
    multiple: bool,
    custom: bool,
) -> QuestionPrompt {
    QuestionPrompt {
        question: question.to_owned(),
        header: header.map(str::to_owned),
        options: options
            .iter()
            .map(|(label, description)| QuestionOption {
                label: (*label).to_owned(),
                description: description.map(str::to_owned),
            })
            .collect(),
        multiple,
        custom,
    }
}

fn two_question_prompts() -> Vec<QuestionPrompt> {
    vec![
        qp(
            "Which framework should we use?",
            Some("Framework"),
            &[
                ("React", Some("Component UI")),
                ("Svelte", Some("Compiler UI")),
            ],
            false,
            true,
        ),
        qp(
            "Which features do you want?",
            None,
            &[("Auth", None), ("Billing", None), ("Search", None)],
            true,
            true,
        ),
    ]
}

fn pending_question(questions: Vec<QuestionPrompt>) -> PendingQuestion {
    PendingQuestion {
        mcp: None,
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        call_id: "call-question-state".to_owned(),
        questions,
        created_at: 1_700_000_000_000,
    }
}

/// A busy dashboard state with one pending ask-user form already presented.
fn question_state(questions: Vec<QuestionPrompt>) -> (AppState, Uuid) {
    let mut state = dashboard_state();
    state.busy = true;
    let pending = pending_question(questions);
    let id = pending.id;
    state.present_question(pending);
    (state, id)
}

fn question_text(state: &AppState, width: u16, height: u16) -> String {
    buffer_text(&render_at(state, width, height))
}

#[test]
fn question_overlay_renders_header_prompt_options_descriptions_hints_and_submits_single_choice() {
    let now = Instant::now();
    let (mut state, id) = question_state(vec![qp(
        "Which framework should we use?",
        Some("Framework"),
        &[
            ("React", Some("Component UI")),
            ("Svelte", Some("Compiler UI")),
        ],
        false,
        true,
    )]);

    let text = question_text(&state, 120, 36);
    assert_contains(
        &text,
        &[
            "question · Question 1 of 1",
            "FRAMEWORK",
            "Which framework should we use?",
            "○ React",
            "Component UI",
            "○ Svelte",
            "Compiler UI",
            "Other…",
            "type your own answer",
            "↑ ↓",
            "select",
            "Space",
            "Enter",
            "submit",
            "Esc",
            "skip",
            "Ctrl+C",
            "cancel",
        ],
        "question overlay",
    );

    // The overlay owns the keyboard: printable keys, `?` and picker shortcuts
    // never reach the composer, help overlay or mode toggle.
    for ch in "xyz?".chars() {
        assert!(state.handle_key(press(KeyCode::Char(ch)), now).is_empty());
    }
    assert!(state.composer.is_empty());
    assert!(matches!(state.overlay, Overlay::None));
    assert_eq!(state.mode, AgentMode::Build);
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .map(|modal| modal.highlighted),
        Some(0)
    );

    // Down highlights Svelte; Space selects it as a radio without submitting.
    assert!(state.handle_key(press(KeyCode::Down), now).is_empty());
    assert!(state.handle_key(press(KeyCode::Char(' ')), now).is_empty());
    let modal = state.pending_question.as_ref().expect("question modal");
    assert_eq!(modal.draft().expect("draft").selected, vec![1]);
    assert!(!modal.submitting);
    let selected = question_text(&state, 120, 36);
    assert_contains(
        &selected,
        &["○ React", "◉ Svelte"],
        "single-select radio state",
    );

    // Enter submits the validated payload and marks the form as in flight.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerQuestion {
            question_id: id,
            answers: vec![QuestionAnswerInput {
                selected: vec![1],
                custom: None,
            }],
        }]
    );
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.submitting));
    assert!(
        state.handle_key(press(KeyCode::Enter), now).is_empty(),
        "repeat Enter while submitting is ignored"
    );
    assert!(state.composer.is_empty());

    // The broker's resolved event closes the overlay.
    state.resolve_question(&QuestionResolved {
        id,
        status: QuestionResolution::Answered,
    });
    assert!(state.pending_question.is_none());
}

#[test]
fn question_overlay_other_editor_types_unicode_edits_and_submits_custom_text() {
    let now = Instant::now();
    let (mut state, id) = question_state(vec![qp(
        "Which framework should we use?",
        Some("Framework"),
        &[("React", Some("Component UI")), ("Svelte", None)],
        false,
        true,
    )]);

    // Down twice reaches the Other… row; Enter opens the custom editor.
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Down), now);
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .map(|modal| modal.highlighted),
        Some(2)
    );
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.editing_custom));
    let editing = question_text(&state, 120, 36);
    assert_contains(
        &editing,
        &[
            "✎ Other…",
            "typing",
            "Type your answer…",
            "▏",
            "Type",
            "answer",
            "Enter",
            "submit",
            "Esc",
            "back",
            "Ctrl+C",
            "cancel",
        ],
        "Other… editor",
    );

    // UTF-8 / wide / emoji text is stored as chars and never leaks into the composer.
    type_text(&mut state, "Café 日本 🚀", now);
    assert!(state.composer.is_empty());
    let modal = state.pending_question.as_ref().expect("question modal");
    assert_eq!(modal.draft().expect("draft").custom_text(), "Café 日本 🚀");
    let rendered = question_text(&state, 120, 36);
    assert_contains(&rendered, &["Café", "▏"], "custom text + caret");

    // Cursor editing is char-based: Home + Delete removes `C`; End + Backspace
    // removes the emoji (not a broken UTF-8 byte).
    state.handle_key(press(KeyCode::Home), now);
    state.handle_key(press(KeyCode::Delete), now);
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .and_then(|modal| modal.draft())
            .map(|draft| draft.custom_text()),
        Some("afé 日本 🚀".to_owned())
    );
    state.handle_key(press(KeyCode::End), now);
    state.handle_key(press(KeyCode::Backspace), now);
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .and_then(|modal| modal.draft())
            .map(|draft| draft.custom_text()),
        Some("afé 日本 ".to_owned())
    );
    type_text(&mut state, "!", now);

    // First Esc leaves the editor with the text kept; Enter on the highlighted
    // Other… row (with text already present) submits the trimmed custom answer.
    assert!(state.handle_key(press(KeyCode::Esc), now).is_empty());
    let modal = state.pending_question.as_ref().expect("question modal");
    assert!(!modal.editing_custom);
    assert_eq!(modal.draft().expect("draft").custom_text(), "afé 日本 !");
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerQuestion {
            question_id: id,
            answers: vec![QuestionAnswerInput {
                selected: vec![],
                custom: Some("afé 日本 !".to_owned()),
            }],
        }]
    );
    assert!(state.composer.is_empty());
}

#[test]
fn question_overlay_multi_select_toggles_validates_and_combines_other() {
    let now = Instant::now();
    let (mut state, id) = question_state(vec![qp(
        "Which features do you want?",
        None,
        &[("Auth", None), ("Billing", None), ("Search", None)],
        true,
        true,
    )]);
    let initial = question_text(&state, 120, 36);
    assert_contains(
        &initial,
        &[
            "Which features do you want?",
            "multi-select",
            "☐ Auth",
            "☐ Billing",
            "☐ Search",
            "Space",
            "toggle",
        ],
        "multi-select overlay",
    );

    // Enter with nothing selected: inline validation error, no effect, no advance.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert!(effects.is_empty());
    let modal = state.pending_question.as_ref().expect("question modal");
    assert_eq!(modal.index, 0);
    assert!(modal.error.is_some());
    let invalid = question_text(&state, 120, 36);
    assert_contains(
        &invalid,
        &["Select at least one option or type an Other… answer"],
        "multi-select validation message",
    );

    // Toggle Auth on, Billing on then off, Search on: selected stays in option order.
    assert!(state.handle_key(press(KeyCode::Char(' ')), now).is_empty());
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Char(' ')), now);
    state.handle_key(press(KeyCode::Char(' ')), now);
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Char(' ')), now);
    let modal = state.pending_question.as_ref().expect("question modal");
    assert_eq!(modal.draft().expect("draft").selected, vec![0, 2]);
    assert!(modal.error.is_none());

    // Move to Other…, Space opens the editor, and a custom answer coexists with
    // the selected options (desktop multi-select semantics).
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Char(' ')), now);
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.editing_custom));
    type_text(&mut state, "SSO", now);
    let combined = question_text(&state, 120, 36);
    assert_contains(
        &combined,
        &["☑ Auth", "☐ Billing", "☑ Search", "✎ Other…", "SSO"],
        "multi-select + Other",
    );
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerQuestion {
            question_id: id,
            answers: vec![QuestionAnswerInput {
                selected: vec![0, 2],
                custom: Some("SSO".to_owned()),
            }],
        }]
    );
}

#[test]
fn question_overlay_advances_through_multiple_questions_with_progress_and_enter_select() {
    let now = Instant::now();
    let (mut state, id) = question_state(two_question_prompts());

    let first = question_text(&state, 120, 36);
    assert_contains(
        &first,
        &[
            "question · Question 1 of 2",
            "FRAMEWORK",
            "Which framework should we use?",
            "React",
            "Svelte",
            "Component UI",
        ],
        "first question of two",
    );
    assert!(!first.contains("Which features do you want?"));

    // Enter on the highlighted single-select option with nothing selected yet
    // selects it and submits the question, advancing to the next one.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert!(effects.is_empty(), "not the last question yet");
    let modal = state.pending_question.as_ref().expect("question modal");
    assert_eq!(modal.index, 1);
    assert_eq!(modal.highlighted, 0);
    assert_eq!(modal.drafts[0].selected, vec![0]);
    assert!(!modal.submitting);

    let second = question_text(&state, 120, 36);
    assert_contains(
        &second,
        &[
            "question · Question 2 of 2",
            "Which features do you want?",
            "multi-select",
            "Auth",
            "Billing",
            "Search",
            "Other…",
        ],
        "second question of two",
    );
    assert!(!second.contains("Which framework should we use?"));

    // Toggle Search in question 2, then Enter sends both answers in order.
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Char(' ')), now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerQuestion {
            question_id: id,
            answers: vec![
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![2],
                    custom: None,
                },
            ],
        }]
    );
}

#[test]
fn question_overlay_esc_skips_and_ctrl_c_cancels_the_turn() {
    let now = Instant::now();

    // Esc outside the custom editor skips the whole form (non-error outcome).
    let (mut state, id) = question_state(vec![qp(
        "Proceed with the refactor?",
        Some("Confirm"),
        &[("Yes", None), ("No", None)],
        false,
        true,
    )]);
    let effects = state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(effects, vec![Effect::SkipQuestion { question_id: id }]);
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.submitting));
    assert!(
        state.handle_key(press(KeyCode::Esc), now).is_empty(),
        "submitting ignores repeats until the broker resolution arrives"
    );
    state.resolve_question(&QuestionResolved {
        id,
        status: QuestionResolution::Skipped,
    });
    assert!(state.pending_question.is_none());

    // Esc while editing Other… only returns to the options; the typed text
    // survives, and a second Esc skips.
    let (mut state, id) = question_state(vec![qp("Name?", None, &[("One", None)], false, true)]);
    state.handle_key(press(KeyCode::Down), now);
    state.handle_key(press(KeyCode::Enter), now);
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.editing_custom));
    type_text(&mut state, "draft", now);
    assert!(state.handle_key(press(KeyCode::Esc), now).is_empty());
    let modal = state.pending_question.as_ref().expect("question modal");
    assert!(!modal.editing_custom);
    assert_eq!(modal.draft().expect("draft").custom_text(), "draft");
    let effects = state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(effects, vec![Effect::SkipQuestion { question_id: id }]);

    // Ctrl+C cancels the turn through the existing path and clears the active
    // form plus any queued question sets.
    let (mut state, _id) = question_state(two_question_prompts());
    state.present_question(pending_question(vec![qp(
        "Another?",
        None,
        &[("A", None)],
        false,
        true,
    )]));
    assert_eq!(state.question_backlog.len(), 1);
    let effects = state.handle_key(ctrl('c'), now);
    assert_eq!(effects, vec![Effect::CancelTurn]);
    assert!(state.cancelling);
    assert!(state.pending_question.is_none());
    assert!(state.question_backlog.is_empty());
    assert!(state.composer.is_empty());

    // When both a question and a permission prompt are pending the question
    // form owns the keys: `y` must not answer the permission modal.
    let (mut state, _id) = question_state(vec![qp("Pick?", None, &[("A", None)], false, true)]);
    state.pending_permission = Some(PermissionModal {
        request: PermissionRequest {
            id: Uuid::new_v4(),
            session_id: state.session_id.unwrap_or_else(Uuid::new_v4),
            action: PermissionAction::Shell,
            target: "ls".to_owned(),
            description: None,
        },
        answered: None,
    });
    assert!(state.handle_key(press(KeyCode::Char('y')), now).is_empty());
    assert_eq!(
        state
            .pending_permission
            .as_ref()
            .and_then(|modal| modal.answered),
        None,
        "question modal intercepts permission keys"
    );
    assert!(state.composer.is_empty());
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .map(|modal| modal.highlighted),
        Some(0),
        "`y` did not move the question highlight"
    );
}

#[test]
fn question_overlay_queues_pending_sets_and_promotes_after_resolution() {
    let mut state = dashboard_state();
    state.busy = true;
    let first = pending_question(vec![qp(
        "First?",
        None,
        &[("A", None), ("B", None)],
        false,
        false,
    )]);
    let second = pending_question(vec![qp("Second?", None, &[("C", None)], false, false)]);
    let third = pending_question(vec![qp("Third?", None, &[("D", None)], false, false)]);
    let (first_id, second_id, third_id) = (first.id, second.id, third.id);
    state.present_question(first);
    state.present_question(second);
    state.present_question(third);
    assert_eq!(state.question_backlog.len(), 2);
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .map(|modal| modal.question_id),
        Some(first_id)
    );

    // A resolution for a queued question removes only that queued entry.
    state.resolve_question(&QuestionResolved {
        id: third_id,
        status: QuestionResolution::Cancelled,
    });
    assert_eq!(state.question_backlog.len(), 1);

    // Resolving the active question promotes the next queued one.
    state.resolve_question(&QuestionResolved {
        id: first_id,
        status: QuestionResolution::Answered,
    });
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .map(|modal| modal.question_id),
        Some(second_id)
    );
    assert_contains(
        &question_text(&state, 100, 30),
        &["Second?", "question · Question 1 of 1"],
        "promoted queued question",
    );

    // A stale/lost answer clears the active form and warns instead of sticking.
    state.question_response_lost(second_id);
    assert!(state.pending_question.is_none());
    assert!(state.transcript.iter().any(|entry| matches!(
        entry,
        TranscriptEntry::Notice {
            kind: NoticeKind::Warning,
            text,
        } if text.contains("already resolved")
    )));

    // clear_questions wipes the form and queue.
    state.present_question(pending_question(vec![qp(
        "Again?",
        None,
        &[("A", None)],
        false,
        false,
    )]));
    state.present_question(pending_question(vec![qp(
        "Queued?",
        None,
        &[("B", None)],
        false,
        false,
    )]));
    state.clear_questions();
    assert!(state.pending_question.is_none());
    assert!(state.question_backlog.is_empty());

    // begin_session (new/loaded session) also drops any stale ask-user state.
    state.present_question(pending_question(vec![qp(
        "Stale?",
        None,
        &[("A", None)],
        false,
        false,
    )]));
    let session = session_record(Uuid::new_v4(), "Fresh", AgentMode::Build);
    state.begin_session(&session, &[]);
    assert!(state.pending_question.is_none());
    assert!(state.question_backlog.is_empty());
}

#[test]
fn question_overlay_custom_only_question_requires_text_and_starts_in_the_editor() {
    let now = Instant::now();
    let (mut state, id) = question_state(vec![qp("What is your name?", None, &[], false, true)]);
    let modal = state.pending_question.as_ref().expect("question modal");
    assert!(
        modal.editing_custom,
        "a custom-only question opens directly in the Other… editor"
    );
    assert_eq!(modal.row_count(), 1);
    let rendered = question_text(&state, 100, 30);
    assert_contains(
        &rendered,
        &["What is your name?", "Other…", "Type your answer…", "▏"],
        "custom-only question",
    );

    // Whitespace-only custom text does not count as an answer.
    type_text(&mut state, "   ", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert!(effects.is_empty());
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.error.is_some()));
    assert_contains(
        &question_text(&state, 100, 30),
        &["Type an answer or press Esc to skip."],
        "custom-only validation",
    );

    // A real answer is trimmed and submitted.
    type_text(&mut state, "Ada", now);
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerQuestion {
            question_id: id,
            answers: vec![QuestionAnswerInput {
                selected: vec![],
                custom: Some("Ada".to_owned()),
            }],
        }]
    );
}

#[test]
fn question_overlay_handles_long_unicode_content_and_narrow_terminals_without_panicking() {
    let now = Instant::now();
    let long_description = "A very long description that should wrap cleanly across several rows \
        in a narrow terminal without overflowing or panicking — 日本語の説明もここに含まれます。";
    let mut options: Vec<QuestionOption> = (1..=8)
        .map(|index| QuestionOption {
            label: format!("Option {index}: 選択肢 with a long tail that wraps around"),
            description: Some(long_description.to_owned()),
        })
        .collect();
    options[7].label =
        "Option 8: Use the extremely long framework name with 日本語 and émojis 🚀 that keeps going"
            .to_owned();
    let long_question = format!(
        "Which of these very long options 日本語 should we pick? {}",
        "Details ".repeat(20)
    );
    let (mut state, _id) = question_state(vec![QuestionPrompt {
        question: long_question,
        header: Some("Long form".to_owned()),
        options,
        multiple: false,
        custom: true,
    }]);

    // Every size renders without panicking (tiny terminals return early, 40×12
    // and 24×8 draw a clipped/scrolled modal).
    for (width, height) in [
        (12, 5),
        (20, 6),
        (24, 8),
        (32, 10),
        (40, 12),
        (80, 24),
        (120, 40),
    ] {
        let _ = render_at(&state, width, height);
    }

    // At the minimal 40×12 size the first highlighted option is visible.
    let narrow = question_text(&state, 40, 12);
    assert_contains(
        &narrow,
        &["question · Question 1 of 1", "○ Option 1"],
        "40×12 question overlay",
    );
    assert!(
        narrow.contains('▼') || narrow.contains('…'),
        "overflowing content is marked as scrollable: {narrow}"
    );

    // Walking the highlight down to the last option scrolls it into view.
    for _ in 0..7 {
        assert!(state.handle_key(press(KeyCode::Down), now).is_empty());
    }
    let scrolled = question_text(&state, 40, 12);
    assert!(
        scrolled.contains("Option 8"),
        "scroll-to-focus must keep the highlighted last option visible:\n{scrolled}"
    );
    assert!(
        scrolled.contains('▲'),
        "scrolled content shows the up cue in the title:\n{scrolled}"
    );

    // Long / wide custom text scrolls horizontally around the caret at 40×12
    // and 20×8 without overflowing the frame or dropping the caret.
    state.handle_key(press(KeyCode::Down), now); // wraps from Option 8 to Other…
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    type_text(
        &mut state,
        "A very long custom answer with 日本語の選択肢 and émojis 🚀 that keeps going beyond the field width",
        now,
    );
    assert!(state
        .pending_question
        .as_ref()
        .is_some_and(|modal| modal.editing_custom));
    for (width, height) in [(20, 8), (24, 8), (40, 12), (120, 36)] {
        let rendered = question_text(&state, width, height);
        assert!(
            rendered.contains('▏'),
            "custom input caret missing at {width}×{height}:\n{rendered}"
        );
    }
    let wide_custom = question_text(&state, 120, 36);
    assert_contains(
        &wide_custom,
        &["✎ Other…", "keeps going beyond the field width", "▏"],
        "wide terminal custom text",
    );

    // The 500-character cap rejects overflow with a clear inline error.
    type_text(&mut state, &"x".repeat(600), now);
    assert!(state
        .pending_question
        .as_ref()
        .and_then(|modal| modal.draft())
        .is_some_and(|draft| draft.custom.len() <= 500));
    assert_contains(
        &question_text(&state, 120, 36),
        &["Custom answers are limited to 500 characters."],
        "custom length cap message",
    );
}

#[test]
fn question_keys_are_documented_in_help_and_key_bindings() {
    let bindings = KEY_BINDINGS
        .iter()
        .map(|(key, action)| format!("{key} {action}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_contains(
        &bindings,
        &[
            "Question: ↑ ↓ / Space",
            "Question: Enter",
            "Question: Esc / Ctrl+C",
            "Skip the form",
            "cancel the turn",
        ],
        "key bindings",
    );
    let mut state = dashboard_state();
    state.open_help();
    let help = question_text(&state, 140, 60);
    assert_contains(
        &help,
        &[
            "Question form: ↑↓ highlight · Space select/toggle · Enter submit · Esc skip · Ctrl+C cancel turn",
            "Permission modal: y allow once",
        ],
        "help overlay",
    );
}

// ---------------------------------------------------------------------------
// T111: masked write-only request_secret overlay (state + TestBackend render)
// ---------------------------------------------------------------------------

fn pending_secret(name: &str, reason: Option<&str>, scope: EnvSecretScope) -> PendingSecretRequest {
    PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        call_id: "call-secret-state".to_owned(),
        name: name.to_owned(),
        reason: reason.map(str::to_owned),
        scope,
        created_at: 1_700_000_000_000,
    }
}

fn secret_state(pending: PendingSecretRequest) -> (AppState, Uuid) {
    let mut state = dashboard_state();
    state.busy = true;
    let id = pending.id;
    state.present_secret_request(pending);
    (state, id)
}

fn secret_text(state: &AppState, width: u16, height: u16) -> String {
    buffer_text(&render_at(state, width, height))
}

fn resolved_secret(
    id: Uuid,
    status: SecretRequestResolution,
    name: &str,
    scope: EnvSecretScope,
) -> SecretRequestResolved {
    SecretRequestResolved {
        id,
        status,
        name: name.to_owned(),
        scope,
    }
}

#[test]
fn secret_overlay_renders_masked_value_scope_reason_and_saves() {
    let now = Instant::now();
    let raw = "s3cr3t-Value-42";
    let (mut state, id) = secret_state(pending_secret(
        "DEPLOY_TOKEN",
        Some("needed for the deploy script"),
        EnvSecretScope::Project,
    ));
    let before = secret_text(&state, 110, 32);
    assert_contains(
        &before,
        &[
            "secret · Request secret",
            "SECRET REQUEST",
            "DEPLOY_TOKEN",
            "needed for the deploy script",
            "Project",
            "Global",
            "Type the secret…",
            "Saved to the local secret store. The model only sees that it was set.",
            "Enter  save",
            "Esc  skip",
            "Ctrl+C  cancel",
            "Tab / ← →  scope",
        ],
        "secret overlay",
    );
    assert!(!before.contains(raw));

    // Enter on an empty value is an inline validation error and no effect.
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(state.pending_secret.is_some());
    let empty = secret_text(&state, 110, 32);
    assert_contains(
        &empty,
        &["invalid value for secret `DEPLOY_TOKEN`: value must not be empty"],
        "empty secret error",
    );
    assert!(!empty.contains(raw));

    // Whitespace-only is rejected with the store's message too.
    type_text(&mut state, "   ", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    let blank = secret_text(&state, 110, 32);
    assert_contains(
        &blank,
        &["value must not be only whitespace"],
        "blank secret",
    );
    // Clear the three spaces and type the real value.
    for _ in 0..3 {
        assert!(state.handle_key(press(KeyCode::Backspace), now).is_empty());
    }
    assert_eq!(state.pending_secret.as_ref().expect("modal").value, "");

    // Typing renders one bullet per character and never the raw value.
    type_text(&mut state, raw, now);
    let typed = secret_text(&state, 110, 32);
    let mask = "•".repeat(raw.chars().count());
    assert_contains(&typed, &[&mask], "masked value");
    assert!(
        !typed.contains(raw),
        "raw value leaked into the terminal buffer:\n{typed}"
    );
    assert!(!typed.contains("s3cr3t"));
    let modal = state.pending_secret.as_ref().expect("modal");
    assert_eq!(modal.masked_len(), raw.chars().count());
    assert_eq!(modal.value, raw);
    assert!(modal.error.is_none(), "editing clears the inline error");

    // Tab switches the save scope to Global; the requested scope stays noted.
    assert!(state.handle_key(press(KeyCode::Tab), now).is_empty());
    let scoped = secret_text(&state, 110, 32);
    assert_contains(&scoped, &["(requested: project)"], "scope changed hint");
    assert_eq!(
        state.pending_secret.as_ref().expect("modal").scope,
        EnvSecretScope::Global
    );
    // Arrow keys switch the scope too (right goes back to Project, left to Global).
    assert!(state.handle_key(press(KeyCode::Right), now).is_empty());
    assert_eq!(
        state.pending_secret.as_ref().expect("modal").scope,
        EnvSecretScope::Project
    );
    assert!(state.handle_key(press(KeyCode::Left), now).is_empty());
    assert_eq!(
        state.pending_secret.as_ref().expect("modal").scope,
        EnvSecretScope::Global
    );

    // Backspace removes one character; typing again restores the value.
    assert!(state.handle_key(press(KeyCode::Backspace), now).is_empty());
    assert_eq!(
        state.pending_secret.as_ref().expect("modal").value,
        &raw[..raw.len() - 1]
    );
    type_text(&mut state, &raw[raw.len() - 1..], now);

    // Enter emits the save effect with the typed value + chosen scope.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerSecretRequest {
            secret_request_id: id,
            value: raw.to_owned(),
            scope: EnvSecretScope::Global,
        }]
    );
    assert!(state.pending_secret.as_ref().expect("modal").submitting);
    let saving = secret_text(&state, 110, 32);
    assert_contains(&saving, &["Saving the secret…"], "saving state");
    assert!(!saving.contains(raw));
    // Repeated keys while submitting emit nothing.
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(state.handle_key(press(KeyCode::Char('x')), now).is_empty());
    assert_eq!(
        state.pending_secret.as_ref().expect("modal").value,
        raw,
        "keys while submitting never edit the value"
    );

    // The broker's resolved event closes the modal; the next frame contains no value.
    state.resolve_secret_request(&resolved_secret(
        id,
        SecretRequestResolution::Set,
        "DEPLOY_TOKEN",
        EnvSecretScope::Global,
    ));
    assert!(state.pending_secret.is_none());
    let after = secret_text(&state, 110, 32);
    assert!(!after.contains("Request secret"));
    assert!(!after.contains("••••"));
    assert!(!after.contains(raw));
    assert!(!after.contains("s3cr3t"));
}

#[test]
fn secret_overlay_esc_skips_ctrl_c_cancels_and_queue_is_fifo() {
    let now = Instant::now();

    // Two pending requests: FIFO, the oldest is shown with a queue badge.
    let (mut state, first_id) =
        secret_state(pending_secret("FIRST_TOKEN", None, EnvSecretScope::Project));
    let second = pending_secret(
        "SECOND_TOKEN",
        Some("second reason"),
        EnvSecretScope::Global,
    );
    let second_id = second.id;
    state.present_secret_request(second);
    assert_eq!(state.secret_backlog.len(), 1);
    let queued = secret_text(&state, 110, 30);
    assert_contains(
        &queued,
        &["FIRST_TOKEN", "2 pending"],
        "queued secret prompt",
    );

    // Esc skips: a non-error effect, submitting state, then the resolved event
    // promotes the queued request.
    let effects = state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(
        effects,
        vec![Effect::SkipSecretRequest {
            secret_request_id: first_id,
        }]
    );
    assert!(state.pending_secret.as_ref().expect("modal").submitting);
    assert!(state.handle_key(press(KeyCode::Esc), now).is_empty());
    state.resolve_secret_request(&resolved_secret(
        first_id,
        SecretRequestResolution::Skipped,
        "FIRST_TOKEN",
        EnvSecretScope::Project,
    ));
    let active = state
        .pending_secret
        .as_ref()
        .expect("second request promoted");
    assert_eq!(active.request_id, second_id);
    assert_eq!(active.name, "SECOND_TOKEN");
    assert_eq!(active.reason.as_deref(), Some("second reason"));
    assert_eq!(active.scope, EnvSecretScope::Global);
    assert!(state.secret_backlog.is_empty());
    let second_text = secret_text(&state, 110, 30);
    assert_contains(
        &second_text,
        &["SECOND_TOKEN", "second reason", "Global"],
        "second queued request",
    );
    assert!(!second_text.contains("FIRST_TOKEN"));

    // A host/store rejection keeps the prompt and the typed value for an
    // inline retry; the error never contains the value.
    type_text(&mut state, "retry-me", now);
    state.secret_request_failed(
        second_id,
        "invalid value for secret `SECOND_TOKEN`: value must not be empty".to_owned(),
    );
    let modal = state.pending_secret.as_ref().expect("modal");
    assert_eq!(modal.value, "retry-me");
    assert!(!modal.submitting);
    assert!(modal.error.is_some());
    let errored = secret_text(&state, 110, 30);
    assert_contains(
        &errored,
        &["! invalid value for secret `SECOND_TOKEN`"],
        "inline host error",
    );
    assert!(!errored.contains("retry-me"));
    assert_contains(&errored, &["••••••••"], "value still masked after error");

    // Retry emits the same save effect again.
    let effects = state.handle_key(press(KeyCode::Enter), now);
    assert_eq!(
        effects,
        vec![Effect::AnswerSecretRequest {
            secret_request_id: second_id,
            value: "retry-me".to_owned(),
            scope: EnvSecretScope::Global,
        }]
    );
    state.resolve_secret_request(&resolved_secret(
        second_id,
        SecretRequestResolution::Set,
        "SECOND_TOKEN",
        EnvSecretScope::Global,
    ));
    assert!(state.pending_secret.is_none());

    // Ctrl+C cancels the turn through the existing path and clears the prompt
    // + backlog; the typed value never leaks into the composer or a frame.
    let (mut state, _) = secret_state(pending_secret(
        "CTRL_C_TOKEN",
        None,
        EnvSecretScope::Project,
    ));
    state.present_secret_request(pending_secret(
        "BACKLOG_TOKEN",
        None,
        EnvSecretScope::Project,
    ));
    type_text(&mut state, "typed-value-999", now);
    let effects = state.handle_key(ctrl('c'), now);
    assert_eq!(effects, vec![Effect::CancelTurn]);
    assert!(state.cancelling);
    assert!(state.pending_secret.is_none());
    assert!(state.secret_backlog.is_empty());
    assert!(
        state.composer.is_empty(),
        "typed secret must not leak into the composer"
    );
    let after = secret_text(&state, 110, 30);
    assert!(!after.contains("typed-value-999"));
    assert!(!after.contains("Request secret"));

    // A resolved event for a queued id drops just that entry; a lost active
    // request clears the stale prompt and shows the next one.
    let mut state = dashboard_state();
    state.busy = true;
    let first = pending_secret("ACTIVE_TOKEN", None, EnvSecretScope::Project);
    let second = pending_secret("QUEUED_TOKEN", None, EnvSecretScope::Project);
    let active_id = first.id;
    state.present_secret_request(first);
    state.present_secret_request(second.clone());
    state.resolve_secret_request(&resolved_secret(
        second.id,
        SecretRequestResolution::Skipped,
        "QUEUED_TOKEN",
        EnvSecretScope::Project,
    ));
    assert!(state.secret_backlog.is_empty());
    assert_eq!(
        state.pending_secret.as_ref().map(|modal| modal.request_id),
        Some(active_id)
    );
    state.secret_request_lost(active_id);
    assert!(state.pending_secret.is_none());
    assert!(state.secret_backlog.is_empty());
}

#[test]
fn secret_overlay_handles_long_unicode_reasons_and_narrow_terminals_without_panicking() {
    let now = Instant::now();
    let reason = format!("{} — needed for the release check", "理由 ".repeat(40));
    let (mut state, _id) = secret_state(pending_secret(
        "UNICODE_TOKEN",
        Some(&reason),
        EnvSecretScope::Global,
    ));
    let raw = "pässwörd-秘密-🔐-42";
    type_text(&mut state, raw, now);
    let mask = "•".repeat(raw.chars().count());
    let modal = state.pending_secret.as_ref().expect("modal");
    assert_eq!(modal.masked_len(), raw.chars().count());
    assert_eq!(modal.value, raw);

    // 40×12: renders without panicking, the title and the masked value field
    // stay visible (scroll-to-focus skips the wrapped reason), and the raw
    // value is never drawn.
    let narrow = secret_text(&state, 40, 12);
    assert_contains(
        &narrow,
        &["secret · Request secret"],
        "narrow secret overlay",
    );
    assert!(
        narrow.contains(&mask),
        "masked value should stay visible in the narrow layout:\n{narrow}"
    );
    assert!(!narrow.contains(raw));
    assert!(!narrow.contains("pässwörd"));
    assert!(!narrow.contains("秘密"));
    assert!(!narrow.contains("🔐"));

    // Inline validation error stays visible on the narrow layout too.
    for _ in 0..raw.chars().count() {
        state.handle_key(press(KeyCode::Backspace), now);
    }
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    let errored = secret_text(&state, 40, 12);
    assert_contains(
        &errored,
        &["invalid value for secret", "not be empty"],
        "narrow error",
    );
    assert!(!errored.contains(raw));

    // Even smaller terminals never panic.
    for (width, height) in [(40u16, 12u16), (24, 8), (12, 5), (8, 4)] {
        let _ = render_at(&state, width, height);
    }

    // 16 KiB cap: typing beyond the limit shows an inline error and keeps the
    // prompt open; the value stays masked and never appears in the buffer.
    let (mut state, _) = secret_state(pending_secret("LIMIT_TOKEN", None, EnvSecretScope::Project));
    let mut oversized = "Zq".repeat(8 * 1024);
    oversized.push('b');
    type_text(&mut state, &oversized, now);
    let text = secret_text(&state, 100, 30);
    assert_contains(&text, &["Values are limited to 16 KiB."], "size error");
    let modal = state.pending_secret.as_ref().expect("modal");
    assert_eq!(modal.value.len(), 16 * 1024);
    assert!(!text.contains("ZqZqZqZq"));
    assert!(state.handle_key(press(KeyCode::Esc), now).len() == 1);
}

#[test]
fn secret_keys_are_documented_in_help_and_key_bindings() {
    let bindings = KEY_BINDINGS
        .iter()
        .map(|(key, action)| format!("{key} {action}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_contains(
        &bindings,
        &[
            "Secret: type / Backspace",
            "Secret: Tab / ← →",
            "Secret: Enter",
            "Secret: Esc / Ctrl+C",
            "masked prompt",
            "cancel the turn",
        ],
        "secret key bindings",
    );
    let mut state = dashboard_state();
    state.open_help();
    let help = question_text(&state, 140, 60);
    assert_contains(
        &help,
        &[
            "Secret prompt: type the value (shown as • per character)",
            "Tab/←→ project/global scope",
            "Esc skip · Ctrl+C cancel turn",
        ],
        "secret help overlay",
    );
}

#[test]
fn session_filter_owns_printable_keys_and_preserves_selection_on_refresh() {
    let mut state = dashboard_state();
    state.composer.set_text("draft");
    let now = Instant::now();
    let a = session_record(Uuid::new_v4(), "Dynamic alpha", AgentMode::Plan);
    let b = session_record(Uuid::new_v4(), "Dynamic beta", AgentMode::Plan);
    state.open_sessions(vec![a.clone(), b.clone()]);
    type_text(&mut state, "dynamic plan", now);
    assert_eq!(state.session_overlay_indices(), &[0, 1]);
    state.handle_key(press(KeyCode::Down), now);
    assert_eq!(
        state.handle_key(ctrl('r'), now),
        vec![Effect::RefreshSessions]
    );
    state.apply_sessions_refresh(vec![b.clone(), a]);
    assert_eq!(state.selected_session_record().unwrap().id, b.id);
    type_text(&mut state, "z", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(state.handle_key(press(KeyCode::Delete), now).is_empty());
    assert!(buffer_text(&render_at(&state, 100, 25)).contains("No sessions match"));
    state.handle_key(press(KeyCode::Backspace), now);
    assert_eq!(state.composer.text(), "draft");
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::LoadSession(b.id)]
    );
}

#[test]
fn session_rename_validation_retry_and_cancel_keep_the_draft_isolated() {
    let mut state = dashboard_state();
    let now = Instant::now();
    let id = state.session_id.unwrap();
    state.open_sessions(vec![session_record(id, "X", AgentMode::Build)]);
    state.handle_key(press(KeyCode::F(2)), now);
    state.handle_key(press(KeyCode::Backspace), now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(buffer_text(&render_at(&state, 100, 25)).contains("cannot be empty"));
    type_text(&mut state, &"界".repeat(121), now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(buffer_text(&render_at(&state, 100, 25)).contains("120 characters"));
    assert!(buffer_text(&render_at(&state, 24, 8)).contains("▏"));
    state.handle_key(press(KeyCode::Esc), now);
    state.handle_key(press(KeyCode::F(2)), now);
    type_text(&mut state, " 日本  ", now);
    let effect = vec![Effect::RenameSession {
        id,
        title: "X 日本".into(),
    }];
    assert_eq!(state.handle_key(press(KeyCode::Enter), now), effect);
    state.session_rename_failed(id, "disk full".into());
    assert!(buffer_text(&render_at(&state, 100, 25)).contains("disk full"));
    assert_eq!(state.handle_key(press(KeyCode::Enter), now), effect);
    state.apply_sessions_refresh(vec![]);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(buffer_text(&render_at(&state, 100, 25)).contains("no longer exists"));
    assert_eq!(state.handle_key(ctrl('n'), now), vec![Effect::NewSession]);
}

#[test]
fn missing_rename_target_keeps_its_draft_and_cannot_be_replaced_on_refresh() {
    let mut state = dashboard_state();
    let now = Instant::now();
    let row = session_record(Uuid::new_v4(), "Original", AgentMode::Build);
    let second = session_record(Uuid::new_v4(), "Other", AgentMode::Build);
    state.composer.set_text("Message draft");
    state.open_sessions(vec![row.clone()]);
    state.handle_key(press(KeyCode::F(2)), now);
    type_text(&mut state, " edited", now);
    assert!(state.apply_sessions_refresh(vec![second]));
    for _ in 0..2 {
        let text = buffer_text(&render_at(&state, 110, 30));
        assert!(text.contains("no longer exists"), "{text}");
        assert!(text.contains("Original edited"), "{text}");
        assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    }
    assert!(state.apply_sessions_refresh(vec![row]));
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    let text = buffer_text(&render_at(&state, 110, 30));
    assert!(text.contains("Chat changed"), "{text}");
    assert!(text.contains("Original edited"), "{text}");
    assert!(!text.contains("no longer exists"), "{text}");
    state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(state.composer.text(), "Message draft");
}

#[test]
fn session_delete_shows_target_and_cascade_on_small_screens_and_blocks_busy_parent() {
    let mut state = dashboard_state();
    let now = Instant::now();
    let root = Uuid::new_v4();
    let mut child = session_record(state.session_id.unwrap(), "child", AgentMode::Build);
    child.parent_id = Some(root);
    let mut rows = vec![child; 1];
    rows.extend(
        (0..25).map(|i| session_record(Uuid::new_v4(), &format!("row {i}"), AgentMode::Plan)),
    );
    rows.push(session_record(
        root,
        &format!("Archive {}", "界".repeat(80)),
        AgentMode::Build,
    ));
    state.open_sessions(rows);
    state.handle_key(press(KeyCode::Up), now);
    assert!(buffer_text(&render_at(&state, 40, 12)).contains("Archive"));
    state.handle_key(press(KeyCode::Delete), now);
    for (w, h) in [(24, 8), (40, 12), (100, 30)] {
        let text = buffer_text(&render_at(&state, w, h));
        assert_contains(
            &text,
            &["Archive", "Permanent", "1 child", "Enter", "Esc"],
            "delete",
        );
    }
    state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(state.selected_session_record().unwrap().id, root);
    state.handle_key(press(KeyCode::Delete), now);
    state.busy = true;
    assert!(state.handle_key(key_char('y'), now).is_empty());
    assert!(buffer_text(&render_at(&state, 40, 12)).contains("Turn running"));
    state.busy = false;
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), now),
        vec![Effect::DeleteSession { id: root }]
    );
}

#[test]
fn bracketed_paste_inserts_once_at_cursor_and_never_activates_shortcuts() {
    let mut state = AppState::new(".");
    state.composer.insert_str("ab");
    state.composer.move_left();
    state.handle_paste("/quit\r\n🙂\r\t?\u{1b}\u{3}");
    let expected = "a/quit\n🙂\n    ?b";
    assert_eq!(state.composer.text(), expected);
    assert!(!state.busy);
    assert!(!state.quit_armed);
    for huge in ["x".repeat(65537), "\n".repeat(1000), "\t".repeat(20000)] {
        state.handle_paste(&huge);
        assert_eq!(state.composer.text(), expected);
    }
    state.overlay = Overlay::Help;
    state.handle_paste("y");
    assert_eq!(state.composer.text(), expected);
    state.close_overlay();
    state.apply_event(&AgentEvent::PermissionRequested {
        request: PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Shell,
            target: "ls".to_owned(),
            description: None,
        },
    });
    state.handle_paste("a\r\n");
    assert!(state.pending_permission.is_some());
    assert_eq!(state.composer.text(), expected);
}

#[test]
fn bracketed_paste_keeps_secrets_masked_and_answers_in_the_question_editor() {
    let (mut state, _) = secret_state(pending_secret("EXAMPLE_KEY", None, EnvSecretScope::Project));
    state.handle_paste("private-value");
    state.handle_paste("invalid\nextra");
    state.handle_paste(&"a".repeat(16384));
    let modal = state.pending_secret.as_ref().unwrap();
    assert_eq!(modal.value, "private-value");
    assert!(!modal.submitting);
    assert!(modal.error.is_some());
    assert!(state.composer.is_empty());
    assert!(!secret_text(&state, 120, 32).contains("private-value"));
    state.present_question(pending_question(vec![qp("Answer", None, &[], false, true)]));
    state.handle_paste("still-private");
    assert!(state
        .pending_question
        .as_ref()
        .unwrap()
        .draft()
        .unwrap()
        .custom
        .is_empty());
    assert!(state.composer.is_empty());

    let (mut form, _) = question_state(vec![qp("Answer", None, &[], false, true)]);
    form.handle_paste("蓝色");
    form.handle_paste("no\nsend");
    form.handle_paste(&"x".repeat(501));
    let modal = form.pending_question.as_ref().unwrap();
    assert_eq!(
        modal.draft().unwrap().custom_answer().as_deref(),
        Some("蓝色")
    );
    assert!(modal.error.is_some());
    assert!(!modal.submitting);
    assert!(form.composer.is_empty());
}

#[test]
fn terminal_timeline_and_find_jump_in_wrapped_history_without_sending() {
    let now = Instant::now();
    let mut state = dashboard_state();
    for turn in 0..15 {
        state.transcript.push(TranscriptEntry::User {
            text: format!("request {turn}: {}", "width ".repeat(16)),
        });
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: format!("Résumé response {turn}"),
        });
    }
    let original = state.transcript.clone();
    type_text(&mut state, "/timeline", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(
        matches!(&state.overlay, Overlay::Navigation{prompts_only:true,matches,..} if matches.len()==15 && matches[0]==28)
    );
    state.handle_paste("request 2:");
    let menu = buffer_text(&render_at(&state, 70, 16));
    assert_contains(&menu, &["Timeline", "request 2:"], "filtered timeline");
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(!state.follow_latest);
    assert!(buffer_text(&render_at(&state, 50, 12)).contains("request 2:"));
    state.handle_key(press_mod(KeyCode::Down, KeyModifiers::ALT), now);
    assert!(buffer_text(&render_at(&state, 70, 15)).contains("request 3:"));
    state.handle_key(press_mod(KeyCode::Up, KeyModifiers::ALT), now);
    assert!(buffer_text(&render_at(&state, 70, 15)).contains("request 2:"));
    type_text(&mut state, "/find RÉSUMÉ response 4", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert!(
        matches!(&state.overlay, Overlay::Navigation{prompts_only:false,matches,..} if matches==&[9])
    );
    state.handle_key(press(KeyCode::Enter), now);
    assert!(buffer_text(&render_at(&state, 70, 15)).contains("Résumé response 4"));
    state.handle_key(press_mod(KeyCode::End, KeyModifiers::CONTROL), now);
    assert!(state.follow_latest);
    assert!(buffer_text(&render_at(&state, 70, 15)).contains("Résumé response 14"));
    type_text(&mut state, "unsent draft", now);
    state.handle_key(ctrl('f'), now);
    type_text(&mut state, "no match", now);
    state.handle_key(press(KeyCode::Enter), now);
    assert!(buffer_text(&render_at(&state, 70, 15)).contains("No matching messages"));
    state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(state.composer.text(), "unsent draft");
    assert_eq!(state.transcript, original);
}

#[test]
fn safety_shortcuts_remain_visible_above_a_long_custom_command_list() {
    let mut commands = tui_builtin_commands();
    for index in 0..120 {
        commands.push(SlashCommand::custom(
            format!("review-{index}"),
            "Inspect this file",
            "Check the file",
        ));
    }
    let mut state = dashboard_state().with_commands(commands);
    state.open_help();
    let top = question_text(&state, 140, 56);
    assert_contains(
        &top,
        &[
            "Secret prompt: type the value",
            "Permission modal: y allow once",
            "Question form:",
            "Slash commands",
        ],
        "safety shortcuts",
    );
    for _ in 0..20 {
        state.handle_key(press(KeyCode::PageDown), Instant::now());
    }
    let bottom = question_text(&state, 140, 56);
    assert_contains(
        &bottom,
        &["Ctrl+X shortcuts", "Ctrl+X E", "Ctrl+X I", "/review-119"],
        "leader keys",
    );
}

#[test]
fn help_separates_long_slash_names_from_descriptions_in_both_columns() {
    let mut state = dashboard_state().with_commands(
        ["review-stage", "review-branch"]
            .into_iter()
            .map(|name| SlashCommand::custom(name, "Inspect the changes", "Show the diff"))
            .collect(),
    );
    state.open_help();
    for width in [100, 150] {
        let text = question_text(&state, width, 120);
        assert_contains(
            &text,
            &[
                "/review-stage Inspect the changes",
                "/review-branch Inspect the changes",
            ],
            "separate command names",
        );
    }
}

#[test]
fn terminal_help_keeps_local_slash_actions_discoverable_with_safety_controls_first() {
    let mut state = dashboard_state();
    state.open_help();
    let first = buffer_text(&render_at(&state, 150, 48));
    assert_contains(
        &first,
        &[
            "Permission modal",
            "Question form",
            "Secret prompt",
            "/detach",
            "Alt+L",
            "Review linked chats in view",
            "Home End",
            "First / latest in workers with an empty draft",
            "also F1, /help or /docs",
        ],
        "first help page",
    );
    let mut pages = first;
    for _ in 0..30 {
        state.handle_key(press(KeyCode::PageDown), Instant::now());
        pages.push_str(&buffer_text(&render_at(&state, 150, 48)));
    }
    assert_contains(
        &pages,
        &[
            "/workers",
            "/mcps",
            "/diff worktree",
            "/diff branch",
            "/diff committed",
            "/diff session",
            "Default diff source",
            "/todos",
            "/lineage",
            "/jobs",
            "Ctrl+X shortcuts",
            "Ctrl+X T then Tab",
            "Insert @session:ID",
        ],
        "local commands",
    );
}

#[test]
fn help_pairs_attachment_controls_before_extensions_without_reordering_completions() {
    let mut state = dashboard_state();
    for n in 0..12 {
        state.commands.insert(
            0,
            SlashCommand::custom(format!("custom-{n}"), "Extension", "UNSENT_BODY"),
        );
    }
    let before = state
        .commands
        .iter()
        .map(|command| command.name.clone())
        .collect::<Vec<_>>();
    state.open_help();
    let first = buffer_text(&render_at(&state, 150, 48));
    let shortcuts = first.split_once("Slash commands").unwrap().1;
    assert!(shortcuts.contains("/attach") && shortcuts.contains("/detach"));
    assert!(shortcuts.find("/attach").unwrap() < shortcuts.find("/detach").unwrap());
    assert!(first.find("Secret prompt").unwrap() < first.find("Slash commands").unwrap());
    assert!(!first.contains("UNSENT_BODY"));
    assert_eq!(
        before,
        state
            .commands
            .iter()
            .map(|command| command.name.clone())
            .collect::<Vec<_>>()
    );
    let mut pages = first;
    for _ in 0..30 {
        state.handle_key(press(KeyCode::PageDown), Instant::now());
        pages.push_str(&buffer_text(&render_at(&state, 150, 48)));
    }
    assert_contains(
        &pages,
        &[
            "/compact",
            "/undo",
            "/redo",
            "/clear",
            "/model",
            "/custom-11",
        ],
        "remaining commands",
    );
    assert!(!pages.contains("UNSENT_BODY"));
}

#[test]
fn terminal_help_filter_matches_one_visible_binding_or_command_even_after_resize() {
    let now = Instant::now();
    let mut state = dashboard_state();
    state.commands.push(SlashCommand::custom(
        "snapshot-check",
        "Réviser les migrations",
        "PRIVATE_TEMPLATE $ARGUMENTS",
    ));
    state.composer.set_text("Unsent draft stays put");
    state.open_help();
    let initial = question_text(&state, 145, 31);
    assert!(initial.contains("/ Find"));
    assert!(state.handle_key(ctrl('f'), now).is_empty());
    type_text(&mut state, "CTRL+X  O", now);
    let page = question_text(&state, 145, 31);
    assert_contains(
        &page,
        &["Find help", "Ctrl+X O", "Inspect visible tool output"],
        "one matching shortcut",
    );
    assert!(!page.contains("Permission modal") && !page.contains("/snapshot-check"));
    state.handle_key(ctrl('u'), now);
    type_text(&mut state, "rÉviser", now);
    let page = question_text(&state, 145, 31);
    assert_contains(
        &page,
        &["/snapshot-check", "Réviser les migrations", "Esc back"],
        "matching description",
    );
    assert!(!page.contains("PRIVATE_TEMPLATE") && !page.contains("Ctrl+X O"));
    state.handle_key(ctrl('u'), now);
    type_text(&mut state, "private_template", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    for (width, height) in [(30, 8), (100, 28)] {
        let page = question_text(&state, width, height);
        assert_contains(
            &page,
            &["Find help", "No matches"],
            "no match in command bodies",
        );
        assert!(!page.contains("/snapshot-check"));
    }
    state.handle_key(ctrl('u'), now);
    type_text(&mut state, "/snapshot-checx", now);
    assert!(question_text(&state, 60, 12).contains("No matches"));
    state.handle_key(press(KeyCode::Backspace), now);
    assert!(question_text(&state, 60, 12).contains("/snapshot-check"));
    state.handle_key(press(KeyCode::Esc), now);
    assert_eq!(question_text(&state, 145, 31), initial);
    state.handle_key(press(KeyCode::Esc), now);
    assert!(state.overlay.is_none());
    assert_eq!(state.composer.text(), "Unsent draft stays put");
    assert!(state.composer.history().is_empty());
}

#[test]
fn terminal_help_can_scroll_and_close_on_narrow_screens() {
    let now = Instant::now();
    let mut state = dashboard_state();
    type_text(&mut state, "/help", now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    let top = buffer_text(&render_at(&state, 55, 14));
    assert!(top.contains("Keymap"));
    state.handle_key(press(KeyCode::PageDown), now);
    assert_ne!(buffer_text(&render_at(&state, 55, 14)), top);
    state.handle_key(press(KeyCode::Home), now);
    assert_eq!(buffer_text(&render_at(&state, 55, 14)), top);
    state.handle_key(press(KeyCode::Esc), now);
    assert!(state.overlay.is_none());
}

#[test]
fn assistant_shortcuts_respect_worker_busy_permission_and_completion_boundaries() {
    let now = Instant::now();
    let shortcuts = [
        ctrl('t'),
        press(KeyCode::BackTab),
        press_mod(KeyCode::Tab, KeyModifiers::SHIFT),
        press(KeyCode::F(4)),
    ];
    let mut state = agent_dashboard_state();
    state.composer.set_text("leave this intact");
    state.busy = true;
    for key in shortcuts {
        assert!(state.handle_key(key, now).is_empty());
    }
    state.busy = false;
    state.apply_event(&AgentEvent::PermissionRequested {
        request: PermissionRequest {
            id: Uuid::new_v4(),
            session_id: state.session_id.unwrap(),
            action: PermissionAction::Read,
            target: "example".to_owned(),
            description: None,
        },
    });
    for key in shortcuts {
        assert!(state.handle_key(key, now).is_empty());
    }
    assert!(state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert_eq!(state.composer.text(), "leave this intact");
    assert!(state.active_agent.is_none());
    let mut child = session_record(Uuid::new_v4(), "Delegated", AgentMode::Explore);
    child.parent_id = state.session_id;
    state.begin_session(&child, &[]);
    for key in shortcuts {
        assert!(state.handle_key(key, now).is_empty());
    }
    assert!(state.active_agent.is_none());
    assert_eq!(state.mode, AgentMode::Explore);

    let mut state = agent_dashboard_state();
    type_text(&mut state, "/review", now);
    let overlay = state.overlay.clone();
    for key in shortcuts {
        assert!(state.handle_key(key, now).is_empty());
        assert_eq!(state.overlay, overlay);
    }
    assert_eq!(state.composer.text(), "/review");
    assert!(state.handle_key(press(KeyCode::Tab), now).is_empty());
    assert_eq!(state.composer.text(), "Review this carefully: $ARGUMENTS");
    assert_eq!(state.handle_key(ctrl('t'), now), vec![Effect::CycleVariant]);
    assert_eq!(
        state.handle_key(press(KeyCode::BackTab), now),
        vec![Effect::SetAgent(Some("coach".into()))]
    );
    state.open_help();
    assert_contains(
        &buffer_text(&render_at(&state, 140, 32)),
        &["Shift+Tab", "F4", "Ctrl+T", "Cycle reasoning effort"],
        "assistant shortcuts",
    );
}

#[test]
fn prompt_stash_preserves_cursor_and_only_restores_into_an_empty_composer() {
    let now = Instant::now();
    let mut state = dashboard_state();
    let original = "!literal draft Δ\nsecond line";
    state.handle_paste(original);
    state.handle_key(press(KeyCode::Left), now);
    let cursor = state.composer.cursor();
    assert!(state.handle_key(press(KeyCode::F(9)), now).is_empty());
    assert!(state.composer.is_empty());
    assert!(!format!("{state:?}").contains("literal draft"));
    state.handle_paste("another draft");
    state.handle_key(press(KeyCode::F(9)), now);
    state.begin_session(
        &session_record(Uuid::new_v4(), "Same workspace", AgentMode::Plan),
        &[],
    );
    assert!(state.handle_key(press(KeyCode::F(10)), now).is_empty());
    let picker = buffer_text(&render_at(&state, 110, 25));
    assert!(picker.find("another draft").unwrap() < picker.find("literal draft").unwrap());
    assert!(!picker.contains("second line"));
    state.handle_paste("do not overwrite");
    state.handle_key(press(KeyCode::Down), now);
    assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
    assert_eq!(state.composer.text(), original);
    assert_eq!(state.composer.cursor(), cursor);
    let mut repeat = press(KeyCode::Enter);
    repeat.kind = crossterm::event::KeyEventKind::Repeat;
    assert!(state.handle_key(repeat, now).is_empty());
    assert!(!state.busy);
    let pop = press_mod(KeyCode::F(9), KeyModifiers::SHIFT);
    assert!(state.handle_key(pop, now).is_empty());
    assert_eq!(state.composer.text(), original);
    assert!(state.composer.history().is_empty());
    assert!(!buffer_text(&render_at(&state, 100, 25)).contains("! shell"));
    state.composer.clear();
    assert!(state.handle_key(pop, now).is_empty());
    assert_eq!(state.composer.text(), "another draft");
    assert!(state.composer.history().is_empty());
}

#[test]
fn prompt_stash_delete_needs_confirmation_and_secret_prompts_own_the_keys() {
    let mut state = dashboard_state();
    let now = Instant::now();
    for draft in ["keep draft", "remove draft"] {
        state.handle_paste(draft);
        state.handle_key(press(KeyCode::F(9)), now);
    }
    state.handle_key(press(KeyCode::F(10)), now);
    state.handle_key(ctrl('d'), now);
    assert!(matches!(
        state.overlay,
        Overlay::Stash { deleting: true, .. }
    ));
    state.handle_key(press(KeyCode::Down), now);
    assert!(matches!(
        state.overlay,
        Overlay::Stash {
            deleting: false,
            selected: 1
        }
    ));
    state.handle_key(press(KeyCode::Up), now);
    state.handle_key(ctrl('d'), now);
    state.handle_key(ctrl('d'), now);
    let screen = buffer_text(&render_at(&state, 110, 25));
    assert!(screen.contains("keep draft"));
    assert!(!screen.contains("remove draft"));
    state.present_secret_request(pending_secret("EXAMPLE_KEY", None, EnvSecretScope::Project));
    state.handle_paste("masked-value");
    for key in [
        press(KeyCode::F(9)),
        press_mod(KeyCode::F(9), KeyModifiers::SHIFT),
        press(KeyCode::F(10)),
    ] {
        assert!(state.handle_key(key, now).is_empty());
    }
    let screen = buffer_text(&render_at(&state, 110, 25));
    assert!(!screen.contains("keep draft") && !screen.contains("masked-value"));
    assert_eq!(state.pending_secret.as_ref().unwrap().value, "masked-value");
    assert!(state.composer.is_empty());
    state.clear_secret_requests();
    state.handle_key(press(KeyCode::Esc), now);
    state.handle_key(press_mod(KeyCode::F(9), KeyModifiers::SHIFT), now);
    assert_eq!(state.composer.text(), "keep draft");
    state.composer.clear();
    state.handle_key(press(KeyCode::Char('!')), now);
    state.handle_paste("never stash this shell command");
    state.handle_key(press(KeyCode::F(9)), now);
    state.handle_key(press(KeyCode::Esc), now);
    state.handle_key(press_mod(KeyCode::F(9), KeyModifiers::SHIFT), now);
    assert!(state.composer.is_empty());
}

#[test]
fn terminal_transcript_visibility_is_reversible_and_applies_to_search() {
    let mut state = populated_state();
    let now = Instant::now();
    let original = state.transcript.clone();
    assert!(state.handle_key(press(KeyCode::F(6)), now).is_empty());
    let hidden = buffer_text(&render_at(&state, 150, 42));
    assert_contains(
        &hidden,
        &["thinking hidden", "hello friend"],
        "hidden reasoning",
    );
    assert!(!hidden.contains("friendlier"));
    state.handle_key(ctrl('f'), now);
    type_text(&mut state, "friendlier", now);
    assert!(buffer_text(&render_at(&state, 100, 22)).contains("No matching messages"));
    state.handle_key(press(KeyCode::Esc), now);
    assert!(state.handle_key(press(KeyCode::F(7)), now).is_empty());
    let compact = buffer_text(&render_at(&state, 150, 42));
    assert_contains(
        &compact,
        &["edit", "details hidden", "Turn complete"],
        "hidden details",
    );
    assert!(!compact.contains("hello friend"));
    assert!(!compact.contains("edited greeting.txt"));
    state.handle_key(ctrl('o'), now);
    state.handle_key(press(KeyCode::F(7)), now);
    state.handle_key(press(KeyCode::F(6)), now);
    assert_eq!(state.transcript, original);
    assert_contains(
        &buffer_text(&render_at(&state, 150, 42)),
        &["friendlier", "hello friend"],
        "restored transcript",
    );
    state.open_help();
    let help = buffer_text(&render_at(&state, 150, 70));
    assert_contains(
        &help,
        &[
            "Shift+F2",
            "recent model",
            "F6",
            "thinking",
            "F7",
            "tool details",
        ],
        "display controls in help",
    );
}

mod transcript_display {
    use super::*;
    use opencode_tui::tui::state::ToolCard;

    fn key(state: &mut AppState, code: KeyCode) {
        assert!(state.handle_key(press(code), Instant::now()).is_empty());
    }

    fn adjust(state: &mut AppState, row: usize, direction: KeyCode) {
        key(state, KeyCode::F(3));
        for _ in 0..row {
            key(state, KeyCode::Down);
        }
        key(state, direction);
        key(state, KeyCode::Esc);
        assert!(state.overlay.is_none());
    }

    fn tool(name: &str, status: ToolStatus) -> TranscriptEntry {
        let mut card = ToolCard::new(
            name,
            name,
            serde_json::json!({"path":format!("{name}-target")}),
        );
        card.status = status;
        card.is_error = status == ToolStatus::Error;
        card.output = format!("{name}-result");
        TranscriptEntry::Tool(Box::new(card))
    }

    fn text(state: &AppState) -> String {
        buffer_text(&render_at(state, 100, 42))
    }

    #[test]
    fn menu_and_shortcuts_are_local_preserve_draft_and_obey_input_ownership() {
        let mut state = populated_state();
        let now = Instant::now();
        let original = state.transcript.clone();
        let totals = state.tokens;
        let history = state.composer.history().to_owned();
        state.composer.set_text("unsent text");
        state.composer.move_left();
        let cursor = state.composer.cursor();
        key(&mut state, KeyCode::F(3));
        assert!(state.overlay.is_modal());
        assert_contains(
            &text(&state),
            &[
                "Transcript display",
                "Verbosity",
                "Medium",
                "Scrollbar",
                "Group reads",
                "Compaction summaries",
                "Tool details",
                "Markdown",
                "Diff wrapping",
            ],
            "view menu",
        );
        state.handle_paste("/view pasted");
        key(&mut state, KeyCode::Enter);
        assert!(text(&state).contains("High"));
        key(&mut state, KeyCode::Char('r'));
        assert!(text(&state).contains("Medium"));
        state.handle_mouse(crossterm::event::MouseEventKind::ScrollDown);
        assert!(matches!(state.overlay, Overlay::Transcript { selected: 1 }));
        for (width, height) in [(1, 1), (3, 4), (16, 8), (30, 12), (56, 18)] {
            let _ = render_at(&state, width, height);
        }
        key(&mut state, KeyCode::F(3));
        assert!(state.overlay.is_none());
        assert_eq!(state.composer.text(), "unsent text");
        assert_eq!(state.composer.cursor(), cursor);
        assert_eq!(state.composer.history(), history);
        assert_eq!(state.transcript, original);
        assert_eq!(state.tokens, totals);
        state.composer.clear();
        type_text(&mut state, "/view", now);
        let popup = state.overlay.clone();
        key(&mut state, KeyCode::F(3));
        assert_eq!(state.overlay, popup);
        key(&mut state, KeyCode::Enter);
        assert!(matches!(state.overlay, Overlay::Transcript { .. }));
        key(&mut state, KeyCode::Esc);
        assert!(state.composer.is_empty());
        for invalid in ["/view raw", "/child unrelated"] {
            state.composer.set_text(invalid);
            key(&mut state, KeyCode::Enter);
            assert_eq!(state.composer.text(), invalid);
        }
        state.composer.clear();
        state.present_secret_request(pending_secret("TEST_KEY", None, EnvSecretScope::Project));
        key(&mut state, KeyCode::F(3));
        assert!(state.overlay.is_none());
        assert!(state.pending_secret.is_some());
        state.clear_secret_requests();
        state.open_help();
        let help = buffer_text(&render_at(&state, 160, 90));
        assert_contains(
            &help,
            &["F3 or /view", "Alt+PgUp", "First worker", "sibling worker"],
            "view keys",
        );
    }

    #[test]
    fn low_summarizes_finished_calls_even_when_medium_exploration_groups_are_off() {
        let mut state = dashboard_state();
        state.transcript = vec![
            tool("bash", ToolStatus::Completed),
            tool("read", ToolStatus::Completed),
            tool("grep", ToolStatus::Completed),
            tool("edit", ToolStatus::Completed),
        ];
        adjust(&mut state, 2, KeyCode::Right);
        let medium = text(&state);
        assert!(medium.contains("read-target") && medium.contains("grep-target"));
        adjust(&mut state, 0, KeyCode::Left);
        let (lines, ranges) = render::transcript_lines(&state, 120, &Theme::default());
        assert_eq!(ranges, [(0, 1); 4]);
        assert_eq!(lines.len(), 1);
        let line = lines[0].to_string();
        assert!(
            line.contains("Activity · 1 command · 1 edit · 1 read · 1 search"),
            "{line}"
        );
        state.selected_tool = Some(1);
        assert!(text(&state).contains("read-target"));
        state.selected_tool = None;
        adjust(&mut state, 0, KeyCode::Right);
        assert!(text(&state).contains("grep-target"));
    }

    #[test]
    fn grouped_cards_preserve_ordinals_selection_and_safety_boundaries() {
        let mut state = dashboard_state();
        state.transcript = vec![
            tool("read", ToolStatus::Completed),
            tool("grep", ToolStatus::Completed),
            tool("list", ToolStatus::Completed),
            tool("bash", ToolStatus::Completed),
            TranscriptEntry::Reasoning {
                message_id: Uuid::new_v4(),
                text: "silent-thought-marker".into(),
            },
            tool("write", ToolStatus::Completed),
            tool("question", ToolStatus::Completed),
            tool("request_secret", ToolStatus::Completed),
            tool("read", ToolStatus::Error),
            tool("webfetch", ToolStatus::Running),
        ];
        let original = state.transcript.clone();
        let (lines, ranges) = render::transcript_lines(&state, 100, &Theme::default());
        assert_eq!(ranges.len(), state.tool_count());
        assert_eq!(ranges[0], ranges[1]);
        assert_eq!(ranges[1], ranges[2]);
        assert_ne!(ranges[2], ranges[3]);
        assert!(lines[ranges[0].0]
            .to_string()
            .contains("2 reads · 1 search"));
        let grouped = text(&state);
        assert!(!grouped.contains("grep-target"));
        assert!(grouped.contains("silent-thought-marker"));
        state.selected_tool = Some(1);
        assert!(text(&state).contains("grep-target"));
        key(&mut state, KeyCode::Enter);
        assert!(text(&state).contains("grep-result"));
        key(&mut state, KeyCode::Enter);
        state.selected_tool = None;
        adjust(&mut state, 2, KeyCode::Right);
        assert!(text(&state).contains("grep-target"));
        adjust(&mut state, 2, KeyCode::Left);
        adjust(&mut state, 0, KeyCode::Left);
        let low = text(&state);
        assert_contains(
            &low,
            &[
                "Activity",
                "1 command",
                "1 thought",
                "1 edit",
                "2 reads",
                "1 search",
                "question-target",
                "request_secret-target",
                "failed",
                "running",
                "webfetch-target",
            ],
            "low verbosity",
        );
        assert!(!low.contains("silent-thought-marker"));
        assert!(!low.contains("bash-target"));
        state.handle_key(ctrl('f'), Instant::now());
        state.handle_paste("silent-thought-marker");
        assert!(text(&state).contains("No matching messages"));
        key(&mut state, KeyCode::Esc);
        adjust(&mut state, 0, KeyCode::Left);
        let high = text(&state);
        assert_contains(
            &high,
            &[
                "grep-target",
                "read-target",
                "bash-target",
                "silent-thought-marker",
            ],
            "high verbosity",
        );
        assert_eq!(state.transcript, original);
    }

    #[test]
    fn summary_visibility_is_reversible_and_applies_to_find() {
        let mut state = dashboard_state();
        let summary = (0..22)
            .map(|i| format!("summary-line-{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        state
            .transcript
            .push(TranscriptEntry::Compaction { summary });
        let original = state.transcript.clone();
        assert!(text(&state).contains("more summary lines"));
        assert!(!text(&state).contains("summary-line-21"));
        adjust(&mut state, 3, KeyCode::Right);
        let folded = text(&state);
        assert!(folded.contains("summary folded"));
        assert!(!folded.contains("summary-line"));
        state.handle_key(ctrl('f'), Instant::now());
        state.handle_paste("summary-line");
        assert!(text(&state).contains("No matching messages"));
        key(&mut state, KeyCode::Esc);
        adjust(&mut state, 3, KeyCode::Right);
        assert!(text(&state).contains("summary-line-21"));
        assert_eq!(state.transcript, original);
    }

    #[test]
    fn wrapping_applies_to_tool_and_fenced_diffs_without_altering_the_source() {
        let mut state = dashboard_state();
        let diff = "+alpha beta gamma delta epsilon 🦀";
        let mut card = ToolCard::new("call", "edit", serde_json::Value::Null);
        card.status = ToolStatus::Completed;
        card.expanded = true;
        card.diff = Some(diff.to_owned());
        state.transcript = vec![
            TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: format!("**Title**\n\x60\x60\x60diff\n{diff}\n\x60\x60\x60"),
            },
            TranscriptEntry::Tool(Box::new(card)),
        ];
        let original = state.transcript.clone();
        let tint = Theme::default().diff_add_bg;
        let rows = |state: &AppState| {
            let (lines, _) = render::transcript_lines(state, 14, &Theme::default());
            lines
                .into_iter()
                .filter(|line| line.spans.iter().any(|span| span.style.bg == Some(tint)))
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        let words = rows(&state);
        assert!(words.len() > 2);
        assert_eq!(words[0].trim_end(), "+alpha beta");
        adjust(&mut state, 7, KeyCode::Right);
        let columns = rows(&state);
        assert_eq!(columns[0], "+alpha beta ga");
        adjust(&mut state, 7, KeyCode::Right);
        let clipped = rows(&state);
        assert_eq!(clipped.len(), 2);
        assert!(clipped
            .iter()
            .all(|row| row.ends_with('…') && row.starts_with("+alpha")));
        adjust(&mut state, 6, KeyCode::Right);
        let source = text(&state);
        assert!(source.contains("**Title**"));
        assert!(source.contains(diff));
        assert_eq!(state.transcript, original);
    }

    #[test]
    fn message_jumps_skip_activity_and_track_the_scrollbar_without_sending() {
        let mut state = dashboard_state();
        for row in 0..10 {
            let id = Uuid::new_v4();
            state.transcript.extend([
                TranscriptEntry::User {
                    text: format!("prompt-{row} {}", "long ".repeat(20)),
                },
                TranscriptEntry::Assistant {
                    message_id: id,
                    text: format!("reply-{row} {}", "long ".repeat(20)),
                },
                tool("grep", ToolStatus::Completed),
                TranscriptEntry::Assistant {
                    message_id: id,
                    text: format!("tail-{row}"),
                },
                TranscriptEntry::Notice {
                    kind: NoticeKind::Success,
                    text: "step done".into(),
                },
            ]);
        }
        let original = state.transcript.clone();
        state.composer.set_text("keep me");
        let thumb = |state: &AppState| {
            let buffer = render_at(state, 60, 15);
            (0..15).find(|&y| {
                buffer
                    .cell((59, y))
                    .is_some_and(|cell| cell.symbol() == "┃")
            })
        };
        assert_eq!(thumb(&state), None);
        adjust(&mut state, 1, KeyCode::Right);
        let bottom = thumb(&state).unwrap();
        let jump = |state: &mut AppState, direction| {
            assert!(state
                .handle_key(press_mod(direction, KeyModifiers::ALT), Instant::now())
                .is_empty());
            buffer_text(&render_at(state, 60, 15))
        };
        assert!(jump(&mut state, KeyCode::PageUp).contains("reply-9"));
        assert!(jump(&mut state, KeyCode::PageUp).contains("prompt-9"));
        assert!(jump(&mut state, KeyCode::PageUp).contains("reply-8"));
        assert!(jump(&mut state, KeyCode::PageDown).contains("prompt-9"));
        assert!(jump(&mut state, KeyCode::PageDown).contains("reply-9"));
        jump(&mut state, KeyCode::PageDown);
        assert!(state.follow_latest);
        state.handle_key(
            press_mod(KeyCode::Home, KeyModifiers::CONTROL),
            Instant::now(),
        );
        assert!(thumb(&state).unwrap() < bottom);
        assert!(jump(&mut state, KeyCode::PageDown).contains("reply-0"));
        assert_eq!(state.composer.text(), "keep me");
        assert_eq!(state.transcript, original);
    }
}

#[test]
fn explicitly_installed_form_keeps_its_draft_without_stealing_a_masked_edit() {
    let (mut state, request) =
        secret_state(pending_secret("EXAMPLE_KEY", None, EnvSecretScope::Project));
    let now = Instant::now();
    type_text(&mut state, "first", now);
    let pending = pending_question(vec![qp("PublicQuestion", None, &[], false, true)]);
    let id = pending.id;
    state.present_question(pending);
    let shown = secret_text(&state, 120, 32);
    assert!(shown.contains("EXAMPLE_KEY") && !shown.contains("PublicQuestion"));
    state.handle_paste("ambiguous");
    type_text(&mut state, "tail", now);
    let secret = state.pending_secret.as_ref().unwrap();
    assert_eq!(secret.value, "firsttail");
    let form = state.pending_question.as_ref().unwrap();
    assert_eq!(form.question_id, id);
    assert!(form.draft().unwrap().custom.is_empty());
    assert!(!form.submitting && state.composer.is_empty());
    assert_eq!(
        state.handle_key(press(KeyCode::Esc), now),
        vec![Effect::SkipSecretRequest {
            secret_request_id: request
        }]
    );
    state.resolve_secret_request(&resolved_secret(
        request,
        SecretRequestResolution::Skipped,
        "EXAMPLE_KEY",
        EnvSecretScope::Project,
    ));
    let shown = secret_text(&state, 120, 32);
    assert!(!shown.contains("EXAMPLE_KEY") && shown.contains("PublicQuestion"));
    assert!(!shown.contains("firsttail"));
    state.handle_paste("answer");
    assert_eq!(
        state
            .pending_question
            .as_ref()
            .unwrap()
            .draft()
            .unwrap()
            .custom_answer()
            .as_deref(),
        Some("answer")
    );
}
