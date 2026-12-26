use super::*;
use std::fs;

const NAME: &str = "PATH_PRIVATE";
const CMD: &str = "/copy dir";

fn destination(host: &Host, dir: &str) {
    assert!(host
        .runtime
        .repository
        .set_manual_directory(host.session_id, &host.runtime.workspace_key, dir)
        .unwrap());
}

async fn fixture(provider: &MockAnthropic) -> (TuiFixture, Host) {
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("[permissions]\nread='ask'\n");
    f.write_workspace_file(&format!("{NAME}/keep.txt"), "UNREAD_FILE");
    let host = test_host(&f).await;
    destination(&host, NAME);
    (f, host)
}

fn confirm() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
}

fn ctrl(letter: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL)
}

#[tokio::test]
async fn directory_actions_require_visible_controls_and_never_reuse_a_copy_ticket() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&provider).await;
    open(&mut host).await;
    assert!(press(&mut host, ctrl('w')).is_none());
    assert!(press(&mut host, ctrl('r')).is_none());
    let narrow = draw(&mut host, 64, 3);
    assert!(!narrow.contains("Workspaces") && !narrow.contains("Reveal"));
    assert!(press(&mut host, ctrl('w')).is_none());
    let short = draw(&mut host, 236, 7);
    assert!(short.contains(NAME) && short.contains("Ctrl+Y Copy path"));
    assert!(!short.contains("Workspaces") && !short.contains("Reveal"));
    assert!(press(&mut host, ctrl('w')).is_none());
    assert!(press(&mut host, ctrl('r')).is_none());
    let frame = draw(&mut host, 121, 22);
    for label in ["Ctrl+W Workspaces", "Ctrl+Y Copy path"] {
        assert!(frame.contains(label), "{frame}");
    }
    let id = press(&mut host, ctrl('w')).unwrap();
    assert_eq!(commit(&mut host, confirm(), id).await, None);
    assert_eq!(commit(&mut host, ctrl('w'), id).await, None);
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), CMD);
    host.state.composer.clear();
    open(&mut host).await;
    draw(&mut host, 121, 22);
    let id = press(&mut host, confirm()).unwrap();
    assert_eq!(commit(&mut host, ctrl('w'), id).await, None);
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), CMD);
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn directory_workspaces_opens_the_picker_only_after_review_and_a_fresh_owner_check() {
    let provider = MockAnthropic::start().await;
    for stale in [true, false] {
        let (_f, mut host) = fixture(&provider).await;
        let original = host.session_id;
        open(&mut host).await;
        draw(&mut host, 140, 22);
        let id = press(&mut host, ctrl('w')).unwrap();
        if stale {
            destination(&host, ".");
        }
        assert_eq!(commit(&mut host, ctrl('w'), id).await, None);
        if stale {
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), CMD);
        } else {
            assert!(matches!(&host.state.overlay, Overlay::Workspaces(menu)
                if menu.session == original && menu.list == crate::tui::workspace::WorkspaceList::Projects));
            assert!(host.state.composer.is_empty());
            assert!(draw(&mut host, 140, 22).contains("Recent projects"));
        }
        assert_eq!(host.session_id, original);
        private(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn reveal_review(host: &mut Host) {
    open(host).await;
    let Overlay::DirectoryCopy(menu) = &mut host.state.overlay else {
        unreachable!()
    };
    // Exercise the injected file manager even on a remote test terminal.
    menu.reveal_available = true;
    let frame = draw(host, 236, 24);
    assert!(frame.contains("Ctrl+R Reveal folder") && frame.contains("Ctrl+W Workspaces"));
    assert!(host.prepare_directory_reveal(ctrl('o')).await.is_none());
    let id = press(host, ctrl('r')).unwrap();
    assert_eq!(commit(host, ctrl('r'), id).await, None);
    assert!(host.awaiting_confirmation_frame());
    let Overlay::DirectoryCopy(menu) = &mut host.state.overlay else {
        unreachable!()
    };
    menu.check_screen(ratatui::layout::Size::new(236, 24));
    let mut release = ctrl('r');
    release.kind = KeyEventKind::Release;
    host.handle_terminal_event(Event::Key(release)).await;
    assert!(host.prepare_directory_reveal(ctrl('o')).await.is_none());
    let frame = draw(host, 236, 24);
    for label in [
        "Reveal working directory",
        "Show folder in file manager?",
        "Ctrl+O Reveal folder",
        NAME,
    ] {
        assert!(frame.contains(label), "{label}: {frame}");
    }
    assert!(!frame.contains("Ctrl+Y") && !frame.contains("Workspaces"));
    assert_eq!(host.state.composer.text(), CMD);
}

#[tokio::test]
async fn reveal_requires_a_distinct_key_and_full_second_review_then_consumes_it_once() {
    let provider = MockAnthropic::start().await;
    for succeed in [false, true] {
        let (_f, mut host) = fixture(&provider).await;
        reveal_review(&mut host).await;
        for key in [enter(), ctrl('r'), ctrl('w'), confirm()] {
            assert!(press(&mut host, key).is_none());
            assert!(host.prepare_directory_reveal(key).await.is_none());
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut key = ctrl('o');
            key.kind = kind;
            assert!(host.prepare_directory_reveal(key).await.is_none());
        }
        // No ordinary key event, even the right one, emits a launch effect.
        assert!(press(&mut host, ctrl('o')).is_none());
        let folder = host.prepare_directory_reveal(ctrl('o')).await.unwrap();
        assert!(host.prepare_directory_reveal(ctrl('o')).await.is_none());
        let root = host.runtime.workspace_root.clone();
        let mut called = false;
        host.finish_directory_reveal(
            folder,
            ratatui::layout::Size::new(236, 24),
            false,
            |path, workspace, id| {
                assert_eq!(workspace, root);
                assert_eq!(Path::new(path), root.join(NAME));
                assert_eq!(id, workspace_host::directory_id(Path::new(path)).unwrap());
                called = true;
                if succeed {
                    Ok(())
                } else {
                    Err(std::io::Error::other(path.to_owned()))
                }
            },
        );
        assert!(called);
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), if succeed { "" } else { CMD });
        assert!(draw(&mut host, 140, 22).contains(if succeed {
            "Sent reveal request"
        } else {
            "File manager unavailable."
        }));
        private(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn reveal_rejects_stale_metadata_before_and_after_waiting_for_the_input_queue() {
    let provider = MockAnthropic::start().await;
    for case in [
        "denied", "ignored", "secret", "renamed", "archived", "focus", "paste", "esc", "small",
        "busy", "worker", "moved",
    ] {
        let (f, mut host) = fixture(&provider).await;
        reveal_review(&mut host).await;
        match case {
            "denied" => f.write_global_config("[permissions]\nread='deny'\n"),
            "ignored" => f.write_workspace_file(".ignore", &format!("{NAME}/\n")),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_KEY",
                        NAME,
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "renamed" => {
                fs::rename(f.workspace.join(NAME), f.workspace.join("old")).unwrap();
                fs::create_dir(f.workspace.join(NAME)).unwrap();
            }
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("\u{f}\r".into()))
                    .await;
            }
            "esc" => host_key_plain(&mut host, KeyCode::Esc).await,
            "small" => {
                let text = draw(&mut host, 31, 9);
                assert!(!text.contains(NAME) && !text.contains("Reveal"));
            }
            "busy" => host.state.busy = true,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            _ => destination(&host, "."),
        }
        assert!(
            host.prepare_directory_reveal(ctrl('o')).await.is_none(),
            "{case}"
        );
        assert_eq!(host.state.composer.text(), CMD);
        private(&host);
    }
    for case in [
        "buffered",
        "resized",
        "owner",
        "changed",
        "permission",
        "moved",
        "focus",
        "policy",
        "identity",
    ] {
        let (f, mut host) = fixture(&provider).await;
        reveal_review(&mut host).await;
        let folder = host.prepare_directory_reveal(ctrl('o')).await.unwrap();
        let mut size = ratatui::layout::Size::new(236, 24);
        match case {
            "resized" => size.width -= 1,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "changed" => host.state.composer.set_text("newer draft"),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            }),
            "moved" => destination(&host, "."),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "policy" => f.write_global_config("[permissions]\nread='deny'\n"),
            "identity" => {
                fs::rename(f.workspace.join(NAME), f.workspace.join("old")).unwrap();
                fs::create_dir(f.workspace.join(NAME)).unwrap();
            }
            _ => {}
        }
        host.finish_directory_reveal(folder, size, case == "buffered", |_, _, _| panic!("{case}"));
        assert_eq!(
            host.state.composer.text(),
            if case == "changed" {
                "newer draft"
            } else {
                CMD
            }
        );
        private(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn press(host: &mut Host, key: KeyEvent) -> Option<Uuid> {
    match host.state.handle_key(key, Instant::now()).as_slice() {
        [Effect::CopyDirectory(id)] => Some(*id),
        [] => None,
        other => panic!("unexpected effects: {other:?}"),
    }
}

async fn commit(host: &mut Host, key: KeyEvent, id: Uuid) -> Option<String> {
    let mut text = None;
    host.confirm_directory_copy(key, id, async |payload| {
        assert!(text.replace(payload.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    text
}

pub(super) fn draw(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    let mut text = String::new();
    for row in terminal.backend().buffer().content().chunks(width.into()) {
        let mut skip = 0usize;
        for cell in row {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            text.push_str(cell.symbol());
            skip = ratatui::text::Span::raw(cell.symbol())
                .width()
                .saturating_sub(1);
        }
        text.push('\n');
    }
    text
}

async fn open(host: &mut Host) {
    let start = Instant::now();
    assert_eq!(copy(host, CMD).await, None);
    assert!(
        host.state.displayed_directory_copy().is_some(),
        "directory review missing after {:?}, overlay installed = {}, draft intact = {}",
        start.elapsed(),
        matches!(host.state.overlay, Overlay::DirectoryCopy(_)),
        host.state.composer.text() == CMD
    );
    assert_eq!(host.state.composer.text(), CMD);
    assert!(!format!("{:?}", host.state.overlay).contains(NAME));
}

fn private(host: &Host) {
    assert!(!format!("{:?}", host.state.transcript).contains(NAME));
    assert!(host.state.composer.history().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(host.active_job.is_none());
}

#[tokio::test]
async fn absolute_directory_copy_requires_a_complete_visible_path_and_one_physical_confirmation() {
    let provider = MockAnthropic::start().await;
    let (f, mut host) = fixture(&provider).await;
    open(&mut host).await;
    assert!(host.awaiting_confirmation_frame());
    let path = host.runtime.workspace_root.join(NAME);
    assert_eq!(press(&mut host, confirm()), None);
    assert_eq!(press(&mut host, enter()), None);
    let small = draw(&mut host, 35, 20);
    assert!(host.awaiting_confirmation_frame());
    assert!(
        small.contains("Enlarge") && !small.contains(NAME),
        "{small}"
    );
    assert_eq!(press(&mut host, confirm()), None);
    let narrow = draw(&mut host, 38, 7);
    assert!(narrow.contains("Enlarge") && !narrow.contains(NAME));
    assert_eq!(press(&mut host, confirm()), None);
    let frame = draw(&mut host, 236, 24);
    assert!(!host.awaiting_confirmation_frame());
    for required in [
        "Copy working directory",
        "Absolute path",
        path.to_str().unwrap(),
        "Ctrl+Y Copy path",
        "Esc Cancel",
    ] {
        assert!(frame.contains(required), "{required}: {frame}");
    }
    assert!(!frame.contains("UNREAD_FILE"));
    assert_eq!(press(&mut host, enter()), None);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let mut key = confirm();
        key.kind = kind;
        assert_eq!(press(&mut host, key), None);
    }
    private(&host);
    let id = press(&mut host, confirm()).unwrap();
    assert_eq!(commit(&mut host, confirm(), Uuid::new_v4()).await, None);
    assert_eq!(
        commit(&mut host, confirm(), id).await.as_deref(),
        path.to_str()
    );
    assert_eq!(commit(&mut host, confirm(), id).await, None);
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    private(&host);
    assert_eq!(
        f.read_workspace_file(&format!("{NAME}/keep.txt")),
        "UNREAD_FILE"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn unreported_geometry_change_needs_a_new_path_review_before_confirmation() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&provider).await;
    open(&mut host).await;
    for (width, height) in [(108, 22), (109, 21), (31, 8)] {
        assert!(draw(&mut host, 108, 21).contains("Ctrl+Y Copy path"));
        let Overlay::DirectoryCopy(review) = &mut host.state.overlay else {
            panic!("missing directory preview")
        };
        review.check_screen(ratatui::layout::Size::new(width, height));
        // Returning to the old size without a repaint cannot restore the review.
        review.check_screen(ratatui::layout::Size::new(108, 21));
        assert!(host.awaiting_confirmation_frame());
        assert_eq!(press(&mut host, confirm()), None);
        assert_eq!(host.state.composer.text(), CMD);
    }
    assert!(draw(&mut host, 108, 21).contains("Ctrl+Y Copy path"));
    let Overlay::DirectoryCopy(review) = &mut host.state.overlay else {
        panic!("missing directory preview")
    };
    review.check_screen(ratatui::layout::Size::new(108, 21));
    let id = press(&mut host, confirm()).unwrap();
    assert_eq!(
        commit(&mut host, confirm(), id).await.as_deref(),
        host.runtime.workspace_root.join(NAME).to_str()
    );
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn unchanged_native_spelling_wraps_without_omitting_spaces_or_splitting_a_cluster() {
    let provider = MockAnthropic::start().await;
    let (f, mut host) = fixture(&provider).await;
    let long = format!("{NAME}/{}", "a b 界 e\u{301} ".repeat(9) + "end");
    fs::create_dir_all(f.workspace.join(&long)).unwrap();
    destination(&host, &long);
    open(&mut host).await;
    let path = crate::runtime::canonicalize_workspace(&f.workspace.join(&long)).unwrap();
    let expected = path.to_str().unwrap();
    let frame = draw(&mut host, 41, 27);
    for part in
        crate::tui::markdown::wrap_ranges(expected, 39, crate::tui::markdown::WrapMode::Hard)
    {
        assert!(frame.contains(&expected[part]), "{frame}");
    }
    let id = press(&mut host, confirm()).unwrap();
    assert_eq!(
        commit(&mut host, confirm(), id).await.as_deref(),
        Some(expected)
    );
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn cancellation_resize_duplicate_keys_and_paste_cannot_redeem_an_old_ticket() {
    let provider = MockAnthropic::start().await;
    for case in [
        "paste",
        "duplicate",
        "esc",
        "focus",
        "refocus",
        "resize",
        "repeat",
        "repaint",
        "replacement",
    ] {
        let (_f, mut host) = fixture(&provider).await;
        open(&mut host).await;
        draw(&mut host, 108, 21);
        let old = press(&mut host, confirm()).unwrap();
        let mut key = confirm();
        match case {
            "paste" => {
                host.handle_terminal_event(Event::Paste("\u{19}\r".into()))
                    .await;
            }
            "duplicate" => assert_eq!(press(&mut host, key), None),
            "esc" => host_key_plain(&mut host, KeyCode::Esc).await,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "refocus" => {
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(108, 21)).await;
            }
            "repeat" => key.kind = KeyEventKind::Repeat,
            "repaint" => {
                draw(&mut host, 98, 21);
            }
            _ => {
                host_key_plain(&mut host, KeyCode::Esc).await;
                host.state.composer.clear();
                open(&mut host).await;
                draw(&mut host, 108, 21);
                let new = press(&mut host, confirm()).unwrap();
                assert_ne!(old, new);
            }
        }
        assert_eq!(commit(&mut host, key, old).await, None, "{case}");
        assert_eq!(commit(&mut host, confirm(), old).await, None, "{case}");
        if matches!(case, "focus" | "esc") {
            assert!(host.state.overlay.is_none());
            assert!(!draw(&mut host, 108, 21).contains(NAME));
        }
        if matches!(case, "resize" | "paste" | "duplicate") {
            assert_eq!(press(&mut host, confirm()), None);
            let frame = draw(&mut host, 108, 21);
            assert!(frame.contains("Ctrl+Y"));
            assert_eq!(frame.contains("Paste ignored"), case == "paste");
        }
        assert_eq!(host.state.composer.text(), CMD);
        private(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn confirmation_checks_identity_access_credentials_chat_and_draft_again() {
    let provider = MockAnthropic::start().await;
    for case in [
        "moved",
        "renamed",
        "ignore",
        "denied",
        "secret",
        "owner",
        "agent",
        "busy",
        "workspace",
        "archived",
        "changed",
        "same",
        "permission",
    ] {
        let (f, mut host) = fixture(&provider).await;
        open(&mut host).await;
        draw(&mut host, 112, 23);
        let id = press(&mut host, confirm()).unwrap();
        match case {
            "moved" => destination(&host, "."),
            "renamed" => {
                fs::rename(f.workspace.join(NAME), f.workspace.join("moved")).unwrap();
                fs::create_dir_all(f.workspace.join(NAME)).unwrap();
            }
            "ignore" => f.write_workspace_file(".ignore", &format!("{NAME}/\n")),
            "denied" => f.write_global_config("[permissions]\nread='deny'\n"),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_KEY",
                        NAME,
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "agent" => host.state.active_agent = Some("new".into()),
            "busy" => host.state.busy = true,
            "workspace" => host.state.workspace_root = f.workspace.join("moved"),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "changed" => host.state.composer.set_text("my newer draft"),
            "same" => host.state.composer.set_text(CMD),
            _ => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            }),
        }
        assert_eq!(commit(&mut host, confirm(), id).await, None, "{case}");
        assert_eq!(
            host.state.composer.text(),
            if case == "changed" {
                "my newer draft"
            } else {
                CMD
            }
        );
        assert!(host.state.displayed_directory_copy().is_none());
        assert!(!format!("{:?}", host.state.transcript).contains(NAME));
        if case == "permission" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn command_text_synthetic_events_and_recalled_or_pasted_input_cannot_open_the_path() {
    let provider = MockAnthropic::start().await;
    for case in [
        "paste",
        "synthetic",
        "history",
        "repeat",
        "queue",
        "alias",
        "wrong-key",
        "selection",
    ] {
        let (f, mut host) = fixture(&provider).await;
        match case {
            "paste" => host.state.handle_paste(CMD),
            "synthetic" => host.state.composer.set_text(CMD),
            "history" => {
                host.state.composer.record_prompt(CMD);
                assert!(host.state.composer.history_prev());
            }
            "queue" => {
                host.state.followups.begin(host.session_id, 2, false);
                host.state.composer.set_text(CMD);
                host.state.queue_draft(host.session_id, 2);
                assert!(host.state.queued().is_none());
                host.state.followups.pause();
            }
            "alias" => {
                f.write_command("forward", "---\ndescription: generated\n---\n/copy dir");
                let mut generated = test_host(&f).await;
                generated.submit_initial("/forward now").await;
                assert!(
                    generated.state.displayed_directory_copy().is_none()
                        && generated.active_job.is_none()
                );
                assert!(provider.turn_requests().is_empty());
                continue;
            }
            _ => host_type(&mut host, CMD).await,
        }
        let target = effect(&mut host, enter()).unwrap();
        assert_eq!(target, CopyTarget::Directory);
        let mut key = enter();
        match case {
            "repeat" => key.kind = KeyEventKind::Repeat,
            "wrong-key" => key = confirm(),
            "selection" => host.state.composer.move_left(),
            _ => {}
        }
        assert!(deliver(&mut host, key, target).await.is_none());
        assert!(host.state.displayed_directory_copy().is_none(), "{case}");
        assert!(!draw(&mut host, 150, 22).contains(NAME), "{case}");
        assert_eq!(host.state.composer.text(), CMD);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn explicit_request_cannot_disclose_ignored_missing_concealed_or_protected_folders() {
    let provider = MockAnthropic::start().await;
    for case in [
        "hidden", "ignore", "absent", "secret", "disabled", "bidi", "deny",
    ] {
        let (f, mut host) = fixture(&provider).await;
        match case {
            "hidden" => {
                let dir = format!(".hidden/{NAME}");
                fs::create_dir_all(f.workspace.join(&dir)).unwrap();
                destination(&host, &dir);
            }
            "bidi" => {
                let dir = format!("no\u{202e}{NAME}");
                fs::create_dir_all(f.workspace.join(&dir)).unwrap();
                destination(&host, &dir);
            }
            "ignore" => f.write_workspace_file(".gitignore", &format!("{NAME}/\n")),
            "absent" => fs::rename(f.workspace.join(NAME), f.workspace.join("gone")).unwrap(),
            "secret" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_KEY",
                        NAME,
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "disabled" => host.state.cancelling = true,
            _ => f.write_global_config("[permissions]\nglob='deny'\n"),
        }
        assert!(copy(&mut host, CMD).await.is_none());
        assert!(host.state.displayed_directory_copy().is_none(), "{case}");
        assert!(!draw(&mut host, 188, 20).contains(NAME), "{case}");
        assert!(host.state.pending_permission.is_none());
        private(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn rejected_clipboard_write_keeps_the_command_without_echoing_an_error_path() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&provider).await;
    open(&mut host).await;
    draw(&mut host, 112, 21);
    let id = press(&mut host, confirm()).unwrap();
    let mut called = false;
    host.confirm_directory_copy(confirm(), id, async |payload| {
        assert!(payload.ends_with(NAME));
        called = true;
        Err(std::io::Error::other(payload.to_owned()))
    })
    .await;
    assert!(called);
    assert_eq!(host.state.composer.text(), CMD);
    assert!(host.state.overlay.is_none());
    assert_eq!(commit(&mut host, confirm(), id).await, None);
    assert!(draw(&mut host, 108, 19).contains("Clipboard unavailable."));
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn single_worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

// Hold the sole blocking thread. Virtual time spent here can only be
// scheduler wait, never work on the directory itself.
async fn occupy_worker() -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, blocked) = std::sync::mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let gate = tokio::task::spawn_blocking(move || {
        started.send(()).unwrap();
        let _ = blocked.recv();
    });
    ready.await.unwrap();
    (release, gate)
}

#[test]
fn temporary_metadata_queue_contention_keeps_directory_review_available() {
    single_worker().block_on(async {
        let provider = MockAnthropic::start().await;
        let (_f, mut host) = fixture(&provider).await;
        let (release, gate) = occupy_worker().await;
        tokio::time::pause();
        {
            let mut opening = std::pin::pin!(copy(&mut host, CMD));
            assert!(futures::poll!(opening.as_mut()).is_pending());
            tokio::time::advance(Duration::from_millis(350)).await;
            tokio::task::yield_now().await;
            assert!(
                futures::poll!(opening.as_mut()).is_pending(),
                "review expired before the metadata worker could start"
            );
            tokio::time::resume();
            release.send(()).unwrap();
            assert_eq!(opening.await, None);
        }
        gate.await.unwrap();
        assert!(host.state.displayed_directory_copy().is_some());
        assert_eq!(host.state.composer.text(), CMD);
        assert_eq!(press(&mut host, confirm()), None);
        let frame = draw(&mut host, 236, 24);
        assert!(frame.contains("Ctrl+Y Copy path") && frame.contains(NAME));
        let id = press(&mut host, confirm()).unwrap();
        assert_eq!(
            commit(&mut host, confirm(), id).await.as_deref(),
            host.runtime.workspace_root.join(NAME).to_str()
        );
        private(&host);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    });
}

#[test]
fn queued_directory_confirmation_expires_or_rechecks_changed_access_before_copy() {
    single_worker().block_on(async {
        let provider = MockAnthropic::start().await;
        for expire in [false, true] {
            let (f, mut host) = fixture(&provider).await;
            open(&mut host).await;
            assert!(draw(&mut host, 236, 24).contains(NAME));
            let ticket = press(&mut host, confirm()).unwrap();
            let (release, gate) = occupy_worker().await;
            tokio::time::pause();
            {
                let mut copying = std::pin::pin!(commit(&mut host, confirm(), ticket));
                assert!(futures::poll!(copying.as_mut()).is_pending());
                if expire {
                    tokio::time::advance(Duration::from_secs(1)).await;
                    tokio::task::yield_now().await;
                    assert_eq!(
                        futures::poll!(copying.as_mut()),
                        std::task::Poll::Ready(None)
                    );
                    tokio::time::resume();
                    release.send(()).unwrap();
                } else {
                    f.write_global_config("[permissions]\nglob='deny'\n");
                    tokio::time::advance(Duration::from_millis(350)).await;
                    assert!(futures::poll!(copying.as_mut()).is_pending());
                    tokio::time::resume();
                    release.send(()).unwrap();
                    assert_eq!(copying.await, None);
                }
            }
            gate.await.unwrap();
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), CMD);
            assert_eq!(commit(&mut host, confirm(), ticket).await, None);
            assert!(!draw(&mut host, 236, 24).contains(NAME));
            private(&host);
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    });
}

fn folder_cell(host: &mut Host) -> (u16, u16) {
    let frame = draw(host, 236, 24);
    let name = &host.state.workspace_name;
    frame
        .lines()
        .enumerate()
        .find_map(|(y, row)| {
            let (before, _) = row.split_once(name)?;
            Some((ratatui::text::Span::raw(before).width() as u16, y as u16))
        })
        .expect("workspace visible on status line")
}

#[tokio::test]
async fn workspace_label_opens_only_a_fresh_directory_review_and_preserves_the_draft() {
    use super::slash_pointer::{event, DOWN, UP};
    let provider = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&provider).await;
    host.state.view.mouse_capture = true;
    host.state.composer.set_text("keep this private draft");
    let point = folder_cell(&mut host);
    assert!(host.state.directory_pointer.is_some());
    assert!(!format!("{:?}", host.state.directory_pointer).contains(&host.state.workspace_name));
    assert!(host.handle_terminal_event(event(DOWN, point)).await);
    assert!(host.state.overlay.is_none());
    assert_eq!(folder_cell(&mut host), point);
    assert!(host.handle_terminal_event(event(UP, point)).await);
    assert!(host.state.displayed_directory_copy().is_some());
    assert!(host.state.composer.copy_intent.is_none());
    assert!(host.awaiting_confirmation_frame());
    assert!(press(&mut host, confirm()).is_none());
    let frame = draw(&mut host, 236, 24);
    assert!(frame.contains(NAME) && frame.contains("Ctrl+Y Copy path"));
    let id = press(&mut host, confirm()).unwrap();
    let expected = host.runtime.workspace_root.join(NAME);
    assert_eq!(
        commit(&mut host, confirm(), id).await.as_deref(),
        expected.to_str()
    );
    assert!(commit(&mut host, confirm(), id).await.is_none());
    assert_eq!(host.state.composer.text(), "keep this private draft");
    assert!(host.state.composer.copy_intent.is_none());
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn workspace_label_rejects_adjacent_cells_incomplete_paint_and_interrupted_clicks() {
    use super::slash_pointer::{click, event, DOWN, UP};
    use crossterm::event::{MouseButton, MouseEventKind};
    let provider = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&provider).await;
    host.state.view.mouse_capture = true;
    host.state.composer.set_text("private draft");
    let point = folder_cell(&mut host);
    for cell in [
        (point.0 - 1, point.1),
        (point.0 + host.state.workspace_name.len() as u16, point.1),
    ] {
        click(&mut host, cell).await;
        assert!(host.state.overlay.is_none());
        folder_cell(&mut host);
    }
    for interruption in 0..8 {
        let p = folder_cell(&mut host);
        assert!(host.handle_terminal_event(event(DOWN, p)).await);
        match interruption {
            0 => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), p))
                    .await;
            }
            1 => {
                host.handle_terminal_event(Event::Resize(189, 24)).await;
            }
            2 => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            3 => {
                host.state.composer.set_text("changed");
                host.state.composer.set_text("private draft");
            }
            4 => {
                host.state.transcript_epoch += 1;
            }
            5 => {
                draw(&mut host, 36, 24);
                assert!(host.state.directory_pointer.is_none());
            }
            6 => {
                host.state.clipboard_barrier = true;
            }
            _ => {
                host.state.view.mouse_capture = false;
            }
        }
        host.handle_terminal_event(event(UP, p)).await;
        assert!(host.state.overlay.is_none(), "{interruption}");
        host.state.view.mouse_capture = true;
    }
    host.state.workspace_name = "folder\u{202e}wrong".to_owned();
    let label = draw(&mut host, 236, 24);
    assert!(!label.contains('\u{202e}'));
    assert!(host.state.directory_pointer.is_none());
    assert_eq!(host.state.composer.text(), "private draft");
    private(&host);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
