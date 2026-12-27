use super::*;

const CATALOG: &str = r#"
[[providers]]
id = "openai"
kind = "openai_compat"
base_url = "http://127.0.0.1:9/v1"
api_key_env = "TEST_CATALOG_KEY"

[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:9"
api_key_env = "TEST_OTHER_KEY"
"#;

fn launch(root: &Path, paths: &ConfigPaths, args: &[&str]) -> Pty {
    let catalog = root.join("catalog.toml");
    fs::write(&catalog, CATALOG).unwrap();
    let mut cmd = export_command(root, &paths.workspace_root, args);
    cmd.env("OPENCODE_RS_MODELS", catalog);
    Pty::attach(cmd, false)
}

fn private_output(pty: &Pty) {
    let text = String::from_utf8_lossy(&pty.bytes);
    for hidden in [KEY, "synthetic-", "127.0.0.1", "TEST_CATALOG_KEY"] {
        assert!(!text.contains(hidden));
    }
    let primary = Pty::primary(&pty.bytes);
    assert!(!primary.contains("Provider number") && !primary.contains("Choose a profile number"));
}

#[test]
fn login_picker_resizes_rejects_empty_results_and_restores_on_escape_or_interrupt() {
    for cancel in [b"\x1b", b"\x03"] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let mut pty = launch(root.path(), &paths, &["auth", "login"]);
        pty.wait("1. anthropic");
        pty.wait("2. openai");
        pty.wait("Provider number or ID");
        pty.wait("\x1b[?25l");
        // Ensure the first event read has installed the resize handler.
        pty.send(b"\x15");
        pty.wait("\x1b[?25l");
        pty.resize(6, 24);
        pty.wait("Enlarge");
        pty.wait("\x1b[?25l");
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(17.try_into().unwrap(), 45.try_into().unwrap(), 0),
            parsed: pty.mark,
        };
        pty.resize(17, 45);
        screen.wait(&mut pty, &["Provider number or ID"]);
        pty.send(b"zzzz\r");
        screen.wait(&mut pty, &["No providers found", "Try another search"]);
        pty.send(cancel);
        wait_for_export_exit(&mut pty, 1);
        assert!(!paths.auth_file.exists());
        assert!(!String::from_utf8_lossy(&pty.bytes).contains("API key for provider"));
        private_output(&pty);
    }
}

#[test]
fn login_picker_search_accepts_only_the_selected_provider_and_retries_blank_secret_privately() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store.save_api_key("openai", KEY).unwrap();
    let mut pty = launch(root.path(), &paths, &["login", "--profile", "work"]);
    pty.wait("openai (saved)");
    pty.wait("Provider number or ID");
    pty.send(b"pen\r");
    pty.wait("API key for provider `openai`");
    pty.send(b"\r");
    pty.wait("API key required");
    pty.wait("API key for provider `openai`");
    assert_eq!(
        store.load().unwrap().providers["openai"].profile_names(),
        ["default"]
    );
    pty.send(b"synthetic-login\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = store.load().unwrap();
    assert_eq!(saved.providers.len(), 1);
    assert_eq!(
        saved.providers["openai"].profile_names(),
        ["work", "default"]
    );
    assert!(saved.providers["openai"].api_key == "synthetic-login");
    private_output(&pty);
}

#[test]
fn login_ignores_a_stale_selection_or_changed_route_during_private_key_entry() {
    for case in [
        "catalog",
        "account",
        "late_catalog",
        "late_account",
        "cancel",
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        let mut pty = launch(root.path(), &paths, &["login", "--profile", "work"]);
        pty.wait("Provider number or ID");
        let late = case.starts_with("late") || case == "cancel";
        if late {
            pty.send(b"\x1b[B\r");
            pty.wait("API key for provider `openai`");
        }
        if case.ends_with("catalog") {
            fs::write(
                root.path().join("catalog.toml"),
                CATALOG.replace(":9/v1", ":8/v1"),
            )
            .unwrap();
        } else if case.ends_with("account") {
            store.save_profile("openai", "work", KEY).unwrap();
        }
        let before = store.load().unwrap();
        if case == "cancel" {
            pty.send(b"\x1b");
        } else if late {
            pty.send(b"synthetic-replacement\r");
        } else {
            pty.send(b"2\r");
        }
        wait_for_export_exit(&mut pty, 1);
        assert_eq!(store.load().unwrap(), before);
        let text = String::from_utf8_lossy(&pty.bytes);
        if case != "cancel" {
            assert!(text.contains("changed. Review it again."), "{case}");
        }
        assert_eq!(text.contains("API key for provider"), late);
        private_output(&pty);
    }
}

#[test]
fn switch_and_logout_filter_both_menus_and_keep_numbered_choices_stable() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store.save_profile("github", "Personal", KEY).unwrap();
    store
        .save_profile("github", "Work", "synthetic-work")
        .unwrap();
    store
        .save_profile("other", "secondary", "synthetic-other")
        .unwrap();
    let mut pty = launch(root.path(), &paths, &["auth", "switch"]);
    pty.wait("Provider number or ID");
    pty.send(b"git\r");
    pty.wait("Work (selected)");
    pty.wait("Choose a profile number");
    pty.send(b"per\r");
    wait_for_export_exit(&mut pty, 0);
    assert_eq!(
        store.load().unwrap().providers["github"].active_profile(),
        "Personal"
    );
    private_output(&pty);

    let mut pty = launch(root.path(), &paths, &["auth", "logout"]);
    pty.wait("Provider number or ID");
    pty.send(b"1\r");
    pty.wait("Personal (selected)");
    pty.wait("Choose a profile number");
    pty.send(b"\x1b[B\r");
    pty.wait("Remove saved profile Work for github? [y/N]");
    pty.send(b"yes\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["github"].profile_names(), ["Personal"]);
    assert!(saved.providers["other"].api_key == "synthetic-other");
    private_output(&pty);
}

#[test]
fn account_selection_rechecks_folded_identity_and_config_before_commit() {
    for case in ["competing_login", "competing_switch", "logout_route"] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "first", KEY).unwrap();
        store
            .save_profile("openai", "current", "synthetic-current")
            .unwrap();
        let args = match case {
            "competing_login" => &["login", "OpenAI"][..],
            "competing_switch" => &["auth", "switch", "OpenAI"][..],
            _ => &["auth", "logout", "openai"][..],
        };
        let mut pty = launch(root.path(), &paths, args);
        if case == "competing_login" {
            pty.wait("API key for provider `openai`");
        } else {
            pty.wait("Choose a profile number");
        }
        if case == "logout_route" {
            pty.send(b"2\r");
            pty.wait("Remove saved profile first for openai? [y/N]");
            fs::write(
                root.path().join("catalog.toml"),
                CATALOG.replace(":9/v1", ":8/v1"),
            )
            .unwrap();
        } else {
            store
                .save_profile("OpenAI", "first", "synthetic-new")
                .unwrap();
        }
        let before = store.load().unwrap();
        pty.send(match case {
            "competing_login" => b"synthetic-late\r",
            "competing_switch" => b"2\r",
            _ => b"yes\r",
        });
        wait_for_export_exit(&mut pty, 1);
        assert_eq!(before, store.load().unwrap());
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(text.contains("changed. Review it again.") || text.contains("Ambiguous saved"));
        private_output(&pty);
    }
}

#[test]
fn profile_search_never_shows_or_selects_a_name_containing_another_saved_key() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store
        .save_profile("openai", "synthetic-hidden", KEY)
        .unwrap();
    store
        .save_profile("openai", "current", "synthetic-current")
        .unwrap();
    store
        .save_profile("other", "local", "synthetic-hidden")
        .unwrap();
    store
        .save_profile("other", "selected", "synthetic-safe")
        .unwrap();
    let before = store.load().unwrap();
    let mut pty = launch(root.path(), &paths, &["auth", "switch", "openai"]);
    pty.wait("current (selected)");
    pty.wait("Choose a profile number");
    pty.send(b"synthetic-hidden\r");
    WorkbenchScreen::new().wait(&mut pty, &["No profiles found", "Try another search"]);
    pty.send(b"\x1b");
    wait_for_export_exit(&mut pty, 1);
    assert_eq!(store.load().unwrap(), before);
    private_output(&pty);
}

#[test]
fn login_answers_prompt_only_for_missing_fields_and_never_echo_typed_labels_or_keys() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store
        .save_profile("openai", "synthetic-hidden", KEY)
        .unwrap();
    store
        .save_profile("other", "Work", "synthetic-hidden")
        .unwrap();
    store
        .save_profile("openai", "Personal", "synthetic-old")
        .unwrap();

    let mut pty = launch(
        root.path(),
        &paths,
        &["login", "openai", "--answer", "profile=Team"],
    );
    pty.wait("Action number or name");
    pty.send(b"1\r");
    pty.wait("API key for provider");
    pty.send(b"synthetic-team\r");
    wait_for_export_exit(&mut pty, 0);
    assert_eq!(
        store.load().unwrap().providers["openai"].active_profile(),
        "Team"
    );
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("Team"));
    private_output(&pty);

    let mut pty = launch(
        root.path(),
        &paths,
        &["auth", "login", "openai", "--answer", "action=create"],
    );
    pty.wait("New profile name");
    pty.send(b"\r");
    pty.wait("Profile name required");
    pty.wait("New profile name");
    pty.send(b"AnotherTeam\r");
    pty.wait("API key for provider");
    pty.send(b"synthetic-extra\r");
    wait_for_export_exit(&mut pty, 0);
    assert_eq!(
        store.load().unwrap().providers["openai"].active_profile(),
        "AnotherTeam"
    );
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("AnotherTeam"));
    private_output(&pty);

    let mut pty = launch(
        root.path(),
        &paths,
        &["login", "openai", "--answer", "action=replace"],
    );
    pty.wait("Choose a profile number");
    pty.send(b"per\r");
    pty.wait("API key for provider");
    pty.send(b"synthetic-new\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["openai"].active_profile(), "Personal");
    assert!(saved.providers["openai"].api_key == "synthetic-new");
    assert_eq!(saved.providers["openai"].profile_names().len(), 4);
    private_output(&pty);
}

#[test]
fn login_answers_cancel_and_reject_overlong_profile_input_without_prompting_for_a_key() {
    for (answer, prompt, input) in [
        ("profile=Team", "Action number or name", b"\x1b".to_vec()),
        ("action=create", "New profile name", b"\x03".to_vec()),
        (
            "action=create",
            "New profile name",
            b"SecretLabel\r".to_vec(),
        ),
        (
            "action=create",
            "New profile name",
            format!("{}\r", "x".repeat(65)).into_bytes(),
        ),
        (
            "action=replace",
            "Choose a profile number",
            b"\x1b".to_vec(),
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_api_key("openai", KEY).unwrap();
        let before = store.load().unwrap();
        let mut pty = launch(
            root.path(),
            &paths,
            &["login", "openai", "--answer", answer],
        );
        pty.wait(prompt);
        pty.send(&input);
        wait_for_export_exit(&mut pty, 1);
        assert_eq!(store.load().unwrap(), before);
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(!text.contains("API key for provider") && !text.contains("xxxx"));
        assert!(!text.contains("SecretLabel"));
        if input == b"SecretLabel\r" {
            assert!(text.contains("public profile name"));
        }
        private_output(&pty);
    }
}

#[test]
fn login_answers_recheck_before_secret_entry_and_after_the_key_for_an_absent_provider() {
    for case in ["catalog", "account", "late_catalog", "late_account"] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        let mut pty = launch(
            root.path(),
            &paths,
            &["login", "openai", "--answer", "action=create"],
        );
        pty.wait("New profile name");
        let late = case.starts_with("late");
        if late {
            pty.send(b"PrivateLabel\r");
            pty.wait("API key for provider");
        }
        if case.ends_with("catalog") {
            fs::write(
                root.path().join("catalog.toml"),
                CATALOG.replace(":9/v1", ":8/v1"),
            )
            .unwrap();
        } else {
            store.save_profile("openai", "other", KEY).unwrap();
        }
        let before = store.load().unwrap();
        pty.send(if late {
            b"synthetic-late\r"
        } else {
            b"PrivateLabel\r"
        });
        wait_for_export_exit(&mut pty, 1);
        assert_eq!(store.load().unwrap(), before);
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(text.contains("changed. Review it again."), "{case}");
        assert_eq!(text.contains("API key for provider"), late);
        assert!(!text.contains("PrivateLabel"));
        private_output(&pty);
    }
}

#[test]
fn login_answers_never_recreate_a_removed_account_or_rotate_a_new_selection() {
    for removed in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "PrivateLabel", KEY).unwrap();
        let form = if removed {
            &[
                "--answer",
                "action=replace",
                "--answer",
                "profile=PrivateLabel",
            ][..]
        } else {
            &["--answer", "action=current"]
        };
        let mut pty = launch(
            root.path(),
            &paths,
            &[&["auth", "login", "openai"][..], form].concat(),
        );
        pty.wait("API key for provider");
        if removed {
            assert!(store.remove_api_key("openai").unwrap());
        } else {
            store
                .save_profile("openai", "OtherTeam", "synthetic-other")
                .unwrap();
        }
        let before = store.load().unwrap();
        pty.send(b"synthetic-late\r");
        wait_for_export_exit(&mut pty, 1);
        assert_eq!(store.load().unwrap(), before);
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(text.contains("changed. Review it again."));
        assert!(!text.contains("PrivateLabel") && !text.contains("OtherTeam"));
        private_output(&pty);
    }
}

#[test]
fn logout_waits_for_a_separate_enter_and_honors_visible_arrow_choices() {
    for action in [
        "default",
        "left",
        "right",
        "escape",
        "backspace",
        "interrupt",
        "eof",
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "personal", KEY).unwrap();
        let before = store.load().unwrap();
        let mut term = launch(root.path(), &paths, &["auth", "logout", "openai"]);
        term.wait("Remove saved profile personal for openai? [y/N]");
        term.wait("Left No · Right Yes · Enter confirm · Esc cancel");
        term.wait("Choice: No");
        assert_ne!(flags(&term.slave), term.initial);
        if action != "default" {
            term.send(if matches!(action, "left" | "right") {
                b"\x1b[C"
            } else {
                b"y"
            });
            term.wait("Choice: Yes");
            assert!(term.child.try_wait().unwrap().is_none());
            assert_eq!(store.load().unwrap(), before);
        }
        match action {
            "escape" => term.send(b"\x1b"),
            "interrupt" => term.send(b"\x03"),
            "eof" => term.send(b"\x04"),
            "left" | "backspace" => {
                term.send(if action == "left" { b"\x1b[D" } else { b"\x7f" });
                term.wait("Choice: No");
                term.send(b"\r");
            }
            _ => term.send(b"\r"),
        }
        let approved = action == "right";
        wait_for_export_exit(&mut term, i32::from(!approved));
        let out = String::from_utf8_lossy(&term.bytes);
        assert_eq!(out.matches("\x1b[?2004h").count(), 1);
        assert_eq!(out.matches("\x1b[?2004l").count(), 1);
        assert_eq!(out.contains("Removed saved profile"), approved);
        if approved {
            assert!(!store.load().unwrap().providers.contains_key("openai"));
        } else {
            assert!(out.contains("Cancelled."));
            assert_eq!(store.load().unwrap(), before);
        }
        private_output(&term);
    }
}

#[test]
fn logout_rejects_queued_pasted_incomplete_or_malformed_answers_without_echo() {
    for input in [
        &b"2\ryes\r"[..],
        b"\x1b[200~yes\rsynthetic-paste\x1b[201~",
        b"yes-synthetic-accident\r",
        b"ye\r",
        b"yy\r",
        b"yes\ryes\r",
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "first", KEY).unwrap();
        store
            .save_profile("openai", "other", "synthetic-other")
            .unwrap();
        let before = store.load().unwrap();
        let mut term = launch(root.path(), &paths, &["auth", "logout", "openai"]);
        term.wait("Choose a profile number");
        if !input.starts_with(b"2") {
            term.send(b"2\r");
            term.wait("Remove saved profile first for openai? [y/N]");
        }
        term.send(input);
        wait_for_export_exit(&mut term, 1);
        let out = String::from_utf8_lossy(&term.bytes);
        assert!(out.contains("Cancelled."));
        assert!(!out.contains("Removed saved profile"));
        assert_eq!(store.load().unwrap(), before);
        private_output(&term);
    }
}

#[test]
fn private_login_edits_unicode_at_the_cursor_without_echo_or_cursor_output() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    let mut term = launch(root.path(), &paths, &["login", "openai"]);
    term.wait("API key for provider `openai`: ");
    let start = term.mark;
    assert_ne!(flags(&term.slave), term.initial);
    // Clear a draft, insert a prefix, edit around the crab, then replace
    // the final letter. There must be no per-key output, including masks.
    term.send(
        "discard\x15K🦀cd\x1b[Hsynthetic-\x1b[F\x1b[D\x1b[Dβ\x1b[3~\x1b[C!\x7f\x1b[D\x0b東京\r"
            .as_bytes(),
    );
    wait_for_export_exit(&mut term, 0);
    assert!(term.bytes[start..].starts_with(b"\r\nSaved API key for provider"));
    private_output(&term);
    let saved = store.load().unwrap();
    assert!(saved.providers["openai"].api_key == "synthetic-K🦀β東京");
    let mut cancelled = launch(root.path(), &paths, &["login", "openai"]);
    cancelled.wait("API key for provider `openai`: ");
    cancelled.send("synthetic-秘密\x1b[D\x04".as_bytes());
    wait_for_export_exit(&mut cancelled, 1);
    private_output(&cancelled);
    assert_eq!(store.load().unwrap(), saved);
}

#[test]
fn hidden_settings_accept_the_exact_byte_limit_and_drain_excess_without_replacing_it() {
    use opencode_integrations::env_secrets::{EnvSecretStore, MAX_ENV_SECRET_VALUE_BYTES};
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = EnvSecretStore::from_paths(&paths);
    let name = "LOCAL_FIXTURE_VALUE";
    let exact = "🦀".repeat(MAX_ENV_SECRET_VALUE_BYTES / 4);
    for excess in [false, true] {
        let mut term = launch(root.path(), &paths, &["secrets", "set", name]);
        term.wait("scope, input hidden): ");
        let start = term.mark;
        term.send(exact.as_bytes());
        if excess {
            // Leave part of the value on the right while crossing the byte cap.
            term.send(b"\x1b[Dextra\x15synthetic-replacement");
        }
        term.send(b"\r");
        wait_for_export_exit(&mut term, i32::from(excess));
        let out = std::str::from_utf8(&term.bytes[start..]).unwrap();
        assert!(!out.contains(['🦀', '*', '\x1b']) && !out.contains("synthetic-"));
        if excess {
            assert!(out.contains("Input was too long."));
        } else {
            assert!(out.starts_with("\r\nSaved "));
        }
        assert!(store.resolve(&paths.workspace_root).unwrap()[name] == exact);
    }
}
