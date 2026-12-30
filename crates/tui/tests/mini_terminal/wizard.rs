use super::*;

#[test]
fn wizard_rechecks_the_repaired_project_field_before_an_empty_session_listing() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &[
            "session",
            "list",
            "--json",
            "--project",
            "current",
            "--wizard",
        ],
    );
    let mut term = Pty::attach_with_size(command, true, geometry(12, 42));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(12.try_into().unwrap(), 42.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.wait(&mut term, &["F10 Review"]);
    term.send(b"\x1b[21~");
    screen.check(
        &mut term,
        &["› --project", "requires --format opencode", "F10 Review"],
        &["Run this command", "Y Run"],
    );
    assert!(!database_path(&paths).exists());
    term.send(b"\x7f");
    screen.check(
        &mut term,
        &["› --project", "F10 Review"],
        &["requires --format", "\"current\""],
    );
    term.send(b"\x12");
    screen.check(
        &mut term,
        &["Run this command", "Y Run", "--json"],
        &["--project", "F10 Review"],
    );
    term.send(b"y");
    let output = finish_export(&mut term, 0);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!([])
    );
    assert!(!database_path(&paths).exists());
    assert!(!root.path().join("state").exists());
}

#[test]
fn wizard_invalid_launch_options_can_be_corrected_or_cancelled_without_starting() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["mini", "--agent", "plan", "--mode", "build", "--wizard"],
            "mode",
            "--agent plan is read-only",
        ),
        (
            &[
                "session", "new", "--agent", "plan", "--mode", "build", "--wizard",
            ],
            "mode",
            "--agent plan is read-only",
        ),
        (
            &["run", "hello", "--stdin", "--wizard"],
            "stdin",
            "--stdin requires a pipe",
        ),
        (
            &[
                "run",
                "hello",
                "--on-denial",
                "continue",
                "--output-last-message",
                "result.txt",
                "--wizard",
            ],
            "on-denial",
            "--on-denial continue cannot be used",
        ),
        (
            &["run", "hello", "--agent", "plan", "--worktree", "--wizard"],
            "worktree",
            "--worktree requires a new Build session",
        ),
    ];
    for &(args, option, reason) in cases {
        let mut term = Pty::attach(
            export_command(root.path(), &paths.workspace_root, args),
            true,
        );
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["Command wizard", "F10 Review"]);
        term.send(b"\x12");
        let focused = format!("› --{option}");
        screen.check(
            &mut term,
            &[&focused, reason, "F10 Review"],
            &["Run this command", "Y Run"],
        );
        term.send(b"\x7f");
        screen.check(&mut term, &[&focused, "F10 Review"], &[reason, "Y Run"]);
        term.send(b"\x1b[21~");
        screen.check(
            &mut term,
            &["Run this command", "Y Run"],
            &[&focused, "F10 Review"],
        );
        term.send(b"n");
        assert!(finish_export(&mut term, 0).is_empty());
        assert!(!database_path(&paths).exists());
        assert!(!paths.global_config.exists() && !paths.project_config.exists());
        assert!(!paths.workspace_root.join("result.txt").exists());
        assert!(!root.path().join("state").exists());
    }
}

#[test]
fn wizard_review_discards_early_confirmations_and_accepts_a_fresh_answer() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    for (before, burst) in [
        (0, b"\x1b[21~y".as_slice()),
        (0, b"\x12y"),
        (0, b"\x12\x1b[200~y\r\x1b[201~"),
        (1, b"\x1b[C\x1b[C\r"),
        (2, b"\x1b[C\r"),
    ] {
        let mut term = Pty::attach(
            export_command(
                root.path(),
                &paths.workspace_root,
                &["debug", "paths", "home", "--wizard"],
            ),
            true,
        );
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["Command wizard", "F10 Review"]);
        if before >= 1 {
            term.send(b"\x1b[21~");
            screen.wait(&mut term, &["Run this command", "Y Run"]);
        }
        if before == 2 {
            term.send(b"\x1b[C");
            screen.wait(&mut term, &["[No]"]);
        }
        term.send(burst);
        screen.check(
            &mut term,
            &["Early input ignored", "Y Run", "\"home\""],
            &["[Yes]", "[No]"],
        );
        // A queued choice never arms a later Enter. Return to editing
        // before confirming the same harmless command deliberately.
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Run this command", "Y Run"],
            &["Early input ignored", "[Yes]"],
        );
        term.send(b"\x1b");
        // The shorter options panel can appear before the old review's
        // lower rows have been cleared. Wait for that full transition.
        screen.check(
            &mut term,
            &["Options", "F10 Review"],
            &["Run this command", "Y Run", "Enter Confirm"],
        );
        term.send(b"\x12");
        screen.check(
            &mut term,
            &["Run this command", "Y Run", "Enter Confirm"],
            &["F10 Review", "Early input ignored"],
        );
        term.send(b"y");
        assert_eq!(
            finish_export(&mut term, 0),
            format!("{}\n", root.path().display()).as_bytes()
        );
        assert!(!paths.global_config.exists() && !paths.project_config.exists());
        assert!(!database_path(&paths).exists());
    }
}

#[test]
fn wizard_excessive_review_typeahead_exits_without_running_the_command() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let mut term = Pty::attach(
        export_command(
            root.path(),
            &paths.workspace_root,
            &["debug", "paths", "home", "--wizard"],
        ),
        true,
    );
    WorkbenchScreen::new().wait(&mut term, &["F10 Review"]);
    let mut burst = vec![0x12];
    burst.extend([b'y'; 300]);
    term.send(&burst);
    assert!(finish_export(&mut term, 2).is_empty());
    assert!(Pty::primary(&term.bytes).contains("No command was run."));
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_last_review_page_needs_a_separate_answer_and_queued_decline_still_cancels() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    for cancel in [false, true] {
        let command = export_command(
            root.path(),
            &paths.workspace_root,
            &[
                "session",
                "list",
                "--json",
                "--full",
                "--archived",
                "--no-pager",
                "--max-count",
                "1",
                "--wizard",
            ],
        );
        let mut term = Pty::attach_with_size(command, true, geometry(12, 42));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(12.try_into().unwrap(), 42.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(&mut term, &["F10 Review"]);
        term.send(b"\x1b[21~");
        screen.wait(&mut term, &["PgDn or End"]);
        if cancel {
            term.send(b"\x1b[Fyn");
            assert!(finish_export(&mut term, 0).is_empty());
        } else {
            term.send(b"\x1b[Fy");
            screen.check(
                &mut term,
                &["Early input ignored", "Y Run"],
                &["PgDn or End"],
            );
            term.send(b"y");
            let stdout = finish_export(&mut term, 0);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&stdout).unwrap(),
                serde_json::json!([])
            );
        }
        assert!(!database_path(&paths).exists());
    }
}

#[test]
fn wizard_cancels_inside_the_import_filename_without_dispatching_or_retaining_the_draft() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "import", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "› <FILE>", "Enter Edit"]);
    term.send(b"\r");
    screen.wait(&mut term, &["Edit <FILE>", "Enter Save"]);
    term.send(b"notes.json");
    screen.wait(&mut term, &["notes.json"]);
    term.send(b"\x03");
    assert!(finish_export(&mut term, 0).is_empty());
    let visible = Pty::primary(&term.bytes);
    assert!(!visible.contains("notes.json") && !visible.contains("Command wizard"));
    assert_eq!(visible.trim(), "Wizard cancelled.");
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_selects_the_debug_paths_group_and_dispatches_only_the_reviewed_home_choice() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(root.path(), &paths.workspace_root, &["debug", "--wizard"]);
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Choose a command", "paths"]);
    term.send(b"paths\r");
    screen.wait(&mut term, &["debug paths", "› <NAME>", "Enter Edit"]);
    term.send(b"\r");
    screen.wait(&mut term, &["Edit <NAME>", "Choose"]);
    term.send(b"\x1b[B");
    screen.wait(&mut term, &["home▏"]);
    term.send(b"\r");
    screen.wait(&mut term, &["F10 Review", "home"]);
    term.send(b"\x1b[21~");
    screen.wait(&mut term, &["Run this command", "debug paths", "home"]);
    term.send(b"y");
    assert_eq!(
        finish_export(&mut term, 0),
        format!("{}\n", root.path().display()).as_bytes()
    );
    assert!(!Pty::primary(&term.bytes).contains("Command wizard"));
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_root_arrows_wrap_and_escape_clears_the_filter_before_cancelling() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(root.path(), &paths.workspace_root, &["--wizard"]);
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Choose a command", "› Interactive terminal"]);
    term.send(b"\x1b[A");
    screen.check(&mut term, &["› secrets "], &["Interactive terminal"]);
    term.send(b"\x1b[B");
    screen.wait(&mut term, &["› Interactive terminal"]);
    term.send(b"session");
    screen.wait(&mut term, &["Filter · session", "session ", "sessions "]);
    term.send(b"zzz\r");
    screen.check(
        &mut term,
        &["No matches", "Backspace edits"],
        &["› No matches"],
    );
    term.send(b"\x1b");
    screen.wait(&mut term, &["Choose a command", "› Interactive terminal"]);
    term.send(b"\x1b");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_corrects_the_session_count_and_runs_only_the_confirmed_json_selection() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    for name in ["One", "Two", "Three"] {
        db.create_session(
            &NewSession::new(normalize_path(&paths.workspace_root), "fixture").with_title(name),
        )
        .unwrap();
    }
    drop(db);
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--max-count", "0", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.check(
        &mut term,
        &["› --max-count", "must be 1", "Use digits only"],
        &["Run this command"],
    );
    term.send(b"\r");
    screen.wait(&mut term, &["Edit --max-count", "0▏"]);
    term.send(b"\r");
    screen.wait(&mut term, &["Edit --max-count", "must be 1"]);
    term.send(b"\x15x");
    screen.check(&mut term, &["Use digits only"], &["x▏", "0▏"]);
    term.send(b"2\r");
    screen.wait(&mut term, &["› --max-count", "\"2\"", "F10 Review"]);
    term.send(b"\x1b[B\r");
    screen.wait(&mut term, &["Edit --format", "table", "json"]);
    term.send(b"\x1b[B\x1b[B");
    screen.wait(&mut term, &["json▏"]);
    term.send(b"\r\x1b[21~");
    screen.wait(
        &mut term,
        &[
            "Run this command",
            "--max-count  \"2\"",
            "--format  \"json\"",
        ],
    );
    term.send(b"y");
    let stdout = finish_export(&mut term, 0);
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["id"].is_string()));
    assert!(Pty::primary(&term.bytes).trim().is_empty());
}

#[test]
fn wizard_masks_login_profile_labels_during_entry_and_review() {
    for prefix in [&["login"][..], &["auth", "login"][..]] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let args = [prefix, &["openai", "--profile", "InitialLabel", "--wizard"]].concat();
        let command = export_command(root.path(), &paths.workspace_root, &args);
        let mut term = Pty::attach(command, true);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &["Command wizard", "--profile", "••••••", "F10 Review"],
        );
        term.send(b"\x1b[B\r");
        screen.wait(&mut term, &["Edit --profile", "Masked value"]);
        term.send(b"\x15SecondLabel\r");
        screen.wait(
            &mut term,
            &["Command wizard", "› --profile", "••••••", "F10 Review"],
        );
        term.send(b"\x1b[21~");
        screen.wait(&mut term, &["Run this command", "--profile", "••••••"]);
        term.send(b"n");
        assert!(finish_export(&mut term, 0).is_empty());
        assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
        let text = String::from_utf8_lossy(&term.bytes);
        assert!(!text.contains("InitialLabel") && !text.contains("SecondLabel"));
        assert!(!paths.auth_file.exists() && !database_path(&paths).exists());
    }
}

#[test]
fn wizard_masks_pending_mcp_nicknames_and_keeps_the_server_visible_through_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &[
            "mcp",
            "label",
            "project_docs",
            "--set",
            "NorthField",
            "--wizard",
        ],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(
        &mut term,
        &[
            "Command wizard",
            "project_docs",
            "--set",
            "••••••",
            "F10 Review",
        ],
    );
    term.send(b"\x1b[B\r");
    screen.wait(&mut term, &["Edit --set", "Masked value"]);
    term.send(b"\x15South Ridge\r");
    screen.wait(
        &mut term,
        &["Command wizard", "project_docs", "› --set", "••••••"],
    );
    term.send(b"\x1b[21~");
    screen.wait(
        &mut term,
        &["Run this command", "project_docs", "--set", "••••••"],
    );
    term.send(b"n");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    let text = String::from_utf8_lossy(&term.bytes);
    assert!(!text.contains("NorthField") && !text.contains("South Ridge"));
    assert!(!paths.global_config.exists());
    assert!(!paths.auth_file.exists() && !database_path(&paths).exists());
    assert!(!paths
        .data_dir
        .join(opencode_integrations::mcp::MCP_OAUTH_FILE_NAME)
        .exists());
}

#[test]
fn wizard_decline_discards_masked_repeatable_registration_fields_without_dispatching() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &[
            "mcp",
            "add",
            "docs",
            "--global",
            "--env",
            "A=synthetic-hidden",
            "--env",
            "B=two words",
            "--wizard",
            "--",
            "never-start-this",
        ],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.wait(
        &mut term,
        &["Run this command", "docs", "--global", "--env", "••••••"],
    );
    assert_eq!(
        screen.parser.screen().contents().matches("--env").count(),
        2
    );
    assert!(!paths.global_config.exists());
    term.send(b"n");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    for hidden in ["synthetic-hidden", "two words", "never-start-this"] {
        assert!(!String::from_utf8_lossy(&term.bytes).contains(hidden));
    }
    assert!(!paths.global_config.exists() && !paths.project_config.exists());
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_declining_machine_output_leaves_both_primary_streams_clean() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--format", "json", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.wait(&mut term, &["Run this command", "--format  \"json\""]);
    term.send(b"n");
    assert!(finish_export(&mut term, 0).is_empty());
    assert!(Pty::primary(&term.bytes).trim().is_empty());
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_replaces_a_partial_title_with_line_shortcuts_before_deliberate_review() {
    for approve in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let command = export_command(
            root.path(),
            &paths.workspace_root,
            &[
                "session",
                "new",
                "--model",
                "gpt-6.2-sol",
                "--json",
                "--wizard",
            ],
        );
        let mut term = Pty::attach(command, true);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["Command wizard", "› --title", "F10 Review"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &["Edit --title", "Ctrl+K Delete to end", "Ctrl+W Delete word"],
        );

        // OpenCode's C.p/text sequence replaces the whole value after a
        // mid-line edit. Check the cursor on the composed terminal surface.
        term.send(b"Grace");
        screen.wait(&mut term, &["Grace▏"]);
        term.send(b"\x7f\x7fx");
        screen.wait(&mut term, &["Grax▏"]);
        term.send(b"\x1b[D\x1b[Dz");
        screen.wait(&mut term, &["Grz▏ax"]);
        term.send(b"\x01\x0bHopper");
        screen.check(&mut term, &["Hopper▏"], &["Grz", "ax▏"]);
        term.send(b"\x02");
        screen.wait(&mut term, &["Hoppe▏r"]);
        term.send(b"\x06 discard\x17");
        screen.check(&mut term, &["Hopper ▏"], &["discard"]);
        term.send(b"\x7f\x01");
        screen.wait(&mut term, &["▏Hopper"]);
        term.send(b"\x05");
        screen.wait(&mut term, &["Hopper▏"]);
        term.send(b"\r");
        screen.wait(&mut term, &["F10 Review", "\"Hopper\""]);
        assert!(!database_path(&paths).exists());
        term.send(b"\x1b[21~");
        screen.check(
            &mut term,
            &["Run this command", "--title  \"Hopper\"", "--json", "Y Run"],
            &["Grace", "discard"],
        );
        assert!(!database_path(&paths).exists());
        term.send(if approve { b"y" } else { b"n" });
        let output = finish_export(&mut term, 0);
        assert!(Pty::primary(&term.bytes).trim().is_empty());
        if approve {
            let receipt: serde_json::Value = serde_json::from_slice(&output).unwrap();
            let db = SqliteRepository::open_existing(database_path(&paths))
                .unwrap()
                .unwrap();
            let rows = db.list_sessions().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].title, "Hopper");
            assert_eq!(receipt["session_id"], rows[0].id.to_string());
            assert!(db.load_messages(rows[0].id).unwrap().is_empty());
        } else {
            assert!(output.is_empty());
            assert!(!database_path(&paths).exists());
        }
    }
}

fn short_wizard(root: &Path, workspace: &Path, args: &[&str]) -> (Pty, WorkbenchScreen) {
    let cmd = export_command(root, workspace, args);
    let term = Pty::attach_with_size(cmd, true, geometry(9, 40));
    let screen = WorkbenchScreen {
        parser: vt100::Parser::new(9.try_into().unwrap(), 40.try_into().unwrap(), 0),
        parsed: 0,
    };
    (term, screen)
}

#[test]
fn wizard_short_option_list_follows_jk_wraps_and_cancels_without_a_run() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let (mut term, mut screen) = short_wizard(
        root.path(),
        &paths.workspace_root,
        &["run", "--wizard", "local-draft"],
    );
    screen.wait(
        &mut term,
        &[
            "Options · 1 of",
            "› <PROMPT>",
            "local-draft",
            "j/k Move",
            "Ctrl+C Cancel",
        ],
    );
    term.send(b"kk");
    screen.check(
        &mut term,
        &["Review command", "F10 Review"],
        &["› Review command", "local-draft"],
    );
    term.send(b"j");
    screen.wait(&mut term, &["› Review command", "Enter Review", "42 × 12"]);
    term.send(b"j");
    screen.wait(&mut term, &["Options · 1 of", "› <PROMPT>", "local-draft"]);
    term.send(b"jjjjjj");
    screen.check(&mut term, &["Options · 7 of", "↑ ", "↓ "], &["local-draft"]);
    term.send(&b"\x1b[A".repeat(8));
    screen.check(
        &mut term,
        &["Review command", "F10 Review"],
        &["› Review command"],
    );
    term.send(b"\x03");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    assert!(!database_path(&paths).exists());
    assert!(!paths.global_config.exists() && !paths.project_config.exists());
    assert!(!root.path().join("state").exists());
}

#[test]
fn wizard_short_debug_choice_needs_a_visible_review_after_resize_and_a_separate_yes() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let (mut term, mut screen) = short_wizard(
        root.path(),
        &paths.workspace_root,
        &["debug", "paths", "home", "--wizard"],
    );
    screen.wait(
        &mut term,
        &["debug paths", "› <NAME> \"home\"", "--json Off"],
    );
    term.send(b"j");
    screen.check(&mut term, &["› --json Off", "Enter Toggle"], &["Y Run"]);
    term.send(b"\r");
    screen.wait(&mut term, &["› --json On", "F10 Review"]);
    term.send(b"\x1b[21~");
    // Wait for the whole previous list to disappear. A partial redraw can
    // still contain the old controls below the first two lines of the notice.
    screen.check(
        &mut term,
        &["42 × 12", "Esc goes back"],
        &[
            "Y Run",
            "Options ·",
            "F10 Review",
            "› --json",
            "Enter Review",
        ],
    );
    term.send(b"y\x1b");
    screen.check(
        &mut term,
        &[
            "Options · 2 of",
            "› --json On",
            "Enter Toggle",
            "F10 Review",
        ],
        &["42 × 12", "Esc goes back"],
    );
    term.send(b"kk");
    screen.wait(&mut term, &["› Review command", "Enter Review"]);
    term.send(b"\r");
    screen.check(
        &mut term,
        &["42 × 12", "Esc goes back"],
        &["Y Run", "Options ·", "Enter Review", "› Review"],
    );

    term.resize(16, 72);
    screen
        .parser
        .set_size(16.try_into().unwrap(), 72.try_into().unwrap());
    screen.wait(
        &mut term,
        &["Run this command", "<NAME>  \"home\"", "--json", "Y Run"],
    );
    term.send(b"jk\x1b");
    screen.check(
        &mut term,
        &["› Review command", "Enter Review"],
        &["Run this command", "Y Run"],
    );
    term.send(b"\r");
    screen.wait(
        &mut term,
        &["Run this command", "<NAME>  \"home\"", "--json", "Y Run"],
    );
    assert!(term.child.try_wait().unwrap().is_none());
    term.send(b"y");
    let out = finish_export(&mut term, 0);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
        serde_json::json!({"home":root.path()})
    );
    assert!(Pty::primary(&term.bytes).trim().is_empty());
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_login_alias_reopens_the_key_method_without_changing_spelling_or_signing_in() {
    for (prefix, alias) in [(&["login"][..], "API key"), (&["auth", "login"][..], "KeY")] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let args = [prefix, &["openai", "--method", alias, "--wizard"]].concat();
        let command = export_command(root.path(), &paths.workspace_root, &args);
        let mut term = Pty::attach(command, true);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &["Command wizard", "openai", alias, "F10 Review"],
        );
        term.send(b"\x1b[B\x1b[B\x1b[B");
        screen.wait(&mut term, &["› --method", "Space Choose"]);
        term.send(b" ");
        screen.check(
            &mut term,
            &["Choose --method", "› key", "j/k Move"],
            &["› api"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["› --method", alias, "Enter Edit"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Edit --method", alias]);
        term.send(b"\r");
        screen.wait(&mut term, &["› --method", alias, "F10 Review"]);
        term.send(b"\x1b[21~");
        screen.wait(
            &mut term,
            &[
                "Run this command",
                "openai",
                &format!("--method  \"{alias}\""),
            ],
        );
        term.send(b"n");
        assert!(finish_export(&mut term, 0).is_empty());
        assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
        assert!(!String::from_utf8_lossy(&term.bytes).contains("API key for provider"));
        assert!(!paths.auth_file.exists() && !paths.global_config.exists());
        assert!(!database_path(&paths).exists());
    }
}

#[test]
fn wizard_fixed_choices_follow_jk_and_arrows_at_sixty_columns_then_dispatch_only_after_review() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["debug", "paths", "config", "--wizard"],
    );
    let mut term = Pty::attach_with_size(command, true, geometry(14, 60));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(14.try_into().unwrap(), 60.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.wait(&mut term, &["› <NAME>", "config", "Space Choose"]);
    term.send(b" ");
    screen.wait(
        &mut term,
        &["Choose <NAME>", "› config", "Path to print", "j/k Move"],
    );
    term.send(b"\x1b[B");
    screen.wait(&mut term, &["› cache", "↑ ", "↓ "]);
    term.send(b"jjjjjj");
    screen.check(
        &mut term,
        &["› db", "10 of 10", "Enter Save"],
        &["› cache", "config"],
    );
    term.send(b"j");
    screen.wait(&mut term, &["› home", "1 of 10"]);
    term.send(b"\x1b[A");
    screen.wait(&mut term, &["› db", "10 of 10"]);
    term.send(b"\x1b[B\r");
    screen.wait(&mut term, &["› <NAME>", "\"home\"", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.wait(&mut term, &["Run this command", "\"home\"", "Y Run"]);
    assert!(term.child.try_wait().unwrap().is_none());
    term.send(b"y");
    assert_eq!(
        finish_export(&mut term, 0),
        format!("{}\n", root.path().display()).as_bytes()
    );
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_keeps_session_id_pipes_empty_on_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--ids", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    WorkbenchScreen::new().wait(&mut term, &["Command wizard", "F10 Review"]);
    term.send(b"\x03");
    assert!(finish_export(&mut term, 0).is_empty());
    assert!(Pty::primary(&term.bytes).trim().is_empty());
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_corrects_a_timeout_and_restores_the_default_before_review_without_authorizing() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["mcp", "auth", "test", "--timeout", "0", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.check(
        &mut term,
        &["› --timeout", "Expected a number"],
        &["Run this command"],
    );
    term.send(b"\r");
    screen.wait(&mut term, &["Edit --timeout", "0▏", "Empty uses 300"]);
    term.send(b"\x15120x\r");
    screen.wait(&mut term, &["120x▏", "Expected a number of seconds"]);
    term.send(b"\x7f");
    screen.check(
        &mut term,
        &["120▏", "Empty uses 300"],
        &["Expected a number"],
    );
    term.send(b"\x15\r");
    screen.wait(&mut term, &["› --timeout", "Default · 300", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.check(
        &mut term,
        &["Run this command", "test"],
        &["--timeout", "120x"],
    );
    term.send(b"n");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_empty_required_filename_stays_editable_until_escape_then_cancels_privately() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "import", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "› <FILE>"]);
    term.send(b"\r\r");
    screen.wait(&mut term, &["Edit <FILE>", "Required. Enter a value"]);
    term.send(b"draft.json");
    screen.check(&mut term, &["draft.json▏"], &["Required. Enter a value"]);
    term.send(b"\x1b");
    screen.check(
        &mut term,
        &["› <FILE>", "Required", "F10 Review"],
        &["draft.json"],
    );
    term.send(b"\x1b");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_declines_a_counted_batch_of_masked_environment_entries_without_dispatching() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &[
            "mcp",
            "add",
            "docs",
            "--global",
            "--wizard",
            "--",
            "never-start-this",
        ],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Command wizard", "› <NAME>"]);
    term.send(b"kkk");
    screen.wait(&mut term, &["› --env", "Ctrl+N Batch"]);
    term.send(b"\x0e");
    screen.wait(
        &mut term,
        &["Add --env entries", "Count   1", "Enter Continue"],
    );
    term.send(b"j\r");
    screen.wait(&mut term, &["Count   0", "greater than or equal to 1"]);
    term.send(b"kk\r");
    screen.wait(&mut term, &["Edit --env", "1 of 2", "Enter Next"]);
    term.send(b"A=synthetic-hidden\r");
    screen.wait(&mut term, &["Edit --env", "2 of 2", "Enter Save all"]);
    term.send(b"\x1b[21~B=two words");
    screen.check(
        &mut term,
        &["2 of 2", "••••••"],
        &["Run this command", "two words", "synthetic-hidden"],
    );
    term.send(b"\r");
    screen.wait(&mut term, &["› --env", "2/2", "F10 Review"]);
    term.send(b"\x1b[21~");
    screen.wait(
        &mut term,
        &["Run this command", "--env", "--global", "docs", "••••••"],
    );
    assert_eq!(
        screen.parser.screen().contents().matches("--env").count(),
        2
    );
    term.send(b"n");
    assert!(finish_export(&mut term, 0).is_empty());
    assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
    for hidden in ["synthetic-hidden", "two words", "never-start-this"] {
        assert!(!String::from_utf8_lossy(&term.bytes).contains(hidden));
    }
    assert!(!paths.global_config.exists() && !paths.project_config.exists());
    assert!(!database_path(&paths).exists());
}

#[test]
fn wizard_review_arrows_decline_a_private_registration_and_enable_a_separate_confirmed_command() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    for run in [false, true] {
        let args = if run {
            vec!["debug", "paths", "home", "--wizard"]
        } else {
            vec![
                "mcp",
                "add",
                "docs",
                "--global",
                "--env",
                "A=private-one",
                "--env",
                "B=private-two",
                "--wizard",
                "--",
                "private-command",
            ]
        };
        let mut term = Pty::attach(
            export_command(root.path(), &paths.workspace_root, &args),
            true,
        );
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["Command wizard", "F10 Review"]);
        term.send(b"\x1b[21~");
        screen.wait(&mut term, &["Run this command", "Enter Confirm", "Y Run"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["[No]", "Enter Confirm"]);
        if run {
            term.send(b"l");
            screen.wait(&mut term, &["[Yes]", "home", "Enter Confirm"]);
        } else {
            assert_eq!(
                screen.parser.screen().contents().matches("--env").count(),
                2
            );
        }
        term.send(b"\r");
        let stdout = finish_export(&mut term, 0);
        if run {
            assert_eq!(stdout, format!("{}\n", root.path().display()).as_bytes());
        } else {
            assert!(stdout.is_empty());
            assert_eq!(Pty::primary(&term.bytes).trim(), "Wizard cancelled.");
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("private-"));
        assert!(
            !paths.global_config.exists()
                && !paths.project_config.exists()
                && !database_path(&paths).exists()
        );
    }
}

#[test]
fn session_list_wizard_rejects_a_fresh_zero_before_review_and_cancels_without_opening_storage() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let command = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--wizard"],
    );
    let mut term = Pty::attach(command, true);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["› --max-count", "Y/Enter Edit", "0–9 Type"]);
    term.send(b"y");
    screen.wait(&mut term, &["Edit --max-count", "positive whole number"]);
    term.send(b"0");
    screen.wait(&mut term, &["Edit --max-count", "0▏"]);
    term.send(b"\r");
    screen.check(
        &mut term,
        &["Edit --max-count", "must be 1", "Use digits only"],
        &["Run this command"],
    );
    term.send(b"\x1b");
    screen.wait(&mut term, &["› --max-count", "F10 Review"]);
    term.send(b"\x1b");
    assert!(finish_export(&mut term, 0).is_empty());
    assert!(!database_path(&paths).exists());
}

#[test]
fn session_new_wizard_keeps_title_first_and_reviews_the_optional_local_name_separately() {
    for approve in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let cmd = export_command(
            root.path(),
            &paths.workspace_root,
            &[
                "session",
                "new",
                "--model",
                "gpt-6.2-sol",
                "--json",
                "--name",
                "ses_review",
                "--title",
                "Review plan",
                "--wizard",
            ],
        );
        let mut term = Pty::attach(cmd, true);
        let mut screen = WorkbenchScreen::new();
        screen.wait(
            &mut term,
            &[
                "Command wizard",
                "› --title",
                "Review plan",
                "--name",
                "ses_review",
            ],
        );
        term.send(b"\x1b[21~");
        screen.wait(
            &mut term,
            &[
                "Run this command",
                "--title  \"Review plan\"",
                "--name  \"ses_review\"",
                "Y Run",
            ],
        );
        assert!(!database_path(&paths).exists());
        term.send(if approve { b"y" } else { b"n" });
        let output = finish_export(&mut term, 0);
        assert!(Pty::primary(&term.bytes).trim().is_empty());
        if approve {
            let receipt: serde_json::Value = serde_json::from_slice(&output).unwrap();
            let db = SqliteRepository::open_existing(database_path(&paths))
                .unwrap()
                .unwrap();
            let rows = db.list_sessions().unwrap();
            assert_eq!(rows.len(), 1);
            let name = "ses_review".parse().unwrap();
            let saved = db
                .named_session(&name, &rows[0].workspace_path)
                .unwrap()
                .unwrap();
            assert_eq!(saved.title, "Review plan");
            assert_eq!(saved.id, rows[0].id);
            assert_eq!(receipt["session_id"], saved.id.to_string());
            assert!(db.load_messages(saved.id).unwrap().is_empty());
        } else {
            assert!(output.is_empty());
            assert!(!database_path(&paths).exists());
        }
    }
}
