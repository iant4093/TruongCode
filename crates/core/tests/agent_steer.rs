//! T55: mid-turn steering (`AgentRunner::steer`) — step-boundary injection,
//! persistence, FIFO order, cancellation, budgets and race behaviour.
//!
//! Everything runs in-process against a scripted provider, an in-memory store
//! and a gated mock tool; no network and no API keys.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::agent::{
    AgentError, AgentRunner, AgentRunnerConfig, AllowAllPermissionRequester, InMemoryMessageStore,
    MessageStore, NoopFileTracker, NoopSnapshotManager, SteerError, MAX_PENDING_STEERS,
    MAX_STEER_PROMPT_LENGTH,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::model::ModelSpec;
use opencode_core::provider::{
    CompletionRequest, Provider, ProviderError, ProviderStream, StreamChunk,
};
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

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

fn text(value: &str) -> StreamChunk {
    StreamChunk::TextDelta(value.to_owned())
}

fn call_start(call_id: &str, name: &str) -> StreamChunk {
    StreamChunk::ToolCallStart {
        call_id: call_id.to_owned(),
        name: name.to_owned(),
    }
}

fn call_args(call_id: &str, delta: &str) -> StreamChunk {
    StreamChunk::ToolCallArgsDelta {
        call_id: call_id.to_owned(),
        delta: delta.to_owned(),
    }
}

fn done() -> StreamChunk {
    StreamChunk::Done {
        stop_reason: "end_turn".to_owned(),
    }
}

fn text_step(value: &str) -> Vec<StreamChunk> {
    vec![text(value), done()]
}

fn tool_step(call_id: &str, name: &str, args: Value) -> Vec<StreamChunk> {
    vec![
        call_start(call_id, name),
        call_args(call_id, &args.to_string()),
        done(),
    ]
}

// ---------------------------------------------------------------------------
// Scripted provider with an optional mid-stream pause
// ---------------------------------------------------------------------------

/// One provider response: the chunks to yield plus an optional pause.
///
/// When `pause` is set, the stream yields chunks until `pause_at` chunks remain,
/// notifies `entered`, waits for `release`, then yields the rest. This lets a
/// test submit a steer while the final step is still streaming.
struct Script {
    chunks: Vec<StreamChunk>,
    pause: Option<Pause>,
}

struct Pause {
    pause_at: usize,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Script {
    fn chunks(chunks: Vec<StreamChunk>) -> Self {
        Self {
            chunks,
            pause: None,
        }
    }

    fn paused(chunks: Vec<StreamChunk>, pause_at: usize) -> (Self, Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        (
            Self {
                chunks,
                pause: Some(Pause {
                    pause_at,
                    entered: Arc::clone(&entered),
                    release: Arc::clone(&release),
                }),
            },
            entered,
            release,
        )
    }
}

struct GatedStream {
    chunks: VecDeque<Result<StreamChunk, ProviderError>>,
    pause_at: Option<usize>,
    entered: Option<Arc<Notify>>,
    release: Option<Arc<Notify>>,
    wait: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl GatedStream {
    fn new(script: Script) -> Self {
        Self {
            chunks: script.chunks.into_iter().map(Ok).collect(),
            pause_at: script.pause.as_ref().map(|pause| pause.pause_at),
            entered: script
                .pause
                .as_ref()
                .map(|pause| Arc::clone(&pause.entered)),
            release: script
                .pause
                .as_ref()
                .map(|pause| Arc::clone(&pause.release)),
            wait: None,
        }
    }
}

impl Stream for GatedStream {
    type Item = Result<StreamChunk, ProviderError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(wait) = self.wait.as_mut() {
                match wait.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(()) => self.wait = None,
                }
            }
            if self.pause_at == Some(self.chunks.len()) && self.pause_at.is_some() {
                self.pause_at = None;
                if let Some(entered) = self.entered.take() {
                    entered.notify_one();
                }
                if let Some(release) = self.release.take() {
                    self.wait = Some(Box::pin(async move {
                        release.notified().await;
                    }));
                }
                continue;
            }
            return match self.chunks.pop_front() {
                Some(chunk) => Poll::Ready(Some(chunk)),
                None => Poll::Ready(None),
            };
        }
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
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.requests.lock().expect("requests lock").push(request);
        let script = self
            .scripts
            .lock()
            .expect("scripts lock")
            .pop_front()
            .ok_or_else(|| {
                ProviderError::Other("scripted provider ran out of scripts".to_owned())
            })?;
        let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
            Box::pin(GatedStream::new(script));
        Ok(stream)
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

/// Tool that signals `entered` when execution starts and waits for `release`
/// before returning. Steering while it runs exercises the
/// "after tool results" step boundary.
struct GateTool {
    name: &'static str,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for GateTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "gated mock tool", json!({ "type": "object" }))
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn permission_action(&self) -> Option<opencode_core::permission::PermissionAction> {
        None
    }

    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        self.release.notified().await;
        Ok(ToolOutput::text("tool done"))
    }
}

fn gate_tool(name: &'static str) -> (Arc<dyn Tool>, Arc<Notify>, Arc<Notify>) {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let tool = Arc::new(GateTool {
        name,
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        calls: Arc::new(AtomicUsize::new(0)),
    });
    (tool, entered, release)
}

// ---------------------------------------------------------------------------
// Store that blocks the first `load_messages` until released
// ---------------------------------------------------------------------------

/// Wraps an in-memory store and blocks the first `load_messages` call on a
/// condition variable so a test can submit a steer after the turn has begun
/// but before its first provider request is built.
type LoadGate = Arc<(Mutex<bool>, Condvar)>;

struct BlockingLoadStore {
    inner: InMemoryMessageStore,
    entered: Arc<Notify>,
    gate: LoadGate,
    blocked: AtomicBool,
}

impl BlockingLoadStore {
    fn new() -> (Arc<Self>, Arc<Notify>, LoadGate) {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        (
            Arc::new(Self {
                inner: InMemoryMessageStore::new(),
                entered: Arc::clone(&entered),
                gate: Arc::clone(&gate),
                blocked: AtomicBool::new(false),
            }),
            entered,
            gate,
        )
    }
}

impl MessageStore for BlockingLoadStore {
    fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, AgentError> {
        if !self.blocked.swap(true, Ordering::SeqCst) {
            self.entered.notify_one();
            let (lock, condvar) = &*self.gate;
            let mut open = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while !*open {
                open = condvar
                    .wait(open)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
        self.inner.load_messages(session_id)
    }

    fn save_message(&self, message: &Message) -> Result<(), AgentError> {
        self.inner.save_message(message)
    }

    fn session_title(&self, session_id: Uuid) -> Result<Option<String>, AgentError> {
        self.inner.session_title(session_id)
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    provider: Arc<ScriptedProvider>,
    store: Arc<dyn MessageStore>,
    receiver: broadcast::Receiver<AgentEvent>,
    cancel: CancellationToken,
    session_id: Uuid,
    runner: Arc<AgentRunner>,
    collected: Vec<AgentEvent>,
}

struct Options {
    scripts: Vec<Script>,
    tools: Vec<Arc<dyn Tool>>,
    max_steps_per_turn: usize,
    store: Option<Arc<dyn MessageStore>>,
}

impl Options {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts,
            tools: Vec::new(),
            max_steps_per_turn: 50,
            store: None,
        }
    }
}

fn harness(options: Options) -> Harness {
    let root = std::env::temp_dir().join(format!("opencode-steer-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("create temp root");
    let provider = Arc::new(ScriptedProvider::new(options.scripts));
    let store: Arc<dyn MessageStore> = options
        .store
        .unwrap_or_else(|| Arc::new(InMemoryMessageStore::new()));
    let events = EventBus::new(1024);
    let receiver = events.subscribe();
    let cancel = CancellationToken::new();
    let session_id = Uuid::new_v4();
    let config = AgentRunnerConfig {
        session_id,
        provider: Arc::clone(&provider) as Arc<dyn Provider>,
        model: default_model(),
        system_prompt: "You are a test agent.".to_owned(),
        tools: options.tools,
        workspace_root: root.clone(),
        working_dir: root,
        mode: opencode_core::mode::AgentMode::Build,
        max_steps_per_turn: options.max_steps_per_turn,
        events,
        cancel: cancel.clone(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: Arc::new(AllowAllPermissionRequester),
        store: Arc::clone(&store),
        temperature: None,
        reasoning_effort: None,
        tool_output_dir: None,
        compaction_threshold: 0.8,
        auto_compaction: opencode_core::agent::AutoCompaction::default(),
        title_timeout: Duration::from_millis(50),
        title_model: None,
        subagent: None,
        general_subagent: None,
        custom_subagents: Vec::new(),
        subagent_tool_enabled: true,
    };
    Harness {
        provider,
        store,
        receiver,
        cancel,
        session_id,
        runner: Arc::new(AgentRunner::new(config)),
        collected: Vec::new(),
    }
}

impl Harness {
    fn messages(&self) -> Vec<Message> {
        self.store
            .load_messages(self.session_id)
            .expect("load messages from store")
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            self.collected.push(event);
        }
    }

    fn events(&self) -> &[AgentEvent] {
        &self.collected
    }

    /// Run a turn on a spawned task so the test can steer while it is busy.
    fn spawn_turn(
        &self,
        prompt: &str,
    ) -> tokio::task::JoinHandle<Result<opencode_core::agent::TurnOutcome, AgentError>> {
        let runner = Arc::clone(&self.runner);
        let prompt = prompt.to_owned();
        tokio::spawn(async move { runner.run_turn(&prompt).await })
    }
}

/// Text parts of a message joined; empty when it has none.
fn message_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Concise role/text sequence of a slice of messages for order assertions.
fn role_text(messages: &[Message]) -> Vec<(Role, String)> {
    messages
        .iter()
        .map(|message| (message.role, message_text(message)))
        .collect()
}

fn assert_tool_calls_paired(messages: &[Message]) {
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        for part in &message.parts {
            match part {
                MessagePart::ToolCall { call_id, .. } => open.push(call_id.clone()),
                MessagePart::ToolResult { call_id, .. } => {
                    let position = open
                        .iter()
                        .position(|id| id == call_id)
                        .unwrap_or_else(|| panic!("result for unknown call `{call_id}`"));
                    open.remove(position);
                }
                _ => {}
            }
        }
    }
    assert!(open.is_empty(), "unpaired tool calls: {open:?}");
}

fn event_index(events: &[AgentEvent], predicate: impl Fn(&AgentEvent) -> bool) -> Option<usize> {
    events.iter().position(predicate)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_after_tool_results_reaches_next_request_and_persists_in_order() {
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            Script::chunks(text_step("STEER_OK")),
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");

    // Wait until the tool is executing, then steer while the turn is busy.
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");
    let receipt = h
        .runner
        .steer("  After the tool finishes, reply with exactly STEER_OK  ")
        .expect("steer accepted while the tool runs");
    assert_eq!(receipt.session_id, h.session_id);
    assert_eq!(h.runner.pending_steers(), 1, "steer waits for the boundary");

    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn succeeds");
    h.drain_events();

    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2, "tool step + steered continuation step");
    assert_eq!(outcome.final_text.as_deref(), Some("STEER_OK"));

    // The second provider request contains the steer as a normal user message
    // after the tool result, with the tool call/result pairing intact.
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let second = &requests[1];
    let roles: Vec<Role> = second.messages.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    let injected = second.messages.last().expect("steer message present");
    assert_eq!(injected.id, receipt.message_id);
    assert_eq!(
        message_text(injected),
        "After the tool finishes, reply with exactly STEER_OK"
    );
    assert_eq!(
        second.system_prompt, requests[0].system_prompt,
        "the steer never touches the system prompt"
    );
    assert_tool_calls_paired(&second.messages);

    // Events: the steer is announced after the tool completed and before the
    // continuation streams its text.
    let events = h.events();
    let tool_completed = event_index(events, |event| {
        matches!(event, AgentEvent::ToolCallCompleted { .. })
    })
    .expect("tool_call_completed recorded");
    let steer_injected = event_index(events, |event| {
        matches!(
            event,
            AgentEvent::SteerInjected { session_id, message_id, text }
                if *session_id == h.session_id
                    && *message_id == receipt.message_id
                    && text == "After the tool finishes, reply with exactly STEER_OK"
        )
    })
    .expect("steer_injected recorded with the receipt id");
    let continuation = event_index(
        events,
        |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "STEER_OK"),
    )
    .expect("steered continuation text streamed");
    assert!(tool_completed < steer_injected);
    assert!(steer_injected < continuation);
    let steer_events = events
        .iter()
        .filter(|event| matches!(event, AgentEvent::SteerInjected { .. }))
        .count();
    assert_eq!(steer_events, 1, "a steer is injected exactly once");

    // Persisted history order: prompt, tool call, tool result, steer, answer.
    let stored = h.messages();
    let roles: Vec<Role> = stored.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        vec![
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::User,
            Role::Assistant
        ]
    );
    assert_eq!(
        message_text(&stored[3]),
        "After the tool finishes, reply with exactly STEER_OK"
    );
    assert_eq!(stored[3].id, receipt.message_id);
    assert!(stored[3].created_at > 0);
    assert_tool_calls_paired(&stored);

    // A reload returns the same ordered history: nothing is duplicated.
    let reloaded = h.messages();
    assert_eq!(role_text(&stored), role_text(&reloaded));
    assert_eq!(h.runner.pending_steers(), 0);

    // Once the turn is over the channel is closed: a late steer is refused
    // cleanly and never persisted.
    let late = h.runner.steer("too late").expect_err("idle steer refused");
    assert_eq!(late, SteerError::NotRunning);
    assert_eq!(late.to_string(), "No turn is running.");
    assert_eq!(h.messages().len(), stored.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multiple_steers_are_injected_fifo_in_one_batch() {
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            Script::chunks(text_step("both seen")),
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");

    let first = h.runner.steer("first steer").expect("first accepted");
    let second = h.runner.steer("second steer").expect("second accepted");
    assert_ne!(first.message_id, second.message_id);
    assert_eq!(h.runner.pending_steers(), 2);

    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn succeeds");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2, "two steers are batched into one step");

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "no extra provider call per steer");
    let tail = &requests[1].messages[requests[1].messages.len() - 2..];
    assert_eq!(tail[0].role, Role::User);
    assert_eq!(tail[1].role, Role::User);
    assert_eq!(message_text(&tail[0]), "first steer");
    assert_eq!(message_text(&tail[1]), "second steer");
    assert_eq!(tail[0].id, first.message_id);
    assert_eq!(tail[1].id, second.message_id);

    let injected: Vec<(Uuid, String)> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SteerInjected {
                message_id, text, ..
            } => Some((*message_id, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        injected,
        vec![
            (first.message_id, "first steer".to_owned()),
            (second.message_id, "second steer".to_owned()),
        ]
    );

    let stored = h.messages();
    let user_texts: Vec<String> = stored
        .iter()
        .filter(|message| message.role == Role::User)
        .map(message_text)
        .collect();
    assert_eq!(
        user_texts,
        vec!["run the gated tool", "first steer", "second steer"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_during_a_final_no_tool_step_continues_the_turn() {
    // Step 1 streams text and then pauses before `Done` (no tool calls). The
    // steer accepted while it streams must keep the turn alive for step 2, so
    // the final answer can incorporate it.
    let (script, entered, release) = Script::paused(text_step("draft answer"), 1);
    let mut h = harness(Options::new(vec![
        script,
        Script::chunks(text_step("STEER_OK")),
    ]));
    let handle = h.spawn_turn("answer first");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("first step paused before Done");

    let receipt = h.runner.steer("revise the answer").expect("steer accepted");
    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn succeeds");
    h.drain_events();

    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        outcome.steps, 2,
        "a steer after a no-tool step adds one step"
    );
    assert_eq!(outcome.final_text.as_deref(), Some("STEER_OK"));

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let roles: Vec<Role> = requests[1].messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![Role::User, Role::Assistant, Role::User],
        "the steer follows the prior assistant answer"
    );
    assert_eq!(
        message_text(requests[1].messages.last().expect("steer")),
        "revise the answer"
    );

    let events = h.events();
    let steer_at = event_index(events, |event| {
        matches!(event, AgentEvent::SteerInjected { message_id, .. } if *message_id == receipt.message_id)
    })
    .expect("steer_injected recorded");
    let first_step_at = event_index(events, |event| {
        matches!(event, AgentEvent::StepFinished { step: 1, .. })
    })
    .expect("step 1 finished");
    let second_step_at = event_index(events, |event| {
        matches!(event, AgentEvent::StepFinished { step: 2, .. })
    })
    .expect("step 2 finished");
    assert!(
        first_step_at < steer_at,
        "steer injected after step 1 finished"
    );
    assert!(steer_at < second_step_at);

    let stored = h.messages();
    assert_eq!(
        role_text(&stored),
        vec![
            (Role::User, "answer first".to_owned()),
            (Role::Assistant, "draft answer".to_owned()),
            (Role::User, "revise the answer".to_owned()),
            (Role::Assistant, "STEER_OK".to_owned()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_after_the_turn_finished_is_refused_without_persisting() {
    let mut h = harness(Options::new(vec![Script::chunks(text_step("done"))]));
    let outcome = h.runner.run_turn("hello").await.expect("turn completes");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let before = h.messages();
    let error = h
        .runner
        .steer("late steer")
        .expect_err("idle steer refused");
    assert_eq!(error, SteerError::NotRunning);
    assert_eq!(error.to_string(), "No turn is running.");
    assert_eq!(h.runner.pending_steers(), 0);
    assert_eq!(h.messages(), before, "a refused steer persists nothing");
    assert!(
        !h.events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })),
        "no steer_injected event for a refused steer"
    );

    // Also refused before any turn ever ran.
    let fresh = harness(Options::new(Vec::new()));
    assert_eq!(
        fresh.runner.steer("hello").expect_err("idle"),
        SteerError::NotRunning
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_validates_empty_length_and_pending_cap() {
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            Script::chunks(text_step("all seen")),
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");

    assert_eq!(
        h.runner.steer("   \n\t ").expect_err("whitespace-only"),
        SteerError::Empty
    );
    let long = "x".repeat(MAX_STEER_PROMPT_LENGTH + 1);
    assert_eq!(
        h.runner.steer(&long).expect_err("over the cap"),
        SteerError::TooLong
    );
    // Exactly at the cap is accepted; the stored text is trimmed.
    let at_cap = "y".repeat(MAX_STEER_PROMPT_LENGTH);
    let receipt = h.runner.steer(&at_cap).expect("at the length cap");
    assert_eq!(h.runner.pending_steers(), 1);
    // Fill the pending queue to the cap.
    for index in 1..MAX_PENDING_STEERS {
        h.runner
            .steer(&format!("queued {index}"))
            .expect("within pending cap");
    }
    assert_eq!(h.runner.pending_steers(), MAX_PENDING_STEERS);
    let too_many = h.runner.steer("one too many").expect_err("pending cap");
    assert_eq!(too_many, SteerError::TooMany);
    assert!(
        too_many.to_string().contains("Too many steers"),
        "{too_many}"
    );
    assert_eq!(h.runner.pending_steers(), MAX_PENDING_STEERS);

    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn succeeds");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    let stored = h.messages();
    let user_texts: Vec<String> = stored
        .iter()
        .filter(|message| message.role == Role::User)
        .map(message_text)
        .collect();
    assert_eq!(user_texts.len(), 1 + MAX_PENDING_STEERS);
    assert_eq!(user_texts[0], "run the gated tool");
    assert_eq!(user_texts[1], at_cap);
    assert_eq!(user_texts[2], "queued 1");
    let persisted_cap = stored
        .iter()
        .find(|message| message.role == Role::User && message_text(message) == at_cap)
        .expect("at-cap steer persisted");
    assert_eq!(persisted_cap.id, receipt.message_id);
    assert_eq!(h.runner.pending_steers(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_clears_pending_steers_and_drops_them_from_history() {
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            Script::chunks(text_step("never")),
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");

    let receipt = h
        .runner
        .steer("pending before stop")
        .expect("steer accepted");
    assert_eq!(h.runner.pending_steers(), 1);

    h.runner.cancel();
    assert!(!h.runner.withdraw_pending_steer(receipt));
    release.notify_one();
    let outcome = handle
        .await
        .expect("turn task")
        .expect("cancelled turn is Ok");
    h.drain_events();

    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_eq!(h.runner.pending_steers(), 0, "Stop clears pending steers");
    assert!(
        !h.events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })),
        "an un-injected steer is never announced"
    );
    let stored = h.messages();
    assert!(
        !stored.iter().any(|message| message.id == receipt.message_id
            || message_text(message) == "pending before stop"),
        "an un-injected steer is never persisted"
    );
    // The next turn (fresh cancellation token) is not contaminated.
    let runner = {
        let mut config = h.runner.config().clone();
        let cancel = CancellationToken::new();
        config.cancel = cancel.clone();
        h.cancel = cancel;
        Arc::new(AgentRunner::new(config))
    };
    assert_eq!(runner.pending_steers(), 0);
    let outcome = runner.run_turn("next turn").await.expect("next turn runs");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steers_do_not_extend_the_step_budget() {
    // max_steps = 1: the only step is the tool call. While it runs no provider
    // call remains, so a steer is refused instead of being accepted and lost.
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![Script::chunks(tool_step("call-1", "gate", json!({})))],
        tools: vec![tool],
        max_steps_per_turn: 1,
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");

    let refused = h
        .runner
        .steer("no budget left")
        .expect_err("the sole provider call is already in flight");
    assert_eq!(refused, SteerError::NoStepsRemaining);
    assert!(refused.to_string().contains("No steps remain"), "{refused}");
    assert_eq!(h.runner.pending_steers(), 0);

    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn ends");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::MaxSteps);
    assert_eq!(outcome.steps, 1);
    assert_eq!(h.provider.requests().len(), 1, "no extra provider call");
    let stored = h.messages();
    assert_eq!(
        role_text(&stored),
        vec![
            (Role::User, "run the gated tool".to_owned()),
            (Role::Assistant, String::new()),
            (Role::Tool, String::new()),
        ]
    );

    // max_steps = 2: a steer accepted during step 1 is carried by step 2, and
    // the turn still ends at the budget (never beyond it).
    let (tool, entered, release) = gate_tool("gate");
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            Script::chunks(text_step("steered answer")),
        ],
        tools: vec![tool],
        max_steps_per_turn: 2,
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("run the gated tool");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("gate tool started");
    h.runner
        .steer("still within budget")
        .expect("steer accepted");
    release.notify_one();
    let outcome = handle.await.expect("turn task").expect("turn ends");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2, "the steer consumed the second step");
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(
        h.messages()
            .iter()
            .filter(|message| message.role == Role::User)
            .count(),
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_accepted_before_the_first_step_is_injected_before_the_first_request() {
    let (store, entered, gate) = BlockingLoadStore::new();
    let mut h = harness(Options {
        scripts: vec![Script::chunks(text_step("first answer"))],
        store: Some(Arc::clone(&store) as Arc<dyn MessageStore>),
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("original prompt");
    // The turn has begun (channel open) and is blocked loading history, before
    // any provider request exists.
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("load_messages reached");
    let receipt = h
        .runner
        .steer("early steer")
        .expect("accepted before step 1");
    {
        let (lock, condvar) = &*gate;
        let mut open = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *open = true;
        condvar.notify_all();
    }
    let outcome = handle.await.expect("turn task").expect("turn succeeds");
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        outcome.steps, 1,
        "the early steer rides the first provider call"
    );

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 1);
    let roles: Vec<Role> = requests[0].messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, vec![Role::User, Role::User]);
    assert_eq!(message_text(&requests[0].messages[1]), "early steer");
    assert_eq!(requests[0].messages[1].id, receipt.message_id);
    let stored = h.messages();
    assert_eq!(
        role_text(&stored),
        vec![
            (Role::User, "original prompt".to_owned()),
            (Role::User, "early steer".to_owned()),
            (Role::Assistant, "first answer".to_owned()),
        ]
    );
    let events = h.events();
    let steer_at = event_index(events, |event| {
        matches!(event, AgentEvent::SteerInjected { message_id, .. } if *message_id == receipt.message_id)
    })
    .expect("steer_injected recorded");
    let delta_at = event_index(
        events,
        |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "first answer"),
    )
    .expect("answer streamed");
    assert!(
        steer_at < delta_at,
        "steer is persisted before the first answer streams"
    );
}

#[tokio::test]
async fn steering_interrupts_passive_shell_wait_and_keeps_the_tool_pair() {
    let (tool, entered, _release) = gate_tool("bash_wait");
    let h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("wait-1", "bash_wait", json!({"shell_id":"any"}))),
            Script::chunks(text_step("new plan")),
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("wait");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let receipt = h.runner.steer("change direction").unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let messages = &requests[1].messages;
    assert_tool_calls_paired(messages);
    assert!(
        matches!(&messages[2].parts[0],MessagePart::ToolResult{output,is_error:false,..} if output.contains("Wait interrupted"))
    );
    assert_eq!(messages[3].id, receipt.message_id);
    assert_eq!(message_text(&messages[3]), "change direction");
}

#[tokio::test]
async fn withdrawal_from_a_clone_preserves_other_receipts_and_restores_queue_space() {
    let (tool, entered, release) = gate_tool("gate");
    let (finish, claimed, answer) = Script::paused(text_step("done"), 1);
    let mut h = harness(Options {
        scripts: vec![
            Script::chunks(tool_step("call-1", "gate", json!({}))),
            finish,
        ],
        tools: vec![tool],
        ..Options::new(Vec::new())
    });
    let handle = h.spawn_turn("original");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let peer = (*h.runner).clone();
    let mut receipts: Vec<_> = (0..MAX_PENDING_STEERS)
        .map(|_| h.runner.steer("same words").unwrap())
        .collect();
    assert_eq!(peer.steer("extra"), Err(SteerError::TooMany));
    let discard = receipts.remove(1);
    let mut foreign = discard;
    foreign.session_id = Uuid::new_v4();
    assert!(!peer.withdraw_pending_steer(foreign));
    let mut unknown = discard;
    unknown.message_id = Uuid::new_v4();
    assert!(!peer.withdraw_pending_steer(unknown));
    let other = AgentRunner::new(h.runner.config().clone());
    assert!(!other.withdraw_pending_steer(discard));
    assert_eq!(peer.pending_steers(), MAX_PENDING_STEERS);

    assert!(peer.withdraw_pending_steer(discard));
    assert!(!h.runner.withdraw_pending_steer(discard));
    assert_eq!(h.runner.pending_steers(), MAX_PENDING_STEERS - 1);
    receipts.push(h.runner.steer("replacement").unwrap());
    let expected: Vec<_> = receipts.iter().map(|r| r.message_id).collect();
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), claimed.notified())
        .await
        .unwrap();
    assert_eq!(h.runner.pending_steers(), 0);
    for receipt in &receipts {
        assert!(!h.runner.withdraw_pending_steer(*receipt));
    }
    answer.notify_one();
    let outcome = handle.await.unwrap().unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert!(!peer.withdraw_pending_steer(receipts[0]));
    h.drain_events();
    let events: Vec<_> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SteerInjected { message_id, .. } => Some(*message_id),
            _ => None,
        })
        .collect();
    assert_eq!(events, expected);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let stored = h.messages();
    for messages in [&stored, &requests[1].messages] {
        let ids: Vec<_> = messages
            .iter()
            .filter(|message| message.role == Role::User)
            .skip(1)
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, expected);
        assert!(messages.iter().all(|m| m.id != discard.message_id));
    }
    assert_tool_calls_paired(&stored);
}

#[tokio::test]
async fn withdrawn_final_prompt_never_surfaces_or_spends_a_step_even_across_turns() {
    let (first, entered1, release1) = Script::paused(text_step("first"), 1);
    let (second, entered2, release2) = Script::paused(text_step("second"), 1);
    let mut h = harness(Options::new(vec![first, second]));
    let mut stale = None;
    for (number, entered, release) in [(1, entered1, release1), (2, entered2, release2)] {
        let handle = h.spawn_turn("original");
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let current = h.runner.steer("private withdrawn prompt").unwrap();
        if let Some(old) = stale {
            assert!(!h.runner.withdraw_pending_steer(old));
            assert_eq!(h.runner.pending_steers(), 1);
        }
        assert!(h.runner.withdraw_pending_steer(current));
        assert_eq!(h.runner.pending_steers(), 0);
        stale = Some(current);
        release.notify_one();
        let outcome = handle.await.unwrap().unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 1);
        assert!(!h.runner.withdraw_pending_steer(current));
        assert_eq!(h.provider.requests().len(), number);
        assert_eq!(h.messages().len(), number * 2);
        h.drain_events();
        assert!(!h
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })));
        assert!(h
            .messages()
            .iter()
            .chain(h.provider.requests().iter().flat_map(|r| &r.messages))
            .all(|m| m.id != current.message_id
                && !message_text(m).contains("private withdrawn prompt")));
    }
}

#[tokio::test]
async fn cancelled_channel_refuses_withdrawal_before_the_turn_guard_runs() {
    let (step, entered, release) = Script::paused(text_step("unseen"), 1);
    let mut h = harness(Options::new(vec![step]));
    let turn = h.spawn_turn("original");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let receipt = h.runner.steer("pending").unwrap();
    // This runtime has one thread. The turn cannot drop its queue guard
    // until we yield, so the refusal must come from the cancelled token.
    h.cancel.cancel();
    assert_eq!(h.runner.pending_steers(), 1);
    assert!(!h.runner.withdraw_pending_steer(receipt));
    assert_eq!(h.runner.pending_steers(), 1);
    release.notify_one();
    assert_eq!(
        turn.await.unwrap().unwrap().reason,
        TurnStopReason::Cancelled
    );
    assert_eq!(h.runner.pending_steers(), 0);
    assert!(h.messages().iter().all(|m| m.id != receipt.message_id));
    h.drain_events();
    assert!(!h
        .events()
        .iter()
        .any(|event| matches!(event, AgentEvent::SteerInjected { .. })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_resume_only_spends_a_step_for_input_claimed_at_its_first_boundary() {
    for withdraw in [true, false] {
        let (store, entered, gate) = BlockingLoadStore::new();
        let mut h = harness(Options {
            store: Some(store),
            ..Options::new(vec![Script::chunks(text_step("answer"))])
        });
        let prior = Message::text(h.session_id, Role::User, "already answered", 1);
        h.store.save_message(&prior).unwrap();
        h.store
            .save_message(&Message::text(
                h.session_id,
                Role::Assistant,
                "old answer",
                2,
            ))
            .unwrap();
        let runner = h.runner.clone();
        let turn = tokio::spawn(async move { runner.run_background_resume_turn().await });
        let blocked = tokio::time::timeout(Duration::from_secs(5), entered.notified()).await;
        let accepted = h.runner.steer("fresh request");
        let removed = withdraw
            && accepted
                .as_ref()
                .is_ok_and(|receipt| h.runner.withdraw_pending_steer(*receipt));
        // Release the blocking store before assertions, even on a regression.
        let (mutex, condvar) = &*gate;
        *mutex.lock().unwrap() = true;
        condvar.notify_all();
        blocked.unwrap();
        let receipt = accepted.unwrap();
        assert_eq!(removed, withdraw);
        let outcome = turn.await.unwrap().unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        h.drain_events();
        let requests = h.provider.requests();
        let events: Vec<_> = h
            .events()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SteerInjected { message_id, .. } => Some(*message_id),
                _ => None,
            })
            .collect();
        let saved = h.messages();
        assert_eq!(saved[0].id, prior.id);
        if withdraw {
            assert!(requests.is_empty() && events.is_empty());
            assert_eq!(outcome.steps, 0);
            assert_eq!(saved.len(), 2);
        } else {
            assert_eq!(requests.len(), 1);
            assert_eq!(outcome.steps, 1);
            assert_eq!(events, [receipt.message_id]);
            assert_eq!(requests[0].messages.last().unwrap().id, receipt.message_id);
            assert_eq!(saved.len(), 4);
            assert_eq!(saved[2].id, receipt.message_id);
        }
        assert!(!h.runner.withdraw_pending_steer(receipt));
    }
}
