//! Interactive launch argument compatibility and preflight isolation.

use clap::Parser;
use opencode_core::normalize_path;
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::cli::{Cli, Command};
use opencode_tui::runtime::{canonicalize_workspace, database_path};
use tempfile::tempdir;

#[test]
fn bare_and_explicit_tui_accept_the_same_launch_arguments() {
    let base = tempdir().unwrap();
    let path = base.path().join("folder with spaces");
    std::fs::create_dir(&path).unwrap();
    let args = [
        path.to_str().unwrap(),
        "-c",
        "--fork",
        "-m",
        "vendor/model#high",
        "--agent",
        "coach",
        "--mode",
        "plan",
        "-p",
        "first\r\nsecond",
    ];
    let implicit = Cli::try_parse_from(["opencode-rs"].into_iter().chain(args)).unwrap();
    let explicit = Cli::try_parse_from(["opencode-rs", "tui"].into_iter().chain(args)).unwrap();
    assert!(implicit.command.is_none());
    let Some(Command::Tui(options)) = explicit.command else {
        panic!("expected TUI")
    };
    assert_eq!(implicit.interactive, options);
    assert_eq!(
        options.directory,
        Some(canonicalize_workspace(&path).unwrap())
    );
    assert!(options.resume && options.fork);
    assert_eq!(options.prompt.as_deref(), Some("first\nsecond"));
    assert_eq!(options.model.as_deref(), Some("vendor/model#high"));
    assert_eq!(options.agent.as_deref(), Some("coach"));
    assert_eq!(options.mode, Some(opencode_tui::cli::CliMode::Plan));
}

#[test]
fn startup_options_do_not_consume_subcommands_or_enable_approval() {
    for args in [
        vec!["--fork"],
        vec!["tui", "-c", "-s", "11111111-2222-3333-4444-555555555555"],
        vec!["-p", "   "],
        vec!["-p", "\x1b[2J"],
        vec!["-c", "-p", "private\u{202e}text"],
        vec!["tui", "--auto"],
        vec!["--agent", "coach", "run", "hello"],
    ] {
        assert!(
            Cli::try_parse_from(["opencode-rs"].into_iter().chain(args.clone())).is_err(),
            "{args:?}"
        );
    }
    let parsed = Cli::try_parse_from(["opencode-rs", "run", "hello", "--auto"]).unwrap();
    assert!(matches!(parsed.command,Some(Command::Run(options)) if options.yes));
}

fn launch_command(root: &std::path::Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
    cmd.env("HOME", root)
        .env("USERPROFILE", root)
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("APPDATA", root.join("cfg"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("LOCALAPPDATA", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env_remove("OPENCODE_RS_MODELS")
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY");
    cmd
}

fn selection_error(root: &std::path::Path, args: &[&str], code: i32) -> String {
    let output = launch_command(root)
        .current_dir(root)
        .args(args)
        .args(["-p", "PRIVATE_DRAFT"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    assert!(output.stdout.is_empty(), "{args:?} {output:?}");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        !text.contains("PRIVATE_DRAFT") && !text.contains('\x1b'),
        "{text}"
    );
    text
}

#[test]
fn fresh_interactive_commands_wait_for_a_terminal_before_creating_profile_or_log() {
    for command in [&[][..], &["tui"], &["mini"]] {
        let lab = tempdir().unwrap();
        let root = lab.path();
        // Terminal validation still precedes configuration on a fresh launch.
        std::fs::write(root.join("opencode.toml"), "damaged = [").unwrap();
        for extra in [&[][..], &["--model", "missing"], &["--agent", "missing"]] {
            let detail = selection_error(root, &[command, extra].concat(), 1);
            assert!(detail.contains("requires a terminal"), "{detail}");
            for name in ["data", "state", "cfg"] {
                assert!(!root.join(name).exists(), "{name}");
            }
        }
        let detail = selection_error(root, &[command, &["--log-level", "debug"]].concat(), 1);
        assert!(detail.contains("requires a terminal"), "{detail}");
        let log = std::fs::read_to_string(root.join("state/opencode-rs/debug.log")).unwrap();
        assert!(log.contains("Local CLI diagnostics enabled") && !log.contains("PRIVATE_DRAFT"));
        assert!(!root.join("data").exists());
    }
}

#[test]
fn fresh_interactive_commands_check_an_existing_store_without_adopting_it() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    let directory = root.join("data/opencode-rs");
    std::fs::create_dir_all(&directory).unwrap();
    let db = directory.join("opencode.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE private_data(value TEXT);")
        .unwrap();
    let original = std::fs::read(&db).unwrap();
    for command in [&[][..], &["tui"], &["mini"]] {
        let detail = selection_error(root, command, 1);
        assert!(
            detail.contains("Cannot open local session history"),
            "{detail}"
        );
        assert!(!detail.contains("private") && !detail.contains(&*root.to_string_lossy()));
        assert_eq!(std::fs::read(&db).unwrap(), original);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        assert!(!root.join("state").exists());
    }
}

#[test]
fn missing_interactive_sessions_fail_before_startup_and_only_log_when_requested() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    std::fs::write(root.join("opencode.toml"), "invalid = [").unwrap();
    let missing = uuid::Uuid::new_v4().to_string();
    for args in [
        &["--session", &missing][..],
        &["tui", "-s", &missing, "--fork"],
        &["mini", "--session", &missing],
        &["-s", &missing, "--agent", "missing-agent"],
    ] {
        let error = selection_error(root, args, 1);
        assert!(
            error.contains("was not found") && error.contains(&missing),
            "{error}"
        );
        assert!(!error.contains("missing-agent"));
    }
    for args in [
        &["-c"][..],
        &["tui", "--continue", "--fork"],
        &["mini", "-c", "--fork"],
    ] {
        let error = selection_error(root, args, 1);
        assert!(error.contains("no sessions to continue"), "{error}");
    }
    for name in ["data", "state", "cfg"] {
        assert!(!root.join(name).exists(), "{name}");
    }
    let error = selection_error(root, &["--session", &missing, "--log-level", "debug"], 1);
    assert!(error.contains("was not found"), "{error}");
    let log = std::fs::read_to_string(root.join("state/opencode-rs/debug.log")).unwrap();
    assert!(log.contains("Local CLI diagnostics enabled") && !log.contains("PRIVATE_DRAFT"));
    assert!(!root.join("data").exists());
}

#[test]
fn malformed_session_selectors_do_not_echo_pasted_text_or_start_a_runtime() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    for invalid in [
        "PASTED\nSECOND_LINE",
        "PASTED\u{1b}]2;renamed\u{7}",
        "/Users/PASTED/work",
        "ses_PASted/name",
        "pastedidentifierthatistoolong",
        "sk-redacted",
        "ghp_redacted",
        "PASTED\u{202e}value",
    ] {
        for prefix in [
            &["-s"][..],
            &["tui", "--session"],
            &["mini", "-s"],
            &["run", "-s"],
            &["session", "lineage"],
            &["export"],
        ] {
            let output = launch_command(root)
                .current_dir(root)
                .args(prefix)
                .arg(invalid)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(2), "{prefix:?}");
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(
                error.contains("Invalid session ID") && error.contains("invalid value"),
                "{error}"
            );
            for text in [
                "PASTED",
                "PASted",
                "SECOND_LINE",
                "pasted",
                "redacted",
                "renamed",
                "\u{202e}",
                "\x1b",
            ] {
                assert!(!error.contains(text), "{error}");
            }
        }
    }
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn malformed_interactive_session_ids_keep_usage_errors_without_startup() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    for args in [
        &["-s", "bad_id"][..],
        &["tui", "--session", "bad_id", "--log-level", "debug"],
        &["mini", "-s", "bad_id"],
    ] {
        let error = selection_error(root, args, 2);
        assert!(
            error.contains("invalid value") && error.contains("Invalid session ID: bad_id"),
            "{error}"
        );
        assert!(
            error.contains("--session") && error.contains("UUID"),
            "{error}"
        );
    }
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn interactive_selection_preserves_damaged_or_detached_history_on_lookup_failure() {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let lab = tempdir().unwrap();
        let root = lab.path();
        let paths = ConfigPaths::from_roots(
            root.join("cfg"),
            root.join("data"),
            canonicalize_workspace(root).unwrap(),
        );
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let broken = paths.data_dir.join(format!("opencode.db{suffix}"));
        std::fs::write(&broken, "PRIVATE_HISTORY").unwrap();
        let missing = uuid::Uuid::new_v4().to_string();
        for args in [
            &["--session", &missing][..],
            &["tui", "-c"],
            &["mini", "-s", &missing, "--agent", "missing-agent"],
        ] {
            let detail = selection_error(root, args, 1);
            assert!(
                detail.contains("Cannot open local session history"),
                "{detail}"
            );
            assert!(
                !detail.contains("PRIVATE_HISTORY") && !detail.contains(&*root.to_string_lossy())
            );
            assert_eq!(std::fs::read(&broken).unwrap(), b"PRIVATE_HISTORY");
            assert_eq!(std::fs::read_dir(&paths.data_dir).unwrap().count(), 1);
            assert!(!root.join("state").exists());
        }
    }
}

#[test]
fn corrupt_interactive_selection_never_prints_the_stored_value_or_becomes_a_draft() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    let paths = ConfigPaths::from_roots(
        root.join("cfg"),
        root.join("data"),
        canonicalize_workspace(root).unwrap(),
    );
    let path = database_path(&paths);
    let repo = SqliteRepository::open(&path).unwrap();
    let id = repo
        .create_session(&NewSession::new(
            normalize_path(&paths.workspace_root),
            "test",
        ))
        .unwrap()
        .id
        .to_string();
    drop(repo);
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.execute("UPDATE sessions SET mode='PRIVATE_MODE'", [])
            .unwrap(),
        1
    );
    for args in [
        &["--session", &id][..],
        &["tui", "--continue"],
        &["mini", "-s", &id, "--fork"],
    ] {
        let detail = selection_error(root, args, 1);
        assert!(
            detail.contains("Cannot open local session history"),
            "{detail}"
        );
        assert!(!detail.contains("PRIVATE_MODE") && !detail.contains("no sessions to continue"));
    }
    assert!(!root.join("state").exists());
    let mode: String = conn
        .query_row("SELECT mode FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "PRIVATE_MODE");
}

#[test]
fn redirected_empty_continue_remains_a_preflight_error_without_creating_a_draft() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    let dir = root.join("project");
    std::fs::create_dir(&dir).unwrap();
    let paths = ConfigPaths::from_roots(
        root.join("cfg"),
        root.join("data"),
        canonicalize_workspace(&dir).unwrap(),
    );
    std::fs::write(&paths.project_config, "invalid = [").unwrap();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    for args in [
        vec!["-c"],
        vec!["tui", "--continue"],
        vec!["mini", "--continue"],
        vec!["--continue", "--fork"],
    ] {
        let output = launch_command(root)
            .current_dir(&dir)
            .args(args)
            .args(["-p", "PRIVATE_DRAFT"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("no sessions to continue"), "{error}");
        assert!(!error.contains("PRIVATE_DRAFT"));
    }
    assert!(db.list_sessions().unwrap().is_empty());
    assert!(!root.join("state").exists());
}

#[test]
fn interactive_rejects_foreign_and_worker_sessions_before_loading_project_config() {
    let lab = tempdir().unwrap();
    let root = lab.path();
    let dir = root.join("here");
    std::fs::create_dir(&dir).unwrap();
    let paths = ConfigPaths::from_roots(
        root.join("cfg"),
        root.join("data"),
        canonicalize_workspace(&dir).unwrap(),
    );
    std::fs::write(&paths.project_config, "invalid = [").unwrap();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let key = normalize_path(&paths.workspace_root);
    let parent = db.create_session(&NewSession::new(&key, "model")).unwrap();
    let worker = db
        .create_session(&NewSession::new(&key, "model").with_parent_id(parent.id))
        .unwrap();
    let foreign = db
        .create_session(&NewSession::new("elsewhere", "model"))
        .unwrap();
    db.set_session_archived(parent.id, true).unwrap();
    for (selection, reason) in [
        (
            vec!["--session".to_string(), foreign.id.to_string()],
            "different workspace",
        ),
        (
            vec!["-s".to_string(), worker.id.to_string()],
            "top-level session",
        ),
        (vec!["-c".to_string()], "archived"),
        (
            vec!["-s".to_string(), uuid::Uuid::new_v4().to_string()],
            "was not found",
        ),
        // A specific archived chat is still a valid selection. With
        // redirected output it reaches the terminal check, never the fork.
        (
            vec!["--session".to_string(), parent.id.to_string()],
            "requires a terminal",
        ),
    ] {
        let output = launch_command(root)
            .current_dir(root)
            .arg(&dir)
            .args(selection)
            .arg("--fork")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }
    assert!(!root.join("state").exists());
    assert_eq!(db.list_sessions().unwrap().len(), 3);
}

#[test]
fn mini_replay_defaults_and_flags_preserve_interactive_launch_validation() {
    let parsed = Cli::try_parse_from(["opencode-rs", "mini", "-c", "--fork", "--replay"]).unwrap();
    let Some(Command::Mini(options)) = parsed.command else {
        panic!("expected mini")
    };
    assert!(options.interactive.resume && options.interactive.fork && options.replay);
    assert!(options.replay_limit.is_none());
    assert_eq!(options.effective_replay_limit(None), 200);
    assert_eq!(options.effective_replay_limit(Some(0)), 200);
    assert_eq!(options.effective_replay_limit(Some(10)), 10);
    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "mini",
        "--no-replay",
        "--replay-limit",
        "1",
        "-p",
        "hello",
    ])
    .unwrap();
    let Some(Command::Mini(options)) = parsed.command else {
        panic!("expected mini")
    };
    assert!(options.no_replay);
    assert_eq!(options.replay_limit.unwrap().get(), 1);
    assert_eq!(options.effective_replay_limit(None), 0);
    assert_eq!(options.interactive.prompt.as_deref(), Some("hello"));
    for invalid in [
        vec!["--replay", "--no-replay"],
        vec!["--quiet", "--show-steps"],
        vec!["--replay-limit", "0"],
        vec!["--replay-limit", "-1"],
        vec!["--replay-limit", "abc"],
        vec!["--fork"],
        vec!["--auto"],
        vec![
            "--continue",
            "--session",
            "11111111-2222-3333-4444-555555555555",
        ],
    ] {
        assert!(
            Cli::try_parse_from(["opencode-rs", "mini"].into_iter().chain(invalid.clone()))
                .is_err(),
            "{invalid:?}"
        );
    }
}

#[test]
fn mini_replay_preserves_explicit_200_and_does_not_enable_scrollback() {
    for flags in [vec![], vec!["--show-steps"], vec!["--quiet"]] {
        let cli = Cli::try_parse_from(
            ["opencode-rs", "mini"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
        .unwrap();
        let Some(Command::Mini(args)) = cli.command else {
            panic!("expected mini")
        };
        assert!(!args.scrollback);
        assert_eq!(args.show_steps, flags.contains(&"--show-steps"));
        assert_eq!(args.quiet, flags.contains(&"--quiet"));
        assert_eq!(args.effective_replay_limit(None), 200);
        assert_eq!(args.effective_replay_limit(Some(0)), 0);
        assert_eq!(args.effective_replay_limit(Some(10)), 10);
    }
    for n in [1, 7, 200, 500] {
        let cli =
            Cli::try_parse_from(["opencode-rs", "mini", "--replay-limit", &n.to_string()]).unwrap();
        let Some(Command::Mini(args)) = cli.command else {
            panic!("expected mini")
        };
        assert_eq!(args.effective_replay_limit(None), n);
        assert_eq!(args.effective_replay_limit(Some(0)), n);
        assert_eq!(args.effective_replay_limit(Some(10)), n);
        assert!(!args.scrollback);
    }
}

#[test]
fn auto_is_explicit_on_the_root_or_run_and_cannot_leak_to_other_subcommands() {
    assert!(!Cli::try_parse_from(["opencode-rs"]).unwrap().auto);
    for flag in ["--auto", "--yolo", "--dangerously-skip-permissions"] {
        let root = Cli::try_parse_from(["opencode-rs", flag, "-p", "ask"]).unwrap();
        assert!(root.command.is_none() && root.auto);
        assert_eq!(root.interactive.prompt.as_deref(), Some("ask"));
        let run = Cli::try_parse_from(["opencode-rs", "run", flag, "ask"]).unwrap();
        assert!(!run.auto);
        assert!(matches!(run.command,Some(Command::Run(options)) if options.yes));
        for args in [
            ["opencode-rs", "mini", flag],
            ["opencode-rs", "tui", flag],
            ["opencode-rs", flag, "models"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
    }
}

#[test]
fn mini_scrollback_requires_explicit_opt_in_and_preserves_replay_flags() {
    let parsed = Cli::try_parse_from(["opencode-rs", "mini"]).unwrap();
    assert!(matches!(parsed.command, Some(Command::Mini(options)) if !options.scrollback));
    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "mini",
        "--scrollback",
        "--no-replay",
        "-p",
        "hello",
    ])
    .unwrap();
    let Some(Command::Mini(options)) = parsed.command else {
        panic!("expected Mini")
    };
    assert!(options.scrollback && options.no_replay);
    assert_eq!(options.interactive.prompt.as_deref(), Some("hello"));
    let parsed = Cli::try_parse_from([
        "opencode-rs",
        "mini",
        "--scrollback",
        "--continue",
        "--replay-limit",
        "7",
    ])
    .unwrap();
    assert!(
        matches!(parsed.command, Some(Command::Mini(options)) if options.scrollback && options.replay_limit.is_some_and(|limit|limit.get()==7) && options.interactive.resume)
    );
    for cmd in [
        vec!["--scrollback"],
        vec!["tui", "--scrollback"],
        vec!["run", "--scrollback"],
        vec!["mini", "--scrollback", "--auto"],
    ] {
        assert!(Cli::try_parse_from(["opencode-rs"].into_iter().chain(cmd)).is_err());
    }
    let help = Cli::try_parse_from(["opencode-rs", "mini", "--help"])
        .unwrap_err()
        .to_string();
    assert!(
        help.contains("--scrollback") && help.contains("outlive") && help.contains("starting chat")
    );
}

#[test]
fn color_flags_apply_only_to_interactive_launches() {
    use opencode_tui::tui::theme::ColorMode;
    for prefix in [
        vec!["opencode-rs"],
        vec!["opencode-rs", "tui"],
        vec!["opencode-rs", "mini"],
    ] {
        for (flag, mono, color) in [
            ("--mono", true, None),
            ("--no-color", true, None),
            ("--color", false, Some(ColorMode::Always)),
            ("--color=always", false, Some(ColorMode::Always)),
            ("--color=never", false, Some(ColorMode::Never)),
            ("--color=auto", false, Some(ColorMode::Auto)),
            ("--color=light", false, Some(ColorMode::Light)),
            ("--color=system", false, Some(ColorMode::System)),
        ] {
            let cli = Cli::try_parse_from(prefix.iter().copied().chain([flag, "."])).unwrap();
            let options = match cli.command {
                None => cli.interactive,
                Some(Command::Tui(tui)) => tui,
                Some(Command::Mini(mini)) => mini.interactive,
                _ => panic!("expected interactive"),
            };
            assert_eq!(options.mono, mono);
            assert_eq!(options.color, color);
            assert_eq!(
                options.directory,
                Some(canonicalize_workspace(std::path::Path::new(".")).unwrap())
            );
        }
        assert!(Cli::try_parse_from(prefix.iter().copied().chain(["--mono", "--color"])).is_err());
        assert!(Cli::try_parse_from(prefix.iter().copied().chain(["--color=invalid"])).is_err());
    }
    let cli = Cli::try_parse_from(["opencode-rs", "run", "--json", "fixture"]).unwrap();
    assert!(matches!(cli.command,Some(Command::Run(args)) if args.json));
    for args in [
        ["run", "--mono", "--json", "fixture"],
        ["--mono", "run", "--json", "fixture"],
        ["run", "--color=always", "--json", "fixture"],
    ] {
        assert!(
            Cli::try_parse_from(["opencode-rs"].into_iter().chain(args)).is_err(),
            "{args:?}"
        );
    }
}

#[test]
fn mini_explains_redirected_input_and_refuses_to_run_a_pipe_without_terminal_output() {
    use std::io::Write;
    use std::process::Stdio;
    let help = Cli::try_parse_from(["opencode-rs", "mini", "--help"])
        .unwrap_err()
        .to_string();
    assert!(
        help.contains("redirected UTF-8 text")
            && help.contains("1 MiB")
            && help.contains("--prompt"),
        "{help}"
    );
    let temp = tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let paths = ConfigPaths::from_roots(
        root.join("config"),
        root.join("data"),
        canonicalize_workspace(&project).unwrap(),
    );
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    for command in ["mini", "tui"] {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .current_dir(&project)
            .args([command, "--prompt", "PRIVATE_FLAG"])
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("APPDATA", root.join("config"))
            .env("LOCALAPPDATA", root.join("data"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(error) = child.stdin.take().unwrap().write_all(b"PRIVATE_PIPE") {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.stdout.is_empty()
                && stderr.contains("requires a terminal")
                && !stderr.contains("PRIVATE"),
            "{out:?}"
        );
        assert!(db.list_sessions().unwrap().is_empty());
    }
}

#[test]
fn missing_named_launch_needs_a_prompt_and_never_forks_a_missing_source() {
    let lab = tempdir().unwrap();
    for args in [
        &["--session", "ses_missing"][..],
        &["tui", "-s", "ses_missing"],
        &["mini", "--session", "ses_missing"],
    ] {
        let output = launch_command(lab.path())
            .current_dir(lab.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?} {output:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("Named session not found") && error.contains("--prompt"),
            "{error}"
        );
    }
    let fork = selection_error(lab.path(), &["tui", "-s", "ses_missing", "--fork"], 1);
    assert!(fork.contains("existing named session") && !fork.contains("PRIVATE_DRAFT"));
    for invalid in ["ses_", "ses_../other", "ses_under score", "ses_a/b"] {
        let error = selection_error(lab.path(), &["mini", "-s", invalid], 2);
        assert!(error.contains("invalid value"), "{error}");
    }
    assert_eq!(std::fs::read_dir(lab.path()).unwrap().count(), 0);
}
