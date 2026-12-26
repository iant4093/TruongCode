use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_permission_pointer_approves_only_once_and_returns_the_shell_result_in_both_layouts(
) {
    check_shell_permission_click(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_permission_from_home_continues_the_new_chat_without_touching_saved_messages() {
    check_shell_permission_click(false).await;
}

async fn check_shell_permission_click(resume: bool) {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("click.jsonl");
        let mut request = approval_cassette(
            "bash",
            serde_json::json!({"command":"printf 'HELLO_%s' WORLD"}),
        );
        if !resume {
            // Only a blank new chat asks for a title after the first reply.
            let title = request
                .lines()
                .nth(1)
                .unwrap()
                .replace("All done", "Greeting example")
                .replace("msg_fixture_reply", "msg_fixture_title");
            request.push('\n');
            request.push_str(&title);
        }
        fs::write(&cassette, request).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let (mut cmd, saved) = Pty::session_fixture(
            root.path(),
            server.base_url(),
            &[mode],
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::write(
            &paths.project_config,
            "default_model='fixture'\n[permissions]\nshell='ask'\n",
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let previous = db.load_messages(saved).unwrap();
        if resume {
            cmd.args(["-s", &saved.to_string()]);
        }
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        if resume {
            screen.wait(&mut term, &["RECENT_REPLY"]);
        } else {
            screen.check(&mut term, &["fixture"], &["RECENT_REPLY"]);
        }
        term.send(b"Say hello\r");
        screen.wait(
            &mut term,
            &[
                "permission required",
                "allow once",
                "allow always",
                "HELLO_",
            ],
        );
        let (x, y) = screen
            .parser
            .screen()
            .contents()
            .lines()
            .enumerate()
            .find_map(|(row, line)| {
                let (before, _) = line.split_once("allow once")?;
                Some((before.chars().count() + 3, row + 1))
            })
            .unwrap();
        assert_eq!(server.request_count(), 1);
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
        screen.check(&mut term, &["All done", "ready"], &["permission required"]);
        if resume {
            assert_eq!(server.request_count(), 2);
        } else {
            let deadline = Instant::now() + Duration::from_secs(12);
            while !db
                .list_sessions()
                .unwrap()
                .iter()
                .any(|s| s.id != saved && s.title == "Greeting example")
            {
                assert!(
                    Instant::now() < deadline,
                    "Title did not arrive after {} requests",
                    server.request_count()
                );
                term.pump();
            }
            assert_eq!(server.request_count(), 3);
            let title = &server.recorded_requests()[2].body;
            assert!(title.contains("You create short titles"));
            assert!(title.contains("Say hello"));
            assert!(!title.contains("HELLO_WORLD"));
        }
        term.shutdown();
        assert_eq!(server.request_count(), if resume { 2 } else { 3 });
        assert!(server.recorded_requests()[1].body.contains("HELLO_WORLD"));
        let sessions = db.list_sessions().unwrap();
        let current = if resume {
            assert_eq!(sessions.len(), 1);
            saved
        } else {
            assert_eq!(db.load_messages(saved).unwrap(), previous);
            assert_eq!(sessions.len(), 2);
            assert!(server
                .recorded_requests()
                .iter()
                .all(|r| !r.body.contains("RECENT_REPLY")));
            sessions.iter().find(|s| s.id != saved).unwrap().id
        };
        let messages = db.load_messages(current).unwrap();
        let turn = if resume {
            &messages[previous.len()..]
        } else {
            &messages[..]
        };
        let first = turn.first().unwrap();
        assert_eq!(first.role, Role::User);
        assert!(first.parts.contains(&MessagePart::text("Say hello")));
        assert!(turn.iter().flat_map(|m| &m.parts).any(|part| matches!(part,MessagePart::ToolResult{name,output,is_error:false,..} if name=="bash" && output.contains("HELLO_WORLD"))));
        let reply = turn.last().unwrap();
        assert_eq!(reply.role, Role::Assistant);
        assert!(reply.parts.contains(&MessagePart::text("All done")));
        let primary = Pty::primary(&term.bytes);
        for token in ["HELLO_", "permission required", "Say hello"] {
            assert!(!primary.contains(token));
        }
        server.shutdown().await;
    }
}
