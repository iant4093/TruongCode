//! An explicit count requests ordinary terminal output without entering the pager.
use super::*;

#[test]
fn explicit_session_count_prints_only_the_newest_visible_rows_without_a_pager() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let workspace = normalize_path(&paths.workspace_root);
    let create = |title: &str, model: &str| {
        repo.create_session(&NewSession::new(&workspace, model).with_title(title))
            .unwrap()
            .id
    };
    create("too old", "test");
    let previous = create("Previous chat", "test");
    let private_title = create(KEY, "MODEL_OF_PRIVATE_CHAT");
    let private_model = create("TITLE_OF_PRIVATE_CHAT", KEY);
    let private_label = create("protected\nlabel", "test");
    let newest = create("Visible\nchat\u{202e}🦀", "test");
    let archived = create("archived", "test");
    repo.set_session_archived(archived, true).unwrap();
    repo.create_session(
        &NewSession::new(&workspace, "test")
            .with_parent_id(newest)
            .with_title("worker"),
    )
    .unwrap();
    repo.create_session(&NewSession::new("elsewhere", "test").with_title("foreign"))
        .unwrap();
    let before = repo.list_sessions().unwrap();
    for options in [
        &["-n", "5"][..],
        &["--max-count", "5", "--format", "table"],
        &["-n", "5", "--no-pager"],
    ] {
        let args = [&["session", "list", "--full"][..], options].concat();
        let mut cmd = export_command(root.path(), &paths.workspace_root, &args);
        cmd.env("LABEL_API_KEY", "protected label");
        let mut term = Pty::attach(cmd, false);
        wait_for_export_exit(&mut term, 0);
        let text = std::str::from_utf8(&term.bytes).unwrap();
        assert!(!text.contains(['\x1b', '\u{202e}']));
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 6);
        assert!(lines[0].starts_with("ID ") && lines[0].ends_with("TITLE"));
        assert!(lines[1].starts_with(&newest.to_string()));
        assert!(lines[1].ends_with("Visible chat 🦀"));
        assert_eq!(lines[2..5], ["(private row)"; 3]);
        assert!(lines[5].starts_with(&previous.to_string()));
        assert!(lines[5].ends_with("Previous chat"));
        for id in [private_title, private_model, private_label] {
            assert!(!text.contains(&id.to_string()));
        }
        for hidden in [
            KEY,
            "protected",
            "PRIVATE_CHAT",
            "archived",
            "worker",
            "foreign",
            "too old",
        ] {
            assert!(!text.contains(hidden));
        }
    }
    // A failed privacy lookup must not publish an unreviewed title.
    let mut cmd = export_command(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "-n", "1"],
    );
    cmd.env("OPENCODE_RS_MODELS", root.path().join("missing.toml"));
    let mut term = Pty::attach(cmd, false);
    wait_for_export_exit(&mut term, 0);
    let text = std::str::from_utf8(&term.bytes).unwrap();
    assert_eq!(text.lines().nth(1), Some("(private row)"));
    assert!(!text.contains("Visible") && !text.contains(ENTER));
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(!root.path().join("state").exists());
}

#[test]
fn counted_search_and_ordinary_limit_still_open_the_session_pager() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    repo.create_session(
        &NewSession::new(normalize_path(&paths.workspace_root), "test").with_title("visible chat"),
    )
    .unwrap();
    drop(repo);
    for options in [&["--limit", "1"][..], &["--search", "visible", "-n", "1"]] {
        let args = [&["session", "list"][..], options].concat();
        let mut term = Pty::attach(
            export_command(root.path(), &paths.workspace_root, &args),
            false,
        );
        term.wait(ENTER);
        WorkbenchScreen::new().wait(&mut term, &["q quit", "visible"]);
        term.send(b"q");
        wait_for_export_exit(&mut term, 0);
        assert!(!Pty::primary(&term.bytes).contains("visible"));
    }
}
