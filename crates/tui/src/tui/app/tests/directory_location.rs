use super::*;
use std::fs;

const DIR: &str = "FOCUS_ACTIVE";
const ALLOW: &str = "[permissions]\nread='ask'\n";

fn change(host: &Host, dir: &str) {
    assert!(host
        .runtime
        .repository
        .set_manual_directory(host.session_id, &host.runtime.workspace_key, dir)
        .unwrap());
}

async fn setup(endpoint: &MockAnthropic) -> (TuiFixture, Host) {
    let f = TuiFixture::new(&endpoint.base_url);
    f.write_global_config(ALLOW);
    f.write_workspace_file(&format!("{DIR}/child/kept.txt"), "never read");
    let host = test_host(&f).await;
    change(&host, DIR);
    (f, host)
}
async fn status(host: &mut Host) {
    type_query(host, "/status").await;
    key(host, KeyCode::Enter).await;
}
async fn open(host: &mut Host, text: &str) {
    host.state.composer.set_text(text);
    host.state.refresh_completion_overlay();
    host.sync_file_search();
    finish(host).await;
}
fn no_history(host: &Host) {
    assert!(!format!("{:?}", host.state.transcript).contains(DIR));
    assert!(!format!("{:?}", host.state.file_menu).contains(DIR));
    assert!(!format!("{:?}", host.state.status_folder).contains(DIR));
    assert!(host.state.composer.history().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(host.state.pending_permission.is_none() && host.active_job.is_none());
}

#[tokio::test]
async fn typed_status_temporarily_shows_only_a_relative_location_without_history() {
    let endpoint = MockAnthropic::start().await;
    let (f, mut host) = setup(&endpoint).await;
    host.state.view.prompt_hints = false;
    status(&mut host).await;
    assert_eq!(host.state.status_location(), Some("./FOCUS_ACTIVE/"));
    assert!(host.state.status_deadline().is_some());
    let frame = draw(&mut host, 96, 24);
    assert!(
        frame.contains("Working directory · ./FOCUS_ACTIVE/   Esc dismiss"),
        "{frame}"
    );
    assert!(!frame.contains(f.workspace.to_str().unwrap()));
    assert!(draw(&mut host, 32, 20).contains("Cwd …OCUS_ACTIVE/"));
    no_history(&host);
    key(&mut host, KeyCode::Esc).await;
    assert!(!host.state.quit_armed && host.state.status_deadline().is_none());
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    status(&mut host).await;
    key(&mut host, KeyCode::Char('a')).await;
    assert!(host.state.status_location().is_none());
    assert_eq!(host.state.composer.text(), "a");
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn hidden_status_never_survives_a_user_session_or_surface_change() {
    let endpoint = MockAnthropic::start().await;
    let (_f, mut host) = setup(&endpoint).await;
    for event in [Event::FocusLost, Event::Resize(60, 30)] {
        status(&mut host).await;
        assert_eq!(host.state.status_location(), Some("./FOCUS_ACTIVE/"));
        host.handle_terminal_event(event).await;
        assert!(host.state.status_deadline().is_none());
        assert!(!draw(&mut host, 96, 24).contains(DIR));
    }
    status(&mut host).await;
    let session = host.session_id;
    host.state.session_id = Some(Uuid::new_v4());
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    host.state.session_id = Some(session);
    host.state.active_agent = Some("different".into());
    assert!(host.state.status_location().is_none());
    host.state.active_agent = None;
    host.new_session();
    assert_ne!(host.session_id, session);
    assert!(host.state.status_deadline().is_none());
    status(&mut host).await;
    assert_eq!(host.state.status_location(), Some("workspace root"));
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    key(&mut host, KeyCode::Esc).await;
    host.load_session(session).await;
    assert!(host.state.status_deadline().is_none());
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn aliases_pasted_commands_and_internal_status_events_do_not_request_a_location() {
    let endpoint = MockAnthropic::start().await;
    let (_f, mut host) = setup(&endpoint).await;
    submit_draft(&mut host, "/status").await;
    assert!(host.state.status_deadline().is_none());
    type_query(&mut host, "/usage").await;
    key(&mut host, KeyCode::Enter).await;
    assert!(host.state.status_deadline().is_none());
    host.handle_terminal_event(Event::Paste("/status".into()))
        .await;
    assert_eq!(host.state.composer.text(), "/status");
    key(&mut host, KeyCode::Enter).await;
    assert!(host.state.status_deadline().is_none());
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn cd_title_tracks_the_source_not_the_destination_even_when_changing_prefix() {
    let endpoint = MockAnthropic::start().await;
    let (f, mut host) = setup(&endpoint).await;
    f.write_workspace_file("different/leaf/a.txt", "never read");
    open(&mut host, "/cd ").await;
    assert_eq!(host.state.picker_location(), Some("./FOCUS_ACTIVE/"));
    assert_eq!(paths(&host), ["child/"]);
    let frame = draw(&mut host, 100, 28);
    assert!(frame.contains("from ./FOCUS_ACTIVE/"), "{frame}");
    assert!(!frame.contains(f.workspace.to_str().unwrap()));
    open(&mut host, "/cd ../different/").await;
    assert_eq!(paths(&host), ["../different/leaf/"]);
    let frame = draw(&mut host, 37, 24);
    assert!(frame.contains("/cd · from ./FOCUS_ACTIVE/"), "{frame}");
    let session = host.session_id;
    host.state.session_id = Some(Uuid::new_v4());
    assert_eq!(host.state.picker_location(), None);
    host.state.session_id = Some(session);
    key(&mut host, KeyCode::Esc).await;
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn moved_working_folders_ignore_tab_and_enter_even_if_the_same_paths_return() {
    let endpoint = MockAnthropic::start().await;
    for code in [KeyCode::Tab, KeyCode::Enter] {
        let (f, mut host) = setup(&endpoint).await;
        open(&mut host, "/cd ").await;
        draw(&mut host, 94, 25);
        key(&mut host, KeyCode::Down).await;
        assert_eq!(selected_path(&host), "child/");
        assert!(draw(&mut host, 94, 25).contains("from ./FOCUS_ACTIVE/"));
        fs::rename(f.workspace.join(DIR), f.workspace.join("moved")).unwrap();
        fs::create_dir_all(f.workspace.join(DIR).join("child")).unwrap();
        key(&mut host, code).await;
        assert_eq!(host.state.composer.text(), "/cd ");
        assert!(paths(&host).is_empty());
        assert_eq!(host.state.picker_location(), None);
        assert!(!draw(&mut host, 94, 25).contains(DIR));
        assert_eq!(f.read_workspace_file("moved/child/kept.txt"), "never read");
        no_history(&host);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn status_and_cd_do_not_reveal_hidden_missing_ignored_or_newly_denied_folders() {
    let endpoint = MockAnthropic::start().await;
    for condition in ["hidden", "missing", "ignored", "denied"] {
        let (f, mut host) = setup(&endpoint).await;
        match condition {
            "hidden" => {
                f.write_workspace_file(&format!(".hidden/{DIR}/child/a"), "never read");
                change(&host, &format!(".hidden/{DIR}"));
            }
            "missing" => fs::rename(f.workspace.join(DIR), f.workspace.join("moved")).unwrap(),
            "ignored" => f.write_workspace_file(".ignore", &format!("{DIR}/\n")),
            _ => f.write_global_config("[permissions]\nread='deny'\n"),
        }
        status(&mut host).await;
        assert_eq!(
            host.state.status_location(),
            Some("unavailable"),
            "{condition}"
        );
        assert!(!draw(&mut host, 96, 24).contains(DIR));
        key(&mut host, KeyCode::Esc).await;
        open(&mut host, "/cd ").await;
        assert_eq!(host.state.picker_location(), None, "{condition}");
        assert!(paths(&host).is_empty(), "{condition}");
        let frame = draw(&mut host, 96, 24);
        assert!(
            !frame.contains(DIR) && !frame.contains("child/"),
            "{condition}: {frame}"
        );
        no_history(&host);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn ignored_or_protected_paths_between_frames_cannot_be_filled_or_redisplayed() {
    let endpoint = MockAnthropic::start().await;
    for condition in ["ignore", "credential", "policy", "destination"] {
        let (f, mut host) = setup(&endpoint).await;
        open(&mut host, "/cd ").await;
        assert_eq!(selected_path(&host), "child/");
        assert!(draw(&mut host, 92, 24).contains("from ./FOCUS_ACTIVE/"));
        match condition {
            "ignore" => f.write_workspace_file(".gitignore", &format!("{DIR}/\n")),
            "credential" => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "EXTRA_KEY",
                        DIR,
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            "policy" => f.write_global_config("[permissions]\nglob='deny'\n"),
            _ => f.write_workspace_file(".ignore", &format!("{DIR}/child/\n")),
        }
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.composer.text(), "/cd ", "{condition}");
        assert!(paths(&host).is_empty(), "{condition}");
        assert!(!draw(&mut host, 92, 24).contains(DIR), "{condition}");
        host.state.composer.clear();
        host.state.close_overlay();
        status(&mut host).await;
        if condition == "destination" {
            assert_eq!(host.state.status_location(), Some("./FOCUS_ACTIVE/"));
        } else {
            assert_eq!(
                host.state.status_location(),
                Some("unavailable"),
                "{condition}"
            );
            assert!(!draw(&mut host, 92, 24).contains(DIR), "{condition}");
        }
        no_history(&host);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn native_hidden_attribute_applies_to_visible_names_and_all_ancestors() {
    let endpoint = MockAnthropic::start().await;
    let (f, mut host) = setup(&endpoint).await;
    let path = f.workspace.join(DIR);
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("/usr/bin/chflags")
        .arg("hidden")
        .arg(path)
        .status()
        .unwrap();
    #[cfg(windows)]
    let result = std::process::Command::new("attrib.exe")
        .arg("+h")
        .arg(path)
        .status()
        .unwrap();
    assert!(result.success());
    change(&host, "FOCUS_ACTIVE/child");
    status(&mut host).await;
    assert_eq!(host.state.status_location(), Some("unavailable"));
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    key(&mut host, KeyCode::Esc).await;
    change(&host, ".");
    open(&mut host, "/cd ").await;
    assert_eq!(host.state.picker_location(), Some("workspace root"));
    assert!(!paths(&host).contains(&"FOCUS_ACTIVE/"));
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn leaving_the_terminal_hides_the_picker_title_until_the_original_source_is_verified() {
    let endpoint = MockAnthropic::start().await;
    let (f, mut host) = setup(&endpoint).await;
    open(&mut host, "/cd ").await;
    for change in [false, true] {
        assert_eq!(host.state.picker_location(), Some("./FOCUS_ACTIVE/"));
        assert_eq!(paths(&host), ["child/"]);
        host.handle_terminal_event(Event::FocusLost).await;
        assert_eq!(host.state.picker_location(), None);
        assert!(!draw(&mut host, 96, 24).contains(DIR));
        if change {
            f.write_workspace_file(".gitignore", &format!("{DIR}/\n"));
        }
        host.handle_terminal_event(Event::FocusGained).await;
    }
    assert!(host.state.picker_location().is_none());
    assert!(paths(&host).is_empty());
    key(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/cd ");
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn late_directory_results_never_resurrect_the_title_while_the_terminal_is_unfocused() {
    let endpoint = MockAnthropic::start().await;
    let (_f, mut host) = setup(&endpoint).await;
    let pending = query(&mut host, "/cd ");
    let (_, access) = host.file_index.active().unwrap();
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(access.cancelled());
    host.file_results(pending, Some((vec!["FOCUS_ACTIVE/child/".into()], false)));
    host.prepare_file_search(true);
    assert!(host.file_index.active().is_none());
    assert!(host.state.picker_location().is_none());
    assert!(paths(&host).is_empty());
    assert!(!draw(&mut host, 96, 24).contains(DIR));
    host.handle_terminal_event(Event::FocusGained).await;
    assert_ne!(host.file_index.active().unwrap().0, pending);
    finish(&mut host).await;
    assert_eq!(host.state.picker_location(), Some("./FOCUS_ACTIVE/"));
    assert_eq!(paths(&host), ["child/"]);
    no_history(&host);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
