use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_review_rejects_buffered_blurred_and_clipped_confirmation() {
    for layout in ["tui", "mini"] {
        for (draft, text) in [(false, "exit"), (true, ":q")] {
            let root = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(root.path(), true).await;
            cmd.arg(layout);
            if draft {
                cmd.arg("--continue");
            }
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &[if draft { "Start chat" } else { "fixture" }]);
            term.send(text.as_bytes());
            // Every typed key can be a separate terminal write.
            screen.wait(&mut term, &[text]);
            term.send(b"\ry");
            screen.wait(&mut term, &["Exit TruongCode?", "y Exit", "discarded."]);
            term.send(b"n");
            screen.check(&mut term, &[text], &["Exit TruongCode?"]);
            term.send(b"\r");
            screen.wait(&mut term, &["Exit TruongCode?", "y Exit"]);
            term.send(b"\x1b[Oy");
            screen.check(&mut term, &["Exit paused"], &["y Exit"]);
            term.send(b"\x1b[Iy");
            screen.wait(&mut term, &["Exit TruongCode?", "y Exit"]);
            term.resize(8, 32);
            term.wait("Resize to review");
            term.send(b"y");
            term.resize(30, 120);
            term.wait("y Exit");
            term.send(b"y");
            wait_for_export_exit(&mut term, 0);
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            let rows = db.list_sessions().unwrap();
            if draft {
                assert!(rows.is_empty());
            }
            for row in rows {
                assert!(db.load_messages(row.id).unwrap().is_empty());
            }
            assert!(!Pty::primary(&term.bytes).contains("Exit TruongCode?"));
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_pasted_slash_and_external_bare_text_never_create_a_turn() {
    for layout in ["tui", "mini"] {
        for draft in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (mut cmd, db, turns, titles) = continue_fixture(root.path(), true).await;
            cmd.arg(layout);
            if draft {
                cmd.arg("--continue");
            } else {
                cmd.args(["--prompt", "quit"]);
            }
            let mut term = Pty::attach(cmd, false);
            let text = if draft {
                term.wait_for_draft_frame("Start chat");
                term.send(b"\x1b[200~/quit\x1b[201~");
                "/quit"
            } else {
                "quit"
            };
            term.wait_for_draft_frame(text);
            term.send(b"\r");
            let mut screen = WorkbenchScreen::new();
            screen.check(&mut term, &["Draft kept", text], &["Exit TruongCode?"]);
            term.send(b"_kept");
            screen.wait(&mut term, &["quit_kept"]);
            term.shutdown();
            let rows = db.list_sessions().unwrap();
            if draft {
                assert!(rows.is_empty());
            }
            for row in rows {
                assert!(db.load_messages(row.id).unwrap().is_empty());
            }
            assert_eq!(turns.request_count(), 0);
            assert_eq!(titles.request_count(), 0);
            turns.shutdown().await;
            titles.shutdown().await;
        }
    }
}
