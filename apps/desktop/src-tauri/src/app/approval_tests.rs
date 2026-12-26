use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{MockProvider, WorkspaceFixture},
};
use opencode_core::event::AgentEvent;
use opencode_core::permission::PermissionRequester;

async fn assert_visible(app: &AppRuntime, id: Uuid, pending: bool) {
    assert_eq!(
        app.check_permission_pending(&id.to_string()).await.unwrap(),
        pending
    );
    assert_eq!(
        app.pending_permissions()
            .await
            .iter()
            .any(|row| row.id == id),
        pending
    );
    let remote = crate::remote::RemoteBackend::pending_permissions(app)
        .await
        .unwrap();
    assert_eq!(
        remote.iter().any(|row| row["id"] == id.to_string()),
        pending
    );
}

struct Prompts(tokio::sync::mpsc::UnboundedSender<PermissionRequest>);

impl EventSink for Prompts {
    fn emit(&self, event: &AgentEvent) {
        if let AgentEvent::PermissionRequested { request } = event {
            self.0.send(request.clone()).unwrap();
        }
    }
}

async fn captured(
    prompts: &mut tokio::sync::mpsc::UnboundedReceiver<PermissionRequest>,
) -> PermissionRequest {
    tokio::time::timeout(Duration::from_secs(10), prompts.recv())
        .await
        .expect("permission bridge registered the prompt")
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolved_display_prompt_disappears_before_bridge_flush_without_hiding_a_child() {
    use crate::tests::{text_turn, tool_use_turn, ScriptedTurn};
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(tool_use_turn(
            "call_child",
            "subagent",
            &serde_json::json!({"prompt":"edit note.txt","agent":"general"}),
        )),
        ScriptedTurn::new(tool_use_turn(
            "child_write",
            "write",
            &serde_json::json!({"path":"note.txt","content":"blocked\n"}),
        )),
        ScriptedTurn::new(text_turn("Child stopped")),
        ScriptedTurn::new(text_turn("Parent stopped")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let global = &fixture.paths().global_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(global, "[permissions]\nsubagent='allow'\nedit='ask'\n").unwrap();
    let (sink, mut prompts) = tokio::sync::mpsc::unbounded_channel();
    let app = AppRuntime::start(fixture.options(), Arc::new(Prompts(sink))).await;
    let turn = app.send_prompt("ask a worker").await.unwrap();
    let child = captured(&mut prompts).await;
    assert_ne!(child.session_id, turn.session_id);
    assert_eq!(child.action, PermissionAction::Edit);
    assert_visible(&app, child.id, true).await;
    let runtime = app.require_runtime().await.unwrap();
    for cancel in [false, true] {
        let id = Uuid::new_v4();
        let mut prompt = Box::pin(runtime.permission_engine.prompt(PermissionRequest {
            id,
            session_id: turn.session_id,
            action: PermissionAction::Read,
            target: "directory".into(),
            description: None,
        }));
        tokio::select! {
            biased;
            _ = &mut prompt => panic!("unexpected synchronous decision"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(captured(&mut prompts).await.id, id);
        let visible = app.pending_permissions().await;
        assert_eq!(
            visible.iter().map(|row| row.id).collect::<Vec<_>>(),
            [child.id, id]
        );
        assert_visible(&app, id, true).await;
        // Hold only the display bridge at a preceding event. Its mirror
        // cannot see PermissionResolved until the assertions finish.
        let barrier = Uuid::new_v4();
        let release = app
            .inner
            .lock()
            .await
            .bridge
            .as_ref()
            .unwrap()
            .defer_finish(barrier);
        runtime.events.publish(AgentEvent::TurnFinished {
            session_id: barrier,
            steps: 0,
            reason: TurnStopReason::Completed,
        });
        if cancel {
            drop(prompt);
        } else {
            assert!(app
                .reply_permission(&id.to_string(), PermissionDecision::Deny)
                .await
                .unwrap());
            assert_eq!(prompt.await.unwrap(), PermissionDecision::Deny);
        }
        assert!(app
            .pending_permissions
            .lock()
            .unwrap()
            .iter()
            .any(|row| row.id == id));
        assert_visible(&app, id, false).await;
        assert_visible(&app, child.id, true).await;
        assert!(!app
            .reply_permission(&id.to_string(), PermissionDecision::Allow)
            .await
            .unwrap());
        drop(release);
    }
    assert!(app
        .reply_permission(&child.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    assert_visible(&app, child.id, false).await;
    assert!(!fixture.workspace_root().join("note.txt").exists());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiet_desktop_reply_keeps_billing_pending_for_explicit_review() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    let runtime = app.require_runtime().await.expect("workspace");
    let mut events = runtime.events.subscribe();
    for target in [
        "classify:openai/gpt-6-luna",
        "classify:google/gemini-decision-1",
        "classify:google/gemini-decision-2",
    ] {
        let id = Uuid::new_v4();
        let engine = runtime.permission_engine.clone();
        let task = tokio::spawn(async move {
            engine
                .request(PermissionRequest {
                    id,
                    target: target.into(),
                    session_id: Uuid::new_v4(),
                    action: PermissionAction::Subagent,
                    description: None,
                })
                .await
        });
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .expect("pending prompt")
            .expect("bus");
        assert!(matches!(event,AgentEvent::PermissionRequested{request} if request.id==id));
        assert!(!app
            .reply_checked_permission(&id.to_string(), PermissionDecision::Allow, true)
            .await
            .expect("automatic"));
        assert!(!task.is_finished());
        assert!(app
            .reply_permission(&id.to_string(), PermissionDecision::Deny)
            .await
            .expect("manual"));
        assert_eq!(
            task.await.expect("task").expect("decision"),
            PermissionDecision::Deny
        );
        assert!(
            matches!(events.recv().await.expect("reply"), AgentEvent::PermissionResolved{request_id,..} if request_id==id)
        );
    }
    app.shutdown().await;
}
