use super::*;
use opencode_core::MessagePart;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_formula_yields_to_the_latest_input_and_the_final_record_is_always_source() {
    let first = "Math proof:\n\n```latex\nx^2";
    let invalid = " + \\unsupported{x}\n```";
    for mode in ["mini", "tui"] {
        // Hold a complete expression, the first unsupported update or
        // a final unclosed answer. No timing assumption about frame coalescing.
        for (frames_before_hold, suffix, tail) in [
            (3, invalid, "\n\nFinished proof."),
            (4, invalid, "\n\nFinished proof."),
            (3, " + y^2", " = z^2"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let path = root.join("stream.jsonl");
            let mut answer: serde_json::Value = serde_json::from_str(
                include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
                    .lines()
                    .nth(3)
                    .unwrap(),
            )
            .unwrap();
            let frames = answer["sse_frames"].as_array_mut().unwrap();
            for (frame, text) in frames[2..=4].iter_mut().zip([first, suffix, tail]) {
                let delta = serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}});
                *frame = serde_json::Value::String(format!(
                    "event: content_block_delta\ndata: {delta}\n\n"
                ));
            }
            fs::write(&path, format!("{answer}\n")).unwrap();
            let (arrived, ready) = tokio::sync::oneshot::channel();
            let (release, held) = tokio::sync::oneshot::channel();
            let server = MockCassetteServer::start_with_frame_gates(
                path,
                vec![Some((frames_before_hold, (arrived, held)))],
            )
            .await;
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let owner = db.list_sessions().unwrap().pop().unwrap();
            term.send(b"Check my result\r");
            if frames_before_hold == 3 {
                screen.check(
                    &mut term,
                    &["Math proof:", "x²"],
                    &["x^2", "Finished proof."],
                );
            } else {
                screen.check(
                    &mut term,
                    &["Math proof:", "x^2 + \\unsupported{x}"],
                    &["x²", "Finished proof."],
                );
            }
            tokio::time::timeout(Duration::from_secs(12), ready)
                .await
                .unwrap()
                .unwrap();
            release.send(()).unwrap();
            let final_row = if suffix == invalid {
                "x^2 + \\unsupported{x}"
            } else {
                "x^2 + y^2 = z^2"
            };
            screen.check(&mut term, &[final_row, "ready"], &["x²"]);
            if suffix == invalid {
                screen.wait(&mut term, &["Finished proof."]);
            }
            term.shutdown();
            assert_eq!(server.request_count(), 1);
            let messages = db.load_messages(owner.id).unwrap();
            let reply = messages.last().unwrap();
            assert_eq!(reply.role, Role::Assistant);
            let saved: String = reply
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(saved, format!("{first}{suffix}{tail}"));
            let public = Pty::primary(&term.bytes);
            for private in [
                "Check my result",
                "Math proof:",
                "x²",
                "x^2",
                "unsupported",
                "Finished proof.",
            ] {
                assert!(!public.contains(private));
            }
            server.shutdown().await;
        }
    }
}
