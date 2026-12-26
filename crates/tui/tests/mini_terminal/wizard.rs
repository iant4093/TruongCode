use super::*;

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
