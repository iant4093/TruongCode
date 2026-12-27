use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_multiselect_all_can_be_cleared_and_requires_a_fresh_enter() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let prompts = serde_json::json!({"questions":[{
            "question":"Which checks?",
            "multiple":true,
            "options":[{"label":"PRIVATE_FIRST"},{"label":"PRIVATE_SECOND"},{"label":"PRIVATE_THIRD"}]
        }]});
        let cassette = root.path().join("all.jsonl");
        fs::write(&cassette, approval_cassette("question", prompts)).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let mut term = if mini {
            Pty::launch(root.path(), server.base_url(), &["--replay-limit", "1"])
        } else {
            Pty::launch_mode(root.path(), server.base_url(), &["tui"], None, None)
        };
        term.wait("RECENT_REPLY");
        if mini {
            term.wait("Scrollback on");
        }
        let mut screen = WorkbenchScreen::new();
        term.send(b"check options\r");
        screen.wait(
            &mut term,
            &["Which checks?", "a select all", "☐ PRIVATE_THIRD"],
        );
        term.send(b"3");
        screen.wait(&mut term, &["☐ PRIVATE_FIRST", "☑ PRIVATE_THIRD"]);
        term.send(b"a\r");
        screen.wait(
            &mut term,
            &[
                "a clear choices",
                "☑ PRIVATE_FIRST",
                "☑ PRIVATE_SECOND",
                "☑ PRIVATE_THIRD",
            ],
        );
        term.send(b"a");
        screen.wait(
            &mut term,
            &[
                "a select all",
                "☐ PRIVATE_FIRST",
                "☐ PRIVATE_SECOND",
                "☐ PRIVATE_THIRD",
            ],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["Select at least one option"]);
        term.send(b"a");
        screen.wait(&mut term, &["a clear choices", "☑ PRIVATE_THIRD"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\r");
        wait_for_approval_reply(&mut term, mini);
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        let data = requests[1].json();
        let answer = &data["messages"].as_array().unwrap().last().unwrap()["content"][0];
        assert_eq!(answer["type"], "tool_result");
        assert!(answer["content"]
            .as_str()
            .unwrap()
            .contains("\"Which checks?\"=\"PRIVATE_FIRST, PRIVATE_SECOND, PRIVATE_THIRD\""));
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_"));
        server.shutdown().await;
    }
}
