use super::*;
use crossterm::event::KeyEventKind;
use std::fs;

fn exposed(host: &Host) -> bool {
    host.runner
        .config()
        .tools
        .iter()
        .any(|tool| tool.name() == "session_control")
}

fn paint(host: &mut Host) -> String {
    super::fork_picker::draw(host, 80, 24)
}

async fn open(host: &mut Host) {
    submit_draft(host, "/handoffs").await;
    let screen = paint(host);
    assert!(screen.contains("Terminal handoffs"), "{screen}");
}

async fn confirm(host: &mut Host) {
    host_key_plain(host, KeyCode::Enter).await;
    let screen = paint(host);
    assert!(screen.contains("Ctrl+Y"), "{screen}");
}

async fn approve(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn reviewed_global_toml_changes_only_the_quoted_terminal_flag_and_reloads() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let before = concat!(
        "\u{feff}# α preserved\r\n",
        "session_control = true # desktop only\r\n",
        "\"terminal_session_control\" \t= false # keep this\r\n",
        "max_steps_per_turn = 17\r\n",
        "[private]\r\nterminal_session_control = false\r\n",
        "label = \"\"\"terminal_session_control = false\"\"\"\r\n"
    );
    f.write_global_config(before);
    let project = f.read_workspace_file("opencode.toml");
    let mut host = test_host(&f).await;
    assert!(!exposed(&host));
    open(&mut host).await;
    let screen = paint(&mut host);
    for text in [
        "all projects",
        "Desktop consent",
        "one-time approval",
        "model costs",
        "paid turn",
        "steer",
        "workers",
        "commands",
        "/reload",
    ] {
        assert!(screen.contains(text), "{screen}");
    }
    assert!(!format!("{:?}", host.state.overlay).contains("desktop only"));
    confirm(&mut host).await;
    approve(&mut host).await;
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        before.replacen("false", "true", 1),
        "{}",
        paint(&mut host)
    );
    assert_eq!(f.read_workspace_file("opencode.toml"), project);
    assert!(!exposed(&host));
    workspace_shortcut(&mut host, 'r').await;
    assert!(exposed(&host));
    open(&mut host).await;
    confirm(&mut host).await;
    approve(&mut host).await;
    assert_eq!(fs::read_to_string(&f.paths.global_config).unwrap(), before);
    workspace_shortcut(&mut host, 'r').await;
    assert!(!exposed(&host));
    assert!(host.runtime.loaded.config.session_control);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn handoffs_review_needs_two_painted_stages_and_a_fresh_confirmation() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/handoffs").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(super::fork_picker::draw(&mut host, 35, 8).contains("Resize"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(paint(&mut host).contains("Enter Review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert!(paint(&mut host).contains("Ctrl+Y"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste("y\r\n");
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    )))
    .await;
    host.handle_terminal_event(Event::Resize(80, 24)).await;
    approve(&mut host).await;
    assert!(paint(&mut host).contains("Enter Review"));
    assert!(!f.paths.global_config.exists());
    confirm(&mut host).await;
    host.execute_effect(Effect::SaveHandoffs(Uuid::new_v4()))
        .await;
    assert!(!f.paths.global_config.exists());
    let ticket = host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap();
    host.execute_effect(ticket.clone()).await;
    let expected = "terminal_session_control = true\n";
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        expected
    );
    host.execute_effect(ticket).await;
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        expected
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn only_explicit_full_terminal_chat_review_can_change_global_consent() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command(
        "HandOffs",
        "---\ndescription: injected\n---\nmalicious template",
    );
    f.write_global_config("\u{feff}# unchanged\r\nsession_control = false\r\n");
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|c| c.name.eq_ignore_ascii_case("handoffs"))
            .count(),
        1
    );
    host.submit_initial("/handoffs").await;
    assert!(host.state.overlay.is_none());
    submit_draft(&mut host, "/handoffs on").await;
    assert_eq!(host.state.composer.text(), "/handoffs on");
    assert!(host.state.displayed_handoffs().is_none());
    host.state.composer.clear();
    host.state.close_overlay();
    host.options.auto_approve = true;
    submit_draft(&mut host, "/handoffs").await;
    assert!(host.state.displayed_handoffs().is_none());
    host.options.auto_approve = false;
    host.options.mini_scrollback = true;
    submit_draft(&mut host, "/handoffs").await;
    assert!(host.state.displayed_handoffs().is_none());
    host.options.mini_scrollback = false;
    host.state.composer.set_text("unsent message");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("handoffs");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("Terminal handoffs"));
    confirm(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent message");
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        "\u{feff}# unchanged\r\nsession_control = false\r\n"
    );
    host.state.composer.clear();
    open(&mut host).await;
    confirm(&mut host).await;
    approve(&mut host).await;
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        "\u{feff}terminal_session_control = true\r\n# unchanged\r\nsession_control = false\r\n"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn project_can_veto_terminal_handoffs_but_never_grant_them() {
    let provider = MockAnthropic::start().await;
    for flag in ["terminal_session_control", "session_control"] {
        let f = TuiFixture::new(&provider.base_url);
        let original = f.read_workspace_file("opencode.toml");
        let project = format!("{flag}=false\n{original}");
        f.write_workspace_file("opencode.toml", &project);
        let mut host = test_host(&f).await;
        open(&mut host).await;
        assert!(paint(&mut host).contains("This project blocks"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!paint(&mut host).contains("Ctrl+Y"));
        approve(&mut host).await;
        assert!(!f.paths.global_config.exists());
        f.write_global_config("terminal_session_control=true\n");
        let mut host = test_host(&f).await;
        assert!(!exposed(&host));
        open(&mut host).await;
        assert!(paint(&mut host).contains("This project blocks"));
        confirm(&mut host).await;
        approve(&mut host).await;
        assert_eq!(
            fs::read_to_string(&f.paths.global_config).unwrap(),
            "terminal_session_control=false\n"
        );
        assert_eq!(f.read_workspace_file("opencode.toml"), project);
        f.write_workspace_file("opencode.toml", &format!("{flag}=true\n{original}"));
        let mut host = test_host(&f).await;
        assert!(!exposed(&host));
        open(&mut host).await;
        assert!(paint(&mut host).contains("Global setting · Off"));
    }
    provider.shutdown();
}

#[tokio::test]
async fn stale_project_global_owner_or_contended_settings_cannot_redeem_a_review() {
    use crate::tui::preference_store::StoreLock;
    let provider = MockAnthropic::start().await;
    for attempt in 0..5 {
        let f = TuiFixture::new(&provider.base_url);
        let before = "terminal_session_control = false\n";
        f.write_global_config(before);
        let mut host = test_host(&f).await;
        open(&mut host).await;
        confirm(&mut host).await;
        let mut expected = before;
        let _lock = if attempt == 0 {
            Some(
                StoreLock::acquire(&f.paths.global_config_dir.join(".tui-default-model.lock"))
                    .unwrap(),
            )
        } else {
            None
        };
        match attempt {
            1 => {
                expected = "# outside edit\nterminal_session_control = false\n";
                f.write_global_config(expected);
            }
            2 => f.write_workspace_file(
                "opencode.toml",
                &format!(
                    "# even a new comment\n{}",
                    f.read_workspace_file("opencode.toml")
                ),
            ),
            3 => {
                host.runtime
                    .repository
                    .update_session_title(host.session_id, "renamed elsewhere")
                    .unwrap();
            }
            4 => host.options.auto_approve = true,
            _ => {}
        }
        approve(&mut host).await;
        assert_eq!(
            fs::read_to_string(&f.paths.global_config).unwrap(),
            expected,
            "{attempt}"
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn invalid_or_out_of_scope_handoff_settings_are_read_only() {
    let provider = MockAnthropic::start().await;
    for attempt in 0..5 {
        let f = TuiFixture::new(&provider.base_url);
        let project = f.read_workspace_file("opencode.toml");
        f.write_global_config("# keep this\n");
        match attempt {
            0 => f.write_global_config("terminal_session_control='true'\n"),
            1 => f.write_workspace_file("opencode.toml", &format!("session_control=1\n{project}")),
            2 => fs::hard_link(&f.paths.global_config, f.workspace.join("copy.toml")).unwrap(),
            _ => {}
        }
        let mut host = test_host(&f).await;
        if attempt == 3 {
            let dir = host.runtime.workspace_root.join("opencode-rs");
            host.runtime.loaded.paths.global_config = dir.join("config.toml");
            host.runtime.loaded.paths.global_config_dir = dir;
        } else if attempt == 4 {
            host.runtime.loaded.paths.global_config = f.paths.global_config.with_extension("bak");
        }
        submit_draft(&mut host, "/handoffs").await;
        assert!(host.state.displayed_handoffs().is_none(), "{attempt}");
        assert!(provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn redirected_paths_never_receive_handoff_config_or_locks() {
    use std::os::unix::fs::symlink;
    let provider = MockAnthropic::start().await;
    for attempt in 0..3 {
        let f = TuiFixture::new(&provider.base_url);
        f.write_global_config("terminal_session_control=false\n");
        let mut host = test_host(&f).await;
        open(&mut host).await;
        confirm(&mut host).await;
        let target = match attempt {
            0 => &f.paths.global_config,
            1 => &f.paths.global_config_dir,
            _ => &f.paths.project_config,
        };
        let renamed = target.with_extension("redirected");
        fs::rename(target, &renamed).unwrap();
        symlink(&renamed, target).unwrap();
        approve(&mut host).await;
        assert!(fs::symlink_metadata(target).unwrap().is_symlink());
        assert!(!f
            .paths
            .global_config_dir
            .join(".tui-default-model.lock")
            .exists());
        assert_eq!(
            fs::read_to_string(&f.paths.global_config).unwrap(),
            "terminal_session_control=false\n"
        );
    }
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_or_hidden_chat_turns_block_handoffs_review_and_preserve_drafts() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("wait", "question", &question_args_one()),
        text_sse("done"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let first = host.session_id;
    submit_draft(&mut host, "ask a question").await;
    submit_draft(&mut host, "/handoffs").await;
    assert!(host.state.displayed_handoffs().is_none());
    assert_eq!(host.state.composer.text(), "/handoffs");
    host.state.composer.clear();
    super::live_turns::new_tab(&mut host).await;
    super::live_turns::wait_for_tab(&mut host, first, true).await;
    submit_draft(&mut host, "/handoffs").await;
    assert!(host.state.displayed_handoffs().is_none());
    assert_eq!(host.state.composer.text(), "/handoffs");
    assert!(!f.paths.global_config.exists());
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, first);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn a_stale_handoff_ticket_cannot_be_replayed_when_the_chat_becomes_idle() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    open(&mut host).await;
    confirm(&mut host).await;
    let ticket = host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap();
    host.state.busy = true;
    host.execute_effect(ticket.clone()).await;
    host.state.busy = false;
    host.execute_effect(ticket).await;
    assert!(host.state.overlay.is_none());
    assert!(!f.paths.global_config.exists());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_real_directory_aliases_preserve_the_reviewed_destination() {
    let provider = MockAnthropic::start().await;
    for existing in [false, true] {
        let mut f = TuiFixture::new(&provider.base_url);
        if existing {
            f.write_global_config("# preserved\nterminal_session_control=false\n");
        }
        let original = f.paths.global_config.clone();
        let alternate = f._root.path().join("CONFIG-HOME");
        if alternate.is_dir() {
            // Normal Windows drives allow different casing for this same directory.
            f.paths.global_config_dir = alternate.join("opencode-rs");
            f.paths.global_config = f.paths.global_config_dir.join("config.toml");
        } else {
            // Case-sensitive directories: the verbatim path is still an alias.
            let root = fs::canonicalize(f._root.path().join("config-home")).unwrap();
            f.paths.global_config_dir = root.join("opencode-rs");
            f.paths.global_config = f.paths.global_config_dir.join("config.toml");
        }
        let mut host = test_host(&f).await;
        open(&mut host).await;
        assert_eq!(original.exists(), existing);
        confirm(&mut host).await;
        approve(&mut host).await;
        let after = fs::read_to_string(&original).unwrap();
        assert_eq!(after.contains("# preserved"), existing);
        assert!(
            toml::from_str::<toml::Table>(&after).unwrap()["terminal_session_control"]
                .as_bool()
                .unwrap()
        );
        assert!(!exposed(&host));
        workspace_shortcut(&mut host, 'r').await;
        assert!(exposed(&host));
    }
    provider.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn junction_in_windows_profile_is_never_a_trusted_handoff_destination() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config("terminal_session_control=false\n");
    let mut host = test_host(&f).await;
    let link = f._root.path().join("redirect");
    // Junction creation inside this temp directory does not need the
    // developer-mode capability required for Windows symbolic links.
    let made = std::process::Command::new("cmd.exe")
        .current_dir(f._root.path())
        .args(["/d", "/c", "mklink", "/J", "redirect", "config-home"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let dir = link.join("opencode-rs");
    assert!(dir.join("config.toml").is_file());
    host.runtime.loaded.paths.global_config = dir.join("config.toml");
    host.runtime.loaded.paths.global_config_dir = dir.clone();
    submit_draft(&mut host, "/handoffs").await;
    assert!(host.state.displayed_handoffs().is_none());
    assert!(!dir.join(".tui-default-model.lock").exists());
    assert_eq!(
        fs::read_to_string(&f.paths.global_config).unwrap(),
        "terminal_session_control=false\n"
    );
    fs::remove_dir(link).unwrap();
    provider.shutdown();
}
