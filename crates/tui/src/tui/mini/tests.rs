use super::*;
use crate::tui::state::{NoticeKind, Overlay, ToolCard, TranscriptEntry, UserShell};
use crossterm::event::KeyEvent;
use opencode_core::event::TurnStopReason;

pub(in crate::tui) fn measured_footer(state: &AppState, width: u16) -> String {
    footer::Preview::default().draw(state, width, true, &|| {
        panic!("metrics requested protection")
    })
}

fn demo() -> AppState {
    let mut state = AppState::new("/start");
    state.mini_replay = Some(200);
    state.session_id = Some(Uuid::new_v4());
    state
}

fn protected() -> Option<Protection> {
    Some(ProtectedValues::from_values(vec!["secret-canary".into(), "k0".into()]).into())
}

fn answer(id: Uuid, text: &str) -> TranscriptEntry {
    TranscriptEntry::Assistant {
        message_id: id,
        text: text.into(),
    }
}

fn paint(view: &mut Surface, state: &AppState, width: u16) -> String {
    let mut out = Vec::new();
    assert!(view.eligible(state, Size::new(width, 30)));
    view.paint(
        &mut out,
        state,
        !state.busy,
        Size::new(width, 30),
        "",
        protected,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn an_undo_receipt_stays_private_until_f12_and_only_for_its_exact_turn() {
    let mut state = demo();
    let row = opencode_storage::repository::SessionRecord {
        id: state.session_id.unwrap(),
        parent_id: None,
        title: "sample".into(),
        workspace_path: "/start".into(),
        mode: state.mode,
        model_id: "sample".into(),
        created_at: 4,
        updated_at: 7,
    };
    state.begin_session(&row, &[]);
    state.set_model(&row.model_id);
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(112, 30);
    view.size = Some(size);
    assert!(view.eligible(&state, size));
    let first = state.record_undo_boundary(&row, None, 2, 0, true);
    assert!(state.reviewable_turn().is_some());
    assert!(!view.eligible(&state, size));
    let f12 = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    assert!(view.toggle(&mut state, &f12));
    assert!(view.eligible(&state, size));
    assert!(!paint(&mut view, &state, 112).contains("messages reverted"));
    let next = state.record_undo_boundary(&row, None, 2, 0, true);
    assert!(!view.eligible(&state, size));
    drop(first);
    assert!(!view.eligible(&state, size));
    drop(next);
    assert!(view.eligible(&state, size));
}

#[test]
fn scrollback_is_opt_in_and_only_for_the_original_idle_prompt() {
    let mut state = demo();
    assert!(Surface::new(&state, false).is_none());
    state.mini_replay = None;
    assert!(Surface::new(&state, true).is_none());
    state.mini_replay = Some(0);
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(100, 25);
    assert!(view.eligible(&state, size));
    for narrow in [Size::new(1, 1), Size::new(39, 20), Size::new(80, 5)] {
        assert!(!view.eligible(&state, narrow));
    }
    let id = state.session_id;
    state.session_id = Some(Uuid::new_v4());
    assert!(!view.eligible(&state, size));
    state.session_id = id;
    state.workspace_root = "/other".into();
    assert!(!view.eligible(&state, size));
    state.workspace_root = "/start".into();
    state.worker_parent = Some(Uuid::new_v4());
    assert!(!view.eligible(&state, size));
    state.worker_parent = None;
    state.user_shell = UserShell::Editing;
    assert!(!view.eligible(&state, size));
    state.user_shell = UserShell::Off;
    state.composer.insert_str("private");
    assert!(!view.eligible(&state, size));
    state.composer.clear();
    state.composer.rejected_setup = true;
    assert!(!view.eligible(&state, size));
    state.composer.clear();
    state.open_help();
    assert!(!view.eligible(&state, size));
    let toggle = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    assert!(!view.toggle(&mut state, &toggle));
    state.close_overlay();
    view.primary = true;
    assert!(view.toggle(&mut state, &toggle));
    assert!(!view.eligible(&state, size));
    view.primary = false;
    assert!(view.toggle(&mut state, &toggle));
    assert!(view.eligible(&state, size));
    assert!(matches!(state.overlay, Overlay::None));
}

#[test]
fn scrollback_excludes_private_sources_and_drops_control_payloads_before_clipping() {
    let mut state = demo();
    let id = Uuid::new_v4();
    let mut card = ToolCard::new(
        "private-call-id",
        "private-tool",
        serde_json::json!({"key":"private argument"}),
    );
    card.message_id = Some(id);
    state.transcript = vec![
        TranscriptEntry::User {
            text: "private prompt".into(),
        },
        TranscriptEntry::Reasoning {
            message_id: id,
            text: "private reasoning".into(),
        },
        TranscriptEntry::Tool(Box::new(card)),
        TranscriptEntry::Compaction {
            summary: "private summary".into(),
        },
        TranscriptEntry::Notice {
            kind: NoticeKind::Error,
            text: "private notice".into(),
        },
        answer(id, "hello\r\nwide\t世界"),
    ];
    for value in [
        "secret-canary",
        "k0",
        "x\x1b]52;c;payload\x07",
        "x\u{9b}31m",
        "y\u{202e}spoof",
        "\x1b[2J",
        "c2VjcmV0LWNhbmFyeQ==",
    ] {
        state.transcript.push(answer(Uuid::new_v4(), value));
    }
    let mut view = Surface::new(&state, true).unwrap();
    let shown = paint(&mut view, &state, 80);
    assert!(shown.contains("hello\r\n  wide    世界") && shown.contains("Tools used  1"));
    for private in [
        "private-",
        "private prompt",
        "private reasoning",
        "private argument",
        "private summary",
        "private notice",
        "secret-canary",
        "k0",
        "payload",
        "spoof",
        "\u{9b}",
        "\x1b[2J",
        "c2VjcmV0LWNhbmFyeQ==",
    ] {
        assert!(!shown.contains(private), "{private:?}");
    }
    assert!(shown.ends_with("\r\x1b[2A"));
    assert!(paint(&mut view, &state, 80).is_empty());
    assert!(!view.resized(Size::new(80, 30)));
    assert!(view.resized(Size::new(46, 30)));
    assert!(view.resized(Size::new(80, 5)));
    assert!(!paint(&mut view, &state, 46).contains("hello"));
    assert!(!view.resized(Size::new(46, 30)));
    state.transcript_epoch += 1;
    assert!(!paint(&mut view, &state, 80).contains("hello"));
    state.transcript.push(answer(Uuid::new_v4(), "New answer"));
    assert_eq!(
        paint(&mut view, &state, 80).matches("New answer").count(),
        1
    );
}

#[test]
fn streaming_footer_holds_split_credentials_and_commits_exactly_once() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    let id = Uuid::new_v4();
    state.busy = true;
    state.stream_assistant = Some(id);
    state
        .transcript
        .push(answer(id, "progress update, secret-can"));
    let live = paint(&mut view, &state, 100);
    assert!(live.contains("progress"));
    assert!(!live.contains("secret") && !live.contains("Assistant\r\n"));
    state.push_notice(NoticeKind::Info, "private output");
    state.transcript.push(answer(id, "ary extended text"));
    let split = paint(&mut view, &state, 100);
    assert!(!split.contains("ary extended"));
    state.busy = false;
    state.stream_assistant = None;
    let done = paint(&mut view, &state, 100);
    assert!(!done.contains("secret") && !done.contains("ary extended"));
    assert!(done.contains("Reply kept private"));
    state
        .transcript
        .push(answer(Uuid::new_v4(), "safe next response"));
    let committed = paint(&mut view, &state, 100);
    assert_eq!(committed.matches("safe next response").count(), 1);
    assert!(paint(&mut view, &state, 100).is_empty());
    state.last_stop = Some(TurnStopReason::Cancelled);
    state
        .transcript
        .push(answer(Uuid::new_v4(), "unfinished_canary"));
    let cancelled = paint(&mut view, &state, 100);
    assert!(cancelled.contains("Cancelled") && !cancelled.contains("unfinished_canary"));
}

#[test]
fn replay_bounds_recent_records_and_failed_secret_lookup_hides_every_body() {
    let mut state = demo();
    for n in 0..1600 {
        state.transcript.push(answer(
            Uuid::new_v4(),
            &format!("number-{n:04}-{}", "x".repeat(256)),
        ));
    }
    let mut view = Surface::new(&state, true).unwrap();
    let shown = paint(&mut view, &state, 80);
    assert!(shown.contains("number-1599") && !shown.contains("number-0000"));
    assert!(shown.contains("recent replies"));
    assert!(shown.len() < 100 * 1024);
    state.transcript_epoch += 1;
    assert!(!paint(&mut view, &state, 100).contains("number-"));
    state
        .transcript
        .push(answer(Uuid::new_v4(), "never expose on error"));
    let mut out = Vec::new();
    view.paint(&mut out, &state, true, Size::new(80, 30), "", || None)
        .unwrap();
    let protected = String::from_utf8(out).unwrap();
    assert!(protected.contains("Reply kept private") && !protected.contains("never expose"));
    state
        .transcript
        .push(answer(Uuid::new_v4(), &"overflow".repeat(10000)));
    assert!(!paint(&mut view, &state, 80).contains("overflow"));
}

#[test]
fn empty_after_backspace_stays_in_the_editor_until_submit_cancel_or_f12() {
    for finish in [KeyCode::Enter, KeyCode::Esc, KeyCode::F(12)] {
        let mut state = demo();
        let mut view = Surface::new(&state, true).unwrap();
        let size = Size::new(80, 25);
        let now = std::time::Instant::now();
        for code in [KeyCode::Char('a'), KeyCode::Backspace, KeyCode::Backspace] {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert!(!view.toggle(&mut state, &Event::Key(key)));
            state.handle_key(key, now);
            assert!(!view.eligible(&state, size));
        }
        assert!(state.composer.is_empty());
        let key = KeyEvent::new(finish, KeyModifiers::NONE);
        if !view.toggle(&mut state, &Event::Key(key)) {
            state.handle_key(key, now);
        }
        assert!(view.eligible(&state, size));
    }
}

#[test]
fn streaming_footer_tracks_the_latest_safe_columns_on_a_narrow_screen() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    let id = Uuid::new_v4();
    state.busy = true;
    state.stream_assistant = Some(id);
    state.transcript.push(answer(
        id,
        &format!("older {} latest text held back", "界".repeat(50)),
    ));
    for cols in [40, 64, 42] {
        let frame = paint(&mut view, &state, cols);
        assert!(frame.contains("latest text") && !frame.contains("older"));
        assert!(frame.contains("界"));
    }
}

#[test]
fn mini_waits_for_host_settlement_before_announcing_scrollback_or_committing_a_reply() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    assert!(paint(&mut view, &state, 100).contains("Scrollback on"));
    state
        .transcript
        .push(answer(Uuid::new_v4(), "completed answer"));
    state.busy = false;
    state.last_stop = Some(TurnStopReason::Completed);
    let mut out = Vec::new();
    view.paint(&mut out, &state, false, Size::new(100, 30), "", protected)
        .unwrap();
    let pending = String::from_utf8(out).unwrap();
    assert!(pending.contains("Finishing"));
    assert!(!pending.contains("Ready"));
    assert!(!pending.contains("Scrollback on"));
    assert!(!pending.contains("completed answer"));
    let saved = paint(&mut view, &state, 100);
    assert!(saved.contains("Ready") && saved.contains("Scrollback on"));
    assert_eq!(saved.matches("completed answer").count(), 1);
    assert!(!paint(&mut view, &state, 100).contains("completed answer"));
}

#[test]
fn rapid_reply_arriving_across_paints_is_only_printed_when_committed() {
    use opencode_core::event::AgentEvent;
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    state.busy = true;
    let session_id = state.session_id.unwrap();
    let message_id = Uuid::new_v4();
    let mut output = String::new();
    for delta in ["All done: the file was updated ", "and the checks passed."] {
        state.apply_event(&AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: delta.into(),
        });
        output.push_str(&paint(&mut view, &state, 100));
    }
    state.apply_event(&AgentEvent::TurnFinished {
        session_id,
        reason: TurnStopReason::Completed,
        steps: 1,
    });
    output.push_str(&paint(&mut view, &state, 100));
    assert_eq!(output.matches("All done").count(), 1, "{output:?}");
    assert!(output.contains("All done: the file was updated and the checks passed."));
    assert_eq!(output.matches("Assistant\r\n").count(), 1);
}

#[test]
fn sustained_text_stream_previews_redacted_progress_after_the_first_burst() {
    use opencode_core::event::AgentEvent;
    use std::time::{Duration, Instant};
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    state.busy = true;
    let session_id = state.session_id.unwrap();
    let message_id = Uuid::new_v4();
    let delta = |text: &str| AgentEvent::TextDelta {
        session_id,
        message_id,
        delta: text.to_owned(),
    };
    state.apply_event(&delta("Building test results in the background "));
    assert!(!paint(&mut view, &state, 100).contains("Building"));
    let earlier = Instant::now() - Duration::from_millis(300);
    state.stream_text_since = Some(earlier);
    state.apply_event(&delta("secret-can"));
    assert_eq!(state.stream_text_since, Some(earlier));
    let preview = paint(&mut view, &state, 100);
    assert!(preview.contains("Building test results"), "{preview:?}");
    assert!(!preview.contains("secret") && !preview.contains("Assistant\r\n"));
}

#[test]
fn todos_keep_task_labels_and_reviews_out_of_mini_scrollback() {
    use opencode_core::{AgentEvent, TodoItem, TodoStatus};

    let mut state = demo();
    let id = state.session_id.unwrap();
    let mut view = Surface::new(&state, true).unwrap();
    state.apply_event_with(
        &AgentEvent::TodoListUpdated {
            session_id: id,
            todos: vec![TodoItem {
                id: "private-id".into(),
                content: "private task label".into(),
                status: TodoStatus::InProgress,
            }],
        },
        || Some(ProtectedValues::from_values(Vec::new())),
    );
    assert_eq!(state.current_todos()[0].content, "private task label");
    let first = paint(&mut view, &state, 100);
    state.open_todos(false);
    assert!(matches!(state.overlay, Overlay::Todos(_)));
    assert!(!view.eligible(&state, Size::new(100, 25)));
    state.handle_todo_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    let later = paint(&mut view, &state, 100);
    assert!(!first.contains("private") && !later.contains("private"));
}

#[test]
fn saved_drafts_never_render_in_mini_scrollback() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    state.composer.set_text("private unsent copy");
    state.stash_draft();
    let initial = paint(&mut view, &state, 100);
    state.open_stash();
    state.open_saved_drafts(true);
    let entry = state.memory_candidate(0).unwrap();
    let Overlay::SavedDrafts(panel) = &mut state.overlay else {
        panic!("missing saved draft picker")
    };
    panel.rows = vec![entry].into();
    assert!(!view.eligible(&state, Size::new(100, 25)));
    state.close_overlay();
    let later = paint(&mut view, &state, 100);
    assert!(!initial.contains("private unsent") && !later.contains("private unsent"));
}

#[test]
fn git_diff_can_only_render_in_a_fullscreen_modal() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    for text in ["/diff worktree", "/diff branch"] {
        state.composer.set_text(text);
        assert_eq!(state.typed_diff().unwrap().len(), 1);
        assert!(state.displayed_diff().is_some());
        assert!(!view.eligible(&state, Size::new(100, 25)));
        state.handle_diff_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(state.transcript.is_empty());
        assert!(!paint(&mut view, &state, 100).contains(text));
    }
}

#[test]
fn mini_folder_mentions_are_browsed_in_fullscreen_without_scrollback() {
    let mut state = demo();
    state.workspace_files = vec!["private folder/".into(), "private folder/leaf/".into()];
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(100, 25);
    assert!(!paint(&mut view, &state, 100).contains("private folder"));
    state.composer.set_text("@private");
    state.refresh_completion_overlay();
    for (key, expected) in [
        (KeyCode::Tab, "@private folder/"),
        (KeyCode::Enter, "private folder/leaf/ "),
    ] {
        assert!(!view.eligible(&state, size));
        state.handle_key(
            KeyEvent::new(key, KeyModifiers::NONE),
            std::time::Instant::now(),
        );
        assert_eq!(state.composer.text(), expected);
    }
    assert!(!view.eligible(&state, size));
    state.composer.clear();
    state.refresh_completion_overlay();
    assert!(state.transcript.is_empty());
    assert!(!paint(&mut view, &state, 100).contains("private folder"));
}

#[test]
fn mini_staged_images_stay_on_the_alternate_screen_even_when_previews_are_enabled() {
    use crate::cli::attachments::PendingFiles;
    use crate::tui::{
        render,
        theme::ColorMode,
        thumbnail::{self, PromptImages},
    };
    use opencode_core::MessagePart;

    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(90, 26);
    state.view.image_previews = true;
    state.colors.choice = Some(ColorMode::Always);
    assert!(view.eligible(&state, size));
    let pixel = image::RgbaImage::from_pixel(3, 2, image::Rgba([238, 10, 27, 255]));
    let mut image = std::io::Cursor::new(Vec::new());
    pixel.write_to(&mut image, image::ImageFormat::Png).unwrap();
    let encoded = opencode_core::encode_base64(image.get_ref());
    state.pending_files = PendingFiles::from_stored_media(vec![MessagePart::image(
        "image/png",
        &encoded,
        Some("private-capture.png".into()),
    )])
    .unwrap();
    assert!(!view.eligible(&state, size));
    let mut images = PromptImages::new(&state, state.session_id.unwrap());
    images.ready.push((
        0,
        std::sync::Arc::new(thumbnail::decode("image/png", &encoded).unwrap()),
    ));
    state.prompt_images = Some(images);
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(size.width, size.height))
            .unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut state))
        .unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(screen.contains('▀') && screen.contains("1 private-capture.png"));
    assert!(!view.eligible(&state, size));
    assert_eq!(state.pending_files.take().len(), 1);
    // Even before the next host redraw evicts the stale thumbnail, Mini
    // cannot include pending metadata, pixels, or original image data.
    let scrollback = paint(&mut view, &state, size.width);
    assert!(
        !scrollback.contains('▀')
            && !scrollback.contains("private-capture")
            && !scrollback.contains("iVBOR")
    );
}

#[test]
fn shell_review_is_bound_to_the_original_session_and_to_bang_commands() {
    let mut state = demo();
    let view = Surface::new(&state, true).unwrap();
    for phase in [
        UserShell::Off,
        UserShell::Editing,
        UserShell::ChangingDirectory,
    ] {
        state.user_shell = phase;
        view.review_shell(&mut state);
        assert!(!state.mini_shell_review);
    }
    state.user_shell = UserShell::Running;
    let id = state.session_id;
    state.session_id = Some(Uuid::new_v4());
    view.review_shell(&mut state);
    assert!(!state.mini_shell_review);
    state.session_id = id;
    state.workspace_root = "/other".into();
    view.review_shell(&mut state);
    assert!(!state.mini_shell_review);
    state.workspace_root = "/start".into();
    state.worker_parent = Some(Uuid::new_v4());
    view.review_shell(&mut state);
    assert!(!state.mini_shell_review);
    state.worker_parent = None;
    view.review_shell(&mut state);
    assert!(state.mini_shell_review);
}

#[test]
fn shell_review_does_not_intercept_edits_or_modal_keys_and_honors_hidden_hints() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(84, 24);
    state.view.prompt_hints = false;
    state.user_shell = UserShell::Running;
    view.review_shell(&mut state);
    state.user_shell = UserShell::Off;
    state.push_notice(NoticeKind::Success, "Local shell\nPRIVATE_ROWS");
    assert!(!view.eligible(&state, size));
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(size.width, size.height))
            .unwrap();
    terminal
        .draw(|frame| crate::tui::render::draw_interactive(frame, &mut state))
        .unwrap();
    let shown: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        shown.contains("PRIVATE_ROWS") && shown.contains("return to Mini"),
        "{shown}"
    );
    let escape = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    state.open_help();
    assert!(!view.toggle(&mut state, &escape));
    state.close_overlay();
    state.composer.insert_str("private draft");
    assert!(!view.toggle(&mut state, &escape));
    assert_eq!(state.composer.text(), "private draft");
    state.composer.clear();
    assert!(!view.toggle(
        &mut state,
        &Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::SHIFT))
    ));
    assert!(!view.toggle(
        &mut state,
        &Event::Key(KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            KeyEventKind::Repeat
        ))
    ));
    assert!(state.can_close_shell_review());
    assert!(view.toggle(&mut state, &escape));
    assert!(!state.mini_shell_review && state.suppress_repeat);
    assert!(view.eligible(&state, size));
    let primary = paint(&mut view, &state, 84);
    assert!(!primary.contains("PRIVATE_ROWS") && !primary.contains("private draft"));
    assert!(!view.toggle(&mut state, &escape));
}

#[test]
fn shell_review_return_prints_split_replies_once_with_clean_row_boundaries() {
    let mut state = demo();
    state.view.hide_tool_details = true;
    let id = Uuid::new_v4();
    let mut card = ToolCard::new(
        "private_call",
        "private_tool",
        serde_json::json!({"input":"private_field"}),
    );
    card.message_id = Some(id);
    state.transcript = vec![
        TranscriptEntry::User {
            text: "private_prompt".into(),
        },
        answer(id, "split "),
        TranscriptEntry::Tool(Box::new(card)),
        answer(id, "reply\nnext row"),
    ];
    let mut view = Surface::new(&state, true).unwrap();
    state.user_shell = UserShell::Running;
    view.review_shell(&mut state);
    state.user_shell = UserShell::Off;
    state.push_notice(NoticeKind::Warning, "private_cancelled");
    let toggle = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    assert!(view.toggle(&mut state, &toggle));
    let shown = paint(&mut view, &state, 42);
    assert!(
        shown.contains(
            "  > Prompt sent\r\n  Tools used  1\r\n  Assistant\r\n  split reply\r\n  next row\r\n"
        ),
        "{shown:?}"
    );
    assert!(!shown.contains("private_"));
    state.transcript.push(answer(id, "split reply\nnext row"));
    state.transcript_epoch += 1;
    let again = paint(&mut view, &state, 90);
    assert!(!again.contains("split reply") && !again.contains("private_"));
}

fn compact(state: &AppState) -> String {
    crate::tui::render::transcript_lines(state, 96, &crate::tui::theme::Theme::default())
        .0
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn quiet_holds_long_streams_and_discards_text_on_both_sides_of_tools() {
    let mut state = demo();
    state.mini_quiet = true;
    let mut surface = Surface::new(&state, true).unwrap();
    let tool = Uuid::new_v4();
    state.busy = true;
    state.stream_assistant = Some(tool);
    state
        .transcript
        .push(answer(tool, "BEFORE_TOOL long visible text"));
    let waiting = paint(&mut surface, &state, 100);
    assert!(waiting.contains("Mini quiet") && !waiting.contains("BEFORE_TOOL"));
    assert!(!compact(&state).contains("BEFORE_TOOL"));
    let mut card = ToolCard::new("id", "sampletool", serde_json::json!({}));
    card.message_id = Some(tool);
    state.transcript.extend([
        TranscriptEntry::Reasoning {
            message_id: tool,
            text: "reasoning_private".into(),
        },
        TranscriptEntry::Tool(Box::new(card)),
        answer(tool, "AFTER_TOOL"),
    ]);
    let reply = Uuid::new_v4();
    state.stream_assistant = Some(reply);
    state
        .transcript
        .push(answer(reply, "FINAL long reply text"));
    let active = paint(&mut surface, &state, 76);
    let private = compact(&state);
    for hidden in [
        "FINAL",
        "BEFORE_TOOL",
        "AFTER_TOOL",
        "sampletool",
        "reasoning_private",
    ] {
        assert!(
            !active.contains(hidden) && !private.contains(hidden),
            "{hidden}"
        );
    }
    state.busy = false;
    state.stream_assistant = None;
    let committed = paint(&mut surface, &state, 76);
    assert_eq!(committed.matches("FINAL").count(), 1);
    assert!(compact(&state).contains("FINAL"));
    for hidden in [
        "BEFORE_TOOL",
        "AFTER_TOOL",
        "Tools used",
        "reasoning_private",
    ] {
        assert!(
            !committed.contains(hidden) && !compact(&state).contains(hidden),
            "{hidden}"
        );
    }
    assert!(!paint(&mut surface, &state, 52).contains("FINAL"));
    state.transcript.push(answer(reply, "duplicate settlement"));
    assert!(!paint(&mut surface, &state, 100).contains("duplicate settlement"));
    assert_eq!(state.tool_count(), 1);
    state.selected_tool = Some(0);
    assert!(compact(&state).contains("sampletool"));
}

#[test]
fn quiet_replay_preserves_order_and_f12_private_inspection_without_editing_history() {
    let mut state = demo();
    state.mini_quiet = true;
    let first = Uuid::new_v4();
    let call = Uuid::new_v4();
    let last = Uuid::new_v4();
    let mut card = ToolCard::new("id", "read", serde_json::json!({}));
    card.message_id = Some(call);
    state.transcript.extend([
        answer(first, "FIRST reply"),
        answer(call, "HIDDEN progress"),
        TranscriptEntry::Tool(Box::new(card)),
        answer(last, "LAST reply"),
    ]);
    let mut surface = Surface::new(&state, true).unwrap();
    let native = paint(&mut surface, &state, 92);
    assert!(native.find("FIRST").unwrap() < native.find("LAST").unwrap());
    assert!(!native.contains("HIDDEN") && !native.contains("Tools used"));
    let toggle = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    surface.primary = true;
    assert!(surface.toggle(&mut state, &toggle));
    assert!(surface.review && state.mini_inspect && compact(&state).contains("HIDDEN"));
    surface.primary = false;
    assert!(surface.toggle(&mut state, &toggle));
    assert!(!state.mini_inspect && !compact(&state).contains("HIDDEN"));
    assert!(paint(&mut surface, &state, 92).is_empty());
    surface.size = Some(Size::new(39, 5));
    assert!(!surface.toggle(&mut state, &toggle));
    assert!(state.toggle_quiet_review(&toggle));
    assert!(!surface.eligible(&state, Size::new(100, 30)));
    surface.size = Some(Size::new(100, 30));
    assert!(surface.toggle(&mut state, &toggle));
    assert!(surface.eligible(&state, Size::new(100, 30)));
    state.composer.set_text("draft");
    assert!(!state.toggle_quiet_review(&toggle));
    assert_eq!(state.composer.text(), "draft");
    state.composer.clear();
    assert!(state.toggle_quiet_review(&toggle));
    assert!(compact(&state).contains("HIDDEN"));
    assert!(state.toggle_quiet_review(&toggle));
    assert!(!compact(&state).contains("HIDDEN"));
    assert_eq!(state.transcript.len(), 4);
    state.mini_quiet = false;
    let ordinary = paint(&mut Surface::new(&state, true).unwrap(), &state, 92);
    assert!(ordinary.contains("HIDDEN progress") && ordinary.contains("Tools used"));
    assert!(!state.toggle_quiet_review(&toggle));
}

#[test]
fn quiet_filters_never_silence_error_cards_or_enter_an_approval() {
    use crate::tui::state::ToolStatus;
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let mut state = demo();
    state.mini_quiet = true;
    let mut card = ToolCard::new("id", "failedtool", serde_json::json!({}));
    card.message_id = Some(Uuid::new_v4());
    card.status = ToolStatus::Error;
    card.is_error = true;
    state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    assert!(compact(&state).contains("failedtool"));
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: state.session_id.unwrap(),
        action: PermissionAction::Read,
        target: "private_target".into(),
        description: None,
    });
    let toggle = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    let mut surface = Surface::new(&state, true).unwrap();
    assert!(!surface.toggle(&mut state, &toggle));
    assert!(!state.toggle_quiet_review(&toggle));
    assert!(!surface.eligible(&state, Size::new(120, 40)));
    assert!(state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
}

fn clear_key() -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL))
}

#[test]
fn clear_repaints_once_without_replaying_history_or_purging_scrollback() {
    let mut state = demo();
    state
        .transcript
        .push(answer(Uuid::new_v4(), "answered once"));
    let mut view = Surface::new(&state, true).unwrap();
    view.primary = true;
    assert!(!view.toggle(&mut state, &clear_key()));
    let first = paint(&mut view, &state, 90);
    assert!(first.contains("answered once"));
    state.quit_armed = true;
    state.leader_at = Some(std::time::Instant::now());
    assert!(view.toggle(&mut state, &clear_key()));
    assert!(!state.quit_armed && state.leader_at.is_none());
    let cleared = paint(&mut view, &state, 90);
    assert!(cleared.starts_with("\x1b[H\x1b[0m\r\x1b[J"));
    assert!(!cleared.contains("\x1b[2J") && !cleared.contains("\x1b[3J"));
    assert!(cleared.contains("Ctrl+L clear") && cleared.contains("Ctrl+R sessions"));
    assert!(!cleared.contains("answered once"));
    assert_eq!(state.transcript.len(), 1);
    let Event::Key(mut key) = clear_key() else {
        unreachable!()
    };
    key.kind = KeyEventKind::Repeat;
    assert!(view.toggle(&mut state, &Event::Key(key)));
    key.kind = KeyEventKind::Release;
    assert!(!view.toggle(&mut state, &Event::Key(key)));
    assert!(paint(&mut view, &state, 90).is_empty());
    state.transcript.push(answer(Uuid::new_v4(), "next reply"));
    let next = paint(&mut view, &state, 90);
    assert!(next.contains("next reply"));
    assert!(!next.contains("answered once") && !next.contains("\x1b[H"));
}

#[test]
fn clear_stays_out_of_editing_reviews_and_permission_prompts() {
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    paint(&mut view, &state, 80);
    assert!(!view.toggle(&mut state, &clear_key()));
    view.primary = true;
    let sessions = Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(!view.toggle(&mut state, &sessions));
    let f12 = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    assert!(view.toggle(&mut state, &f12));
    assert!(!view.toggle(&mut state, &clear_key()));
    view.review = false;
    state.composer.insert_str("private draft");
    assert!(!view.toggle(&mut state, &clear_key()));
    assert_eq!(state.composer.text(), "private draft");
    state.composer.clear();
    state.open_help();
    assert!(!view.toggle(&mut state, &clear_key()));
    state.close_overlay();
    state.session_id = Some(Uuid::new_v4());
    assert!(!view.toggle(&mut state, &clear_key()));
    state.session_id = Some(view.start);
    state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: view.start,
        action: PermissionAction::Read,
        target: "private_target".into(),
        description: None,
    });
    assert!(!view.toggle(&mut state, &clear_key()));
    assert!(state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(view.clear_epoch.is_none());
}

#[test]
fn clear_expires_on_resize_or_replay_and_shortcuts_fit_the_narrowest_footer() {
    let mut state = demo();
    state.mini_quiet = true;
    let mut view = Surface::new(&state, true).unwrap();
    view.primary = true;
    paint(&mut view, &state, 100);
    assert!(view.toggle(&mut state, &clear_key()));
    let small = paint(&mut view, &state, 40);
    assert!(small.contains("Ctrl+L clear") && small.contains("Ctrl+R sessions"));
    assert!(!small.contains("\x1b[H"));
    assert!(view.toggle(&mut state, &clear_key()));
    state.transcript_epoch += 1;
    state.push_notice(NoticeKind::Warning, "private notice");
    let warning = paint(&mut view, &state, 40);
    assert!(warning.contains("Ctrl+L clear") && warning.contains("Ctrl+R sessions"));
    assert!(!warning.contains("\x1b[H") && !warning.contains("private notice"));
    assert!(view.clear_epoch.is_none());
}

#[test]
fn leader_hints_are_static_even_when_a_busy_preview_would_read_protection() {
    let mut state = demo();
    let id = Uuid::new_v4();
    state.transcript.push(answer(id, "private partial"));
    state.stream_assistant = Some(id);
    state.busy = true;
    state.leader_at = Some(std::time::Instant::now());
    let mut view = Surface::new(&state, true).unwrap();
    let frame = view.preview.draw(&state, 40, false, &|| {
        panic!("unexpected credential lookup")
    });
    assert!(frame.contains("Ctrl+X   ? guide   Esc cancel"));
    assert!(frame.contains("T tabs") && frame.contains("E editor"));
    assert!(frame.contains("E editor when idle"));
    assert!(!state
        .leader_controls()
        .iter()
        .any(|(_, label)| *label == "editor"));
    let narrow = view.preview.draw(&state, 30, false, &|| {
        panic!("unexpected credential lookup")
    });
    assert!(!narrow.contains("E editor") && !narrow.contains("private partial"));
    assert!(!frame.contains("private partial"));
    let key = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    view.primary = true;
    assert!(!view.toggle(&mut state, &key));
    assert!(!view.review);
    state.busy = false;
    state.mini_quiet = true;
    assert!(!state.toggle_quiet_review(&key));
    assert!(!state.mini_inspect);
}

#[test]
fn z_shortcuts_preserve_the_private_editor_after_undo_and_redo() {
    let mut state = demo();
    let mut view = Surface::new(&state, true).unwrap();
    let size = Size::new(80, 25);
    let now = std::time::Instant::now();
    let modifier = if cfg!(windows) {
        KeyModifiers::CONTROL
    } else {
        KeyModifiers::SUPER
    };
    let undo = KeyEvent::new(KeyCode::Char('z'), modifier);
    let redo = KeyEvent::new(KeyCode::Char('Z'), modifier | KeyModifiers::SHIFT);
    assert!(!view.toggle(&mut state, &Event::Key(undo)));
    assert!(state.handle_key(undo, now).is_empty());
    assert!(view.eligible(&state, size));
    state.composer.insert_str("private draft");
    for (event, text) in [(undo, ""), (redo, "private draft"), (undo, "")] {
        assert!(!view.toggle(&mut state, &Event::Key(event)));
        assert!(state.handle_key(event, now).is_empty());
        assert_eq!(state.composer.text(), text);
        assert!(!view.eligible(&state, size));
    }
    let close = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!view.toggle(&mut state, &Event::Key(close)));
    assert!(state.handle_key(close, now).is_empty());
    assert!(view.eligible(&state, size));
}

#[test]
fn compact_footer_erases_previous_text_and_does_not_request_preview_protection() {
    use crate::tui::display::MiniFooter;
    let mut state = demo();
    let id = Uuid::new_v4();
    state.transcript.push(answer(id, "private partial"));
    state.stream_assistant = Some(id);
    state.busy = true;
    let mut view = Surface::new(&state, true).unwrap();
    assert!(paint(&mut view, &state, 110).contains("private partial"));
    state.view.mini_footer = MiniFooter::Compact;
    let deny = || panic!("compact footer requested protection");
    let mut out = Vec::new();
    view.paint(&mut out, &state, false, Size::new(110, 30), "", deny)
        .unwrap();
    let frame = String::from_utf8(out).unwrap();
    assert!(frame.starts_with(inline::ERASE));
    assert!(frame.contains("Working") && frame.contains("Esc cancels"));
    assert!(!frame.contains("private"));
    assert_eq!(frame.matches("\r\n").count(), 1);
    assert!(frame.ends_with("\r\x1b[1A"));
    state.stream_assistant = Some(Uuid::new_v4());
    state
        .transcript
        .push(answer(state.stream_assistant.unwrap(), "never expose"));
    let frame = view.preview.draw(&state, 40, false, &deny);
    assert!(!frame.contains("never expose"));
    assert!(frame.contains("Ctrl+R") && frame.contains("F12"));
    state.leader_at = Some(std::time::Instant::now());
    let keys = view.preview.draw(&state, 40, false, &deny);
    assert!(keys.contains("? guide") && keys.contains("Esc cancel") && keys.contains("T tabs"));
    state.leader_at = None;
    state.cancelling = true;
    assert!(view
        .preview
        .draw(&state, 40, false, &deny)
        .contains("Stopping"));
    state.busy = false;
    state.cancelling = false;
    assert!(view
        .preview
        .draw(&state, 40, false, &deny)
        .contains("Waiting for the final result"));
    state.quit_armed = true;
    assert!(view
        .preview
        .draw(&state, 40, true, &deny)
        .contains("again to quit"));
    state.quit_armed = false;
    state.mini_quiet = true;
    let idle = view.preview.draw(&state, 40, true, &deny);
    for hint in [
        "quiet build Ready",
        "F12",
        "Ctrl+R sessions",
        "Scrollback on",
        "Ctrl+L clear",
        "Type",
        "F1",
    ] {
        assert!(idle.contains(hint), "{hint} not in {idle:?}");
    }
    for mode in opencode_core::AgentMode::ALL {
        state.mode = mode;
        let title = view.preview.draw(&state, 40, true, &deny);
        assert!(
            title.contains(mode.as_str())
                && title.contains("Ready")
                && title.contains("F12")
                && title.contains("Ctrl+R")
        );
    }
    state.push_notice(NoticeKind::Warning, "private notice");
    let notice = view.preview.draw(&state, 40, true, &deny);
    assert!(notice.contains("Notice") && notice.contains("F12") && !notice.contains("private"));
}

#[test]
fn detailed_footer_requires_current_session_route_and_fits_only_whole_metrics() {
    use crate::tui::{display::MiniFooter, theme::ColorMode, usage};
    use opencode_core::TokenUsage;
    let mut state = usage::tests::bound();
    state.mini_replay = Some(200);
    state.view.colors = ColorMode::Never;
    let mut preview = footer::Preview::default();
    let mut draw = |state: &AppState, width| {
        preview.draw(state, width, true, &|| {
            panic!("metrics requested protection")
        })
    };
    state.usage_step(
        Uuid::new_v4(),
        "metered",
        TokenUsage {
            input_tokens: 30_000,
            output_tokens: 20,
            cache_read_tokens: 10_000,
            ..TokenUsage::default()
        },
        0.12345,
    );
    let standard = draw(&state, 120);
    assert!(!standard.contains("ctx ") && !standard.contains("tok "));
    state.view.mini_footer = MiniFooter::Detailed;
    let full = draw(&state, 120);
    let labels = "   ctx 20%   shown tok 40.0k   cache 25%";
    assert!(full.contains(labels), "{full:?}");
    assert_eq!(full.replace(labels, ""), standard);
    for hidden in ["metered", "test", "project", "0.12345", "anthropic"] {
        assert!(!full.contains(hidden));
    }
    for width in 40..=120 {
        let narrow = draw(&state, width);
        let first = narrow.split_once("\r\n").unwrap().0;
        assert!(
            !first.contains("ctx") || first.contains("ctx 20%"),
            "{width} {first:?}"
        );
        assert!(
            !first.contains("tok") || first.contains("tok 40.0k"),
            "{width} {first:?}"
        );
        assert!(
            !first.contains("cache") || first.contains(labels),
            "{width} {first:?}"
        );
    }
    state.mini_quiet = true;
    state.busy = true;
    let quiet = draw(&state, 40);
    assert!(
        quiet.contains("Mini quiet Working")
            && quiet.contains("F12 chat")
            && quiet.contains("Esc cancels"),
        "{quiet:?}"
    );
    state.mini_quiet = false;
    state.busy = false;
    let session = state.session_id;
    state.session_id = Some(Uuid::new_v4());
    assert_eq!(draw(&state, 120), standard);
    state.session_id = session;
    state.active_agent = Some("private-agent".into());
    assert_eq!(draw(&state, 120), standard);
    state.active_agent = None;
    state.worker_parent = Some(Uuid::new_v4());
    assert_eq!(draw(&state, 120), standard);
    state.worker_parent = None;
    state.usage.missed();
    assert_eq!(draw(&state, 120), standard);
    state.usage_step(
        Uuid::new_v4(),
        "metered",
        TokenUsage {
            input_tokens: 20,
            ..Default::default()
        },
        0.0,
    );
    assert!(draw(&state, 120).contains("tok >=40.0k"));
    state.workspace_root = "private elsewhere".into();
    assert_eq!(draw(&state, 120), standard);
}

#[test]
fn busy_mini_guide_only_explains_an_idle_editor_when_the_binding_is_available() {
    assert!(
        serde_json::from_str::<crate::tui::keymap::Keymap>(r#"{"prompt.editor":"f9"}"#).is_err()
    );
    for config in [
        r#"{"prompt.editor":"<leader>z"}"#,
        r#"{"prompt.editor":"none"}"#,
    ] {
        let mut state = demo();
        state.busy = true;
        state.keymap = serde_json::from_str(config).unwrap();
        state.leader_at = Some(std::time::Instant::now());
        let mut surface = Surface::new(&state, true).unwrap();
        let draw = |surface: &mut Surface, state: &AppState| {
            surface
                .preview
                .draw(state, 96, false, &|| panic!("no credential lookup"))
        };
        let frame = draw(&mut surface, &state);
        assert!(!frame.contains("E editor"));
        assert_eq!(
            frame.contains("Z editor when idle"),
            config.contains("<leader>z"),
            "{config}: {frame}"
        );
        state.history_barrier = true;
        assert!(!draw(&mut surface, &state).contains("editor"));
    }
}

#[test]
fn native_step_reply_key_stays_reserved_and_opens_the_busy_private_transcript() {
    let mut state = demo();
    state.keymap = serde_json::from_str(r#"{"command.palette.show":"f6"}"#).unwrap();
    assert!(
        serde_json::from_str::<crate::tui::keymap::Keymap>(r#"{"session.list":"f12"}"#).is_err()
    );
    let mut view = Surface::new(&state, true).unwrap();
    let id = Uuid::new_v4();
    state.busy = true;
    state.transcript.push(answer(id, "PRIVATE_MIXED_STEP"));
    let mut card = ToolCard::new("id", "private_tool", serde_json::json!({}));
    card.message_id = Some(id);
    card.started_at = Some(std::time::Instant::now());
    state.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    view.primary = true;
    // A card and matching text alone are not a live completed-step receipt.
    let footer = paint(&mut view, &state, 99);
    assert!(!footer.contains("F12 to review") && !footer.contains("PRIVATE_"));
    let key = Event::Key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
    assert!(view.toggle(&mut state, &key));
    assert!(view.review && !view.eligible(&state, Size::new(99, 30)));
    assert!(compact(&state).contains("PRIVATE_MIXED_STEP"));
    view.primary = false;
    assert!(view.toggle(&mut state, &key));
    assert!(!view.review && view.eligible(&state, Size::new(99, 30)));
    assert!(state.busy);
}

fn shell_chat() -> AppState {
    let mut state = demo();
    let session = opencode_storage::repository::SessionRecord {
        id: state.session_id.unwrap(),
        parent_id: None,
        title: "PRIVATE_CHAT".into(),
        workspace_path: "/start".into(),
        mode: opencode_core::AgentMode::Build,
        model_id: "fixture".into(),
        created_at: 7,
        updated_at: 9,
    };
    state.begin_session(&session, &[]);
    state.keymap = serde_json::from_str(r#"{"session.list":"f7"}"#).unwrap();
    state
}

#[test]
fn native_shell_activity_preserves_whole_counts_and_narrow_controls() {
    use crate::tui::display::MiniFooter;
    let mut state = shell_chat();
    for footer in [
        MiniFooter::Standard,
        MiniFooter::Compact,
        MiniFooter::Detailed,
    ] {
        state.view.mini_footer = footer;
        for width in 40..=105 {
            state.update_shell_activity(vec![]);
            let baseline = measured_footer(&state, width);
            assert!(
                state.update_shell_activity(vec!["PRIVATE_RUN".into(), "PRIVATE_SECOND".into()])
            );
            let shown = measured_footer(&state, width);
            assert!(!shown.contains("PRIVATE_"));
            if shown.contains("shell") {
                assert!(
                    shown.contains("Ready  2 shells active"),
                    "{width} {shown:?}"
                );
            } else {
                assert_eq!(shown, baseline);
            }
            for control in [
                "F12 chat",
                "F12 transcript",
                "F7 sessions",
                "Type to edit",
                "Ctrl+L clear",
            ] {
                if baseline.contains(control) {
                    assert!(shown.contains(control), "{width} {shown:?}");
                }
            }
        }
        assert!(measured_footer(&state, 90).contains("2 shells active"));
        assert!(!measured_footer(&state, 40).contains("shell"));
        assert!(state.update_shell_activity(vec!["PRIVATE_RUN".into()]));
        assert!(measured_footer(&state, 95).contains("1 shell active"));
        state.mini_quiet = true;
        assert!(!measured_footer(&state, 110).contains("shell"));
        state.mini_quiet = false;
    }
}

#[test]
fn native_shell_activity_follows_the_current_foreground_owner_and_worker() {
    use opencode_core::AgentEvent;
    let mut state = shell_chat();
    state.busy = true;
    state.shell_turn = Some(6);
    assert!(!state.jobs_available());
    state.turn_finished_seen = false;
    assert!(state.jobs_available());
    let id = Uuid::new_v4();
    let session_id = state.session_id.unwrap();
    for event in [
        AgentEvent::ToolCallStarted {
            session_id,
            message_id: id,
            call_id: "worker".into(),
            name: "subagent".into(),
            arguments: serde_json::json!({"prompt":"PRIVATE_PROMPT","background":true}),
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id: id,
            call_id: "worker".into(),
            name: "subagent".into(),
            output: "PRIVATE_JOB".into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: Vec::new(),
        },
    ] {
        state.apply_event(&event);
    }
    state.bind_worker_activity(&[(id, "worker".into())]);
    assert!(state.update_shell_activity(vec!["PRIVATE_RUN".into()]));
    let live = measured_footer(&state, 120);
    assert!(
        live.contains("Worker active (1)") && live.contains("1 shell active"),
        "{live}"
    );
    assert!(!live.contains("PRIVATE"));
    state.tool_input = Some((Uuid::new_v4(), "Preparing tool call".into()));
    let foreground = measured_footer(&state, 120);
    assert!(
        foreground.contains("Preparing tool call")
            && foreground.contains("1 worker")
            && foreground.contains("1 shell active")
            && foreground.contains("Esc cancels")
    );
    state.directory_blurred = true;
    assert!(!measured_footer(&state, 120).contains("shell"));
    state.directory_blurred = false;
    state.cancelling = true;
    let cancelling = measured_footer(&state, 120);
    assert!(cancelling.contains("Stopping") && !cancelling.contains("shell"));
    state.cancelling = false;
    state.shell_turn = Some(7);
    assert!(!measured_footer(&state, 120).contains("shell"));
    state.shell_turn = Some(6);
    state.transcript_epoch += 1;
    assert!(!measured_footer(&state, 120).contains("shell"));
}

#[test]
fn native_pending_shell_count_fits_after_controls_and_only_on_a_settled_owner() {
    use crate::tui::display::MiniFooter;
    let mut state = shell_chat();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for footer in [
        MiniFooter::Standard,
        MiniFooter::Compact,
        MiniFooter::Detailed,
    ] {
        state.view.mini_footer = footer;
        for width in 35..=125 {
            state.update_shell_results(vec![]);
            let baseline = measured_footer(&state, width);
            assert!(state.update_shell_results(vec![first, second]));
            assert!(state.running_shells().is_none());
            let shown = measured_footer(&state, width);
            if shown != baseline {
                assert_eq!(
                    shown.replace("   2 shell results   /jobs", ""),
                    baseline,
                    "{width} {shown}"
                );
                assert!(
                    !shown.contains(&first.to_string()) && !shown.contains(&second.to_string())
                );
            }
        }
        assert!(!measured_footer(&state, 38).contains("shell"));
        assert!(measured_footer(&state, 120).contains("2 shell results   /jobs"));
        assert!(state.update_shell_results(vec![first]));
        assert!(measured_footer(&state, 120).contains("1 shell result   /jobs"));
        let finishing = footer::Preview::default()
            .draw(&state, 120, false, &|| panic!("unexpected protection"));
        assert!(!finishing.contains("/jobs"));
        state.mini_quiet = true;
        assert!(!measured_footer(&state, 120).contains("/jobs"));
        state.mini_quiet = false;
        state.directory_blurred = true;
        assert!(!measured_footer(&state, 120).contains("/jobs"));
        state.directory_blurred = false;
        state.transcript_epoch += 1;
        assert!(!measured_footer(&state, 120).contains("/jobs"));
    }
}

fn native_queue_fixture() -> AppState {
    let mut state = shell_chat();
    let session = state.session_id.unwrap();
    state.followups.begin(session, 31, false);
    state.busy = true;
    state.turn_finished_seen = false;
    for prompt in ["PRIVATE_QUEUE_1", "PRIVATE_QUEUE_2"] {
        state.composer.set_text(prompt);
        state.queue_draft(session, 31);
        assert!(state.composer.is_empty());
    }
    assert_eq!(state.waiting_count(), 2);
    state
}

#[test]
fn native_queue_status_is_additive_at_every_width_and_never_shows_the_preview() {
    use crate::tui::display::MiniFooter;

    for layout in [
        MiniFooter::Standard,
        MiniFooter::Detailed,
        MiniFooter::Compact,
    ] {
        let mut state = native_queue_fixture();
        let session = state.session_id.unwrap();
        let mut surface = Surface::new(&state, true).unwrap();
        state.view.mini_footer = layout;
        let active = paint(&mut surface, &state, 140);
        assert!(
            active.contains("2 queued  Ctrl+X Q") && active.contains("Esc cancels"),
            "{active:?}"
        );
        assert!(!active.contains("PRIVATE"));
        state.busy = false;
        state.overlay = Overlay::Help;
        assert!(state.finish_followups(session, 31, true).is_none());
        state.close_overlay();
        state.follow_latest();
        let paused = paint(&mut surface, &state, 140);
        assert!(paused.contains("2 paused  Ctrl+X Q"), "{paused:?}");
        assert!(!paused.contains("PRIVATE"));

        let mut empty = shell_chat();
        empty.view.mini_footer = layout;
        for s in [&mut empty, &mut state] {
            assert!(s.update_shell_activity(vec!["PRIVATE_SHELL".into()]));
        }
        let mut count_only = false;
        let mut hidden = false;
        for width in 40..=140 {
            let shown = measured_footer(&state, width);
            let before = measured_footer(&empty, width);
            assert!(!shown.contains("PRIVATE"));
            if shown.contains("2 paused  Ctrl+X Q") {
                assert_eq!(shown.replace("  2 paused  Ctrl+X Q", ""), before);
            } else if shown.contains("2 paused") {
                assert_eq!(shown.replace("  2 paused", ""), before);
                count_only = true;
            } else {
                assert_eq!(shown, before);
                hidden = true;
            }
        }
        assert!(hidden && count_only);
        let full = measured_footer(&state, 140);
        assert!(full.contains("1 shell active") && full.contains("2 paused  Ctrl+X Q"));
    }
}

#[test]
fn native_queue_status_respects_owner_conflicts_and_order_after_explicit_resume() {
    let mut state = native_queue_fixture();
    let id = state.session_id.unwrap();
    let mut view = Surface::new(&state, true).unwrap();
    let hidden = |s: &AppState| {
        let text = measured_footer(s, 140);
        assert!(
            !text.contains("queued")
                && !text.contains("paused")
                && !text.contains("Ctrl+X Q")
                && !text.contains("PRIVATE"),
            "{text:?}"
        );
    };
    state.session_id = Some(Uuid::new_v4());
    hidden(&state);
    assert!(!view.eligible(&state, Size::new(140, 30)));
    state.session_id = Some(id);
    state.cancelling = true;
    hidden(&state);
    assert!(measured_footer(&state, 140).contains("Stopping"));
    state.cancelling = false;
    state.turn_finished_seen = true;
    hidden(&state);
    state.busy = false;
    state.last_stop = Some(TurnStopReason::Cancelled);
    assert!(state.finish_followups(id, 31, false).is_none());
    state.follow_latest();
    let stopped = paint(&mut view, &state, 140);
    assert!(stopped.contains("Cancelled") && stopped.contains("2 paused"));
    state.leader_at = Some(std::time::Instant::now());
    hidden(&state);
    state.leader_at = None;
    state.overlay = Overlay::Help;
    hidden(&state);
    state.close_overlay();
    state.quit_armed = true;
    hidden(&state);
    state.quit_armed = false;
    state.mini_quiet = true;
    hidden(&state);
    state.mini_quiet = false;
    state.directory_blurred = true;
    hidden(&state);
    state.directory_blurred = false;
    state.followups.begin(id, 32, false);
    state.busy = true;
    state.turn_finished_seen = false;
    let other_turn = paint(&mut view, &state, 140);
    assert!(other_turn.contains("2 paused") && !other_turn.contains("queued"));
    state.busy = false;
    assert!(state.finish_followups(id, 32, true).is_none());
    state.followups.begin(id, 33, true);
    let first = state.finish_followups(id, 33, true).unwrap();
    state.last_stop = Some(TurnStopReason::Completed);
    state.turn_finished_seen = true;
    assert_eq!(first.text, "PRIVATE_QUEUE_1");
    assert_eq!(state.queued().unwrap().front().unwrap(), "PRIVATE_QUEUE_2");
    state
        .transcript
        .push(answer(Uuid::new_v4(), "Visible result"));
    let frame = paint(&mut view, &state, 140);
    assert!(!frame.contains("PRIVATE"));
    assert!(frame.find("Prompt sent").unwrap() < frame.find("Visible result").unwrap());
}
