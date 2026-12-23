use super::*;
use crate::{
    bridge::test_support::RecordingSink,
    tests::{MockProvider, WorkspaceFixture},
};
use opencode_core::event::AgentEvent;
use opencode_core::permission::PermissionRequester;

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
