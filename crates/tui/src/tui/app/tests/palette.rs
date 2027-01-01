use super::*;
use crate::tui::completions::{BuiltinCommand, SlashCommand, SlashCommandKind};
use crate::tui::display::Setting;
use crate::tui::palette::Palette;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn menu(host: &Host) -> &Palette {
    let Overlay::Palette(menu) = &host.state.overlay else {
        panic!("expected command palette")
    };
    menu
}

async fn search(host: &mut Host, query: &str) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste(query);
    assert_eq!(menu(host).query, query);
}

const SUMMARY_ACTION: &str = "Toggle compaction summary";

async fn transcript_key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::from(code)))
        .await;
}

pub(super) async fn search_transcript(host: &mut Host, query: &str) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL,
    )))
    .await;
    for c in query.chars() {
        transcript_key(host, KeyCode::Char(c)).await;
    }
    assert_eq!(menu(host).query, query);
}

#[tokio::test]
async fn turn_boundary_ids_only_target_the_reviewed_actions_and_keep_live_guards() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(30);
        for (id, label) in [
            ("session.undo", "Undo turn from a saved prompt"),
            ("session.redo", "Redo turn"),
        ] {
            search_transcript(&mut host, id).await;
            assert_eq!(menu(&host).rows.len(), 1, "{id}");
            let row = &menu(&host).rows[0];
            assert_eq!(row.title, label);
            assert!(row.command.is_empty());
            assert_eq!(row.blocked(&host.state).is_none(), id == "session.undo");
            host.state.busy = true;
            assert!(menu(&host).rows[0].blocked(&host.state).is_some());
            host.state.busy = false;
            host.state.worker_parent = Some(Uuid::new_v4());
            assert!(menu(&host).rows[0].blocked(&host.state).is_some());
            host.state.worker_parent = None;
            host.state.composer.set_text("a draft stays here");
            assert!(menu(&host).rows[0].blocked(&host.state).is_some());
            transcript_key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), "a draft stays here");
            host.state.composer.clear();
            for q in [&id[..id.len() - 1], &format!("{id}.extra")] {
                search_transcript(&mut host, q).await;
                assert!(
                    !menu(&host).rows.iter().any(|row| row.title == label),
                    "{q}"
                );
                transcript_key(&mut host, KeyCode::Esc).await;
            }
        }
        search_transcript(&mut host, "session.undo").await;
        let frame = fork_picker::draw(&mut host, 105, 25);
        assert!(frame.contains("Undo turn from a saved prompt"), "{frame}");
        transcript_key(&mut host, KeyCode::Enter).await;
        assert!(host.state.timeline_menu().is_some());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_palette_requires_one_active_heading_and_a_new_selected_frame() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = false;
        host.state.mini_replay = mini.then_some(30);
        host.state.keymap = serde_json::from_str(if mini {
            r#"{"leader":"none"}"#
        } else {
            r#"{"leader":"f11"}"#
        })
        .unwrap();
        host.state.composer.set_text("unsent λ");
        let cursor = host.state.composer.cursor();
        let index = host.state.transcript.len();
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: format!("{}PRIVATE_TAIL", "line\n".repeat(16)),
        });
        for (query, opening) in [
            ("session.compaction.toggle", true),
            ("toggle compaction summary", false),
            ("toggle compaction", true),
        ] {
            let screen = fork_picker::draw(&mut host, 112, 44);
            assert!(screen.contains("context compacted"));
            search_transcript(&mut host, query).await;
            let row = menu(&host).rows.first().expect("summary command");
            assert_eq!(row.title, SUMMARY_ACTION);
            assert!(row.command.is_empty());
            assert_eq!(
                row.shortcut_hint(&host.state),
                if mini { "" } else { "F11 C" }
            );
            // Typeahead cannot disclose an unseen tail or consume a draft.
            let previous = host.state.folded_summaries.clone();
            transcript_key(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.folded_summaries, previous);
            assert!(matches!(host.state.overlay, Overlay::Palette(_)));
            assert!(fork_picker::draw(&mut host, 112, 44).contains(SUMMARY_ACTION));
            transcript_key(&mut host, KeyCode::Enter).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.summary_folded(index), !opening);
            assert_eq!(host.state.navigation_cursor, Some(index));
            let screen = fork_picker::draw(&mut host, 112, 44);
            assert_eq!(screen.contains("PRIVATE_TAIL"), opening, "{screen}");
            assert_eq!(host.state.composer.text(), "unsent λ");
            assert_eq!(host.state.composer.cursor(), cursor);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_palette_omits_incomplete_ambiguous_and_lookalike_rows() {
    let provider = MockAnthropic::start().await;
    for case in [
        "none",
        "unpainted",
        "offscreen",
        "ambiguous",
        "clipped",
        "quiet",
        "empty",
        "large",
        "worker",
        "streaming",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.transcript = vec![TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "⟳ context compacted · summary folded · Ctrl+X C".into(),
        }];
        let summary = TranscriptEntry::Compaction {
            summary: "one".into(),
        };
        if case != "none" {
            host.state.transcript.push(summary.clone());
        }
        match case {
            "offscreen" => host.state.transcript.push(TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "more\n".repeat(100),
            }),
            "ambiguous" => host.state.transcript.push(summary),
            "quiet" => {
                host.state.mini_replay = Some(25);
                host.state.mini_quiet = true;
            }
            "empty" => {
                host.state.transcript[1] = TranscriptEntry::Compaction {
                    summary: "  ".into(),
                }
            }
            "large" => {
                host.state.transcript[1] = TranscriptEntry::Compaction {
                    summary: "a".repeat(129 * 1024),
                }
            }
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "streaming" => host.state.busy = true,
            _ => {}
        }
        if case != "unpainted" {
            let width = if case == "clipped" { 16 } else { 108 };
            fork_picker::draw(&mut host, width, 34);
        }
        search_transcript(&mut host, "session.compaction.toggle").await;
        assert!(
            menu(&host)
                .rows
                .iter()
                .all(|row| row.title != SUMMARY_ACTION),
            "{case}"
        );
        assert!(host.state.folded_summaries.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_settings_action_id_opens_the_setting_without_cycling_or_mutating_the_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unchanged draft λ");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let view = host.state.view;
    for (binding, label, query, expected) in [
        (
            "{}",
            "F3",
            "SESSION.TOGGLE.EXPLORATION_GROUPING",
            Setting::Exploration,
        ),
        (
            r#"{"settings.open":"f10"}"#,
            "F10",
            "settings session.toggle.sc",
            Setting::Scrollbar,
        ),
        (
            r#"{"settings.open":"none"}"#,
            "",
            "session.verbosity.cycle",
            Setting::Verbosity,
        ),
    ] {
        host.state.keymap = serde_json::from_str(binding).unwrap();
        search_transcript(&mut host, query).await;
        let row = &menu(&host).rows[0];
        assert_eq!(row.title, expected.label());
        assert_eq!(row.shortcut_hint(&host.state), label);
        assert!(row.command.is_empty());
        assert!(row.blocked(&host.state).is_none());
        assert_eq!(host.state.view, view);
        transcript_key(&mut host, KeyCode::Enter).await;
        let Overlay::Transcript { selected } = host.state.overlay else {
            panic!("expected settings for {query}")
        };
        assert_eq!(Setting::ALL[selected], expected);
        transcript_key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.view, view);
        assert_eq!(host.state.composer.text(), "unchanged draft λ");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn palette_assistant_aliases_rank_first_without_replacing_native_commands() {
    for (query, title, command) in [
        ("switch mo", "Choose a model", "model"),
        ("switch  mo", "Choose a model", "model"),
        ("Switch Model", "Choose a model", "model"),
        ("switch a", "Choose an agent", "agent"),
        ("switch agent", "Choose an agent", "agent"),
        ("SWITCH   a", "Choose an agent", "agent"),
        ("switch  agent", "Choose an agent", "agent"),
        ("view subagents", "Browse worker activity", "workers"),
        ("variant cycle", "Cycle reasoning effort", ""),
        ("variant.cycle", "Cycle reasoning effort", ""),
        ("cycle variant", "Cycle reasoning effort", ""),
        ("variants", "Choose reasoning effort", "variants"),
        ("switch session", "Switch session", "sessions"),
    ] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.composer.set_text("untouched");
        state.open_palette();
        state.handle_paste(query);
        let Overlay::Palette(menu) = &state.overlay else {
            panic!("lost {query}")
        };
        assert_eq!(menu.selected, 0);
        let row = menu
            .rows
            .first()
            .unwrap_or_else(|| panic!("no {query} action"));
        assert_eq!(
            (row.title.as_str(), row.command.as_str()),
            (title, command),
            "{query}"
        );
        assert!(!row.prepare());
        assert_eq!(state.composer.text(), "untouched");
    }
}

#[test]
fn bare_switch_lists_both_assistant_pickers_after_existing_matching_commands() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.composer.set_text("unsent");
    state.open_palette();
    state.handle_paste("switch");
    let Overlay::Palette(menu) = &state.overlay else {
        panic!()
    };
    let names = menu
        .rows
        .iter()
        .map(|row| row.command.as_str())
        .collect::<Vec<_>>();
    assert_eq!(menu.selected, 0);
    assert!(
        names.starts_with(&["plan", "build", "sessions"]),
        "{names:?}"
    );
    for command in ["agent", "model"] {
        let matches = menu
            .rows
            .iter()
            .filter(|row| row.command == command)
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1, "{command} {names:?}");
        assert!(!matches[0].prepare());
    }
    assert_eq!(state.composer.text(), "unsent");
    assert_eq!(state.active_agent, None);
}

#[test]
fn palette_assistant_cycle_requires_the_current_primary_session_and_native_variants() {
    for changes in ["busy", "worker", "stale", "shadowed", "cancel"] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.composer.set_text("keep draft");
        state.open_palette();
        state.handle_paste("variant cycle");
        let Overlay::Palette(menu) = &state.overlay else {
            panic!("missing palette")
        };
        assert_eq!(menu.rows[0].title, "Cycle reasoning effort");
        match changes {
            "busy" => state.busy = true,
            "worker" => state.worker_parent = Some(Uuid::new_v4()),
            "stale" => state.session_id = Some(Uuid::new_v4()),
            "shadowed" => {
                let native = SlashCommandKind::Builtin(BuiltinCommand::Variants);
                let entry = state
                    .commands
                    .iter_mut()
                    .find(|item| item.kind == native)
                    .unwrap();
                entry.kind = SlashCommandKind::Custom;
                entry.template = Some("private".into());
            }
            _ => state.cancelling = true,
        }
        assert!(state.accept_overlay_selection().is_empty(), "{changes}");
        assert_eq!(state.take_variant(&Effect::CycleVariant), None);
        assert_eq!(state.composer.text(), "keep draft");
        if changes == "shadowed" {
            state.close_overlay();
            state.open_palette();
            state.handle_paste("variant cycle");
            assert!(
                matches!(&state.overlay, Overlay::Palette(m) if !m.rows.iter().any(|row| row.title == "Cycle reasoning effort"))
            );
        }
    }
}

#[tokio::test]
async fn palette_assistant_cycle_uses_the_active_binding_and_saved_effort_with_the_draft_intact() {
    use opencode_core::ReasoningEffort::{High, Low, Medium, XHigh};
    let fixture = variant_fixture("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("draft Ω");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        for (binding, label, next) in [
            ("{}", "Ctrl+T", Medium),
            (r#"{"variant.cycle":"f7"}"#, "F7", High),
            (r#"{"variant.cycle":"none"}"#, "", XHigh),
        ] {
            host.state.keymap = serde_json::from_str(binding).unwrap();
            search(&mut host, "variant cycle").await;
            let row = &menu(&host).rows[0];
            assert_eq!(row.title, "Cycle reasoning effort");
            assert_eq!(row.shortcut_hint(&host.state), label);
            assert!(row.blocked(&host.state).is_none());
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.runner.config().reasoning_effort, Some(next));
            let status = format!("Reasoning effort · {}", next.label());
            assert!(rendered_screen(&host.state).contains(&status));
            assert_eq!(host.state.composer.text(), "draft Ω");
            assert_eq!(host.state.composer.cursor(), cursor);
            assert!(!host.state.busy && host.active_job.is_none());
        }
    }
    let no_variants = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&no_variants).await;
    search(&mut host, "variant cycle").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("no adjustable reasoning effort"));
    assert!(host.runner.config().reasoning_effort.is_none());
}

#[test]
fn palette_caret_moves_in_long_queries_without_touching_the_original_draft() {
    use crossterm::event::{KeyCode::*, KeyModifiers as Mods};
    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(5);
        state.composer.set_text("hello world");
        for _ in 0..5 {
            state.composer.move_left();
        }
        state.open_palette();
        let query = "abcdefghij".repeat(9);
        state.handle_paste(&query);
        let mut key = |code, mods| {
            let key = KeyEvent::new(code, mods);
            assert!(state.handle_key(key, Instant::now()).is_empty());
        };
        key(Char('a'), Mods::CONTROL);
        key(Char('A'), Mods::SHIFT);
        key(Char('e'), Mods::ALT);
        key(Char('X'), Mods::SHIFT);
        let Overlay::Palette(menu) = &state.overlay else {
            panic!("command palette was dismissed");
        };
        assert_eq!(menu.query, format!("A{query}X"));
        assert_eq!(state.composer.text(), "hello world");
        assert_eq!(state.composer.cursor(), 6);
        assert!(state
            .handle_key(KeyEvent::new(Esc, Mods::NONE), Instant::now())
            .is_empty());
        assert!(state
            .handle_key(KeyEvent::new(Char('X'), Mods::SHIFT), Instant::now())
            .is_empty());
        assert_eq!(state.composer.text(), "hello Xworld");
        assert!(!state.busy && state.overlay.is_none());
    }
}

#[test]
fn palette_caret_edits_whole_graphemes_and_never_accepts_on_motion_or_repeat() {
    use crossterm::event::{KeyCode::*, KeyEventKind::*, KeyModifiers as Mods};
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.composer.set_text("the draft");
    state.open_palette();
    let press = |state: &mut AppState, code, kind| {
        let event = KeyEvent::new_with_kind(code, Mods::NONE, kind);
        assert!(state.handle_key(event, Instant::now()).is_empty());
    };
    state.handle_paste("a👩‍💻e\u{301}界");
    press(&mut state, Left, Press);
    press(&mut state, Left, Repeat);
    press(&mut state, Left, Release);
    assert_eq!(query(&state).query_sides(), ("a👩‍💻", "e\u{301}界"));
    press(&mut state, Delete, Press);
    press(&mut state, Backspace, Press);
    assert_eq!(query(&state).query_sides(), ("a", "界"));
    state.handle_paste("👩💻");
    press(&mut state, Left, Press);
    state.handle_paste("\u{200d}");
    assert_eq!(query(&state).query_sides(), ("a👩‍💻", "界"));
    press(&mut state, Home, Press);
    press(&mut state, Right, Press);
    press(&mut state, Right, Repeat);
    assert_eq!(query(&state).query_sides(), ("a👩‍💻", "界"));
    press(&mut state, End, Press);
    assert_eq!(query(&state).query_sides(), ("a👩‍💻界", ""));
    assert!(state
        .handle_key(KeyEvent::new(Char('u'), Mods::CONTROL), Instant::now())
        .is_empty());
    assert_eq!(query(&state).query_sides(), ("", ""));
    press(&mut state, End, Press);
    assert_eq!(query(&state).selected, query(&state).rows.len() - 1);
    press(&mut state, Home, Press);
    assert_eq!(query(&state).selected, 0);
    state.handle_paste("set");
    press(&mut state, Down, Press);
    assert_eq!(query(&state).selected, 1);
    let rows = query(&state).rows.clone();
    for code in [Home, Right, Left, End] {
        press(&mut state, code, Press);
        assert_eq!(query(&state).selected, 1);
        assert!(query(&state).rows == rows);
    }
    press(&mut state, Enter, Repeat);
    assert_eq!(query(&state).query, "set");
    for rejected in ["\n/quit", "\u{202e}", &"x".repeat(126)] {
        state.handle_paste(rejected);
        assert!(query(&state).invalid);
        for code in [Home, Left, End, Delete, Enter] {
            press(&mut state, code, Press);
            assert_eq!(query(&state).query, "set");
            assert!(query(&state).invalid);
        }
    }
    press(&mut state, Backspace, Press);
    assert!(!query(&state).invalid);
    assert_eq!(query(&state).query_sides(), ("se", ""));
    assert_eq!(state.composer.text(), "the draft");
    assert!(!state.busy);
}

fn query(state: &AppState) -> &Palette {
    let Overlay::Palette(menu) = &state.overlay else {
        panic!("palette closed unexpectedly")
    };
    menu
}

#[test]
fn palette_caret_obeys_remapped_and_disabled_editor_keys_without_global_effects() {
    use crossterm::event::{KeyCode::*, KeyEventKind::*, KeyModifiers as Mods};
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.composer.set_text("private draft");
    state.keymap = serde_json::from_str(
        r#"{
        "input.line.home": "f7", "input.line.end": "ctrl+end",
        "input.visual.line.end": "none", "input.visual.line.home": "none",
        "input.backspace": "none", "input.delete": "f6",
        "input.move.left": "f10", "input.move.right": "none",
        "session.list": "ctrl+a"
    }"#,
    )
    .unwrap();
    state.open_palette();
    state.handle_paste("ABCD");
    let key = |state: &mut AppState, code, mods, kind| {
        let event = KeyEvent::new_with_kind(code, mods, kind);
        assert!(state.handle_key(event, Instant::now()).is_empty());
    };
    for (code, mods) in [
        (Home, Mods::NONE),
        (Char('a'), Mods::CONTROL),
        (Char('a'), Mods::ALT),
        (Left, Mods::NONE),
        (Backspace, Mods::NONE),
    ] {
        key(&mut state, code, mods, Press);
        assert_eq!(query(&state).query_sides(), ("ABCD", ""));
    }
    key(&mut state, F(7), Mods::NONE, Press);
    for (code, mods) in [
        (End, Mods::NONE),
        (Char('e'), Mods::CONTROL),
        (Char('e'), Mods::ALT),
        (Right, Mods::NONE),
        (Delete, Mods::NONE),
    ] {
        key(&mut state, code, mods, Press);
        assert_eq!(query(&state).query_sides(), ("", "ABCD"));
    }
    key(&mut state, End, Mods::CONTROL, Press);
    key(&mut state, F(10), Mods::NONE, Press);
    key(&mut state, F(10), Mods::NONE, Repeat);
    assert_eq!(query(&state).query_sides(), ("AB", "CD"));
    key(&mut state, F(6), Mods::NONE, Press);
    key(&mut state, F(6), Mods::NONE, Repeat);
    assert_eq!(query(&state).query_sides(), ("AB", "D"));
    assert_eq!(state.composer.text(), "private draft");
    assert!(!state.busy);
}

fn palette_point(host: &mut Host, title: &str) -> (u16, u16) {
    let screen = super::slash_pointer::paint(host, 110, 30);
    for y in 0..30 {
        let line = (0..110)
            .map(|x| screen[(x, y)].symbol())
            .collect::<String>();
        if let Some((before, _)) = line.split_once(title) {
            return (before.chars().count() as u16, y);
        }
    }
    panic!("missing {title} in {screen:?}");
}

#[tokio::test]
async fn palette_pointer_highlights_and_reopens_only_reviewed_local_choosers() {
    use super::slash_pointer::{click, key};
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("private question");
        host.state.open_palette();
        let original = host.session_id;
        let new_chat = palette_point(&mut host, "New chat");
        click(&mut host, new_chat).await;
        assert_eq!(menu(&host).rows[menu(&host).selected].title, "New chat");
        key(&mut host, KeyCode::Enter).await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        palette_point(&mut host, "New chat");
        click(&mut host, new_chat).await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        assert_eq!(host.session_id, original);
        let sessions = palette_point(&mut host, "Switch session");
        click(&mut host, sessions).await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        palette_point(&mut host, "Switch session");
        click(&mut host, sessions).await;
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        assert_eq!(host.state.composer.text(), "private question");
        assert_eq!(host.session_id, original);
        assert!(host
            .runtime
            .repository
            .load_messages(original)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn palette_pointer_allowlist_never_replays_enter_in_the_new_picker() {
    use super::slash_pointer::{click, key};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.state.composer.set_text("kept draft");
    for (filter, title) in [
        ("model", "Choose a model"),
        ("agent", "Choose an agent"),
        ("view", "Display and input settings"),
        ("help", "Keyboard shortcuts, help and docs"),
    ] {
        host.state.open_palette();
        host_type(&mut host, filter).await;
        let point = palette_point(&mut host, title);
        click(&mut host, point).await;
        let selected = palette_point(&mut host, title);
        assert_eq!(menu(&host).rows[menu(&host).selected].title, title);
        let before = host.state.view;
        click(&mut host, selected).await;
        key(&mut host, KeyCode::Enter).await;
        assert!(
            matches!(
                (filter, &host.state.overlay),
                ("model", Overlay::Model { .. })
                    | ("agent", Overlay::Agent { .. })
                    | ("view", Overlay::Transcript { .. })
                    | ("help", Overlay::Help)
            ),
            "{filter}"
        );
        assert_eq!(host.state.view, before);
        assert_eq!(host.state.composer.text(), "kept draft");
        super::slash_pointer::paint(&mut host, 110, 30);
        key(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
    }
}

#[tokio::test]
async fn palette_pointer_requires_enter_after_paste_and_for_every_setting() {
    use super::slash_pointer::{click, key};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.state.composer.set_text("unsent text");
    host.state.open_palette();
    host.handle_terminal_event(Event::Paste("/sessions".into()))
        .await;
    let point = palette_point(&mut host, "Switch session");
    for _ in 0..2 {
        click(&mut host, point).await;
        palette_point(&mut host, "Switch session");
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    }
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "settings speed").await;
    let point = palette_point(&mut host, "Scroll speed");
    for _ in 0..2 {
        click(&mut host, point).await;
        palette_point(&mut host, "Scroll speed");
    }
    let before = host.state.view;
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    key(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(host.state.overlay, Overlay::Transcript { selected }
        if Setting::ALL[selected] == Setting::Speed)
    );
    assert_eq!(host.state.view, before);
    assert_eq!(host.state.composer.text(), "unsent text");
}

#[tokio::test]
async fn palette_pointer_loses_press_and_repeat_access_on_every_stale_target() {
    use super::slash_pointer::{click, event, key, paint, DOWN, UP};
    use crossterm::event::MouseButton;
    for change in [
        "held",
        "drag",
        "release",
        "resize",
        "physical",
        "capture",
        "layout",
        "selection",
        "draft",
        "owner",
        "disabled",
        "paste",
        "reopen",
    ] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("draft");
        host.state.open_palette();
        let point = palette_point(&mut host, "Switch session");
        click(&mut host, point).await;
        paint(&mut host, 110, 30);
        if change != "release" {
            host.handle_terminal_event(event(DOWN, point)).await;
        }
        match change {
            "held" => key(&mut host, KeyCode::Enter).await,
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), point))
                    .await;
            }
            "release" => {}
            "resize" => {
                paint(&mut host, 82, 22);
                paint(&mut host, 110, 30);
            }
            "physical" => assert!(host
                .state
                .palette_pointer
                .check_screen(ratatui::layout::Size::new(109, 30), true)),
            "capture" => host.state.view.mouse_capture = false,
            "layout" => host.state.mini_replay = Some(20),
            "selection" => host.state.move_overlay_selection(1),
            "draft" => host.state.composer.set_text("different draft"),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "disabled" => host.state.commands.retain(|command| {
                command.kind != SlashCommandKind::Builtin(BuiltinCommand::Sessions)
            }),
            "paste" => {
                host.handle_terminal_event(Event::Paste("BLOCKED\n/clear".into()))
                    .await;
            }
            "reopen" => {
                key(&mut host, KeyCode::Esc).await;
                host.state.open_palette();
                paint(&mut host, 110, 30);
            }
            _ => unreachable!(),
        }
        host.handle_terminal_event(event(UP, point)).await;
        assert!(
            matches!(host.state.overlay, Overlay::Palette(_)),
            "{change}"
        );
        assert_eq!(
            host.state.composer.text(),
            if change == "draft" {
                "different draft"
            } else {
                "draft"
            }
        );
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn palette_pointer_wheel_stays_inside_complete_results_and_preserves_keyboard_access() {
    use super::slash_pointer::{click, event, key, paint};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    host.state.open_palette();
    let row = palette_point(&mut host, "Switch session");
    for point in [(0, 0), (row.0, row.1 - 2), (row.0, row.1 - 1)] {
        host.handle_terminal_event(event(MouseEventKind::ScrollDown, point))
            .await;
        assert_eq!(menu(&host).selected, 0);
        paint(&mut host, 110, 30);
    }
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, row))
        .await;
    assert_eq!(menu(&host).selected, 1);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(menu(&host).selected, 1);
    paint(&mut host, 110, 30);
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, row))
        .await;
    assert_eq!(menu(&host).selected, 0);
    // The first result is physically clipped at this width.
    host_type(&mut host, "help").await;
    assert_eq!(
        menu(&host).rows[0].title,
        "Keyboard shortcuts, help and docs"
    );
    let incomplete = (5, row.1);
    for _ in 0..2 {
        paint(&mut host, 24, 30);
        click(&mut host, incomplete).await;
        assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    }
    paint(&mut host, 110, 30);
    key(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Help));
}

#[test]
fn palette_search_owns_the_title_without_moving_results_in_either_layout() {
    use ratatui::{backend::TestBackend, Terminal};

    for mini in [false, true] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.mini_replay = mini.then_some(5);
        state.composer.set_text("untouched draft");
        state.open_palette();
        let screen = |state: &mut AppState, width| {
            let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
            terminal
                .draw(|frame| render::draw_interactive(frame, state))
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .chunks(usize::from(width))
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect::<Vec<_>>()
        };
        let lines = screen(&mut state, 100);
        let title = lines
            .iter()
            .position(|line| line.contains("Commands · 1/"))
            .unwrap();
        assert!(lines[title].contains("▌Search commands"), "{lines:#?}");
        assert!(lines[title].contains("Ctrl+P"));
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("Search commands"))
                .count(),
            1
        );
        assert!(lines[title + 2].contains(&query(&state).rows[0].title));
        assert_eq!(query(&state).page, 14);
        state.handle_mouse(MouseEventKind::ScrollDown);
        let lines = screen(&mut state, 100);
        assert!(lines[title].contains("Commands · 2/"));
        assert_eq!(query(&state).selected, 1);
        state.handle_paste("settings speed");
        let lines = screen(&mut state, 100);
        assert!(lines[title].contains("settings speed▌"));
        assert!(lines[title].contains("Commands · 1/"));
        assert!(lines[title + 2].contains("Scroll speed"));
        for width in [34, 42, 49] {
            let compact = screen(&mut state, width);
            assert!(compact[title].contains("settings speed▌"), "{width}");
            assert!(compact[title + 1].contains("Commands · 1/"));
            assert!(compact[title + 1].contains("Ctrl+P"));
            assert!(compact[title + 2].contains("Scroll speed"));
            assert_eq!(query(&state).page, 14);
        }
        state.handle_paste("REJECTED\n/exit");
        let lines = screen(&mut state, 100);
        assert!(lines[title + 1].contains(crate::tui::palette::INVALID));
        assert!(lines.iter().all(|line| !line.contains("REJECTED")));
        assert!(query(&state).invalid);
        assert_eq!(state.composer.text(), "untouched draft");
    }
}

#[test]
fn palette_caret_stays_painted_through_narrow_unicode_resizes() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.open_palette();
    let half = "界👩‍💻e\u{301}".repeat(9);
    state.handle_paste(&format!("{half}{half}"));
    for _ in 0..27 {
        assert!(state
            .handle_key(
                KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
                Instant::now()
            )
            .is_empty());
    }
    assert_eq!(query(&state).query_sides(), (half.as_str(), half.as_str()));
    for width in 7..=62 {
        let mut terminal = Terminal::new(TestBackend::new(width, 15)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, &mut state))
            .unwrap();
        let cells = terminal.backend().buffer().content();
        assert_eq!(
            cells.iter().filter(|c| c.symbol() == "▌").count(),
            1,
            "{width}"
        );
        for symbol in cells.iter().map(|c| c.symbol()) {
            if symbol.contains(['👩', '💻']) {
                assert_eq!(symbol, "👩‍💻", "width {width}");
            }
            assert!(!symbol.ends_with('\u{200d}'));
        }
    }
    assert_eq!(query(&state).query_sides(), (half.as_str(), half.as_str()));
}

#[test]
fn palette_message_action_id_navigates_only_visible_message_boundaries_in_this_chat() {
    for (busy, worker) in [(false, false), (true, false), (false, true)] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.worker_parent = worker.then(Uuid::new_v4);
        state.composer.set_text("private draft");
        state.composer.move_left();
        let cursor = state.composer.cursor();
        let first = Uuid::new_v4();
        state.transcript = vec![
            TranscriptEntry::User {
                text: "opening".into(),
            },
            TranscriptEntry::Reasoning {
                message_id: first,
                text: "thought".into(),
            },
            TranscriptEntry::Assistant {
                message_id: first,
                text: "first answer".into(),
            },
            TranscriptEntry::Assistant {
                message_id: first,
                text: "continuation".into(),
            },
            TranscriptEntry::User {
                text: "recent".into(),
            },
            TranscriptEntry::User {
                text: "[PDF: report.pdf]".into(),
            },
            TranscriptEntry::Assistant {
                message_id: Uuid::new_v4(),
                text: "final".into(),
            },
        ];
        if busy {
            let hidden = Uuid::new_v4();
            state.mini_replay = Some(10);
            state.mini_quiet = true;
            state.busy = true;
            state.stream_assistant = Some(hidden);
            state.transcript.push(TranscriptEntry::Assistant {
                message_id: hidden,
                text: "HIDDEN_STREAM".into(),
            });
        }
        for (keyword, expected) in [
            ("session.message.previous", 6),
            ("Previous message", 4),
            ("session.message.next", 6),
            ("session.message.user.previous", 4),
            ("Previous user message", 0),
            ("session.message.user.next", 4),
            ("session.message.pre", 2),
            ("Next message", 4),
            ("Previous prompt", 0),
            ("Next user message", 4),
            ("session.message.user.pre", 0),
            ("session.messages_last_user", 4),
            ("Jump to last user message", 4),
            ("last prompt", 4),
        ] {
            let before = state.navigation_cursor;
            state.open_palette();
            state.handle_paste(keyword);
            let row = query(&state)
                .rows
                .first()
                .unwrap_or_else(|| panic!("missing {keyword}"));
            assert!(row.command.is_empty(), "{keyword}");
            assert!(row.blocked(&state).is_none(), "{keyword}");
            assert_eq!(state.navigation_cursor, before);
            assert!(state.accept_overlay_selection().is_empty());
            assert_eq!(state.navigation_cursor, Some(expected), "{keyword}");
            assert_eq!(state.pending_jump, Some(expected), "{keyword}");
            assert_eq!(state.composer.text(), "private draft");
            assert_eq!(state.composer.cursor(), cursor);
        }
        state.open_palette();
        state.handle_paste("session.message.previous");
        state.session_id = Some(Uuid::new_v4());
        assert!(state.accept_overlay_selection().is_empty());
        assert_eq!(state.navigation_cursor, Some(4));
    }
}

#[test]
fn palette_message_action_id_reports_only_the_shortcuts_still_owned_by_navigation() {
    for (id, title, default) in [
        ("session.message.previous", "Previous message", "Alt+PgUp"),
        ("session.message.next", "Next message", "Alt+PgDn"),
        (
            "session.messages_last_user",
            "Jump to last user message",
            "Alt+End",
        ),
        ("session.message.user.next", "Next prompt", "Alt+↓"),
        ("session.message.user.previous", "Previous prompt", "Alt+↑"),
    ] {
        for binding in [None, Some("f5"), Some("none")] {
            let mut state = AppState::new(".");
            state.session_id = Some(Uuid::new_v4());
            if let Some(binding) = binding {
                state.keymap = serde_json::from_value(serde_json::json!({(id):binding})).unwrap();
            }
            state.open_palette();
            state.handle_paste(id);
            let row = query(&state)
                .rows
                .first()
                .unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(row.title, title);
            let expected = match binding {
                Some("f5") => "F5",
                Some("none") if !id.starts_with("session.message.user.") => "",
                _ => default,
            };
            assert_eq!(row.shortcut_hint(&state), expected, "{id}");
        }
    }
    for tabs in [true, false] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.view.alt_arrow_tabs = tabs;
        if !tabs {
            state.keymap = serde_json::from_str(
                r#"{"session.message.previous":"alt+up","session.message.next":"alt+down"}"#,
            )
            .unwrap();
        }
        state.open_palette();
        for (title, key) in [
            ("Previous prompt", "Super+Alt+["),
            ("Next prompt", "Super+Alt+]"),
        ] {
            let row = query(&state)
                .rows
                .iter()
                .find(|row| row.title == title)
                .unwrap();
            assert_eq!(row.shortcut_hint(&state), key);
        }
    }
}

#[test]
fn palette_motion_action_id_reuses_native_navigation_and_rejects_ambiguous_or_stale_rows() {
    fn setup(busy: bool, worker: bool) -> AppState {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.composer.set_text("private draft");
        state.transcript.push(TranscriptEntry::User {
            text: "first".into(),
        });
        state.busy = busy;
        state.worker_parent = worker.then(Uuid::new_v4);
        state.viewport_rows = 9;
        state.scroll_up(20);
        state
    }
    for (keyword, title, expected) in [
        ("session.first", "First message", 0),
        ("session.last", "Follow latest message", 0),
        ("last message", "Follow latest message", 0),
        ("session.page.up", "Page up", 29),
        ("session.page.down", "Page down", 11),
        ("session.half.page.up", "Half page up", 24),
        ("session.half.page.down", "Half page down", 16),
        ("SESSION.HALF.PAGE.D", "Half page down", 16),
        ("session.line.up", "Line up", 21),
        ("session.line.u", "Line up", 21),
        ("session.line.down", "Line down", 19),
    ] {
        for (busy, worker) in [(false, false), (true, false), (false, true)] {
            let mut state = setup(busy, worker);
            state.open_palette();
            state.handle_paste(keyword);
            let row = query(&state)
                .rows
                .first()
                .unwrap_or_else(|| panic!("missing {keyword}"));
            assert_eq!(row.title, title, "{keyword}");
            assert!(row.command.is_empty());
            assert!(row.blocked(&state).is_none());
            assert_eq!(state.scroll_back, 20);
            assert!(state.accept_overlay_selection().is_empty());
            assert!(state.overlay.is_none());
            assert_eq!(state.scroll_back, expected, "{keyword}");
            assert_eq!(state.follow_latest, title == "Follow latest message");
            assert_eq!(state.pending_jump, (title == "First message").then_some(0));
            assert_eq!(state.composer.text(), "private draft");
        }
    }
    for keyword in [
        "session.half.page.",
        "session.page.",
        "session.line.",
        "session.line.up.extra",
    ] {
        let mut state = setup(false, false);
        state.open_palette();
        state.handle_paste(keyword);
        assert!(query(&state).rows.is_empty(), "{keyword}");
    }
    let mut state = setup(false, false);
    state.open_palette();
    state.handle_paste("session.line.up");
    state.session_id = Some(Uuid::new_v4());
    assert!(state.accept_overlay_selection().is_empty());
    assert_eq!(state.scroll_back, 20);
    assert_eq!(state.composer.text(), "private draft");
}

#[test]
fn palette_motion_action_id_prefers_an_additional_binding_and_keeps_the_fixed_chord() {
    for (id, title, key, fallback) in [
        ("session.line.up", "Line up", 'y', "Ctrl+Alt+Y"),
        ("session.line.down", "Line down", 'e', "Ctrl+Alt+E"),
        ("session.half.page.up", "Half page up", 'u', "Ctrl+Alt+U"),
        (
            "session.half.page.down",
            "Half page down",
            'd',
            "Ctrl+Alt+D",
        ),
    ] {
        for extra in ["f5", "none"] {
            let mut state = AppState::new(".");
            state.session_id = Some(Uuid::new_v4());
            state.keymap = serde_json::from_value(serde_json::json!({(id): extra})).unwrap();
            state.viewport_rows = 8;
            state.scroll_up(12);
            state.open_palette();
            state.handle_paste(title);
            let row = &query(&state).rows[0];
            assert_eq!(
                row.shortcut_hint(&state),
                if extra == "f5" { "F5" } else { fallback }
            );
            assert!(state.accept_overlay_selection().is_empty());
            let desired = state.scroll_back;
            assert_ne!(desired, 12);
            state.scroll_back = 12;
            let fixed = KeyEvent::new(
                KeyCode::Char(key),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            );
            assert!(state.handle_key(fixed, Instant::now()).is_empty());
            assert_eq!(state.scroll_back, desired, "{id}");
            if extra == "f5" {
                state.scroll_back = 12;
                assert!(state
                    .handle_key(KeyEvent::from(KeyCode::F(5)), Instant::now())
                    .is_empty());
                assert_eq!(state.scroll_back, desired, "{id}");
            }
        }
    }
}

#[test]
fn palette_transcript_motion_matches_shortcuts_and_respects_the_painted_height() {
    use crate::tui::state::TranscriptEntry;

    for height in [1, 2, 9, 20, 43] {
        for (busy, worker) in [(false, false), (true, false), (false, true)] {
            let mut state = AppState::new(".");
            state.session_id = Some(Uuid::new_v4());
            state.composer.set_text("do not submit");
            state.transcript.push(TranscriptEntry::User {
                text: "first".into(),
            });
            state.viewport_rows = height;
            state.busy = busy;
            state.worker_parent = worker.then(Uuid::new_v4);
            let half = (height / 2).max(1);
            for (title, expected) in [
                ("Line up", 1),
                ("Half page up", half + 1),
                ("Page up", half + 1 + height),
                ("Line down", half + height),
                ("Half page down", height),
                ("Page down", 0),
                ("First message", 0),
                ("Follow latest message", 0),
            ] {
                state.open_palette();
                state.handle_paste(title);
                let Overlay::Palette(menu) = &state.overlay else {
                    panic!("missing {title}")
                };
                assert_eq!(menu.rows[0].title, title);
                assert!(state.accept_overlay_selection().is_empty());
                assert!(state.overlay.is_none());
                assert_eq!(state.scroll_back, expected, "{title}, {height}");
                assert_eq!(
                    state.follow_latest,
                    matches!(title, "Page down" | "Follow latest message")
                );
                assert_eq!(state.pending_jump, (title == "First message").then_some(0));
                assert_eq!(state.composer.text(), "do not submit");
            }
        }
    }
}

#[test]
fn palette_motion_is_local_to_one_open_session_and_modal_page_keys_stay_inside() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    state.viewport_rows = 11;
    state.scroll_up(9);
    state.open_palette();
    for code in [KeyCode::PageUp, KeyCode::PageDown] {
        assert!(state
            .handle_key(KeyEvent::new(code, KeyModifiers::NONE), Instant::now())
            .is_empty());
        assert_eq!(state.scroll_back, 9);
        assert!(matches!(&state.overlay, Overlay::Palette(_)));
    }
    state.handle_paste("Half page up");
    state.session_id = Some(Uuid::new_v4());
    assert!(state.accept_overlay_selection().is_empty());
    assert_eq!(state.scroll_back, 9);
}

#[tokio::test]
async fn palette_shortcuts_restore_a_completion_and_search_settings_without_mutating_the_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    type_into(&mut host.state, "/");
    host_key_plain(&mut host, KeyCode::Down).await;
    let previous = host.state.overlay.clone();
    for (key, modifiers) in [
        ('p', KeyModifiers::CONTROL),
        ('P', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
        ('k', KeyModifiers::SUPER),
    ] {
        host_key(&mut host, KeyCode::Char(key), modifiers).await;
        let initial = rendered_screen(&host.state);
        assert!(
            initial.contains("Ctrl+P")
                && initial.contains("Switch session")
                && initial.contains("Ctrl+L"),
            "{initial}"
        );
        assert_eq!(menu(&host).selected, 0);
        for (width, height) in [(1, 1), (9, 5), (25, 12), (75, 18)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| render::draw_interactive(frame, &mut host.state))
                .unwrap();
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
        assert_eq!(menu(&host).selected, menu(&host).page);
        host_key_plain(&mut host, KeyCode::PageUp).await;
        host.state.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(menu(&host).selected, 1);
        host.state.handle_paste("scroll\n/undo");
        assert!(menu(&host).invalid);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(menu(&host).invalid);
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(!menu(&host).invalid);
        host.state.handle_paste(&"x".repeat(129));
        assert!(menu(&host).invalid);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.overlay, previous);
        assert_eq!(host.state.composer.text(), "/");
    }
    let before = host.state.view;
    search(&mut host, "settings speed").await;
    assert_eq!(menu(&host).rows[0].title, "Scroll speed");
    host_key_plain(&mut host, KeyCode::Enter).await;
    let Overlay::Transcript { selected } = host.state.overlay else {
        panic!("expected display settings")
    };
    assert_eq!(Setting::ALL[selected], Setting::Speed);
    assert_eq!(host.state.view, before);
    assert_eq!(host.state.composer.text(), "/");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_consequential_commands_need_an_explicit_separate_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command(
        "q",
        "---\ndescription: Custom shortcut\n---\nprivate template content",
    );
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let initial = host.state.mode;
    for name in [
        "q",
        "undo",
        "redo",
        "compact",
        "build",
        "plan",
        "fork",
        "reload",
        "copy",
        "exit",
        "editor",
        "cd",
        "rename",
        "attach",
        "detach",
        "paste-image",
    ] {
        search(&mut host, name).await;
        let row = &menu(&host).rows[0];
        assert_eq!(row.command, name);
        assert!(row.prepare() && row.blocked(&host.state).is_none());
        assert!(!rendered_screen(&host.state).contains("private template"));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text().trim(), format!("/{name}"));
        assert!(!host.state.busy && !host.quitting && host.terminal_action.is_none());
        assert_eq!(host.session_id, owner);
        assert_eq!(host.state.mode, initial);
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text().trim(), format!("/{name}"));
        host.state.composer.clear();
        host.state.close_overlay();
    }
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_refuses_to_replace_files_recalled_text_or_live_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nbody\n%%EOF");
    submit_draft(&mut host, "/attach keep.pdf").await;
    search(&mut host, "undo").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("Draft kept"));
    assert!(host.state.composer.is_empty() && host.state.has_files());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("work in progress");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    search(&mut host, "rename").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    assert_eq!(host.state.composer.cursor(), cursor);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    search(&mut host, "new").await;
    let parent = host.session_id;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, parent);
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, parent);
    assert_eq!(host.state.composer.text(), "work in progress");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.has_files());
    host.state.composer.record_prompt("old prompt");
    assert!(host.state.composer.history_prev());
    search(&mut host, "attach").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.composer.history_next());
    assert_eq!(host.state.composer.text(), "work in progress");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn exact_id_search_is_workspace_scoped_and_does_not_switch_before_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let original = host.session_id;
    let repository = host.runtime.repository.clone();
    let local = repository
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-model").with_title("Local match"),
        )
        .unwrap();
    let foreign = repository
        .create_session(
            &NewSession::new("another workspace", "test-model").with_title("Foreign title"),
        )
        .unwrap();
    repository
        .create_session(
            &NewSession::new(&host.runtime.workspace_key, "test-model")
                .with_title(foreign.id.to_string()),
        )
        .unwrap();
    host.state.composer.set_text("unsent");
    for id in [local.id, foreign.id] {
        search(&mut host, &id.to_string()).await;
        assert!(!format!("{:?}", host.state.overlay).contains(&id.to_string()));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, original);
        assert!(matches!(host.state.overlay, Overlay::Sessions { .. }));
        assert_eq!(
            host.state.selected_session_record().map(|row| row.id),
            (id == local.id).then_some(local.id)
        );
        assert!(!rendered_screen(&host.state).contains("Foreign title"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent");
    }
    search(&mut host, &local.id.to_string()).await;
    let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.new_session();
    host.execute_effect(stale).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn prompt_ownership_interrupts_palettes_and_blocks_stale_or_busy_submissions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    for ask in ["permission", "secret", "question"] {
        search(&mut host, "ignored query").await;
        match ask {
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Read,
                target: "file".into(),
                description: None,
            }),
            "secret" => host.state.present_secret_request(PendingSecretRequest {
                id: Uuid::new_v4(),
                session_id,
                call_id: "env".into(),
                created_at: 1,
                name: "TEST_KEY".into(),
                reason: None,
                scope: EnvSecretScope::Project,
            }),
            _ => host.state.present_question(PendingQuestion {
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
            }),
        }
        host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
        host_key(&mut host, KeyCode::Char('k'), KeyModifiers::SUPER).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        if let Some(secret) = &host.state.pending_secret {
            assert!(secret.value.is_empty());
        }
        host.state.pending_permission = None;
        host.state.clear_secret_requests();
        host.state.clear_questions();
    }
    prepare_queue_job(&mut host);
    queue_text(&mut host, "hold this").await;
    search(&mut host, "model").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    host.execute_effect(Effect::SendPrompt("stale".into()))
        .await;
    let completed = synthetic_turn(&host, TurnStopReason::Completed);
    host.handle_background(completed).await;
    assert_eq!(host.state.queued().unwrap()[0], "hold this");
    assert!(!host.state.followups.running(session_id));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.worker_parent = Some(Uuid::new_v4());
    search(&mut host, "agent").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("primary chat"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("problems");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Diagnostics(_)));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn custom_choices_are_bounded_and_can_never_resolve_to_a_replaced_entry() {
    let mut state = AppState::new(".");
    state.session_id = Some(Uuid::new_v4());
    for i in 0..650 {
        let mut item = SlashCommand::builtin(BuiltinCommand::Help);
        item.kind = SlashCommandKind::Custom;
        item.name = format!("action-{i}");
        item.template = Some("private template".into());
        state.commands.push(item);
    }
    state.open_palette();
    assert!(
        matches!(&state.overlay,Overlay::Palette(menu) if menu.limited && menu.rows.len()==256)
    );
    state.handle_paste("action-649");
    assert!(matches!(&state.overlay,Overlay::Palette(menu) if menu.rows[0].command=="action-649"));
    state.commands.pop();
    assert!(state.accept_overlay_selection().is_empty());
    assert!(matches!(&state.overlay, Overlay::Palette(_)) && state.composer.is_empty());
}

#[tokio::test]
async fn clear_prompt_uses_the_checked_live_palette_and_preserves_the_entire_selection() {
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(10)] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.state.keymap =
            serde_json::from_str(r#"{"prompt.clear":"<leader>j","prompt.stash.pop":"f5"}"#)
                .unwrap();
        let draft = "the whole café draft";
        host.state.composer.set_text(draft);
        host.state.composer.select_drag(2..9, false);
        for term in ["clear prompt", "prompt.clear", "input_clear", "clear input"] {
            search(&mut host, term).await;
            let row = &menu(&host).rows[0];
            assert_eq!(row.title, "Clear prompt", "{term}");
            assert_eq!(row.shortcut_hint(&host.state), "Ctrl+X J");
            assert!(row.blocked(&host.state).is_none());
            assert!(row.hint().contains("memory"));
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.selection(), Some(2..9));
            assert_eq!(host.state.stash_len(), 0);
        }
        search(&mut host, "clear prompt").await;
        host.state.composer.insert_str("changed");
        let changed = host.state.composer.text();
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), changed);
        assert_eq!(host.state.stash_len(), 0);
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), draft);
        search(&mut host, "clear prompt").await;
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert_eq!(host.state.stash_len(), 1);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy);
        let frame = fork_picker::draw(&mut host, 100, 25);
        assert!(frame.contains("F5 to restore"), "{frame}");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(host.state.composer.text(), draft);
        assert_eq!(host.state.composer.selection(), Some(2..9));
        assert_eq!(host.state.composer.cursor(), 2);
        assert!(host.state.composer.history().is_empty());
        assert_eq!(host.state.stash_len(), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_draft_rows_report_effective_keys_and_legacy_names_after_remaps() {
    let f = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&f).await;
    host.state.composer.set_text("instruction");
    for mini in [Some(10), None] {
        host.state.mini_replay = mini;
        host.state.keymap = serde_json::from_str(r#"{"keybinds":{"leader":"f11","prompt_stash":"f4","prompt_stash_pop":"<leader>j","prompt_stash_list":false}}"#).unwrap();
        for (query, title, hint) in [
            ("stash save", "Stash prompt", "F4"),
            ("prompt_stash", "Stash prompt", "F4"),
            ("prompt.stash.pop", "Restore latest stashed prompt", "F11 J"),
            ("prompt_stash_pop", "Restore latest stashed prompt", "F11 J"),
            (
                "prompt_stash_list",
                "Browse stashed drafts and saved copies",
                "",
            ),
        ] {
            search(&mut host, query).await;
            let row = &menu(&host).rows[0];
            assert_eq!(row.title, title, "{query}");
            assert_eq!(row.shortcut_hint(&host.state), hint, "{query}");
            let screen = rendered_screen(&host.state);
            assert!(
                !screen.contains("Shift+F9") && !screen.contains(" F10"),
                "{screen}"
            );
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
        }
        host.state.keymap =
            serde_json::from_str(r#"{"prompt.stash":"none","prompt.stash.pop":"none"}"#).unwrap();
        search(&mut host, "prompt.stash").await;
        let row = &menu(&host).rows[0];
        assert!(row.shortcut_hint(&host.state).is_empty());
        assert!(row.blocked(&host.state).is_none());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        search(&mut host, "stash pop").await;
        assert!(menu(&host).rows[0].shortcut_hint(&host.state).is_empty());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "instruction");
        assert!(host.state.stash_len() == 0 && host.state.composer.history().is_empty());
    }
}

#[tokio::test]
async fn palette_stashes_and_restores_an_exact_unsent_draft_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("draft.pdf", "%PDF-1.7\ninitial\n%%EOF");
    for mini in [true, false] {
        host.state.mini_replay = mini.then_some(20);
        let body = "private café\nreview 東京 later";
        host.state
            .pending_files
            .append(&fixture.workspace.join("draft.pdf"))
            .unwrap();
        let batch = host.state.pending_files.batch_id();
        host.state.composer.set_text(body);
        host.state.composer.select_all();
        let selection = host.state.composer.selection();
        assert!(selection.is_some());
        let cursor = host.state.composer.cursor();
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
        search(&mut host, "stash prompt").await;
        let row = &menu(&host).rows[0];
        assert_eq!(
            (row.title.as_str(), row.group, row.key),
            ("Stash prompt", "Prompt", "F9")
        );
        assert!(!row.prepare() && row.command.is_empty() && row.blocked(&host.state).is_none());
        assert!(rendered_screen(&host.state).contains("in memory"));
        assert!(!format!("{:?}", menu(&host)).contains("private"));
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text(), body);
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert_eq!(host.state.stash_len(), 1);
        assert!(host.state.overlay.is_none());
        search(&mut host, "stash list").await;
        assert_eq!(menu(&host).rows[0].key, "F10");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Stash {
                selected: 0,
                deleting: false
            }
        ));
        host_key_plain(&mut host, KeyCode::Esc).await;
        for query in ["prompt.stash.pop", "stash pop", "restore latest"] {
            search(&mut host, query).await;
            let row = &menu(&host).rows[0];
            assert_eq!(
                (row.title.as_str(), row.key),
                ("Restore latest stashed prompt", "Shift+F9")
            );
            assert!(row.blocked(&host.state).is_none());
            if query != "restore latest" {
                host_key_plain(&mut host, KeyCode::Esc).await;
                assert_eq!(host.state.stash_len(), 1);
            }
        }
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.composer.text(), body);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), selection);
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert_eq!(host.state.stash_len(), 0);
        assert!(host.state.composer.history().is_empty());
        assert!(fork_picker::draw(&mut host, 90, 22).contains("private café"));
        assert!(!host.state.picker_barrier);
        assert!(host.state.pending_files.remove(0));
        host.state.composer.clear();
    }
    let hash = opencode_storage::snapshots::workspace_hash(&host.runtime.workspace_root);
    assert!(!host
        .runtime
        .loaded
        .paths
        .data_dir
        .join(format!("tui-drafts-{hash}.json"))
        .exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_stash_blocks_empty_full_recalled_or_busy_actions_and_preserves_files() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for (name, reason) in [
        ("prompt.stash", "Type a draft"),
        ("stash pop", "No stashed drafts"),
    ] {
        search(&mut host, name).await;
        assert!(menu(&host).rows[0]
            .blocked(&host.state)
            .unwrap()
            .contains(reason));
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(menu(&host).query, name);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    fixture.write_workspace_file("stash.pdf", "%PDF-1.7\ntext\n%%EOF");
    let path = fixture.workspace.join("stash.pdf");
    host.state.pending_files.append(&path).unwrap();
    let original = host.state.pending_files.batch_id();
    search(&mut host, "stash save").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(!host.state.has_files());
    host.state.pending_files.append(&path).unwrap();
    let next = host.state.pending_files.batch_id();
    assert_ne!(original, next);
    search(&mut host, "stash pop").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_files.batch_id(), next);
    assert_eq!(host.state.stash_len(), 1);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.pending_files.remove(0));
    std::fs::remove_file(path).unwrap();

    host.state.composer.set_text(&"界".repeat(22_000));
    search(&mut host, "stash prompt").await;
    assert!(menu(&host).rows[0]
        .blocked(&host.state)
        .unwrap()
        .contains("64 KiB"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.chars().len(), 22_000);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("parked");
    host.state.composer.record_prompt("previous");
    assert!(host.state.composer.history_prev());
    for action in ["stash prompt", "stash pop"] {
        search(&mut host, action).await;
        assert!(menu(&host).rows[0]
            .blocked(&host.state)
            .unwrap()
            .contains("Return to your draft"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.stash_len(), 1);
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(host.state.composer.history_next());
    assert_eq!(host.state.composer.text(), "parked");
    search(&mut host, "stash prompt").await;
    host.state.busy = true;
    assert!(menu(&host).rows[0].blocked(&host.state).is_some());
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    assert!(menu(&host).rows[0].blocked(&host.state).is_some());
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    host.state.worker_parent = None;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "parked");
    host.state.composer.clear();
    search(&mut host, "stash pop").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_files.batch_id(), original);
    assert_eq!(host.state.stash_len(), 0);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_stash_rechecks_draft_file_batch_latest_entry_workspace_and_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("staged.pdf", "%PDF-1.7\nbody\n%%EOF");
    let path = fixture.workspace.join("staged.pdf");
    host.state.pending_files.append(&path).unwrap();
    for change in ["text", "cursor", "epoch", "batch", "workspace", "owner"] {
        host.state.composer.set_text("first");
        let root = host.state.workspace_root.clone();
        let owner = host.state.session_id;
        search(&mut host, "stash prompt").await;
        match change {
            "text" => host.state.composer.set_text("other"),
            "cursor" => host.state.composer.move_left(),
            "epoch" => host.state.transcript_epoch += 1,
            "batch" => {
                assert!(host.state.pending_files.remove(0));
                host.state.pending_files.append(&path).unwrap();
            }
            "workspace" => host.state.workspace_root = root.join("other"),
            _ => host.state.session_id = Some(Uuid::new_v4()),
        }
        let batch = host.state.pending_files.batch_id();
        let before = host.state.composer.text();
        assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
        assert_eq!(host.state.stash_len(), 0, "{change}");
        assert_eq!(host.state.composer.text(), before);
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(host.state.overlay.is_none());
        host.state.session_id = owner;
        host.state.workspace_root = root;
    }
    host.state.stash_draft();
    search(&mut host, "stash pop").await;
    let stale = host.state.overlay.clone();
    host.state.restore_stash(0);
    host.state.composer.set_text("replacement");
    host.state.stash_draft();
    host.state.overlay = stale;
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert_eq!(host.state.stash_len(), 1);
    host.state.restore_stash(0);
    assert!(host.state.has_files());
    assert_eq!(host.state.composer.text(), "replacement");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_literal_palette_looks_up_only_the_indicated_chat_and_never_an_id_like_title() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let current = host.session_id;
    let target = saved_session(&host, "Real chat", None);
    let marker = format!("@session:{}", target.id);
    let impostor = saved_session(&host, &marker, None);
    host.state.composer.insert_str("my draft");
    search(&mut host, &marker).await;
    assert_eq!(
        menu(&host).rows.len(),
        1,
        "exact marker must offer Find session by ID"
    );
    assert!(fork_picker::draw(&mut host, 106, 28).contains("Find session by ID"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(&host.state.overlay, Overlay::Sessions {query,..} if query==&marker));
    assert_eq!(host.state.selected_session_record().unwrap().id, target.id);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(
        host.session_id, current,
        "typeahead must not activate the lookup"
    );
    let frame = fork_picker::draw(&mut host, 106, 28);
    assert!(frame.contains("Real chat") && frame.contains(&target.id.to_string()));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target.id);
    assert_ne!(host.session_id, impostor.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[test]
fn palette_debug_binding_names_work_with_or_without_the_builtin_slash_command() {
    for native in [true, false] {
        for (id, title) in [
            ("opencode.debug", "View debug info"),
            ("app.debug", "Toggle debug panel"),
            ("app.console", "Toggle activity console"),
        ] {
            let mut state = AppState::new(".");
            state.session_id = Some(Uuid::new_v4());
            if !native {
                state.commands.retain(|entry| entry.name != "debug");
            }
            state.keymap = serde_json::from_value(serde_json::json!({(id):"f11"})).unwrap();
            state.composer.set_text("original draft");
            state.open_palette();
            state.handle_paste(&id.to_ascii_uppercase());
            let Overlay::Palette(menu) = &state.overlay else {
                panic!("lost {id}")
            };
            let row = menu.rows.first().unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(row.title, title, "{id}");
            assert_eq!(row.shortcut_hint(&state), "F11", "{id}");
            assert_eq!(menu.selected, 0);
            assert_eq!(state.composer.text(), "original draft");
        }
    }
}

#[test]
fn commands_exact_native_ids_use_the_same_rows_as_local_pickers_and_leave_drafts_alone() {
    for (id, title) in [
        ("SESSION.FIND", "Find messages"),
        ("Find in session", "Find messages"),
        ("search messages", "Find messages"),
        ("session.timeline", "Jump to a prompt"),
        ("Session timeline", "Jump to a prompt"),
        ("session.overview", "Open session overview"),
        ("settings.open", "Display and input settings"),
        ("opencode.settings", "Display and input settings"),
        ("help.show", "Keyboard shortcuts, help and docs"),
        ("session.list", "Switch session"),
        ("session.new", "New chat"),
        ("model.list", "Choose a model"),
        ("agent.list", "Choose an agent"),
        ("provider.connect", "Connect a provider"),
        ("location.reload", "Reload workspace"),
        ("config.reload", "Reload workspace"),
        ("session.tab.list", "Browse open tabs"),
        ("session.media.view", "Browse attachments"),
        ("session.export", "Export visible transcript"),
        ("session.queued_prompts", "Review queued prompts"),
        ("terminal.toggle", "Toggle interactive terminal"),
        ("terminal.select", "Select terminal"),
        ("todos.list", "Review session tasks"),
        ("prompt.skills", "Insert a skill"),
        ("mcp.list", "Manage MCP servers"),
        ("diff.open", "Review live file changes and saved edits"),
        ("jobs.list", "Inspect background shell jobs"),
        ("diagnostics.list", "Inspect diagnostics"),
        ("worktree.list", "Browse Git worktrees"),
    ] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.composer.set_text("intact 文字");
        state.composer.move_left();
        let cursor = state.composer.cursor();
        state.open_palette();
        state.handle_paste(id);
        assert!(state.prompt_available() && state.composer.history().is_empty());
        let Overlay::Palette(menu) = &state.overlay else {
            panic!("lost {id}")
        };
        let current = menu
            .rows
            .get(menu.selected)
            .unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(current.title, title, "{id}");
        if id == "settings.open" {
            assert!(menu.rows.iter().all(|row| row.title == title));
        }
        state.close_palette();
        assert_eq!(state.composer.text(), "intact 文字");
        assert_eq!(state.composer.cursor(), cursor);
    }
}

#[test]
fn commands_search_ids_recheck_owner_keep_effective_hints_and_never_guess_an_id() {
    for (id, timeline) in [("session.find", false), ("session.timeline", true)] {
        for stale in [false, true] {
            let mut state = AppState::new(".");
            state.session_id = Some(Uuid::new_v4());
            state.transcript = vec![TranscriptEntry::User {
                text: "old request".into(),
            }];
            state.composer.set_text("new draft");
            state.keymap = serde_json::from_value(serde_json::json!({(id):"f11"})).unwrap();
            state.open_palette();
            state.handle_paste(id);
            let Overlay::Palette(menu) = &state.overlay else {
                panic!("lost menu")
            };
            assert_eq!(menu.rows.first().unwrap().shortcut_hint(&state), "F11");
            if stale {
                state.session_id = Some(Uuid::new_v4());
            }
            assert!(state.accept_palette().is_empty());
            if stale {
                assert!(state.overlay.is_none());
            } else {
                assert!(
                    matches!(&state.overlay,Overlay::Navigation{prompts_only,query,..} if *prompts_only==timeline && query.is_empty())
                );
            }
            assert_eq!(state.composer.text(), "new draft");
        }
    }
    for incomplete in [
        "session.fi",
        "session.timeline.suffix",
        "session.fnd",
        "project.session.find",
    ] {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.open_palette();
        state.handle_paste(incomplete);
        let Overlay::Palette(menu) = &state.overlay else {
            panic!("lost menu")
        };
        assert!(!menu
            .rows
            .iter()
            .any(|item| matches!(item.title.as_str(), "Find messages" | "Jump to a prompt")));
    }
}

#[tokio::test]
async fn themes_heading_keeps_preview_ephemeral_and_clear_requires_a_fresh_press() {
    use crate::tui::theme::ColorMode;
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("theme draft");
        let view = host.state.view;
        host.state.open_themes("high");
        let page = fork_picker::draw(&mut host, 102, 28);
        assert!(page.contains("Search themes · Find › high▏") && page.contains("High contrast"));
        assert_eq!(host.state.frame_colors(), ColorMode::Contrast);
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut key = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
            key.kind = kind;
            assert!(host.state.settings_key(key));
            assert_eq!(host.state.frame_colors(), ColorMode::Contrast);
        }
        host.state.handle_paste("🇻🇳");
        assert!(fork_picker::draw(&mut host, 102, 28).contains("No matching themes"));
        transcript_key(&mut host, KeyCode::Backspace).await;
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        assert!(fork_picker::draw(&mut host, 102, 28).contains("Search themes · Find › high▏"));
        host.state.handle_paste(" contrast");
        let narrow = fork_picker::draw(&mut host, 38, 24);
        assert!(narrow.contains("Search themes") && narrow.contains("Find › high contrast▏"));
        assert!(!narrow.contains("Search themes · Find") && narrow.contains("High contrast"));
        let tiny = fork_picker::draw(&mut host, 30, 24);
        assert!(tiny.contains("Enlarge window"));
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        transcript_key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "theme draft");
        assert!(!fixture.paths.data_dir.join("tui-view.json").exists());
    }
}

#[tokio::test]
async fn theme_palette_previews_only_until_a_visible_selection_and_keeps_unsent_text() {
    use crate::tui::theme::ColorMode;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unsubmitted λ");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let view = host.state.view;
    for query in ["theme.switch", "/themes", "switch theme"] {
        search_transcript(&mut host, query).await;
        let row = &menu(&host).rows[0];
        assert_eq!(row.title, "Switch theme");
        assert!(row.blocked(&host.state).is_none());
        transcript_key(&mut host, KeyCode::Enter).await;
        assert!(fork_picker::draw(&mut host, 94, 28).contains("Search themes"));
        host.state.handle_paste("high contrast");
        assert_eq!(host.state.frame_colors(), ColorMode::Contrast);
        assert_eq!(host.state.view, view);
        transcript_key(&mut host, KeyCode::Enter).await;
        assert!(matches!(host.state.overlay, Overlay::Settings(_)));
        assert!(fork_picker::draw(&mut host, 14, 6).contains("Enlarge"));
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        let frame = fork_picker::draw(&mut host, 94, 28);
        assert!(frame.contains("High contrast"));
        let Overlay::Settings(menu) = &mut host.state.overlay else {
            panic!()
        };
        menu.check_keys(ratatui::layout::Size::new(90, 28));
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        assert!(matches!(host.state.overlay, Overlay::Settings(_)));
        host.state.handle_paste("\ninvalid");
        assert_ne!(host.state.frame_colors(), ColorMode::Contrast);
        fork_picker::draw(&mut host, 94, 28);
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.view, view);
        transcript_key(&mut host, KeyCode::Esc).await;
        assert!(matches!(host.state.overlay, Overlay::None));
        assert_eq!(host.state.frame_colors(), view.colors);
        assert_eq!(host.state.composer.text(), "unsubmitted λ");
        assert_eq!(host.state.composer.cursor(), cursor);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn theme_aliases_filter_locally_respect_user_commands_and_explain_launch_overrides() {
    use crate::tui::theme::ColorMode;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command(
        "themes",
        "---\ndescription: Custom themes\n---\nCustom theme prompt",
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/themes").await;
    assert_eq!(host.state.composer.text().trim(), "Custom theme prompt");
    host.state.composer.clear();
    host.state.colors.choice = Some(ColorMode::Never);
    submit_draft(&mut host, "/theme high").await;
    let screen = fork_picker::draw(&mut host, 106, 28);
    assert!(
        screen.contains("Search themes") && screen.contains("High contrast"),
        "{screen}"
    );
    assert!(screen.contains("Launch override · Monochrome"), "{screen}");
    assert!(host.state.monochrome());
    transcript_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.view.colors, ColorMode::Contrast);
    assert!(host.state.monochrome());
    assert!(host.state.composer.text().is_empty());
    drop(host);
    let mut host = test_host(&fixture).await;
    assert_eq!(host.state.view.colors, ColorMode::Contrast);
    submit_draft(&mut host, "/view").await;
    assert!(matches!(
        host.state.overlay,
        Overlay::Transcript { selected: 0 }
    ));
    transcript_key(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/theme nothingmatches").await;
    assert!(fork_picker::draw(&mut host, 99, 28).contains("No matching themes"));
    transcript_key(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Settings(_)));
    assert_eq!(host.state.view.colors, ColorMode::Contrast);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

const RETURN_DRAFT: &str = "Return to draft";

async fn browse_prompt(host: &mut Host) {
    host.state.composer.record_prompt("local recall");
    host.state.composer.set_text("private draft");
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(host.state.composer.text(), "local recall");
    assert!(host.state.composer.has_recall_draft());
    fork_picker::draw(host, 112, 31);
    host.state.picker_barrier = false;
}

#[tokio::test]
async fn palette_return_needs_a_complete_keyboard_row_and_an_active_parked_draft() {
    let endpoint = MockAnthropic::start().await;
    for mini in [None, Some(12)] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        host.state.view.mouse_capture = false;
        search_transcript(&mut host, RETURN_DRAFT).await;
        assert!(menu(&host)
            .rows
            .iter()
            .all(|row| row.prompt_history() != Some(crate::tui::palette::PromptHistory::Draft)));
        transcript_key(&mut host, KeyCode::Esc).await;
        browse_prompt(&mut host).await;
        search_transcript(&mut host, RETURN_DRAFT).await;
        let row = menu(&host).rows.first().unwrap();
        assert!(
            row.prompt_history() == Some(crate::tui::palette::PromptHistory::Draft)
                && !row.pointer_chooser()
        );
        fork_picker::draw(&mut host, 15, 11);
        assert!(host.state.history_review().is_none());
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "local recall");
        fork_picker::draw(&mut host, 112, 31);
        assert!(host
            .state
            .history_review()
            .is_some_and(|(_, choice)| choice == crate::tui::palette::PromptHistory::Draft));
        assert!(host.state.accept_palette().is_empty());
        assert_eq!(host.state.composer.text(), "local recall");
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                kind,
            )))
            .await;
            assert_eq!(host.state.composer.text(), "local recall");
        }
        fork_picker::draw(&mut host, 112, 31);
        transcript_key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "local recall");
        search_transcript(&mut host, RETURN_DRAFT).await;
        fork_picker::draw(&mut host, 112, 31);
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "private draft");
        assert!(host.state.overlay.is_none());
        assert!(!host.state.composer.recalling_prompt());
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn palette_return_disarms_on_input_size_and_review_changes() {
    let endpoint = MockAnthropic::start().await;
    for change in [
        "resize",
        "paste",
        "focus",
        "secret",
        "approval",
        "invalid query",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;
        browse_prompt(&mut host).await;
        search_transcript(&mut host, RETURN_DRAFT).await;
        fork_picker::draw(&mut host, 112, 31);
        assert!(host
            .state
            .history_review()
            .is_some_and(|(_, choice)| choice == crate::tui::palette::PromptHistory::Draft));
        match change {
            "resize" => {
                host.handle_terminal_event(Event::Resize(120, 33)).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste(" ".into())).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "secret" => {
                host.state.present_secret_request(PendingSecretRequest {
                    id: Uuid::new_v4(),
                    session_id,
                    call_id: "env".into(),
                    created_at: 1,
                    name: "TEST_KEY".into(),
                    reason: None,
                    scope: EnvSecretScope::Project,
                });
                let screen = fork_picker::draw(&mut host, 112, 31);
                assert!(!screen.contains("private draft"));
                assert!(host.state.pending_secret.as_ref().unwrap().value.is_empty());
                host.state.clear_secret_requests();
            }
            "approval" => {
                host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id,
                    action: PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                });
                let screen = fork_picker::draw(&mut host, 112, 31);
                assert!(!screen.contains("private draft"));
                host.state.pending_permission = None;
            }
            _ => {
                host.handle_terminal_event(Event::Paste("no\ncommand".into()))
                    .await;
            }
        }
        assert!(host.state.history_review().is_none(), "{change}");
        if host.state.selected_prompt_history() == Some(crate::tui::palette::PromptHistory::Draft) {
            transcript_key(&mut host, KeyCode::Enter).await;
        }
        assert_eq!(host.state.composer.text(), "local recall", "{change}");
        assert!(host.state.composer.has_recall_draft());
        if !host.state.overlay.is_none() {
            transcript_key(&mut host, KeyCode::Esc).await;
        }
        search_transcript(&mut host, RETURN_DRAFT).await;
        fork_picker::draw(&mut host, 120, 33);
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "private draft", "{change}");
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn palette_return_rejects_changed_owners_and_never_reopens_a_typed_command() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in [
        "checkout",
        "session",
        "profile",
        "epoch",
        "same text",
        "cursor",
        "mini",
        "batch",
        "model",
        "owner",
        "reopened",
    ] {
        let mut host = test_host(&fixture).await;
        browse_prompt(&mut host).await;
        search_transcript(&mut host, RETURN_DRAFT).await;
        fork_picker::draw(&mut host, 112, 31);
        assert!(host
            .state
            .history_review()
            .is_some_and(|(_, choice)| choice == crate::tui::palette::PromptHistory::Draft));
        match case {
            "checkout" => host.checkout_owner = Arc::new(()),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "profile" => {
                host.state.keymap =
                    serde_json::from_str(r#"{"prompt.history.next":"none"}"#).unwrap()
            }
            "epoch" => host.state.transcript_epoch += 1,
            "same text" => host.state.composer.set_text("local recall"),
            "cursor" => host.state.composer.move_left(),
            "mini" => host.state.mini_replay = Some(2),
            "batch" => {
                fixture.write_workspace_file("new.pdf", "%PDF-1.7\nPRIVATE\n%%EOF");
                host.state
                    .pending_files
                    .append(&fixture.workspace.join("new.pdf"))
                    .unwrap();
            }
            "model" => host.state.model_id = "replaced".into(),
            "owner" => host.active_agent = Some("another".into()),
            _ => {
                host.state.close_overlay();
                host.state.open_palette();
                host.state.edit_palette_query(Some(RETURN_DRAFT));
                fork_picker::draw(&mut host, 112, 31);
            }
        }
        transcript_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "local recall", "{case}");
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
    }
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.state.composer.record_prompt("history item");
    host.state.handle_paste("/new");
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(host.state.composer.text(), "history item");
    fork_picker::draw(&mut host, 112, 31);
    host.state.picker_barrier = false;
    search_transcript(&mut host, RETURN_DRAFT).await;
    fork_picker::draw(&mut host, 112, 31);
    transcript_key(&mut host, KeyCode::Enter).await;
    transcript_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/new");
    assert!(host.state.overlay.is_none());
    assert_eq!(host.session_id, id);
    assert!(host.active_job.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn palette_return_guidance_survives_a_shadowed_next_key_and_no_extra_palette_alias() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{
        "prompt.history.next":false,
        "session.list":"ctrl+down",
        "command.palette.show":false
    }}"#,
    )
    .unwrap();
    let help = host
        .state
        .keymap
        .help_group("Ctrl+↑ / ↓", "Previous / next sent prompt here");
    assert_eq!(help.0, "Ctrl+P");
    assert!(help.1.contains(RETURN_DRAFT));
    assert!(help.1.contains("prompt history"));
    browse_prompt(&mut host).await;
    assert!(host.state.request_editor(false).is_empty());
    assert!(host
        .state
        .restore_blocked()
        .unwrap()
        .contains("Ctrl+P → Return to draft"));
    let warning = fork_picker::draw(&mut host, 112, 29);
    assert!(warning.contains("Ctrl+P → Return to draft") && !warning.contains("↓ before"));
    prepare_queue_job(&mut host);
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('q'),
        KeyModifiers::CONTROL,
    )))
    .await;
    let Some(TranscriptEntry::Notice { text, .. }) = host.state.transcript.last() else {
        panic!("expected return hint")
    };
    assert_eq!(text, "Use Ctrl+P → Return to draft first.");
    search_transcript(&mut host, RETURN_DRAFT).await;
    fork_picker::draw(&mut host, 112, 29);
    transcript_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(host.state.busy && host.state.queued().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn palette_history_ids_precede_project_commands_and_keep_live_navigation_distinct() {
    use crate::tui::palette::PromptHistory::{Next, Previous};
    let provider = MockAnthropic::start().await;
    for mini in [None, Some(12)] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        host.state.view.mouse_capture = false;
        browse_prompt(&mut host).await;
        // Custom command names permit underscores but not periods. Both
        // legacy IDs can therefore collide with a real project command.
        for name in ["prompt_history_previous", "prompt_history_next"] {
            let mut item = SlashCommand::builtin(BuiltinCommand::Help);
            item.kind = SlashCommandKind::Custom;
            item.name = name.into();
            item.template = Some("private template".into());
            host.state.commands.push(item);
        }
        host.state.keymap =
            serde_json::from_str(r#"{"prompt.history.previous":"f5","prompt.history.next":"f6"}"#)
                .unwrap();
        for (query, step, label) in [
            ("prompt_history_previous", Previous, "F5"),
            ("prompt_history_next", Next, "F6"),
            ("prompt.hist", Next, "F6"),
            ("prompt_history_pre", Previous, "F5"),
        ] {
            search_transcript(&mut host, query).await;
            let menu = menu(&host);
            let row = menu
                .rows
                .iter()
                .find(|row| row.prompt_history() == Some(step))
                .unwrap();
            if query.ends_with("previous") || query.ends_with("next") {
                assert_eq!(menu.rows[0].prompt_history(), Some(step));
                assert!(menu.rows.iter().any(|row| row.command == query));
            }
            assert_eq!(row.shortcut_hint(&host.state), label);
            let view = fork_picker::draw(&mut host, 112, 31);
            assert!(view.contains(label) && !view.contains("private template"));
            transcript_key(&mut host, KeyCode::Esc).await;
        }
        for query in ["Previous prompt", "Next prompt"] {
            search_transcript(&mut host, query).await;
            assert_eq!(menu(&host).rows[0].title, query);
            assert!(host.state.selected_prompt_history().is_none());
            transcript_key(&mut host, KeyCode::Esc).await;
        }
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{"prompt.history.previous":false,"prompt.history.next":false,
                "model.list":"ctrl+up","session.list":"ctrl+down"}}"#,
        )
        .unwrap();
        for query in ["prompt.history.previous", "prompt.history.next"] {
            search_transcript(&mut host, query).await;
            assert!(menu(&host).rows[0].prompt_history().is_some());
            assert!(menu(&host).rows.iter().all(|row| row.command != query));
            assert!(menu(&host).rows[0].shortcut_hint(&host.state).is_empty());
            transcript_key(&mut host, KeyCode::Esc).await;
        }
        assert_eq!(host.state.composer.text(), "local recall");
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_history_paint_never_retargets_between_steps_or_owners() {
    use crate::tui::palette::PromptHistory::{Next, Previous};
    let provider = MockAnthropic::start().await;
    for cause in [
        "swap",
        "append",
        "replace",
        "checkout",
        "unpainted",
        "repeat",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.composer.record_prompt("older candidate");
        browse_prompt(&mut host).await;
        search_transcript(&mut host, "prompt history").await;
        let Overlay::Palette(menu) = &mut host.state.overlay else {
            unreachable!()
        };
        let index = menu
            .rows
            .iter()
            .position(|row| row.prompt_history() == Some(Previous))
            .unwrap();
        let other = menu
            .rows
            .iter()
            .position(|row| row.prompt_history() == Some(Next))
            .unwrap();
        menu.selected = index;
        if cause != "unpainted" {
            fork_picker::draw(&mut host, 112, 31);
            assert!(host
                .state
                .history_review()
                .is_some_and(|(_, step)| step == Previous));
        }
        let mut key = KeyEvent::from(KeyCode::Enter);
        match cause {
            "swap" => {
                let Overlay::Palette(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.rows.swap(index, other);
                assert!(host.state.history_review().is_none());
            }
            "append" => host.state.composer.record_prompt("newer candidate"),
            "replace" => host.state.composer.record_prompt("local recall"),
            "checkout" => host.checkout_owner = Arc::new(()),
            "repeat" => key.kind = KeyEventKind::Repeat,
            _ => assert!(host.state.history_review().is_none()),
        }
        host.handle_terminal_event(Event::Key(key)).await;
        assert_eq!(host.state.composer.text(), "local recall", "{cause}");
        assert!(host.state.composer.has_recall_draft());
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn summary_configured_key_works_without_a_leader_and_keeps_the_existing_chord() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        host.state.keymap = serde_json::from_str(if mini {
            r#"{"session.compaction.toggle":"f5","leader":"none"}"#
        } else {
            r#"{"session.compaction.toggle":"f5"}"#
        })
        .unwrap();
        host.state.composer.set_text("keep me");
        let index = host.state.transcript.len();
        host.state.transcript.push(TranscriptEntry::Compaction {
            summary: format!("{}SAVED_END", "line\n".repeat(16)),
        });
        // Initially Auto shows a preview. Exercise the explicit folded state
        // as well, so an unfold must reveal real lines below the preview.
        assert!(host.state.summary_preview(index));
        host.state.set_summary_folded(index, true);
        let closed = fork_picker::draw(&mut host, 112, 44);
        assert!(!closed.contains("SAVED_END"));
        assert!(host.state.summary_folded(index));
        search_transcript(&mut host, "session.compaction.toggle").await;
        let row = &menu(&host).rows[0];
        assert_eq!(row.title, SUMMARY_ACTION);
        assert_eq!(row.shortcut_hint(&host.state), "F5");
        transcript_key(&mut host, KeyCode::Esc).await;
        fork_picker::draw(&mut host, 112, 44);
        assert!(host.state.summary_folded(index));
        transcript_key(&mut host, KeyCode::F(5)).await;
        assert!(!host.state.summary_folded(index));
        assert!(!host.state.summary_preview(index));
        let frame = fork_picker::draw(&mut host, 112, 44);
        assert!(frame.contains("SAVED_END"), "{frame}");
        if mini {
            transcript_key(&mut host, KeyCode::F(5)).await;
        } else {
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char('x'),
                KeyModifiers::CONTROL,
            )))
            .await;
            transcript_key(&mut host, KeyCode::Char('c')).await;
        }
        assert!(host.state.summary_folded(index));
        assert_eq!(host.state.composer.text(), "keep me");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
