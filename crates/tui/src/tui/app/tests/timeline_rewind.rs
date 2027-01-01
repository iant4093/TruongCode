//! Only a fully reviewed saved prompt can delete a turn. Drive the same host
//! event path and renderer as the terminal, without a live provider or clipboard.
#[path = "turn_undo.rs"]
mod turn_undo;
use super::{fork_picker::draw, *};
use crossterm::event::KeyEventKind;
use opencode_core::snapshot::SnapshotManager;

const PROMPT: &str = "edit two files 東京";
const PATH: &str = "docs/private-rewind.txt";

async fn fixture(
    provider: &MockAnthropic,
    mini: bool,
    files: bool,
) -> (TuiFixture, Host, Vec<Message>) {
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let id = host.session_id;
    let rows = vec![
        Message::text(id, Role::User, "HIDDEN_OLD_PROMPT", 10),
        Message::text(id, Role::Assistant, "earlier reply", 11),
        Message::text(id, Role::User, PROMPT, 12),
        Message::text(id, Role::Assistant, "discarded reply", 13),
    ];
    for message in &rows {
        host.runtime.repository.append_message(message).unwrap();
    }
    if files {
        f.write_workspace_file(PATH, "original");
        host.runtime
            .snapshot_manager
            .snapshot(id, rows[3].id, &[f.workspace.join(PATH)])
            .await
            .unwrap();
        f.write_workspace_file(PATH, "edited");
        host.runtime
            .snapshot_manager
            .snapshot(id, rows[3].id, &[f.workspace.join("new.txt")])
            .await
            .unwrap();
        f.write_workspace_file("new.txt", "created");
    }
    let row = host.runtime.repository.get_session(id).unwrap().unwrap();
    host.state.mini_replay = mini.then_some(3);
    host.state.begin_session(&row, &rows);
    (f, host, rows)
}

async fn key(host: &mut Host, key: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(key, modifiers)))
        .await;
}

async fn plain(host: &mut Host, keycode: KeyCode) {
    key(host, keycode, KeyModifiers::NONE).await;
}

async fn confirm(host: &mut Host) {
    key(host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
}

async fn choose(host: &mut Host) {
    host.state.open_navigation(true, "edit two");
    host.bind_timeline();
    let frame = draw(host, 98, 21);
    assert!(frame.contains("Tab Preview"), "{frame}");
    plain(host, KeyCode::Tab).await;
    let page = draw(host, 98, 21);
    assert!(
        page.contains("R Rewind") && page.contains("F Fork") && page.contains("Ctrl+Y Copy"),
        "{page}"
    );
    plain(host, KeyCode::Char('r')).await;
}

async fn reply(host: &mut Host) -> Background {
    let reply = tokio::time::timeout(Duration::from_secs(18), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(reply, Background::Rewind(_)));
    reply
}

async fn prepare(host: &mut Host) {
    choose(host).await;
    let response = reply(host).await;
    host.handle_background(response).await;
}

fn stored(host: &Host) -> Vec<Message> {
    host.runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
}

#[tokio::test]
async fn explicit_rewind_preserves_window_rebuilds_runner_and_requires_fresh_send() {
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        let session = host.session_id;
        let tracked = seed_shell_redo(&host, &f).await;
        let epoch = host.state.transcript_epoch;
        prepare(&mut host).await;
        assert!(
            host.awaiting_confirmation_frame(),
            "{:?}",
            host.state.transcript.last()
        );
        confirm(&mut host).await;
        assert_eq!(stored(&host), rows);
        let page = draw(&mut host, 94, 18);
        for label in [
            "Remove 2 messages",
            "2 file paths",
            "Replace · docs/private-rewind.txt",
            "Delete · new.txt",
            "Permanent",
            "/redo cannot",
            "Ctrl+R Rewind",
        ] {
            assert!(page.contains(label), "{label} missing in {page}");
        }
        for hidden in [
            "HIDDEN_OLD_PROMPT",
            "discarded reply",
            "tracked.txt",
            "Ctrl+Y",
            "F Fork",
        ] {
            assert!(!page.contains(hidden), "{hidden} visible in {page}");
        }
        assert!(!format!("{:?}", host.state.overlay).contains(PATH));
        key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        plain(&mut host, KeyCode::Enter).await;
        assert_eq!(stored(&host), rows);
        confirm(&mut host).await;
        assert_eq!(host.session_id, session);
        assert_eq!(host.runner.config().session_id, session);
        assert_eq!(host.runner.mode(), host.state.mode);
        assert_ne!(host.state.transcript_epoch, epoch);
        assert_eq!(stored(&host), rows[..2]);
        assert!(host
            .runtime
            .repository
            .list_snapshots(session)
            .unwrap()
            .is_empty());
        assert_eq!(f.read_workspace_file(PATH), "original");
        assert!(!f.workspace.join("new.txt").exists());
        assert_eq!(f.read_workspace_file("tracked.txt"), "before");
        assert_shell_redo(&host, &tracked, false);
        assert_eq!(host.state.composer.text(), PROMPT);
        assert!(host.awaiting_confirmation_frame());
        plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), PROMPT);
        assert!(!host.state.busy);
        let page = draw(&mut host, 96, 24);
        assert!(page.contains("Restored prompt"), "{page}");
        assert!(!page.contains("discarded reply"));
        assert!(page.contains("earlier reply"));
        assert_eq!(page.contains("HIDDEN_OLD_PROMPT"), !mini);
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )))
        .await;
        assert_eq!(stored(&host), rows[..2]);
        assert_eq!(host.state.composer.text(), PROMPT);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn cancel_resize_stale_reply_paste_repeat_and_clipped_scope_cannot_confirm() {
    let provider = MockAnthropic::start().await;
    let (f, mut host, rows) = fixture(&provider, false, true).await;
    choose(&mut host).await;
    let old = reply(&mut host).await;
    plain(&mut host, KeyCode::Esc).await;
    host.handle_background(old).await;
    let page = draw(&mut host, 106, 20);
    assert!(
        page.contains("Ctrl+Y Copy") && !page.contains("Permanent"),
        "{page}"
    );
    plain(&mut host, KeyCode::Char('r')).await;
    let current = reply(&mut host).await;
    host.handle_background(current).await;
    assert!(draw(&mut host, 93, 20).contains("Permanent"));
    host.handle_terminal_event(Event::Resize(40, 6)).await;
    confirm(&mut host).await;
    let narrow = draw(&mut host, 40, 6);
    assert!(!narrow.contains(PATH) && !narrow.contains("Ctrl+R"));
    confirm(&mut host).await;
    assert!(draw(&mut host, 93, 20).contains("Ctrl+R Rewind"));
    host.handle_terminal_event(Event::Paste("\u{12}\r".into()))
        .await;
    confirm(&mut host).await;
    assert!(draw(&mut host, 93, 20).contains("Paste ignored"));
    confirm(&mut host).await;
    plain(&mut host, KeyCode::Home).await;
    assert!(draw(&mut host, 93, 20).contains("Ctrl+R Rewind"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('r'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    )))
    .await;
    plain(&mut host, KeyCode::Esc).await;
    plain(&mut host, KeyCode::Esc).await;
    assert!(matches!(&host.state.overlay,Overlay::Navigation{query,..} if query=="edit two"));
    assert_eq!(stored(&host), rows);
    assert_eq!(f.read_workspace_file(PATH), "edited");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_overwritten_messages_and_changed_files_refuse_before_a_destructive_commit() {
    let provider = MockAnthropic::start().await;
    for change in [
        "prompt",
        "tail",
        "file",
        "permissions",
        "draft",
        "worker",
        "job",
        "queue",
    ] {
        let (f, mut host, rows) = fixture(&provider, true, true).await;
        let id = host.session_id;
        prepare(&mut host).await;
        assert!(
            draw(&mut host, 92, 18).contains("Ctrl+R Rewind"),
            "{change}"
        );
        match change {
            "prompt" | "tail" => {
                let old = if change == "prompt" {
                    &rows[2]
                } else {
                    &rows[3]
                };
                let mut replacement =
                    Message::text(id, old.role, "same id, new body", old.created_at);
                replacement.id = old.id;
                host.runtime.repository.save_message(&replacement).unwrap();
            }
            "file" => f.write_workspace_file(PATH, "external change"),
            "permissions" => f.write_global_config("[permissions]\nedit='deny'\n"),
            "draft" => host.state.composer.set_text("new unsent draft"),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "job" => host.active_job = Some(123),
            "queue" => {
                // Simulate another host queuing a prompt while this review
                // is parked. The ordinary queue cannot use a modal as input.
                let parked = std::mem::replace(&mut host.state.overlay, Overlay::None);
                host.state.followups.begin(id, 7, false);
                host.state.composer.set_text("do not lose");
                host.state.queue_draft(id, 7);
                host.state.followups.pause();
                assert_eq!(host.state.queued().unwrap().front().unwrap(), "do not lose");
                host.state.overlay = parked;
            }
            _ => unreachable!(),
        }
        let before = stored(&host);
        confirm(&mut host).await;
        assert_eq!(stored(&host), before, "{change}");
        assert_eq!(f.read_workspace_file("new.txt"), "created");
        assert_eq!(
            f.read_workspace_file(PATH),
            if change == "file" {
                "external change"
            } else {
                "edited"
            }
        );
        if change == "draft" {
            assert_eq!(host.state.composer.text(), "new unsent draft");
        }
        if change == "queue" {
            assert_eq!(host.state.queued().unwrap().front().unwrap(), "do not lose");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn only_an_exact_visible_tail_can_propose_a_rewind() {
    let provider = MockAnthropic::start().await;
    for change in ["rewrite", "append", "draft", "denied", "private"] {
        let (f, mut host, rows) = fixture(&provider, false, true).await;
        match change {
            "rewrite" => {
                let mut replacement = rows[3].clone();
                replacement.parts = vec![MessagePart::Text {
                    text: "new answer".into(),
                }];
                host.runtime.repository.save_message(&replacement).unwrap();
            }
            "append" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(host.session_id, Role::User, "new turn", 15))
                    .unwrap();
            }
            "draft" => host.state.composer.set_text("active contents"),
            "denied" => {
                f.write_global_config("[permissions]\nedit='deny'\n");
                let id = host.session_id;
                host = test_host(&f).await;
                host.load_session(id).await;
                assert_eq!(host.session_id, id);
            }
            "private" => {
                host.runtime
                    .snapshot_manager
                    .snapshot(host.session_id, rows[3].id, &[f.workspace.join(".env")])
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }
        let before = stored(&host);
        choose(&mut host).await;
        if change != "draft" {
            let response = reply(&mut host).await;
            host.handle_background(response).await;
        }
        let page = draw(&mut host, 90, 24);
        assert!(
            !page.contains(PATH) && !page.contains(".env") && !page.contains("Ctrl+R Rewind"),
            "{change}: {page}"
        );
        confirm(&mut host).await;
        assert_eq!(stored(&host), before, "{change}");
        assert_eq!(f.read_workspace_file(PATH), "edited");
        if change == "draft" {
            assert_eq!(host.state.composer.text(), "active contents");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn rewinding_requires_every_path_even_after_jumping_to_the_last_page() {
    let provider = MockAnthropic::start().await;
    let (f, mut host, rows) = fixture(&provider, false, false).await;
    let paths: Vec<_> = (0..11)
        .map(|n| format!("docs/chapter {n:02}.txt"))
        .collect();
    for name in &paths {
        f.write_workspace_file(name, "before");
    }
    let files = paths
        .iter()
        .map(|name| f.workspace.join(name))
        .collect::<Vec<_>>();
    host.runtime
        .snapshot_manager
        .snapshot(host.session_id, rows[3].id, &files)
        .await
        .unwrap();
    for name in &paths {
        f.write_workspace_file(name, "after");
    }
    prepare(&mut host).await;
    let page = draw(&mut host, 56, 10);
    assert!(
        page.contains("11 file paths") && page.contains("PgDn to review files"),
        "{page}"
    );
    plain(&mut host, KeyCode::End).await;
    let last = draw(&mut host, 56, 10);
    assert!(
        last.contains("Home to review skipped pages") && !last.contains("Ctrl+R"),
        "{last}"
    );
    confirm(&mut host).await;
    assert_eq!(stored(&host), rows);
    for name in &paths {
        assert_eq!(f.read_workspace_file(name), "after");
    }
    plain(&mut host, KeyCode::Home).await;
    let mut painted = String::new();
    for index in 0..4 {
        if index > 0 {
            plain(&mut host, KeyCode::PageDown).await;
        }
        confirm(&mut host).await;
        assert_eq!(stored(&host), rows);
        let page = draw(&mut host, 56, 10);
        assert_eq!(page.contains("Ctrl+R Rewind"), index == 3, "{page}");
        painted.push_str(&page);
    }
    for name in &paths {
        assert!(painted.contains(&format!("Replace · {name}")), "{painted}");
    }
    confirm(&mut host).await;
    assert_eq!(stored(&host), rows[..2]);
    for name in &paths {
        assert_eq!(f.read_workspace_file(name), "before");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn send_live(host: &mut Host, text: &str) -> (usize, Message) {
    let index = host.state.transcript.len();
    submit_draft(host, text).await;
    assert!(host.live_prompt.is_some());
    assert!(!host.state.prompt_rows.contains_key(&index));
    assert_eq!(next_turn(host).await.reason, TurnStopReason::Completed);
    assert!(host.live_prompt.is_none());
    let row = stored(host)
        .into_iter()
        .rev()
        .find(|row| row.role == Role::User)
        .unwrap();
    assert_eq!(row.parts, [MessagePart::text(text)]);
    assert_eq!(host.state.prompt_rows.get(&index), Some(&row.id));
    assert_eq!(
        host.state.prompt_times.get(&row.id),
        Some(&(index, row.created_at))
    );
    (index, row)
}

#[tokio::test]
async fn live_prompt_uses_its_own_receipt_between_identical_turns_and_rewinds_the_tool_span() {
    let mut scripts = Vec::new();
    for _ in 0..2 {
        scripts.extend([
            text_sse("first answer"),
            tool_use_sse("todo", "todowrite", &json!({"todos":[]})),
            text_sse("second answer"),
        ]);
    }
    let provider = MockAnthropic::start_scripted(scripts).await;
    for mini in [false, true] {
        let (_f, mut host, initial) = fixture(&provider, mini, false).await;
        let (first_index, first) = send_live(&mut host, PROMPT).await;
        let retained = stored(&host);
        let (index, second) = send_live(&mut host, PROMPT).await;
        assert_ne!(first.id, second.id);
        assert_eq!(host.state.prompt_rows.get(&first_index), Some(&first.id));
        assert_eq!(stored(&host).len(), retained.len() + 4);
        host.state.open_navigation(true, "edit two");
        host.bind_timeline();
        let page = draw(&mut host, 110, 24);
        assert!(
            page.contains("UTC") && page.contains("Tab Preview"),
            "{page}"
        );
        plain(&mut host, KeyCode::Tab).await;
        let page = draw(&mut host, 110, 24);
        assert!(
            page.contains("F Fork") && page.contains("R Rewind"),
            "{page}"
        );
        let review = host.state.visible_timeline_review().unwrap();
        assert_eq!(review.source.index, index);
        assert_eq!(review.source.message, Some(second.id));
        plain(&mut host, KeyCode::Char('r')).await;
        let result = reply(&mut host).await;
        host.handle_background(result).await;
        let scope = draw(&mut host, 96, 19);
        assert!(
            scope.contains("Remove 4 messages") && scope.contains("Ctrl+R Rewind"),
            "{scope}"
        );
        confirm(&mut host).await;
        assert_eq!(stored(&host), retained);
        assert_eq!(host.state.composer.text(), PROMPT);
        assert_eq!(
            host.state
                .prompt_rows
                .values()
                .filter(|&&id| id == second.id)
                .count(),
            0
        );
        assert!(host.state.prompt_rows.values().any(|&id| id == first.id));
        let restored = draw(&mut host, 104, 24);
        assert!(!restored.contains("second answer") && !restored.contains("Ctrl+R Rewind"));
        assert_eq!(restored.contains("HIDDEN_OLD_PROMPT"), !mini);
        assert_eq!(host.state.mini_replay, mini.then_some(3));
        assert!(host
            .state
            .prompt_rows
            .values()
            .any(|&id| id == initial[2].id));
        assert!(restored.contains("earlier reply"), "{restored}");
    }
    assert_eq!(provider.turn_requests().len(), 6);
    provider.shutdown();
}

#[tokio::test]
async fn live_prompt_fork_preserves_original_and_stops_before_the_just_saved_row() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, rows) = fixture(&provider, false, false).await;
    let old = host.session_id;
    let (_, selected) = send_live(&mut host, "branch from this new question").await;
    let before = stored(&host);
    host.state.open_navigation(true, "branch from");
    host.bind_timeline();
    draw(&mut host, 99, 24);
    plain(&mut host, KeyCode::Tab).await;
    assert!(draw(&mut host, 108, 24).contains("F Fork"));
    assert_eq!(
        host.state.visible_timeline_review().unwrap().source.message,
        Some(selected.id)
    );
    plain(&mut host, KeyCode::Char('f')).await;
    let scope = draw(&mut host, 102, 20);
    assert!(
        scope.contains("Fork before prompt #3?") && scope.contains("Ctrl+Y Fork"),
        "{scope}"
    );
    let confirm = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert!(
        host.timeline_from_key(confirm, async |_| panic!("clipboard must stay untouched"))
            .await
    );
    assert_ne!(host.session_id, old);
    assert_eq!(host.state.composer.text(), "branch from this new question");
    assert_eq!(host.runtime.repository.load_messages(old).unwrap(), before);
    let fork = stored(&host);
    assert_eq!(fork.len(), rows.len());
    for (saved, original) in fork.iter().zip(rows) {
        assert_eq!(saved.parts, original.parts);
    }
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn live_prompt_never_binds_a_failed_stale_lagged_or_transformed_turn() {
    let provider = MockAnthropic::start().await;
    for change in [
        "failed",
        "stale",
        "mismatch",
        "partial",
        "cancelled",
        "worker",
        "lagged",
        "queue",
        "anonymous",
    ] {
        let (_f, mut host, _) = fixture(&provider, false, false).await;
        let previous = host.state.rewind_window.clone();
        let before = host.state.prompt_times.clone();
        let index = host.state.transcript.len();
        if change == "queue" {
            host.state.record_submission(PROMPT);
            host.start_turn(PROMPT.to_owned(), TurnSource::Queue);
            assert!(host.live_prompt.is_none());
        } else {
            submit_draft(&mut host, PROMPT).await;
        }
        let mut response = tokio::time::timeout(Duration::from_secs(16), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Background::Turn { result, .. } = &mut response else {
            panic!("turn result expected")
        };
        let user = stored(&host)
            .into_iter()
            .rev()
            .find(|row| row.role == Role::User)
            .unwrap();
        match change {
            "failed" => *result = Err(AgentError::Storage("synthetic failure".into())),
            "stale" => host.state.transcript_epoch += 1,
            "mismatch" => {
                host.state.transcript[index] = TranscriptEntry::User {
                    text: "transformed".into(),
                }
            }
            "partial" => {
                host.state.partial_prompts.insert(index);
            }
            "cancelled" => result.as_mut().unwrap().reason = TurnStopReason::Cancelled,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "lagged" => host.missed_events(1),
            "anonymous" => result.as_mut().unwrap().final_message_id = None,
            "queue" => {}
            _ => unreachable!(),
        }
        host.handle_background(response).await;
        assert!(host.live_prompt.is_none());
        assert!(!host.state.prompt_rows.contains_key(&index), "{change}");
        assert!(!host.state.prompt_times.contains_key(&user.id), "{change}");
        assert_eq!(host.state.prompt_times, before, "{change}");
        assert_eq!(host.state.rewind_window, previous, "{change}");
    }
    provider.shutdown();
}

#[tokio::test]
async fn live_prompt_discarded_on_real_cancellation_cannot_hide_retained_chat() {
    let (arrived, started) = tokio::sync::oneshot::channel();
    let (unblock, hold) = tokio::sync::oneshot::channel();
    let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "keep cancelled history").await;
    tokio::time::timeout(Duration::from_secs(15), started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored(&host).len(), 1);
    assert!(host.state.prompt_rows.is_empty());
    host.runner.cancel();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    let _ = unblock.send(());
    assert!(host.live_prompt.is_none() && host.state.prompt_rows.is_empty());
    let (_index, sent) = send_live(&mut host, PROMPT).await;
    assert_eq!(host.state.prompt_rows.len(), 1);
    assert!(host.state.prompt_times.contains_key(&sent.id));
    let before = stored(&host);
    prepare(&mut host).await;
    let page = draw(&mut host, 92, 18);
    assert!(!page.contains("Ctrl+R Rewind"), "{page}");
    confirm(&mut host).await;
    assert_eq!(stored(&host), before);
    assert!(host
        .state
        .transcript
        .iter()
        .any(|row| matches!(row,TranscriptEntry::User{text}if text=="keep cancelled history")));
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_prompt_receipts_never_cross_simultaneous_tabs_with_the_same_text() {
    let (arrived, started) = tokio::sync::oneshot::channel();
    let (unblock, hold) = tokio::sync::oneshot::channel();
    let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let left = host.session_id;
    submit_draft(&mut host, PROMPT).await;
    tokio::time::timeout(Duration::from_secs(15), started)
        .await
        .unwrap()
        .unwrap();
    let first = stored(&host)[0].id;
    let right = live_turns::new_tab(&mut host).await;
    assert!(host.live_tabs[&left].live_prompt.is_some());
    assert!(host.live_prompt.is_none());
    let (_, second) = send_live(&mut host, PROMPT).await;
    assert_ne!(first, second.id);
    assert_eq!(second.session_id, right);
    let _ = unblock.send(());
    live_turns::wait_for_tab(&mut host, left, false).await;
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.prompt_times.len(), 1);
    assert!(host.state.prompt_times.contains_key(&second.id));
    assert!(!host.state.prompt_times.contains_key(&first));
    host.load_session(left).await;
    assert_eq!(host.session_id, left);
    assert_eq!(host.state.prompt_times.len(), 1);
    assert!(host.state.prompt_times.contains_key(&first));
    assert!(!host.state.prompt_times.contains_key(&second.id));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn prompt_click_keeps_fork_and_rewind_separate_and_stale_review_cannot_commit() {
    let provider = MockAnthropic::start().await;
    for mini in [true, false] {
        let (f, mut host, rows) = fixture(&provider, mini, true).await;
        let session = host.session_id;
        super::selection::prompt_click(&mut host, "edit two").await;
        assert_eq!(
            host.state.visible_timeline_review().unwrap().source.message,
            Some(rows[2].id)
        );
        let frame = draw(&mut host, 98, 22);
        assert!(frame.contains("F Fork") && frame.contains("R Rewind"));
        plain(&mut host, KeyCode::Char('f')).await;
        assert!(host.awaiting_confirmation_frame());
        assert!(draw(&mut host, 98, 22).contains("Ctrl+Y Fork"));
        plain(&mut host, KeyCode::Esc).await;
        assert!(host.awaiting_confirmation_frame());
        assert!(draw(&mut host, 98, 22).contains("R Rewind"));
        plain(&mut host, KeyCode::Char('r')).await;
        let result = reply(&mut host).await;
        host.handle_background(result).await;
        assert!(host.awaiting_confirmation_frame());
        confirm(&mut host).await;
        assert_eq!(stored(&host), rows);
        let frame = draw(&mut host, 98, 22);
        assert!(frame.contains("2 file paths") && frame.contains("Ctrl+R Rewind"));
        host.runtime.repository.save_message(&rows[2]).unwrap();
        confirm(&mut host).await;
        assert_eq!(stored(&host), rows);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert_eq!(host.session_id, session);
        assert!(host.state.composer.is_empty());
        assert_eq!(
            std::fs::read_to_string(f.workspace.join(PATH)).unwrap(),
            "edited"
        );
        assert_eq!(
            std::fs::read_to_string(f.workspace.join("new.txt")).unwrap(),
            "created"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn replay_refreshes_retained_and_removed_paused_goals_for_each_transcript_layout() {
    use opencode_storage::repository::SessionGoal;

    let provider = MockAnthropic::start().await;
    use crate::tui::goal::Saved;
    for mini in [true, false] {
        for (retained, complete) in [(true, false), (true, true), (false, false), (false, true)] {
            let (_fixture, mut host, rows) = fixture(&provider, mini, false).await;
            let owner = host
                .runtime
                .repository
                .get_session(host.session_id)
                .unwrap()
                .unwrap();
            let initial = SessionGoal {
                revision: Uuid::new_v4(),
                objective: "Retained objective".into(),
                rounds: 1,
                stalls: 0,
                complete: false,
                reason: "Paused".into(),
            };
            assert!(host
                .runtime
                .repository
                .compare_exchange_goal(&owner, None, Some(&initial))
                .unwrap());
            host.state.saved_goal = Some(Saved {
                session: owner.id,
                revision: initial.revision,
                complete: false,
            });
            let later = SessionGoal {
                revision: Uuid::new_v4(),
                complete,
                ..initial.clone()
            };
            assert!(host
                .runtime
                .repository
                .compare_exchange_goal(&owner, Some(initial.revision), Some(&later))
                .unwrap());
            if !retained {
                assert!(host
                    .runtime
                    .repository
                    .compare_exchange_goal(&owner, Some(later.revision), None)
                    .unwrap());
            }
            prepare(&mut host).await;
            let page = draw(&mut host, 100, 22);
            assert!(page.contains("Remove 2 messages"), "{page}");
            confirm(&mut host).await;
            assert_eq!(stored(&host), rows[..2]);
            assert_eq!(
                host.state.saved_goal,
                retained.then_some(Saved {
                    session: owner.id,
                    revision: later.revision,
                    complete
                })
            );
            assert_eq!(
                host.runtime.repository.session_goal(&owner).unwrap(),
                retained.then_some(later)
            );
        }
    }
}
