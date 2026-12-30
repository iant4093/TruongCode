use super::*;

#[test]
fn terminal_turn_tokens_change_summary_and_details_without_touching_the_draft_or_other_settings() {
    for mini in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let args: &[&str] = if mini {
            &["mini", "--replay-limit", "8"]
        } else {
            &["tui"]
        };
        let root = temp.path();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", args, None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let prefs = paths.data_dir.join("tui-view.json");
        // Exercise the writer's canonical core fields as well as the
        // optional preference. Reset must preserve every unrelated field.
        let initial = serde_json::json!({
            "acceleration":false,"animations":true,"diff_wrap":"word","file_context":true,
            "hide_thinking":false,"hide_tool_details":false,"keep_position":false,"leader_ms":3500,
            "markdown_source":false,"mouse_capture":true,"output_rate":true,"paste_summary":true,
            "prompt_hints":true,"scrollbar":false,"separate_exploration":false,"sidebar":false,
            "summaries":"auto","tab_strip":"auto","terminal_title":false,"verbosity":"medium","wheel_quarters":12
        });
        fs::write(&prefs, serde_json::to_vec(&initial).unwrap()).unwrap();
        {
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let time = opencode_core::now_millis();
            db.append_message(&Message::text(id, Role::User, "PRIVATE_PROMPT", time))
                .unwrap();
            db.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    opencode_core::MessagePart::text("The **last** token."),
                    opencode_core::MessagePart::step_meta("fixture", 100, 50, 99_900, 0, 0.0),
                ],
                time + 1,
            ))
            .unwrap();
        }
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        let saved =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&prefs).unwrap()).unwrap();
        screen.check(&mut term, &["PRIVATE_PROMPT", "last"], &["Tokens 100,050"]);
        term.send(b"/settings turn tokens\r");
        screen.wait(&mut term, &["Turn tokens", "Default · Off"]);
        term.send(b"\x1b[C");
        screen.wait(
            &mut term,
            &["Turn tokens", "Summary", "Show recorded tokens"],
        );
        assert_eq!(saved()["turn_tokens"], true);
        term.send(b"\x1bOR");
        screen.check(
            &mut term,
            &["Tokens 100,050", "99.9% cached on last step"],
            &["Cached", "tok/s", "Search settings", "› Turn tokens"],
        );
        term.send(b"\x1b[200~PRIVATE_DRAFT\x1b[201~");
        term.wait_for_draft_frame("PRIVATE_DRAFT");
        term.send(b"\x1bOR/turn tokens");
        screen.wait(
            &mut term,
            &["› Turn tokens", "Summary", "Find › turn tokens"],
        );
        screen.wait(
            &mut term,
            &["› Turn tokens", "Default · Off", "Show recorded tokens"],
        );
        term.send(b"\x1b[C");
        screen.check(
            &mut term,
            &["› Turn tokens", "Detailed", "Show recorded tokens"],
            &["Summary"],
        );
        assert_eq!(saved()["turn_tokens"], "verbose");
        term.send(b"\x1bOR");
        // The token breakdown can already be visible behind the old
        // filter. Wait for that filter to close before reopening it,
        // or the previous frame can satisfy both search assertions.
        screen.check(
            &mut term,
            &[
                "PRIVATE_DRAFT",
                "Tokens 100,050",
                "Input",
                "Output",
                "Cached",
                "99,900",
                "99.9%",
            ],
            &["Search settings", "› Turn tokens", "Find › turn tokens"],
        );
        term.send(b"\x1bOR/turn tokens");
        screen.wait(
            &mut term,
            &["› Turn tokens", "Detailed", "Find › turn tokens"],
        );
        screen.wait(
            &mut term,
            &["› Turn tokens", "Default · Off", "Show recorded tokens"],
        );
        term.send(b"\x12");
        screen.wait(&mut term, &["Enter Reset this setting", "Default · Off"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["› Turn tokens", "Default · Off", "Show recorded tokens"],
            &["Detailed", "Enter Reset this setting"],
        );
        assert_eq!(saved(), initial);
        term.send(b"\x1bOR");
        screen.check(
            &mut term,
            &["PRIVATE_DRAFT", "PRIVATE_PROMPT"],
            &["Tokens 100,050", "99,900"],
        );
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        assert!(
            !public.contains("100,050")
                && !public.contains("PRIVATE_DRAFT")
                && !public.contains("PRIVATE_PROMPT")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_turn_tokens_show_one_observed_step_on_a_real_response_only_in_private_views() {
    for mini in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::create_dir_all(&paths.data_dir).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"turn_tokens":"verbose","turn_summary":"hide","output_rate":true}"#,
        )
        .unwrap();
        let cassette = root.join("usage.jsonl");
        fs::write(
            &cassette,
            include_str!("../../../../tests/cassettes/anthropic/same_role_merge.jsonl"),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = if mini {
            Pty::launch(root, server.base_url(), &["--no-replay"])
        } else {
            Pty::launch_mode(root, server.base_url(), &["tui"], None, None)
        };
        let mut screen = WorkbenchScreen::new();
        term.wait(if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        });
        term.send(b"\x1b[200~PRIVATE_QUERY\x1b[201~");
        term.wait_for_draft_frame("PRIVATE_QUERY");
        term.send(b"\r");
        if mini {
            term.wait("merged-ok");
            term.wait("Scrollback on");
            term.send(F12);
            term.wait(ENTER);
        }
        screen.check(
            &mut term,
            &[
                "PRIVATE_QUERY",
                "merged-ok",
                "Tokens 15",
                "1 step",
                "Cached",
                "Hit",
                "Total",
            ],
            &["tok/s"],
        );
        assert_eq!(
            screen
                .parser
                .screen()
                .contents()
                .matches("Tokens 15")
                .count(),
            1
        );
        if mini {
            term.send(F12);
            term.wait(LEAVE);
            term.wait("Scrollback on");
        }
        term.shutdown();
        assert_eq!(server.request_count(), 1);
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("PRIVATE_QUERY") && !public.contains("Tokens 15"));
        server.shutdown().await;
    }
}
