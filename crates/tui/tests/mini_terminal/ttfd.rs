use super::*;

fn fixture(root: &Path, args: &[&str], resumed: bool, show: Option<&str>) -> Command {
    let template = Pty::fixture_command(root, "http://127.0.0.1:1", args, None, None, None, None);
    let mut cmd = if resumed {
        template
    } else {
        // Keep the existing chat on disk but launch without -s.
        let mut fresh = Command::new(template.get_program());
        fresh
            .env_clear()
            .envs(
                template
                    .get_envs()
                    .filter_map(|(key, val)| val.map(|v| (key, v))),
            )
            .current_dir(template.get_current_dir().unwrap())
            .args(args);
        fresh
    };
    if let Some(value) = show {
        cmd.env("OPENCODE_SHOW_TTFD", value);
    }
    cmd
}

#[test]
fn ttfd_fresh_mini_first_row_is_frozen_and_private() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let cmd = fixture(root, &["mini"], false, Some("1"));
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let old = db.list_sessions().unwrap().pop().unwrap();
    let mut term = Pty::attach_with_size(cmd, false, geometry(10, 60));
    let mut small = WorkbenchScreen {
        parser: vt100::Parser::new(10.try_into().unwrap(), 60.try_into().unwrap(), 0),
        parsed: 0,
    };
    small.check(
        &mut term,
        &["startup ", "ms", "Ask or type /"],
        &["RECENT_REPLY"],
    );
    let body = small.parser.screen().contents();
    let row = body.lines().nth(1).unwrap().trim();
    assert_eq!(body.matches("startup ").count(), 1, "{body}");
    let digits = row
        .strip_prefix("startup ")
        .unwrap()
        .strip_suffix("ms")
        .unwrap();
    assert!(
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()),
        "{body}"
    );
    let mut full = WorkbenchScreen::new();
    full.parsed = term.bytes.len();
    term.resize(30, 120);
    full.wait(&mut term, &[row, "Ask or type /"]);
    term.send(b"PRIVATE_TTFD_DRAFT");
    full.wait(&mut term, &[row, "PRIVATE_TTFD_DRAFT"]);
    assert_eq!(
        full.parser.screen().contents().matches("startup ").count(),
        1
    );
    term.shutdown();

    let primary = Pty::primary(&term.bytes);
    assert!(!primary.contains("startup ") && !primary.contains("PRIVATE_TTFD_DRAFT"));
    let chats = db.list_sessions().unwrap();
    assert_eq!(chats.len(), 2);
    let fresh = chats.iter().find(|chat| chat.id != old.id).unwrap();
    assert!(db.load_messages(fresh.id).unwrap().is_empty());
    assert_eq!(db.load_messages(old.id).unwrap().len(), 4);
}

#[test]
fn ttfd_is_absent_by_default_and_on_full_scroll_or_replayed_launches() {
    for (args, resumed, show, ready) in [
        (&["mini"][..], false, None, "Ask or type /"),
        (&["mini"], false, Some("true"), "Ask or type /"),
        (&["tui"], false, Some("1"), "Ask opencode-rs"),
        (&["mini", "--scrollback"], false, Some("1"), "Scrollback on"),
        (&["mini"], true, Some("1"), "RECENT_REPLY"),
        (&["mini", "--no-replay"], true, Some("1"), "Replay off"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let cmd = fixture(temp.path(), args, resumed, show);
        let mut term = Pty::attach(cmd, false);
        if args.contains(&"--scrollback") {
            term.wait(ready);
        } else {
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &[ready]);
            term.send(b"AFTER_FRAME");
            screen.check(&mut term, &["AFTER_FRAME"], &["startup "]);
        }
        term.shutdown();
        let painted = String::from_utf8_lossy(&term.bytes);
        assert!(
            !painted.contains("startup"),
            "{args:?} {show:?} resumed={resumed}"
        );
    }
}
