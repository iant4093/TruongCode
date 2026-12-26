//! A gated provider keeps the first answer pending without racing the CLI.
use super::*;
use serde_json::json;
use tokio::sync::oneshot;

const LABEL: &str = "Waiting for response";

struct Held {
    term: Pty,
    server: MockCassetteServer,
    release: oneshot::Sender<()>,
    _root: tempfile::TempDir,
}

async fn hold(case: &str) -> Held {
    let root = tempfile::tempdir().unwrap();
    let cassette = root.path().join("reply.jsonl");
    let reply = if case == "failure" {
        json!({"status":400,"headers":{},"sse_frames":[
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"synthetic failure"}}"#
        ]})
    } else {
        let mut blocks = Vec::new();
        if case == "thinking" {
            blocks.push(json!({"type":"thinking","thinking":"visible thought","signature":"hidden_signature"}));
        }
        blocks.push(json!({"type":"text","text":"visible reply"}));
        let mut frames = Vec::new();
        for (index, block) in blocks.into_iter().enumerate() {
            let data = json!({"type":"content_block_start","index":index,"content_block":block});
            frames.push(format!("event: content_block_start\ndata: {data}\n\n"));
            let data = json!({"type":"content_block_stop","index":index});
            frames.push(format!("event: content_block_stop\ndata: {data}\n\n"));
        }
        let delta = json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}});
        frames.push(format!("event: message_delta\ndata: {delta}\n\n"));
        frames.push("event: message_stop\ndata: {}\n\n".into());
        json!({"status":200,"headers":{},"sse_frames":frames})
    };
    fs::write(&cassette, reply.to_string()).unwrap();
    let (sent, arrived) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let server = MockCassetteServer::start_with_frame_gates(
        &cassette,
        vec![Some((usize::from(case == "early"), (sent, held)))],
    )
    .await;
    let mut args = vec!["run", "--title", "Progress", "private_prompt"];
    match case {
        "json" => args.push("--json"),
        "opencode" => args.push("--format=opencode"),
        "text" => args.push("--format=text"),
        "auto" => args.push("--yes"),
        "thinking" => args.push("--thinking"),
        _ => {}
    }
    let (mut cmd, _) = Pty::session_fixture(
        root.path(),
        server.base_url(),
        &args,
        None,
        None,
        None,
        None,
    );
    match case {
        "quiet" | "saved" => {
            let prefs = if case == "quiet" {
                json!({"mini_quiet":true})
            } else {
                json!({"animations":false})
            };
            fs::write(
                root.path().join("data/opencode-rs/tui-view.json"),
                prefs.to_string(),
            )
            .unwrap();
        }
        "dumb" => {
            cmd.env("TERM", "dumb");
        }
        "no-color" => {
            cmd.env("NO_COLOR", "1");
        }
        "motion" => {
            cmd.env("REDUCED_MOTION", "1");
        }
        "ci" => {
            cmd.env("CI", "true");
        }
        _ => {}
    }
    let width = if case == "narrow" { 24 } else { 78 };
    let term = Pty::attach_input(cmd, case == "pipe", geometry(24, width), case == "stdin");
    tokio::time::timeout(Duration::from_secs(12), arrived)
        .await
        .unwrap()
        .unwrap();
    Held {
        term,
        server,
        release,
        _root: root,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_answer_status_clears_before_visible_output_errors_and_signals() {
    for case in [
        "answer",
        "thinking",
        "failure",
        "interrupt",
        "terminate",
        "resize",
    ] {
        let Held {
            mut term,
            server,
            release,
            _root,
        } = hold(case).await;
        term.wait("Waiting for response .");
        if case == "answer" {
            term.wait("\rWaiting for response ..");
        }
        if case == "resize" {
            term.resize(16, 22);
            term.wait("\n");
        }
        let (exit, expected) = match case {
            "interrupt" => {
                signal_owned_terminal(&mut term, libc::SIGINT);
                (130, "| cancelled |")
            }
            "terminate" => {
                signal_owned_terminal(&mut term, libc::SIGTERM);
                (143, "| cancelled |")
            }
            "failure" => (1, "error:"),
            "thinking" => (0, "Thinking: visible thought"),
            _ => (0, "visible reply"),
        };
        if exit >= 128 {
            wait_for_export_exit(&mut term, exit);
            let _ = release.send(());
        } else {
            release.send(()).unwrap();
            wait_for_export_exit(&mut term, exit);
        }
        let printed = String::from_utf8_lossy(&term.bytes);
        let clear = format!("\r{}\r", " ".repeat("Waiting for response ...".len()));
        let (before, after) = if case == "resize" {
            printed
                .rsplit_once(LABEL)
                .unwrap()
                .1
                .split_once('\n')
                .unwrap()
        } else {
            printed
                .split_once(&clear)
                .expect("temporary status cleared")
        };
        assert!(
            !before.contains(expected) && after.contains(expected),
            "{case}: {printed}"
        );
        assert!(!after.contains(LABEL));
        assert!(!printed.contains('\x1b') && !printed.contains(KEY));
        assert!(!printed.contains("private_prompt") && !printed.contains("hidden_signature"));
        assert_eq!(
            printed.matches("visible reply").count(),
            usize::from(exit == 0)
        );
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_answers_machine_modes_and_quiet_or_redirected_terminals_do_not_animate() {
    // Hold several isolated fixtures together, beyond the first frame.
    for cases in [
        "early", "json", "opencode", "text", "auto", "ci", "pipe", "stdin", "dumb", "narrow",
        "no-color", "motion", "quiet", "saved",
    ]
    .chunks(4)
    {
        let mut running = Vec::new();
        for &case in cases {
            let mut held = hold(case).await;
            if case == "early" {
                held.term.wait("visible reply");
            }
            running.push((case, held));
        }
        tokio::time::sleep(Duration::from_millis(1050)).await;
        for (
            case,
            Held {
                mut term,
                server,
                release,
                _root,
            },
        ) in running
        {
            release.send(()).unwrap();
            if case == "pipe" {
                let captured = String::from_utf8(finish_export(&mut term, 0)).unwrap();
                assert!(captured.starts_with("visible reply\n") && !captured.contains(LABEL));
            } else {
                wait_for_export_exit(&mut term, 0);
            }
            let printed = String::from_utf8_lossy(&term.bytes).replace("\r\n", "\n");
            assert!(
                !printed.contains(LABEL) && !printed.contains(['\r', '\x1b']),
                "{case}: {printed}"
            );
            assert_eq!(server.request_count(), 1);
            server.shutdown().await;
        }
    }
}
