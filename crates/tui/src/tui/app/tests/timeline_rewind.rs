//! Only a fully reviewed saved prompt can delete a turn. Drive the same host
//! event path and renderer as the terminal, without a live provider or clipboard.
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
