//! T111 — desktop runtime + mock-IPC tests for the masked write-only
//! `request_secret` tool.
//!
//! * a real [`AppRuntime`] on a scripted loopback Anthropic provider: the tool
//!   blocks the turn, the answer command writes the value straight into the
//!   T107 store, the waiting tool resumes with only `{status:"set", name,
//!   scope}`, and a following `bash` call receives the injected secret while
//!   its output is redacted to `***`. Events, provider requests, tool results,
//!   persisted messages and IPC payloads never contain the value;
//! * `already_set` for effective global/project scopes without prompting;
//! * Skip (non-error declined result), Ctrl+C/Stop-style cancel and shutdown
//!   clearing pending requests;
//! * T70: two concurrent sessions each request a secret, routed by request id;
//! * Plan/Explore modes and custom-agent tool policy;
//! * the full mock Tauri IPC round trip (`pending_secret_requests` /
//!   `answer_secret_request` / `skip_secret_request` + `secret-requested` /
//!   `secret-resolved` events).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::MessagePart;
use opencode_core::mode::AgentMode;
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
use serde_json::{json, Value};
use tauri::test::mock_builder;
use tauri::{Listener, Manager, WebviewWindowBuilder};
use uuid::Uuid;

use crate::app::{AppRuntime, DesktopOptions};
use crate::bridge::test_support::{wait_for_event, RecordingSink};
use crate::bridge::EventSink;
use crate::env_secrets_tests::secret_length_command;
use crate::secret_requests::{
    PendingSecretRequest, SecretRequestBroker, SecretRequestEventSink, SecretRequestResolution,
    SecretRequestResolved, TauriSecretRequestSink, SECRET_REQUESTED_EVENT, SECRET_RESOLVED_EVENT,
};
use crate::tests::{
    invoke_ipc, mock_context_with_updater_plugin, text_turn, tool_use_turn,
    wait_for_captured_event, wait_until_idle, MockProvider, ScriptedTurn, WorkspaceFixture,
};

const EVENT_TIMEOUT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// Recording event sink + wait helpers
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingSecretSink {
    requested: Mutex<Vec<PendingSecretRequest>>,
    resolved: Mutex<Vec<SecretRequestResolved>>,
}

impl RecordingSecretSink {
    fn requested(&self) -> Vec<PendingSecretRequest> {
        match self.requested.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn resolved(&self) -> Vec<SecretRequestResolved> {
        match self.resolved.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl SecretRequestEventSink for RecordingSecretSink {
    fn requested(&self, pending: &PendingSecretRequest) {
        if let Ok(mut guard) = self.requested.lock() {
            guard.push(pending.clone());
        }
    }

    fn resolved(&self, resolved: &SecretRequestResolved) {
        if let Ok(mut guard) = self.resolved.lock() {
            guard.push(resolved.clone());
        }
    }
}

async fn start_runtime_with_secrets(
    fixture: &WorkspaceFixture,
    broker: Arc<SecretRequestBroker>,
) -> (Arc<AppRuntime>, Arc<RecordingSink>) {
    start_runtime_with_options(fixture, fixture.options().with_secret_requests(broker)).await
}

async fn start_runtime_with_options(
    _fixture: &WorkspaceFixture,
    options: DesktopOptions,
) -> (Arc<AppRuntime>, Arc<RecordingSink>) {
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(options, event_sink).await;
    (runtime, sink)
}

async fn wait_for_pending_secrets(
    runtime: &AppRuntime,
    count: usize,
    timeout: Duration,
) -> Vec<PendingSecretRequest> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let pending = runtime.pending_secret_requests();
        if pending.len() >= count {
            return pending;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {count} pending secret request(s); have {}",
            pending.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_secret_requested(
    sink: &RecordingSecretSink,
    count: usize,
    timeout: Duration,
) -> Vec<PendingSecretRequest> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let requested = sink.requested();
        if requested.len() >= count {
            return requested;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {count} secret-requested event(s); have {}",
            requested.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_secret_resolved(
    sink: &RecordingSecretSink,
    count: usize,
    timeout: Duration,
) -> Vec<SecretRequestResolved> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let resolved = sink.resolved();
        if resolved.len() >= count {
            return resolved;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {count} secret-resolved event(s); have {}",
            resolved.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_turn_requests(provider: &MockProvider, count: usize, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let seen = non_title_requests(provider).len();
        if seen >= count {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "mock provider did not receive {count} turn request(s); have {seen}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn non_title_requests(provider: &MockProvider) -> Vec<String> {
    provider
        .requests()
        .into_iter()
        .filter(|body| !body.contains("You create short titles"))
        .collect()
}

fn tool_names(body: &str) -> Vec<String> {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    value["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn write_shell_allow(fixture: &WorkspaceFixture) {
    let global = &fixture.paths().global_config;
    if let Some(parent) = global.parent() {
        std::fs::create_dir_all(parent).expect("create global config dir");
    }
    std::fs::write(global, "[permissions]\nshell = \"allow\"\n").expect("write global config");
}

fn store_for(fixture: &WorkspaceFixture) -> EnvSecretStore {
    EnvSecretStore::from_paths(fixture.paths())
}

fn secret_args(name: &str, reason: Option<&str>, scope: Option<&str>) -> Value {
    let mut args = json!({"name": name});
    if let Some(reason) = reason {
        args["reason"] = json!(reason);
    }
    if let Some(scope) = scope {
        args["scope"] = json!(scope);
    }
    args
}

fn request_secret_turn(call_id: &str, args: &Value) -> Vec<String> {
    tool_use_turn(call_id, "request_secret", args)
}

async fn wait_for_turn_finished(
    sink: &RecordingSink,
    session_id: Uuid,
    timeout: Duration,
) -> AgentEvent {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(event) = sink.events().into_iter().find(|event| {
            matches!(
                event,
                AgentEvent::TurnFinished { session_id: id, .. } if *id == session_id
            )
        }) {
            return event;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for TurnFinished of {session_id}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Count `TurnFinished` events for one session (used when several turns run
/// sequentially in the same session, where a plain predicate would re-match
/// the first turn's event).
async fn wait_for_finished_count(
    sink: &RecordingSink,
    session_id: Uuid,
    count: usize,
    timeout: Duration,
) -> Vec<AgentEvent> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let finished: Vec<AgentEvent> = sink
            .events()
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    AgentEvent::TurnFinished { session_id: id, .. } if *id == session_id
                )
            })
            .collect();
        if finished.len() >= count {
            return finished;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {count} TurnFinished events of {session_id}; have {}",
            finished.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn persisted_outputs(messages: &[crate::dto::MessageDto], name: &str) -> Vec<(String, bool)> {
    messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::ToolResult {
                name: tool,
                output,
                is_error,
                ..
            } if tool == name => Some((output.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

async fn session_text(runtime: &AppRuntime, session_id: Uuid) -> String {
    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load session");
    serde_json::to_string(&detail).expect("serialize session")
}

fn assert_no_value(label: &str, haystack: &str, value: &str) {
    assert!(!haystack.contains(value), "{label} leaked the secret value");
}

// ---------------------------------------------------------------------------
// 1. Full loopback: prompt -> save -> confirmation only -> bash injection/redaction
// ---------------------------------------------------------------------------

/// The desktop runtime registers `request_secret`, the turn blocks on it
/// without requesting another provider step, invalid answers/scope/value leave
/// the request pending, the answer command writes the typed value straight into
/// the T107 store (the user switches the requested global scope to project),
/// and the waiting tool resumes with only `{status:"set", name, scope}`. A
/// following `bash` call receives the injected secret while its output is
/// redacted to `***`; no provider request, event, tool result, persisted
/// message or IPC-shaped payload ever contains the value.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_tool_blocks_the_turn_and_saves_the_value_write_only() {
    let value = "desktop-live-secret-value-1234567890";
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_save",
            &secret_args(
                "T111_DESKTOP_TOKEN",
                Some("needed for the deploy check"),
                Some("global"),
            ),
        )),
        ScriptedTurn::new(tool_use_turn(
            "toolu_secret_bash",
            "bash",
            &json!({
                "command": secret_length_command("len", "T111_DESKTOP_TOKEN")
            }),
        )),
        ScriptedTurn::new(text_turn("Saved and injected.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_shell_allow(&fixture);
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;

    // Desktop registers the tool on the active runtime.
    let active_tools: Vec<String> = runtime.active_tool_names().await;
    assert!(
        active_tools.iter().any(|name| name == "request_secret"),
        "desktop runtime missing request_secret: {active_tools:?}"
    );
    assert!(
        active_tools.iter().any(|name| name == "question"),
        "desktop runtime keeps the question tool: {active_tools:?}"
    );

    let accepted = runtime
        .send_prompt("Use the deploy token")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;

    // The tool announced a pending request and is waiting.
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    let requested_events = wait_for_secret_requested(&secret_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(requested_events[0].id, pending[0].id);
    assert_eq!(requested_events[0].session_id, session_id);
    assert_eq!(requested_events[0].call_id, "toolu_secret_save");
    assert_eq!(requested_events[0].name, "T111_DESKTOP_TOKEN");
    assert_eq!(
        requested_events[0].reason.as_deref(),
        Some("needed for the deploy check")
    );
    assert_eq!(requested_events[0].scope, EnvSecretScope::Global);
    assert!(requested_events[0].created_at > 0);
    let requested_json = serde_json::to_value(&requested_events[0]).expect("requested json");
    assert!(
        requested_json.get("value").is_none(),
        "pending payload must not carry a value: {requested_json}"
    );

    // Still busy, only the first provider request so far, no completed tool yet.
    assert!(runtime.bootstrap().await.expect("snapshot").busy);
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        non_title_requests(&provider).len(),
        1,
        "the next provider step must wait for the user's secret"
    );
    let events = sink.events();
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::ToolCallStarted { name, .. } if name == "request_secret"
    )));
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, .. } if name == "request_secret"
        )),
        "the request_secret tool must not complete before the user saves or skips"
    );
    assert!(store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .is_empty());

    // ---- invalid answers keep the request pending and never echo a value ----
    let id = pending[0].id.to_string();
    for (value_arg, scope_arg, expected) in [
        ("", Some("project"), "must not be empty"),
        ("   ", Some("project"), "only whitespace"),
        ("has\0nul", Some("project"), "must not contain a NUL"),
        (value, Some("workspace"), "invalid secret scope"),
    ] {
        let error = runtime
            .answer_secret_request(&id, value_arg, scope_arg)
            .await
            .expect_err("invalid answer must be rejected");
        assert!(
            error.contains(expected),
            "error {error} should contain {expected}"
        );
        assert!(!error.contains("desktop-live-secret-value"), "{error}");
        assert_eq!(
            runtime.pending_secret_requests().len(),
            1,
            "invalid answer leaves the request pending for an inline retry"
        );
    }
    for (bad_id, expected) in [
        ("not-a-uuid", "invalid secret request id"),
        (Uuid::new_v4().to_string().as_str(), "no longer pending"),
    ] {
        let error = runtime
            .answer_secret_request(bad_id, value, Some("project"))
            .await
            .expect_err("bad id");
        assert!(error.contains(expected), "{error}");
    }
    assert!(secret_sink.resolved().is_empty());
    assert!(store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .is_empty());

    // ---- the user saves the typed value, switching the requested global scope
    // to project; the command returns metadata only ----
    let resolved = runtime
        .answer_secret_request(&id, value, Some("project"))
        .await
        .expect("secret saved");
    assert_eq!(resolved.id, pending[0].id);
    assert_eq!(resolved.status, SecretRequestResolution::Set);
    assert_eq!(resolved.name, "T111_DESKTOP_TOKEN");
    assert_eq!(resolved.scope, EnvSecretScope::Project);
    assert!(runtime.pending_secret_requests().is_empty());
    let resolved_events = wait_for_secret_resolved(&secret_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].status, SecretRequestResolution::Set);
    assert_eq!(resolved_events[0].scope, EnvSecretScope::Project);
    assert_no_value(
        "secret-resolved event",
        &serde_json::to_string(&resolved_events[0]).expect("json"),
        value,
    );
    assert_no_value(
        "answer result",
        &serde_json::to_string(&resolved).expect("json"),
        value,
    );
    let resolved_store = store_for(&fixture);
    assert_eq!(
        resolved_store
            .resolve(fixture.workspace_root())
            .expect("resolve")
            .get("T111_DESKTOP_TOKEN")
            .map(String::as_str),
        Some(value)
    );
    let rows = resolved_store.list(fixture.workspace_root()).expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].scope, EnvSecretScope::Project);

    // ---- the same turn resumes; the bash step receives the injected secret
    // and its output is redacted before the model sees it ----
    let bash_completed = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::ToolCallCompleted { name, .. } if name == "bash"
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .and_then(|event| match event {
        AgentEvent::ToolCallCompleted {
            output, is_error, ..
        } => Some((output, is_error)),
        _ => None,
    })
    .expect("bash tool completed");
    assert!(!bash_completed.1, "bash succeeded: {}", bash_completed.0);
    assert!(bash_completed.0.contains("***"), "{}", bash_completed.0);
    assert!(
        bash_completed.0.contains(&format!("len={}", value.len())),
        "the shell saw the injected secret: {}",
        bash_completed.0
    );
    assert_no_value("bash ToolCallCompleted output", &bash_completed.0, value);

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ),
        "turn finish: {finished:?}"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // Provider requests: confirmation only (no value), then redacted bash output.
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 3, "secret step + bash step + final step");
    let first_tools = tool_names(&requests[0]);
    assert!(
        first_tools.iter().any(|name| name == "request_secret"),
        "request_secret must be advertised: {first_tools:?}"
    );
    assert!(
        requests[1].contains("The user saved the secret `T111_DESKTOP_TOKEN`"),
        "set confirmation missing: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("project"),
        "saved scope missing: {}",
        requests[1]
    );
    assert!(
        requests[2].contains("***"),
        "redacted bash output missing: {}",
        requests[2]
    );
    assert!(
        requests[2].contains(&format!("len={}", value.len())),
        "shell length missing: {}",
        requests[2]
    );
    for request in &requests {
        assert_no_value("provider request", request, value);
    }

    // Persisted transcript: non-error set result only; bash redacted; nothing
    // in the session, the event stream or any stored metadata contains it.
    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load session");
    let secret_results = persisted_outputs(&detail.messages, "request_secret");
    assert_eq!(secret_results.len(), 1);
    let (secret_output, secret_error) = &secret_results[0];
    assert!(!*secret_error, "a saved secret result is not an error");
    assert!(
        secret_output.contains("The user saved the secret `T111_DESKTOP_TOKEN`"),
        "{secret_output}"
    );
    assert!(secret_output.contains("project"), "{secret_output}");
    assert_no_value("persisted request_secret result", secret_output, value);
    let bash_results = persisted_outputs(&detail.messages, "bash");
    assert_eq!(bash_results.len(), 1);
    assert!(!bash_results[0].1, "bash result is not an error");
    assert!(bash_results[0].0.contains("***"), "{}", bash_results[0].0);
    assert_no_value("persisted bash result", &bash_results[0].0, value);
    assert_no_value(
        "persisted session",
        &session_text(&runtime, session_id).await,
        value,
    );
    assert_no_value("event stream", &format!("{:?}", sink.events()), value);
    assert_no_value(
        "secret event stream",
        &format!("{:?}{:?}", secret_sink.requested(), secret_sink.resolved()),
        value,
    );

    // A late duplicate answer is a clean stale error and creates no new event.
    let stale = runtime
        .answer_secret_request(&id, "late-value-9999", Some("project"))
        .await
        .expect_err("stale answer");
    assert!(stale.contains("no longer pending"), "{stale}");
    assert_eq!(secret_sink.resolved().len(), 1);
    assert_eq!(
        store_for(&fixture)
            .resolve(fixture.workspace_root())
            .expect("resolve")
            .get("T111_DESKTOP_TOKEN")
            .map(String::as_str),
        Some(value),
        "a stale duplicate answer must not overwrite the saved value"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// 2. already_set: effective project/global scopes, no prompt
// ---------------------------------------------------------------------------

/// A secret that already resolves for the workspace returns
/// `{status:"already_set", name, scope}` (project override wins over global)
/// without prompting; the value is never exposed and the store is untouched.
/// A genuinely missing name still prompts and saves at the requested scope
/// when no explicit scope is passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_already_set_never_prompts_and_reports_the_effective_scope() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_already_global",
            &secret_args("T111_GLOBAL_ONLY", Some("needed"), Some("project")),
        )),
        ScriptedTurn::new(text_turn("Global fallback found.")),
        ScriptedTurn::new(request_secret_turn(
            "toolu_already_project",
            &secret_args("T111_SHARED_TOKEN", None, Some("global")),
        )),
        ScriptedTurn::new(text_turn("Project override found.")),
        ScriptedTurn::new(request_secret_turn(
            "toolu_new_secret",
            &secret_args("T111_NEW_TOKEN", Some("brand new"), Some("global")),
        )),
        ScriptedTurn::new(text_turn("New secret saved.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let global_value = "existing-global-secret-123456";
    let project_value = "existing-project-secret-654321";
    {
        let store = store_for(&fixture);
        store
            .set(
                fixture.workspace_root(),
                "T111_GLOBAL_ONLY",
                global_value,
                EnvSecretScope::Global,
            )
            .expect("seed global");
        store
            .set(
                fixture.workspace_root(),
                "T111_SHARED_TOKEN",
                "old-global-shared-secret-1111",
                EnvSecretScope::Global,
            )
            .expect("seed shared global");
        store
            .set(
                fixture.workspace_root(),
                "T111_SHARED_TOKEN",
                project_value,
                EnvSecretScope::Project,
            )
            .expect("seed shared project");
    }
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;

    // 1) Global-only secret: a project request sees the effective global value.
    let session_id = runtime
        .send_prompt("use the global token")
        .await
        .expect("send")
        .session_id;
    let finished = wait_for_finished_count(&sink, session_id, 1, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished[0],
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 2,
            ..
        }
    ));
    assert!(
        secret_sink.requested().is_empty(),
        "already-set secrets must not prompt"
    );
    assert!(runtime.pending_secret_requests().is_empty());
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert!(requests[1].contains("already set"), "{}", requests[1]);
    assert!(requests[1].contains("global"), "{}", requests[1]);
    assert!(requests[1].contains("T111_GLOBAL_ONLY"), "{}", requests[1]);
    assert_no_value("already_set provider request", &requests[1], global_value);
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // 2) Project override wins for a global request; both values stay hidden.
    runtime
        .send_prompt("use the shared token")
        .await
        .expect("send");
    let finished = wait_for_finished_count(&sink, session_id, 2, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished[1],
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 2,
                ..
            }
        ),
        "second turn completes without a prompt"
    );
    assert!(
        secret_sink.requested().is_empty(),
        "the project override must not prompt either"
    );
    wait_for_turn_requests(&provider, 4, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert!(requests[3].contains("already set"), "{}", requests[3]);
    assert!(requests[3].contains("project"), "{}", requests[3]);
    assert_no_value("shared global value", requests[3].as_str(), global_value);
    assert_no_value("shared project value", requests[3].as_str(), project_value);
    assert_eq!(
        store_for(&fixture)
            .resolve(fixture.workspace_root())
            .expect("resolve")
            .get("T111_SHARED_TOKEN")
            .map(String::as_str),
        Some(project_value),
        "already_set must not overwrite the existing value"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // 3) A genuinely missing name prompts; saving with no explicit scope keeps
    // the model-requested global scope.
    runtime
        .send_prompt("set the new token")
        .await
        .expect("send");
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    assert_eq!(pending[0].name, "T111_NEW_TOKEN");
    assert_eq!(pending[0].scope, EnvSecretScope::Global);
    let new_value = "brand-new-secret-value-778899";
    let resolved = runtime
        .answer_secret_request(&pending[0].id.to_string(), new_value, None)
        .await
        .expect("save with default requested scope");
    assert_eq!(resolved.status, SecretRequestResolution::Set);
    assert_eq!(resolved.scope, EnvSecretScope::Global);
    let finished = wait_for_finished_count(&sink, session_id, 3, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished[2],
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 2,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 6);
    assert!(requests[5].contains("The user saved the secret `T111_NEW_TOKEN`"));
    assert!(requests[5].contains("global"));
    assert_no_value("new secret provider request", &requests[5], new_value);
    let store = store_for(&fixture);
    let rows = store.list(fixture.workspace_root()).expect("list");
    assert!(rows
        .iter()
        .any(|row| row.name == "T111_NEW_TOKEN" && row.scope == EnvSecretScope::Global));
    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load session");
    let serialized = serde_json::to_string(&detail).expect("serialize");
    assert_no_value("session after already_set + set", &serialized, global_value);
    assert_no_value(
        "session after already_set + set",
        &serialized,
        project_value,
    );
    assert_no_value("session after already_set + set", &serialized, new_value);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// 3. Skip, cancel, shutdown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_skip_is_a_declined_non_error_result() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_skip",
            &secret_args("T111_SKIP_TOKEN", Some("needed for skip check"), None),
        )),
        ScriptedTurn::new(text_turn("Understood - continuing without it.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;
    let session_id = runtime
        .send_prompt("ask for the token")
        .await
        .expect("send")
        .session_id;
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    assert_eq!(pending[0].name, "T111_SKIP_TOKEN");
    assert_eq!(pending[0].scope, EnvSecretScope::Project);

    let resolved = runtime
        .skip_secret_request(&pending[0].id.to_string())
        .await
        .expect("skip");
    assert_eq!(resolved.status, SecretRequestResolution::Skipped);
    assert_eq!(resolved.name, "T111_SKIP_TOKEN");
    assert!(runtime.pending_secret_requests().is_empty());
    let resolved_events = wait_for_secret_resolved(&secret_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].status, SecretRequestResolution::Skipped);
    // Skipping twice is a clean stale error.
    let stale = runtime
        .skip_secret_request(&pending[0].id.to_string())
        .await
        .expect_err("stale skip");
    assert!(stale.contains("no longer pending"), "{stale}");
    // A malformed id is a clean error.
    let malformed = runtime
        .skip_secret_request("not-a-uuid")
        .await
        .expect_err("malformed id");
    assert!(
        malformed.contains("invalid secret request id"),
        "{malformed}"
    );

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 2,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("User declined to provide the secret"),
        "declined result missing: {}",
        requests[1]
    );
    assert!(requests[1].contains("T111_SKIP_TOKEN"));

    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load");
    let results = persisted_outputs(&detail.messages, "request_secret");
    assert_eq!(results.len(), 1);
    assert!(!results[0].1, "a skipped secret result is not an error");
    assert!(
        results[0]
            .0
            .starts_with("User declined to provide the secret"),
        "{}",
        results[0].0
    );
    assert!(!store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .contains_key("T111_SKIP_TOKEN"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Cancelling the turn (Stop / Ctrl+G path) and app shutdown both resolve a
/// waiting `request_secret` prompt as cancelled, clear the pending entry and
/// emit `secret-resolved(cancelled)`; the next prompt still runs after a cancel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_cancel_and_shutdown_clear_pending_requests() {
    // ---- cancel the displayed turn, then run the next prompt ----
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_cancel",
            &secret_args("T111_CANCEL_TOKEN", None, None),
        )),
        ScriptedTurn::new(text_turn("Next turn works.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;
    let session_id = runtime
        .send_prompt("ask for the token")
        .await
        .expect("send")
        .session_id;
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    let id = pending[0].id;
    assert!(runtime.cancel_turn().await.expect("cancel displayed turn"));
    let resolved_events = wait_for_secret_resolved(&secret_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(
        resolved_events[0].status,
        SecretRequestResolution::Cancelled
    );
    assert_eq!(resolved_events[0].id, id);
    assert!(runtime.pending_secret_requests().is_empty());
    let finished = wait_for_finished_count(&sink, session_id, 1, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished[0],
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    assert_eq!(
        non_title_requests(&provider).len(),
        1,
        "no provider step while waiting"
    );
    assert!(!store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .contains_key("T111_CANCEL_TOKEN"));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // The cancelled turn's runner is rebuilt: the next prompt still runs.
    runtime
        .send_prompt("next prompt")
        .await
        .expect("next prompt accepted");
    let finished = wait_for_finished_count(&sink, session_id, 2, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished[1],
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 1,
                ..
            }
        ),
        "next turn completes after a cancelled prompt"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("next prompt"),
        "the next prompt reached the provider: {}",
        requests[1]
    );
    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load session");
    assert!(
        serde_json::to_string(&detail)
            .expect("serialize")
            .contains("Next turn works."),
        "the next turn's answer was persisted"
    );
    runtime.shutdown().await;
    provider.shutdown().await;

    // ---- shutdown clears a pending request and rejects late answers ----
    let provider = MockProvider::start(vec![ScriptedTurn::new(request_secret_turn(
        "toolu_shutdown",
        &secret_args("T111_SHUTDOWN_TOKEN", None, None),
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, _sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;
    runtime
        .send_prompt("ask before shutdown")
        .await
        .expect("send");
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    assert!(runtime.pending_secret_requests().is_empty());
    assert!(
        secret_sink.resolved().iter().any(|resolved| {
            resolved.id == pending[0].id && resolved.status == SecretRequestResolution::Cancelled
        }),
        "shutdown must emit secret-resolved(cancelled)"
    );
    let late = runtime
        .answer_secret_request(&pending[0].id.to_string(), "late-value-0000", None)
        .await
        .expect_err("late answer after shutdown");
    assert!(
        late.contains("no longer pending") || late.contains("shut down"),
        "{late}"
    );
    let late_skip = runtime
        .skip_secret_request(&pending[0].id.to_string())
        .await
        .expect_err("late skip after shutdown");
    assert!(
        late_skip.contains("no longer pending") || late_skip.contains("shut down"),
        "{late_skip}"
    );
    assert!(!store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .contains_key("T111_SHUTDOWN_TOKEN"));
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// 4. T70 concurrent sessions
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_request_secret_prompts_are_answered_by_id_across_sessions() {
    let value_a = "concurrent-secret-A-111111111111";
    let value_b = "concurrent-secret-B-222222222222";
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_a",
            &secret_args("T111_CONCURRENT_A", Some("A needs it"), Some("project")),
        )),
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_b",
            &secret_args("T111_CONCURRENT_B", Some("B needs it"), Some("global")),
        )),
        ScriptedTurn::new(text_turn("B secret answer done.")),
        ScriptedTurn::new(text_turn("A secret answer done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("ask A for its secret")
        .await
        .expect("A accepted");
    wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;

    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime
        .send_prompt("ask B for its secret")
        .await
        .expect("B accepted while A waits on a secret prompt");
    let pending = wait_for_pending_secrets(&runtime, 2, EVENT_TIMEOUT).await;
    assert_eq!(
        pending.len(),
        2,
        "both concurrent secret prompts are pending"
    );
    let secret_a = pending
        .iter()
        .find(|request| request.session_id == session_a.id)
        .expect("A request");
    let secret_b = pending
        .iter()
        .find(|request| request.session_id == session_b.id)
        .expect("B request");
    assert_ne!(secret_a.id, secret_b.id);
    assert_eq!(secret_a.name, "T111_CONCURRENT_A");
    assert_eq!(secret_b.name, "T111_CONCURRENT_B");
    assert_eq!(secret_a.scope, EnvSecretScope::Project);
    assert_eq!(secret_b.scope, EnvSecretScope::Global);

    // Answer B first (displayed B); A's request stays pending.
    let resolved_b = runtime
        .answer_secret_request(&secret_b.id.to_string(), value_b, Some("global"))
        .await
        .expect("answer B");
    assert_eq!(resolved_b.status, SecretRequestResolution::Set);
    assert_eq!(resolved_b.scope, EnvSecretScope::Global);
    let remaining = runtime.pending_secret_requests();
    assert_eq!(remaining.len(), 1, "B's answer leaves A's request pending");
    assert_eq!(remaining[0].id, secret_a.id);
    // B's continuation reaches the provider first, keeping scripted order.
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;

    // Answer A while A is displayed.
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    let resolved_a = runtime
        .answer_secret_request(&secret_a.id.to_string(), value_a, Some("project"))
        .await
        .expect("answer A");
    assert_eq!(resolved_a.status, SecretRequestResolution::Set);
    assert_eq!(resolved_a.scope, EnvSecretScope::Project);
    assert!(runtime.pending_secret_requests().is_empty());

    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert!(
        matches!(
            finished_a,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ),
        "A finish: {finished_a:?}"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    let a_text = serde_json::to_string(&a).expect("serialize A");
    let b_text = serde_json::to_string(&b).expect("serialize B");
    assert!(a_text.contains("A secret answer done."));
    assert!(b_text.contains("B secret answer done."));
    let a_results = persisted_outputs(&a.messages, "request_secret");
    assert_eq!(a_results.len(), 1);
    assert!(a_results[0].0.contains("T111_CONCURRENT_A"));
    assert!(a_results[0].0.contains("project"));
    assert_no_value("A persisted result", &a_results[0].0, value_a);
    let b_results = persisted_outputs(&b.messages, "request_secret");
    assert_eq!(b_results.len(), 1);
    assert!(b_results[0].0.contains("T111_CONCURRENT_B"));
    assert!(b_results[0].0.contains("global"));
    assert_no_value("B persisted result", &b_results[0].0, value_b);
    assert_no_value("A session", &a_text, value_a);
    assert_no_value("B session", &b_text, value_b);
    assert_no_value("A session", &a_text, value_b);
    assert_no_value("B session", &b_text, value_a);

    let store = store_for(&fixture);
    let resolved_store = store.resolve(fixture.workspace_root()).expect("resolve");
    assert_eq!(
        resolved_store.get("T111_CONCURRENT_A").map(String::as_str),
        Some(value_a)
    );
    assert_eq!(
        resolved_store.get("T111_CONCURRENT_B").map(String::as_str),
        Some(value_b)
    );
    let rows = store.list(fixture.workspace_root()).expect("list");
    assert!(rows
        .iter()
        .any(|row| row.name == "T111_CONCURRENT_A" && row.scope == EnvSecretScope::Project));
    assert!(rows
        .iter()
        .any(|row| row.name == "T111_CONCURRENT_B" && row.scope == EnvSecretScope::Global));

    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 4, "A prompt, B prompt, B resume, A resume");
    for request in &requests {
        assert_no_value("concurrent provider request", request, value_a);
        assert_no_value("concurrent provider request", request, value_b);
    }
    assert!(
        requests[2].contains("The user saved the secret `T111_CONCURRENT_B`"),
        "B confirmation missing: {}",
        requests[2]
    );
    assert!(
        requests[3].contains("The user saved the secret `T111_CONCURRENT_A`"),
        "A confirmation missing: {}",
        requests[3]
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. Plan / Explore / custom agent policy
// ---------------------------------------------------------------------------

/// Plan and Explore are read-only, yet both advertise the read-only
/// `request_secret` tool; a pausing prompt saves into the store and the same
/// read-only turn resumes with only the set confirmation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_is_offered_and_answered_in_plan_and_explore_modes() {
    for (mode, name, label) in [
        (AgentMode::Plan, "T111_PLAN_TOKEN", "plan"),
        (AgentMode::Explore, "T111_EXPLORE_TOKEN", "explore"),
    ] {
        let value = format!("{label}-mode-secret-value-123456");
        let provider = MockProvider::start(vec![
            ScriptedTurn::new(request_secret_turn(
                &format!("toolu_secret_{label}"),
                &secret_args(name, Some("read-only mode needs it"), None),
            )),
            ScriptedTurn::new(text_turn(&format!("{label} resumed with the secret."))),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let secret_sink = Arc::new(RecordingSecretSink::default());
        let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
        let options = fixture
            .options()
            .with_mode(mode)
            .with_secret_requests(Arc::clone(&broker));
        let (runtime, sink) = start_runtime_with_options(&fixture, options).await;
        assert_eq!(runtime.bootstrap().await.expect("bootstrap").mode, mode);
        let session_id = runtime
            .send_prompt("ask me for the token")
            .await
            .expect("send")
            .session_id;
        let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
        assert_eq!(pending[0].name, name);
        let requests = non_title_requests(&provider);
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&requests[0]);
        assert!(
            tools.iter().any(|tool| tool == "request_secret"),
            "{label} mode must advertise request_secret: {tools:?}"
        );
        for forbidden in ["write", "edit", "bash"] {
            assert!(
                !tools.iter().any(|tool| tool == forbidden),
                "{label} stays read-only ({forbidden}): {tools:?}"
            );
        }
        if mode == AgentMode::Explore {
            assert!(
                !tools.iter().any(|tool| tool == "subagent"),
                "Explore never gets subagent: {tools:?}"
            );
        }
        let resolved = runtime
            .answer_secret_request(&pending[0].id.to_string(), &value, Some("project"))
            .await
            .expect("save in read-only mode");
        assert_eq!(resolved.status, SecretRequestResolution::Set);
        assert_eq!(resolved.scope, EnvSecretScope::Project);
        let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
        assert!(matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ));
        wait_until_idle(&runtime, EVENT_TIMEOUT).await;
        let requests = non_title_requests(&provider);
        assert_eq!(requests.len(), 2, "{label}: secret step + resumed step");
        assert!(
            requests[1].contains(&format!("The user saved the secret `{name}`")),
            "{label} confirmation missing: {}",
            requests[1]
        );
        assert_no_value(&format!("{label} provider request"), &requests[1], &value);
        assert_eq!(
            store_for(&fixture)
                .resolve(fixture.workspace_root())
                .expect("resolve")
                .get(name)
                .map(String::as_str),
            Some(value.as_str())
        );
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

/// A custom primary agent inherits `request_secret` unless its `tools`
/// allowlist excludes it; an allowlist that includes it keeps the prompt and
/// still resumes the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_secret_follows_custom_primary_agent_tool_policy() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("READER_WITHOUT_REQUEST_SECRET")),
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_coach",
            &secret_args("T111_COACH_TOKEN", None, None),
        )),
        ScriptedTurn::new(text_turn("COACH_WITH_REQUEST_SECRET_ANSWERED")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let agents = fixture.workspace_root().join(".opencode").join("agents");
    std::fs::create_dir_all(&agents).expect("agents dir");
    std::fs::write(
        agents.join("reader.md"),
        "---\ndescription: Read only coach\nmode: primary\ntools: read, glob\n---\nREADER PROMPT\n",
    )
    .expect("reader agent");
    std::fs::write(
        agents.join("asker.md"),
        "---\ndescription: Asking coach\nmode: primary\ntools: read, request_secret\n---\nASKER PROMPT\n",
    )
    .expect("asker agent");
    let secret_sink = Arc::new(RecordingSecretSink::default());
    let broker = Arc::new(SecretRequestBroker::new(secret_sink.clone()));
    let (runtime, sink) = start_runtime_with_secrets(&fixture, Arc::clone(&broker)).await;

    // `/agent reader`? The desktop agent picker is `set_agent`; use the public
    // API to select the custom primary agent for the next turn.
    runtime.set_agent("reader").await.expect("select reader");
    let session_id = runtime
        .send_prompt("review quietly")
        .await
        .expect("send reader")
        .session_id;
    let finished = wait_for_finished_count(&sink, session_id, 1, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished[0],
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    let tools = tool_names(&requests[0]);
    assert!(
        !tools.iter().any(|tool| tool == "request_secret"),
        "reader excludes request_secret: {tools:?}"
    );
    let detail = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load reader session");
    let texts: Vec<String> = detail
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("READER_WITHOUT_REQUEST_SECRET")),
        "reader answer missing: {texts:?}"
    );

    runtime.set_agent("asker").await.expect("select asker");
    runtime
        .send_prompt("ask for the token")
        .await
        .expect("send asker");
    let pending = wait_for_pending_secrets(&runtime, 1, EVENT_TIMEOUT).await;
    assert_eq!(pending[0].name, "T111_COACH_TOKEN");
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    let tools = tool_names(&requests[1]);
    assert!(
        tools.iter().any(|tool| tool == "request_secret"),
        "asker includes request_secret: {tools:?}"
    );
    assert!(
        !tools.iter().any(|tool| tool == "write"),
        "the allowlist still excludes write: {tools:?}"
    );
    let coach_value = "coach-secret-value-789";
    runtime
        .answer_secret_request(&pending[0].id.to_string(), coach_value, None)
        .await
        .expect("save coach secret");
    let finished = wait_for_finished_count(&sink, session_id, 2, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished[1],
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 2,
                ..
            }
        ),
        "asker turn resumes after the secret"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2].contains("The user saved the secret `T111_COACH_TOKEN`"),
        "{}",
        requests[2]
    );
    assert_no_value("coach provider request", &requests[2], coach_value);
    assert_eq!(
        store_for(&fixture)
            .resolve(fixture.workspace_root())
            .expect("resolve")
            .get("T111_COACH_TOKEN")
            .map(String::as_str),
        Some(coach_value)
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// 6. Full mock Tauri IPC round trip
// ---------------------------------------------------------------------------

/// Full JS → Tauri command → `AppRuntime` → `TauriSecretRequestSink` → Tauri
/// event round trip: `pending_secret_requests`, camelCase `secretRequestId` on
/// `answer_secret_request` / `skip_secret_request`, an invalid value as a clean
/// JS error keeping the request pending, a switched scope, stale/malformed id
/// errors, and real `secret-requested` / `secret-resolved` payloads with no
/// value field anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secret_request_ipc_commands_and_events_round_trip_through_the_mock_tauri_runtime() {
    let value = "ipc-live-secret-value-9876543210";
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_ipc",
            &secret_args(
                "T111_IPC_TOKEN",
                Some("needed for the IPC check"),
                Some("project"),
            ),
        )),
        ScriptedTurn::new(text_turn("IPC secret saved.")),
        ScriptedTurn::new(request_secret_turn(
            "toolu_secret_ipc_skip",
            &secret_args("T111_IPC_SKIP_TOKEN", None, None),
        )),
        ScriptedTurn::new(text_turn("IPC secret skipped.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let secret_sink: Arc<dyn SecretRequestEventSink> =
        Arc::new(TauriSecretRequestSink::new(app.handle().clone()));
    let broker = Arc::new(SecretRequestBroker::new(secret_sink));
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(
        fixture.options().with_secret_requests(Arc::clone(&broker)),
        event_sink,
    )
    .await;
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let captured_requested: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requested_sink = Arc::clone(&captured_requested);
    app.listen_any(SECRET_REQUESTED_EVENT, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match requested_sink.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let captured_resolved: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let resolved_sink = Arc::clone(&captured_resolved);
    app.listen_any(SECRET_RESOLVED_EVENT, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match resolved_sink.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });

    // No pending secret requests on a fresh host.
    let empty = invoke_ipc(&webview, "pending_secret_requests", json!({}))
        .expect("pending_secret_requests IPC ok");
    assert_eq!(empty, json!([]));

    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "ask me for a secret"}),
    )
    .expect("send_prompt IPC ok");
    let session_id = sent["session_id"].as_str().expect("session id").to_owned();

    // `secret-requested` reaches a real Tauri listener with the documented
    // payload (metadata only; no value field).
    let asked = wait_for_captured_event(&captured_requested, |_| true, EVENT_TIMEOUT).await;
    assert_eq!(asked["session_id"], session_id.as_str());
    assert_eq!(asked["call_id"], "toolu_secret_ipc");
    assert_eq!(asked["name"], "T111_IPC_TOKEN");
    assert_eq!(asked["reason"], "needed for the IPC check");
    assert_eq!(asked["scope"], "project");
    assert!(
        asked["created_at"].is_i64() || asked["created_at"].is_u64(),
        "created_at: {asked}"
    );
    assert!(asked["id"].is_string());
    assert!(
        asked.get("value").is_none(),
        "secret-requested must not carry a value: {asked}"
    );
    let id = asked["id"].as_str().expect("secret request id").to_owned();

    // `pending_secret_requests` returns the same payload for reload/reconnect.
    let pending = invoke_ipc(&webview, "pending_secret_requests", json!({}))
        .expect("pending_secret_requests IPC ok");
    assert_eq!(pending.as_array().map(Vec::len), Some(1));
    assert_eq!(pending[0]["id"], id.as_str());
    assert_eq!(pending[0]["name"], "T111_IPC_TOKEN");
    assert!(pending[0].get("value").is_none());

    // JS `secretRequestId` maps to Rust `secret_request_id`. An invalid value
    // is a clean JS error and leaves the request pending for an inline retry.
    let bad = invoke_ipc(
        &webview,
        "answer_secret_request",
        json!({"secretRequestId": id, "value": "", "scope": "project"}),
    )
    .expect_err("empty value is a clean IPC error");
    assert!(
        bad.as_str()
            .unwrap_or_default()
            .contains("must not be empty"),
        "{bad:?}"
    );
    let bad_scope = invoke_ipc(
        &webview,
        "answer_secret_request",
        json!({"secretRequestId": id, "value": value, "scope": "workspace"}),
    )
    .expect_err("invalid scope is a clean IPC error");
    assert!(
        bad_scope
            .as_str()
            .unwrap_or_default()
            .contains("invalid secret scope"),
        "{bad_scope:?}"
    );
    let still = invoke_ipc(&webview, "pending_secret_requests", json!({}))
        .expect("pending_secret_requests IPC ok");
    assert_eq!(still.as_array().map(Vec::len), Some(1));
    assert!(!store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .contains_key("T111_IPC_TOKEN"));

    // Save through IPC with the user-chosen global scope; the reply is the
    // resolved event payload (metadata only).
    let answered = invoke_ipc(
        &webview,
        "answer_secret_request",
        json!({"secretRequestId": id, "value": value, "scope": "global"}),
    )
    .expect("answer_secret_request IPC ok");
    assert_eq!(answered["id"], id.as_str());
    assert_eq!(answered["status"], "set");
    assert_eq!(answered["name"], "T111_IPC_TOKEN");
    assert_eq!(answered["scope"], "global");
    assert_no_value(
        "answer_secret_request IPC reply",
        &answered.to_string(),
        value,
    );
    let resolved = wait_for_captured_event(
        &captured_resolved,
        |event| event["id"] == id.as_str(),
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(resolved["status"], "set");
    assert_eq!(resolved["scope"], "global");
    assert_eq!(resolved["name"], "T111_IPC_TOKEN");
    assert_no_value("secret-resolved event", &resolved.to_string(), value);
    assert_no_value("secret-requested event", &asked.to_string(), value);
    let cleared = invoke_ipc(&webview, "pending_secret_requests", json!({}))
        .expect("pending_secret_requests IPC ok");
    assert_eq!(cleared, json!([]));
    assert_eq!(
        store_for(&fixture)
            .resolve(fixture.workspace_root())
            .expect("resolve")
            .get("T111_IPC_TOKEN")
            .map(String::as_str),
        Some(value)
    );

    // Stale and malformed ids are clean JS errors.
    let stale = invoke_ipc(
        &webview,
        "answer_secret_request",
        json!({"secretRequestId": id, "value": value, "scope": "global"}),
    )
    .expect_err("stale id");
    assert!(
        stale
            .as_str()
            .unwrap_or_default()
            .contains("no longer pending"),
        "{stale:?}"
    );
    let malformed = invoke_ipc(
        &webview,
        "skip_secret_request",
        json!({"secretRequestId": "not-a-uuid"}),
    )
    .expect_err("malformed id");
    assert!(
        malformed
            .as_str()
            .unwrap_or_default()
            .contains("invalid secret request id"),
        "{malformed:?}"
    );

    // The resumed turn reaches the model with only the confirmation; the
    // value never appears in any provider request.
    let first_session = Uuid::parse_str(&session_id).expect("session uuid");
    let finished = wait_for_finished_count(&sink, first_session, 1, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished[0],
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 2,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("The user saved the secret `T111_IPC_TOKEN`"),
        "{}",
        requests[1]
    );
    assert!(requests[1].contains("global"), "{}", requests[1]);
    assert_no_value("IPC provider request", &requests[1], value);
    assert_no_value("IPC provider request", &requests[0], value);

    // Second turn: skip through IPC (`skip_secret_request` camelCase).
    let second = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "ask for another"}),
    )
    .expect("second send_prompt IPC ok");
    assert_eq!(second["session_id"], session_id.as_str());
    let asked_two = wait_for_captured_event(
        &captured_requested,
        |event| event["call_id"] == "toolu_secret_ipc_skip",
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(asked_two["name"], "T111_IPC_SKIP_TOKEN");
    assert!(asked_two.get("reason").is_none(), "no reason: {asked_two}");
    assert_eq!(asked_two["scope"], "project");
    let second_id = asked_two["id"]
        .as_str()
        .expect("second secret request id")
        .to_owned();
    let skipped = invoke_ipc(
        &webview,
        "skip_secret_request",
        json!({"secretRequestId": second_id}),
    )
    .expect("skip_secret_request IPC ok");
    assert_eq!(skipped["id"], second_id.as_str());
    assert_eq!(skipped["status"], "skipped");
    assert_eq!(skipped["name"], "T111_IPC_SKIP_TOKEN");
    assert_eq!(skipped["scope"], "project");
    let resolved_skip = wait_for_captured_event(
        &captured_resolved,
        |event| event["id"] == second_id.as_str(),
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(resolved_skip["status"], "skipped");
    let finished = wait_for_finished_count(&sink, first_session, 2, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished[1],
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                steps: 2,
                ..
            }
        ),
        "second turn finished"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 4);
    assert!(
        requests[3].contains("User declined to provide the secret"),
        "{}",
        requests[3]
    );
    assert!(requests[3].contains("T111_IPC_SKIP_TOKEN"));
    assert!(!store_for(&fixture)
        .resolve(fixture.workspace_root())
        .expect("resolve")
        .contains_key("T111_IPC_SKIP_TOKEN"));
    assert!(runtime.pending_secret_requests().is_empty());

    // No event payload, provider request, tool result or session message carries
    // either typed value; the Tauri event payloads stayed metadata-only.
    let all_events = format!(
        "{:?}{:?}",
        captured_requested
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default(),
        captured_resolved
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    );
    assert_no_value("Tauri secret events", &all_events, value);
    assert_no_value("Tauri secret events", &all_events, "ipc-live-secret-value");
    let detail = runtime
        .load_session(&session_id)
        .await
        .expect("load IPC session");
    assert_no_value(
        "IPC session messages",
        &serde_json::to_string(&detail).expect("serialize"),
        value,
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}
