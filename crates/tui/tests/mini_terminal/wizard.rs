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
