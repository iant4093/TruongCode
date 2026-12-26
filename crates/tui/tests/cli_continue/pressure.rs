//! Force full, immediately ready SSE batches and finite backpressure on stdout.
use super::*;
use opencode_core::agent::MAX_TOOL_CALLS_PER_STEP as CALLS;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;

const PARTS: usize = 4_097;

fn burst() -> (String, String) {
    // Use the same Messages protocol as the regular cassette. Send text, one
    // local glob and inert unknown calls that complete without external effects.
    let frames: Value = serde_json::from_str(&text_turn("")).unwrap();
    let frames = frames["sse_frames"].as_array().unwrap();
    let mut sse = frames[0].as_str().unwrap().to_owned();
    sse.push_str(frames[1].as_str().unwrap());
    let mut text = String::new();
    for i in 0..PARTS {
        let part = format!("文{i:04}");
        text.push_str(&part);
        let delta = json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":part}});
        sse.push_str(&format!("event: content_block_delta\ndata: {delta}\n\n"));
    }
    sse.push_str(frames[3].as_str().unwrap());
    for i in 1..=CALLS {
        let name = if i == 1 {
            "glob"
        } else {
            "fixture_unavailable"
        };
        for event in [
            json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","id":format!("call_{i}"),"name":name,"input":{}}}),
            json!({"type":"content_block_delta","index":i,"delta":{"type":"input_json_delta","partial_json":r#"{"pattern":"*.ts"}"#}}),
            json!({"type":"content_block_stop","index":i}),
        ] {
            sse.push_str(&format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            ));
        }
    }
    sse.push_str(&frames[4].as_str().unwrap().replace("end_turn", "tool_use"));
    sse.push_str(frames[5].as_str().unwrap());
    (sse, text)
}

// The shared cassette server deliberately pauses after every 53 bytes. Here
// the producer must be able to send a whole response in one dense burst.
async fn serve(listener: TcpListener, first: String) {
    let last: Value = serde_json::from_str(&text_turn("DONE")).unwrap();
    let tail: String = last["sse_frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    for body in [first, tail] {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut input = BufReader::new((&mut sock).take(4 * 1024 * 1024));
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(input.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<u64>().unwrap());
                }
            }
        }
        let n = length.unwrap();
        assert_eq!(
            tokio::io::copy(&mut input.take(n), &mut tokio::io::sink())
                .await
                .unwrap(),
            n
        );
        let header=format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",body.len());
        sock.write_all(header.as_bytes()).await.unwrap();
        sock.write_all(body.as_bytes()).await.unwrap();
        sock.shutdown().await.unwrap();
    }
}

async fn collect(mut pipe: impl tokio::io::AsyncRead + Unpin, slow: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let n = pipe.read(&mut buf).await.unwrap();
        if n == 0 {
            return bytes;
        }
        bytes.extend_from_slice(&buf[..n]);
        assert!(bytes.len() < 8 * 1024 * 1024);
        if slow {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

async fn run(args: &[&str], slow: bool, close: bool) -> (String, String, String) {
    let env = TestEnv::new();
    env.write_project_config("deny");
    env.write_workspace_file("a.ts", "local");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    env.write_models(&format!("http://{}", listener.local_addr().unwrap()));
    let (first, text) = burst();
    let mut cmd = env.command_in(
        &env.workspace,
        &[
            "run",
            "hello",
            "--yes",
            "--max-steps",
            "3",
            "-o",
            "answer.txt",
        ],
    );
    let mut child = cmd
        .args(args)
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let read = async {
        if close {
            drop(stdout);
            Vec::new()
        } else {
            collect(stdout, slow).await
        }
    };
    let (_, status, stdout, stderr) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            serve(listener, first),
            child.wait(),
            read,
            collect(stderr, false)
        )
    })
    .await
    .unwrap();
    let stderr = String::from_utf8(stderr).unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    assert!(status.unwrap().success(), "{stderr}");
    assert!(!stderr.contains("lagged") && !stderr.contains("Incomplete"));
    assert!(!stdout.contains(TEST_API_KEY) && !stderr.contains(TEST_API_KEY));
    assert_eq!(env.read_workspace_file("answer.txt"), "DONE");
    assert_eq!(env.db_path().exists(), !args.contains(&"--ephemeral"));
    (stdout, stderr, text)
}

#[tokio::test]
async fn slow_native_stream_keeps_every_delta_tool_pair_and_usage_receipt() {
    let (stdout, _, text) = run(&["--json", "--title", "pressure"], true, false).await;
    let events = parse_events(&stdout);
    let mut answer = String::new();
    let (mut starts, mut ends, mut steps) = (0, 0, 0);
    for event in &events {
        match event {
            AgentEvent::TextDelta { delta, .. } => answer.push_str(delta),
            AgentEvent::ToolCallStarted { call_id, .. } => {
                starts += 1;
                assert_eq!(call_id, &format!("call_{starts}"));
                assert_eq!((steps, ends), (1, 0));
            }
            AgentEvent::ToolCallCompleted {
                call_id, is_error, ..
            } => {
                ends += 1;
                assert_eq!(call_id, &format!("call_{ends}"));
                assert_eq!(*is_error, ends != 1);
                assert_eq!(starts, CALLS);
            }
            AgentEvent::StepFinished {
                usage, cost_usd, ..
            } => {
                steps += 1;
                assert_eq!((usage.input_tokens, usage.output_tokens), (24, 7));
                assert!((*cost_usd - 0.000038).abs() < 1e-12);
            }
            _ => {}
        }
    }
    assert_eq!(answer, format!("{text}DONE"));
    assert_eq!((starts, ends, steps), (CALLS, CALLS, 2));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        })
    ));
}

#[tokio::test]
async fn ephemeral_compatibility_stream_pairs_the_entire_batch_before_step_finish() {
    let (stdout, _, text) = run(&["--format", "opencode", "--ephemeral"], true, false).await;
    let rows: Vec<Value> = stdout
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), CALLS + 6);
    assert_eq!(rows[0]["type"], "step_start");
    assert_eq!(rows[1]["part"]["text"], text);
    for (index, row) in rows[2..2 + CALLS].iter().enumerate() {
        assert_eq!(row["type"], "tool_use");
        assert_eq!(row["part"]["id"], format!("call_{}", index + 1));
        assert_eq!(row["part"]["state"]["input"]["pattern"], "*.ts");
        assert_eq!(
            row["part"]["state"]["status"],
            if index == 0 { "completed" } else { "error" }
        );
    }
    assert_eq!(rows[CALLS + 3]["type"], "step_start");
    assert_eq!(rows[CALLS + 4]["part"]["text"], "DONE");
    for i in [CALLS + 2, CALLS + 5] {
        assert_eq!(rows[i]["type"], "step_finish");
        assert_eq!(rows[i]["part"]["tokens"]["input"], 24);
        assert_eq!(rows[i]["part"]["tokens"]["output"], 7);
        assert!((rows[i]["part"]["cost"].as_f64().unwrap() - 0.000038).abs() < 1e-12);
    }
}

#[tokio::test]
async fn fast_human_report_keeps_both_steps_and_an_early_pipe_exit_keeps_the_file() {
    let (stdout, stderr, text) = run(&["--title", "pressure"], false, false).await;
    assert!(stdout.starts_with(&format!("{text}DONE\n")));
    assert!(stdout.contains("2 steps | 48 in / 14 out tokens | $0.000076"));
    assert_eq!(stderr.matches("tool glob ok").count(), 1);
    assert_eq!(
        stderr.matches("tool fixture_unavailable failed").count(),
        CALLS - 1
    );
    let (stdout, _, _) = run(&["--json", "--ephemeral"], false, true).await;
    assert!(stdout.is_empty());
}

#[tokio::test]
async fn text_format_preserves_both_parent_steps_under_pressure_with_one_stderr_summary() {
    let (stdout, stderr, text) = run(&["--format=text", "--ephemeral"], true, false).await;
    assert_eq!(stdout, format!("{text}DONE\n"));
    assert_eq!(
        stderr
            .matches("2 steps | 48 in / 14 out tokens | $0.000076")
            .count(),
        1
    );
    assert_eq!(stderr.matches("tool glob ok").count(), 1);
    assert_eq!(
        stderr.matches("tool fixture_unavailable failed").count(),
        CALLS - 1
    );
}
