//! Compare the live input estimate with the model's own usage report.
use super::*;

#[tokio::test]
async fn context_usage_counts_fitted_tool_results_on_the_next_request_only() {
    for flag in ["--json", "--format=json"] {
        let env = TestEnv::new();
        env.write_project_config("allow");
        env.write_workspace_file("private-source.txt", "private-source-contents\n");
        let server = MockCassetteServer::start(write_cassette(
            &env,
            "estimate-two",
            &[
                tool_use_turn("lookup", "read", &json!({"path":"private-source.txt"})),
                text_turn("Finished."),
                text_turn("Fresh."),
            ],
        ))
        .await;
        env.write_models(server.base_url());
        let output = env
            .run_cli(
                &["run", flag, "--context-usage", "read the file"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&output, 0, "two steps");
        assert!(!stderr_of(&output).contains("Estimated input"));
        let text = stdout_of(&output);
        let events = parse_events(&text);
        let owner = first_session_id(&events);
        let mut inputs = Vec::new();
        for (i, event) in events.iter().enumerate() {
            if let AgentEvent::ContextEstimated {
                session_id,
                message_id,
                estimate,
            } = event
            {
                assert_eq!(owner, *session_id);
                let AgentEvent::StepFinished {
                    session_id: step_owner,
                    message_id: step_id,
                    step,
                    usage,
                    ..
                } = &events[i + 1]
                else {
                    panic!("missing step receipt")
                };
                assert_eq!((session_id, message_id), (step_owner, step_id));
                assert_eq!(*step as usize, inputs.len() + 1);
                assert_eq!(usage.input_tokens, 24);
                let value = serde_json::to_value(estimate).unwrap();
                assert!(value.as_object().unwrap().values().all(Value::is_u64));
                assert!(
                    estimate.instructions > 0
                        && estimate.conversation > 0
                        && estimate.tool_definitions > 0
                );
                inputs.push(*estimate);
            }
        }
        assert_eq!(inputs.len(), 2);
        assert_eq!((inputs[0].tool_inputs, inputs[0].file_results), (0, 0));
        assert!(inputs[1].tool_inputs > 0 && inputs[1].file_results > 0);
        let next = env
            .run_cli(
                &["run", flag, "--continue", "next"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&next, 0, "no persistent enablement");
        assert!(!stdout_of(&next).contains("context_estimated"));
        assert!(!stderr_of(&next).contains("Estimated input"));
        assert_eq!(server.request_count(), 3);
        server.shutdown().await;
    }
}

#[tokio::test]
async fn context_usage_keeps_the_answer_and_compatibility_stream_clean() {
    for mode in ["default", "text", "transcript", "final", "opencode"] {
        let env = TestEnv::new();
        env.write_project_config("allow");
        let config = std::fs::read_to_string(&env.config_path).unwrap();
        std::fs::write(
            &env.config_path,
            format!("title_model = \"{CHEAP_MODEL}\"\n{config}"),
        )
        .unwrap();
        let server = MockCassetteServer::start(write_cassette(
            &env,
            "estimate-title",
            &[text_turn("Reply."), text_turn("Hidden title")],
        ))
        .await;
        env.write_models(server.base_url());
        let output = env
            .run_cli(
                &["run", "--format", mode, "--context-usage", "hidden request"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&output, 0, mode);
        assert_eq!(server.request_count(), 2);
        let text = stdout_of(&output);
        let err = stderr_of(&output);
        let lines = err
            .lines()
            .filter(|line| line.starts_with("Estimated input · "))
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 1, "{mode} {err}");
        assert!(
            lines[0].contains("Instructions ")
                && lines[0].contains("Tool schemas ")
                && lines[0].contains("Conversation ")
        );
        for name in ["hidden request", "Hidden title", "Reply.", TEST_API_KEY] {
            assert!(!lines[0].contains(name));
        }
        assert!(!text.contains("Estimated input") && !text.contains("context_estimated"));
        assert!(text.contains("Reply."));
        if mode == "opencode" {
            let rows = text
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            let steps = rows
                .iter()
                .filter(|v| v["type"] == "step_finish")
                .collect::<Vec<_>>();
            assert_eq!(steps.len(), 1);
            assert_eq!(steps[0]["part"]["tokens"]["input"], 24);
        } else if mode == "final" {
            assert_eq!(text, "Reply.\n");
            assert!(
                err.contains("48 in / 14 out tokens") && err.contains("includes 1 title request"),
                "{err}"
            );
        }
        server.shutdown().await;
    }
}

#[tokio::test]
async fn context_usage_skips_a_rejected_provider_request() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let rejection=json!({"status":400,"sse_frames":["{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"Invalid request\"}}"]}).to_string();
    let server =
        MockCassetteServer::start(write_cassette(&env, "estimate-rejected", &[rejection])).await;
    env.write_models(server.base_url());
    let output = env
        .run_cli(
            &["run", "--json", "--context-usage", "hello"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&output, 1, "rejected provider request");
    assert!(!parse_events(&stdout_of(&output))
        .iter()
        .any(|v| matches!(v, AgentEvent::ContextEstimated { .. })));
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}
