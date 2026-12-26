use super::*;
use opencode_tui::cli::{BIN_NAME, CLI_VERSION};

#[test]
fn offline_version_in_a_four_row_terminal_emits_only_the_release_line() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let paths = export_workspace(root);
    let project = &paths.workspace_root;
    fs::write(&paths.project_config, "malformed [").unwrap();
    let mut command = export_command(root, project, &["--version"]);
    command.env("OPENCODE_RS_MODELS", root.join("missing.toml"));
    let mut term = Pty::attach_with_size(command, false, geometry(4, 40));
    wait_for_export_exit(&mut term, 0);
    // Inspect every byte on both descriptors, including anything that a
    // terminal emulator could consume invisibly or erase on a later frame.
    assert_eq!(
        term.bytes,
        format!("{BIN_NAME} {CLI_VERSION}\r\n").as_bytes()
    );
    let mut screen = vt100::Parser::new(4.try_into().unwrap(), 40.try_into().unwrap(), 0);
    screen.process(&term.bytes);
    assert_eq!(
        screen.screen().contents().trim_end(),
        format!("{BIN_NAME} {CLI_VERSION}")
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(fs::read_dir(project).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(paths.project_config).unwrap(),
        "malformed ["
    );
}
