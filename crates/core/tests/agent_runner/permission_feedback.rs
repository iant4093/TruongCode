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

struct Query(&'static str, PermissionAction);

#[async_trait]
impl Tool for Query {
    fn name(&self) -> &str {
        self.0
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(), "check one target", json!({"type":"object"}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(self.1)
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.check_permission_with_description(
            self.1,
            args["path"].as_str().unwrap(),
            args["note"].as_str().map(str::to_owned),
        )
        .await?;
        Ok(ToolOutput::text("allowed"))
    }
}

#[tokio::test]
async fn reviewed_decline_coalesces_only_unseen_exact_read_siblings() {
    for (name, action) in [
        ("read", PermissionAction::Read),
        ("glob", PermissionAction::Glob),
        ("grep", PermissionAction::Grep),
    ] {
        let events = EventBus::new(32);
        let mut rx = events.subscribe();
        let engine = Arc::new(
            PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap(),
        );
        let mut chunks = Vec::new();
        for (id, path, note) in [
            ("a", "one", "same"),
            ("b", "two", "same"),
            ("c", "one", "same"),
            ("d", "one", "different"),
            ("e", "./one", "same"),
        ] {
            chunks.push(call_start(id, name));
            chunks.push(call_args(id, &json!({"path":path,"note":note}).to_string()));
        }
        chunks.push(done());
        let mut h = harness(
            Options::new(vec![
                Script::ok(chunks),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_tools(vec![Arc::new(Query(name, action))])
            .with_permission_requester(Arc::new(Forward(engine.clone()))),
        );
        let session = h.session_id;
        let answer = async {
            for (path, note) in [
                ("one", "same"),
                ("two", "same"),
                ("one", "different"),
                ("./one", "same"),
            ] {
                let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                    panic!("missing prompt")
                };
                assert_eq!(request.target, path);
                assert_eq!(request.description.as_deref(), Some(note));
                assert!(!engine.can_decline_reviewed(request.id, Uuid::new_v4()));
                assert!(!engine.can_decline_reviewed(Uuid::new_v4(), session));
                assert!(engine.can_decline_reviewed(request.id, session));
                assert!(engine.can_decline_reviewed(request.id, session));
                assert!(rx.try_recv().is_err());
                assert!(!engine.decline_reviewed(request.id, Uuid::new_v4()));
                assert!(engine.decline_reviewed(request.id, session));
                assert!(!engine.can_decline_reviewed(request.id, session));
                assert!(!engine.decline_reviewed(request.id, session));
                assert_eq!(
                    rx.recv().await.unwrap(),
                    AgentEvent::PermissionResolved {
                        request_id: request.id,
                        decision: PermissionDecision::Deny
                    }
                );
            }
        };
        let (out, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(biased; h.run("check"),answer)
        })
        .await
        .unwrap();
        assert_eq!(out.unwrap().reason, TurnStopReason::Completed);
        assert!(rx.try_recv().is_err());
        assert!(engine.rules().is_empty());
        let rows = h.messages();
        assert_tool_calls_paired(&rows);
        assert_eq!(rows[2].parts.len(), 5);
        assert_eq!(h.requests()[1].messages[2], rows[2]);
        for part in &rows[2].parts {
            assert!(
                matches!(part,MessagePart::ToolResult{is_error:true,cancelled:false,output,..}
                if output.contains("permission denied") && !output.contains("left this note"))
            );
        }
    }
}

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
async fn denying_a_mixed_read_step_leaves_other_tools_and_the_next_step_independent() {
    let events = EventBus::new(32);
    let mut rx = events.subscribe();
    let engine =
        Arc::new(PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap());
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("a", "read"),
                call_args("a", r#"{"path":"first"}"#),
                call_start("b", "glob"),
                call_args("b", r#"{"path":"*.rs","note":"other"}"#),
                call_start("c", "grep"),
                call_args("c", r#"{"path":"query"}"#),
                call_start("d", "custom"),
                call_args("d", r#"{"path":"separate"}"#),
                done(),
            ]),
            Script::ok(vec![
                call_start("e", "read"),
                call_args("e", r#"{"path":"first"}"#),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_tools(vec![
            Arc::new(Query("read", PermissionAction::Read)),
            Arc::new(Query("glob", PermissionAction::Glob)),
            Arc::new(Query("grep", PermissionAction::Grep)),
            Arc::new(Query("custom", PermissionAction::Read)),
        ])
        .with_permission_requester(Arc::new(Forward(engine.clone()))),
    );
    let session = h.session_id;
    let answer = async {
        for (i, target) in ["first", "separate", "first"].into_iter().enumerate() {
            let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                panic!("missing {target}")
            };
            assert_eq!(request.target, target);
            let decision = if i == 0 {
                assert!(engine.decline_step_reads(request.id, session));
                PermissionDecision::Deny
            } else {
                if i == 1 {
                    assert!(!engine.decline_step_reads(request.id, session));
                }
                assert!(engine.respond(request.id, PermissionDecision::Allow).await);
                PermissionDecision::Allow
            };
            assert_eq!(
                rx.recv().await.unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision
                }
            );
        }
    };
    let (out, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(biased; h.run("check"), answer)
    })
    .await
    .unwrap();
    assert_eq!(out.unwrap().reason, TurnStopReason::Completed);
    let rows = h.messages();
    assert_tool_calls_paired(&rows);
    assert_eq!(rows[2].parts.len(), 4);
    assert_eq!(h.requests()[1].messages[2], rows[2]);
    for part in &rows[2].parts[..3] {
        assert!(
            matches!(part,MessagePart::ToolResult{is_error:true,cancelled:false,output,..}
            if output.contains("permission denied") && !output.contains("left this note"))
        );
    }
    for part in [&rows[2].parts[3], &rows[4].parts[0]] {
        assert!(
            matches!(part,MessagePart::ToolResult{is_error:false,output,..} if output=="allowed")
        );
    }
    assert!(engine.rules().is_empty());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn batch_probe_requires_a_live_dispatch_even_for_a_single_unanswered_read() {
    let events = EventBus::new(32);
    let mut rx = events.subscribe();
    let engine =
        Arc::new(PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap());
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("single", "read"),
            call_args("single", r#"{"path":"same"}"#),
            done(),
        ])])
        .with_tools(vec![Arc::new(Query("read", PermissionAction::Read))])
        .with_permission_requester(engine.clone()),
    );
    let session = h.session_id;
    let cancel = h.cancel.clone();
    let turn = h.run("probe");
    tokio::pin!(turn);
    let event = tokio::select! {
        _ = &mut turn => panic!("read ended before review"),
        event = rx.recv() => event.unwrap(),
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("read prompt missing"),
    };
    let AgentEvent::PermissionRequested { request } = event else {
        panic!("missing request")
    };
    assert!(engine.can_decline_reviewed(request.id, session));
    assert!(engine.can_deny_with_feedback(request.id, session));
    assert!(engine.is_prompt_pending(request.id));
    assert!(rx.try_recv().is_err());
    cancel.cancel();
    assert!(!engine.can_decline_reviewed(request.id, session));
    tokio::time::timeout(Duration::from_secs(5), turn)
        .await
        .unwrap()
        .unwrap();
    assert!(!engine.can_decline_reviewed(request.id, session));
    assert!(!engine.is_prompt_pending(request.id));
}

#[tokio::test]
async fn ordinary_replies_notes_unknown_tools_and_policy_changes_leave_each_prompt_intact() {
    use opencode_core::permission::{
        engine::{AgentPermissionPolicy, AgentPermissionRequester},
        PermissionEffect, PermissionRule, PermissionScope,
    };
    for case in [
        "plain", "checked", "note", "allow", "always", "changed", "unknown", "forced",
    ] {
        let events = EventBus::new(32);
        let mut rx = events.subscribe();
        let engine = Arc::new(
            PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).unwrap(),
        );
        let ask = PermissionRule {
            action: PermissionAction::Read,
            pattern: "*".into(),
            scope: PermissionScope::Project,
            effect: PermissionEffect::Ask,
        };
        let policy: Arc<dyn PermissionRequester> = if case == "forced" {
            Arc::new(AgentPermissionRequester::new(
                engine.clone(),
                AgentPermissionPolicy::new(PermissionScope::Project, vec![ask.clone()]).unwrap(),
            ))
        } else {
            engine.clone()
        };
        let name = if case == "unknown" { "probe" } else { "read" };
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("a", name),
                    call_args("a", r#"{"path":"same"}"#),
                    call_start("b", name),
                    call_args("b", r#"{"path":"same"}"#),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_tools(vec![Arc::new(Query(name, PermissionAction::Read))])
            .with_permission_requester(policy),
        );
        let session = h.session_id;
        let answer = async {
            let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                panic!("missing first prompt")
            };
            let id = request.id;
            assert_eq!(
                engine.can_decline_reviewed(id, session),
                !matches!(case, "unknown" | "forced")
            );
            if case == "changed" {
                engine.add_rule(ask).unwrap();
                assert!(!engine.can_decline_reviewed(id, session));
                assert!(!engine.decline_step_reads(id, session));
            }
            let decision = match case {
                "allow" => PermissionDecision::Allow,
                "always" => PermissionDecision::AllowAlways,
                _ => PermissionDecision::Deny,
            };
            assert!(match case {
                "plain" | "allow" | "always" => engine.respond(id, decision).await,
                "checked" => engine.respond_checked(id, decision, false).await,
                "note" => engine.deny_with_feedback(
                    id,
                    session,
                    PermissionFeedback::parse("just one").unwrap()
                ),
                _ => engine.decline_reviewed(id, session),
            });
            assert_eq!(
                rx.recv().await.unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: id,
                    decision
                }
            );
            let AgentEvent::PermissionRequested { request } = rx.recv().await.unwrap() else {
                panic!("missing second prompt")
            };
            assert_ne!(request.id, id);
            assert!(!engine.can_decline_reviewed(id, session));
            assert!(engine.decline_reviewed(request.id, session));
            assert_eq!(
                rx.recv().await.unwrap(),
                AgentEvent::PermissionResolved {
                    request_id: request.id,
                    decision: PermissionDecision::Deny
                }
            );
        };
        let (out, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(biased;h.run("probe"),answer)
        })
        .await
        .unwrap();
        assert_eq!(out.unwrap().reason, TurnStopReason::Completed);
        let rows = h.messages();
        assert_tool_calls_paired(&rows);
        for (index, part) in rows[2].parts.iter().enumerate() {
            let MessagePart::ToolResult {
                output, is_error, ..
            } = part
            else {
                panic!("expected result")
            };
            assert_eq!(output.contains("just one"), case == "note" && index == 0);
            assert_eq!(*is_error, index != 0 || !matches!(case, "allow" | "always"));
        }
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
