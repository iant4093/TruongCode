//! Read-only listings, including direct output without entering a pager.
use super::*;

#[test]
fn narrow_worktree_lists_keep_linked_paths_and_states_without_implicit_logs() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let project = &paths.workspace_root;
    fs::write(
        project.join("opencode.toml"),
        "[worktree]\nstartup='echo unsafe > ran-startup'\n",
    )
    .unwrap();
    fs::write(project.join("greeting.txt"), "PRIVATE_WORKTREE_BODY").unwrap();
    review_repository(root.path());
    // Use a combining sequence that Git cannot precompose on macOS.
    let suffix = "界q\u{301}".repeat(12);
    let linked = project.with_file_name(format!("review · {suffix}\u{202e}end"));
    let git = Command::new("git")
        .current_dir(project)
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "--lock",
            "--detach",
            "-q",
        ])
        .arg(&linked)
        .arg("HEAD")
        .output()
        .unwrap();
    assert!(
        git.status.success(),
        "{}",
        String::from_utf8_lossy(&git.stderr)
    );
    let list = ["worktree", "list"];
    let json = ["worktree", "list", "--json"];
    let command = |args: &[&str]| {
        let mut cmd = export_command(root.path(), project, args);
        cmd.env_remove("PICKER_TEST_API_KEY")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        cmd
    };
    let terminal = |args: &[&str], width| {
        let mut pty = Pty::listing(command(args), width, false);
        wait_for_export_exit(&mut pty, 0);
        let text = String::from_utf8(pty.bytes.clone()).unwrap();
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "unexpected control from {args:?} at {width} columns: {:?}",
            text.char_indices()
                .find(|(_, c)| c.is_control() && *c != '\n')
        );
        assert!(!text.contains("PRIVATE_WORKTREE_BODY"));
        text
    };
    let wide = terminal(&list, 512);
    assert_eq!(wide.as_bytes(), command(&list).output().unwrap().stdout);
    assert_eq!(wide.lines().count(), 3);
    assert!(!wide.contains('\u{202e}'));
    assert!(wide.contains(&format!("review · {suffix} end")), "{wide:?}");
    let encoded = terminal(&json, 14);
    assert_eq!(encoded.as_bytes(), command(&json).output().unwrap().stdout);
    let data: serde_json::Value = serde_json::from_str(&encoded).unwrap();
    let row = &data["worktrees"][1];
    assert_eq!(row["path"], normalize_path(&linked));
    assert_eq!(row["locked"], true);
    assert_eq!(row["detached"], true);
    for width in [0, 14, 18, 36, 60, 80] {
        let text = terminal(&list, width);
        assert!(!text.contains('\u{202e}'));
        let columns = if width == 0 { 80 } else { usize::from(width) };
        for row in text.lines() {
            assert!(
                ratatui::text::Span::raw(row).width() <= columns,
                "{width}: {row:?}"
            );
            assert!(!row.trim_start().starts_with('\u{301}'));
        }
        let (main, other) = text.split_once("\n\n").unwrap();
        let compact = |value: &str| value.split_whitespace().collect::<String>();
        let main = compact(main);
        assert!(main.contains("STATEcurrent,main") && main.contains("BRANCHmain"));
        assert!(main.contains(&format!("DIRECTORY{}", compact(&normalize_path(project)))));
        let other = compact(other);
        assert!(other.contains("STATElocked") && other.contains("BRANCH(detached)"));
        let path = compact(&normalize_path(&linked).replace('\u{202e}', " "));
        assert!(other.contains(&format!("DIRECTORY{path}")));
    }
    assert!(!root.path().join("state").exists() && !root.path().join("data").exists());
    assert!(!project.join("ran-startup").exists() && !linked.join("ran-startup").exists());
}

#[test]
fn narrow_catalog_lists_preserve_full_routes_prices_and_descriptions_only_wrapping_human_rows() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let catalog = root.path().join("models.toml");
    let model = format!("reviewer-{}-ultra", "界e\u{301}".repeat(10));
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(&paths.global_config, format!("default_model = '{model}'\n")).unwrap();
    fs::write(
        &catalog,
        format!(
            r#"
[[providers]]
id = "test"
kind = "anthropic"
base_url = "http://127.0.0.1:9"
api_key_env = "PICKER_TEST_API_KEY"

[[models]]
id = "{model}"
provider = "test"
context_window = 200000
max_output = 32768
supports_tools = true
supports_thinking = true
supports_caching = true
input_cost_per_mtok = 0.0001234567
output_cost_per_mtok = 4.5078125

[[models]]
id = "chat-only"
provider = "test"
context_window = 4096
max_output = 2048
supports_tools = false
supports_thinking = false
supports_caching = false
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
"#
        ),
    )
    .unwrap();
    let agents = paths.workspace_root.join(".opencode/agents");
    let commands = paths.workspace_root.join(".opencode/commands");
    fs::create_dir_all(&agents).unwrap();
    fs::create_dir_all(&commands).unwrap();
    fs::write(agents.join("reviewer.md"), format!(
        "---\ndescription: Project reviewer · 東京\nmode: primary\nmodel: {model}\ntools: read, glob, grep\n---\nPRIVATE_AGENT\n"
    )).unwrap();
    fs::write(commands.join("release-notes.md"), format!(
        "---\ndescription: Draft release notes · 東京\nargument-hint: <{model}>\n---\nPRIVATE_TEMPLATE $ARGUMENTS\n"
    )).unwrap();

    let command = |args: &[&str]| {
        let mut cmd = export_command(root.path(), &paths.workspace_root, args);
        cmd.env("OPENCODE_RS_MODELS", &catalog);
        cmd
    };
    let terminal = |args: &[&str], width| {
        let mut pty = Pty::listing(command(args), width, false);
        wait_for_export_exit(&mut pty, 0);
        let text = String::from_utf8(pty.bytes.clone()).unwrap();
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "unexpected control from {args:?} at {width} columns: {:?}",
            text.char_indices()
                .find(|(_, c)| c.is_control() && *c != '\n')
        );
        assert!(!text.contains(KEY));
        text
    };
    let narrow = |args: &[&str], width| {
        let text = terminal(args, width);
        assert!(!text.contains("PRIVATE_") && !text.contains('\u{202e}'));
        let cols = if width == 0 { 80 } else { usize::from(width) };
        for row in text.lines() {
            assert!(
                ratatui::text::Span::raw(row).width() <= cols,
                "{width}: {row:?}"
            );
            assert!(!row.trim_start().starts_with('\u{301}'));
        }
        text.split_whitespace().collect::<String>()
    };
    for args in [&["models"][..], &["agents", "list"], &["commands", "list"]] {
        let plain = command(args).output().unwrap();
        assert!(plain.status.success() && plain.stderr.is_empty());
        assert_eq!(terminal(args, 512).as_bytes(), plain.stdout);
        let json = [args, &["--json"]].concat();
        let encoded = terminal(&json, 14);
        assert_eq!(encoded.as_bytes(), command(&json).output().unwrap().stdout);
        serde_json::from_str::<serde_json::Value>(&encoded).unwrap();
        for width in [0, 14, 36, 60, 90] {
            let text = narrow(args, width);
            assert!(text.contains(&model), "{args:?}: {text}");
            let fields: &[&str] = match args[0] {
                "models" => &[
                    "DEFAULT*",
                    "CONTEXT200000",
                    "OUTPUT32768",
                    "TOOLSno",
                    "INPUT$/MTOK0.0001234567",
                    "OUTPUT$/MTOK4.5078125",
                    "OUTPUT$/MTOKunknown",
                    "chat-only",
                    "Defaultforbuildmode:",
                ],
                "agents" => &[
                    "reviewer",
                    "primary",
                    "project",
                    "Only:read,glob,grep",
                    "Projectreviewer·東京",
                    "automatic",
                ],
                _ => &[
                    "release-notes",
                    "project",
                    "Draftreleasenotes·東京",
                    "prompttemplates.",
                ],
            };
            for field in fields {
                assert!(text.contains(field), "{width} {field}: {text}");
            }
        }
    }
    let args = ["models", "--ids"];
    let ids = terminal(&args, 14);
    assert_eq!(ids.as_bytes(), command(&args).output().unwrap().stdout);
    assert_eq!(ids, format!("test/chat-only\ntest/{model}\n"));

    fs::write(agents.join("Bad Name.md"), "PRIVATE_AGENT\n").unwrap();
    assert!(narrow(&["agents", "list"], 14).contains("warning:"));
    fs::write(
        &paths.global_config,
        "default_model = \"bad\\u202edefault\"\n",
    )
    .unwrap();
    assert!(narrow(&["models"], 14).contains("Defaultforbuildmode:baddefault"));
    fs::write(&catalog, "models = []\nproviders = []\n").unwrap();
    assert_eq!(narrow(&["models"], 14), "Nomodelsfoundinthemodelcatalog.");
    assert!(!database_path(&paths).exists() && !paths.auth_file.exists());
}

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
    let mut term = Pty::listing(cmd, 120, mode == "pipe-in");
    drop(term.child.stdin.take());
    wait_for_export_exit(&mut term, 0);
    let text = std::str::from_utf8(&term.bytes).unwrap();
    assert!(!text.contains('\x1b'));
    assert!(!text.contains('\r'));
    text.to_owned()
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

#[test]
fn session_id_pipes_never_enter_a_pager_or_display_private_match_previews() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    let repo = SqliteRepository::open(database_path(&paths)).unwrap();
    let id = repo
        .create_session(
            &NewSession::new(normalize_path(&paths.workspace_root), KEY)
                .with_title("PRIVATE_MATCH"),
        )
        .unwrap()
        .id;
    for prefix in [&["session", "list"][..], &["sessions"]] {
        for flags in [&[][..], &["--search", "PRIVATE_MATCH"]] {
            let command = export_command(
                root.path(),
                &paths.workspace_root,
                &[prefix, &["--ids"], flags].concat(),
            );
            let mut term = Pty::listing(command, 120, false);
            wait_for_export_exit(&mut term, 0);
            assert_eq!(term.bytes, format!("{id}\n").as_bytes());
        }
    }
}

#[test]
fn listing_pty_preserves_literal_controls_and_boundary_newlines_verbatim() {
    // A shell may acquire the slave as its controlling terminal, which
    // revokes the parent's descriptor on exit on macOS. Run each utility
    // directly so the parent can still check the terminal attributes.
    for stream in ["1", "2"] {
        let mut check = Command::new("test");
        check
            .env_clear()
            .env("PATH", "/bin:/usr/bin")
            .args(["-t", stream]);
        wait_for_export_exit(&mut Pty::listing(check, 14, false), 0);
    }
    let mut cmd = Command::new("printf");
    let exact = format!("{}\n{}\r\nend\r\t\n", "a".repeat(1023), "b".repeat(1023));
    cmd.env_clear()
        .env("PATH", "/bin:/usr/bin")
        .args(["%s", &exact]);
    let mut term = Pty::listing(cmd, 14, false);
    wait_for_export_exit(&mut term, 0);
    assert_eq!(term.bytes, exact.as_bytes());
}
