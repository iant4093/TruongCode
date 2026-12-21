use super::*;
use crate::activity::Activity;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_turn_can_sleep_while_waiting_for_a_question_and_wakes_to_finish() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("ask_once", &two_question_args())),
        ScriptedTurn::new(text_turn("Finished after reply")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let transitions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = transitions.clone();
    let sleeping = Arc::new(tokio::sync::Notify::new());
    let wait = sleeping.clone();
    let activity = Activity::new(move |held| {
        output.lock().unwrap().push(held);
        if !held {
            wait.notify_one();
        }
    });
    let broker = Arc::new(
        QuestionBroker::new(Arc::new(RecordingQuestionSink::default()))
            .with_activity(activity.clone()),
    );
    let events = Arc::new(RecordingSink::new());
    let runtime =
        AppRuntime::start_with_activity(fixture.options().with_questions(broker), events, activity)
            .await;
    assert!(transitions.lock().unwrap().is_empty());
    runtime.send_prompt("Choose tools").await.unwrap();
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    tokio::time::timeout(EVENT_TIMEOUT, sleeping.notified())
        .await
        .unwrap();
    assert_eq!(transitions.lock().unwrap().as_slice(), [true, false]);
    runtime
        .skip_question(&pending[0].id.to_string())
        .await
        .unwrap();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    assert_eq!(
        transitions.lock().unwrap().as_slice(),
        [true, false, true, false]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_replies_pause_then_resume_work_on_each_new_turn() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("first.txt", "first\n")),
        ScriptedTurn::new(text_turn("Denied")),
        ScriptedTurn::new(write_tool_turn("second.txt", "second\n")),
        ScriptedTurn::new(text_turn("Allowed")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let trace = Arc::new(std::sync::Mutex::new(Vec::new()));
    let output = trace.clone();
    let activity = Activity::new(move |on| output.lock().unwrap().push(on));
    let runtime = AppRuntime::start_with_activity(
        fixture.options(),
        Arc::new(RecordingSink::new()),
        activity,
    )
    .await;
    let mut expected = Vec::new();
    for (name, decision, exists) in [
        ("first.txt", PermissionDecision::Deny, false),
        ("second.txt", PermissionDecision::Allow, true),
    ] {
        runtime.send_prompt(&format!("write {name}")).await.unwrap();
        let request = wait_for_pending_permission(&runtime).await;
        assert!(request.target.ends_with(name));
        assert!(!fixture.workspace.join(name).exists());
        expected.extend([true, false]);
        assert_eq!(*trace.lock().unwrap(), expected);
        assert!(runtime
            .reply_permission(&request.id.to_string(), decision)
            .await
            .unwrap());
        wait_until_idle(&runtime, EVENT_TIMEOUT).await;
        expected.extend([true, false]);
        assert_eq!(*trace.lock().unwrap(), expected);
        assert_eq!(fixture.workspace.join(name).exists(), exists);
    }
    runtime.shutdown().await;
    assert_eq!(*trace.lock().unwrap(), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_parent_and_background_permission_can_sleep_with_manual_or_automatic_join() {
    for manual in [false, true] {
        let launch = tool_use_turn(
            "launch",
            "subagent",
            &json!({
                "agent":"general","thread":"work","prompt":"write local file",
                "allow_writes":true,"background":true
            }),
        );
        let join = if manual {
            tool_use_turn(
                "join",
                "subagent",
                &json!({"action":"wait","thread":"work"}),
            )
        } else {
            text_turn("Ready for results")
        };
        let main = MockProvider::start(vec![
            ScriptedTurn::new(launch),
            ScriptedTurn::new(join),
            ScriptedTurn::new(text_turn("All done")),
        ])
        .await;
        let child = MockProvider::start(vec![
            ScriptedTurn::new(write_tool_turn("work.txt", "guarded\n")),
            ScriptedTurn::new(text_turn("Wrote local file")),
        ])
        .await;
        let fixture = general_provider_fixture(
            &main,
            &child,
            &main,
            &main,
            Some("agent-model"),
            Some("general-model"),
        );
        let trace = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = trace.clone();
        let parked = Arc::new(tokio::sync::Notify::new());
        let waiting = parked.clone();
        let activity = Activity::new(move |on| {
            output.lock().unwrap().push(on);
            if !on {
                waiting.notify_one();
            }
        });
        let runtime = AppRuntime::start_with_activity(
            fixture.options(),
            Arc::new(RecordingSink::new()),
            activity,
        )
        .await;
        let turn = runtime.send_prompt("delegate").await.unwrap();
        let request = wait_for_pending_permission(&runtime).await;
        assert_ne!(request.session_id, turn.session_id);
        assert_eq!(request.action, PermissionAction::Edit);
        tokio::time::timeout(EVENT_TIMEOUT, parked.notified())
            .await
            .unwrap();
        assert_eq!(*trace.lock().unwrap(), [true, false]);
        assert!(runtime
            .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
            .await
            .unwrap());
        wait_until_idle(&runtime, EVENT_TIMEOUT).await;
        assert_eq!(
            std::fs::read(fixture.workspace.join("work.txt")).unwrap(),
            b"guarded\n"
        );
        assert_eq!(*trace.lock().unwrap(), [true, false, true, false]);
        assert_eq!(non_title_requests(&main).len(), 3);
        runtime.shutdown().await;
    }
}
