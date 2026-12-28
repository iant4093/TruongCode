//! T81: background-shell completion notices in the agent loop.
//!
//! These tests use a scripted provider, an in-memory store and a mock tool
//! that finishes a real registry entry; no OS processes, network or API keys.
//! The registry is process-global, so every test owns a fresh session id and
//! removes its entries at the end.

#[path = "agent_background/foreground_wait.rs"]
mod foreground_wait;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::agent::{
    AgentRunner, AgentRunnerConfig, AllowAllPermissionRequester, InMemoryMessageStore, MessageStore,
};
use opencode_core::background_shells::{
    BackgroundShells, ShellCompletion, ShellEntry, ShellStatus, NOTICE_OUTPUT_TAIL_BYTES,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::model::ModelSpec;
use opencode_core::permission::PermissionAction;
use opencode_core::provider::{
    CompletionRequest, Provider, ProviderError, ProviderStream, StreamChunk,
};
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn default_model() -> ModelSpec {
    ModelSpec {
        id: "test-model".to_owned(),
        provider: "mock".to_owned(),
        context_window: 200_000,
        max_input: None,
        max_output: 4096,
        supports_thinking: false,
        reasoning_efforts: None,
        retired_replacement: None,
        input_media: None,
        supports_tools: None,
        release: None,
        edit_tools: None,
        supports_caching: false,
        input_cost_per_mtok: 3.0,
        output_cost_per_mtok: 15.0,
    }
}

fn text_step(value: &str) -> Vec<StreamChunk> {
    vec![
        StreamChunk::TextDelta(value.to_owned()),
        StreamChunk::Done {
            stop_reason: "end_turn".to_owned(),
        },
    ]
}

fn tool_step(call_id: &str, name: &str, args: Value) -> Vec<StreamChunk> {
    vec![
        StreamChunk::ToolCallStart {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
        },
        StreamChunk::ToolCallArgsDelta {
            call_id: call_id.to_owned(),
            delta: args.to_string(),
        },
        StreamChunk::Done {
            stop_reason: "tool_use".to_owned(),
        },
    ]
}

type Hook = Box<dyn FnOnce() + Send>;

/// One scripted provider response with an optional hook that runs inside
/// `stream()` (after the request was recorded, before the stream is consumed).
struct Script {
    chunks: Vec<StreamChunk>,
    hook: Option<Hook>,
}

impl Script {
    fn text(value: &str) -> Self {
        Self {
            chunks: text_step(value),
            hook: None,
        }
    }

    fn chunks(chunks: Vec<StreamChunk>) -> Self {
        Self { chunks, hook: None }
    }

    fn with_hook(mut self, hook: impl FnOnce() + Send + 'static) -> Self {
        self.hook = Some(Box::new(hook));
        self
    }
}

struct ScriptedProvider {
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<CompletionRequest>>,
}

impl ScriptedProvider {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request);
        let mut script = self
            .scripts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .ok_or_else(|| {
                ProviderError::Other("scripted provider ran out of scripts".to_owned())
            })?;
        if let Some(hook) = script.hook.take() {
            hook();
        }
        let stream = futures::stream::iter(script.chunks.into_iter().map(Ok));
        Ok(Box::pin(stream))
    }
}

/// Test tool that finishes a registry entry while the turn is running (the
/// same state transition the real supervisor performs on process exit).
struct FinishShellTool {
    entry: Arc<ShellEntry>,
    output: String,
    exit_code: i32,
}

#[async_trait]
impl Tool for FinishShellTool {
    fn name(&self) -> &str {
        "finish_shell"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "finish_shell",
            "test-only: marks a background shell entry as exited",
            json!({ "type": "object", "properties": {} }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.entry.append_output(self.output.as_bytes());
        self.entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(self.exit_code),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
        Ok(ToolOutput::text("shell finished by test tool"))
    }
}

struct Harness {
    session_id: Uuid,
    workspace: PathBuf,
    provider: Arc<ScriptedProvider>,
    store: Arc<InMemoryMessageStore>,
    events: EventBus,
    receiver: broadcast::Receiver<AgentEvent>,
    runner: AgentRunner,
}

fn harness(
    scripts: Vec<Script>,
    tools: Vec<Arc<dyn Tool>>,
    max_steps_per_turn: usize,
    cancel: CancellationToken,
) -> Harness {
    let session_id = Uuid::new_v4();
    let workspace = std::env::temp_dir().join(format!("opencode-bg-test-{}", Uuid::new_v4()));
    let provider = Arc::new(ScriptedProvider::new(scripts));
    let store = Arc::new(InMemoryMessageStore::new());
    let events = EventBus::new(256);
    let receiver = events.subscribe();
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            session_id,
            Arc::clone(&provider) as Arc<dyn Provider>,
            default_model(),
            "You are a background-shell test agent.",
            Arc::clone(&store) as Arc<dyn MessageStore>,
        )
        .with_tools(tools)
        .with_workspace(workspace.clone(), workspace.clone())
        .with_max_steps_per_turn(max_steps_per_turn)
        .with_events(events.clone())
        .with_cancel(cancel)
        .with_permission_requester(Arc::new(AllowAllPermissionRequester)),
    );
    Harness {
        session_id,
        workspace,
        provider,
        store,
        events,
        receiver,
        runner,
    }
}

impl Harness {
    fn new(scripts: Vec<Script>) -> Self {
        Self::with_tools(scripts, Vec::new(), 50)
    }

    fn with_tools(
        scripts: Vec<Script>,
        tools: Vec<Arc<dyn Tool>>,
        max_steps_per_turn: usize,
    ) -> Self {
        harness(scripts, tools, max_steps_per_turn, CancellationToken::new())
    }

    fn finish_entry(&self, entry: &ShellEntry, output: &str, exit_code: i32) {
        entry.append_output(output.as_bytes());
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(exit_code),
            signal: None,
            completed_at: opencode_core::now_millis().max(entry.started_at() + 5),
        });
    }

    fn register_shell(&self, command: &str) -> Arc<ShellEntry> {
        let entry = Arc::new(ShellEntry::new(
            self.session_id,
            self.workspace.clone(),
            command,
            Some(4321),
        ));
        BackgroundShells::global()
            .register(Arc::clone(&entry))
            .expect("register shell entry");
        entry
    }

    fn drain_events(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.receiver.try_recv() {
            events.push(event);
        }
        events
    }

    async fn cleanup(&self) {
        BackgroundShells::global()
            .shutdown_session(self.session_id, Duration::from_millis(200))
            .await;
    }
}

/// Synthetic user messages carrying a background result in `request`.
fn notice_texts(request: &CompletionRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } if text.trim_start().starts_with("<background-result") => {
                Some(text.clone())
            }
            _ => None,
        })
        .collect()
}

fn user_texts(request: &CompletionRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn steer_injected(events: &[AgentEvent]) -> Vec<(Uuid, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SteerInjected {
                message_id, text, ..
            } => Some((*message_id, text.clone())),
            _ => None,
        })
        .collect()
}

fn stored_notice_messages(store: &InMemoryMessageStore, session_id: Uuid) -> Vec<Message> {
    store
        .load_messages(session_id)
        .expect("load messages")
        .into_iter()
        .filter(|message| {
            message.role == Role::User
                && message.parts.iter().any(|part| {
                    matches!(part, MessagePart::Text { text } if text.starts_with("<background-result"))
                })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Idle-session notice → next turn
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_notice_is_delivered_at_the_start_of_the_next_turn_once() {
    let mut h = Harness::new(vec![
        Script::text("answer one"),
        Script::text("answer two"),
        Script::text("answer three"),
    ]);
    let entry = h.register_shell("sleep 2; echo BGDONE");

    // Turn 1: the shell is still running, so no notice is pending.
    let outcome = h.runner.run_turn("first prompt").await.expect("turn 1");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 1);
    assert!(notice_texts(&h.provider.requests()[0]).is_empty());
    let events = h.drain_events();
    assert!(steer_injected(&events).is_empty());
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );

    // The shell exits while the session is idle.
    h.finish_entry(&entry, "BGDONE\n", 0);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1
    );

    // Turn 2: the pending notice is persisted and included in the very first
    // request of the turn, after the new user prompt.
    let outcome = h.runner.run_turn("what happened?").await.expect("turn 2");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let notices = notice_texts(&requests[1]);
    assert_eq!(notices.len(), 1, "exactly one notice in turn 2");
    let notice = &notices[0];
    assert!(notice.starts_with(&format!(
        "<background-result shell_id=\"{}\" status=\"exited\" exit_code=\"0\">",
        entry.id()
    )));
    assert!(notice.contains("sleep 2; echo BGDONE"));
    assert!(notice.contains("BGDONE"));
    assert!(notice.contains("</background-result>"));
    let users = user_texts(&requests[1]);
    let prompt_index = users
        .iter()
        .position(|text| text == "what happened?")
        .expect("new prompt is in history");
    let notice_index = users
        .iter()
        .position(|text| text.starts_with("<background-result"))
        .expect("notice is in history");
    assert!(
        notice_index > prompt_index,
        "notice is appended after the prompt at the first step boundary: {users:?}"
    );
    assert!(
        users[0] == "first prompt",
        "earlier history is preserved: {users:?}"
    );
    let events = h.drain_events();
    let injected = steer_injected(&events);
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].0, entry.notification_id());
    assert_eq!(injected[0].1, *notice);
    assert!(h
        .store
        .load_messages(h.session_id)
        .expect("stored history")
        .iter()
        .any(|message| message.id == entry.notification_id() && message.role == Role::User));

    // No duplicate: nothing pending after delivery, and turn 3 sees the
    // persisted notice exactly once from history.
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    let outcome = h.runner.run_turn("and again?").await.expect("turn 3");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 3);
    let third = &requests[2];
    assert_eq!(
        notice_texts(third).len(),
        1,
        "persisted once, not duplicated"
    );
    let stored = stored_notice_messages(&h.store, h.session_id);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, entry.notification_id());
    let events = h.drain_events();
    assert!(
        steer_injected(&events).is_empty(),
        "no second injection event for an already-delivered notice"
    );
    h.cleanup().await;
}

// ---------------------------------------------------------------------------
// Notice during a running turn → next step boundary
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_finished_during_tool_execution_is_injected_at_the_next_step_boundary() {
    let session_id = Uuid::new_v4();
    let workspace = std::env::temp_dir().join(format!("opencode-bg-tool-{}", Uuid::new_v4()));
    let entry = Arc::new(ShellEntry::new(
        session_id,
        workspace.clone(),
        "make build",
        Some(555),
    ));
    BackgroundShells::global()
        .register(Arc::clone(&entry))
        .expect("register shell");
    let tool = Arc::new(FinishShellTool {
        entry: Arc::clone(&entry),
        output: "BUILD_OK\n".to_owned(),
        exit_code: 0,
    });
    let provider = Arc::new(ScriptedProvider::new(vec![
        Script::chunks(tool_step("call-1", "finish_shell", json!({}))),
        Script::text("the build finished"),
    ]));
    let store = Arc::new(InMemoryMessageStore::new());
    let events = EventBus::new(256);
    let mut receiver = events.subscribe();
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            session_id,
            Arc::clone(&provider) as Arc<dyn Provider>,
            default_model(),
            "You are a background-shell test agent.",
            Arc::clone(&store) as Arc<dyn MessageStore>,
        )
        .with_tools(vec![tool])
        .with_workspace(workspace.clone(), workspace)
        .with_events(events)
        .with_permission_requester(Arc::new(AllowAllPermissionRequester)),
    );

    let outcome = runner.run_turn("run the build").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        notice_texts(&requests[0]).is_empty(),
        "the shell was still running during the first request"
    );
    let notices = notice_texts(&requests[1]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("exit_code=\"0\""));
    assert!(notices[0].contains("BUILD_OK"));
    assert!(notices[0].contains("make build"));
    // The tool result and the notice both reached the second request.
    assert!(requests[1].messages.iter().any(|message| {
        message.role == Role::Tool
            && message.parts.iter().any(|part| {
                matches!(part, MessagePart::ToolResult { output, .. } if output.contains("shell finished by test tool"))
            })
    }));

    let mut injected = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        if let AgentEvent::SteerInjected {
            message_id, text, ..
        } = event
        {
            injected.push((message_id, text));
        }
    }
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].0, entry.notification_id());
    assert_eq!(stored_notice_messages(&store, session_id).len(), 1);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(session_id),
        0
    );
    BackgroundShells::global()
        .shutdown_session(session_id, Duration::from_millis(200))
        .await;
}

// ---------------------------------------------------------------------------
// Notice during the final step → turn is extended once
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_finished_while_the_final_step_streams_extends_the_turn() {
    // Build the harness first, then register a shell for its session and give
    // the provider's first script a hook that finishes it while the final
    // response streams.
    let entry_holder: Arc<Mutex<Option<Arc<ShellEntry>>>> = Arc::new(Mutex::new(None));
    let holder = Arc::clone(&entry_holder);
    let mut h = Harness::new(vec![
        Script::text("started the server").with_hook(move || {
            let entry = holder
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .expect("entry registered before turn");
            entry.append_output(b"listening on :3000\n");
            entry.finish(ShellCompletion {
                status: ShellStatus::Exited,
                exit_code: Some(0),
                signal: None,
                completed_at: opencode_core::now_millis(),
            });
        }),
        Script::text("noticed the server exited"),
    ]);
    let entry = h.register_shell("python3 -m http.server 3000");
    *entry_holder
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&entry));

    let outcome = h
        .runner
        .run_turn("start the dev server")
        .await
        .expect("turn");
    assert_eq!(
        outcome.reason,
        TurnStopReason::Completed,
        "the notice keeps the turn alive for one more provider call"
    );
    assert_eq!(outcome.steps, 2, "one extra step after the notice arrived");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        notice_texts(&requests[0]).is_empty(),
        "the notice arrived after the first request was built"
    );
    let notices = notice_texts(&requests[1]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("listening on :3000"));
    assert!(notices[0].contains("exit_code=\"0\""));
    assert!(notices[0].starts_with(&format!("<background-result shell_id=\"{}\"", entry.id())));
    let events = h.drain_events();
    assert_eq!(steer_injected(&events).len(), 1);
    assert_eq!(stored_notice_messages(&h.store, h.session_id).len(), 1);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_is_left_pending_when_the_step_budget_is_spent() {
    let entry_holder: Arc<Mutex<Option<Arc<ShellEntry>>>> = Arc::new(Mutex::new(None));
    let holder = Arc::clone(&entry_holder);
    let mut h = Harness::with_tools(
        vec![
            Script::text("budget spent").with_hook(move || {
                let entry = holder
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    .expect("entry registered before turn");
                entry.append_output(b"late result\n");
                entry.finish(ShellCompletion {
                    status: ShellStatus::Exited,
                    exit_code: Some(0),
                    signal: None,
                    completed_at: opencode_core::now_millis(),
                });
            }),
            Script::text("next turn saw it"),
        ],
        Vec::new(),
        1,
    );
    let entry = h.register_shell("sleep 1; echo late result");
    *entry_holder
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&entry));

    let outcome = h.runner.run_turn("one step only").await.expect("turn 1");
    // A response with no tool calls ends the turn `Completed` even at the step
    // budget; the important part is that `steps == max_steps`, so there is no
    // provider call left for the background notice.
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 1);
    assert_eq!(h.provider.requests().len(), 1);
    // The budget was spent: the notice was NOT claimed or persisted, so the
    // result is not lost.
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1,
        "notice must stay pending for the next turn"
    );
    assert!(!entry.notice_claimed());
    assert!(stored_notice_messages(&h.store, h.session_id).is_empty());
    assert!(steer_injected(&h.drain_events()).is_empty());

    // Next turn delivers it at the first step boundary.
    let outcome = h.runner.run_turn("continue").await.expect("turn 2");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let notices = notice_texts(&requests[1]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("late result"));
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    h.cleanup().await;
}

// ---------------------------------------------------------------------------
// Inline claim (bash_wait / bash_kill) suppresses the notice
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claimed_notice_is_not_injected_and_cannot_be_claimed_twice() {
    let mut h = Harness::new(vec![Script::text("answer without a notice")]);
    let entry = h.register_shell("echo inline");
    h.finish_entry(&entry, "inline\n", 0);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1
    );
    // Simulate bash_wait / bash_kill returning the final result inline.
    assert!(entry.claim_notice());
    assert!(!entry.claim_notice(), "a notice is claimed at most once");
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    assert!(BackgroundShells::global()
        .take_pending_notices(h.session_id)
        .is_empty());

    let outcome = h.runner.run_turn("continue").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        notice_texts(&requests[0]).is_empty(),
        "a notice claimed inline must not be injected again"
    );
    assert!(steer_injected(&h.drain_events()).is_empty());
    assert!(stored_notice_messages(&h.store, h.session_id).is_empty());
    // The output itself is still readable from the buffer.
    assert_eq!(entry.output(1024).bytes, b"inline\n");
    h.cleanup().await;
}

// ---------------------------------------------------------------------------
// Cancellation preserves pending notices
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_turn_does_not_consume_pending_notices() {
    let cancel = CancellationToken::new();
    let h = harness(
        vec![Script::text("resumed and saw the notice")],
        Vec::new(),
        50,
        cancel.clone(),
    );
    let entry = h.register_shell("echo after cancel");
    h.finish_entry(&entry, "after cancel\n", 0);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1
    );

    cancel.cancel();
    let outcome = h.runner.run_turn("cancelled prompt").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert!(
        h.provider.requests().is_empty(),
        "no provider call when cancelled"
    );
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1,
        "a cancelled turn must leave the notice pending"
    );
    assert!(stored_notice_messages(&h.store, h.session_id).is_empty());

    // A fresh runner (fresh cancellation token) on the same session/store
    // delivers the still-pending notice on the next turn.
    let provider = Arc::new(ScriptedProvider::new(vec![Script::text(
        "resumed and saw the notice",
    )]));
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            h.session_id,
            Arc::clone(&provider) as Arc<dyn Provider>,
            default_model(),
            "You are a background-shell test agent.",
            Arc::clone(&h.store) as Arc<dyn MessageStore>,
        )
        .with_workspace(h.workspace.clone(), h.workspace.clone())
        .with_events(h.events.clone())
        .with_permission_requester(Arc::new(AllowAllPermissionRequester)),
    );
    let outcome = runner.run_turn("resume").await.expect("resumed turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let notices = notice_texts(&requests[0]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("after cancel"));
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    h.cleanup().await;
}

// ---------------------------------------------------------------------------
// Multiple notices + bounded tail
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multiple_notices_are_delivered_oldest_first_with_bounded_tails() {
    let mut h = Harness::new(vec![Script::text("saw both notices")]);
    let first = h.register_shell("run first");
    let second = h.register_shell("run second");
    // Finish `first` first and `second` after a pause so ordering by completion
    // time is deterministic (the registry sorts oldest completion first).
    h.finish_entry(&first, "first output\n", 0);
    tokio::time::sleep(Duration::from_millis(10)).await;
    h.finish_entry(&second, "second output\n", 2);
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        2
    );

    let outcome = h
        .runner
        .run_turn("what happened to the shells?")
        .await
        .expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    let notices = notice_texts(&requests[0]);
    assert_eq!(notices.len(), 2, "both notices delivered in one boundary");
    assert!(
        notices[0].contains("first output") && notices[0].contains("exit_code=\"0\""),
        "oldest completion first: {notices:?}"
    );
    assert!(
        notices[1].contains("second output") && notices[1].contains("exit_code=\"2\""),
        "newer completion second: {notices:?}"
    );
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    let events = h.drain_events();
    let injected = steer_injected(&events);
    assert_eq!(injected.len(), 2);
    assert_eq!(injected[0].0, first.notification_id());
    assert_eq!(injected[1].0, second.notification_id());
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notice_output_tail_is_bounded_for_a_huge_shell_output() {
    let h = Harness::new(vec![Script::text("saw big output notice")]);
    let entry = h.register_shell("generate lots of output");
    for index in 0..5000 {
        entry.append_output(format!("line-{index:04}-abcdefghij\n").as_bytes());
    }
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: entry.started_at() + 10,
    });
    let outcome = h.runner.run_turn("summarize").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    let notices = notice_texts(&requests[0]);
    assert_eq!(notices.len(), 1);
    let notice = &notices[0];
    assert!(
        notice.len() < NOTICE_OUTPUT_TAIL_BYTES + 2_000,
        "notice must stay bounded: {}",
        notice.len()
    );
    assert!(notice.contains("line-4999-abcdefghij"));
    assert!(!notice.contains("line-0000-abcdefghij"));
    assert!(notice.contains("use bash_output to read more"));
    assert!(notice.contains("truncated") || notice.contains("last "));
    h.cleanup().await;
}

// ---------------------------------------------------------------------------
// T90: background-resume turns (no new user prompt; deliver pending notices)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_resume_turn_delivers_pending_notices_without_a_new_user_prompt() {
    let mut h = Harness::new(vec![
        Script::text("started the shell"),
        Script::text("the background shell printed RESUME_DONE"),
    ]);
    let first = h
        .runner
        .run_turn("start a slow shell")
        .await
        .expect("turn 1");
    assert_eq!(first.reason, TurnStopReason::Completed);
    let _ = h.drain_events();

    let entry = h.register_shell("sleep 1; echo RESUME_DONE");
    entry.append_output(b"RESUME_DONE\n");
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: entry.started_at() + 9,
    });

    // The resume turn is started without any prompt text.
    let outcome = h
        .runner
        .run_background_resume_turn()
        .await
        .expect("resume turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 1, "one provider step answers the notice");
    assert_eq!(
        outcome.final_text.as_deref(),
        Some("the background shell printed RESUME_DONE")
    );

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "one request per turn");
    let resume_request = &requests[1];
    let notices = notice_texts(resume_request);
    assert_eq!(
        notices.len(),
        1,
        "the pending notice is in the resume request"
    );
    assert!(notices[0].contains("RESUME_DONE"));
    assert!(notices[0].contains("exit_code=\"0\""));
    assert_eq!(
        user_texts(resume_request),
        vec!["start a slow shell".to_owned(), notices[0].clone()],
        "no empty user prompt is persisted; the only new user message is the synthetic notice"
    );
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0,
        "the notice was claimed exactly once"
    );

    // Persisted history: original prompt, assistant 1, synthetic notice,
    // assistant 2 — no extra empty user message.
    let messages = h.store.load_messages(h.session_id).expect("load messages");
    assert_eq!(messages.len(), 4, "messages: {messages:?}");
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(messages[2].role, Role::User);
    assert_eq!(messages[2].id, entry.notification_id());
    assert_eq!(messages[3].role, Role::Assistant);

    let events = h.drain_events();
    let injected = steer_injected(&events);
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].0, entry.notification_id());
    assert!(injected[0].1.contains("RESUME_DONE"));
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished {
                steps: 1,
                reason: TurnStopReason::Completed,
                ..
            }
        )),
        "a normal turn_finished is emitted: {events:?}"
    );
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_resume_turn_for_multiple_notices_is_one_turn_oldest_first() {
    let mut h = Harness::new(vec![Script::text("both shells finished")]);
    let first = h.register_shell("echo first");
    let second = h.register_shell("echo second");
    // Complete in reverse spawn order to prove ordering is by completion time.
    second.append_output(b"second output\n");
    second.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(2),
        signal: None,
        completed_at: 2_000,
    });
    first.append_output(b"first output\n");
    first.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: 1_000,
    });

    let outcome = h
        .runner
        .run_background_resume_turn()
        .await
        .expect("resume turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 1, "both notices fit one provider step");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 1, "one auto-resume turn, not one per shell");
    let notices = notice_texts(&requests[0]);
    assert_eq!(notices.len(), 2);
    assert!(
        notices[0].contains("first output"),
        "oldest completion first"
    );
    assert!(notices[1].contains("second output"));
    let events = h.drain_events();
    let injected = steer_injected(&events);
    assert_eq!(injected[0].0, first.notification_id());
    assert_eq!(injected[1].0, second.notification_id());
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        0
    );
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_resume_turn_without_claimable_notices_makes_no_provider_call() {
    let mut h = Harness::new(vec![Script::text("must not be requested")]);

    // Nothing pending at all.
    let outcome = h
        .runner
        .run_background_resume_turn()
        .await
        .expect("no-op resume");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 0);
    assert!(outcome.final_text.is_none());
    assert!(
        h.provider.requests().is_empty(),
        "no provider call without a notice"
    );
    assert!(h
        .store
        .load_messages(h.session_id)
        .expect("load")
        .is_empty());

    // A finished shell whose notice was already claimed inline (bash_wait /
    // bash_kill semantics): the resume turn must not answer the old prompt.
    let entry = h.register_shell("echo claimed inline");
    h.finish_entry(&entry, "claimed inline\n", 0);
    assert!(entry.claim_notice(), "inline claim");
    let outcome = h
        .runner
        .run_background_resume_turn()
        .await
        .expect("claimed resume is a no-op");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 0);
    assert!(
        h.provider.requests().is_empty(),
        "a claimed notice must not trigger a provider call"
    );
    let events = h.drain_events();
    assert!(steer_injected(&events).is_empty());
    assert!(events.iter().all(|event| !matches!(
        event,
        AgentEvent::Error { .. } | AgentEvent::StepFinished { .. }
    )));
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_background_resume_turn_preserves_pending_notices() {
    let cancel = CancellationToken::new();
    let h = harness(
        vec![Script::text("must not be requested")],
        vec![],
        50,
        cancel.clone(),
    );
    let entry = h.register_shell("sleep 1; echo KEEP_ME");
    h.finish_entry(&entry, "KEEP_ME\n", 0);
    cancel.cancel();

    let outcome = h
        .runner
        .run_background_resume_turn()
        .await
        .expect("cancelled resume");
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_eq!(outcome.steps, 0);
    assert!(
        h.provider.requests().is_empty(),
        "a cancelled resume turn makes no provider call"
    );
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session_id),
        1,
        "a pre-cancelled resume turn never claims the pending notice"
    );
    assert!(h
        .store
        .load_messages(h.session_id)
        .expect("load")
        .is_empty());

    // The notice is still available to the next user turn.
    let plain = Harness::new(vec![Script::text("saw KEEP_ME")]);
    let entry = plain.register_shell("sleep 1; echo KEEP_ME");
    plain.finish_entry(&entry, "KEEP_ME\n", 0);
    let outcome = plain
        .runner
        .run_background_resume_turn()
        .await
        .expect("resume after cancellation in a fresh harness");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 1);
    assert_eq!(
        notice_texts(&plain.provider.requests()[0]).len(),
        1,
        "the preserved pending notice is delivered by a later resume turn"
    );
    plain.cleanup().await;
    h.cleanup().await;
}
