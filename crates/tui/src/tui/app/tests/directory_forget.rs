use super::*;
use std::fs;

const ALLOW: &str = "[permissions]\nread='allow'\n";

async fn fixture(endpoint: &MockAnthropic) -> (TuiFixture, Host) {
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config(ALLOW);
    for name in ["left/shared", "right/shared", "other"] {
        f.write_workspace_file(&format!("{name}/kept.txt"), "still here");
    }
    let mut host = test_host(&f).await;
    for path in ["left/shared", "../../right/shared", "--reset"] {
        submit_draft(&mut host, &format!("/cd {path}")).await;
        let message = finish_local_command(&mut host).await;
        assert!(!message.contains("denied"), "{message}");
    }
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(&paths(&host)[..2], ["right/shared/", "left/shared/"]);
    (f, host)
}

fn ctrl_d() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)
}

async fn press(host: &mut Host) {
    host.handle_terminal_event(Event::Key(ctrl_d())).await;
}

async fn arm(host: &mut Host) {
    let frame = draw(host, 106, 25);
    assert!(
        frame.contains("forget recent") && !frame.contains("Ctrl+D again"),
        "{frame}"
    );
    press(host).await;
    let confirmation = draw(host, 106, 25);
    assert!(confirmation.contains("Ctrl+D again"), "{confirmation}");
    assert!(
        confirmation.contains(" Ctrl+D again to forget suggestion "),
        "{confirmation}"
    );
    assert!(confirmation.contains(selected_path(host)), "{confirmation}");
}

#[tokio::test]
async fn forgets_only_the_recent_absolute_destination_and_preserves_disk_history_and_draft() {
    let endpoint = MockAnthropic::start().await;
    let (f, mut host) = fixture(&endpoint).await;
    let before = host.state.composer.history().to_owned();
    press(&mut host).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    press(&mut host).await;
    press(&mut host).await;
    assert_eq!(selected_path(&host), "right/shared/");
    let frame = draw(&mut host, 106, 25);
    assert!(
        frame.contains("Ctrl+D again") && frame.contains("right/shared/"),
        "{frame}"
    );
    let repeat = KeyEvent::new_with_kind(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    host.handle_terminal_event(Event::Key(repeat)).await;
    assert_eq!(selected_path(&host), "right/shared/");
    press(&mut host).await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "left/shared/");
    let frame = draw(&mut host, 106, 25);
    assert!(
        frame.contains("◆ /cd · Forgot the recent directory "),
        "{frame}"
    );
    key(&mut host, KeyCode::Down).await;
    assert!(!draw(&mut host, 106, 25).contains("Forgot the recent directory"));
    key(&mut host, KeyCode::Up).await;
    assert_eq!(selected_path(&host), "left/shared/");
    assert!(!paths(&host).contains(&"right/shared/"));
    assert!(paths(&host).contains(&"right/"));
    assert_eq!(host.state.composer.text(), "/cd ");
    assert_eq!(host.state.composer.history(), before);
    for item in ["left/shared/kept.txt", "right/shared/kept.txt"] {
        assert_eq!(f.read_workspace_file(item), "still here");
    }
    assert!(host.active_job.is_none() && host.state.pending_permission.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_changed_selection_tiny_frame_focus_loss_and_timeout_each_require_new_consent() {
    let endpoint = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&endpoint).await;
    arm(&mut host).await;
    key(&mut host, KeyCode::Down).await;
    assert_eq!(selected_path(&host), "left/shared/");
    press(&mut host).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    arm(&mut host).await;
    host.handle_terminal_event(Event::Resize(31, 9)).await;
    press(&mut host).await;
    let small = draw(&mut host, 31, 9);
    assert!(!small.contains("Ctrl+D again"));
    press(&mut host).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    arm(&mut host).await;
    host.handle_terminal_event(Event::FocusLost).await;
    host.handle_terminal_event(Event::FocusGained).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    arm(&mut host).await;
    let late = Instant::now() + Duration::from_secs(30);
    assert!(host.state.handle_key(ctrl_d(), late).is_empty());
    assert_eq!(&paths(&host)[..2], ["right/shared/", "left/shared/"]);
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/cd ");
    query(&mut host, "/cd ");
    finish(&mut host).await;
    arm(&mut host).await;
    key(&mut host, KeyCode::Down).await;
    key(&mut host, KeyCode::Up).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    assert_eq!(&paths(&host)[..2], ["right/shared/", "left/shared/"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn changed_ignores_permission_policy_owner_or_directory_identity_revoke_the_action() {
    let endpoint = MockAnthropic::start().await;
    for change in [
        "permission",
        "ignore",
        "cwd",
        "destination",
        "owner",
        "navigation",
        "unpainted",
    ] {
        let (f, mut host) = fixture(&endpoint).await;
        arm(&mut host).await;
        let effects = host.state.handle_key(ctrl_d(), Instant::now());
        assert!(
            matches!(effects.as_slice(), [Effect::ChooseWorkspaceFile(_)]),
            "{change}"
        );
        let root = host.runtime.workspace_key.clone();
        let moved = f.workspace.join("old-share");
        let selected = f.workspace.join("right/shared");
        let session = host.session_id;
        let ignored = f.workspace.join(".gitignore");
        match change {
            "permission" => f.write_global_config("[permissions]\nread='deny'\n"),
            "ignore" => fs::write(&ignored, "right/\n").unwrap(),
            "cwd" => assert!(host
                .runtime
                .repository
                .set_manual_directory(session, &root, "other")
                .unwrap()),
            "destination" => {
                fs::rename(&selected, &moved).unwrap();
                fs::create_dir(&selected).unwrap();
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "navigation" => host.state.move_overlay_selection(1),
            "unpainted" => {
                host.handle_terminal_event(Event::Resize(90, 24)).await;
            }
            _ => unreachable!(),
        }
        for effect in effects {
            host.execute_effect(effect).await;
        }
        match change {
            "permission" => f.write_global_config(ALLOW),
            "ignore" => fs::remove_file(&ignored).unwrap(),
            "cwd" => assert!(host
                .runtime
                .repository
                .set_manual_directory(session, &root, ".")
                .unwrap()),
            "destination" => {
                fs::remove_dir(&selected).unwrap();
                fs::rename(&moved, &selected).unwrap();
            }
            "owner" => host.state.session_id = Some(session),
            _ => {}
        }
        assert_eq!(host.state.composer.text(), "/cd ", "{change}");
        assert_eq!(f.read_workspace_file("right/shared/kept.txt"), "still here");
        query(&mut host, "/cd ");
        finish(&mut host).await;
        assert_eq!(
            &paths(&host)[..2],
            ["right/shared/", "left/shared/"],
            "{change}"
        );
        assert!(host.state.pending_permission.is_none() && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn identical_relative_names_in_another_workspace_cannot_receive_the_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let (source, mut first) = fixture(&endpoint).await;
    let (other, mut second) = fixture(&endpoint).await;
    arm(&mut first).await;
    arm(&mut second).await;
    let effects = first.state.handle_key(ctrl_d(), Instant::now());
    assert_eq!(effects.len(), 1);
    for effect in effects {
        second.execute_effect(effect).await;
    }
    assert_eq!(selected_path(&second), "right/shared/");
    assert_eq!(selected_path(&first), "right/shared/");
    press(&mut second).await;
    finish(&mut second).await;
    assert_eq!(selected_path(&second), "left/shared/");
    assert_eq!(selected_path(&first), "right/shared/");
    for f in [source, other] {
        assert_eq!(f.read_workspace_file("right/shared/kept.txt"), "still here");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn ordinary_children_remain_available_after_forgetting_and_ctrl_d_still_edits_other_drafts() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config(ALLOW);
    f.write_workspace_file("bare/file.txt", "original");
    let mut host = test_host(&f).await;
    for cmd in ["/cd bare", "/cd --reset"] {
        submit_draft(&mut host, cmd).await;
        finish_local_command(&mut host).await;
    }
    query(&mut host, "/cd ");
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "bare/");
    arm(&mut host).await;
    press(&mut host).await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "bare/");
    assert!(!draw(&mut host, 110, 24).contains("forget recent"));
    press(&mut host).await;
    assert!(!draw(&mut host, 110, 24).contains("Ctrl+D again"));
    assert_eq!(f.read_workspace_file("bare/file.txt"), "original");
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/cd bare/");
    key(&mut host, KeyCode::Esc).await;
    host.state.composer.set_text("abc");
    key(&mut host, KeyCode::Left).await;
    press(&mut host).await;
    assert_eq!(host.state.composer.text(), "ab");
    assert!(host.active_job.is_none() && endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn even_a_brief_permission_prompt_interruption_requires_a_fresh_frame() {
    let endpoint = MockAnthropic::start().await;
    let (_f, mut host) = fixture(&endpoint).await;
    arm(&mut host).await;
    let id = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id,
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "other.txt".into(),
        description: None,
    });
    assert!(host.state.file_menu.forget_deadline().is_none());
    host.state.apply_event(&AgentEvent::PermissionResolved {
        request_id: id,
        decision: PermissionDecision::Deny,
    });
    assert!(host.state.pending_permission.is_none());
    press(&mut host).await;
    assert!(!draw(&mut host, 106, 25).contains("Ctrl+D again"));
    assert_eq!(&paths(&host)[..2], ["right/shared/", "left/shared/"]);
    arm(&mut host).await;
    press(&mut host).await;
    finish(&mut host).await;
    assert_eq!(selected_path(&host), "left/shared/");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
