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

fn direct_table(root: &Path, project: &Path, args: &[&str], mode: &str) -> String {
    let mut cmd = export_command(root, project, args);
    match mode {
        "dumb" => {
            cmd.env("TERM", "dumb");
        }
        "pipe-in" => {}
        "catalog-error" => {
            cmd.arg("--no-pager")
                .env("OPENCODE_RS_MODELS", root.join("missing.toml"));
        }
        "plain" => {
            cmd.arg("--no-pager");
        }
        _ => panic!("unknown terminal mode"),
    }
    let mut term = Pty::attach_input(cmd, false, geometry(30, 120), mode == "pipe-in");
    drop(term.child.stdin.take());
    wait_for_export_exit(&mut term, 0);
    let text = std::str::from_utf8(&term.bytes).unwrap();
    assert!(!text.contains('\x1b'));
    text.replace("\r\n", "\n")
}

#[test]
fn direct_terminal_tables_hide_whole_private_rows_before_sizing_columns() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let workspace = normalize_path(&paths.workspace_root);
    let public = repo
        .create_session(&NewSession::new(&workspace, "test").with_title("public 東京"))
        .unwrap();
    let hidden = repo
        .create_session(&NewSession::new(&workspace, "wide".repeat(140)).with_title(KEY))
        .unwrap();
    for mode in ["plain", "dumb", "pipe-in"] {
        for command in [&["session", "list", "--full"][..], &["sessions", "--full"]] {
            let text = direct_table(root.path(), &paths.workspace_root, command, mode);
            assert_eq!(text.lines().count(), 3);
            assert!(text.contains("public 東京") && text.contains(&public.id.to_string()));
            assert_eq!(text.matches("(private row)").count(), 1);
            assert!(!text.contains(KEY) && !text.contains(&hidden.id.to_string()));
            assert!(!text.contains("wide"));
            assert!(text.lines().all(|line| line.chars().count() < 100));
        }
    }
    // An explicit machine format keeps exact data even when stdout is a tty.
    let raw = direct_table(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--json"],
        "plain",
    );
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(json
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["title"] == KEY));
    assert!(!root.path().join("state").exists());
}

#[test]
fn direct_terminal_search_protects_titles_snippets_workspace_and_unmatched_queries() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let workspace = normalize_path(&paths.workspace_root);
    let create = |workspace: &str, title: &str| {
        repo.create_session(&NewSession::new(workspace, "test").with_title(title))
            .unwrap()
            .id
    };
    let hidden = create(
        &workspace,
        &format!("needle hidden prefix {} {KEY}", "x".repeat(260)),
    );
    create(&workspace, "needle public 東京");
    create(
        &format!("hidden-directory/{KEY}"),
        "needle visible external",
    );
    let message = create(&workspace, "Visible conversation");
    repo.append_message(&Message::text(
        message,
        Role::User,
        format!("needle hidden snippet {KEY}"),
        opencode_core::now_millis(),
    ))
    .unwrap();
    let args = ["sessions", "--full", "--search", "needle"];
    for mode in ["plain", "dumb", "pipe-in"] {
        let text = direct_table(root.path(), &paths.workspace_root, &args, mode);
        assert!(text.contains("needle public 東京") && text.contains("needle visible external"));
        assert!(
            text.contains("Visible conversation") && text.contains("[title] needle public 東京")
        );
        assert!(text.matches("(private row)").count() >= 4);
        assert!(
            !text.contains(KEY) && !text.contains("hidden") && !text.contains(&hidden.to_string())
        );
        let query = format!("absent {KEY}");
        let empty = direct_table(
            root.path(),
            &paths.workspace_root,
            &["sessions", "--search", &query],
            mode,
        );
        assert_eq!(empty, "No sessions matched this search.\n");
    }
    let blocked = direct_table(
        root.path(),
        &paths.workspace_root,
        &["session", "list", "--search", "needle", "-n", "1"],
        "catalog-error",
    );
    // This PTY observes stderr as well as the protected stdout table.
    let blocked = blocked.strip_prefix(
        "For more matches in this batch, repeat the search with --search-offset 0 --match-offset 1.\n",
    ).unwrap();
    assert_eq!(blocked.lines().count(), 3);
    assert!(blocked.contains("(private row)"));
    assert!(blocked
        .lines()
        .all(|line| line.is_empty() || line == "(private row)"));
    assert!(!root.path().join("state").exists());
}

#[test]
fn terminal_search_checks_source_fields_before_either_preview_edge_or_scan_limit() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let workspace = normalize_path(&paths.workspace_root);
    let create = |title: &str| {
        repo.create_session(&NewSession::new(&workspace, "test").with_title(title))
            .unwrap()
            .id
    };
    let message = |id, text: String| {
        repo.append_message(&Message::text(
            id,
            Role::User,
            text,
            opencode_core::now_millis(),
        ))
        .unwrap();
    };
    // Both sides of a match can cut a known value in half. Neither
    // fragment alone would trigger the ordinary post-rendering check.
    let both = create("First by relevance");
    message(both, format!("needle{}{KEY}", "m".repeat(80)));
    repo.append_message(&Message::new(
        both,
        Role::Tool,
        vec![opencode_core::MessagePart::tool_result(
            "local",
            "read",
            format!("{KEY}{}needle", "b".repeat(34)),
            false,
            false,
        )],
        opencode_core::now_millis(),
    ))
    .unwrap();
    message(create("Visible neighbor"), "needle public 東京".to_owned());
    message(
        create("Collapsed spaces"),
        format!("needle{}squashed\t  value", "q".repeat(82)),
    );
    message(
        create("Bounded field"),
        format!("needle cut here {}{KEY}", "x".repeat(15_974)),
    );
    create(&format!("needle title-cut {}{KEY}", "z".repeat(180)));
    let before = repo.list_sessions().unwrap();

    for mode in ["pager", "direct", "json"] {
        let mut command = export_command(
            root.path(),
            &paths.workspace_root,
            &["sessions", "--search", "needle"],
        );
        command.env("COLLAPSED_API_KEY", "squashed value");
        if mode == "direct" {
            command.arg("--no-pager");
        } else if mode == "json" {
            command.arg("--json");
        }
        let mut term = Pty::attach(command, false);
        if mode == "pager" {
            term.wait(ENTER);
            WorkbenchScreen::new().wait(
                &mut term,
                &["q quit", "(private row)", "needle public 東京"],
            );
            term.send(b"q");
        }
        wait_for_export_exit(&mut term, 0);
        let text = std::str::from_utf8(&term.bytes).unwrap();
        if mode == "json" {
            let rows: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
            assert_eq!(rows.len(), 5);
            assert_eq!(rows[1]["id"], both.to_string());
            assert_eq!(rows[1]["match_count"], 2);
            let prefix = rows[1]["snippets"][0]["text"].as_str().unwrap();
            let suffix = rows[1]["snippets"][1]["text"].as_str().unwrap();
            assert!(prefix.contains("synthetic-") && !prefix.contains(KEY));
            assert!(suffix.contains("credential") && !suffix.contains(KEY));
            assert!(text.contains("synthetic-") && text.contains("credential"));
            assert!(text.contains("cut here") && text.contains("title-cut"));
            assert!(text.contains("squashed") && !text.contains("(private row)"));
            continue;
        }
        for fragment in [
            "synthetic-",
            "credential",
            "mmmmm",
            "bbbbb",
            "cut here",
            "title-cut",
            "squashed",
        ] {
            assert!(!text.contains(fragment), "{mode}: {fragment}");
        }
        if mode == "direct" {
            assert!(!text.contains(ENTER));
            assert_eq!(text.matches("(private row)").count(), 6);
            assert!(text.starts_with("(private row)"));
            assert!(text.contains("2 matches (0 title, 1 message, 1 tool)"));
            assert!(text.contains("needle public 東京"));
            assert!(
                text.find("First by relevance").unwrap() < text.find("Visible neighbor").unwrap()
            );
        }
    }
    assert_eq!(repo.list_sessions().unwrap(), before);
    assert!(!root.path().join("state").exists());
}
