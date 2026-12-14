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
