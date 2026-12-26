use super::local_project;
use opencode_core::{AgentEvent, MessagePart, Role, TurnStopReason};
use opencode_integrations::config::ConfigPaths;
use opencode_tui::runtime::{Runtime, RuntimeOptions};

#[tokio::test]
async fn oversized_required_text_keeps_the_prompt_and_explains_zero_provider_steps() {
    for instructions in [false, true] {
        let (env, server, _, _) = local_project(4096, false).await;
        let long = "Keep this unabridged project rule in every coding request.\n".repeat(400);
        let prompt = if instructions {
            std::fs::write(env.workspace.join("AGENTS.md"), &long).unwrap();
            "Inspect the project."
        } else {
            &long
        };
        let paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace);
        let runtime = Runtime::build(
            RuntimeOptions::new(env.workspace.clone())
                .with_paths(paths)
                .with_state_root(env.state_home.clone()),
        )
        .await
        .unwrap();
        let session = env.seed_session("oversized", "local-fixture/qwen3:8b");
        let mut events = runtime.events.subscribe();
        let result = runtime.runner_for(&session).run_turn(prompt).await;
        let sent = server.recorded_requests();
        let maxima: Vec<_> = sent
            .iter()
            .map(|s| s.json()["max_tokens"].clone())
            .collect();
        server.shutdown().await;
        assert!(sent.is_empty(), "sent completion budgets {maxima:?}");
        let error = result.err().unwrap().to_string();
        assert!(
            error.contains("4096") && error.contains("larger context"),
            "{error}"
        );
        assert!(!error.contains("unabridged"));
        let mut finished = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let AgentEvent::TurnFinished {
                session_id,
                steps,
                reason,
            } = event
            {
                assert_eq!(session_id, session.id);
                finished.push((steps, reason));
            }
        }
        assert_eq!(finished, [(0, TurnStopReason::Error)]);
        let history = runtime.repository.load_messages(session.id).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].role, Role::User);
        assert!(matches!(history[0].parts.as_slice(),[MessagePart::Text{text}] if text==prompt));
    }
}
