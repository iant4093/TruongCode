use super::*;

fn compact(term: &mut Pty) -> WorkbenchScreen {
    term.wait("RECENT_REPLY");
    let mut view = WorkbenchScreen {
        parser: vt100::Parser::new(14.try_into().unwrap(), 50.try_into().unwrap(), 0),
        parsed: term.bytes.len(),
    };
    term.resize(14, 50);
    view.wait(term, &["RECENT_REPLY"]);
    view
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_permission_stop_returns_interrupt_status_and_note_editor_keeps_ctrl_c() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("stop-small.jsonl");
        fs::write(
            &cassette,
            approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        let mut view = compact(&mut term);
        term.send(b"Review\r");
        view.wait(&mut term, &["permission required", "Ctrl+C Stop", "R Note"]);
        term.send(b"r");
        view.wait(&mut term, &["Deny with note", "Esc Back"]);
        term.send(b"\x03");
        view.check(
            &mut term,
            &["permission required", "Ctrl+C Stop", "R Note"],
            &["Deny with note"],
        );
        assert_eq!(server.request_count(), 1);
        term.send(b"\x03");
        view.check(
            &mut term,
            &["Turn cancelled", "partial transcript kept"],
            &["permission required", "All done"],
        );
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 130);
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_mono_permission_and_denial_use_ascii_but_keep_the_note_verbatim() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("compact.jsonl");
        fs::write(
            &cassette,
            approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        let mut view = compact(&mut term);
        term.send(b"Read the file\r");
        view.wait(
            &mut term,
            &[
                "+ permission required ",
                "allow once",
                "allow always",
                "R Note",
                "< > Select",
            ],
        );
        term.send(b"r");
        view.wait(
            &mut term,
            &["+ Deny with note ", "Saved in chat", "Ctrl+U Clear"],
        );
        let note = "Use 東京→cache · only";
        term.send(note.as_bytes());
        view.wait(&mut term, &[note, "Enter Deny and send | Esc Back"]);
        term.send(b"\r");
        view.check(&mut term, &["All done", "ready"], &["Deny with note"]);
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 2);
        assert_eq!(server.request_count(), 2);
        assert_eq!(server.recorded_requests()[1].body.matches(note).count(), 1);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("cache") && !primary.contains("greeting.txt"));
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_question_radio_submits_the_visible_row_after_other_or_a_numbered_pick() {
    for mode in ["mini", "tui"] {
        for narrow in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let cassette = root.path().join("radio.jsonl");
            let prompts = serde_json::json!({"questions":[{"question":"Which request?", "options":[
                {"label":"First 東京"}, {"label":"Second"}
            ]}]});
            fs::write(&cassette, approval_cassette("question", prompts)).unwrap();
            let server = MockCassetteServer::start(cassette).await;
            let cmd = Pty::fixture_command(
                root.path(),
                server.base_url(),
                &[mode],
                narrow.then_some("1"),
                None,
                None,
                None,
            );
            let mut term = Pty::attach(cmd, false);
            let mut view = if narrow {
                compact(&mut term)
            } else {
                let mut view = WorkbenchScreen::new();
                view.wait(&mut term, &["RECENT_REPLY"]);
                view
            };
            term.send(b"Pick one\r");
            view.wait(&mut term, &["Which request?", "First 東京", "Second"]);
            if narrow {
                term.send(b"3");
                view.wait(&mut term, &["typing"]);
                term.send(b"LOCAL_DRAFT");
                view.wait(&mut term, &["LOCAL_DRAFT"]);
                term.send(b"\x1b");
                view.check(&mut term, &["* Other:", "LOCAL_DRAFT"], &["typing"]);
                term.send(b"\x1b[B");
                view.wait(&mut term, &["1 o First 東京", "Enter submits 1 | Esc skip"]);
            } else {
                term.send(b"2");
                view.wait(&mut term, &["2 ◉ Second", "Enter submits 2"]);
                term.send(b"\x1b[A");
                view.wait(&mut term, &["1 ○ First 東京", "Enter submits 1"]);
            }
            assert_eq!(server.request_count(), 1);
            term.send(b"\r");
            view.check(
                &mut term,
                &["All done", "ready"],
                &["Which request?", "LOCAL_DRAFT"],
            );
            term.shutdown();
            let requests = server.recorded_requests();
            assert_eq!(requests.len(), 2);
            let body = requests[1].json();
            let answer = &body["messages"].as_array().unwrap().last().unwrap()["content"][0];
            assert_eq!(answer["type"], "tool_result");
            let content = answer["content"].as_str().unwrap();
            assert!(
                content.contains("\"Which request?\"=\"First 東京\""),
                "{content}"
            );
            assert!(!content.contains("Second"));
            assert!(requests
                .iter()
                .all(|request| !request.body.contains("LOCAL_DRAFT")));
            assert!(!Pty::primary(&term.bytes).contains("LOCAL_DRAFT"));
            server.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_mono_form_keeps_unicode_choices_and_a_fresh_answer_step() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("compact-form.jsonl");
        let prompts = serde_json::json!({"questions":[{"question":"Deploy the build?","options":[{"label":"Skip"},{"label":"Test 東京→west"}]}]});
        fs::write(&cassette, approval_cassette("question", prompts)).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        let mut view = compact(&mut term);
        term.send(b"Ask about the build\r");
        view.wait(
            &mut term,
            &["+ question |", "> Deploy the build?", "2 o Test 東京→west"],
        );
        term.send(b"2");
        view.wait(&mut term, &["2 * Test 東京→west"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\x1b");
        view.check(&mut term, &["All done", "ready"], &["Deploy the build?"]);
        term.shutdown();
        assert!(server.recorded_requests()[1]
            .body
            .contains("The user declined to answer"));
        assert!(!Pty::primary(&term.bytes).contains("東京→west"));
        server.shutdown().await;
    }
}
