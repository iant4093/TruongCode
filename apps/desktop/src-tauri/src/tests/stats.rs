use super::*;
use crate::app::stats::Period;
use opencode_core::{
    agent::{AuxiliaryKind, AuxiliaryUsage, MessageStore},
    now_millis, TokenUsage,
};
use opencode_storage::repository::SqliteRepository;
use opencode_tui::cli::stats::DAY;

fn target(snapshot: &WorkspaceSnapshot) -> Value {
    json!({
        "chat":{"session_id":snapshot.session.as_ref().map(|s| s.id),
            "workspace":snapshot.workspace_path, "model":snapshot.model_id,"agent":snapshot.agent},
        "mode": snapshot.mode, "created_at": snapshot.session.as_ref().map(|s|s.created_at),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_stats_ipc_is_scoped_redacted_and_includes_auxiliary_costs_once() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let parent = runtime.new_session().await.unwrap().session;
    let owner = runtime.bootstrap().await.unwrap();
    let child = create_history_child(&fixture, &owner.workspace_path, "private worker", parent.id);
    let foreign = create_history_session(&fixture, "/private-project", "private chat");
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let now = now_millis();
    repo.append_message(&Message::new(
        parent.id,
        Role::Assistant,
        vec![
            MessagePart::step_meta(TEST_MODEL, 100, 25, 10, 5, 0.5),
            MessagePart::tool_call("private-call", "read", json!({"path":"private-file"})),
        ],
        now,
    ))
    .unwrap();
    repo.append_message(&Message::new(
        child,
        Role::Assistant,
        vec![
            MessagePart::step_meta("private-model", 7, 2, 5, 0, 0.2),
            MessagePart::tool_call(
                "private-c",
                "private_mcp_service",
                json!({"key":"private-key"}),
            ),
        ],
        now,
    ))
    .unwrap();
    repo.append_message(&Message::text(parent.id, Role::User, "private prompt", now))
        .unwrap();
    for (session, created_at) in [
        (parent.id, now - DAY * 800),
        (foreign, now),
        (parent.id, now + DAY),
    ] {
        repo.append_message(&Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::step_meta(TEST_MODEL, 500, 1, 0, 0, 2.0)],
            created_at,
        ))
        .unwrap();
    }
    for kind in [AuxiliaryKind::Title, AuxiliaryKind::Compaction] {
        repo.record_auxiliary_usage(&AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: parent.id,
            model_id: TEST_MODEL.into(),
            created_at: now,
            kind,
            cost_usd: 0.1,
            usage: TokenUsage {
                input_tokens: 8,
                output_tokens: 2,
                ..TokenUsage::default()
            },
        })
        .unwrap();
    }
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let open = |value| invoke_ipc(&view, "open_workspace_stats", json!({"target":value}));
    let accepted = target(&owner);
    for (key, value) in [
        ("/chat/workspace", json!("/private-project")),
        ("/chat/session_id", json!(child)),
        ("/chat/agent", json!("custom")),
        ("/chat/model", json!("private-model")),
        ("/created_at", json!(0)),
        ("/mode", json!("plan")),
    ] {
        let mut bad = accepted.clone();
        *bad.pointer_mut(key).unwrap() = value;
        let denied = open(bad).unwrap_err();
        assert!(!denied.to_string().contains("private"));
    }
    let id = open(accepted).unwrap();
    let read = |revision, period| {
        invoke_ipc(
            &view,
            "read_workspace_stats",
            json!({"id":id,"revision":revision,"period":period}),
        )
    };
    assert!(read(0, "today").is_err());
    assert!(read(1, "all_projects").is_err());
    let report = read(1, "seven_days").unwrap();
    assert_eq!(report["id"], id);
    assert_eq!(report["revision"], 1);
    assert_eq!(report["period"], "seven_days");
    assert_eq!(report["sessions"], 1);
    assert_eq!(report["subagents"], 1);
    assert_eq!(report["active_days"], 1);
    assert_eq!(report["longest_streak"], 1);
    assert_eq!(report["assistant_messages"], 2);
    assert_eq!(report["user_messages"], 1);
    assert_eq!(report["activity"], json!([[now / DAY, 2]]));
    assert_eq!(report["tokens"], 169);
    assert_eq!(report["usage"]["steps"], 2);
    assert_eq!(
        report["coverage"],
        json!({
            "missing_steps":0,"unconfirmed_costs":0,"missing_tokens":0
        })
    );
    assert_eq!(report["usage"]["titles"], 1);
    assert_eq!(report["usage"]["compactions"], 1);
    assert!((report["usage"]["cost_usd"].as_f64().unwrap() - 0.9).abs() < 1e-8);
    assert_eq!(report["unknown_cache"], true);
    assert_eq!(report["models"][0]["name"], TEST_MODEL);
    assert_eq!(report["models"][1]["name"], "Other models");
    assert_eq!(report["tool_calls"], 2);
    assert_eq!(
        report["tool_outcomes"],
        json!({"succeeded": 0, "failed": 0, "unfinished": 2})
    );
    assert_eq!(
        report["tools"],
        json!([
            {"name": "read", "calls": 1, "outcomes": {"succeeded": 0, "failed": 0, "unfinished": 1}},
            {"name": "Other tools", "calls": 1, "outcomes": {"succeeded": 0, "failed": 0, "unfinished": 1}}
        ])
    );
    assert!(!report.to_string().contains("private"));
    assert!(!report.to_string().contains(&owner.workspace_path));
    assert!(!report.to_string().contains(&parent.id.to_string()));
    let all = read(2, "all").unwrap();
    assert_eq!(all["tokens"], 670);
    assert_eq!(all["active_days"], 2);
    assert_eq!(all["history_limited"], true);
    assert_eq!(all["activity"], report["activity"]);
    assert_eq!(all["tools"], report["tools"]);
    assert_eq!(all["tool_outcomes"], report["tool_outcomes"]);
    assert!(read(1, "today").is_err());
    assert!(read(2, "all").is_err());
    repo.record_auxiliary_usage(&AuxiliaryUsage {
        id: Uuid::new_v4(),
        session_id: parent.id,
        model_id: "private-side-question-model".into(),
        created_at: now,
        kind: AuxiliaryKind::Aside,
        cost_usd: 0.06,
        usage: TokenUsage {
            input_tokens: 4,
            output_tokens: 2,
            ..Default::default()
        },
    })
    .unwrap();
    let newer = read(3, "seven_days").unwrap();
    assert_eq!(newer["tokens"], 175);
    assert_eq!(newer["usage"]["asides"], 1);
    assert_eq!(newer["usage"]["steps"], 2);
    assert_eq!(newer["models"][1]["name"], "Other models");
    assert_eq!(newer["models"][1]["usage"]["asides"], 1);
    assert_eq!(newer["activity"], report["activity"]);
    assert!(!newer.to_string().contains("private"));
    assert!(newer["usage"].get("goal_checks").is_none());
    repo.record_auxiliary_usage(&AuxiliaryUsage {
        id: Uuid::new_v4(),
        session_id: parent.id,
        model_id: "private-goal-check-model".into(),
        created_at: now,
        kind: AuxiliaryKind::Goal,
        cost_usd: 0.09,
        usage: TokenUsage {
            input_tokens: 7,
            output_tokens: 1,
            ..Default::default()
        },
    })
    .unwrap();
    let goals = read(4, "seven_days").unwrap();
    assert_eq!(goals["tokens"], 183);
    assert_eq!(goals["usage"]["goal_checks"], 1);
    assert_eq!(goals["usage"]["asides"], 1);
    assert_eq!(goals["usage"]["steps"], 2);
    assert!((goals["usage"]["cost_usd"].as_f64().unwrap() - 1.05).abs() < 1e-8);
    assert_eq!(goals["models"][1]["name"], "Other models");
    assert_eq!(goals["models"][1]["usage"]["goal_checks"], 1);
    assert_eq!(goals["models"][1]["usage"]["asides"], 1);
    assert_eq!(goals["activity"], report["activity"]);
    assert!(!goals.to_string().contains("private"));
    // Missing, unpriced, charge-only and conflicting reports all have
    // different meanings. Include a concurrent child and a foreign scope.
    for (session, parts) in [
        (child, vec![MessagePart::text("private reply")]),
        (
            child,
            vec![MessagePart::step_meta("private-route", 3, 7, 0, 0, 0.0)],
        ),
        (
            parent.id,
            vec![MessagePart::step_meta(TEST_MODEL, 0, 0, 0, 0, 0.25)],
        ),
        (
            parent.id,
            vec![
                MessagePart::step_meta(TEST_MODEL, 999, 0, 0, 0, 50.0),
                MessagePart::step_meta(TEST_MODEL, 888, 0, 0, 0, 80.0),
            ],
        ),
        (foreign, vec![MessagePart::text("private outside")]),
    ] {
        repo.append_message(&Message::new(session, Role::Assistant, parts, now))
            .unwrap();
    }
    let partial = read(5, "seven_days").unwrap();
    assert_eq!(
        partial["coverage"],
        json!({
            "missing_steps":2,"unconfirmed_costs":1,"missing_tokens":1
        })
    );
    assert_eq!(partial["assistant_messages"], 6);
    assert_eq!(partial["usage"]["steps"], 4);
    assert_eq!(partial["tokens"], 193);
    assert!((partial["usage"]["cost_usd"].as_f64().unwrap() - 1.30).abs() < 1e-8);
    assert!(!partial.to_string().contains("private"));
    assert!(read(5, "year").is_err());
    invoke_ipc(&view, "close_workspace_stats", json!({"id":id})).unwrap();
    assert!(read(3, "year").is_err());
    assert!(read(4, "year").is_err());
    assert!(read(5, "year").is_err());
    assert!(read(6, "year").is_err());
    // A concurrent window moved the chat, leaving our in-memory owner stale.
    let stale = open(target(&owner)).unwrap();
    repo.move_session_to_workspace(parent.id, "/other-workspace")
        .unwrap();
    let rejected = invoke_ipc(
        &view,
        "read_workspace_stats",
        json!({"id":stale,"revision":1,"period":"all"}),
    )
    .unwrap_err();
    assert!(!rejected.to_string().contains("other-workspace"));
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn workspace_stats_new_draft_is_read_only_and_replaced_views_cannot_reopen() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let open = |snapshot: &WorkspaceSnapshot| {
        runtime.open_workspace_stats(serde_json::from_value(target(snapshot)).unwrap())
    };
    let draft = runtime.begin_new_thread().await.unwrap();
    assert!(draft.session.is_none());
    let stale = open(&draft).await.unwrap();
    let fresh = open(&draft).await.unwrap();
    runtime.close_workspace_stats(stale).await;
    assert!(runtime
        .read_workspace_stats(stale, 1, Period::Year)
        .await
        .is_err());
    runtime
        .read_workspace_stats(fresh, 1, Period::Today)
        .await
        .unwrap();
    assert!(runtime.list_sessions().await.unwrap().is_empty());
    let parent = runtime.new_session().await.unwrap();
    assert!(runtime
        .read_workspace_stats(fresh, 2, Period::Today)
        .await
        .is_err());
    let ticket = open(&runtime.bootstrap().await.unwrap()).await.unwrap();
    let child = create_history_child(&fixture, &draft.workspace_path, "worker", parent.session.id);
    runtime.load_session(&child.to_string()).await.unwrap();
    assert!(open(&runtime.bootstrap().await.unwrap()).await.is_err());
    runtime
        .load_session(&parent.session.id.to_string())
        .await
        .unwrap();
    assert!(runtime
        .read_workspace_stats(ticket, 1, Period::Year)
        .await
        .is_err());
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}
