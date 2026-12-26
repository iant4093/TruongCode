use super::*;
#[test]
fn terminal_session_overview_stays_private_and_restores_the_caret_in_both_layouts() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:1";
        let mut term = if mini {
            Pty::launch(root.path(), url, &["--no-replay"])
        } else {
            Pty::launch_mode(root.path(), url, &["tui"], None, None)
        };
        term.wait(if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        });
        term.send(b"PRIVATE_OVERVIEW_DRAFT\x1b[D");
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["PRIVATE_OVERVIEW_DRAFT"]);
        term.send(b"\x18=");
        screen.wait(
            &mut term,
            &[
                "Session overview",
                "Session usage",
                "MCP servers",
                "Esc close",
            ],
        );
        term.send(b"\x1b[200~/clear\x1b[201~\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_OVERVIEW_DRAFT"],
            &["Session overview", "Session usage"],
        );
        term.send(b"X");
        screen.wait(&mut term, &["PRIVATE_OVERVIEW_DRAFXT"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "Session overview",
            "Session usage",
            "MCP servers",
            "PRIVATE_OVERVIEW_DRAF",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
    }
}
