use super::*;

#[test]
fn model_picker_effort_flyout_keeps_the_query_and_unsubmitted_draft_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let catalog = path.join("models.toml");
        let mut text = fs::read_to_string(&catalog).unwrap();
        text.push_str(
            r#"
[[models]]
id="granite"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","high"]
"#,
        );
        fs::write(catalog, text).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"NEVER_SUBMITTED");
        screen.wait(&mut term, &["NEVER_SUBMITTED"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·", "Switch session"]);
        term.send(b"switch model");
        screen.wait(&mut term, &["switch model▌", "Choose a model"]);
        term.send(b"\r");
        screen.wait(&mut term, &["switch model · current fixture", "granite"]);
        term.send(b"gran");
        screen.wait(&mut term, &["gran▌", "→ Effort"]);
        term.send(b"\x1b[C");
        screen.check(
            &mut term,
            &["Reasoning effort", "granite", "▸ Default", "Low", "High"],
            &["Medium", "Max"],
        );
        term.send(b"\x1b[D");
        screen.check(&mut term, &["gran▌", "→ Effort"], &["Reasoning effort"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Reasoning effort", "▸ Default"]);
        term.send(b"\x1b[A");
        screen.wait(&mut term, &["▸ High", "Enter Apply model and effort"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["granite · High reasoning", "NEVER_SUBMITTED"],
            &["Reasoning effort"],
        );
        term.shutdown();
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!(row.model_id, "granite");
        assert_eq!(
            db.session_effort(&row, "build", "granite").unwrap(),
            Some(Some(opencode_core::ReasoningEffort::High))
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
        for marker in ["NEVER_SUBMITTED", "granite", "Reasoning effort"] {
            assert!(!Pty::primary(&term.bytes).contains(marker));
        }
    }
}
