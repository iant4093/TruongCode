use super::*;

fn launch(root: &Path, paths: &ConfigPaths, args: &[&str], pipe: bool, ignore_hangup: bool) -> Pty {
    let mut cmd = export_command(root, &paths.workspace_root, args);
    // SAFETY: signal is async-signal-safe. Change only this child between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            let hangup = if ignore_hangup {
                libc::SIG_IGN
            } else {
                libc::SIG_DFL
            };
            if libc::signal(libc::SIGHUP, hangup) == libc::SIG_ERR
                || libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Pty::attach(cmd, pipe)
}

fn seed(paths: &ConfigPaths) {
    let db = SqliteRepository::open(database_path(paths)).unwrap();
    let row = db
        .create_session(
            &NewSession::new(normalize_path(&paths.workspace_root), "test")
                .with_title("ORIGINAL_CHOICE"),
        )
        .unwrap();
    db.append_message(&Message::text(
        row.id,
        Role::User,
        "PRIVATE_BODY",
        row.created_at,
    ))
    .unwrap();
}

fn restored(term: &Pty) {
    let screen = String::from_utf8_lossy(&term.bytes);
    assert_eq!(screen.matches(LEAVE).count(), 1);
    let (alt, primary) = screen.split_once(LEAVE).unwrap();
    assert!(alt.contains("\x1b[?25h") && alt.contains("\x1b[?2004l"));
    assert!(!primary.contains("ORIGINAL_CHOICE"));
    assert!(!screen.contains("PRIVATE_BODY"));
    assert!(!screen.contains("Interrupted"));
}

#[test]
fn redirected_session_export_signal_has_no_output_or_cancellation_receipt() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    let mut term = launch(root.path(), &paths, &["session", "export"], true, false);
    term.wait("ORIGINAL_CHOICE");
    assert_ne!(flags(&term.slave), term.initial);
    signal_owned_terminal(&mut term, libc::SIGTERM);
    assert!(finish_export(&mut term, 143).is_empty());
    restored(&term);
    assert!(!Pty::primary(&term.bytes).contains("Cancelled"));
    assert!(!root.path().join("state").exists());
}

#[test]
fn redirected_export_signal_restores_before_exit_even_during_an_incomplete_paste() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let mut term = launch(
            root.path(),
            &paths,
            &["session", "export", "--pick"],
            true,
            false,
        );
        term.wait("ORIGINAL_CHOICE");
        assert_ne!(flags(&term.slave), term.initial);
        if signal == libc::SIGHUP {
            term.send(b"\x1b[200~PARTIAL_PRIVATE");
            let until = Instant::now() + Duration::from_millis(130);
            while Instant::now() < until {
                term.pump();
            }
        }
        signal_owned_terminal(&mut term, signal);
        assert!(finish_export(&mut term, 128 + signal).is_empty());
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PARTIAL_PRIVATE"));
        restored(&term);
    }
}

#[test]
fn wizard_signal_never_dispatches_and_inherited_ignored_hangup_is_preserved() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    let out = root.path().join("no-export.json");
    let mut term = launch(
        root.path(),
        &paths,
        &[
            "session",
            "export",
            "--wizard",
            "--json",
            "-o",
            out.to_str().unwrap(),
        ],
        true,
        true,
    );
    term.wait("F10 Review");
    signal_owned_terminal(&mut term, libc::SIGHUP);
    term.send(b"\x1b[21~");
    term.wait("Run this command");
    signal_owned_terminal(&mut term, libc::SIGTERM);
    assert!(finish_export(&mut term, 143).is_empty());
    assert!(!out.exists());
    restored(&term);
}

#[test]
fn pager_signal_restores_private_screen() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    let mut term = launch(root.path(), &paths, &["session", "list"], false, false);
    term.wait("q quit");
    signal_owned_terminal(&mut term, libc::SIGHUP);
    wait_for_export_exit(&mut term, 129);
    restored(&term);
}

#[test]
fn masked_input_signal_after_picker_does_not_leak_or_persist_the_secret() {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let root = tempfile::tempdir().unwrap();
        let paths = export_workspace(root.path());
        let mut term = launch(root.path(), &paths, &["auth", "login"], false, false);
        term.wait("Provider number or ID");
        term.send(b"openai\r");
        term.wait("API key for provider `openai`");
        assert_ne!(flags(&term.slave), term.initial);
        term.send(b"PARTIAL_PRIVATE");
        term.pump();
        signal_owned_terminal(&mut term, signal);
        wait_for_export_exit(&mut term, 128 + signal);
        assert!(!paths.auth_file.exists());
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PARTIAL_PRIVATE"));
        restored(&term);
    }
}
