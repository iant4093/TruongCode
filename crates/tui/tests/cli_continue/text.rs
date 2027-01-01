use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_sends_read_progress_to_stderr_and_preserves_exact_answer_boundaries() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("private.txt", "private body");
    let answer = "  First line\nSecond 文\n";
    let script = [
        tool_use_turn("reader", "read", &json!({"path":"private.txt"})),
        text_turn(answer),
        text_turn("next"),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "text-format", &script)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format",
                "text",
                "--output-last-message",
                "answer.txt",
                "read once",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "answer text");
    assert_eq!(stdout_of(&out), answer);
    assert_eq!(env.read_workspace_file("answer.txt"), answer);
    let progress = stderr_of(&out);
    assert!(progress.contains("tool read started") && progress.contains("tool read ok"));
    assert!(progress.contains("| completed | 2 steps |") && progress.contains("out tokens | $"));
    for hidden in ["private.txt", "private body", "read once", "Second 文"] {
        assert!(!progress.contains(hidden));
    }
    let legacy = env
        .run_cli(
            &["run", "--format", "default", "next answer"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&legacy, 0, "legacy default");
    assert!(stdout_of(&legacy).starts_with("next\n\nsession "));
    assert!(!stderr_of(&legacy).contains("| completed |"));
    assert_eq!(server.request_count(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn text_format_conflicts_with_json_before_creating_a_session() {
    let env = TestEnv::new();
    let out = env
        .run_cli(&["run", "--format=text", "--json", "x"], None, None)
        .await;
    assert_exit(&out, 2, "one output format");
    assert!(out.stdout.is_empty());
    let message = stderr_of(&out);
    assert!(message.contains("--json") && message.contains("--format"));
    assert!(!env.db_path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_retains_usage_and_an_explicit_answer_after_a_reader_closes() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "text-pipe",
        &[text_turn("kept"), text_turn("also kept")],
    ))
    .await;
    env.write_models(server.base_url());
    for save in [false, true] {
        let mut command =
            temporary_command(&env, &["run", "--ephemeral", "--format=text", "hello"]);
        if save {
            command.args(["-o", "answer.txt"]);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take().unwrap());
        let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_exit(&out, 0, "closed text reader");
        let progress = stderr_of(&out);
        assert!(!progress.contains("Broken pipe") && !progress.contains("kept"));
        assert!(progress.contains("| completed | 1 steps | 24 in / 7 out tokens | $0.000038"));
        assert_eq!(env.workspace.join("answer.txt").exists(), save);
        no_run_scratch(&env);
    }
    assert_eq!(env.read_workspace_file("answer.txt"), "also kept");
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_only_publishes_a_validated_structured_answer_once() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"],"additionalProperties":false});
    env.write_workspace_file("shape.json", &schema.to_string());
    let valid = r#"{"n":7.0}"#;
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "text-schema",
        &[text_turn(valid), text_turn(r#"{"n":"PRIVATE_INVALID"}"#)],
    ))
    .await;
    env.write_models(server.base_url());
    let run = || {
        temporary_command(
            &env,
            &[
                "run",
                "--ephemeral",
                "--format=text",
                "--output-schema",
                "shape.json",
                "answer once",
            ],
        )
    };
    let first = run_child(run(), "valid schema", None).await;
    assert_exit(&first, 0, "valid structured text");
    assert_eq!(stdout_of(&first), format!("{valid}\n"));
    assert_eq!(stderr_of(&first).matches("| completed |").count(), 1);
    let second = run_child(run(), "invalid schema", None).await;
    assert_exit(&second, 1, "invalid structured text");
    assert!(second.stdout.is_empty());
    let stderr = stderr_of(&second);
    assert!(
        stderr.contains("Invalid structured answer")
            && !stderr.contains("PRIVATE_INVALID")
            && !stderr.contains("| completed |")
    );
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

/// Prefix one ordinary text or tool response with a signed reasoning block.
/// Ending after the first fragments leaves the block and provider turn open.
fn split_reasoning(turn: &str, tail: &str, interrupted: bool) -> String {
    let mut data: Value = serde_json::from_str(turn).unwrap();
    let frames = data["sse_frames"].as_array_mut().unwrap();
    let rest = frames.split_off(1);
    let event = |name: &str, body: Value| json!(format!("event: {name}\ndata: {body}\n\n"));
    frames.push(event(
        "content_block_start",
        json!({
            "type":"content_block_start", "index":0,
            "content_block":{"type":"thinking", "thinking":"", "signature":""}
        }),
    ));
    for text in ["分", "", "\u{1b}", "割 ", "\u{202e}", tail] {
        frames.push(event(
            "content_block_delta",
            json!({
                "type":"content_block_delta", "index":0,
                "delta":{"type":"thinking_delta","thinking":text}
            }),
        ));
    }
    if !interrupted {
        frames.push(event(
            "content_block_delta",
            json!({
                "type":"content_block_delta", "index":0,
                "delta":{"type":"signature_delta","signature":"PRIVATE_SIGNATURE"}
            }),
        ));
        frames.push(event(
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ));
        frames.extend(rest.iter().map(|frame| {
            json!(frame
                .as_str()
                .unwrap()
                .replace("\"index\":0", "\"index\":1"))
        }));
    }
    data.to_string()
}

#[tokio::test]
async fn human_and_text_reasoning_blocks_finish_before_tools_and_answers_without_repeating_labels()
{
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("example.txt", "Local file");
    let script = [
        split_reasoning(
            &tool_use_turn("one", "read", &json!({"path":"example.txt"})),
            "before tool",
            false,
        ),
        split_reasoning(&text_turn("Answer"), "after tool\n", false),
    ];
    let responses: Vec<_> = script.iter().cycle().take(4).cloned().collect();
    let server = MockCassetteServer::start(write_cassette(&env, "reasoning", &responses)).await;
    env.write_models(server.base_url());
    for format in ["--format=default", "--format=text"] {
        let out = env
            .run_cli(
                &["run", format, "--thinking", "--title", "Reasoning", "Read"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "reasoning before tool and answer");
        let stderr = stderr_of(&out);
        assert_eq!(stderr.matches("Thinking: ").count(), 2, "{stderr}");
        assert!(
            stderr.contains("Thinking: 分割 before tool\ntool read "),
            "{stderr}"
        );
        assert!(stderr.contains("Thinking: 分割 after tool\n"), "{stderr}");
        assert!(!stderr.contains("after tool\n\n"));
        assert!(
            !stderr.contains("PRIVATE_SIGNATURE")
                && !stderr.contains('\x1b')
                && !stderr.contains('\u{202e}')
        );
        let stdout = stdout_of(&out);
        assert!(stdout.starts_with("Answer\n"));
        assert!(
            !stdout.contains("分割")
                && !stdout.contains("Thinking:")
                && !stdout.contains("PRIVATE_SIGNATURE")
        );
    }
    assert_eq!(server.request_count(), 4);
    server.shutdown().await;
}

#[tokio::test]
async fn failed_reasoning_stream_closes_before_diagnostics_only_when_requested() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let interrupted = split_reasoning(&text_turn("PRIVATE_ANSWER"), "unfinished", true);
    let server =
        MockCassetteServer::start(write_cassette(&env, "cut-thinking", &vec![interrupted; 4]))
            .await;
    env.write_models(server.base_url());
    for format in ["--format=default", "--format=text"] {
        for enabled in [false, true] {
            let mut args = vec!["run", format, "--title", "Reasoning", "Answer"];
            if enabled {
                args.push("--thinking");
            }
            let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&output, 1, "reasoning EOF");
            assert!(output.stdout.is_empty());
            let stderr = stderr_of(&output);
            assert_eq!(
                stderr.contains("Thinking: 分割 unfinished\nerror: "),
                enabled,
                "{stderr}"
            );
            assert_eq!(stderr.contains("unfinished"), enabled);
            assert!(stderr.contains("stream ended before message_stop"));
            assert!(!stderr.contains("PRIVATE_ANSWER") && !stderr.contains("PRIVATE_SIGNATURE"));
        }
    }
    assert_eq!(server.request_count(), 4);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn human_run_costs_distinguish_tiny_and_unpriced_without_changing_json_events() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let answer = "A quoted cost $123.00 is only answer text.";
    let turns = vec![text_turn(answer); 8];
    let server = MockCassetteServer::start(write_cassette(&env, "run-prices", &turns)).await;
    env.write_models(server.base_url());
    let original = std::fs::read_to_string(&env.models_path).unwrap();
    for (rate, expected, charge) in [
        ("0.0", "cost unreported | pricing unconfirmed", 0.0),
        ("0.001", "<$0.000001", 0.000000031),
    ] {
        let catalog = original
            .replacen(
                "input_cost_per_mtok = 1.0",
                &format!("input_cost_per_mtok = {rate}"),
                1,
            )
            .replacen(
                "output_cost_per_mtok = 2.0",
                &format!("output_cost_per_mtok = {rate}"),
                1,
            );
        std::fs::write(&env.models_path, catalog).unwrap();
        for format in ["default", "text", "json", "opencode"] {
            let out = env
                .run_cli(
                    &["run", "--ephemeral", "--format", format, "question"],
                    Some(TEST_API_KEY),
                    None,
                )
                .await;
            assert_exit(&out, 0, "run prices");
            let stdout = stdout_of(&out);
            let stderr = stderr_of(&out);
            if matches!(format, "json" | "opencode") {
                let charges: Vec<f64> = if format == "json" {
                    parse_events(&stdout)
                        .into_iter()
                        .filter_map(|event| match event {
                            AgentEvent::StepFinished { cost_usd, .. } => Some(cost_usd),
                            _ => None,
                        })
                        .collect()
                } else {
                    stdout
                        .lines()
                        .map(|row| serde_json::from_str::<Value>(row).unwrap())
                        .filter(|row| row["type"] == "step_finish")
                        .map(|row| row["part"]["cost"].as_f64().unwrap())
                        .collect()
                };
                assert_eq!(charges.len(), 1);
                assert!((charges[0] - charge).abs() < 1e-16);
                assert!(!stdout.contains(expected) && !stderr.contains(expected));
                continue;
            }
            let summary = if format == "text" {
                assert_eq!(stdout, format!("{answer}\n"));
                assert!(!stderr.contains("$123"));
                stderr
            } else {
                assert!(stdout.starts_with(&format!("{answer}\n\nsession ")));
                assert!(!stderr.contains("| completed |"));
                stdout
            };
            assert!(
                summary.ends_with(&format!(
                    "| completed | 1 steps | 24 in / 7 out tokens | {expected}\n"
                )),
                "{summary}"
            );
            assert!(!summary.contains("$0.000000"));
        }
    }
    assert_eq!(server.request_count(), turns.len());
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_run_discloses_partial_spend_when_a_followup_omits_token_counts() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("private.txt", "private body");
    let mut followup: Value = serde_json::from_str(&text_turn("done")).unwrap();
    for frame in followup["sse_frames"].as_array_mut().unwrap() {
        let (event, data) = frame.as_str().unwrap().split_once("\ndata: ").unwrap();
        let mut body: Value = serde_json::from_str(data).unwrap();
        let owner = match event {
            "event: message_start" => &mut body["message"],
            "event: message_delta" => &mut body,
            _ => continue,
        };
        assert!(owner.as_object_mut().unwrap().remove("usage").is_some());
        *frame = Value::String(format!("{event}\ndata: {body}\n\n"));
    }
    let script = [
        tool_use_turn("read_once", "read", &json!({"path":"private.txt"})),
        followup.to_string(),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "run-partial", &script)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", "--format=text", "question"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "partial cost");
    assert_eq!(stdout_of(&out), "done\n");
    let stderr = stderr_of(&out);
    assert!(
        stderr.ends_with(concat!(
            "2 steps | 24 in / 12 out tokens | $0.000048 (partial)",
            " | pricing unconfirmed | token counts incomplete\n",
        )),
        "{stderr}"
    );
    assert!(!stderr.contains("private"));
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcript_keeps_parent_progress_in_order_but_the_saved_answer_is_only_the_final_text() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("private-input.txt", "PRIVATE_CONTENT");
    let script = [
        split_reasoning(
            &tool_use_turn("file", "read", &json!({"path":"private-input.txt"})),
            "before",
            false,
        ),
        split_reasoning(&text_turn("Done."), "after\n", false),
    ];
    let responses: Vec<_> = script.iter().cycle().take(6).cloned().collect();
    let server = MockCassetteServer::start(write_cassette(&env, "transcript", &responses)).await;
    env.write_models(server.base_url());
    for thinking in [true, false] {
        let mut args = vec!["run", "--ephemeral", "--format=transcript", "inspect"];
        if thinking {
            args.extend(["--thinking", "-o", "final.txt"]);
        }
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "readable transcript");
        let report = stdout_of(&out);
        let expected = if thinking {
            "Thinking: 分割 before\ntool read started\ntool read ok\nThinking: 分割 after\nDone.\n"
        } else {
            "tool read started\ntool read ok\nDone.\n"
        };
        assert_eq!(report, expected);
        let totals = stderr_of(&out);
        assert!(totals.contains("| completed | 2 steps"));
        for hidden in [
            "PRIVATE_CONTENT",
            "PRIVATE_SIGNATURE",
            "private-input.txt",
            "Thinking:",
            "tool read",
            "Done.",
        ] {
            assert!(!totals.contains(hidden), "{totals}");
        }
    }
    assert_eq!(env.read_workspace_file("final.txt"), "Done.");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = temporary_command(
        &env,
        &[
            "run",
            "--ephemeral",
            "--format=opencode-text",
            "--thinking",
            "inspect",
            "-o",
            "closed.txt",
        ],
    )
    .stdout(writer)
    .stderr(Stdio::piped())
    .output()
    .await
    .unwrap();
    assert_exit(&out, 0, "closed transcript");
    assert_eq!(env.read_workspace_file("closed.txt"), "Done.");
    assert_eq!(server.request_count(), 6);
    server.shutdown().await;
}

#[tokio::test]
async fn transcript_refuses_a_structured_stream_before_startup() {
    let env = TestEnv::new();
    let out = env
        .run_cli(
            &[
                "run",
                "--format=transcript",
                "--output-schema",
                "PRIVATE.json",
                "x",
            ],
            None,
            None,
        )
        .await;
    assert_exit(&out, 1, "mixed stdout formats");
    assert!(out.stdout.is_empty());
    assert!(stderr_of(&out).contains("structured") && !stderr_of(&out).contains("PRIVATE"));
    assert!(!env.db_path().exists());
}

#[tokio::test]
async fn final_format_excludes_tool_preambles_and_sanitizes_only_the_printed_copy() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("sample.txt", "private tool body");
    let mut prior: Value = serde_json::from_str(&tool_use_turn(
        "reader",
        "read",
        &json!({"path":"sample.txt"}),
    ))
    .unwrap();
    let intro: Value = serde_json::from_str(&text_turn("I will inspect the file.")).unwrap();
    let frames = prior["sse_frames"].as_array_mut().unwrap();
    let rest = frames.split_off(1);
    frames.extend_from_slice(&intro["sse_frames"].as_array().unwrap()[1..4]);
    frames.extend(
        rest.iter()
            .map(|f| json!(f.as_str().unwrap().replace("\"index\":0", "\"index\":1"))),
    );
    let answer = "  kept layout\tβ\r\n\u{202e}end\n";
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "final-only",
        &[
            prior.to_string(),
            split_reasoning(&text_turn(answer), "reviewed\n", false),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format",
                "final",
                "--thinking",
                "--output-last-message",
                "answer.txt",
                "inspect",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "print final parent text");
    assert_eq!(stdout_of(&out), "  kept layout\tβ\nend\n");
    let progress = stderr_of(&out);
    assert!(progress.contains("Thinking: 分割 reviewed"));
    assert!(progress.contains("tool read ok"));
    assert!(progress.contains("| completed | 2 steps |"));
    for hidden in [
        "private tool body",
        "I will inspect the file.",
        "kept layout",
        "PRIVATE_SIGNATURE",
    ] {
        assert!(!progress.contains(hidden));
    }
    assert_eq!(env.read_workspace_file("answer.txt"), answer);
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn final_format_keeps_a_pre_stream_retry_out_of_the_answer() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(
        repo_root().join("tests/cassettes/anthropic/retry_429_then_ok.jsonl"),
    )
    .await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", "--format=final", "try once more"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "retry after a rate limit");
    assert_eq!(stdout_of(&out), "recovered\n");
    assert_eq!(stderr_of(&out).matches("Retry 1 ").count(), 1);
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn final_format_prints_one_validated_reply_and_nothing_when_validation_fails() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"],"additionalProperties":false});
    env.write_workspace_file("schema.json", &schema.to_string());
    let good = r#"{"n":42.0}"#;
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "final-schema",
        &[text_turn(good), text_turn(r#"{"n":"not public"}"#)],
    ))
    .await;
    env.write_models(server.base_url());
    let args = [
        "run",
        "--format=final",
        "--output-schema",
        "schema.json",
        "return JSON",
    ];
    let first = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&first, 0, "good schema");
    assert_eq!(stdout_of(&first), format!("{good}\n"));
    let second = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&second, 1, "bad schema");
    assert!(second.stdout.is_empty());
    assert!(!stderr_of(&second).contains("not public"));
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn final_format_keeps_the_answer_file_and_receipt_when_the_reader_exits() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "pipe", "saved")).await;
    env.write_models(server.base_url());
    let mut child = temporary_command(
        &env,
        &[
            "run",
            "--ephemeral",
            "--format=final",
            "-o",
            "result.txt",
            "send",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    drop(child.stdout.take().unwrap());
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_exit(&out, 0, "closed reader");
    assert!(stderr_of(&out).contains("| completed | 1 steps |"));
    assert_eq!(env.read_workspace_file("result.txt"), "saved");
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}
