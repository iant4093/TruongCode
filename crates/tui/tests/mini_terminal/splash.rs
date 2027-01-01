use super::*;

const HEADER: &str = "TruongCode Mini";
const LABEL: &str = "Compiler audit";

#[test]
fn mini_splash_requires_both_explicit_mini_flags() {
    use clap::Parser;
    use opencode_tui::cli::{Cli, Command as Subcommand};
    for args in [
        vec!["opencode-rs", "mini", "--splash"],
        vec!["opencode-rs", "tui", "--scrollback", "--splash"],
        vec!["opencode-rs", "--splash"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
    let parsed = Cli::try_parse_from(["opencode-rs", "mini", "--scrollback"]).unwrap();
    assert!(
        matches!(parsed.command, Some(Subcommand::Mini(args)) if args.scrollback && !args.splash)
    );
}

fn fixture(root: &Path, args: &[&str], title: &str) -> (Command, SqliteRepository, uuid::Uuid) {
    let (mut cmd, id) =
        Pty::session_fixture(root, "http://127.0.0.1:1", args, None, None, None, None);
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    db.update_session_title(id, title).unwrap();
    cmd.args(["-s", &id.to_string()]);
    (cmd, db, id)
}

#[test]
fn mini_splash_names_only_the_reviewed_chat_once_and_prints_an_exact_resume_line() {
    for width in [70, 120] {
        let root = tempfile::tempdir().unwrap();
        let (cmd, db, id) = fixture(root.path(), &["mini", "--scrollback", "--splash"], LABEL);
        let mut term = Pty::attach_with_size(cmd, false, geometry(24, width));
        term.wait("RECENT_REPLY");
        term.wait("Scrollback on");
        let resume = format!("opencode-rs mini --session {id}");
        assert!(!String::from_utf8_lossy(&term.bytes).contains(&resume));
        term.send(F12);
        term.wait(ENTER);
        term.wait("Ask or type /");
        term.send(F12);
        term.wait("Scrollback on");
        term.resize(26, width);
        term.wait("Scrollback on");
        term.shutdown();
        let text = Pty::primary(&term.bytes);
        let header = format!("{HEADER} · {LABEL}\r\n");
        assert_eq!(text.matches(&header).count(), 1, "{text:?}");
        assert!(text.find(&header).unwrap() < text.find("older_reply").unwrap());
        assert_eq!(text.matches("RECENT_REPLY").count(), 1);
        assert_eq!(text.matches(&resume).count(), 1);
        assert!(text.find(&resume).unwrap() > text.find("again to quit").unwrap());
        let exit = if width >= 100 {
            format!("{LABEL} · {resume}")
        } else {
            resume
        };
        assert!(text.contains(&format!("\x1b[J{exit}\r\n")), "{text:?}");
        assert!(!text.contains("private_question") && !text.contains("private_followup"));
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}

#[test]
fn mini_splash_keeps_hidden_partial_unnamed_and_sensitive_chats_anonymous() {
    for (title, flags) in [
        (LABEL, &["--no-replay"][..]),
        (LABEL, &["--replay-limit", "1"]),
        ("", &[]),
        ("private_question", &[]),
        ("private_quest", &[]),
        ("Password reset", &[]),
        (KEY, &[]),
        ("bad\u{202e}title", &[]),
        ("bad\nTITLE", &[]),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut args = vec!["mini", "--scrollback", "--splash"];
        args.extend_from_slice(flags);
        let (cmd, _, id) = fixture(root.path(), &args, title);
        let mut term = Pty::attach(cmd, false);
        term.wait("Scrollback on");
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        assert_eq!(public.matches(HEADER).count(), 1);
        assert!(public.contains(&format!("{HEADER}\r\n")));
        assert!(!public.contains(&id.to_string()));
        assert!(!public.contains("mini --session"));
        assert!(title.is_empty() || !public.contains(title));
        if flags.contains(&"--no-replay") {
            assert!(!public.contains("RECENT_REPLY"));
        }
        assert!(!public.contains("private_question"));
    }
    let root = tempfile::tempdir().unwrap();
    let (cmd, _) = Pty::session_fixture(
        root.path(),
        "http://127.0.0.1:1",
        &["mini", "--scrollback", "--splash"],
        None,
        None,
        None,
        None,
    );
    let mut term = Pty::attach(cmd, false);
    term.wait("Scrollback on");
    let public = term.quit();
    assert_eq!(public.matches(HEADER).count(), 1);
    assert!(!public.contains("mini --session"));
}

#[test]
fn mini_splash_never_moves_an_unsupported_screen_or_cancelled_quit_to_shell_history() {
    for dumb in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (mut command, _, id) =
            fixture(root.path(), &["mini", "--scrollback", "--splash"], LABEL);
        if dumb {
            command.env("TERM", "dumb");
        }
        let mut term = Pty::attach(command, false);
        if dumb {
            term.wait(ENTER);
            term.wait("Ask or type /");
        } else {
            term.wait("Scrollback on");
            term.send(b"\x03");
            term.wait("again to quit");
            term.send(b"\x1b[200~PRIVATE_CANCEL\x1b[201~");
            term.wait("PRIVATE_CANCEL");
        }
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        assert_eq!(public.contains(HEADER), !dumb);
        assert_eq!(public.contains(LABEL), !dumb);
        assert!(!public.contains(&id.to_string()));
        assert!(!public.contains("mini --session"));
        assert!(!public.contains("PRIVATE_CANCEL"));
    }
}

#[test]
fn mini_splash_never_resumes_from_a_stale_or_unreviewed_terminal() {
    for case in [
        "default", "archive", "rename", "private", "narrow", "signal",
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut args = vec!["mini", "--scrollback"];
        if case != "default" {
            args.push("--splash");
        }
        let (cmd, db, id) = fixture(root.path(), &args, LABEL);
        let mut term = Pty::attach(cmd, false);
        term.wait("Scrollback on");
        match case {
            "archive" => db.set_session_archived(id, true).unwrap(),
            "rename" => {
                db.update_session_title(id, "unreviewed").unwrap();
            }
            "private" => {
                term.send(F12);
                term.wait(ENTER);
                term.wait("Ask or type /");
            }
            "narrow" => {
                term.resize(16, 58);
                term.wait("Scrollback on");
            }
            "signal" => {
                term.send(b"\x03");
                term.wait("again to quit");
                signal_owned_terminal(&mut term, libc::SIGTERM);
            }
            _ => {}
        }
        if case == "signal" {
            let deadline = Instant::now() + Duration::from_secs(12);
            while term.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline);
                term.pump();
            }
            while term.pump() {}
            assert_eq!(term.child.wait().unwrap().code(), Some(128 + libc::SIGTERM));
            assert_eq!(flags(&term.slave), term.initial);
        } else {
            term.shutdown();
        }
        let public = Pty::primary(&term.bytes);
        assert_eq!(public.contains(HEADER), case != "default");
        assert_eq!(
            public.matches(LABEL).count(),
            usize::from(case != "default")
        );
        assert!(!public.contains(&id.to_string()), "{case}");
        assert!(!public.contains("mini --session"));
        assert!(!public.contains("unreviewed"));
    }
}

#[test]
fn private_resume_hint_is_opt_in_and_reopens_only_the_primary_after_terminal_restore() {
    for entry in ["tui", "mini", "root"] {
        let root = tempfile::tempdir().unwrap();
        let mut args = Vec::new();
        if entry != "root" {
            args.push(entry);
        }
        args.push("--resume-hint");
        let (cmd, db, id) = fixture(root.path(), &args, LABEL);
        let mut term = Pty::attach(cmd, false);
        term.wait("RECENT_REPLY");
        let layout = if entry == "mini" { "mini" } else { "tui" };
        let command = format!("opencode-rs {layout} --session {id}");
        assert!(!String::from_utf8_lossy(&term.bytes).contains(&command));
        term.send(b"\x03");
        term.wait("again to quit");
        term.send(b"\x03");
        let deadline = Instant::now() + Duration::from_secs(12);
        while term.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            term.pump();
        }
        while term.pump() {}
        assert!(term.child.wait().unwrap().success());
        assert_eq!(flags(&term.slave), term.initial);
        let public = Pty::primary(&term.bytes);
        assert!(
            public.contains(&format!(
                "TruongCode{} - {LABEL}",
                if entry == "mini" { " Mini" } else { "" }
            )),
            "{entry} {public:?}"
        );
        assert_eq!(public.matches(&command).count(), 1, "{public:?}");
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(raw.rfind(LEAVE) < raw.find(&command));
        assert!(
            !public.contains("private_question")
                && !public.contains("private_followup")
                && !public.contains("RECENT_REPLY")
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}

#[test]
fn private_resume_hint_is_withheld_for_stale_private_or_interrupted_chats() {
    for case in [
        "default",
        "default-mini",
        "quiet",
        "rename",
        "archive",
        "small",
        "draft",
        "unsafe",
        "signal",
        "partial",
        "dumb",
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut args = if case == "partial" {
            vec!["mini", "--replay-limit", "1"]
        } else if case == "default-mini" {
            vec!["mini"]
        } else if case == "quiet" {
            vec!["mini", "--quiet"]
        } else {
            vec!["tui"]
        };
        if !case.starts_with("default") {
            args.push("--resume-hint");
        }
        let title = if case == "unsafe" {
            "private_question"
        } else {
            LABEL
        };
        let (mut cmd, db, id) = fixture(root.path(), &args, title);
        if case == "dumb" {
            cmd.env("TERM", "dumb");
        }
        let mut term = Pty::attach_with_size(
            cmd,
            false,
            geometry(30, if case == "small" { 50 } else { 120 }),
        );
        term.wait("RECENT_REPLY");
        match case {
            "archive" => db.set_session_archived(id, true).unwrap(),
            "rename" => {
                db.update_session_title(id, "unreviewed").unwrap();
            }
            "draft" => {
                term.send(b"\x1b[200~PRIVATE_DRAFT\x1b[201~");
                term.wait_for_draft_frame("PRIVATE_DRAFT");
            }
            _ => {}
        }
        if case == "signal" {
            term.send(b"\x03");
            term.wait("again to quit");
            signal_owned_terminal(&mut term, libc::SIGTERM);
            let deadline = Instant::now() + Duration::from_secs(12);
            while term.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline);
                term.pump();
            }
            while term.pump() {}
            assert_eq!(term.child.wait().unwrap().code(), Some(128 + libc::SIGTERM));
            assert_eq!(flags(&term.slave), term.initial);
        } else {
            term.shutdown();
        }
        let public = Pty::primary(&term.bytes);
        for hidden in [
            &id.to_string(),
            "--session",
            title,
            "unreviewed",
            "PRIVATE_DRAFT",
        ] {
            assert!(!public.contains(hidden), "{case} {public:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_chat_resume_hint_names_only_a_reviewed_title_after_exiting_the_private_screen() {
    const PROMPT: &str = "Private first prompt";
    for mode in ["tui", "mini"] {
        for generated in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let (mut cmd, db, turns, defaults) = continue_fixture(root, true).await;
            let title_path = root.join("title.jsonl");
            // A text-only reply, or a non-retryable error to exercise the local
            // fallback. The ordinary chat reply is identical in both cases.
            let tape = approval_cassette("read", serde_json::json!({}));
            let response = if generated {
                tape.lines().last().unwrap()
            } else {
                r#"{"status":400}"#
            };
            fs::write(&title_path, response).unwrap();
            let titles = MockCassetteServer::start(title_path).await;
            let catalog = root.join("models.toml");
            let models = fs::read_to_string(&catalog).unwrap();
            fs::write(
                &catalog,
                models.replace(defaults.base_url(), titles.base_url()),
            )
            .unwrap();
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("empty-data"),
                cmd.get_current_dir().unwrap(),
            );
            fs::write(
                paths.data_dir.join("tui-view.json"),
                r#"{"terminal_title":true}"#,
            )
            .unwrap();
            cmd.args([mode, "--resume-hint", "--show-chat-title"]);
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["fixture"]);
            term.send(PROMPT.as_bytes());
            screen.wait(&mut term, &[PROMPT]);
            term.send(b"\r");
            screen.wait(&mut term, &["All done", "● ready"]);
            if generated {
                term.wait("\x1b]2;TruongCode - All done\x07");
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            let row = loop {
                let rows = db.list_sessions().unwrap();
                assert_eq!(rows.len(), 1);
                if rows[0].title == if generated { "All done" } else { PROMPT } {
                    break rows[0].clone();
                }
                assert!(Instant::now() < deadline, "{}", rows[0].title);
                term.pump();
            };
            let resume = format!("opencode-rs {mode} --session {}", row.id);
            assert!(!String::from_utf8_lossy(&term.bytes).contains(&resume));
            term.shutdown();
            let history = Pty::primary(&term.bytes);
            let label = if generated { "All done" } else { "New session" };
            let brand = if mode == "mini" { HEADER } else { "TruongCode" };
            assert!(
                history.contains(&format!("{brand} - {label}")),
                "{mode} {history:?}"
            );
            assert_eq!(history.matches(&resume).count(), 1);
            assert!(!history.contains(PROMPT) && !history.contains("e2e-bash-ok"));
            let wire = String::from_utf8_lossy(&term.bytes);
            assert!(wire.rfind(LEAVE) < wire.find(&resume));
            assert!(!wire.contains(&format!("\x1b]2;TruongCode - {PROMPT}")));
            assert_eq!(db.load_messages(row.id).unwrap().len(), 2);
            assert_eq!(turns.request_count(), 1);
            assert_eq!(titles.request_count(), 1);
            assert_eq!(defaults.request_count(), 0);
            titles.shutdown().await;
            defaults.shutdown().await;
            turns.shutdown().await;
        }
    }
}
