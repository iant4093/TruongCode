//! Integration tests for `PermissionEngine` (T1.C2, Part A).
//!
//! Covers rule precedence (global deny, last match, default ask), immediate
//! allow/deny without events, the single FIFO prompt queue, auto-approve and
//! non-interactive modes, `AllowAlways` in-memory rules plus persistence hook,
//! and cancellation/dropped-future queue safety.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::sync::broadcast::error::TryRecvError;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::event::{AgentEvent, EventBus};
use opencode_core::permission::engine::{ApprovalHook, PermissionEngine, PermissionMode};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};

fn rule(
    action: PermissionAction,
    pattern: &str,
    effect: PermissionEffect,
    scope: PermissionScope,
) -> PermissionRule {
    PermissionRule {
        action,
        pattern: pattern.to_owned(),
        effect,
        scope,
    }
}

fn request(action: PermissionAction, target: &str) -> PermissionRequest {
    PermissionRequest {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        action,
        target: target.to_owned(),
        description: None,
    }
}

fn interactive(rules: Vec<PermissionRule>) -> (PermissionEngine, broadcast::Receiver<AgentEvent>) {
    let events = EventBus::new(64);
    let receiver = events.subscribe();
    let engine = PermissionEngine::new(events, rules, PermissionMode::Interactive)
        .expect("rules should compile");
    (engine, receiver)
}

async fn next_event(receiver: &mut broadcast::Receiver<AgentEvent>) -> AgentEvent {
    receiver.recv().await.expect("event should be published")
}

fn assert_no_event(receiver: &mut broadcast::Receiver<AgentEvent>) {
    assert!(
        matches!(receiver.try_recv(), Err(TryRecvError::Empty)),
        "no event should have been published"
    );
}

#[test]
fn global_deny_beats_project_allow_and_ask() {
    let rules = vec![
        rule(
            PermissionAction::Shell,
            "rm -rf *",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Shell,
            "rm -rf *",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Read,
            "**/*.env",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Read,
            "**/*.env",
            PermissionEffect::Ask,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Read,
            "**/*.env",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
    ];
    let engine = PermissionEngine::new(EventBus::default(), rules, PermissionMode::Interactive)
        .expect("engine");
    assert_eq!(
        engine.evaluate(PermissionAction::Shell, "rm -rf /"),
        PermissionEffect::Deny
    );
    assert_eq!(
        engine.evaluate(PermissionAction::Read, "/workspace/project/.env"),
        PermissionEffect::Deny
    );

    // Order does not matter for a global deny: even a project allow appended
    // after it (or before it) cannot weaken it.
    let rules = vec![
        rule(
            PermissionAction::Edit,
            "**/*.lock",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Edit,
            "**/*.lock",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Edit,
            "**/*.lock",
            PermissionEffect::Ask,
            PermissionScope::Project,
        ),
    ];
    let engine = PermissionEngine::new(EventBus::default(), rules, PermissionMode::Interactive)
        .expect("engine");
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "/workspace/Cargo.lock"),
        PermissionEffect::Deny
    );
}

#[test]
fn project_rules_override_global_defaults_and_last_match_wins() {
    let rules = vec![
        rule(
            PermissionAction::Read,
            "**/*.rs",
            PermissionEffect::Allow,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Read,
            "**/secrets.rs",
            PermissionEffect::Deny,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Ask,
            PermissionScope::Global,
        ),
        rule(
            PermissionAction::Edit,
            "src/generated/**",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Grep,
            "**/*.md",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Grep,
            "**/*.md",
            PermissionEffect::Deny,
            PermissionScope::Project,
        ),
    ];
    let engine = PermissionEngine::new(EventBus::default(), rules, PermissionMode::Interactive)
        .expect("engine");

    // Global allow applies when no project rule matches.
    assert_eq!(
        engine.evaluate(PermissionAction::Read, "src/lib.rs"),
        PermissionEffect::Allow
    );
    // Appended project deny overrides the global allow default.
    assert_eq!(
        engine.evaluate(PermissionAction::Read, "src/secrets.rs"),
        PermissionEffect::Deny
    );
    // Project allow overrides the global ask default for a matching target.
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "src/generated/model.rs"),
        PermissionEffect::Allow
    );
    // The global ask still applies outside the project allow pattern.
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "src/lib.rs"),
        PermissionEffect::Ask
    );
    // Last matching rule wins among project rules.
    assert_eq!(
        engine.evaluate(PermissionAction::Grep, "README.md"),
        PermissionEffect::Deny
    );

    // Reversing the project rules reverses which one wins.
    let rules = vec![
        rule(
            PermissionAction::Edit,
            "src/**",
            PermissionEffect::Deny,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Edit,
            "src/generated/**",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
    ];
    let engine = PermissionEngine::new(EventBus::default(), rules, PermissionMode::Interactive)
        .expect("engine");
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "src/generated/model.rs"),
        PermissionEffect::Allow
    );
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "src/lib.rs"),
        PermissionEffect::Deny
    );

    // No matching rule means Ask.
    assert_eq!(
        engine.evaluate(PermissionAction::Webfetch, "https://example.com"),
        PermissionEffect::Ask
    );
}

#[test]
fn targets_are_normalized_and_invalid_patterns_are_typed_errors() {
    let engine = PermissionEngine::new(
        EventBus::default(),
        vec![rule(
            PermissionAction::Read,
            "C:/work/**",
            PermissionEffect::Allow,
            PermissionScope::Project,
        )],
        PermissionMode::Interactive,
    )
    .expect("engine");

    // Backslashes are normalized to `/` before matching.
    assert_eq!(
        engine.evaluate(PermissionAction::Read, r"C:\work\src\main.rs"),
        PermissionEffect::Allow
    );

    // Invalid glob patterns fail at construction with a typed error.
    let invalid = rule(
        PermissionAction::Read,
        "[unclosed",
        PermissionEffect::Allow,
        PermissionScope::Project,
    );
    let error = PermissionEngine::new(
        EventBus::default(),
        vec![invalid.clone()],
        PermissionMode::Interactive,
    )
    .expect_err("invalid pattern must be rejected");
    assert!(matches!(error, PermissionError::Other(_)));

    // Invalid patterns added later are rejected without panicking or mutating.
    let error = engine.add_rule(invalid).expect_err("invalid rule rejected");
    assert!(matches!(error, PermissionError::Other(_)));
    assert_eq!(engine.rules().len(), 1);

    // `bash` is a config alias for `Shell` (handled by the core enum).
    assert_eq!(
        "bash".parse::<PermissionAction>().expect("bash alias"),
        PermissionAction::Shell
    );
    let shell_engine = PermissionEngine::new(
        EventBus::default(),
        vec![rule(
            PermissionAction::from_key("bash").expect("bash alias key"),
            "rm *",
            PermissionEffect::Deny,
            PermissionScope::Global,
        )],
        PermissionMode::Interactive,
    )
    .expect("engine");
    assert_eq!(
        shell_engine.evaluate(PermissionAction::Shell, "rm -rf /tmp/x"),
        PermissionEffect::Deny
    );
}

#[tokio::test]
async fn allow_and_deny_resolve_immediately_without_events() {
    let (engine, mut receiver) = interactive(vec![
        rule(
            PermissionAction::Read,
            "ok.txt",
            PermissionEffect::Allow,
            PermissionScope::Project,
        ),
        rule(
            PermissionAction::Shell,
            "rm *",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ),
    ]);

    let allow = engine
        .request(request(PermissionAction::Read, "ok.txt"))
        .await
        .expect("allow resolves");
    assert_eq!(allow, PermissionDecision::Allow);

    let deny = engine
        .request(request(PermissionAction::Shell, "rm -rf /"))
        .await
        .expect("deny resolves");
    assert_eq!(deny, PermissionDecision::Deny);
    assert_no_event(&mut receiver);

    // The engine is usable through its object-safe trait object.
    let requester: Arc<dyn PermissionRequester> = Arc::new(engine);
    assert_eq!(
        requester
            .request(request(PermissionAction::Read, "ok.txt"))
            .await
            .expect("trait allow"),
        PermissionDecision::Allow
    );

    // Explicit denies still win in auto-approve mode and publish no events.
    let events = EventBus::new(16);
    let mut auto_receiver = events.subscribe();
    let auto = PermissionEngine::new(
        events,
        vec![rule(
            PermissionAction::Shell,
            "rm *",
            PermissionEffect::Deny,
            PermissionScope::Global,
        )],
        PermissionMode::AutoApprove,
    )
    .expect("engine");
    assert_eq!(
        auto.request(request(PermissionAction::Shell, "rm -rf /"))
            .await
            .expect("auto deny"),
        PermissionDecision::Deny
    );
    assert_no_event(&mut auto_receiver);
}

#[tokio::test]
async fn ask_publishes_requested_event_and_waits_for_responder() {
    let (engine, mut receiver) = interactive(Vec::new());
    let req = request(PermissionAction::Edit, "/workspace/src/main.rs");

    let mut future = Box::pin(engine.request(req.clone()));
    assert!(futures::poll!(future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: req.clone()
        }
    );
    // Still waiting: nothing else has been published.
    assert!(futures::poll!(future.as_mut()).is_pending());
    assert_no_event(&mut receiver);

    // Unknown ids and wrong-mode responses are rejected.
    assert!(
        !engine
            .respond(Uuid::new_v4(), PermissionDecision::Allow)
            .await
    );
    assert_no_event(&mut receiver);

    assert!(engine.respond(req.id, PermissionDecision::Allow).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: req.id,
            decision: PermissionDecision::Allow,
        }
    );
    assert_eq!(
        future.await.expect("decision delivered"),
        PermissionDecision::Allow
    );

    // A second answer to the same prompt is rejected and publishes nothing.
    assert!(!engine.respond(req.id, PermissionDecision::Deny).await);
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn fifo_queue_presents_strictly_one_prompt_at_a_time_in_arrival_order() {
    let events = EventBus::new(64);
    let mut receiver = events.subscribe();
    let engine = Arc::new(
        PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive).expect("engine"),
    );

    let first = request(PermissionAction::Edit, "first.txt");
    let second = request(PermissionAction::Edit, "second.txt");
    let third = request(PermissionAction::Edit, "third.txt");

    let task = {
        let engine = Arc::clone(&engine);
        let (first, second, third) = (first.clone(), second.clone(), third.clone());
        tokio::spawn(async move {
            tokio::join!(
                engine.request(first),
                engine.request(second),
                engine.request(third),
            )
        })
    };

    // `tokio::join!` polls the three requests in arrival order on first poll.
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: first.clone()
        }
    );
    // Only the first prompt is presented; the others are still queued.
    assert_no_event(&mut receiver);
    assert!(!engine.respond(second.id, PermissionDecision::Allow).await);
    assert!(!engine.respond(third.id, PermissionDecision::Allow).await);
    assert_no_event(&mut receiver);

    assert!(engine.respond(first.id, PermissionDecision::Allow).await);
    // Resolved(first) is published before Requested(second): no second modal
    // is ever presented before the first is resolved.
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: first.id,
            decision: PermissionDecision::Allow,
        }
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: second.clone()
        }
    );
    assert_no_event(&mut receiver);
    assert!(!engine.respond(third.id, PermissionDecision::Allow).await);

    assert!(engine.respond(second.id, PermissionDecision::Deny).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: second.id,
            decision: PermissionDecision::Deny,
        }
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: third.clone()
        }
    );

    assert!(
        engine
            .respond(third.id, PermissionDecision::AllowAlways)
            .await
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: third.id,
            decision: PermissionDecision::AllowAlways,
        }
    );
    assert_no_event(&mut receiver);

    let (first_result, second_result, third_result) = task.await.expect("join task");
    assert_eq!(
        first_result.expect("first decision"),
        PermissionDecision::Allow
    );
    assert_eq!(
        second_result.expect("second decision"),
        PermissionDecision::Deny
    );
    assert_eq!(
        third_result.expect("third decision"),
        PermissionDecision::AllowAlways
    );
    // The AllowAlways decision recorded a project rule for the third target.
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "third.txt"),
        PermissionEffect::Allow
    );
}

#[tokio::test]
async fn auto_approve_and_non_interactive_modes_never_hang() {
    let events = EventBus::new(16);
    let mut receiver = events.subscribe();

    let auto = PermissionEngine::new(events.clone(), Vec::new(), PermissionMode::AutoApprove)
        .expect("engine");
    let decision = tokio::time::timeout(
        Duration::from_secs(1),
        auto.request(request(PermissionAction::Shell, "cargo test")),
    )
    .await
    .expect("auto-approve must not wait for a responder")
    .expect("decision");
    assert_eq!(decision, PermissionDecision::Allow);
    assert_no_event(&mut receiver);
    // Auto-approval does not persist an allow rule.
    assert_eq!(
        auto.evaluate(PermissionAction::Shell, "cargo test"),
        PermissionEffect::Ask
    );
    assert!(matches!(auto.mode(), PermissionMode::AutoApprove));

    let non_interactive =
        PermissionEngine::new(events, Vec::new(), PermissionMode::NonInteractive).expect("engine");
    let decision = tokio::time::timeout(
        Duration::from_secs(1),
        non_interactive.request(request(PermissionAction::Shell, "cargo test")),
    )
    .await
    .expect("non-interactive mode must not wait for a responder")
    .expect("decision");
    assert_eq!(decision, PermissionDecision::Deny);
    assert_no_event(&mut receiver);
    assert!(
        !non_interactive
            .respond(Uuid::new_v4(), PermissionDecision::Allow)
            .await
    );

    // Explicit rules are still honored in non-interactive mode.
    let allow_rules = PermissionEngine::new(
        EventBus::default(),
        vec![rule(
            PermissionAction::Read,
            "**/*.txt",
            PermissionEffect::Allow,
            PermissionScope::Global,
        )],
        PermissionMode::NonInteractive,
    )
    .expect("engine");
    assert_eq!(
        allow_rules
            .request(request(PermissionAction::Read, "notes.txt"))
            .await
            .expect("rule allow"),
        PermissionDecision::Allow
    );
}

#[tokio::test]
async fn allow_always_installs_project_rule_and_invokes_persistence_hook() {
    let events = EventBus::new(64);
    let mut receiver = events.subscribe();
    let recorded: Arc<Mutex<Vec<(PermissionRequest, PermissionRule)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let ledger = Arc::clone(&recorded);
    let hook: ApprovalHook = Arc::new(move |request: &PermissionRequest, rule: &PermissionRule| {
        let mut entries = ledger
            .lock()
            .map_err(|_| PermissionError::Other("hook ledger poisoned".to_owned()))?;
        entries.push((request.clone(), rule.clone()));
        Ok(())
    });
    let engine = PermissionEngine::new(
        events,
        vec![rule(
            PermissionAction::Read,
            "**/*.rs",
            PermissionEffect::Allow,
            PermissionScope::Global,
        )],
        PermissionMode::Interactive,
    )
    .expect("engine")
    .with_approval_hook(hook);

    // A target containing glob metacharacters must be approved literally.
    let target = "/workspace/src/[draft] {file}*?.rs";
    let req = request(PermissionAction::Edit, target);
    let mut future = Box::pin(engine.request(req.clone()));
    assert!(futures::poll!(future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: req.clone()
        }
    );
    assert!(
        engine
            .respond(req.id, PermissionDecision::AllowAlways)
            .await
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: req.id,
            decision: PermissionDecision::AllowAlways,
        }
    );
    assert_eq!(
        future.await.expect("decision delivered"),
        PermissionDecision::AllowAlways
    );

    // In-memory rule is in place before `respond` returned.
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, target),
        PermissionEffect::Allow
    );
    // The escaped project rule matches only the approved target, not other
    // strings that the unescaped glob would have matched.
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "/workspace/src/draft.rs"),
        PermissionEffect::Ask
    );
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "/workspace/src/d.rs"),
        PermissionEffect::Ask
    );
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "/workspace/src/{file}.rs"),
        PermissionEffect::Ask
    );

    let rules = engine.rules();
    assert_eq!(rules.len(), 2);
    let appended = &rules[1];
    assert_eq!(appended.action, PermissionAction::Edit);
    assert_eq!(appended.effect, PermissionEffect::Allow);
    assert_eq!(appended.scope, PermissionScope::Project);
    {
        let entries = recorded.lock().expect("hook ledger");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, req);
        assert_eq!(entries[0].1, *appended);
    }

    // An identical later request is allowed immediately, without a prompt.
    let again = tokio::time::timeout(Duration::from_secs(1), engine.request(req.clone()))
        .await
        .expect("allow-always request must not wait")
        .expect("decision");
    assert_eq!(again, PermissionDecision::Allow);
    assert_no_event(&mut receiver);

    // A different target is still governed by the rules (Ask here).
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, "/workspace/src/other.rs"),
        PermissionEffect::Ask
    );

    // A global deny added later is still absolute over the in-memory approval.
    engine
        .add_rule(rule(
            PermissionAction::Edit,
            "**/*.rs",
            PermissionEffect::Deny,
            PermissionScope::Global,
        ))
        .expect("valid deny rule");
    assert_eq!(
        engine.evaluate(PermissionAction::Edit, target),
        PermissionEffect::Deny
    );
    let denied = engine
        .request(req)
        .await
        .expect("deny resolves immediately");
    assert_eq!(denied, PermissionDecision::Deny);
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn allow_always_hook_failure_is_best_effort() {
    let events = EventBus::new(16);
    let mut receiver = events.subscribe();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let hook: ApprovalHook = Arc::new(move |_request, _rule| {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(PermissionError::Other(
            "simulated persistence failure".to_owned(),
        ))
    });
    let engine = PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive)
        .expect("engine")
        .with_approval_hook(hook);

    let req = request(PermissionAction::Shell, "cargo test");
    let mut future = Box::pin(engine.request(req.clone()));
    assert!(futures::poll!(future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: req.clone()
        }
    );
    assert!(
        engine
            .respond(req.id, PermissionDecision::AllowAlways)
            .await
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: req.id,
            decision: PermissionDecision::AllowAlways,
        }
    );
    assert_eq!(
        future.await.expect("decision delivered"),
        PermissionDecision::AllowAlways
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // The failure did not undo the in-memory approval.
    assert_eq!(
        engine.evaluate(PermissionAction::Shell, "cargo test"),
        PermissionEffect::Allow
    );
    let again = engine
        .request(request(PermissionAction::Shell, "cargo test"))
        .await
        .expect("decision");
    assert_eq!(again, PermissionDecision::Allow);
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn dropping_presented_request_withdraws_it_and_promotes_next() {
    let (engine, mut receiver) = interactive(Vec::new());
    let first = request(PermissionAction::Edit, "first.txt");
    let second = request(PermissionAction::Edit, "second.txt");

    let mut first_future = Box::pin(engine.request(first.clone()));
    let mut second_future = Box::pin(engine.request(second.clone()));
    assert!(futures::poll!(first_future.as_mut()).is_pending());
    assert!(futures::poll!(second_future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: first.clone()
        }
    );

    // Dropping the presented request withdraws it, closes its prompt and
    // presents the queued request.
    drop(first_future);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: first.id,
            decision: PermissionDecision::Deny,
        }
    );
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: second.clone()
        }
    );
    assert!(!engine.respond(first.id, PermissionDecision::Allow).await);

    assert!(engine.respond(second.id, PermissionDecision::Allow).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: second.id,
            decision: PermissionDecision::Allow,
        }
    );
    assert_eq!(
        second_future.await.expect("second decision"),
        PermissionDecision::Allow
    );
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn dropping_queued_request_removes_it_without_events() {
    let (engine, mut receiver) = interactive(Vec::new());
    let first = request(PermissionAction::Read, "first.txt");
    let dropped = request(PermissionAction::Read, "dropped.txt");
    let third = request(PermissionAction::Read, "third.txt");

    let mut first_future = Box::pin(engine.request(first.clone()));
    let mut dropped_future = Box::pin(engine.request(dropped.clone()));
    let mut third_future = Box::pin(engine.request(third.clone()));
    assert!(futures::poll!(first_future.as_mut()).is_pending());
    assert!(futures::poll!(dropped_future.as_mut()).is_pending());
    assert!(futures::poll!(third_future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: first.clone()
        }
    );

    // Dropping a queued (not yet presented) request is silent.
    drop(dropped_future);
    assert_no_event(&mut receiver);
    assert!(!engine.respond(dropped.id, PermissionDecision::Allow).await);

    assert!(engine.respond(first.id, PermissionDecision::Allow).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: first.id,
            decision: PermissionDecision::Allow,
        }
    );
    // The dropped queued request is skipped: the third request is presented.
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: third.clone()
        }
    );

    assert!(engine.respond(third.id, PermissionDecision::Allow).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: third.id,
            decision: PermissionDecision::Allow,
        }
    );
    assert_eq!(
        first_future.await.expect("first decision"),
        PermissionDecision::Allow
    );
    assert_eq!(
        third_future.await.expect("third decision"),
        PermissionDecision::Allow
    );
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn reviewed_decline_requires_the_exact_visible_identity_and_leaves_manual_siblings_alone() {
    let (engine, mut rx) = interactive(vec![]);
    let first = request(PermissionAction::Read, "same");
    let second = PermissionRequest {
        id: Uuid::new_v4(),
        ..first.clone()
    };
    let third = PermissionRequest {
        id: Uuid::new_v4(),
        ..first.clone()
    };
    let mut one = Box::pin(engine.request_for_tool(first.clone()));
    let mut two = Box::pin(engine.request_for_tool(second.clone()));
    let mut three = Box::pin(engine.prompt(third.clone()));
    assert!(futures::poll!(one.as_mut()).is_pending());
    assert!(futures::poll!(two.as_mut()).is_pending());
    assert!(futures::poll!(three.as_mut()).is_pending());
    assert!(!engine.can_decline_reviewed(first.id, first.session_id));
    assert!(!engine.can_decline_reviewed(second.id, second.session_id));
    assert!(!engine.decline_reviewed(first.id, Uuid::new_v4()));
    assert!(!engine.decline_reviewed(second.id, second.session_id));
    for row in [&first, &second, &third] {
        assert!(!engine.can_decline_reviewed(row.id, row.session_id));
        assert_eq!(
            next_event(&mut rx).await,
            AgentEvent::PermissionRequested {
                request: row.clone()
            }
        );
        assert!(engine.decline_reviewed(row.id, row.session_id));
        assert!(!engine.decline_reviewed(row.id, row.session_id));
        assert_eq!(
            next_event(&mut rx).await,
            AgentEvent::PermissionResolved {
                request_id: row.id,
                decision: PermissionDecision::Deny
            }
        );
    }
    assert_eq!(one.await.unwrap(), (PermissionDecision::Deny, None));
    assert_eq!(two.await.unwrap(), (PermissionDecision::Deny, None));
    assert_eq!(three.await.unwrap(), PermissionDecision::Deny);
    assert!(engine.rules().is_empty());
    assert_no_event(&mut rx);
}

#[tokio::test]
async fn cancellation_token_cancels_presented_and_queued_requests() {
    let events = EventBus::new(64);
    let mut receiver = events.subscribe();
    let token = CancellationToken::new();
    let engine = Arc::new(
        PermissionEngine::new(events, Vec::new(), PermissionMode::Interactive)
            .expect("engine")
            .with_cancellation_token(token.clone()),
    );

    let first = request(PermissionAction::Edit, "first.txt");
    let second = request(PermissionAction::Edit, "second.txt");
    let first_task = {
        let engine = Arc::clone(&engine);
        let req = first.clone();
        tokio::spawn(async move { engine.request(req).await })
    };
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: first.clone()
        }
    );
    let second_task = {
        let engine = Arc::clone(&engine);
        let req = second.clone();
        tokio::spawn(async move { engine.request(req).await })
    };
    // Let the second task enqueue behind the presented prompt.
    tokio::task::yield_now().await;
    assert_no_event(&mut receiver);

    token.cancel();

    assert_eq!(
        first_task.await.expect("join first"),
        Err(PermissionError::Cancelled)
    );
    assert_eq!(
        second_task.await.expect("join second"),
        Err(PermissionError::Cancelled)
    );
    // The presented prompt was withdrawn; the queued prompt was never shown.
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: first.id,
            decision: PermissionDecision::Deny,
        }
    );
    assert_no_event(&mut receiver);

    // New requests after cancellation fail fast with Cancelled and no prompt.
    let third = tokio::time::timeout(
        Duration::from_secs(1),
        engine.request(request(PermissionAction::Edit, "third.txt")),
    )
    .await
    .expect("cancelled engine must not hang")
    .expect_err("cancelled request fails");
    assert_eq!(third, PermissionError::Cancelled);
    assert_no_event(&mut receiver);
}

#[tokio::test]
async fn duplicate_request_ids_are_rejected_while_pending() {
    let (engine, mut receiver) = interactive(Vec::new());
    let req = request(PermissionAction::Read, "file.txt");

    let mut first_future = Box::pin(engine.request(req.clone()));
    assert!(futures::poll!(first_future.as_mut()).is_pending());
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionRequested {
            request: req.clone()
        }
    );

    let duplicate = engine.request(req.clone()).await;
    assert!(matches!(duplicate, Err(PermissionError::Other(_))));
    assert_no_event(&mut receiver);

    assert!(engine.respond(req.id, PermissionDecision::Allow).await);
    assert_eq!(
        next_event(&mut receiver).await,
        AgentEvent::PermissionResolved {
            request_id: req.id,
            decision: PermissionDecision::Allow,
        }
    );
    assert_eq!(
        first_future.await.expect("first decision"),
        PermissionDecision::Allow
    );
}

#[tokio::test]
async fn shell_statement_denies_survive_catch_all_approval_and_yes() {
    use PermissionAction::Shell;
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};

    let events = EventBus::new(8);
    let mut receiver = events.subscribe();
    let engine = PermissionEngine::new(
        events,
        [
            rule(Shell, "restricted *", Deny, Global),
            rule(Shell, "stop", Deny, Global),
            rule(Shell, "blocked", Deny, Project),
            rule(Shell, "*", Allow, Global),
            rule(Shell, "git *", Allow, Global),
            rule(Shell, "echo ok && restricted one", Allow, Project),
            rule(Shell, "project-only", Deny, Project),
        ],
        PermissionMode::AutoApprove,
    )
    .unwrap();
    for target in [
        "echo ok && restricted one",
        "git status || restricted two",
        "echo ok; restricted three; echo done",
        "echo ok | restricted four",
        "echo ok & restricted five",
        "echo α\r\n\trestricted\tsix",
        "  stop   && echo ok",
        "echo ok; stop",
        "echo ok; 'stop'",
        r#"echo ok; "restricted" 'seven'"#,
        "echo ok; (restricted eight)",
        "echo ok && { restricted file; }",
        "if true; then restricted file; fi",
        "echo ok && NAME=demo restricted file",
        "echo $(restricted nine)",
        r#"echo "before $(echo $(restricted ten)) after""#,
        "echo `restricted eleven`",
        "echo ok && stop >output",
        "stop\n[workdir: /tmp/project with spaces]",
        "echo ok && stop\n[workdir: C:\\work]",
        "echo ok && project-only",
    ] {
        assert_eq!(engine.evaluate(Shell, target), Deny, "{target}");
        assert_eq!(
            engine.request(request(Shell, target)).await.unwrap(),
            PermissionDecision::Deny,
            "{target}"
        );
    }
    #[cfg(windows)]
    assert_eq!(engine.evaluate(Shell, "echo 'a && stop && b'"), Deny);
    // A later rule still overrides a project-scoped deny, never a global one.
    assert_eq!(engine.evaluate(Shell, "echo ok && blocked"), Allow);
    assert_no_event(&mut receiver);
}

#[test]
fn literal_shell_text_is_not_a_statement_and_fragments_never_grant() {
    use PermissionAction::Shell;
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::Global;

    let (engine, _) = interactive(vec![
        rule(Shell, "*", Allow, Global),
        rule(Shell, "restricted *", Deny, Global),
        rule(Shell, "stop", Deny, Global),
    ]);
    for target in [
        "echo 'ok; restricted value'",
        r#"echo "ok && restricted value""#,
        "printf '%s' '$(restricted value)'",
        "echo 'literal `restricted value`'",
        "echo ok > stop",
        "echo ok && echo done",
        "echo ok\n[workdir: /tmp/stop]",
        "echo λ",
    ] {
        assert_eq!(engine.evaluate(Shell, target), Allow, "{target}");
    }
    #[cfg(unix)]
    assert_eq!(
        engine.evaluate(Shell, r"echo ok\; restricted literal"),
        Allow
    );

    let (narrow, _) = interactive(vec![
        rule(Shell, "echo *", Allow, Global),
        rule(Shell, "git status", Allow, Global),
        rule(Shell, "restricted *", Deny, Global),
    ]);
    assert_eq!(narrow.evaluate(Shell, "git status && echo done"), Ask);
    assert_eq!(narrow.evaluate(Shell, "echo ok; echo done"), Ask);
    assert_eq!(
        narrow.evaluate(Shell, "git status\n[workdir: /tmp/project]"),
        Ask
    );
    assert_eq!(
        narrow.evaluate(PermissionAction::Read, "echo ok; restricted file"),
        Ask
    );
}

#[tokio::test]
async fn custom_agent_statement_denies_respect_specificity_and_the_base_engine() {
    use opencode_core::permission::engine::{AgentPermissionPolicy, AgentPermissionRequester};
    use PermissionAction::Shell;
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};

    let base = Arc::new(
        PermissionEngine::new(
            EventBus::default(),
            [
                rule(Shell, "*", Allow, Global),
                rule(Shell, "base-blocked", Deny, Global),
            ],
            PermissionMode::AutoApprove,
        )
        .unwrap(),
    );
    for scope in [Global, Project] {
        let policy = AgentPermissionPolicy::new(
            scope,
            [
                rule(Shell, "restricted safe", Allow, scope),
                rule(Shell, "restricted 'literal'", Allow, scope),
                rule(Shell, "restricted *", Deny, scope),
                rule(Shell, "*", Allow, scope),
            ],
        )
        .unwrap();
        assert_eq!(
            policy.evaluate(Shell, "echo ok && restricted 'literal'"),
            Some(if scope == Global { Allow } else { Deny }),
        );
        let requester = AgentPermissionRequester::new(base.clone(), policy);
        for target in [
            "echo ok; restricted file",
            "echo ok && restricted value\n[workdir: /project]",
            "echo $(restricted value)",
            "echo ok || base-blocked",
        ] {
            assert_eq!(
                requester.request(request(Shell, target)).await.unwrap(),
                PermissionDecision::Deny,
                "{scope:?} {target}"
            );
        }
        // Project grants are discarded. A global agent's narrower exception
        // takes priority over its broader deny even for individual statements.
        assert_eq!(
            requester
                .request(request(Shell, "echo ok && restricted safe"))
                .await
                .unwrap(),
            if scope == Global {
                PermissionDecision::Allow
            } else {
                PermissionDecision::Deny
            }
        );
    }
}

#[tokio::test]
async fn inspecting_denies_preserves_agent_precedence_without_granting_or_prompting() {
    use opencode_core::permission::engine::{AgentPermissionPolicy, AgentPermissionRequester};
    use PermissionAction::Read;
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};
    let (engine, mut events) = interactive(vec![rule(Read, "**/private", Deny, Global)]);
    let engine = Arc::new(engine);
    assert!(!engine.is_explicitly_denied(Read, "src/ask"));
    assert!(engine.is_explicitly_denied(Read, r"src\private"));
    for source in [Project, Global] {
        let policy = AgentPermissionPolicy::new(
            source,
            [
                rule(Read, "**/private", Allow, source),
                rule(Read, "**/blocked", Deny, source),
            ],
        )
        .unwrap();
        let requester = AgentPermissionRequester::new(engine.clone(), policy);
        for (name, denied) in [("src/private", source == Project), ("src/blocked", true)] {
            assert_eq!(requester.is_explicitly_denied(Read, name), denied);
            assert_eq!(
                requester.request(request(Read, name)).await.unwrap() == PermissionDecision::Deny,
                denied
            );
        }
        assert!(!requester.is_explicitly_denied(Read, "src/ask"));
    }
    assert_no_event(&mut events);
    // A negative filter result does not settle or bypass a subsequent Ask.
    let task = tokio::spawn(async move { engine.request(request(Read, "src/ask")).await });
    assert!(matches!(
        next_event(&mut events).await,
        AgentEvent::PermissionRequested { .. }
    ));
    task.abort();
}

#[tokio::test]
async fn paid_classifications_need_their_own_permission_and_explain_the_cost() {
    let action = PermissionAction::Subagent;
    let target = "classify:openai/gpt-6-luna";
    let allow = |pattern| {
        rule(
            action,
            pattern,
            PermissionEffect::Allow,
            PermissionScope::Global,
        )
    };
    let (engine, mut events) = interactive(vec![allow("*")]);
    assert_eq!(engine.evaluate(action, "explore"), PermissionEffect::Allow);
    assert_eq!(engine.evaluate(action, target), PermissionEffect::Ask);
    let mut answer = Box::pin(engine.request(request(action, target)));
    assert!(futures::poll!(answer.as_mut()).is_pending());
    let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await else {
        panic!("Expected an explicit billing prompt");
    };
    assert!(prompt
        .description
        .as_deref()
        .unwrap()
        .contains("separately billed"));
    assert_eq!(prompt.target, target);
    assert!(
        engine
            .respond(prompt.id, PermissionDecision::AllowAlways)
            .await
    );
    assert_eq!(answer.await.unwrap(), PermissionDecision::AllowAlways);
    assert_eq!(engine.evaluate(action, target), PermissionEffect::Allow);
    let (denied, _) = interactive(vec![
        rule(action, "*", PermissionEffect::Deny, PermissionScope::Global),
        allow(target),
    ]);
    assert_eq!(denied.evaluate(action, target), PermissionEffect::Deny);
    for (pattern, expected) in [
        ("classify:*", PermissionDecision::Deny),
        (target, PermissionDecision::Allow),
    ] {
        let headless = PermissionEngine::new(
            EventBus::new(8),
            vec![allow(pattern)],
            PermissionMode::NonInteractive,
        )
        .unwrap();
        assert_eq!(
            headless.request(request(action, target)).await.unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn even_trusted_agent_allows_cannot_enroll_a_project_in_paid_classification() {
    use opencode_core::permission::engine::{AgentPermissionPolicy, AgentPermissionRequester};
    let action = PermissionAction::Subagent;
    let scope = PermissionScope::Global;
    let target = "classify:openai/gpt-6-luna";
    for effect in [PermissionEffect::Allow, PermissionEffect::Deny] {
        let engine = PermissionEngine::new(
            EventBus::default(),
            [rule(action, "*", effect, scope)],
            PermissionMode::NonInteractive,
        )
        .unwrap();
        let policy = AgentPermissionPolicy::new(
            scope,
            [rule(action, target, PermissionEffect::Allow, scope)],
        )
        .unwrap();
        let requester = AgentPermissionRequester::new(Arc::new(engine), policy);
        assert_eq!(
            requester.request(request(action, target)).await.unwrap(),
            PermissionDecision::Deny
        );
    }
}

#[tokio::test]
async fn history_call_summaries_require_exact_global_consent_even_with_yes() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Read;
    let id = Uuid::new_v4();
    let target = format!("history://calls/{id}");
    let trusted = rule(action, &target, Allow, Global);
    let project = rule(action, &target, Allow, Project);
    let ordinary = format!("history://{id}");
    for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
        for (rules, effect) in [
            (vec![], Ask),
            (vec![rule(action, "*", Allow, Global)], Ask),
            (vec![rule(action, "history://calls/*", Allow, Global)], Ask),
            (vec![rule(action, &ordinary, Allow, Global)], Ask),
            (vec![project.clone()], Ask),
            (vec![trusted.clone()], Allow),
            (vec![trusted.clone(), rule(action, "*", Ask, Project)], Ask),
            (vec![rule(action, "*", Deny, Global), trusted.clone()], Deny),
            (
                vec![
                    trusted.clone(),
                    rule(action, "*", Deny, Project),
                    project.clone(),
                ],
                Deny,
            ),
            (
                vec![rule(action, "*", Deny, Project), trusted.clone()],
                Deny,
            ),
        ] {
            let (engine, mut events) = {
                let bus = EventBus::new(8);
                let events = bus.subscribe();
                (PermissionEngine::new(bus, rules, mode).unwrap(), events)
            };
            assert_eq!(engine.evaluate(action, &target), effect);
            for path in [&target, &target.replace('/', "\\")] {
                let actual = engine.request(request(action, path)).await.unwrap();
                assert_eq!(
                    actual,
                    if effect == Allow {
                        PermissionDecision::Allow
                    } else {
                        PermissionDecision::Deny
                    }
                );
            }
            assert_no_event(&mut events);
        }
    }
    let engine =
        PermissionEngine::new(EventBus::new(8), vec![], PermissionMode::AutoApprove).unwrap();
    assert_eq!(
        engine.request(request(action, &ordinary)).await.unwrap(),
        PermissionDecision::Allow
    );
    let (engine, _) = interactive(vec![rule(action, &ordinary, Allow, Project)]);
    assert_eq!(engine.evaluate(action, &ordinary), Allow);
}

#[tokio::test]
async fn mcp_skill_discovery_and_reads_require_new_consent_even_with_exact_grants() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Read;
    for (step, detail) in [
        ("resolve", "skill URI"),
        ("load", "instructions"),
        ("resource", "destination server"),
        ("file", "MCP skill file"),
    ] {
        let target = format!("mcp-skill://{step}/example/skill://demo/doc");
        let grants = vec![
            rule(action, "*", Allow, Global),
            rule(action, &target, Allow, Global),
            rule(action, &target, Allow, Project),
        ];
        for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
            let engine = PermissionEngine::new(EventBus::default(), grants.clone(), mode).unwrap();
            for path in [&target, &target.replace('/', "\\")] {
                assert_eq!(engine.evaluate(action, path), Ask);
                assert_eq!(
                    engine.request(request(action, path)).await.unwrap(),
                    PermissionDecision::Deny
                );
            }
        }
        for scope in [Global, Project] {
            let mut rules = grants.clone();
            rules.insert(0, rule(action, "mcp-skill://*", Deny, scope));
            let (engine, _) = interactive(rules);
            assert_eq!(engine.evaluate(action, &target), Deny);
        }

        let (engine, mut events) = interactive(grants.clone());
        let engine = engine.with_approval_hook(Arc::new(|_, _| {
            panic!("remote instructions cannot have a saved grant")
        }));
        for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
            let mut req = request(action, &target);
            req.description = Some("spoofed".into());
            let mut answer = Box::pin(engine.request(req));
            assert!(futures::poll!(answer.as_mut()).is_pending());
            let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await
            else {
                panic!("expected remote skill approval");
            };
            assert_eq!(prompt.target, target);
            let text = prompt.description.as_deref().unwrap();
            assert!(text.contains(detail) && text.contains("once") && !text.contains("spoofed"));
            assert!(
                !engine
                    .respond(prompt.id, PermissionDecision::AllowAlways)
                    .await
            );
            assert!(futures::poll!(answer.as_mut()).is_pending());
            assert!(engine.respond(prompt.id, decision).await);
            assert_eq!(answer.await.unwrap(), decision);
            assert!(
                matches!(next_event(&mut events).await, AgentEvent::PermissionResolved{ decision: actual, .. } if actual == decision)
            );
            assert_eq!(engine.evaluate(action, &target), Ask);
        }
        assert_eq!(engine.rules().len(), grants.len());
    }
    let (engine, _) = interactive(vec![rule(action, "*", Allow, Global)]);
    assert_eq!(engine.evaluate(action, "mcp-skill://unknown/server"), Ask);
    assert_eq!(engine.evaluate(action, "mcp-skill/readme.md"), Allow);
    assert_eq!(
        engine.evaluate(action, "notes/mcp-skill://load/test"),
        Allow
    );
}

#[tokio::test]
async fn history_call_consent_rejects_always_and_leaves_the_prompt_open() {
    let action = PermissionAction::Read;
    let target = format!("history://calls/{}", Uuid::new_v4());
    let (engine, mut events) = interactive(vec![]);
    let engine = engine.with_approval_hook(Arc::new(|_, _| {
        panic!("one-time consent must not be saved")
    }));
    for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
        let mut req = request(action, &target);
        req.description = Some("untrusted tool arguments".into());
        let mut answer = Box::pin(engine.request(req));
        assert!(futures::poll!(answer.as_mut()).is_pending());
        let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await
        else {
            panic!("Expected one-time consent");
        };
        let description = prompt.description.as_deref().unwrap();
        assert!(description.contains("tool categories"));
        assert!(description.contains("once"));
        assert!(!description.contains("untrusted"));
        assert_eq!(prompt.target, target);
        assert!(
            !engine
                .respond(prompt.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(futures::poll!(answer.as_mut()).is_pending());
        assert_no_event(&mut events);
        assert!(engine.respond(prompt.id, decision).await);
        assert_eq!(answer.await.unwrap(), decision);
        assert!(
            matches!(next_event(&mut events).await, AgentEvent::PermissionResolved { decision: actual, .. } if actual == decision)
        );
        assert_eq!(engine.evaluate(action, &target), PermissionEffect::Ask);
    }
}

#[tokio::test]
async fn chat_control_never_inherits_a_saved_allow_and_preserves_exact_review_details() {
    let action = PermissionAction::Subagent;
    for target in [
        "session://create",
        "session://interrupt/id",
        "session://rename/id",
        "session://worktree_list",
        "session://worktree_create/topic",
        "session://prompt/id",
    ] {
        let permit = rule(
            action,
            target,
            PermissionEffect::Allow,
            PermissionScope::Global,
        );
        let global = rule(
            action,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        );
        for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
            let engine =
                PermissionEngine::new(EventBus::new(4), vec![global.clone(), permit.clone()], mode)
                    .unwrap();
            assert_eq!(engine.evaluate(action, target), PermissionEffect::Ask);
            for path in [target.to_owned(), target.replace('/', "\\")] {
                assert_eq!(
                    engine.request(request(action, &path)).await.unwrap(),
                    PermissionDecision::Deny
                );
            }
        }
        for scope in [PermissionScope::Global, PermissionScope::Project] {
            let (engine, _) = interactive(vec![
                rule(action, target, PermissionEffect::Deny, scope),
                global.clone(),
                permit.clone(),
            ]);
            assert_eq!(engine.evaluate(action, target), PermissionEffect::Deny);
        }
        let (engine, mut events) = interactive(vec![global, permit]);
        for description in [None, Some("  ".into())] {
            let mut incomplete = request(action, target);
            incomplete.description = description;
            let mut answer = Box::pin(engine.request(incomplete));
            assert!(matches!(
                futures::poll!(answer.as_mut()),
                std::task::Poll::Ready(Ok(PermissionDecision::Deny))
            ));
            assert_no_event(&mut events);
        }
        let mut req = request(action, target);
        req.description = Some("Chat B\nExact text to forward".into());
        let mut response = Box::pin(engine.request(req.clone()));
        assert!(futures::poll!(response.as_mut()).is_pending());
        assert!(
            matches!(next_event(&mut events).await,AgentEvent::PermissionRequested{request} if request==req)
        );
        assert!(
            !engine
                .respond(req.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(futures::poll!(response.as_mut()).is_pending());
        assert!(engine.respond(req.id, PermissionDecision::Allow).await);
        assert_eq!(response.await.unwrap(), PermissionDecision::Allow);
        assert_eq!(engine.evaluate(action, target), PermissionEffect::Ask);
    }
}

const CLASSIFIERS: [(&str, &str); 3] = [
    ("classify:openai/gpt-6-luna", "OpenAI GPT-6 Luna"),
    (
        "classify:google/gemini-decision-1",
        "Google Gemini Decision 1",
    ),
    (
        "classify:google/gemini-decision-2",
        "Google Gemini Decision 2",
    ),
];

#[tokio::test]
async fn billing_consent_names_only_the_requested_route_and_persists_for_just_that_model() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Subagent;
    for (target, label) in CLASSIFIERS {
        let (engine, mut events) = interactive(vec![
            rule(action, "*", Allow, Global),
            rule(action, "classify:*", Allow, Global),
        ]);
        assert_eq!(engine.evaluate(action, "explore"), Allow);
        assert_eq!(engine.evaluate(action, target), Ask);
        let mut req = request(action, target);
        req.description = Some("Untrusted input".into());
        let mut result = Box::pin(engine.request(req));
        assert!(futures::poll!(result.as_mut()).is_pending());
        let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await
        else {
            panic!("Expected a paid classification prompt")
        };
        let description = prompt.description.as_deref().expect("billing warning");
        assert!(description.contains("separately billed") && description.contains(label));
        assert!(description.contains("this model in this project"));
        assert!(!description.contains("Untrusted input"));
        assert_eq!(prompt.target, target);
        assert!(
            engine
                .respond(prompt.id, PermissionDecision::AllowAlways)
                .await
        );
        assert_eq!(
            result.await.expect("decision"),
            PermissionDecision::AllowAlways
        );
        for (route, _) in CLASSIFIERS {
            assert_eq!(
                engine.evaluate(action, route),
                if target == route { Allow } else { Ask }
            );
        }
        for scope in [Global, Project] {
            let (narrowed, _) = interactive(vec![
                rule(action, "classify:*", Deny, scope),
                rule(action, target, Allow, Project),
            ]);
            assert_eq!(narrowed.evaluate(action, target), Deny);
        }
    }
}

#[tokio::test]
async fn automatic_modes_and_agent_policies_cannot_grant_an_unapproved_paid_route() {
    use opencode_core::permission::engine::{AgentPermissionPolicy, AgentPermissionRequester};
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Subagent;
    for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
        for (target, _) in CLASSIFIERS {
            for rules in [
                vec![],
                vec![rule(action, "**", Allow, Global)],
                vec![rule(action, "classify:*", Allow, Project)],
                vec![rule(action, "classify:google/*", Allow, Global)],
                vec![rule(action, "*", Deny, Global)],
            ] {
                let engine = Arc::new(
                    PermissionEngine::new(EventBus::default(), rules, mode).expect("engine"),
                );
                assert_eq!(
                    engine
                        .request(request(action, target))
                        .await
                        .expect("denied"),
                    PermissionDecision::Deny
                );
                let policy =
                    AgentPermissionPolicy::new(Global, [rule(action, target, Allow, Global)])
                        .expect("trusted agent");
                let agent = AgentPermissionRequester::new(engine, policy);
                assert_eq!(
                    agent
                        .request(request(action, target))
                        .await
                        .expect("agent denied"),
                    PermissionDecision::Deny
                );
            }
            for scope in [Global, Project] {
                let engine = PermissionEngine::new(
                    EventBus::default(),
                    [rule(action, target, Allow, scope)],
                    mode,
                )
                .expect("engine");
                for (other, _) in CLASSIFIERS {
                    let decision = engine
                        .request(request(action, other))
                        .await
                        .expect("decision");
                    assert_eq!(
                        decision,
                        if target == other {
                            PermissionDecision::Allow
                        } else {
                            PermissionDecision::Deny
                        }
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn quiet_replies_cannot_consume_billing_or_one_time_prompts_or_save_a_rule() {
    let (engine, mut events) = interactive(vec![]);
    let mut requests: Vec<_> = CLASSIFIERS
        .into_iter()
        .map(|(target, _)| request(PermissionAction::Subagent, target))
        .collect();
    requests.push(request(PermissionAction::Read, "history://calls/opaque"));
    for step in ["resolve", "load", "file", "resource"] {
        requests.push(request(
            PermissionAction::Read,
            &format!("mcp-skill://{step}/server/path"),
        ));
    }
    let mut handoff = request(PermissionAction::Subagent, "session://rename/opaque");
    handoff.description = Some("Review the title".into());
    requests.push(handoff);
    requests.push(request(PermissionAction::Edit, "file.txt"));
    for req in requests {
        let id = req.id;
        let ordinary = req.action == PermissionAction::Edit;
        let mut task = Box::pin(engine.request(req));
        assert!(futures::poll!(task.as_mut()).is_pending());
        assert!(
            matches!(next_event(&mut events).await,AgentEvent::PermissionRequested{request} if request.id==id)
        );
        for decision in [PermissionDecision::Deny, PermissionDecision::AllowAlways] {
            assert!(!engine.respond_checked(id, decision, true).await);
        }
        assert_eq!(
            engine
                .respond_checked(id, PermissionDecision::Allow, true)
                .await,
            ordinary
        );
        if !ordinary {
            assert_no_event(&mut events);
            assert!(futures::poll!(task.as_mut()).is_pending());
            assert!(engine.respond(id, PermissionDecision::Allow).await);
        }
        assert_eq!(
            task.await.expect("manual or eligible quiet decision"),
            PermissionDecision::Allow
        );
        assert!(
            matches!(next_event(&mut events).await,AgentEvent::PermissionResolved{request_id,..} if request_id==id)
        );
        assert!(engine.rules().is_empty());
        assert_no_event(&mut events);
    }
}

#[test]
fn a_missing_saved_grant_reveals_prior_policy_without_widening_other_targets() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Edit;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let engine = PermissionEngine::new(
        EventBus::default(),
        [
            rule(action, "normal/*", Allow, Global),
            rule(action, "protected/*", Deny, Project),
            rule(action, "protected/file", Allow, Project),
            rule(action, "gone", Allow, Project),
            rule(action, "allowed", Allow, Project),
            rule(action, "no-longer-allowed", Allow, Project),
            rule(action, "failed", Allow, Project),
        ],
        PermissionMode::Interactive,
    )
    .expect("engine")
    .with_approval_check(Arc::new(move |kind, pattern| {
        assert_eq!(kind, action);
        seen.fetch_add(1, Ordering::Relaxed);
        match pattern {
            "allowed" => Ok(Some(Allow)),
            "no-longer-allowed" => Ok(Some(Deny)),
            "failed" => Err(PermissionError::Other("offline".into())),
            _ => Ok(None),
        }
    }));
    assert_eq!(engine.evaluate(action, "normal/readme"), Allow);
    assert_eq!(engine.evaluate(action, "protected/other"), Deny);
    assert_eq!(engine.evaluate(PermissionAction::Read, "allowed"), Ask);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(engine.evaluate(action, "protected/file"), Deny);
    assert_eq!(engine.evaluate(action, "gone"), Ask);
    assert_eq!(engine.evaluate(action, "allowed"), Allow);
    assert_eq!(engine.evaluate(action, "no-longer-allowed"), Deny);
    assert_eq!(engine.evaluate(action, "failed"), Deny);
    assert_eq!(calls.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn a_revoked_shell_exception_cannot_mask_a_component_deny_for_trusted_agents() {
    use opencode_core::permission::engine::{AgentPermissionPolicy, AgentPermissionRequester};
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Shell;
    let target = "echo hi && cat secret.txt";
    let engine = Arc::new(
        PermissionEngine::new(
            EventBus::default(),
            [
                rule(action, "*", Allow, Global),
                rule(action, "cat secret*", Deny, Project),
                rule(action, "cat secret.txt", Allow, Project),
            ],
            PermissionMode::AutoApprove,
        )
        .expect("engine")
        .with_approval_check(Arc::new(|_, _| Ok(None))),
    );
    assert_eq!(engine.evaluate(action, target), Deny);
    let policy =
        AgentPermissionPolicy::new(Global, [rule(action, "*", Allow, Global)]).expect("agent");
    let agent = AgentPermissionRequester::new(engine, policy);
    assert!(agent.is_explicitly_denied(action, target));
    assert_eq!(
        agent.request(request(action, target)).await.expect("deny"),
        PermissionDecision::Deny
    );
}

#[test]
fn dot_relative_denials_apply_only_to_file_resources_and_never_create_grants() {
    use PermissionAction::{Edit, Glob, Grep, Read, Shell};
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::Global;
    for action in [Read, Edit, Glob, Grep, Shell] {
        let policy = PermissionEngine::new(
            EventBus::new(1),
            [rule(action, "./*", Deny, Global)],
            PermissionMode::Interactive,
        )
        .unwrap();
        assert_eq!(
            policy.evaluate(action, "sub/file"),
            if action == Shell { Ask } else { Deny }
        );
        assert_eq!(policy.evaluate(action, "./sub/file"), Deny);
        for target in [
            "/work/sub/file",
            "C:/work/sub/file",
            "history://search",
            "output://tool",
            "skill:notes",
            "mcp resources",
            "mcp resource: help",
        ] {
            assert_eq!(policy.evaluate(action, target), Ask, "{target}");
        }
        let permit = PermissionEngine::new(
            EventBus::new(1),
            [rule(action, "./*", Allow, Global)],
            PermissionMode::Interactive,
        )
        .unwrap();
        assert_eq!(permit.evaluate(action, "sub/file"), Ask);
    }
}

#[test]
fn relative_denials_survive_live_approval_filtering_and_changed_grants_still_veto_walks() {
    use PermissionAction::Read;
    use PermissionEffect::{Allow, Deny};
    use PermissionScope::{Global, Project};
    let policy = PermissionEngine::new(
        EventBus::new(1),
        [
            rule(Read, "./module/*", Deny, Global),
            rule(Read, "module/visible", Allow, Project),
            rule(Read, "revoked", Allow, Project),
            rule(Read, "unavailable", Allow, Project),
        ],
        PermissionMode::Interactive,
    )
    .unwrap()
    .with_approval_check(Arc::new(|_, target| match target {
        "revoked" => Ok(Some(Deny)),
        "unavailable" => Err(PermissionError::Unavailable),
        _ => Ok(Some(Allow)),
    }));
    for target in ["module/visible", "revoked", "unavailable"] {
        assert_eq!(policy.evaluate(Read, target), Deny, "{target}");
        assert!(policy.is_explicitly_denied(Read, target), "{target}");
    }
    assert!(!policy.is_explicitly_denied(Read, "visible"));
}

mod feedback {
    use super::*;
    use opencode_core::permission::engine::{
        AgentPermissionPolicy, AgentPermissionRequester, PermissionFeedback,
    };

    fn note() -> PermissionFeedback {
        PermissionFeedback::parse("Use the local cache").unwrap()
    }

    #[test]
    fn denial_notes_are_bounded_single_line_and_never_debugged() {
        assert_eq!(
            PermissionFeedback::parse("  café 🗂  ").unwrap().as_str(),
            "café 🗂"
        );
        assert!(PermissionFeedback::parse(&"é".repeat(256)).is_some());
        assert!(PermissionFeedback::parse(&"é".repeat(257)).is_none());
        assert!(PermissionFeedback::parse(&("x".repeat(512) + " ")).is_none());
        for s in [
            "",
            "  ",
            " \u{200b}",
            "\tno",
            "x\u{2028}y",
            "control\x1b",
            "try \n again",
            "left\u{202e}right",
            "a\u{2066}b",
            "x\u{009b}31m",
        ] {
            assert!(PermissionFeedback::parse(s).is_none());
        }
        assert!(!format!("{:?}", note()).contains("cache"));
    }

    #[tokio::test]
    async fn only_the_presented_tool_and_owner_can_receive_denial_feedback() {
        let (engine, mut events) = interactive(Vec::new());
        let one = request(PermissionAction::Edit, "first");
        let two = request(PermissionAction::Webfetch, "second");
        let local = request(PermissionAction::Read, "manual");
        let handle = async {
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionRequested {
                    request: one.clone()
                }
            );
            assert!(!engine.can_deny_with_feedback(two.id, two.session_id));
            assert!(!engine.deny_with_feedback(two.id, two.session_id, note()));
            assert!(!engine.can_deny_with_feedback(one.id, two.session_id));
            assert!(!engine.deny_with_feedback(one.id, two.session_id, note()));
            assert!(
                !engine
                    .respond_checked(one.id, PermissionDecision::Deny, true)
                    .await
            );
            assert!(engine.can_deny_with_feedback(one.id, one.session_id));
            assert!(engine.deny_with_feedback(one.id, one.session_id, note()));
            assert!(!engine.deny_with_feedback(one.id, one.session_id, note()));
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionResolved {
                    request_id: one.id,
                    decision: PermissionDecision::Deny
                }
            );
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionRequested {
                    request: two.clone()
                }
            );
            assert!(engine.respond(two.id, PermissionDecision::Allow).await);
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionResolved {
                    request_id: two.id,
                    decision: PermissionDecision::Allow
                }
            );
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionRequested {
                    request: local.clone()
                }
            );
            assert!(!engine.can_deny_with_feedback(local.id, local.session_id));
            assert!(!engine.deny_with_feedback(local.id, local.session_id, note()));
            assert!(engine.respond(local.id, PermissionDecision::Deny).await);
            assert_eq!(
                next_event(&mut events).await,
                AgentEvent::PermissionResolved {
                    request_id: local.id,
                    decision: PermissionDecision::Deny
                }
            );
            assert_no_event(&mut events);
        };
        let (a,b,c,())=tokio::time::timeout(Duration::from_secs(5),async {
            tokio::join!(biased; engine.request_for_tool(one.clone()), engine.request_for_tool(two.clone()), engine.request(local.clone()), handle)
        }).await.unwrap();
        assert_eq!(a, Ok((PermissionDecision::Deny, Some(note()))));
        assert_eq!(b, Ok((PermissionDecision::Allow, None)));
        assert_eq!(c, Ok(PermissionDecision::Deny));
        assert!(engine.rules().is_empty());
    }

    #[tokio::test]
    async fn cancelling_a_feedback_recipient_does_not_accept_a_late_note() {
        let (engine, mut events) = interactive(Vec::new());
        let token = CancellationToken::new();
        let engine = engine.with_cancellation_token(token.clone());
        let req = request(PermissionAction::Read, "read");
        let (reply, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(engine.request_for_tool(req.clone()), async {
                assert_eq!(
                    next_event(&mut events).await,
                    AgentEvent::PermissionRequested {
                        request: req.clone()
                    }
                );
                assert!(engine.can_deny_with_feedback(req.id, req.session_id));
                token.cancel();
                assert!(!engine.can_deny_with_feedback(req.id, req.session_id));
                assert!(!engine.deny_with_feedback(req.id, req.session_id, note()));
            })
        })
        .await
        .unwrap();
        assert_eq!(reply, Err(PermissionError::Cancelled));
        assert!(!engine.is_prompt_pending(req.id));
        assert!(!engine.deny_with_feedback(req.id, req.session_id, note()));
    }

    #[tokio::test]
    async fn tool_feedback_preserves_agent_restrictions_and_never_prompts_for_an_automatic_decision(
    ) {
        let (engine, mut events) = interactive(vec![rule(
            PermissionAction::Read,
            "*",
            PermissionEffect::Allow,
            PermissionScope::Global,
        )]);
        let engine = Arc::new(engine);
        let agent = AgentPermissionRequester::new(
            engine.clone(),
            AgentPermissionPolicy::new(
                PermissionScope::Project,
                [
                    rule(
                        PermissionAction::Read,
                        "ask",
                        PermissionEffect::Ask,
                        PermissionScope::Project,
                    ),
                    rule(
                        PermissionAction::Read,
                        "hidden",
                        PermissionEffect::Deny,
                        PermissionScope::Project,
                    ),
                ],
            )
            .unwrap(),
        );
        for (target, decision) in [
            ("hidden", PermissionDecision::Deny),
            ("other", PermissionDecision::Allow),
        ] {
            assert_eq!(
                agent
                    .request_for_tool(request(PermissionAction::Read, target))
                    .await
                    .unwrap(),
                (decision, None)
            );
        }
        assert_no_event(&mut events);
        let req = request(PermissionAction::Read, "ask");
        let (reply, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(agent.request_for_tool(req.clone()), async {
                assert_eq!(
                    next_event(&mut events).await,
                    AgentEvent::PermissionRequested {
                        request: req.clone()
                    }
                );
                assert!(engine.deny_with_feedback(req.id, req.session_id, note()));
            })
        })
        .await
        .unwrap();
        assert_eq!(reply, Ok((PermissionDecision::Deny, Some(note()))));
        for (mode, decision) in [
            (PermissionMode::NonInteractive, PermissionDecision::Deny),
            (PermissionMode::AutoApprove, PermissionDecision::Allow),
        ] {
            let engine = PermissionEngine::new(EventBus::new(16), vec![], mode).unwrap();
            assert_eq!(
                engine.request_for_tool(req.clone()).await.unwrap(),
                (decision, None)
            );
            assert!(!engine.deny_with_feedback(req.id, req.session_id, note()));
        }
    }
}

#[tokio::test]
async fn earlier_messages_never_inherit_allow_and_always_need_an_immediate_decision() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Read;
    let target = "history://earlier";
    let exact = rule(action, target, Allow, Global);
    for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
        for (rules, expected) in [
            (vec![], Ask),
            (vec![rule(action, "*", Allow, Global)], Ask),
            (vec![rule(action, "history://*", Allow, Global)], Ask),
            (
                vec![exact.clone(), rule(action, target, Allow, Project)],
                Ask,
            ),
            (
                vec![rule(action, target, Deny, Project), exact.clone()],
                Deny,
            ),
        ] {
            let engine = PermissionEngine::new(EventBus::new(8), rules, mode).unwrap();
            for path in [target, &target.replace('/', "\\")] {
                assert_eq!(engine.evaluate(action, path), expected);
                assert_eq!(
                    engine.request(request(action, path)).await.unwrap(),
                    PermissionDecision::Deny
                );
            }
        }
    }
    let (engine, mut events) = interactive(vec![exact]);
    let engine =
        engine.with_approval_hook(Arc::new(|_, _| panic!("never save earlier text approval")));
    for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
        let mut req = request(action, target);
        req.description = Some("untrusted private query".into());
        let mut answer = Box::pin(engine.request(req));
        assert!(futures::poll!(answer.as_mut()).is_pending());
        let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await
        else {
            panic!("expected earlier review")
        };
        let description = prompt.description.as_deref().unwrap();
        assert!(description.contains("earlier messages from this chat"));
        assert!(description.contains("once"));
        assert!(!description.contains("private query"));
        assert!(
            !engine
                .respond(prompt.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(futures::poll!(answer.as_mut()).is_pending());
        assert!(engine.respond(prompt.id, decision).await);
        assert_eq!(answer.await.unwrap(), decision);
        assert!(
            matches!(next_event(&mut events).await,AgentEvent::PermissionResolved{decision:actual,..} if actual==decision)
        );
        assert_eq!(engine.evaluate(action, target), Ask);
    }
}

#[tokio::test]
async fn deep_workspace_search_needs_a_fresh_decision_even_with_a_saved_grant() {
    use PermissionEffect::{Allow, Ask, Deny};
    use PermissionScope::{Global, Project};
    let action = PermissionAction::Read;
    let target = "history://search/deep";
    let exact = rule(action, target, Allow, Global);
    for mode in [PermissionMode::AutoApprove, PermissionMode::NonInteractive] {
        for (rules, expected) in [
            (vec![], Ask),
            (vec![rule(action, "history://*", Allow, Global)], Ask),
            (vec![exact.clone()], Ask),
            (
                vec![rule(action, target, Deny, Project), exact.clone()],
                Deny,
            ),
        ] {
            let engine = PermissionEngine::new(EventBus::new(8), rules, mode).unwrap();
            for path in [target, &target.replace('/', "\\")] {
                assert_eq!(engine.evaluate(action, path), expected);
                assert_eq!(
                    engine.request(request(action, path)).await.unwrap(),
                    PermissionDecision::Deny
                );
            }
        }
    }
    let (engine, mut events) = interactive(vec![exact]);
    let engine = engine.with_approval_hook(Arc::new(|_, _| panic!("never save deep approval")));
    for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
        let mut req = request(action, target);
        req.description = Some("PRIVATE query".into());
        let mut answer = Box::pin(engine.request(req));
        assert!(futures::poll!(answer.as_mut()).is_pending());
        let AgentEvent::PermissionRequested { request: prompt } = next_event(&mut events).await
        else {
            panic!("expected a new review");
        };
        let detail = prompt.description.as_deref().unwrap();
        assert!(
            detail.contains("older messages")
                && detail.contains("once")
                && !detail.contains("PRIVATE")
        );
        assert!(
            !engine
                .respond(prompt.id, PermissionDecision::AllowAlways)
                .await
        );
        assert!(futures::poll!(answer.as_mut()).is_pending());
        assert!(engine.respond(prompt.id, decision).await);
        assert_eq!(answer.await.unwrap(), decision);
        assert!(
            matches!(next_event(&mut events).await, AgentEvent::PermissionResolved{decision:actual,..} if actual==decision)
        );
        assert_eq!(engine.evaluate(action, target), Ask);
    }
}
