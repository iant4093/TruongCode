use super::*;

#[test]
fn mcp_space_and_custom_toggle_review_the_painted_server_and_escape_preserves_the_session() {
    for mode in ["tui", "mini"] {
        for (profile, key, label) in [
            (None, b" ".as_slice(), "Space / Enter"),
            (
                Some(r#"{"keybinds":{"dialog.mcp.toggle":"f6"}}"#),
                b"\x1b[17~".as_slice(),
                "F6 / Enter",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut command, session) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            command.args(["-s", &session.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
            let config = format!(
                "[mcp.servers.review_probe]\ntransport='stdio'\nenabled=false\ncommand={}\n",
                serde_json::json!(root.join("NEVER_RUN_MCP_PATH")),
            );
            fs::write(&paths.global_config, &config).unwrap();
            if let Some(profile) = profile {
                fs::write(paths.data_dir.join("tui-keys.json"), profile).unwrap();
            }
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let before = db.load_messages(session).unwrap();
            let mut term = Pty::attach(command, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"/mcps\r");
            screen.wait(
                &mut term,
                &["MCP servers", "review_probe", "Disabled by default", label],
            );
            term.send(key);
            screen.wait(
                &mut term,
                &[
                    "MCP connection",
                    "Start process · review_probe",
                    "Ctrl+Y Confirm",
                ],
            );
            term.send(b"\x1b");
            screen.wait(&mut term, &["MCP servers", "Disabled by default", label]);
            term.send(b"\x1b");
            screen.check(&mut term, &["ready", "RECENT_REPLY"], &["MCP servers"]);
            term.shutdown();
            assert_eq!(db.load_messages(session).unwrap(), before);
            assert_eq!(fs::read_to_string(&paths.global_config).unwrap(), config);
        }
    }
}
