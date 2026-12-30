//! M.2 history at its original terminal size. Inspect the cursor's own
//! row so a matching prompt already in the transcript cannot satisfy it.
use super::*;

#[track_caller]
fn at_draft(term: &mut Pty, view: &mut WorkbenchScreen, draft: &str, end: bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        view.parser.process(&term.bytes[view.parsed..]);
        view.parsed = term.bytes.len();
        let screen = view.parser.screen();
        let (y, x) = screen.cursor_position();
        let row = screen.rows(0, 60).nth(usize::from(y)).unwrap();
        if let Some((prefix, _)) = row.split_once(draft) {
            let col = prefix.chars().count() + if end { draft.len() } else { 0 };
            if usize::from(x) == col {
                term.mark = view.parsed;
                return;
            }
        }
        assert!(
            Instant::now() < deadline && term.child.try_wait().unwrap().is_none(),
            "Expected draft {draft:?} at end={end}, got ({x},{y}) on {row:?}\n{}",
            screen.contents()
        );
        term.pump();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopened_up_and_down_visit_confirmed_prompts_then_return_to_the_draft() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let cassette = path.join("turn.jsonl");
        let turn = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap();
        fs::write(&cassette, format!("{turn}\n")).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let (mut template, session) =
            Pty::session_fixture(path, server.base_url(), &[mode], None, None, None, None);
        template.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let owner = db.get_session(session).unwrap().unwrap();
        for question in ["FIRST_LOCAL", "SECOND_LOCAL"] {
            let stamp = db.review_submission(&owner, None).unwrap().unwrap();
            assert!(db
                .append_reviewed_interactive_prompt(
                    &owner,
                    stamp,
                    &Message::text(session, Role::User, question, opencode_core::now_millis())
                )
                .unwrap());
            db.append_message(&Message::text(
                session,
                Role::Assistant,
                "earlier response",
                opencode_core::now_millis(),
            ))
            .unwrap();
        }
        let launch = || {
            let mut cmd = Command::new(template.get_program());
            cmd.current_dir(template.get_current_dir().unwrap())
                .env_clear()
                .envs(template.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
                .args(template.get_args());
            let mut term = Pty::attach_with_size(cmd, false, geometry(20, 60));
            term.wait("\x1b[?25h");
            term
        };
        let mut original = launch();
        original.send(b"THIRD_LOCAL\r");
        original.wait(if mode == "mini" {
            "Done"
        } else {
            "Turn complete"
        });
        original.shutdown();
        assert_eq!(server.request_count(), 1);
        assert_eq!(db.interactive_prompt_refs(&owner).unwrap().len(), 3);
        let before = db.load_messages(session).unwrap();
        let mut term = launch();
        let mut view = WorkbenchScreen {
            parser: vt100::Parser::new(20.try_into().unwrap(), 60.try_into().unwrap(), 0),
            parsed: 0,
        };
        for (keys, text, end) in [
            ("DRAFT", "DRAFT", true),
            ("\x1b[A", "DRAFT", false),
            ("\x1b[A\r", "THIRD_LOCAL", false),
            ("\x1b[A", "SECOND_LOCAL", false),
            ("\x1b[B", "SECOND_LOCAL", true),
            ("\x1b[B", "THIRD_LOCAL", true),
            ("\x1b[B\r", "DRAFT", true),
            ("-KEPT", "DRAFT-KEPT", true),
        ] {
            term.send(keys.as_bytes());
            at_draft(&mut term, &mut view, text, end);
        }
        term.shutdown();
        assert_eq!(server.request_count(), 1);
        assert_eq!(db.load_messages(session).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for private in ["FIRST_LOCAL", "SECOND_LOCAL", "THIRD_LOCAL", "DRAFT"] {
            assert!(!public.contains(private));
        }
        server.shutdown().await;
    }
}
