use super::*;
use crate::tui::state::{NoticeKind, Overlay, ToolCard, TranscriptEntry, UserShell};
use crossterm::event::KeyEvent;
use opencode_core::event::TurnStopReason;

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
        protected,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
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
    view.paint(&mut out, &state, true, Size::new(80, 30), || None)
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
    view.paint(&mut out, &state, false, Size::new(100, 30), protected)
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
    images
        .ready
        .push((0, thumbnail::decode("image/png", &encoded).unwrap()));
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
