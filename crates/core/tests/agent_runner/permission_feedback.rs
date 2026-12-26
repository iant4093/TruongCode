use super::*;
use opencode_core::permission::engine::{PermissionEngine, PermissionFeedback, PermissionMode};

struct Probe(&'static str);

#[async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        self.0
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(), "check one file", json!({"type":"object"}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let error = ctx
            .check_permission(PermissionAction::Read, self.0)
            .await
            .unwrap_err();
        // Feedback must never be returned to a tool or substituted for its target.
        assert_eq!(
            error.to_string(),
            format!("permission denied for read on {}", self.0)
        );
        assert!(matches!(&error, ToolError::PermissionDenied{target,..} if target == self.0));
        if self.0 == "second" {
            return Ok(ToolOutput::text("partial list"));
        }
        Err(error)
    }
}

#[tokio::test]
async fn denial_feedback_reaches_only_its_paired_tool_result_and_next_model_request() {
    let events = EventBus::new(32);
    let mut rx = events.subscribe();
    let engine =
        Arc::new(PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap());
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("a", "first"),
                call_args("a", "{}"),
                call_start("b", "second"),
                call_args("b", "{}"),
                call_start("c", "third"),
                call_args("c", "{}"),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_tools(vec![
            Arc::new(Probe("first")),
            Arc::new(Probe("second")),
            Arc::new(Probe("third")),
        ])
        .with_permission_requester(engine.clone()),
    );
    let session = h.session_id;
    let answer = async {
        for _ in 0..3 {
            let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                panic!("expected permission")
            };
            assert_eq!(request.session_id, session);
            assert!(engine.can_deny_with_feedback(request.id, session));
            if request.target == "third" {
                assert!(engine.respond(request.id, PermissionDecision::Deny).await);
            } else {
                let guidance = match request.target.as_str() {
                    "first" => "use local cache",
                    "second" => "skip this entry",
                    _ => panic!("unknown request"),
                };
                assert!(engine.deny_with_feedback(
                    request.id,
                    session,
                    PermissionFeedback::parse(guidance).unwrap()
                ));
            }
            assert_eq!(
                rx.recv().await.unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision: PermissionDecision::Deny
                }
            );
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(h.run("probe"), answer)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap().reason, TurnStopReason::Completed);
    let calls = h.requests();
    assert_eq!(calls.len(), 2);
    let stored = h.messages();
    assert_tool_calls_paired(&stored);
    let parts = &stored[2].parts;
    assert_eq!(parts.len(), 3);
    let next = calls[1]
        .messages
        .iter()
        .find(|msg| msg.role == Role::Tool)
        .unwrap();
    assert_eq!(parts, &next.parts);
    for (part, (call, note, detail, failed)) in parts.iter().zip([
        (
            "a",
            Some("use local cache"),
            "permission denied for read on first",
            true,
        ),
        ("b", Some("skip this entry"), "partial list", false),
        ("c", None, "permission denied for read on third", true),
    ]) {
        let MessagePart::ToolResult {
            call_id,
            output,
            is_error,
            ..
        } = part
        else {
            panic!("expected a tool result")
        };
        assert_eq!(call_id, call);
        assert_eq!(*is_error, failed);
        assert!(output.ends_with(detail));
        for text in ["use local cache", "skip this entry"] {
            assert_eq!(
                output.matches(text).count(),
                usize::from(note == Some(text))
            );
        }
    }
    assert!(engine.rules().is_empty());
    assert!(errors(h.events()).is_empty());
}

struct IdentityProbe(Arc<dyn PermissionRequester>);

#[async_trait]
impl Tool for IdentityProbe {
    fn name(&self) -> &str {
        "check_scope"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(), "check scope", json!({"type":"object"}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        assert!(Arc::ptr_eq(&ctx.permission_requester, &self.0));
        for action in ["session", "message", "call", "policy"] {
            let mut other = ctx.clone();
            match action {
                "session" => other.session_id = Uuid::new_v4(),
                "message" => other.message_id = Uuid::new_v4(),
                "call" => other.call_id.push('!'),
                // A separate forwarding policy has the same behavior but
                // cannot acquire the identity of the reviewed one.
                _ => other.permission_requester = Arc::new(Forward(self.0.clone())),
            }
            assert!(matches!(
                other.check_permission(PermissionAction::Read, action).await,
                Err(ToolError::PermissionDenied { .. })
            ));
        }
        let other = ctx.clone();
        let detached = tokio::spawn(async move {
            other
                .check_permission(PermissionAction::Read, "detached")
                .await
        })
        .await
        .unwrap();
        assert!(matches!(detached, Err(ToolError::PermissionDenied { .. })));
        ctx.check_permission(PermissionAction::Read, "owned")
            .await?;
        Ok(ToolOutput::text("unexpected grant"))
    }
}

struct Forward(Arc<dyn PermissionRequester>);

#[async_trait]
impl PermissionRequester for Forward {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.0.request(request).await
    }
    async fn request_for_tool(
        &self,
        request: PermissionRequest,
    ) -> Result<(PermissionDecision, Option<PermissionFeedback>), PermissionError> {
        self.0.request_for_tool(request).await
    }
}

#[tokio::test]
async fn feedback_keeps_policy_identity_and_requires_the_exact_live_call_future() {
    let events = EventBus::new(32);
    let mut rx = events.subscribe();
    let engine =
        Arc::new(PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap());
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("abc", "check_scope"),
                call_args("abc", "{}"),
                done(),
            ]),
            Script::ok(vec![text("complete"), done()]),
        ])
        .with_tools(vec![Arc::new(IdentityProbe(engine.clone()))])
        .with_permission_requester(engine.clone()),
    );
    let answer = async {
        for target in ["session", "message", "call", "policy", "detached", "owned"] {
            let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                panic!("permission expected")
            };
            assert_eq!(request.target, target);
            let id = request.id;
            assert_eq!(
                engine.can_deny_with_feedback(id, request.session_id),
                target == "owned"
            );
            if target == "owned" {
                assert!(engine.deny_with_feedback(
                    id,
                    request.session_id,
                    PermissionFeedback::parse("owned only").unwrap()
                ));
            } else {
                assert!(engine.respond(id, PermissionDecision::Deny).await);
            }
            assert!(
                matches!(rx.recv().await.unwrap(),AgentEvent::PermissionResolved{request_id,decision:PermissionDecision::Deny} if request_id==id)
            );
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(h.run("test"), answer)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap().reason, TurnStopReason::Completed);
    assert!(
        matches!(&h.messages()[2].parts[..],[MessagePart::ToolResult{call_id,output,is_error:true,..}] if call_id=="abc" && output.contains("owned only"))
    );
}
