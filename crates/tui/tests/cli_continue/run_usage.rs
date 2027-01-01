//! Human totals include this invocation's title model. A later run on
//! the same session and step-only machine streams must never inherit it.
use super::*;

fn setup() -> TestEnv {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let config = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("title_model = \"{CHEAP_MODEL}\"\n{config}"),
    )
    .unwrap();
    env
}

#[tokio::test]
async fn run_usage_charges_the_title_only_to_the_invocation_that_requested_it() {
    let env = setup();
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "title-usage",
        &[
            text_turn("Reply."),
            text_turn("Private title"),
            text_turn("Next."),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let first = env
        .run_cli(
            &["run", "--format=final", "hello"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&first, 0, "title usage");
    assert_eq!(server.request_count(), 2);
    let requests = server.recorded_requests();
    assert_eq!(requests[0].json()["model"], TEST_MODEL);
    assert_eq!(requests[1].json()["model"], CHEAP_MODEL);
    assert_eq!(stdout_of(&first), "Reply.\n");
    let summary = stderr_of(&first);
    assert!(
        summary.contains("1 steps | 48 in / 14 out tokens | $0.000057 | includes 1 title request"),
        "{summary}"
    );
    assert!(!summary.contains("Private title"));
    let next = env
        .run_cli(
            &["run", "--format=final", "--continue", "another"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&next, 0, "fresh totals on continue");
    assert_eq!(stdout_of(&next), "Next.\n");
    let summary = stderr_of(&next);
    assert!(
        summary.contains("1 steps | 24 in / 7 out tokens | $0.000038"),
        "{summary}"
    );
    assert!(!summary.contains("title request"));
    assert_eq!(server.request_count(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn run_usage_keeps_the_title_out_of_step_receipts_and_json() {
    for format in ["--json", "--format=opencode"] {
        let env = setup();
        let server = MockCassetteServer::start(write_cassette(
            &env,
            "title-json",
            &[text_turn("Visible answer"), text_turn("Private title")],
        ))
        .await;
        env.write_models(server.base_url());
        let out = env
            .run_cli(&["run", format, "hello"], Some(TEST_API_KEY), None)
            .await;
        assert_exit(&out, 0, "step-only output");
        assert_eq!(server.request_count(), 2);
        let text = stdout_of(&out);
        assert!(
            !text.contains("title request")
                && !text.contains("Private title")
                && !text.contains(CHEAP_MODEL)
        );
        if format == "--json" {
            let events = parse_events(&text);
            let usage: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::StepFinished { usage, .. } => {
                        Some((usage.input_tokens, usage.output_tokens))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(usage, [(24, 7)]);
        } else {
            let rows: Vec<Value> = text
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let end: Vec<_> = rows.iter().filter(|r| r["type"] == "step_finish").collect();
            assert_eq!(end.len(), 1);
            assert_eq!(end[0]["part"]["tokens"]["input"], 24);
            assert_eq!(end[0]["part"]["tokens"]["output"], 7);
        }
        server.shutdown().await;
    }
}
