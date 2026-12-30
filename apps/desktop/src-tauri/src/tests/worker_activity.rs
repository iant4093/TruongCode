use super::*;
use crate::app::workers::Target;
use opencode_storage::repository::SqliteRepository;

fn launch(name: &str, resume: bool) -> ScriptedTurn {
    ScriptedTurn::new(tool_use_turn(
        &format!("launch_{name}_{resume}"),
        "subagent",
        &json!({"prompt":"private assignment","thread":name,"background":true,"resume":resume}),
    ))
}

fn wait(name: &str, index: usize) -> ScriptedTurn {
    ScriptedTurn::new(tool_use_turn(
        &format!("wait_{index}"),
        "subagent",
        &json!({"action":"wait","thread":name}),
    ))
}

async fn start(
    main: &MockProvider,
    child: &MockProvider,
) -> (
    WorkspaceFixture,
    Arc<AppRuntime>,
    Arc<RecordingSink>,
    Value,
    Uuid,
) {
    // Use a separate loopback endpoint for the gated child streams so parent
    // requests and child scheduling cannot contend for the same fixture.
    let fixture = general_provider_fixture(main, main, child, main, Some("agent-model"), None);
    let (runtime, sink) = start_runtime(&fixture).await;
    let parent = runtime.new_session().await.unwrap();
    let target = json!({
        "chat":{"session_id":parent.session.id,"workspace":workspace_key(&fixture.workspace),
            "agent":parent.agent,"model":parent.model_id},
        "created_at":parent.session.created_at, "model_id":parent.session.model_id,"mode":parent.mode,
    });
    let id = runtime
        .send_prompt("delegate")
        .await
        .unwrap()
        .turn_id
        .unwrap();
    (fixture, runtime, sink, target, id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_activity_ipc_stops_only_the_reviewed_launch_and_keeps_the_parent_and_sibling() {
    let main = MockProvider::start(vec![
        launch("private-left", false),
        launch("private-right", false),
        wait("private-left", 0),
        wait("private-right", 1),
        ScriptedTurn::new(text_turn("parent survived")),
    ])
    .await;
    let (one, release_one) = ScriptedTurn::gated(text_turn("private child output"));
    let (two, release_two) = ScriptedTurn::gated(text_turn("private sibling output"));
    let child = MockProvider::start(vec![one, two]).await;
    let (fixture, runtime, sink, target, turn) = start(&main, &child).await;
    wait_for_turn_requests(&child, 2, EVENT_TIMEOUT).await;
    let parent = serde_json::from_value::<Uuid>(target["chat"]["session_id"].clone()).unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let nested = create_history_child(&fixture, &workspace, "private idle worker", parent);
    create_history_child(&fixture, &workspace, "private nested worker", nested);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let list = || invoke_ipc(&view, "list_session_workers", json!({"target":target})).unwrap();
    let stop = |args| invoke_ipc(&view, "stop_session_worker", args);
    let args = |review: &Value| {
        json!({"target":target,"reviewId":review["review_id"],
        "id":review["rows"][0]["id"],"ticket":review["rows"][0]["ticket"]})
    };
    let poll = || {
        invoke_ipc(
            &view,
            "session_worker_launches",
            json!({"target":target,"turnId":turn}),
        )
    };
    let status = poll().unwrap();
    let entries = status.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for item in entries {
        assert_eq!(item.as_object().unwrap().len(), 2);
        let id = serde_json::from_value::<Uuid>(item["message_id"].clone()).unwrap();
        assert!(sink.events().iter().any(|e|matches!(e,AgentEvent::ToolCallStarted{session_id,message_id,call_id,name,..}
            if *session_id==parent && *message_id==id && name=="subagent" && item["call_id"]==*call_id)));
    }
    let other = WebviewWindowBuilder::new(&app, "side", Default::default())
        .build()
        .unwrap();
    assert!(invoke_ipc(
        &other,
        "session_worker_launches",
        json!({"target":target,"turnId":turn})
    )
    .is_err());
    assert!(invoke_ipc(
        &view,
        "session_worker_launches",
        json!({"target":target,"turnId":Uuid::new_v4()})
    )
    .is_err());
    let mut wrong = target.clone();
    wrong["created_at"] = json!(0);
    assert!(invoke_ipc(
        &view,
        "session_worker_launches",
        json!({"target":wrong,"turnId":turn})
    )
    .is_err());
    let initial = list();
    assert_eq!(initial.as_object().unwrap().len(), 3);
    assert_eq!(initial["rows"].as_array().unwrap().len(), 2);
    for row in initial["rows"].as_array().unwrap() {
        assert_eq!(row.as_object().unwrap().len(), 3);
        assert_eq!(row["mode"], "explore");
        assert!(row["ticket"].is_string());
    }
    assert!(!initial.to_string().contains("private"));
    assert_ne!(initial["rows"][0]["ticket"], initial["rows"][1]["ticket"]);
    let refreshed = list();
    assert_ne!(initial["review_id"], refreshed["review_id"]);
    assert!(stop(args(&initial)).is_err());
    invoke_ipc(
        &view,
        "dismiss_session_workers",
        json!({"reviewId":refreshed["review_id"]}),
    )
    .unwrap();
    assert!(stop(args(&refreshed)).is_err());

    let before_switch = list();
    runtime.load_session(&nested.to_string()).await.unwrap();
    assert!(invoke_ipc(&view, "list_session_workers", json!({"target":target})).is_err());
    assert!(poll().is_err());
    runtime.load_session(&parent.to_string()).await.unwrap();
    assert!(stop(args(&before_switch)).is_err());
    let changed = list();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let victim: Uuid = serde_json::from_value(changed["rows"][0]["id"].clone()).unwrap();
    let sibling: Uuid = serde_json::from_value(changed["rows"][1]["id"].clone()).unwrap();
    db.update_session_mode(victim, AgentMode::Plan).unwrap();
    assert!(stop(args(&changed)).is_err());
    db.update_session_mode(victim, AgentMode::Explore).unwrap();
    assert!(
        stop(args(&changed)).is_err(),
        "ticket is spent on a failed recheck"
    );
    let approved = list();
    let valid = args(&approved);
    for (path, wrong) in [
        ("/target/chat/workspace", json!("/elsewhere")),
        ("/target/chat/session_id", json!(sibling)),
        ("/target/chat/agent", json!("other")),
        ("/target/chat/model", json!("other")),
        ("/target/mode", json!("plan")),
        ("/target/created_at", json!(0)),
        ("/id", json!(parent)),
        ("/id", json!(nested)),
        ("/id", json!(sibling)),
        ("/ticket", approved["rows"][1]["ticket"].clone()),
    ] {
        let mut attempt = valid.clone();
        *attempt.pointer_mut(path).unwrap() = wrong;
        assert!(stop(attempt).is_err(), "unexpectedly accepted {path}");
    }
    invoke_ipc(
        &view,
        "dismiss_session_workers",
        json!({"reviewId":initial["review_id"]}),
    )
    .unwrap();
    // Passive reads must never disrupt a held confirmation.
    assert_eq!(poll().unwrap(), status);
    assert_eq!(poll().unwrap(), status);
    assert_eq!(stop(valid.clone()).unwrap(), true);
    assert!(stop(valid).is_err());
    assert!(matches!(
        wait_for_turn_finished(&sink, victim, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    assert!(runtime.bootstrap().await.unwrap().busy);
    // The bridge can deliver TurnFinished just before the runner releases
    // its active-child guard. Wait for that exact guard to drain.
    let remaining = tokio::time::timeout(EVENT_TIMEOUT, async {
        loop {
            let snapshot = list();
            if snapshot["rows"].as_array().unwrap().len() == 1 {
                break snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(remaining["rows"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["rows"][0]["id"], sibling.to_string());
    assert_eq!(poll().unwrap().as_array().unwrap().len(), 1);
    let _ = release_one.send(());
    let _ = release_two.send(());
    assert!(matches!(
        wait_for_turn_finished(&sink, sibling, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert!(matches!(
        wait_for_turn_finished(&sink, parent, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(stop(args(&remaining)).is_err());
    assert!(poll().is_err());
    runtime.shutdown().await;
    main.shutdown().await;
    child.shutdown().await;
}

#[tokio::test]
async fn worker_activity_never_retargets_a_resumed_worker_in_the_same_turn() {
    let main = MockProvider::start(vec![
        launch("task", false),
        wait("task", 0),
        launch("task", true),
        wait("task", 1),
        ScriptedTurn::new(text_turn("done")),
    ])
    .await;
    let (one, release_one) = ScriptedTurn::gated(text_turn("first answer"));
    let (two, release_two) = ScriptedTurn::gated(text_turn("second answer"));
    let child = MockProvider::start(vec![one, two]).await;
    let (_fixture, runtime, sink, target, turn) = start(&main, &child).await;
    let target: Target = serde_json::from_value(target).unwrap();
    wait_for_turn_requests(&child, 1, EVENT_TIMEOUT).await;
    let first = runtime.list_session_workers(target.clone()).await.unwrap();
    let worker = &first.rows[0];
    let initial = runtime
        .session_worker_launches(target.clone(), turn)
        .await
        .unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].call_id, "launch_task_false");
    release_one.send(()).unwrap();
    wait_for_turn_requests(&child, 2, EVENT_TIMEOUT).await;
    assert!(runtime
        .stop_session_worker(
            target.clone(),
            first.review_id,
            worker.id,
            worker.ticket.unwrap()
        )
        .await
        .is_err());
    let current = runtime
        .session_worker_launches(target.clone(), turn)
        .await
        .unwrap();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].call_id, "launch_task_true");
    assert_ne!(current[0].message_id, initial[0].message_id);
    let second = runtime.list_session_workers(target).await.unwrap();
    assert_eq!(second.rows[0].id, worker.id);
    assert_ne!(second.rows[0].ticket, worker.ticket);
    release_two.send(()).unwrap();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!sink.events().iter().any(|event| matches!(
        event,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    )));
    runtime.shutdown().await;
    child.shutdown().await;
    main.shutdown().await;
}

#[tokio::test]
async fn worker_activity_foreground_child_is_visible_without_a_stop_ticket() {
    let main = MockProvider::start(vec![
        ScriptedTurn::new(subagent_tool_turn("look around")),
        ScriptedTurn::new(text_turn("done")),
    ])
    .await;
    let (one, release) = ScriptedTurn::gated(text_turn("answer"));
    let child = MockProvider::start(vec![one]).await;
    let (_fixture, runtime, sink, target, turn) = start(&main, &child).await;
    wait_for_turn_requests(&child, 1, EVENT_TIMEOUT).await;
    let target: Target = serde_json::from_value(target).unwrap();
    let review = runtime.list_session_workers(target.clone()).await.unwrap();
    assert_eq!(review.rows.len(), 1);
    assert!(review.rows[0].ticket.is_none());
    assert!(runtime
        .session_worker_launches(target.clone(), turn)
        .await
        .unwrap()
        .is_empty());
    assert!(runtime
        .stop_session_worker(target, review.review_id, review.rows[0].id, Uuid::new_v4())
        .await
        .is_err());
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, review.rows[0].id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    child.shutdown().await;
    main.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_activity_groups_only_live_nested_explore_and_never_grants_a_helper_stop() {
    let main = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("private assignment")),
        ScriptedTurn::new(text_turn("parent done")),
    ])
    .await;
    let (answer, release_general) = ScriptedTurn::gated(text_turn("done looking"));
    let general = MockProvider::start(vec![
        ScriptedTurn::new(tool_use_turn(
            "nested",
            "subagent",
            &json!({"agent":"explore","prompt":"private lookup"}),
        )),
        answer,
    ])
    .await;
    let (lookup, release_lookup) = ScriptedTurn::gated(text_turn("private result"));
    let explore = MockProvider::start(vec![lookup]).await;
    let title = MockProvider::start(vec![ScriptedTurn::new(text_turn("private title"))]).await;
    let fixture = general_provider_fixture(
        &main,
        &general,
        &explore,
        &title,
        Some("agent-model"),
        Some("general-model"),
    );
    let config = std::fs::read_to_string(&fixture.paths.global_config).unwrap();
    std::fs::write(
        &fixture.paths.global_config,
        format!("{config}\n[experimental]\nsubagent_depth = 2\n"),
    )
    .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    let root = runtime.new_session().await.unwrap();
    let target: Target = serde_json::from_value(json!({
        "chat":{"session_id":root.session.id,"workspace":workspace_key(&fixture.workspace),
            "agent":root.agent,"model":root.model_id},
        "created_at":root.session.created_at,"model_id":root.session.model_id,"mode":root.mode,
    }))
    .unwrap();
    let turn = runtime
        .send_prompt("delegate")
        .await
        .unwrap()
        .turn_id
        .unwrap();
    wait_for_turn_requests(&explore, 1, EVENT_TIMEOUT).await;
    let live = runtime.list_session_workers(target.clone()).await.unwrap();
    assert_eq!(live.rows.len(), 2);
    let parent = &live.rows[0];
    let leaf = &live.rows[1];
    assert!(parent.parent_id.is_none() && parent.ticket.is_none());
    assert_eq!(parent.mode, AgentMode::Build);
    assert_eq!(leaf.mode, AgentMode::Explore);
    assert_eq!(leaf.parent_id, Some(parent.id));
    assert!(leaf.ticket.is_none());
    let wire = serde_json::to_value(&live).unwrap();
    assert_eq!(wire["rows"][0].as_object().unwrap().len(), 3);
    assert_eq!(wire["rows"][1].as_object().unwrap().len(), 4);
    assert!(!wire.to_string().contains("private"));
    assert!(runtime
        .stop_session_worker(target.clone(), live.review_id, leaf.id, Uuid::new_v4())
        .await
        .is_err());
    assert!(runtime
        .session_worker_launches(target.clone(), turn)
        .await
        .unwrap()
        .is_empty());
    release_lookup.send(()).unwrap();
    wait_for_turn_requests(&general, 2, EVENT_TIMEOUT).await;
    let later = runtime.list_session_workers(target.clone()).await.unwrap();
    assert_eq!(later.rows.len(), 1);
    assert_eq!(later.rows[0].id, parent.id);
    release_general.send(()).unwrap();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(runtime.list_session_workers(target).await.is_err());
    runtime.shutdown().await;
    title.shutdown().await;
    explore.shutdown().await;
    general.shutdown().await;
    main.shutdown().await;
}
