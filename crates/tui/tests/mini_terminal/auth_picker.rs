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

fn compact_picker(
    root: &Path,
    paths: &ConfigPaths,
    catalog: &str,
    args: &[&str],
) -> (Pty, WorkbenchScreen) {
    let file = root.join("catalog.toml");
    fs::write(&file, catalog).unwrap();
    let mut cmd = export_command(root, &paths.workspace_root, args);
    cmd.env("OPENCODE_RS_MODELS", file).env("NO_COLOR", "1");
    let pty = Pty::attach_with_size(cmd, false, geometry(14, 18));
    let screen = WorkbenchScreen {
        parser: vt100::Parser::new(14.try_into().unwrap(), 18.try_into().unwrap(), 0),
        parsed: 0,
    };
    (pty, screen)
}

#[test]
fn compact_login_wraps_moves_and_cancels_after_rejected_paste() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store.save_api_key("openai", KEY).unwrap();
    let before = store.load().unwrap();
    let (mut pty, mut screen) = compact_picker(root.path(), &paths, CATALOG, &["auth", "login"]);
    screen.wait(
        &mut pty,
        &[
            "Provider",
            ">   1. anthropic",
            "Type to filter",
            "↑↓ then Enter",
            "Esc cancels",
        ],
    );
    pty.send(b"\x1b[A");
    screen.wait(
        &mut pty,
        &[">   2. openai", "(saved)", "Enter selects", "Esc cancels"],
    );
    pty.send(b"\x1b[A");
    screen.wait(&mut pty, &[">   1. anthropic", "1 / 2"]);
    pty.send(b"\x1b[200~synthetic-paste\x1b[201~\r");
    screen.check(
        &mut pty,
        &["Filter rejected", "Ctrl+U resets", "Esc cancels"],
        &["Enter selects"],
    );
    pty.send(b"\x15zz\r");
    screen.check(
        &mut pty,
        &["No matches", "Ctrl+U clears"],
        &["Enter selects", "openai"],
    );
    pty.send(b"\x1b");
    wait_for_export_exit(&mut pty, 1);
    assert_eq!(store.load().unwrap(), before);
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("API key for provider"));
    private_output(&pty);
}

#[test]
fn compact_switch_needs_a_complete_visible_profile_and_keeps_hidden_rows_out() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    let work = "workspace-west-accounts";
    store
        .save_profile("openai", "synthetic-hidden", KEY)
        .unwrap();
    store
        .save_profile("openai", work, "synthetic-work")
        .unwrap();
    store
        .save_profile("openai", "current", "synthetic-current")
        .unwrap();
    store
        .save_profile("other", "other", "synthetic-hidden")
        .unwrap();
    let before = store.load().unwrap();
    let (mut pty, mut screen) = compact_picker(root.path(), &paths, CATALOG, &["auth", "switch"]);
    screen.wait(&mut pty, &["Saved provider", "1. openai", "Esc cancels"]);
    pty.send(b"ope\r");
    screen.wait(
        &mut pty,
        &["Profile", "1 / 2", "current", "(selected)", "Esc cancels"],
    );
    pty.send(b"synthetic-hidden\r");
    screen.check(
        &mut pty,
        &["No matches", "Ctrl+U clears"],
        &["Enter selects"],
    );
    pty.send(b"\x15\x1b[A");
    screen.wait(
        &mut pty,
        &["2 / 2", "workspace", "-west-accounts", "Enter selects"],
    );
    assert_eq!(store.load().unwrap(), before);
    pty.send(b"\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["openai"].active_profile(), work);
    assert_eq!(saved.providers["other"], before.providers["other"]);
    private_output(&pty);
}

#[test]
fn compact_login_refuses_a_clipped_name_and_discards_confirmation_during_resize() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let long = "a".repeat(121) + "-tail";
    let catalog = CATALOG.replace(r#"id = "anthropic""#, &format!(r#"id = "{long}""#));
    let (mut pty, mut screen) = compact_picker(root.path(), &paths, &catalog, &["login"]);
    screen.check(
        &mut pty,
        &["Provider", "Enlarge for name", "Esc cancels"],
        &["-tail", "Enter selects"],
    );
    pty.send(b"aa\r\x15\x1b[B");
    screen.wait(&mut pty, &[">   2. openai", "Enter selects"]);
    pty.send(b"\x1b[A");
    screen.check(&mut pty, &["1 / 2", "Enlarge for name"], &["Enter selects"]);
    // Change the geometry without a resize event. The next Enter was
    // queued against the old, incomplete screen and must be discarded.
    pty.set_geometry(14, 34);
    screen
        .parser
        .set_size(14.try_into().unwrap(), 34.try_into().unwrap());
    pty.send(b"\r");
    screen.wait(
        &mut pty,
        &["Choose a provider", "-tail", "Provider number or ID"],
    );
    pty.send(b"\x1b");
    wait_for_export_exit(&mut pty, 1);
    assert!(!paths.auth_file.exists());
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("API key for provider"));
    private_output(&pty);
}

#[test]
fn compact_login_does_not_enable_account_actions_on_a_narrow_screen() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let (mut pty, mut screen) = compact_picker(
        root.path(),
        &paths,
        CATALOG,
        &["login", "openai", "--answer", "profile=Personal"],
    );
    screen.check(
        &mut pty,
        &["Enlarge", "Esc cancels"],
        &["create", "replace"],
    );
    pty.send(b"1\r\x1b");
    wait_for_export_exit(&mut pty, 1);
    assert!(!paths.auth_file.exists());
    let output = String::from_utf8_lossy(&pty.bytes);
    assert!(!output.contains("API key for provider") && !output.contains("Personal"));
    private_output(&pty);
}

#[test]
fn unicode_account_filter_requires_explicit_choice_and_preserves_provider_identity() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    fs::write(
        &catalog,
        CATALOG
            .replace("id = \"openai\"", "id = \"Équipe\"")
            .replace("id = \"anthropic\"", "id = \"Équateur\""),
    )
    .unwrap();
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["login", "--method=key"],
    );
    cmd.env("OPENCODE_RS_MODELS", catalog)
        .env("TEST_CATALOG_KEY", "")
        .env("TEST_OTHER_KEY", "");
    let mut term = Pty::attach(cmd, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Équipe", "Équateur", "Provider number or ID"]);
    term.send("øøø".as_bytes());
    screen.check(
        &mut term,
        &["No providers found"],
        &["øøø", "Équipe", "Équateur"],
    );
    term.send(b"\r");
    screen.wait(&mut term, &["Try another search"]);
    term.send("\x15équ".as_bytes());
    screen.wait(&mut term, &["Ambiguous", "Équipe", "Équateur"]);
    term.send(b"\riPE");
    screen.check(
        &mut term,
        &["Équipe", "1 / 1"],
        &["Équateur", "API key for provider"],
    );
    term.send(b"\r");
    term.wait("API key for provider `Équipe`");
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 1);
    assert!(!paths.auth_file.exists());
    private_output(&term);
}

#[test]
fn account_visibility_masks_private_provider_and_keeps_the_effective_source() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    let hidden = "invisiblehill";
    fs::write(
        &catalog,
        CATALOG.replace("id = \"anthropic\"", &format!("id = \"{hidden}\"")),
    )
    .unwrap();
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["login", "--method=key"],
    );
    cmd.env("OPENCODE_RS_MODELS", catalog)
        .env("OPENAI_API_KEY", "  invisiblehill  ")
        .env("TEST_CATALOG_KEY", "")
        .env("TEST_OTHER_KEY", "");
    let mut term = Pty::attach(cmd, false);
    term.wait("openai");
    term.wait("Provider number or ID");
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 1);
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(!output.contains(hidden) && !output.contains("env active"));
    assert!(!paths.auth_file.exists());
    private_output(&term);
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

const META_BINDING: &str = r#"
[[providers]]
id = "meta"
kind = "openai_compat"
base_url = "http://127.0.0.1:9/v1"
api_key_env = "META_API_KEY"
"#;

#[test]
fn login_marks_saved_and_effective_env_bindings_without_changing_picker_order() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store.save_api_key("anthropic", KEY).unwrap();
    store.save_api_key("openai", "synthetic-stored").unwrap();
    let before = store.load().unwrap();
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, format!("{CATALOG}{META_BINDING}")).unwrap();
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["auth", "login", "--profile", "work"],
    );
    cmd.env("OPENCODE_RS_MODELS", catalog)
        .env("TEST_CATALOG_KEY", "synthetic-effective")
        .env("TEST_OTHER_KEY", "  ")
        .env("META_API_KEY", "  ")
        .env("META_MODEL_API_KEY", "synthetic-alias");
    let mut pty = Pty::attach(cmd, false);
    pty.wait("1. anthropic (saved)");
    pty.wait("2. meta (env active)");
    pty.wait("3. openai (saved + env)");
    pty.wait("Provider number or ID");
    pty.send(b"met\r");
    pty.wait("An environment key takes precedence.");
    pty.wait("The saved key will be a fallback.");
    pty.wait("API key for provider `meta`");
    assert_eq!(store.load().unwrap(), before);
    pty.send(b"synthetic-new-key\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = store.load().unwrap();
    assert_eq!(saved.providers["meta"].active_profile(), "work");
    assert_eq!(saved.providers["meta"].api_key, "synthetic-new-key");
    assert_eq!(saved.providers["openai"], before.providers["openai"]);
    assert_eq!(saved.providers["anthropic"], before.providers["anthropic"]);
    let text = String::from_utf8_lossy(&pty.bytes);
    for private in ["META_API_KEY", "META_MODEL_API_KEY", "TEST_OTHER_KEY"] {
        assert!(!text.contains(private));
    }
    private_output(&pty);
}

#[test]
fn explicit_key_prompt_warns_only_for_its_own_effective_binding_and_cancels_privately() {
    for (binding, value, warn) in [
        ("META_API_KEY", "  ", false),
        ("META_API_KEY", "synthetic-active", true),
        ("PRIVATE_PROXY_KEY", "  ", false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let catalog = root.path().join("catalog.toml");
        fs::write(&catalog, META_BINDING.replace("META_API_KEY", binding)).unwrap();
        let mut cmd = export_command(root.path(), &paths.workspace_root, &["auth", "set", "meta"]);
        cmd.env("OPENCODE_RS_MODELS", catalog).env(binding, value);
        if binding == "PRIVATE_PROXY_KEY" {
            cmd.env("META_MODEL_API_KEY", "synthetic-shadowed");
        }
        let mut pty = Pty::attach(cmd, false);
        pty.wait("API key for provider `meta`");
        let text = String::from_utf8_lossy(&pty.bytes);
        assert_eq!(text.contains("environment key takes precedence"), warn);
        assert!(!text.contains(binding) && !text.contains("META_MODEL_API_KEY"));
        pty.send(b"\x1b");
        wait_for_export_exit(&mut pty, 1);
        assert!(!paths.auth_file.exists());
        private_output(&pty);
    }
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
fn profile_picker_identifies_the_operation_and_provider_before_any_selection() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    for provider in ["openai", "anthropic"] {
        store.save_profile(provider, "Home", KEY).unwrap();
        store
            .save_profile(provider, "Work", "synthetic-work")
            .unwrap();
    }
    let before = fs::read(&paths.auth_file).unwrap();
    for (provider, other) in [("openai", "anthropic"), ("anthropic", "openai")] {
        for (title, args) in [
            ("Switch Profile", &["auth", "switch", provider][..]),
            ("Sign Out", &["auth", "logout", provider][..]),
            (
                "Replace Key",
                &["login", provider, "--answer", "action=replace"][..],
            ),
        ] {
            let mut term = launch(root.path(), &paths, args);
            let mut screen = WorkbenchScreen::new();
            let label = format!("Provider {provider}");
            screen.check(
                &mut term,
                &[
                    title,
                    &label,
                    "Work (selected)",
                    "2. Home",
                    "Choose a profile number",
                ],
                &[other],
            );
            term.send(b"\r");
            wait_for_export_exit(&mut term, 1);
            assert_eq!(fs::read(&paths.auth_file).unwrap(), before);
            let out = String::from_utf8_lossy(&term.bytes);
            assert!(out.contains("Cancelled."));
            assert!(!out.contains("Remove saved profile") && !out.contains("API key for provider"));
            assert!(!Pty::primary(&term.bytes).contains(&label));
            private_output(&term);
        }
    }
}

#[test]
fn profile_picker_keeps_the_action_when_the_provider_is_private_or_ambiguous() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, CATALOG).unwrap();
    let store = paths.auth_store();
    store.save_profile("elsewhere", "Old", "Pine").unwrap();
    store
        .save_profile("elsewhere", "New", "synthetic-new")
        .unwrap();
    store.save_profile("TWIN", "Home", KEY).unwrap();
    for id in [
        "MirrorPine",
        "MirrorBirch",
        "twin",
        "MCP: demo",
        "bad/route",
        "sk-private",
        "test\u{202e}hidden",
    ] {
        store.save_profile(id, "Home", KEY).unwrap();
        let before = fs::read(&paths.auth_file).unwrap();
        let mut cmd = export_command(root.path(), &paths.workspace_root, &["auth", "switch", id]);
        cmd.env("OPENCODE_RS_MODELS", &catalog)
            .env("UNLISTED_API_KEY", "Birch");
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.check(
            &mut term,
            &[
                "Switch Profile",
                "Home (selected)",
                "Choose a profile number",
            ],
            &["Provider ", id],
        );
        term.send(b"\x1b");
        wait_for_export_exit(&mut term, 1);
        assert_eq!(fs::read(&paths.auth_file).unwrap(), before);
        assert!(!String::from_utf8_lossy(&term.bytes).contains(id));
        private_output(&term);
    }
}

#[test]
fn compact_profile_picker_distinguishes_replacement_and_removal_without_partial_ids() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    for id in ["openai", "anthropic"] {
        store.save_profile(id, "Home", KEY).unwrap();
        store.save_profile(id, "Work", "synthetic-work").unwrap();
    }
    let before = store.load().unwrap();
    for (title, args, label) in [
        (
            "Replace Key",
            &["login", "openai", "--answer", "action=replace"][..],
            "Provider openai",
        ),
        (
            "Sign Out",
            &["auth", "logout", "anthropic"][..],
            "Esc cancels",
        ),
    ] {
        let (mut term, mut screen) = compact_picker(root.path(), &paths, CATALOG, args);
        screen.check(
            &mut term,
            &[title, label, "Work", "(selected)"],
            &["Provider ant"],
        );
        term.send(b"\x1b[B");
        screen.check(
            &mut term,
            &[title, label, "2. Home", "Enter selects"],
            &["Provider ant"],
        );
        term.send(b"\x1b");
        wait_for_export_exit(&mut term, 1);
        assert_eq!(store.load().unwrap(), before);
        private_output(&term);
    }
}

#[test]
fn profile_overrides_are_visible_before_selection_and_survive_filtering() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, format!("{CATALOG}{META_BINDING}")).unwrap();
    let store = paths.auth_store();
    for id in ["meta", "openai", "retired"] {
        store.save_profile(id, "Home", KEY).unwrap();
        store.save_profile(id, "Work", "synthetic-work").unwrap();
    }
    let before = fs::read(&paths.auth_file).unwrap();
    for (action, provider, title, overridden) in [
        ("switch", "meta", "Switch Profile", true),
        ("logout", "meta", "Sign Out", true),
        ("login", "meta", "Replace Key", true),
        ("switch", "openai", "Switch Profile", false),
        ("switch", "retired", "Switch Profile", false),
    ] {
        let mut args = vec!["auth", action, provider];
        if action == "login" {
            args.extend(["--answer", "action=replace"]);
        }
        let mut cmd = export_command(root.path(), &paths.workspace_root, &args);
        cmd.env("OPENCODE_RS_MODELS", &catalog)
            .env("META_API_KEY", " ")
            .env("META_MODEL_API_KEY", "synthetic-alias")
            .env("RETIRED_API_KEY", "synthetic-unlisted");
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        let label = format!("Provider {provider}");
        let mut visible = vec![title, &label, "Work (selected)"];
        let mut absent = vec!["META_API_KEY", "META_MODEL_API_KEY", "RETIRED_API_KEY"];
        if overridden {
            visible.push("Env key in use");
        } else {
            absent.push("Env key in use");
        }
        screen.check(&mut term, &visible, &absent);
        term.send(b"hom");
        visible[2] = "2. Home";
        visible.push("Filter");
        screen.check(&mut term, &visible, &absent);
        if action == "logout" {
            term.send(b"\r");
            term.wait("The environment key will remain in use.");
            term.wait("Remove saved profile Home for meta? [y/N]");
        }
        term.send(b"\x1b");
        wait_for_export_exit(&mut term, 1);
        assert_eq!(fs::read(&paths.auth_file).unwrap(), before);
        private_output(&term);
    }
}

#[test]
fn compact_profile_switch_warns_before_confirmation_and_receipts_keep_alias_priority() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, META_BINDING).unwrap();
    let store = paths.auth_store();
    for (primary, effective) in [
        ("synthetic-primary", "META_API_KEY"),
        (" ", "META_MODEL_API_KEY"),
    ] {
        store.save_profile("meta", "Home", KEY).unwrap();
        store
            .save_profile("meta", "Work", "synthetic-work")
            .unwrap();
        let mut cmd = export_command(
            root.path(),
            &paths.workspace_root,
            &["auth", "switch", "meta"],
        );
        cmd.env("OPENCODE_RS_MODELS", &catalog)
            .env("META_API_KEY", primary)
            .env("META_MODEL_API_KEY", "synthetic-alias");
        let mut term = Pty::attach_with_size(cmd, false, geometry(14, 18));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(14.try_into().unwrap(), 18.try_into().unwrap(), 0),
            parsed: 0,
        };
        for row in ["(selected)", "Enter selects"] {
            screen.check(
                &mut term,
                &["Switch Profile", "Provider meta", "Env key in use", row],
                &["META_"],
            );
            if row == "(selected)" {
                term.send(b"home");
            }
        }
        assert_eq!(
            store.load().unwrap().providers["meta"].active_profile(),
            "Work"
        );
        term.send(b"\r");
        wait_for_export_exit(&mut term, 0);
        assert_eq!(
            store.load().unwrap().providers["meta"].active_profile(),
            "Home"
        );
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(text.contains(&format!(
            "Environment variable {effective} still takes precedence."
        )));
        assert!(!Pty::primary(&term.bytes).contains("Env key in use"));
        private_output(&term);
    }
}

#[test]
fn single_profile_logout_warns_about_the_override_without_changing_confirmation() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store.save_profile("openai", "Home", KEY).unwrap();
    let before = store.load().unwrap();
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, CATALOG).unwrap();
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["auth", "logout", "openai"],
    );
    cmd.env("OPENCODE_RS_MODELS", catalog)
        .env("TEST_CATALOG_KEY", "synthetic-override");
    let mut term = Pty::attach(cmd, false);
    term.wait("The environment key will remain in use.");
    term.wait("Remove saved profile Home for openai? [y/N]");
    term.wait("Choice: No");
    term.send(b"\r");
    wait_for_export_exit(&mut term, 1);
    assert_eq!(store.load().unwrap(), before);
    private_output(&term);
}

#[test]
fn switch_profile_guards_hidden_invalid_choices_but_keeps_removal_available() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let source = r#"
[providers.openai]
active_profile = "Home"
api_key = "synthetic-\tbroken"
[providers.openai.inactive_profiles]
Away = "synthetic-\ninvalid"
Good = "synthetic-valid"
"#;
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, source).unwrap();
    let mut term = launch(root.path(), &paths, &["auth", "switch", "openai"]);
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut term,
        &["Switch Profile", "3. Good", "1 / 1"],
        &["Home", "Away", "(selected)"],
    );
    term.send(b"Away\r");
    screen.check(
        &mut term,
        &["No profiles found", "Try another search"],
        &["Away", "Home"],
    );
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    term.send(b"\x153");
    screen.wait(&mut term, &["3. Good", "Enter Choose"]);
    term.send(b"\r");
    wait_for_export_exit(&mut term, 0);
    private_output(&term);
    let store = paths.auth_store();
    let recovered = store.load().unwrap();
    assert_eq!(recovered.providers["openai"].active_profile(), "Good");
    let mut term = launch(root.path(), &paths, &["auth", "logout", "openai"]);
    term.wait("2. Away");
    term.wait("Choose a profile number");
    term.send(b"2\r");
    term.wait("Remove saved profile Away for openai? [y/N]");
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 1);
    assert_eq!(store.load().unwrap(), recovered);
    private_output(&term);
}

#[test]
fn switch_receipt_rechecks_saved_labels_after_the_picker_without_reverting_other_edits() {
    for case in [
        "stable",
        "unrelated",
        "was_private",
        "profile",
        "provider",
        "combined",
        "inactive",
        "variable",
        "unavailable",
        "target",
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store
            .save_profile("openai", "Work", "synthetic-work")
            .unwrap();
        store.save_profile("openai", "Home", KEY).unwrap();
        if case == "was_private" {
            store.save_profile("later", "Other", "openai").unwrap();
        }
        let catalog = root.path().join("catalog.toml");
        fs::write(&catalog, CATALOG).unwrap();
        let mut cmd = export_command(
            root.path(),
            &paths.workspace_root,
            &["auth", "switch", "openai"],
        );
        cmd.env("OPENCODE_RS_MODELS", &catalog);
        let overridden = matches!(case, "variable" | "unavailable");
        if overridden {
            cmd.env("TEST_CATALOG_KEY", "synthetic-env");
        }
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &["Switch Profile", "2. Work", "Choose a profile number"],
        );
        let oversized;
        let value = match case {
            "target" => {
                store
                    .save_profile("openai", "Home", "synthetic-changed")
                    .unwrap();
                None
            }
            "unrelated" | "was_private" => Some("synthetic-other"),
            "profile" => Some("Work"),
            "provider" => Some("openai"),
            "combined" => Some("Work for openai"),
            "inactive" => {
                store.save_profile("later", "Old", "Work").unwrap();
                Some("synthetic-new")
            }
            "variable" => Some("TEST_CATALOG_KEY"),
            "unavailable" => {
                oversized = "X".repeat(opencode_integrations::config::AuthStore::BACKUP_MAX_BYTES);
                Some(oversized.as_str())
            }
            _ => None,
        };
        if let Some(value) = value {
            store.save_profile("later", "Other", value).unwrap();
        }
        let edited = store.load().unwrap();
        assert_eq!(store.inspect().is_none(), case == "unavailable");
        term.send(b"2\r");
        wait_for_export_exit(&mut term, i32::from(case == "target"));
        let primary = Pty::primary(&term.bytes);
        let after = store.load().unwrap();
        assert_eq!(after.providers.get("later"), edited.providers.get("later"));
        if case == "target" {
            assert_eq!(after, edited);
            assert!(primary.contains("changed. Review it again."));
            assert!(!primary.contains("Selected"));
        } else {
            assert_eq!(after.providers["openai"].active_profile(), "Work");
            assert!(after.providers["openai"].api_key == "synthetic-work");
            if matches!(case, "stable" | "unrelated") {
                assert!(primary.contains("Selected Work for openai."), "{case}");
            } else {
                assert!(primary.contains("Selected a saved profile."), "{case}");
                assert!(!primary.contains("Work") && !primary.contains("openai"));
            }
            assert_eq!(primary.contains("still takes precedence."), overridden);
        }
        private_output(&term);
    }
}

#[test]
fn switch_provider_picker_keeps_original_numbers_and_recovers_from_bad_current_keys() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let source = r#"
[providers.anthropic]
api_key = "synthetic-\tbroken"
[providers.duplicate]
api_key = "synthetic-collision"
inactive_profiles = { default = "synthetic-shadow" }
[providers.hidden]
api_key = "synthetic-usable"
active_profile = "synthetic-working"
[providers.openai]
api_key = "synthetic-\nold"
active_profile = "Broken"
inactive_profiles = { Blank = " ", Work = "synthetic-working" }
[providers.padded]
api_key = "synthetic-safe"
[providers." padded"]
api_key = "synthetic-other"
[providers.toomany]
api_key = "synthetic-selected"
[providers.toomany.inactive_profiles]
"#;
    let mut source = source.to_owned();
    for index in 0..4096 {
        source.push_str(&format!("Case{index}='synthetic-saved'\n"));
    }
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, &source).unwrap();
    let store = paths.auth_store();
    let before = store.load().unwrap();
    let mut term = launch(root.path(), &paths, &["auth", "switch"]);
    let mut screen = WorkbenchScreen::new();
    let excluded = [
        "anthropic",
        "duplicate",
        "hidden",
        "padded",
        "toomany",
        "Work",
    ];
    screen.check(
        &mut term,
        &["5. openai", "1 / 1", "Provider number or ID"],
        &excluded,
    );
    term.send(b"anth\r");
    screen.check(
        &mut term,
        &["No providers found", "Try another search"],
        &excluded,
    );
    term.send(b"\x155");
    screen.wait(&mut term, &["5. openai", "Enter Choose"]);
    term.send(b"\r");
    screen.check(
        &mut term,
        &["Switch Profile", "3. Work", "1 / 1"],
        &["Blank", "Broken"],
    );
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    term.send(b"3\r");
    wait_for_export_exit(&mut term, 0);
    private_output(&term);
    let after = store.load().unwrap();
    assert_eq!(after.providers["openai"].active_profile(), "Work");
    for id in [
        "anthropic",
        "duplicate",
        "hidden",
        "padded",
        " padded",
        "toomany",
    ] {
        assert_eq!(after.providers[id], before.providers[id]);
    }
}

#[test]
fn switch_provider_picker_distinguishes_private_names_from_invalid_keys() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut term = launch(root.path(), &paths, &["auth", "switch"]);
    wait_for_export_exit(&mut term, 1);
    assert!(String::from_utf8_lossy(&term.bytes).contains("auth login"));
    assert!(!paths.auth_file.exists());

    let store = paths.auth_store();
    let malformed = "[providers.openai]\napi_key='synthetic-value'\nactive_profile='bad name'\n";
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, malformed).unwrap();
    let mut term = launch(root.path(), &paths, &["auth", "switch"]);
    wait_for_export_exit(&mut term, 1);
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(output.contains("No usable saved profiles") && output.contains("auth login"));
    assert!(!output.contains("bad name") && !output.contains("exact name"));
    private_output(&term);
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == malformed);
    fs::remove_file(&paths.auth_file).unwrap();

    store
        .save_profile("openai", "synthetic-private", "synthetic-private")
        .unwrap();
    let before = fs::read(&paths.auth_file).unwrap();
    for args in [&["auth", "switch"][..], &["auth", "switch", "openai"]] {
        let mut term = launch(root.path(), &paths, args);
        wait_for_export_exit(&mut term, 1);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(output.contains("No public names") && output.contains("exact name"));
        assert!(!output.contains("openai"));
        private_output(&term);
    }
    let mut term = launch(
        root.path(),
        &paths,
        &["auth", "switch", "openai", "synthetic-private"],
    );
    wait_for_export_exit(&mut term, 0);
    private_output(&term);
    assert!(fs::read(&paths.auth_file).unwrap() == before);
}

#[test]
fn switch_provider_picker_rejects_invalid_only_but_keeps_replacement_and_removal() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let source = "[providers.openai]\nactive_profile='Home'\napi_key=\"synthetic-\\tbad\"\n";
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, source).unwrap();
    for args in [&["auth", "switch"][..], &["auth", "switch", "openai"]] {
        let mut term = launch(root.path(), &paths, args);
        wait_for_export_exit(&mut term, 1);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(output.contains("No usable saved profiles") && output.contains("auth login"));
        assert!(!output.contains("Home") && !output.contains("openai"));
        assert!(!output.contains("exact name"));
        private_output(&term);
    }
    let mut term = launch(
        root.path(),
        &paths,
        &["auth", "login", "openai", "--answer", "action=replace"],
    );
    WorkbenchScreen::new().wait(&mut term, &["Replace Key", "1. Home"]);
    term.send(b"\x1b");
    wait_for_export_exit(&mut term, 1);
    private_output(&term);
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    let mut term = launch(root.path(), &paths, &["auth", "logout"]);
    term.wait("Provider number or ID");
    term.send(b"1\r");
    term.wait("Remove saved profile Home for openai? [y/N]");
    term.wait("Choice: No");
    term.send(b"y");
    term.wait("Choice: Yes");
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    term.send(b"\r");
    wait_for_export_exit(&mut term, 0);
    private_output(&term);
    assert!(paths.auth_store().load().unwrap().providers.is_empty());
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
fn narrow_account_lists_preserve_unicode_aliases_statuses_and_json_without_prompting() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let provider = format!("{} · workspace-east", "界e\u{301}".repeat(10));
    let profile = "East-Coast-Workspace-Reviewers";
    let file = root.path().join("catalog.toml");
    let long_binding = "LONG_ACCOUNT_VARIABLE_FROM_LOCAL_SETTINGS";
    fs::write(&file, format!("{META_BINDING}\n[[providers]]\nid='{provider}'\nkind='openai_compat'\nbase_url='http://127.0.0.1:9/v1'\napi_key_env='{long_binding}'\n")).unwrap();
    let store = paths.auth_store();
    store.save_profile("meta", "Earlier", KEY).unwrap();
    store
        .save_profile("meta", profile, "synthetic-override")
        .unwrap();
    store
        .save_profile(&provider, "Personal", "synthetic-saved")
        .unwrap();
    store
        .save_profile("legacy", "Previous", "synthetic-legacy")
        .unwrap();
    let before = fs::read(&paths.auth_file).unwrap();
    let command = |args: &[&str]| {
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", &file)
            .env("META_MODEL_API_KEY", "synthetic-alias");
        cmd
    };
    let terminal = |args: &[&str], width| {
        let mut pty = Pty::attach_at_width(command(args), false, width);
        wait_for_export_exit(&mut pty, 0);
        let text = String::from_utf8(pty.bytes.clone())
            .unwrap()
            .replace("\r\n", "\n");
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
        assert!(!text.contains("synthetic-") && !text.contains(KEY));
        text
    };
    let compact = |value: &str| value.split_whitespace().collect::<String>();
    for args in [&["auth", "list"][..], &["auth", "list", "--connected"]] {
        let plain = command(args).output().unwrap();
        assert!(plain.status.success() && plain.stderr.is_empty());
        assert_eq!(terminal(args, 300).as_bytes(), plain.stdout);
        for width in [0, 14, 18, 36, 60, 80] {
            let text = terminal(args, width);
            for row in text.lines() {
                assert!(
                    ratatui::text::Span::raw(row).width()
                        <= if width == 0 { 80 } else { usize::from(width) },
                    "{width}: {row:?}"
                );
                assert!(!row.trim_start().starts_with('\u{301}'));
            }
            let joined = compact(&text);
            for name in [
                &compact(&provider),
                profile,
                "Earlier",
                "Personal",
                "Previous",
                "META_MODEL_API_KEY",
            ] {
                assert!(joined.contains(name), "{width} {name}: {text}");
            }
            assert!(joined.find(profile) < joined.find("Earlier"));
            if args.contains(&"--connected") {
                for value in [
                    "selected,overridden",
                    "selected,unavailable",
                    "inactive",
                    "environment",
                    "active",
                ] {
                    assert!(joined.contains(value), "{width} {value}: {text}");
                }
            } else {
                for value in [
                    long_binding,
                    "META_API_KEY",
                    "Authfile:",
                    "auth.toml",
                    "opencode-rsauthset<provider>",
                    "opencode-rsauthremove<provider>",
                    "Environmentvariablesareuntouched.",
                ] {
                    assert!(joined.contains(value), "{width} {value}: {text}");
                }
            }
        }
        let args = [args, &["--json"]].concat();
        let json = command(&args).output().unwrap();
        assert!(json.status.success() && json.stderr.is_empty());
        let tty = terminal(&args, 14);
        assert_eq!(tty.as_bytes(), json.stdout);
        assert_eq!(tty.lines().count(), 1);
        assert!(serde_json::from_str::<serde_json::Value>(&tty).is_ok());
    }
    assert!(fs::read(&paths.auth_file).unwrap() == before);
}

#[test]
fn narrow_secret_lists_and_receipts_keep_names_scopes_timestamps_and_literal_paths() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let project = paths
        .workspace_root
        .join(format!("local · {}", "界e\u{301}".repeat(14)));
    fs::create_dir(&project).unwrap();
    let command = |args: &[&str]| {
        let mut cmd = export_command(root.path(), &project, args);
        cmd.env_remove("PICKER_TEST_API_KEY");
        cmd
    };
    let compact = |text: &str| text.split_whitespace().collect::<String>();
    let sample = "synthetic-write-only-value";
    let terminal = |args: &[&str], width| {
        let piped = args.contains(&"set");
        let mut term = Pty::attach_input(command(args), false, geometry(30, width), piped);
        if piped {
            term.child
                .stdin
                .take()
                .unwrap()
                .write_all(sample.as_bytes())
                .unwrap();
        }
        wait_for_export_exit(&mut term, 0);
        let text = String::from_utf8(term.bytes.clone())
            .unwrap()
            .replace("\r\n", "\n");
        assert!(!compact(&text).contains(sample));
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
        if !args.contains(&"--json") {
            let columns = if width == 0 { 80 } else { usize::from(width) };
            for row in text.lines() {
                assert!(
                    ratatui::text::Span::raw(row).width() <= columns,
                    "{width}: {row:?}"
                );
                assert!(!row.trim_start().starts_with('\u{301}'));
            }
        }
        text
    };
    let list = ["secrets", "list"];
    assert!(compact(&terminal(&list, 14)).contains("Noenvsecretsareconfigured"));
    assert!(!paths.secrets_file().exists());
    let name = format!("T2335_{}", "A".repeat(58));
    for (width, args, scope) in [
        (
            512,
            &["secrets", "set", "GLOBAL_TEST", "--global"][..],
            "global",
        ),
        (18, &["secrets", "set", name.as_str()][..], "project"),
    ] {
        let text = compact(&terminal(args, width));
        assert!(text.contains(&format!("Saved{scope}secret`{}`", args[2])));
        assert!(text.contains("UTC") && text.contains("secrets.json"));
        assert!(text.contains("local·界e\u{301}") && text.contains("write-only"));
    }
    let before = fs::read(paths.secrets_file()).unwrap();
    let plain = command(&list).output().unwrap();
    assert!(plain.status.success() && plain.stderr.is_empty());
    let plain = String::from_utf8(plain.stdout).unwrap();
    assert!(!plain.contains(sample));
    assert_eq!(plain.lines().count(), 5);
    assert!(plain.contains("GLOBAL  GLOBAL_TEST") && plain.contains(&format!("PROJECT {name}")));
    assert_eq!(plain.matches(" UTC").count(), 2);
    assert_eq!(terminal(&list, 512), plain);
    for width in [0, 14, 18, 36, 60, 80] {
        assert_eq!(compact(&terminal(&list, width)), compact(&plain));
    }
    let json = ["secrets", "list", "--json"];
    let pipe = command(&json).output().unwrap();
    assert!(pipe.status.success() && pipe.stderr.is_empty());
    let text = terminal(&json, 14);
    assert_eq!(text.as_bytes(), pipe.stdout);
    assert_eq!(text.lines().count(), 1);
    let data: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(data["global"][0]["name"], "GLOBAL_TEST");
    assert_eq!(data["project"][0]["name"], name);
    assert!(fs::read(paths.secrets_file()).unwrap() == before);
    let remove = ["secrets", "remove", &name];
    assert!(compact(&terminal(&remove, 18)).contains(&format!("Removedprojectsecret`{name}`from")));
    assert!(compact(&terminal(&remove, 14)).contains("nothingtoremove"));
    assert!(!paths.auth_file.exists() && !database_path(&paths).exists());
}

#[test]
fn empty_account_lists_fit_a_small_terminal_and_create_no_accounts() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, "providers = []\nmodels = []\n").unwrap();
    for (args, expected) in [
        (
            &["auth", "list"][..],
            "No providers found in the model catalog.",
        ),
        (
            &["auth", "list", "--connected"],
            "No authenticated providers.",
        ),
    ] {
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", &catalog);
        let mut pty = Pty::attach_at_width(cmd, false, 18);
        wait_for_export_exit(&mut pty, 0);
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(text
            .lines()
            .all(|row| ratatui::text::Span::raw(row).width() <= 18));
        assert!(text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .starts_with(expected));
        assert!(!paths.auth_file.exists());
    }
}

#[test]
fn account_pickers_hide_shadowed_environment_values_and_malformed_profiles_before_search() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("catalog.toml");
    let extra = CATALOG
        .replace("id = \"openai\"", "id = \"synthetic-effective\"")
        .replace("id = \"anthropic\"", "id = \"synthetic-shadowed\"");
    fs::write(&catalog, format!("{CATALOG}{META_BINDING}{extra}")).unwrap();
    let before = r#"
[providers.openai]
api_key = "synthetic-active"
active_profile = "Visible"
[providers.openai.inactive_profiles]
synthetic-effective = "synthetic-one"
synthetic-shadowed = "synthetic-two"
"bad profile" = "synthetic-three"
Empty = "  "
[providers.synthetic-effective]
api_key = "synthetic-four"
[providers.synthetic-shadowed]
api_key = "synthetic-five"
"#;
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, before).unwrap();
    for args in [
        &["auth", "login", "--answer", "action=replace"][..],
        &["auth", "switch"],
        &["auth", "logout"],
    ] {
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", &catalog)
            .env("META_API_KEY", "synthetic-effective")
            .env("META_MODEL_API_KEY", " synthetic-shadowed ");
        let mut pty = Pty::attach(cmd, false);
        pty.wait("Provider number or ID");
        pty.send(b"synthetic-\r");
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut pty, &["No providers found", "Try another search"]);
        pty.send(b"\x15openai\r");
        screen.wait(&mut pty, &["Visible (selected)", "Choose a profile number"]);
        pty.send(b"synthetic-\r");
        screen.wait(&mut pty, &["No profiles found", "Try another search"]);
        pty.send(b"\x1b");
        wait_for_export_exit(&mut pty, 1);
        let text = String::from_utf8_lossy(&pty.bytes);
        for hidden in [
            "bad profile",
            "Empty",
            "API key for provider",
            "Remove saved profile",
        ] {
            assert!(!text.contains(hidden));
        }
        private_output(&pty);
        assert!(fs::read_to_string(&paths.auth_file).unwrap() == before);
    }
}

#[test]
fn logout_never_asks_for_confirmation_with_an_unreviewable_single_profile() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let store = paths.auth_store();
    store
        .save_profile("openai", "synthetic-private", KEY)
        .unwrap();
    let before = store.load().unwrap();
    let catalog = root.path().join("catalog.toml");
    fs::write(&catalog, CATALOG).unwrap();
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["auth", "logout", "openai"],
    );
    cmd.env("OPENCODE_RS_MODELS", catalog)
        .env("TEST_OTHER_KEY", "synthetic-private");
    let mut pty = Pty::attach(cmd, false);
    wait_for_export_exit(&mut pty, 1);
    let text = String::from_utf8_lossy(&pty.bytes);
    assert!(text.contains("Cannot display connections"));
    assert!(!text.contains("Remove saved profile"));
    assert_eq!(store.load().unwrap(), before);
    private_output(&pty);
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
fn guided_profile_login_requires_a_deliberate_action_and_hidden_new_name() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut pty = launch(root.path(), &paths, &["auth", "login", "--method=profile"]);
    pty.wait("Provider number or ID");
    pty.send(b"ope\r");
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut pty,
        &[
            "Choose a profile action",
            "1. create (new profile)",
            "Action number or name",
            "Esc cancels",
        ],
        &["replace", "API key for provider"],
    );
    pty.send(b"replace");
    screen.check(&mut pty, &["No actions found"], &["API key for provider"]);
    pty.send(b"\x15create\r");
    pty.wait("New profile name");
    pty.send(b"\r");
    pty.wait("Profile name required");
    pty.wait("New profile name");
    pty.send(b"LocalEast\r");
    pty.wait("API key for provider");
    assert!(!paths.auth_file.exists());
    pty.send(b"synthetic-east\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = paths.auth_store().load().unwrap();
    assert_eq!(saved.providers.len(), 1);
    assert_eq!(saved.providers["openai"].active_profile(), "LocalEast");
    assert!(saved.providers["openai"].api_key == "synthetic-east");
    let text = String::from_utf8_lossy(&pty.bytes);
    assert!(text.contains("Saved API key for the reviewed profile."));
    assert!(!text.contains("LocalEast"));
    private_output(&pty);
}

#[test]
fn guided_profile_login_offers_only_unambiguous_public_replacement_targets() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let source = r#"
[providers.openai]
api_key = "synthetic-active"
active_profile = "West"
[providers.openai.inactive_profiles]
west = "synthetic-twin"
Empty = "   "
Padded = "synthetic-padded"
" padded" = "synthetic-neighbor"
Lake = "synthetic-excluded"
[providers.other]
api_key = "Lake"
"#;
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, source).unwrap();
    let args = ["login", "openai", "--method", "profile"];
    let mut pty = launch(root.path(), &paths, &args);
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut pty,
        &["1. create", "Action number or name"],
        &["replace"],
    );
    pty.send(b"\r");
    wait_for_export_exit(&mut pty, 1);
    assert!(String::from_utf8_lossy(&pty.bytes).contains("Cancelled."));
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    private_output(&pty);

    let eligible = source.replace("Empty =", "Public = 'synthetic-before'\nEmpty =");
    fs::write(&paths.auth_file, &eligible).unwrap();
    let mut pty = launch(root.path(), &paths, &args);
    pty.wait("2. replace (saved profile)");
    pty.wait("Action number or name");
    pty.send(b"\x1b[B\r");
    let mut screen = WorkbenchScreen::new();
    screen.check(
        &mut pty,
        &["1. Public", "Choose a profile number", "1 / 1"],
        &["(selected)", "Lake", "West", "west", "Padded", "Empty"],
    );
    pty.send(b"1\r");
    pty.wait("API key for provider");
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == eligible);
    pty.send(b"synthetic-new\r");
    wait_for_export_exit(&mut pty, 0);
    let saved = paths.auth_store().load().unwrap();
    assert_eq!(saved.providers["openai"].active_profile(), "Public");
    assert!(saved.providers["openai"].api_key == "synthetic-new");
    assert!(saved.providers["other"].api_key == "Lake");
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("Lake"));
    private_output(&pty);
}

#[test]
fn guided_profile_login_rejects_oversized_choices_without_showing_actions_or_names() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut source =
        "[providers.openai]\napi_key = 'synthetic-active'\n[providers.openai.inactive_profiles]\n"
            .to_owned();
    for index in 0..4096 {
        source.push_str(&format!("Case{index}='synthetic-saved'\n"));
    }
    fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
    fs::write(&paths.auth_file, &source).unwrap();
    let mut pty = launch(
        root.path(),
        &paths,
        &["login", "openai", "--method=profile"],
    );
    wait_for_export_exit(&mut pty, 1);
    let text = String::from_utf8_lossy(&pty.bytes);
    assert!(text.contains("Too many saved profiles"));
    for hidden in [
        "Case0",
        "Action number",
        "Choose a profile number",
        "API key for provider",
    ] {
        assert!(!text.contains(hidden));
    }
    assert!(fs::read_to_string(&paths.auth_file).unwrap() == source);
    private_output(&pty);
}

#[test]
fn guided_profile_login_stops_on_stale_menus_and_cancelled_or_unavailable_input() {
    let args = ["login", "openai", "--method=profile"];
    for stage in [
        "route", "provider", "hidden", "name", "choice", "key", "output",
    ] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "West", KEY).unwrap();
        let mut pty = if stage == "output" {
            let cmd = export_command(root.path(), &paths.workspace_root, &args);
            Pty::attach(cmd, true)
        } else {
            launch(root.path(), &paths, &args)
        };
        if stage != "output" {
            pty.wait("Action number or name");
        }
        match stage {
            "route" => fs::write(
                root.path().join("catalog.toml"),
                CATALOG.replace(":9/v1", ":8/v1"),
            )
            .unwrap(),
            "provider" => store
                .save_profile("openai", "New", "synthetic-current")
                .unwrap(),
            "hidden" => store.save_api_key("other", "West").unwrap(),
            _ => {}
        }
        let before = fs::read(&paths.auth_file).unwrap();
        if stage == "name" {
            pty.send(b"1\r");
            pty.wait("New profile name");
            pty.send(b"LocalEast\x1b");
        } else if stage != "output" {
            pty.send(b"2\r");
            if matches!(stage, "choice" | "key") {
                pty.wait("Choose a profile number");
                if stage == "key" {
                    pty.send(b"1\r");
                    pty.wait("API key for provider");
                    pty.send(b"synthetic-draft");
                }
                pty.send(b"\x1b");
            }
        }
        wait_for_export_exit(&mut pty, 1);
        let text = String::from_utf8_lossy(&pty.bytes);
        if matches!(stage, "route" | "provider" | "hidden") {
            assert!(
                text.contains("changed") && !text.contains("West"),
                "{stage}"
            );
        }
        if stage == "output" {
            assert!(text.contains("in a terminal") && !text.contains("Action number"));
        }
        assert!(!text.contains("LocalEast"));
        assert_eq!(text.contains("API key for provider"), stage == "key");
        assert!(fs::read(&paths.auth_file).unwrap() == before);
        private_output(&pty);
    }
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
fn login_profile_label_stays_private_when_another_provider_changes_during_review() {
    for step in ["label", "answer", "explicit", "separate"] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let store = paths.auth_store();
        store.save_profile("openai", "home", KEY).unwrap();
        let args = if step == "explicit" {
            &["login", "openai", "--profile", "TeamLake"][..]
        } else {
            &["auth", "login", "openai", "--answer", "action=create"]
        };
        let mut pty = launch(root.path(), &paths, args);
        if step != "explicit" {
            pty.wait("New profile name");
            if step != "label" {
                pty.send(b"TeamLake\r");
            }
        }
        if step != "label" {
            pty.wait("API key for provider");
        }
        let distinct = step == "separate";
        store
            .save_profile("other", "first", if distinct { "Forest" } else { "Lake" })
            .unwrap();
        store
            .save_profile("other", "second", "synthetic-other")
            .unwrap();
        let before = fs::read(&paths.auth_file).unwrap();
        if step == "label" {
            pty.send(b"TeamLake\r");
        } else {
            pty.send(b"synthetic-submitted\r");
        }
        wait_for_export_exit(&mut pty, if distinct { 0 } else { 1 });
        let text = String::from_utf8_lossy(&pty.bytes);
        assert_eq!(text.contains("API key for provider"), step != "label");
        assert_eq!(text.contains("public profile name"), !distinct);
        assert!(!text.contains("Lake") && !text.contains("Forest"));
        assert!(!text.contains("auth.toml"));
        private_output(&pty);
        if distinct {
            let saved = store.load().unwrap();
            assert_eq!(saved.providers["openai"].active_profile(), "TeamLake");
            assert_eq!(saved.providers["other"].active_profile(), "second");
        } else {
            assert!(fs::read(&paths.auth_file).unwrap() == before);
        }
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

#[test]
fn environment_only_providers_explain_readiness_before_selection_and_never_open_a_key_prompt() {
    for present in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let catalog = root.path().join("catalog.toml");
        fs::write(
            &catalog,
            CATALOG.replace(
                "api_key_env = \"TEST_CATALOG_KEY\"",
                "api_key_env = \"TEST_CATALOG_KEY\"\nenv_only = true",
            ),
        )
        .unwrap();
        let store = paths.auth_store();
        store.save_api_key("openai", KEY).unwrap();
        let before = fs::read(&paths.auth_file).unwrap();
        let mut command = export_command(root.path(), &paths.workspace_root, &["auth", "login"]);
        command
            .env("OPENCODE_RS_MODELS", &catalog)
            .env(
                "TEST_CATALOG_KEY",
                if present { "synthetic-effective" } else { "  " },
            )
            .env_remove("TEST_OTHER_KEY");
        let mut pty = Pty::attach(command, false);
        pty.wait(if present {
            "openai (env only, active)"
        } else {
            "openai (env only, missing)"
        });
        pty.wait("Provider number or ID");
        pty.send(b"openai\r");
        wait_for_export_exit(&mut pty, if present { 0 } else { 1 });
        let text = String::from_utf8_lossy(&pty.bytes);
        assert!(
            text.contains(if present {
                "An environment key is set."
            } else {
                "environment credentials only"
            }),
            "{text}"
        );
        assert!(!text.contains("API key for provider"));
        private_output(&pty);
        assert_eq!(fs::read(&paths.auth_file).unwrap(), before);
    }
}

#[test]
fn oversized_hidden_key_never_saves_a_prefix_or_changes_the_selected_profile() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    paths
        .auth_store()
        .save_api_key("openai", "synthetic-original")
        .unwrap();
    let mut term = launch(root.path(), &paths, &["auth", "login", "openai"]);
    term.wait("API key for provider `openai`");
    let key = format!("synthetic-{}\r", "x".repeat(16384));
    for block in key.as_bytes().chunks(512) {
        term.send(block);
    }
    wait_for_export_exit(&mut term, 1);
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(output.contains("exceeds 16384 bytes"));
    assert!(!output.contains("xxxxxxxx"));
    private_output(&term);
    assert!(paths.auth_store().load().unwrap().providers["openai"].api_key == "synthetic-original");
}
