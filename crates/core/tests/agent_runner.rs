//! Integration tests for the T1.D1 `AgentRunner` loop.
//!
//! Everything runs in-process against a scripted mock provider, mock tools, an
//! in-memory `MessageStore`, no-op tracker/snapshots, a recording permission
//! requester and a real `EventBus`. No network, no API keys, and every temp
//! directory is private to one test and removed on drop.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, Barrier, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::agent::{
    AgentError, AgentRunner, AgentRunnerConfig, AllowAllPermissionRequester, AutoCompaction,
    CompactionBudget, CompactionBuffer, ImageAttachment, InMemoryMessageStore, MessageStore,
    NoopFileTracker, NoopSnapshotManager, SubagentConfig, TurnOutcome,
    DEFAULT_COMPACTION_THRESHOLD, DEFAULT_MAX_STEPS_PER_TURN, DEFAULT_TITLE_TIMEOUT,
    MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::file_tracker::FileTracker;
use opencode_core::message::{Message, MessagePart, Role, TokenUsage, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::normalize_path;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::provider::{
    CompletionRequest, Provider, ProviderError, ProviderStream, ReasoningEffort, StreamChunk,
};
use opencode_core::snapshot::SnapshotManager;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

// ---------------------------------------------------------------------------
// Temp directory helper (no extra dev-dependency required)
// ---------------------------------------------------------------------------

/// Self-cleaning temp directory so every test owns its workspace and spillover
/// root and nothing leaks between tests.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("opencode-agent-{label}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------
// Scripted provider
// ---------------------------------------------------------------------------

/// One scripted provider response.
enum Script {
    /// Yield these stream items in order, then end the stream.
    Items(Vec<Result<StreamChunk, ProviderError>>),
    /// Yield these chunks, then stay pending forever (used for cancellation).
    Stall(Vec<StreamChunk>),
    /// Fail before a stream is opened (`Provider::stream` returns `Err`).
    LaunchError(ProviderError),
    /// Stay pending forever inside `Provider::stream` (slow connection phase).
    PendingLaunch,
}

impl Script {
    fn ok(chunks: Vec<StreamChunk>) -> Self {
        Script::Items(chunks.into_iter().map(Ok).collect())
    }

    fn stall(chunks: Vec<StreamChunk>) -> Self {
        Script::Stall(chunks)
    }

    fn launch_error(error: ProviderError) -> Self {
        Script::LaunchError(error)
    }
}

struct ScriptedProvider {
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<CompletionRequest>>,
    fast_requests: AtomicUsize,
    direct_pricing: AtomicBool,
    observe_retry: AtomicBool,
}

impl ScriptedProvider {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
            fast_requests: AtomicUsize::new(0),
            direct_pricing: AtomicBool::new(false),
            observe_retry: AtomicBool::new(false),
        }
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn remaining_scripts(&self) -> usize {
        self.scripts.lock().expect("scripts lock").len()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn supports_tool_documents(&self, model: &str) -> bool {
        model == "native-tool-pdf-test"
    }

    fn tool_recording_input(&self, model: &str) -> Option<opencode_core::RecordingInput> {
        (model == "native-tool-pdf-test").then_some(opencode_core::RecordingInput::AudioVideo)
    }

    async fn stream_observed(
        &self,
        request: CompletionRequest,
        fast: bool,
        observer: opencode_core::provider::RetryObserver,
    ) -> Result<ProviderStream, ProviderError> {
        if self.observe_retry.load(Ordering::SeqCst) {
            observer(1, Duration::from_millis(250), Some(429));
            observer(2, Duration::from_millis(500), None);
        }
        if fast {
            self.stream_fast(request).await
        } else {
            self.stream(request).await
        }
    }

    fn uses_direct_pricing(&self, _provider: &str) -> bool {
        self.direct_pricing.load(Ordering::SeqCst)
    }

    fn supports_fast_mode(&self, model: &str) -> bool {
        model == "gpt-6.2-sol"
    }

    async fn stream_fast(
        &self,
        request: CompletionRequest,
    ) -> Result<ProviderStream, ProviderError> {
        self.fast_requests.fetch_add(1, Ordering::SeqCst);
        self.stream(request).await
    }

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
        match script {
            Script::Items(items) => {
                let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
                    Box::pin(futures::stream::iter(items));
                Ok(stream)
            }
            Script::Stall(chunks) => {
                let stream =
                    futures::stream::iter(chunks.into_iter().map(Ok::<StreamChunk, ProviderError>))
                        .chain(futures::stream::pending::<Result<StreamChunk, ProviderError>>());
                let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
                    Box::pin(stream);
                Ok(stream)
            }
            Script::LaunchError(error) => Err(error),
            Script::PendingLaunch => {
                futures::future::pending::<Result<ProviderStream, ProviderError>>().await
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Chunk constructors
// ---------------------------------------------------------------------------

fn text(value: &str) -> StreamChunk {
    StreamChunk::TextDelta(value.to_owned())
}

fn reasoning(value: &str) -> StreamChunk {
    StreamChunk::ReasoningDelta(value.to_owned())
}

fn signature(value: &str) -> StreamChunk {
    StreamChunk::ReasoningSignature(value.to_owned())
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

fn usage(input_tokens: u32, output_tokens: u32) -> StreamChunk {
    StreamChunk::Usage(TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    })
}

fn usage_full(
    input_tokens: u32,
    output_tokens: u32,
    cache_read_tokens: u32,
    cache_write_tokens: u32,
) -> StreamChunk {
    StreamChunk::Usage(TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
    })
}

fn done() -> StreamChunk {
    StreamChunk::Done {
        stop_reason: "end_turn".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Mock tools
// ---------------------------------------------------------------------------

/// A simple tool that records its arguments and returns a fixed `ToolOutput`.
struct MockTool {
    name: &'static str,
    read_only: bool,
    paths: Vec<PathBuf>,
    output: ToolOutput,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for MockTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "mock tool", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        // Match the built-in resource reader when replaying tool attachments.
        (self.name == "read_mcp_resource").then_some(PermissionAction::Read)
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        self.paths.clone()
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        Ok(self.output.clone())
    }
}

fn mock_tool_with_output(
    name: &'static str,
    read_only: bool,
    paths: Vec<PathBuf>,
    output: ToolOutput,
) -> (Arc<dyn Tool>, Arc<Mutex<Vec<Value>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let tool: Arc<dyn Tool> = Arc::new(MockTool {
        name,
        read_only,
        paths,
        output,
        calls: Arc::clone(&calls),
    });
    (tool, calls)
}

fn mock_read_tool(name: &'static str, output: &str) -> (Arc<dyn Tool>, Arc<Mutex<Vec<Value>>>) {
    mock_tool_with_output(name, true, Vec::new(), ToolOutput::text(output))
}

/// A tool whose `execute` always fails with `error`.
struct FailingTool {
    name: &'static str,
    error: ToolError,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for FailingTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "failing mock tool", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        Err(self.error.clone())
    }
}

fn mock_failing_tool(name: &'static str, error: ToolError) -> Arc<dyn Tool> {
    Arc::new(FailingTool {
        name,
        error,
        calls: Arc::new(Mutex::new(Vec::new())),
    })
}

/// Read-only or mutating tool that waits on a shared barrier inside `execute`.
struct BarrierTool {
    name: &'static str,
    read_only: bool,
    paths: Vec<PathBuf>,
    barrier: Arc<Barrier>,
    output: String,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for BarrierTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "barrier mock tool", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        self.paths.clone()
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        self.barrier.wait().await;
        Ok(ToolOutput::text(self.output.clone()))
    }
}

/// Records overlap of concurrent tool executions.
#[derive(Default)]
struct ConcurrencyRecorder {
    active: AtomicUsize,
    max_active: AtomicUsize,
    entries: Mutex<Vec<String>>,
}

impl ConcurrencyRecorder {
    fn enter(&self, name: &str) {
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(now, Ordering::SeqCst);
        self.entries
            .lock()
            .expect("entries lock")
            .push(name.to_owned());
    }

    fn leave(&self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }

    fn max_active(&self) -> usize {
        self.max_active.load(Ordering::SeqCst)
    }

    fn entries(&self) -> Vec<String> {
        self.entries.lock().expect("entries lock").clone()
    }
}

/// Mutating tool that records overlap and holds for `hold` inside `execute`.
struct SerializedTool {
    name: &'static str,
    paths: Vec<PathBuf>,
    hold: Duration,
    recorder: Arc<ConcurrencyRecorder>,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for SerializedTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name,
            "serialized mock tool",
            json!({ "type": "object" }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        self.paths.clone()
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        self.recorder.enter(self.name);
        tokio::time::sleep(self.hold).await;
        self.recorder.leave();
        Ok(ToolOutput::text(format!("{} done", self.name)))
    }
}

/// Mutating tool that waits for cancellation and returns `ToolError::Cancelled`.
struct AwaitCancelTool {
    name: &'static str,
    paths: Vec<PathBuf>,
    started: Arc<Notify>,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for AwaitCancelTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name,
            "cancel-aware mock tool",
            json!({ "type": "object" }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        self.paths.clone()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        self.started.notify_one();
        ctx.cancel.cancelled().await;
        Err(ToolError::Cancelled)
    }
}

/// Snapshot of the `ToolContext` a probe tool saw.
#[derive(Debug, Clone, PartialEq)]
struct ContextSnapshot {
    session_id: Uuid,
    message_id: Uuid,
    call_id: String,
    workspace_root: PathBuf,
    working_dir: PathBuf,
    agent_mode: AgentMode,
    cancelled: bool,
    permission: Result<(), String>,
}

/// Read-only tool that inspects and records its `ToolContext`, optionally
/// asking for `read` permission on `probe.txt` first.
struct ContextProbeTool {
    name: &'static str,
    snapshots: Arc<Mutex<Vec<ContextSnapshot>>>,
    ctx_token: Arc<Mutex<Option<CancellationToken>>>,
}

#[async_trait]
impl Tool for ContextProbeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "context probe tool", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let permission = ctx
            .check_permission(PermissionAction::Read, "probe.txt")
            .await;
        *self.ctx_token.lock().expect("ctx token lock") = Some(ctx.cancel.clone());
        self.snapshots
            .lock()
            .expect("snapshots lock")
            .push(ContextSnapshot {
                session_id: ctx.session_id,
                message_id: ctx.message_id,
                call_id: ctx.call_id.clone(),
                workspace_root: ctx.workspace_root.clone(),
                working_dir: ctx.working_dir.clone(),
                agent_mode: ctx.agent_mode,
                cancelled: ctx.cancel.is_cancelled(),
                permission: permission
                    .as_ref()
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
            });
        permission?;
        Ok(ToolOutput::text("probed"))
    }
}

/// Tool whose definition name disagrees with `Tool::name()`.
struct MismatchedDefinitionTool;

#[async_trait]
impl Tool for MismatchedDefinitionTool {
    fn name(&self) -> &str {
        "good_name"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "other_name",
            "mismatched definition",
            json!({ "type": "object" }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::text("never"))
    }
}

/// Permission requester that records every request and returns a fixed answer.
struct RecordingRequester {
    requests: Mutex<Vec<PermissionRequest>>,
    decision: PermissionDecision,
}

#[async_trait]
impl PermissionRequester for RecordingRequester {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests.lock().expect("requests lock").push(request);
        Ok(self.decision)
    }
}

/// Message store whose load and/or save always fail with a typed error.
struct FailingStore {
    fail_load: bool,
    fail_save: bool,
}

impl MessageStore for FailingStore {
    fn load_messages(&self, _session_id: Uuid) -> Result<Vec<Message>, AgentError> {
        if self.fail_load {
            Err(AgentError::Storage("load failed".to_owned()))
        } else {
            Ok(Vec::new())
        }
    }

    fn save_message(&self, _message: &Message) -> Result<(), AgentError> {
        if self.fail_save {
            Err(AgentError::Storage("save failed".to_owned()))
        } else {
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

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

fn model_with(supports_caching: bool, supports_thinking: bool) -> ModelSpec {
    ModelSpec {
        supports_caching,
        supports_thinking,
        ..default_model()
    }
}

struct Options {
    scripts: Vec<Script>,
    model: ModelSpec,
    tools: Vec<Arc<dyn Tool>>,
    max_steps_per_turn: usize,
    temperature: Option<f32>,
    reasoning_effort: Option<ReasoningEffort>,
    mode: AgentMode,
    system_prompt: String,
    permission_requester: Option<Arc<dyn PermissionRequester>>,
    store: Option<Arc<dyn MessageStore>>,
    tool_output_dir: Option<PathBuf>,
}

impl Options {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts,
            model: default_model(),
            tools: Vec::new(),
            max_steps_per_turn: DEFAULT_MAX_STEPS_PER_TURN,
            temperature: None,
            reasoning_effort: None,
            mode: AgentMode::Build,
            system_prompt: "You are a test agent.".to_owned(),
            permission_requester: None,
            store: None,
            tool_output_dir: None,
        }
    }

    fn with_model(mut self, model: ModelSpec) -> Self {
        self.model = model;
        self
    }

    fn with_tools(mut self, tools: Vec<Arc<dyn Tool>>) -> Self {
        self.tools = tools;
        self
    }

    fn with_max_steps(mut self, max_steps_per_turn: usize) -> Self {
        self.max_steps_per_turn = max_steps_per_turn;
        self
    }

    fn with_temperature(mut self, temperature: Option<f32>) -> Self {
        self.temperature = temperature;
        self
    }

    fn with_reasoning_effort(mut self, reasoning_effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    fn with_system_prompt(mut self, system_prompt: &str) -> Self {
        self.system_prompt = system_prompt.to_owned();
        self
    }

    fn with_permission_requester(mut self, requester: Arc<dyn PermissionRequester>) -> Self {
        self.permission_requester = Some(requester);
        self
    }

    fn with_store(mut self, store: Arc<dyn MessageStore>) -> Self {
        self.store = Some(store);
        self
    }

    fn with_tool_output_dir(mut self, dir: PathBuf) -> Self {
        self.tool_output_dir = Some(dir);
        self
    }
}

struct Harness {
    provider: Arc<ScriptedProvider>,
    store: Arc<dyn MessageStore>,
    receiver: broadcast::Receiver<AgentEvent>,
    cancel: CancellationToken,
    session_id: Uuid,
    workspace: PathBuf,
    output_dir: PathBuf,
    _temp: TempDir,
    runner: AgentRunner,
    collected: Vec<AgentEvent>,
}

impl Harness {
    fn events(&self) -> &[AgentEvent] {
        &self.collected
    }

    fn messages(&self) -> Vec<Message> {
        self.store
            .load_messages(self.session_id)
            .expect("load messages from store")
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.provider.requests()
    }

    fn seed(&self, messages: &[Message]) {
        for message in messages {
            self.store
                .save_message(message)
                .expect("seed message into store");
        }
    }

    async fn run(&mut self, prompt: &str) -> Result<TurnOutcome, AgentError> {
        let outcome = self.runner.run_turn(prompt).await;
        self.drain_events();
        outcome
    }

    async fn run_with_images(
        &mut self,
        prompt: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<TurnOutcome, AgentError> {
        let outcome = self.runner.run_turn_with_images(prompt, images).await;
        self.drain_events();
        outcome
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            self.collected.push(event);
        }
    }

    async fn wait_for<F>(&mut self, predicate: F) -> AgentEvent
    where
        F: Fn(&AgentEvent) -> bool,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let event = tokio::time::timeout(remaining, self.receiver.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event bus closed unexpectedly");
            let matched = predicate(&event);
            self.collected.push(event.clone());
            if matched {
                return event;
            }
        }
    }

    /// Simulate the CLI starting a new turn after cancellation: same session,
    /// store, provider, tools and event bus, but a fresh cancellation token
    /// (a `CancellationToken` stays cancelled once fired, so the next turn
    /// needs a new one).
    fn reset_cancel(&mut self) {
        let mut config = self.runner.config().clone();
        let cancel = CancellationToken::new();
        config.cancel = cancel.clone();
        self.cancel = cancel;
        self.runner = AgentRunner::new(config);
    }
}

fn harness(options: Options) -> Harness {
    let Options {
        scripts,
        model,
        tools,
        max_steps_per_turn,
        temperature,
        reasoning_effort,
        mode,
        system_prompt,
        permission_requester,
        store,
        tool_output_dir,
    } = options;

    let temp = TempDir::new("runner");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("create workspace dir");
    let output_dir = tool_output_dir.unwrap_or_else(|| temp.path().join("outputs"));

    let provider = Arc::new(ScriptedProvider::new(scripts));
    let store: Arc<dyn MessageStore> =
        store.unwrap_or_else(|| Arc::new(InMemoryMessageStore::new()));
    let events = EventBus::new(1024);
    let receiver = events.subscribe();
    let cancel = CancellationToken::new();
    let session_id = Uuid::new_v4();
    let permission_requester: Arc<dyn PermissionRequester> =
        permission_requester.unwrap_or_else(|| Arc::new(AllowAllPermissionRequester));

    let config = AgentRunnerConfig {
        session_id,
        provider: Arc::clone(&provider) as Arc<dyn Provider>,
        model,
        system_prompt,
        tools,
        workspace_root: workspace.clone(),
        working_dir: workspace.clone(),
        mode,
        max_steps_per_turn,
        events: events.clone(),
        cancel: cancel.clone(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester,
        store: Arc::clone(&store),
        temperature,
        reasoning_effort,
        tool_output_dir: Some(output_dir.clone()),
        compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
        auto_compaction: AutoCompaction::default(),
        title_timeout: DEFAULT_TITLE_TIMEOUT,
        title_model: None,
        subagent: None,
        general_subagent: None,
        custom_subagents: Vec::new(),
        subagent_tool_enabled: true,
    };
    let runner = AgentRunner::new(config);

    Harness {
        provider,
        store,
        receiver,
        cancel,
        session_id,
        workspace,
        output_dir,
        _temp: temp,
        runner,
        collected: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Event / message inspection helpers
// ---------------------------------------------------------------------------

fn event_tag(event: &AgentEvent) -> &'static str {
    match event {
        AgentEvent::SessionCreated { .. } => "session_created",
        AgentEvent::SessionHandoff { .. } => "session_handoff",
        AgentEvent::ExternalPrompt { .. } => "external_prompt",
        AgentEvent::SessionUpdated { .. } => "session_updated",
        AgentEvent::TextDelta { .. } => "text_delta",
        AgentEvent::ReasoningDelta { .. } => "reasoning_delta",
        AgentEvent::ToolInputProgress { .. } => "tool_input_progress",
        AgentEvent::ToolCallStarted { .. } => "tool_call_started",
        AgentEvent::ToolCallProgress { .. } => "tool_call_progress",
        AgentEvent::ToolCallCompleted { .. } => "tool_call_completed",
        AgentEvent::PermissionRequested { .. } => "permission_requested",
        AgentEvent::PermissionResolved { .. } => "permission_resolved",
        AgentEvent::DiagnosticsUpdated { .. } => "diagnostics_updated",
        AgentEvent::ContextCompacted { .. } => "context_compacted",
        AgentEvent::TodoListUpdated { .. } => "todo_list_updated",
        AgentEvent::SteerInjected { .. } => "steer_injected",
        AgentEvent::ProviderRetry { .. } => "provider_retry",
        AgentEvent::ContextEstimated { .. } => "context_estimated",
        AgentEvent::StepFinished { .. } => "step_finished",
        AgentEvent::BackgroundWait { .. } => "background_wait",
        AgentEvent::TurnFinished { .. } => "turn_finished",
        AgentEvent::Error { .. } => "error",
    }
}

fn event_tags(events: &[AgentEvent]) -> Vec<&'static str> {
    events.iter().map(event_tag).collect()
}

fn text_deltas(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.clone()),
            _ => None,
        })
        .collect()
}

fn reasoning_deltas(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ReasoningDelta { delta, .. } => Some(delta.clone()),
            _ => None,
        })
        .collect()
}

fn tool_started(events: &[AgentEvent]) -> Vec<(String, String, Value)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
                ..
            } => Some((call_id.clone(), name.clone(), arguments.clone())),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct CompletedView {
    session_id: Uuid,
    message_id: Uuid,
    call_id: String,
    name: String,
    output: String,
    is_error: bool,
    cancelled: bool,
    truncated: bool,
    diff: Option<String>,
}

fn tool_completed(events: &[AgentEvent]) -> Vec<CompletedView> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                session_id,
                message_id,
                call_id,
                name,
                output,
                is_error,
                cancelled,
                truncated,
                diff,
                ..
            } => Some(CompletedView {
                session_id: *session_id,
                message_id: *message_id,
                call_id: call_id.clone(),
                name: name.clone(),
                output: output.clone(),
                is_error: *is_error,
                cancelled: *cancelled,
                truncated: *truncated,
                diff: diff.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct StepView {
    session_id: Uuid,
    message_id: Uuid,
    step: u32,
    model_id: String,
    usage: TokenUsage,
    cost_usd: f64,
}

fn step_finished(events: &[AgentEvent]) -> Vec<StepView> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished {
                session_id,
                message_id,
                step,
                model_id,
                usage,
                cost_usd,
            } => Some(StepView {
                session_id: *session_id,
                message_id: *message_id,
                step: *step,
                model_id: model_id.clone(),
                usage: *usage,
                cost_usd: *cost_usd,
            }),
            _ => None,
        })
        .collect()
}

fn turn_finished(events: &[AgentEvent]) -> Vec<(u32, TurnStopReason)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect()
}

fn errors(events: &[AgentEvent]) -> Vec<(Option<Uuid>, String, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Error {
                session_id,
                message,
                fatal,
            } => Some((*session_id, message.clone(), *fatal)),
            _ => None,
        })
        .collect()
}

/// Assert exactly one `TurnFinished` with the expected steps/reason, emitted as
/// the final event of the sequence.
fn assert_single_turn_finished(events: &[AgentEvent], steps: u32, reason: TurnStopReason) {
    assert_eq!(
        turn_finished(events),
        vec![(steps, reason)],
        "exactly one TurnFinished with the expected reason"
    );
    let last = events.last().expect("at least one event");
    assert_eq!(
        event_tag(last),
        "turn_finished",
        "TurnFinished must be the last event"
    );
}

/// Assert that every assistant `ToolCall` is followed by exactly one matching
/// `ToolResult` in the next `Role::Tool` message and that no orphaned tool
/// result message exists.
fn assert_tool_calls_paired(messages: &[Message]) {
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        if message.role == Role::Tool {
            panic!("orphaned Tool message at index {index}: no preceding tool calls");
        }
        let call_ids: Vec<&str> = if message.role == Role::Assistant {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::ToolCall { call_id, .. } => Some(call_id.as_str()),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        index += 1;
        if call_ids.is_empty() {
            continue;
        }
        let mut result_ids: Vec<&str> = Vec::new();
        while index < messages.len() && messages[index].role == Role::Tool {
            for part in &messages[index].parts {
                if let MessagePart::ToolResult { call_id, .. } = part {
                    result_ids.push(call_id.as_str());
                }
            }
            index += 1;
        }
        assert_eq!(
            call_ids, result_ids,
            "tool calls must be followed by one matching ToolResult each, in order"
        );
    }
}

fn text_of(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn tool_result_of(message: &Message) -> (&str, &str, &str, bool, bool) {
    let part = message
        .parts
        .iter()
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error,
                truncated,
                ..
            } => Some((
                call_id.as_str(),
                name.as_str(),
                output.as_str(),
                *is_error,
                *truncated,
            )),
            _ => None,
        })
        .unwrap_or_else(|| panic!("message has no ToolResult part: {message:?}"));
    part
}

fn assert_cost(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-12,
        "cost {actual} != expected {expected}"
    );
}

fn assert_no_spillover_files(harness: &Harness) {
    assert!(
        !harness.output_dir.exists(),
        "small outputs must not create the spillover directory"
    );
}

// ---------------------------------------------------------------------------
// 1. Text-only turn
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fast_mode_is_per_turn_and_actual_downgrades_determine_estimated_cost() {
    use opencode_core::ServiceTier::{Fast, Standard};
    let mut model = default_model();
    model.id = "gpt-6.2-sol".into();
    model.provider = "openai".into();
    let mut h = harness(
        Options::new(
            [Fast, Standard, Standard]
                .into_iter()
                .map(|tier| {
                    Script::ok(vec![
                        text("ok"),
                        StreamChunk::ServiceTier(tier),
                        usage_full(100, 20, 0, 0),
                        done(),
                    ])
                })
                .collect(),
        )
        .with_model(model),
    );
    assert!(h.runner.supports_fast_mode());
    assert!(h
        .runner
        .run_turn_with_fast_mode("  \t", Vec::new())
        .await
        .is_err());
    assert!(h.messages().is_empty());
    assert!(h.provider.requests().is_empty());
    for _ in 0..2 {
        h.runner
            .run_turn_with_fast_mode("premium", Vec::new())
            .await
            .unwrap();
    }
    h.run("next, default").await.unwrap();
    assert_eq!(h.provider.fast_requests.load(Ordering::SeqCst), 2);
    assert_eq!(h.provider.requests().len(), 3);
    let costs = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished { cost_usd, .. } => Some(*cost_usd),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(costs, [0.0012, 0.0006, 0.0006]);
    let persisted = h
        .messages()
        .into_iter()
        .flat_map(|m| m.parts)
        .filter_map(|part| match part {
            MessagePart::StepMeta { cost_usd, .. } => Some(cost_usd),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(persisted, costs);
}

#[tokio::test]
async fn non_fast_cache_costs_require_a_direct_route_and_preserve_raw_buckets() {
    for direct in [false, true] {
        let model = ModelSpec {
            id: "claude-sonnet-5-5".into(),
            provider: "anthropic".into(),
            supports_caching: true,
            input_cost_per_mtok: 2.0,
            output_cost_per_mtok: 10.0,
            ..default_model()
        };
        let usage = TokenUsage {
            input_tokens: 1000,
            output_tokens: 100,
            cache_read_tokens: 100_000,
            cache_write_tokens: 10_000,
        };
        let mut h = harness(
            Options::new(vec![Script::ok(vec![
                text("ok"),
                // Even an unsolicited tier marker cannot enable Fast pricing on this model.
                StreamChunk::ServiceTier(opencode_core::ServiceTier::Fast),
                StreamChunk::Usage(usage),
                done(),
            ])])
            .with_model(model),
        );
        h.provider.direct_pricing.store(direct, Ordering::SeqCst);
        assert!(!h.runner.supports_fast_mode());
        h.run("standard").await.unwrap();
        let expected = if direct { 0.038 } else { 0.003 };
        let steps = step_finished(h.events());
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].usage, usage);
        assert_cost(steps[0].cost_usd, expected);
        let saved = h
            .messages()
            .into_iter()
            .flat_map(|message| message.parts)
            .find_map(|part| match part {
                MessagePart::StepMeta {
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    cost_usd,
                    ..
                } => Some((
                    TokenUsage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_write_tokens,
                    },
                    cost_usd,
                )),
                _ => None,
            })
            .unwrap();
        assert_eq!(saved.0, usage);
        assert_cost(saved.1, expected);
    }
}

#[tokio::test]
async fn mini_cache_discount_matches_the_saved_step_only_on_the_verified_route() {
    for (direct, expected) in [(true, 0.00339), (false, 0.01554)] {
        let model = ModelSpec {
            provider: "openai".into(),
            id: "gpt-5.4-mini".into(),
            input_cost_per_mtok: 0.75,
            output_cost_per_mtok: 4.5,
            ..default_model()
        };
        let usage = TokenUsage {
            input_tokens: 20_000,
            cache_read_tokens: 18_000,
            cache_write_tokens: 0,
            output_tokens: 120,
        };
        let mut h = harness(
            Options::new(vec![Script::ok(vec![
                text("ok"),
                StreamChunk::Usage(usage),
                done(),
            ])])
            .with_model(model),
        );
        h.provider.direct_pricing.store(direct, Ordering::SeqCst);
        h.run("standard").await.unwrap();
        let steps = step_finished(h.events());
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].usage, usage);
        assert_cost(steps[0].cost_usd, expected);
        let saved = h
            .messages()
            .into_iter()
            .flat_map(|message| message.parts)
            .filter_map(|part| match part {
                MessagePart::StepMeta {
                    input_tokens,
                    cache_read_tokens,
                    cost_usd,
                    ..
                } => Some((input_tokens, cache_read_tokens, cost_usd)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(saved.len(), 1);
        assert_eq!((saved[0].0, saved[0].1), (20_000, 18_000));
        assert_cost(saved[0].2, expected);
    }
}

#[tokio::test]
async fn cumulative_provider_charges_override_estimates_without_replacing_token_counts() {
    for (charges, expected) in [
        (vec![0.1, 0.25, f64::NAN, -0.2], 0.25),
        (vec![0.1, 0.0], 0.0),
        (vec![-1.0, f64::NEG_INFINITY, f64::INFINITY], 0.018),
    ] {
        let mut chunks = vec![text("ok")];
        chunks.extend(
            charges
                .into_iter()
                .map(|usd| StreamChunk::ProviderCharge { usd }),
        );
        chunks.extend([usage(1000, 1000), done()]);
        let mut h = harness(Options::new(vec![Script::ok(chunks)]));
        h.run("billed").await.unwrap();
        let steps = step_finished(h.events());
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].usage.input_tokens, 1000);
        assert_eq!(steps[0].usage.output_tokens, 1000);
        assert_cost(steps[0].cost_usd, expected);
        let saved: Vec<_> = h
            .messages()
            .into_iter()
            .flat_map(|m| m.parts)
            .filter_map(|part| match part {
                MessagePart::StepMeta { cost_usd, .. } => Some(cost_usd),
                _ => None,
            })
            .collect();
        assert_eq!(saved.len(), 1);
        assert_cost(saved[0], expected);
    }
}

#[tokio::test]
async fn charge_before_failed_stream_is_recorded_even_without_text_or_token_counts() {
    let mut h = harness(Options::new(vec![Script::Items(vec![
        Ok(StreamChunk::ProviderCharge { usd: 0.0125 }),
        Err(ProviderError::Stream {
            message: "interrupted".into(),
        }),
    ])]));
    assert!(h.run("interrupted").await.is_err());
    let saved = h.messages();
    let last = saved.last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert!(matches!(
        last.parts.as_slice(),
        [MessagePart::StepMeta {
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0125,
            ..
        }]
    ));
    assert!(step_finished(h.events()).is_empty());
}

#[tokio::test]
async fn partial_step_charges_follow_the_same_direct_cache_pricing() {
    let model = ModelSpec {
        id: "claude-haiku-4-5".into(),
        provider: "anthropic".into(),
        input_cost_per_mtok: 1.0,
        output_cost_per_mtok: 5.0,
        ..default_model()
    };
    let mut h = harness(
        Options::new(vec![Script::Items(vec![
            Ok(text("partial")),
            Ok(usage_full(0, 0, 10_000, 800)),
            Err(ProviderError::Stream {
                message: "interrupted".into(),
            }),
        ])])
        .with_model(model),
    );
    h.provider.direct_pricing.store(true, Ordering::SeqCst);
    assert!(h.run("partial").await.is_err());
    let cost = h
        .messages()
        .into_iter()
        .flat_map(|message| message.parts)
        .find_map(|part| match part {
            MessagePart::StepMeta { cost_usd, .. } => Some(cost_usd),
            _ => None,
        })
        .unwrap();
    assert_cost(cost, 0.002);
}

#[test]
fn compaction_caps_require_an_exact_direct_nonzero_price_and_default_threshold() {
    let h = harness(Options::new(Vec::new()));
    let mut config = h.runner.config().clone();
    config.model.context_window = 1_000_000;
    let budget = |config: &AgentRunnerConfig| AgentRunner::new(config.clone()).compaction_budget();
    let full = Some(CompactionBudget {
        window: 1_000_000,
        trigger_tokens: 800_000,
    });
    for (provider, id, window, trigger_tokens) in [
        ("openai", "gpt-6.3-astra", 272_000, 217_600),
        ("openai", "gpt-6.2-sol", 272_000, 217_600),
        ("openai", "gpt-6.1-terra", 272_000, 217_600),
        ("openai", "gpt-6-luna", 272_000, 217_600),
        ("openai", "gpt-6-sol", 272_000, 217_600),
        ("openai", "gpt-5.6", 272_000, 217_600),
        ("anthropic", "claude-haiku-5-5", 100_000, 80_000),
        ("anthropic", "claude-sonnet-5-6", 432_000, 345_600),
        ("anthropic", "claude-opus-5-6", 432_000, 345_600),
        ("anthropic", "claude-sonnet-5-5", 432_000, 345_600),
        ("anthropic", "claude-opus-5-5", 432_000, 345_600),
        ("anthropic", "claude-fable-5-2", 432_000, 345_600),
        ("meta", "muse-ember-1.0", 200_000, 160_000),
        ("xai", "grok-4.7", 199_999, 160_000),
    ] {
        config.model.provider = provider.into();
        config.model.id = id.into();
        h.provider.direct_pricing.store(false, Ordering::SeqCst);
        assert_eq!(budget(&config), full, "{id} via a proxy");
        h.provider.direct_pricing.store(true, Ordering::SeqCst);
        assert_eq!(
            budget(&config),
            Some(CompactionBudget {
                window,
                trigger_tokens
            }),
            "{id}"
        );
        assert_eq!(budget(&config.clone().with_compaction_threshold(0.8)), full);
        let mut customized = config.clone();
        customized.compaction_threshold = 0.6;
        assert_eq!(budget(&customized).unwrap().trigger_tokens, 600_000);
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut invalid = config.clone();
            invalid.model.input_cost_per_mtok = rate;
            assert_eq!(budget(&invalid), full);
            let mut invalid = config.clone();
            invalid.model.output_cost_per_mtok = rate;
            assert_eq!(budget(&invalid), full);
        }
    }
    for (provider, id) in [
        ("openai", "gpt-4.1"),
        ("openai", "gpt-6.2-sol-custom"),
        ("meta", "muse-ember-1.1"),
        ("other", "claude-opus-5-5"),
        ("openrouter", "openai/gpt-6.2-sol"),
    ] {
        config.model.provider = provider.into();
        config.model.id = id.into();
        assert_eq!(budget(&config), full);
    }
    config.model.provider = "anthropic".into();
    config.model.id = "claude-haiku-5-5".into();
    config.model.context_window = 100;
    assert_eq!(
        budget(&config),
        Some(CompactionBudget {
            window: 100,
            trigger_tokens: 80
        })
    );
    config.model.context_window = 0;
    assert_eq!(budget(&config), None);
    assert!(h.requests().is_empty());
}

#[test]
fn independent_input_window_precedes_threshold_buffer_and_direct_cost_limits() {
    let h = harness(Options::new(Vec::new()));
    let mut model = metered_haiku();
    model.max_input = std::num::NonZeroU32::new(250_000);
    let budget = |model: &ModelSpec, policy, threshold, buffer| {
        CompactionBudget::for_model(model, h.provider.as_ref(), policy, threshold, buffer)
            .map(|b| (b.window, b.trigger_tokens))
    };
    let price = |model: &ModelSpec| budget(model, AutoCompaction::Metered, 0.8, None);
    assert_eq!(price(&model), Some((250_000, 200_000)));
    h.provider.direct_pricing.store(true, Ordering::SeqCst);
    assert_eq!(price(&model), Some((100_000, 80_000)));
    assert_eq!(
        budget(&model, AutoCompaction::FullContext, 0.8, None),
        Some((250_000, 200_000))
    );
    assert_eq!(
        budget(&model, AutoCompaction::Metered, 0.25, None),
        Some((250_000, 62_500))
    );
    let buffer = Some(CompactionBuffer::Tokens(10_000));
    assert_eq!(
        budget(&model, AutoCompaction::Metered, 0.8, buffer),
        Some((250_000, 240_000))
    );
    assert_eq!(budget(&model, AutoCompaction::Manual, 0.8, buffer), None);
    model.max_input = std::num::NonZeroU32::new(50_000);
    assert_eq!(price(&model), Some((50_000, 40_000)));
    model.context_window = 0;
    assert_eq!(price(&model), Some((50_000, 40_000)));
    model.max_input = std::num::NonZeroU32::new(250_000);
    assert_eq!(price(&model), Some((100_000, 80_000)));
    assert!(h.requests().is_empty());
}

#[tokio::test]
async fn independent_input_window_triggers_compaction_at_the_exact_boundary_with_full_replies() {
    let model = ModelSpec {
        context_window: 400_000,
        max_input: std::num::NonZeroU32::new(272_000),
        max_output: 128_000,
        ..default_model()
    };
    for (output, count) in [(99, 1), (100, 2)] {
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![text("reply"), usage(217_500, output), done()]),
                Script::ok(vec![text("summary"), done()]),
            ])
            .with_model(model.clone()),
        );
        h.run("start").await.unwrap();
        let requests = h.requests();
        assert_eq!(requests.len(), count);
        assert_eq!(requests[0].max_tokens, 128_000);
        if count == 2 {
            assert!(requests[1].tools.is_empty());
            assert_eq!(requests[1].max_tokens, 128_000);
        }
    }
}

fn metered_haiku() -> ModelSpec {
    ModelSpec {
        id: "claude-haiku-5-5".into(),
        provider: "anthropic".into(),
        context_window: 1_000_000,
        max_output: 128_000,
        ..default_model()
    }
}

#[tokio::test]
async fn direct_cache_usage_triggers_at_the_boundary_without_reducing_model_output() {
    for (output, expected) in [(99, 1), (100, 2)] {
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    text("answer"),
                    usage_full(19_900, output, 50_000, 10_000),
                    done(),
                ]),
                Script::ok(vec![text("summary"), done()]),
            ])
            .with_model(metered_haiku()),
        );
        h.provider.direct_pricing.store(true, Ordering::SeqCst);
        h.run("start").await.unwrap();
        let requests = h.requests();
        assert_eq!(requests.len(), expected);
        assert_eq!(requests[0].max_tokens, 128_000);
        assert_eq!(h.runner.config().model.context_window, 1_000_000);
        assert_eq!(h.runner.config().model.max_output, 128_000);
    }
}

#[tokio::test]
async fn claude_metered_input_window_keeps_the_catalog_output_for_turns_and_summaries() {
    // A 300k estimated transcript plus the estimate margin and 128k reply
    // would exceed 432k. This limit is for deciding when to compact, never
    // the shared input and output window used to build either request.
    let prior = "x".repeat(1_200_000);
    for (id, direct, output, count) in [
        ("claude-opus-5-6", true, 99, 1),
        ("claude-sonnet-5-6", true, 100, 2),
        ("claude-fable-5-2", true, 100, 2),
        ("claude-opus-5-5", false, 100, 1),
    ] {
        let model = ModelSpec {
            id: id.into(),
            ..metered_haiku()
        };
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    text("answer"),
                    usage_full(245_500, output, 75_000, 25_000),
                    done(),
                ]),
                Script::ok(vec![text("summary"), done()]),
            ])
            .with_model(model),
        );
        h.provider.direct_pricing.store(direct, Ordering::SeqCst);
        h.seed(&[
            Message::text(h.session_id, Role::User, &prior, 1),
            Message::text(h.session_id, Role::Assistant, "old answer", 2),
        ]);
        assert_eq!(
            h.run("next").await.unwrap().reason,
            TurnStopReason::Completed
        );
        let calls = h.requests();
        assert_eq!(calls.len(), count, "{id}");
        for (index, call) in calls.iter().enumerate() {
            assert_eq!(call.model_id, id);
            assert_eq!(call.max_tokens, 128_000, "{id}, request {index}");
            assert_eq!(
                call.system_prompt == opencode_core::agent::COMPACTION_SYSTEM_PROMPT,
                index == 1
            );
            assert!(
                call.messages
                    .iter()
                    .any(|message| text_of(message).contains(&prior)),
                "{id}, request {index}"
            );
        }
    }
}

#[tokio::test]
async fn a_large_retained_exchange_cannot_cause_repeated_metered_summaries() {
    for prompt in ["short".to_owned(), "x".repeat(16_000)] {
        let (tool, _) = mock_read_tool("lookup", "value");
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("c", "lookup"),
                    call_args("c", "{}"),
                    usage(98_000, 1),
                    done(),
                ]),
                Script::ok(vec![text("summary"), done()]),
                Script::ok(vec![text("done"), usage(98_001, 1), done()]),
            ])
            .with_model(metered_haiku())
            .with_tools(vec![tool]),
        );
        h.provider.direct_pricing.store(true, Ordering::SeqCst);
        h.seed(&[
            Message::text(h.session_id, Role::User, "old question", 1),
            Message::text(h.session_id, Role::Assistant, "old answer", 2),
        ]);
        assert_eq!(
            h.run(&prompt).await.unwrap().final_text.as_deref(),
            Some("done")
        );
        let requests = h.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[1].system_prompt,
            opencode_core::agent::COMPACTION_SYSTEM_PROMPT
        );
        let contains_prompt =
            |r: &CompletionRequest| r.messages.iter().any(|m| text_of(m) == prompt);
        // 16k fits the old 48KiB bound but exceeds the 100k / 8 working budget.
        assert_eq!(contains_prompt(&requests[1]), prompt.len() > 12_500);
        assert_eq!(contains_prompt(&requests[2]), prompt.len() <= 12_500);
        assert_tool_calls_paired(&requests[2].messages);
    }
}

#[tokio::test]
async fn manual_compaction_never_summarizes_on_threshold_or_overflow() {
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![text("old answer"), usage(900_000, 1), done()]),
            Script::launch_error(ProviderError::Http {
                status: 400,
                message: "context_length_exceeded".into(),
                retry_after: None,
            }),
            Script::ok(vec![text("requested summary"), done()]),
        ])
        .with_model(metered_haiku()),
    );
    h.provider.direct_pricing.store(true, Ordering::SeqCst);
    h.runner = AgentRunner::new(
        h.runner
            .config()
            .clone()
            .with_auto_compaction(AutoCompaction::Manual)
            .with_compaction_threshold(0.0),
    );
    assert!(h.runner.compaction_budget().is_none());
    h.run("old question").await.unwrap();
    assert_eq!(h.requests().len(), 1);
    assert!(matches!(
        h.run("pending").await,
        Err(AgentError::Provider(ProviderError::Http {
            status: 400,
            ..
        }))
    ));
    assert_eq!(h.requests().len(), 2);
    assert_eq!(
        h.runner.compact_now().await.unwrap().unwrap().summary,
        "requested summary"
    );
    assert_eq!(h.requests().len(), 3);
}

#[tokio::test]
async fn retired_model_rejects_before_recording_messages_or_accessing_a_provider() {
    let model = ModelSpec {
        retired_replacement: Some("supported-model".into()),
        ..default_model()
    };
    let mut h = harness(Options::new(Vec::new()).with_model(model));
    let error = h
        .run("do not charge a different model")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("retired") && error.contains("supported-model"),
        "{error}"
    );
    assert!(h.messages().is_empty());
    assert!(h.provider.requests().is_empty());
}

#[tokio::test]
async fn unsupported_fast_mode_rejects_before_history_or_provider_access() {
    let h = harness(Options::new(Vec::new()));
    assert!(!h.runner.supports_fast_mode());
    assert!(h
        .runner
        .run_turn_with_fast_mode("do not send", Vec::new())
        .await
        .is_err());
    assert!(h.messages().is_empty());
    assert!(h.provider.requests().is_empty());
}

#[tokio::test]
async fn withdrawn_calls_never_dispatch_or_persist_and_keep_text_and_accounting() {
    for input in [r#"{"path":"private.txt"}"#, r#"{"path":"private"#] {
        let (read, calls) = mock_read_tool("read", "unexpected");
        let mut h = harness(
            Options::new(vec![Script::ok(vec![
                call_start("held", "read"),
                call_args("held", input),
                StreamChunk::ToolCallDiscarded {
                    call_id: "held".into(),
                },
                text("Cannot run that."),
                usage(9, 12),
                done(),
            ])])
            .with_tools(vec![read]),
        );
        let outcome = h.run("Go").await.expect("fallback answer");
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.final_text.as_deref(), Some("Cannot run that."));
        assert_eq!(outcome.steps, 1);
        assert!(calls.lock().expect("calls lock").is_empty());
        assert!(tool_started(h.events()).is_empty());
        assert!(tool_completed(h.events()).is_empty());
        assert!(errors(h.events()).is_empty());
        let steps = step_finished(h.events());
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].usage.output_tokens, 12);
        let messages = h.messages();
        assert_eq!(messages.len(), 2);
        assert!(matches!(
            &messages[1].parts[..],
            [MessagePart::Text { .. }, MessagePart::StepMeta { .. }]
        ));
        assert!(!format!("{messages:?}").contains("private"));
    }
}

#[tokio::test]
async fn adjacent_signed_blocks_keep_separate_signatures_without_extra_live_events() {
    let mut h = harness(Options::new(vec![Script::ok(vec![
        reasoning("first"),
        signature("sig1"),
        StreamChunk::ReasoningBoundary,
        signature("sig"),
        signature("2"),
        StreamChunk::ReasoningBoundary,
        reasoning("third"),
        signature("sig3"),
        StreamChunk::ReasoningBoundary,
        text("Answer"),
        done(),
    ])]));
    h.run("Go").await.expect("multiple thinking blocks");
    let messages = h.messages();
    assert_eq!(
        &messages[1].parts[..4],
        &[
            MessagePart::reasoning("first", Some("sig1".into())),
            MessagePart::reasoning("", Some("sig2".into())),
            MessagePart::reasoning("third", Some("sig3".into())),
            MessagePart::text("Answer"),
        ]
    );
    assert_eq!(reasoning_deltas(h.events()), ["first", "third"]);
}

#[tokio::test]
async fn text_only_turn_streams_reasoning_text_usage_and_persists_step_meta() {
    let mut h = harness(Options::new(vec![Script::ok(vec![
        reasoning("thin"),
        reasoning("king"),
        signature("sig-"),
        signature("end"),
        text("Hel"),
        text("lo"),
        usage_full(100, 20, 30, 10),
        done(),
    ])]));

    let outcome = h.run("Say hello").await.expect("text-only turn succeeds");

    assert_eq!(outcome.session_id, h.session_id);
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("Hello"));
    assert!(!outcome.is_cancelled());

    let messages = h.messages();
    assert_eq!(messages.len(), 2, "user prompt + one assistant message");
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[0].parts, vec![MessagePart::text("Say hello")]);
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(outcome.final_message_id, Some(messages[1].id));

    let expected_cost = (100.0 * 3.0 + 20.0 * 15.0) / 1_000_000.0;
    assert_eq!(
        messages[1].parts,
        vec![
            MessagePart::reasoning("thinking", Some("sig-end".to_owned())),
            MessagePart::text("Hello"),
            MessagePart::step_meta("test-model", 100, 20, 30, 10, expected_cost),
        ]
    );

    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec![
            "reasoning_delta",
            "reasoning_delta",
            "text_delta",
            "text_delta",
            "step_finished",
            "turn_finished",
        ]
    );
    assert_eq!(reasoning_deltas(events), vec!["thin", "king"]);
    assert_eq!(text_deltas(events), vec!["Hel", "lo"]);
    assert!(errors(events).is_empty());
    assert!(tool_started(events).is_empty());
    assert_single_turn_finished(events, 1, TurnStopReason::Completed);

    let steps = step_finished(events);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].step, 1);
    assert_eq!(steps[0].session_id, h.session_id);
    assert_eq!(steps[0].message_id, messages[1].id);
    assert_eq!(steps[0].model_id, "test-model");
    assert_eq!(
        steps[0].usage,
        TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 30,
            cache_write_tokens: 10,
        }
    );
    assert_cost(steps[0].cost_usd, expected_cost);

    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].messages, vec![messages[0].clone()]);
    assert_eq!(requests[0].model_id, "test-model");
    assert_eq!(requests[0].max_tokens, 4096);
    assert_eq!(requests[0].system_prompt, "You are a test agent.");
    assert_eq!(requests[0].temperature, None);
    assert_eq!(requests[0].reasoning_effort, None);
    assert!(requests[0].prompt_cache_breakpoints.is_empty());
    assert_no_spillover_files(&h);
}

// ---------------------------------------------------------------------------
// 2. Multi-step tool loop
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_step_tool_loop_dispatches_tools_pairs_results_and_builds_cache_breakpoints() {
    let (read_a, calls_a) = mock_read_tool("read_a", "alpha content");
    let (read_b, calls_b) = mock_read_tool("read_b", "beta content");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "read_a"),
                call_args("call_1", r#"{"path":"#),
                call_args("call_1", r#""a.txt"}"#),
                call_start("call_2", "read_b"),
                call_args("call_2", r#"{"path":"b.txt"}"#),
                usage(10, 4),
                done(),
            ]),
            Script::ok(vec![text("All "), text("done."), usage(20, 6), done()]),
        ])
        .with_model(model_with(true, false))
        .with_tools(vec![read_a, read_b]),
    );

    let outcome = h.run("run both tools").await.expect("tool loop succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("All done."));

    let messages = h.messages();
    assert_eq!(
        messages.len(),
        4,
        "user, assistant(tool calls), tool results, assistant"
    );
    assert_eq!(
        messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
    let user = &messages[0];
    let assistant_one = &messages[1];
    let tool_message = &messages[2];
    let assistant_two = &messages[3];
    assert_eq!(outcome.final_message_id, Some(assistant_two.id));

    let cost_one = (10.0 * 3.0 + 4.0 * 15.0) / 1_000_000.0;
    let cost_two = (20.0 * 3.0 + 6.0 * 15.0) / 1_000_000.0;
    assert_eq!(
        assistant_one.parts,
        vec![
            MessagePart::tool_call("call_1", "read_a", json!({ "path": "a.txt" })),
            MessagePart::tool_call("call_2", "read_b", json!({ "path": "b.txt" })),
            MessagePart::step_meta("test-model", 10, 4, 0, 0, cost_one),
        ]
    );
    assert_eq!(
        tool_message.parts,
        vec![
            MessagePart::tool_result("call_1", "read_a", "alpha content", false, false),
            MessagePart::tool_result("call_2", "read_b", "beta content", false, false),
        ]
    );
    assert_eq!(
        assistant_two.parts,
        vec![
            MessagePart::text("All done."),
            MessagePart::step_meta("test-model", 20, 6, 0, 0, cost_two),
        ]
    );
    assert_eq!(text_of(assistant_two), "All done.");

    assert_eq!(
        *calls_a.lock().expect("calls a"),
        vec![json!({ "path": "a.txt" })]
    );
    assert_eq!(
        *calls_b.lock().expect("calls b"),
        vec![json!({ "path": "b.txt" })]
    );

    // Events: step 1 finished → both calls started → both completed → step 2
    // finished → turn finished. Started/Completed stay in call order.
    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec![
            "step_finished",
            "tool_call_started",
            "tool_call_started",
            "tool_call_completed",
            "tool_call_completed",
            "text_delta",
            "text_delta",
            "step_finished",
            "turn_finished",
        ]
    );
    assert_eq!(text_deltas(events), vec!["All ", "done."]);
    assert_eq!(
        tool_started(events),
        vec![
            (
                "call_1".to_owned(),
                "read_a".to_owned(),
                json!({ "path": "a.txt" })
            ),
            (
                "call_2".to_owned(),
                "read_b".to_owned(),
                json!({ "path": "b.txt" })
            ),
        ]
    );
    let completed = tool_completed(events);
    assert_eq!(completed.len(), 2);
    assert_eq!(
        completed[0],
        CompletedView {
            session_id: h.session_id,
            message_id: assistant_one.id,
            call_id: "call_1".to_owned(),
            name: "read_a".to_owned(),
            output: "alpha content".to_owned(),
            is_error: false,
            cancelled: false,
            truncated: false,
            diff: None,
        }
    );
    assert_eq!(
        completed[1],
        CompletedView {
            session_id: h.session_id,
            message_id: assistant_one.id,
            call_id: "call_2".to_owned(),
            name: "read_b".to_owned(),
            output: "beta content".to_owned(),
            is_error: false,
            cancelled: false,
            truncated: false,
            diff: None,
        }
    );
    let steps = step_finished(events);
    assert_eq!(steps.len(), 2);
    assert_eq!((steps[0].step, steps[0].message_id), (1, assistant_one.id));
    assert_eq!((steps[1].step, steps[1].message_id), (2, assistant_two.id));
    assert_cost(steps[0].cost_usd, cost_one);
    assert_cost(steps[1].cost_usd, cost_two);
    assert_single_turn_finished(events, 2, TurnStopReason::Completed);
    assert!(errors(events).is_empty());
    assert_tool_calls_paired(&messages);

    // Request 1: only the user prompt. Request 2: full history with the tool
    // result message included.
    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages, vec![user.clone()]);
    assert_eq!(
        requests[1].messages,
        vec![user.clone(), assistant_one.clone(), tool_message.clone()]
    );
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read_a", "read_b"]
    );
    assert_eq!(requests[0].tools, requests[1].tools);

    // Cache breakpoints: system + last tool + the two most recent messages,
    // each at its last cacheable part index (StepMeta never counts).
    assert_eq!(
        requests[0].prompt_cache_breakpoints,
        vec![
            opencode_core::provider::PromptCacheBreakpoint::SystemPrompt,
            opencode_core::provider::PromptCacheBreakpoint::Tool { index: 1 },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: user.id,
                part_index: 0,
            },
        ]
    );
    assert_eq!(
        requests[1].prompt_cache_breakpoints,
        vec![
            opencode_core::provider::PromptCacheBreakpoint::SystemPrompt,
            opencode_core::provider::PromptCacheBreakpoint::Tool { index: 1 },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: assistant_one.id,
                // tool call at index 1; trailing StepMeta at index 2 is skipped
                part_index: 1,
            },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: tool_message.id,
                // the tool message holds two ToolResult parts; the last is index 1
                part_index: 1,
            },
        ]
    );
    assert_no_spillover_files(&h);
}

// ---------------------------------------------------------------------------
// 3. Request construction
// ---------------------------------------------------------------------------

struct Gateway(Arc<ScriptedProvider>);
#[async_trait]
impl Provider for Gateway {
    fn name(&self) -> &str {
        "openai_compat"
    }
    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.0.stream(request).await
    }
}

#[tokio::test]
async fn oversized_catalog_on_a_large_route_exposes_a_selected_tool_only_on_the_next_step() {
    struct SchemaTool(String);
    #[async_trait]
    impl Tool for SchemaTool {
        fn name(&self) -> &str {
            &self.0
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(
                self.name(),
                "Synthetic project lookup",
                json!({
                    "type":"object","properties":{
                        "item":{"type":"string","description":"request field ".repeat(420)}
                    }
                }),
            )
        }
        fn is_read_only(&self) -> bool {
            true
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            Some(PermissionAction::Read)
        }
        async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
            ctx.check_permission(PermissionAction::Read, self.name())
                .await?;
            Ok(ToolOutput::text("reviewed result"))
        }
    }

    let requester = Arc::new(RecordingRequester {
        requests: Mutex::new(Vec::new()),
        decision: PermissionDecision::Allow,
    });
    let tools: Vec<Arc<dyn Tool>> = (0..64)
        .map(|i| Arc::new(SchemaTool(format!("lookup_{i}"))) as Arc<dyn Tool>)
        .collect();
    let expected = tools[63].definition();
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("pick", "select_tools"),
                call_args("pick", r#"{"names":["lookup_63"]}"#),
                call_start("early", "lookup_63"),
                call_args("early", "{}"),
                done(),
            ]),
            Script::ok(vec![
                call_start("after", "lookup_63"),
                call_args("after", "{}"),
                done(),
            ]),
            Script::ok(vec![text("finished"), done()]),
        ])
        .with_tools(tools)
        .with_max_steps(3)
        .with_permission_requester(requester.clone())
        .with_model(ModelSpec {
            max_input: std::num::NonZeroU32::new(65_536),
            ..default_model()
        }),
    );
    let mut config = h.runner.config().clone();
    config.provider = Arc::new(Gateway(h.provider.clone()));
    h.runner = AgentRunner::new(config);

    let prompt = "Look up the last project";
    assert_eq!(
        h.run(prompt).await.unwrap().reason,
        TurnStopReason::Completed
    );
    let requests = h.requests();
    assert_eq!(requests.len(), 3);
    for req in &requests {
        assert!(req.tools.iter().any(|d| d.name == "select_tools"));
        assert_eq!(text_of(&req.messages[0]), prompt);
        assert!(req.max_tokens >= 1024);
        assert!(serde_json::to_vec(&req.tools).unwrap().len() < 65_536 * 4);
    }
    assert!(!requests[0].tools.iter().any(|d| d.name == expected.name));
    assert!(requests[1].tools.contains(&expected));
    let messages = h.messages();
    let results: Vec<_> = messages
        .iter()
        .filter(|m| m.role == Role::Tool)
        .flat_map(|m| &m.parts)
        .map(|part| {
            let MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error,
                truncated,
                ..
            } = part
            else {
                panic!("unexpected tool receipt")
            };
            (
                call_id.as_str(),
                name.as_str(),
                output.as_str(),
                *is_error,
                *truncated,
            )
        })
        .collect();
    assert_eq!(results.len(), 3);
    assert_eq!((results[0].0, results[0].3), ("pick", false));
    assert_eq!((results[1].0, results[1].3), ("early", true));
    assert!(results[1].2.contains("select_tools"));
    assert_eq!(
        results[2],
        ("after", "lookup_63", "reviewed result", false, false)
    );
    assert_eq!(text_of(messages.last().unwrap()), "finished");
    let permissions = requester.requests.lock().unwrap();
    assert_eq!(permissions.len(), 1);
    assert_eq!(permissions[0].target, "lookup_63");
}

#[tokio::test]
async fn first_prompt_over_a_separate_input_limit_is_saved_without_a_provider_call() {
    let model = ModelSpec {
        context_window: 131072,
        max_input: std::num::NonZeroU32::new(1024),
        max_output: 4096,
        ..default_model()
    };
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ready"), done()])])
            .with_model(model)
            .with_system_prompt(""),
    );
    let mut config = h.runner.config().clone();
    config.provider = Arc::new(Gateway(h.provider.clone()));
    h.runner = AgentRunner::new(config.clone());
    let prompt = "private first prompt ".repeat(420);
    let error = h.run(&prompt).await.unwrap_err();
    assert!(
        matches!(&error,AgentError::Config(message) if message.contains("1024-token input limit") && !message.contains("private"))
    );
    assert!(h.requests().is_empty());
    assert_eq!(h.provider.remaining_scripts(), 1);
    assert_eq!(h.messages().len(), 1);
    assert_eq!(text_of(&h.messages()[0]), prompt);
    assert!(!h
        .events()
        .iter()
        .any(|e| matches!(e, AgentEvent::StepFinished { .. })));
    config.model.max_input = std::num::NonZeroU32::new(32768);
    h.runner = AgentRunner::new(config);
    assert_eq!(
        h.run("continue").await.unwrap().reason,
        TurnStopReason::Completed
    );
    assert_eq!(h.requests().len(), 1);
    assert_eq!(text_of(&h.requests()[0].messages[0]), prompt);
}

#[tokio::test]
async fn shared_context_output_budget_accounts_for_the_prompt_then_only_fresh_tool_results() {
    let output = "file".repeat(1_000);
    let (read, _) = mock_read_tool("read", &output);
    let model = ModelSpec {
        context_window: 32_000,
        max_output: 32_000,
        ..default_model()
    };
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c-read", "read"),
                call_args("c-read", "{}"),
                usage(6_100, 200),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_model(model)
        .with_tools(vec![read])
        .with_max_steps(4)
        .with_system_prompt(&"SYS ".repeat(500)),
    );
    let outcome = h.run(&"task".repeat(200)).await.unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    // 99% of the window minus the 700 raw prompt tokens, the tool
    // definition, and the estimate margin. No extra provider round trip.
    assert!((30_000..30_875).contains(&requests[0].max_tokens));
    assert!(requests[1]
        .messages
        .iter()
        .any(|row| row.parts.iter().any(|part| {
            matches!(part, MessagePart::ToolResult { output: text, .. } if text == &output)
        })));
    // 31,680 usable - 6,300 provider-measured - 1,150 fresh result.
    assert_eq!(requests[1].max_tokens, 24_230);
}

#[tokio::test]
async fn request_construction_forwards_config_model_and_cache_breakpoints() {
    let (read_a, _) = mock_read_tool("read_a", "a");
    let (read_b, _) = mock_read_tool("read_b", "b");
    let model = ModelSpec {
        id: "cache-model".to_owned(),
        max_output: 8192,
        supports_caching: true,
        supports_thinking: false,
        ..default_model()
    };
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])])
            .with_model(model)
            .with_tools(vec![read_a.clone(), read_b.clone()])
            .with_system_prompt("SYSTEM PROMPT")
            .with_temperature(Some(0.25))
            .with_reasoning_effort(Some(ReasoningEffort::High)),
    );

    let old_user = Message::text(h.session_id, Role::User, "old question", 1);
    let old_assistant = Message::new(
        h.session_id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("old thought", Some("sig".to_owned())),
            MessagePart::text("old answer"),
            MessagePart::step_meta("cache-model", 1, 1, 0, 0, 0.0),
        ],
        2,
    );
    h.seed(&[old_user.clone(), old_assistant.clone()]);

    let outcome = h.run("new question").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model_id, "cache-model");
    assert_eq!(request.system_prompt, "SYSTEM PROMPT");
    assert_eq!(request.max_tokens, 8192);
    assert_eq!(request.temperature, Some(0.25));
    assert_eq!(request.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(
        request.tools,
        vec![read_a.definition(), read_b.definition()],
        "tool definitions are sent in registry order"
    );

    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[0], old_user);
    assert_eq!(request.messages[1], old_assistant);
    assert_eq!(request.messages[2].role, Role::User);
    assert_eq!(
        request.messages[2].parts,
        vec![MessagePart::text("new question")]
    );
    let new_user_id = request.messages[2].id;

    // Only the two most recent cacheable messages are marked: old_assistant at
    // its Text part (index 1, not the trailing StepMeta) and the new user prompt.
    assert_eq!(
        request.prompt_cache_breakpoints,
        vec![
            opencode_core::provider::PromptCacheBreakpoint::SystemPrompt,
            opencode_core::provider::PromptCacheBreakpoint::Tool { index: 1 },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: old_assistant.id,
                part_index: 1,
            },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: new_user_id,
                part_index: 0,
            },
        ]
    );
    for breakpoint in &request.prompt_cache_breakpoints {
        if let opencode_core::provider::PromptCacheBreakpoint::Message {
            message_id,
            part_index,
        } = breakpoint
        {
            let message = request
                .messages
                .iter()
                .find(|message| message.id == *message_id)
                .expect("breakpoint message exists");
            assert!(
                *part_index < message.parts.len(),
                "breakpoint part index must be valid"
            );
            assert!(
                matches!(
                    message.parts[*part_index],
                    MessagePart::Text { .. }
                        | MessagePart::ToolCall { .. }
                        | MessagePart::ToolResult { .. }
                        | MessagePart::Compaction { .. }
                ),
                "breakpoint must point at a cacheable part"
            );
        }
    }
}

#[tokio::test]
async fn cache_breakpoints_are_omitted_when_caching_is_disabled() {
    let (read_a, _) = mock_read_tool("read_a", "a");
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])])
            .with_model(model_with(false, false))
            .with_tools(vec![read_a])
            .with_temperature(Some(0.7))
            .with_reasoning_effort(Some(ReasoningEffort::Low)),
    );

    h.run("hello").await.expect("turn succeeds");
    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(
        request.prompt_cache_breakpoints.is_empty(),
        "no breakpoints may be invented when supports_caching is false"
    );
    assert_eq!(request.temperature, Some(0.7));
    assert_eq!(request.reasoning_effort, Some(ReasoningEffort::Low));
    assert_eq!(request.tools.len(), 1);
}

#[tokio::test]
async fn persistent_turn_is_request_local_and_keeps_the_step_cap_and_project_instructions() {
    let (read, calls) = mock_read_tool("lookup", "value");
    let mut model = model_with(false, true);
    model.reasoning_efforts = Some(vec![ReasoningEffort::Persistent]);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("read_1", "lookup"),
                call_args("read_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("verified"), done()]),
        ])
        .with_model(model)
        .with_tools(vec![read])
        .with_system_prompt("Keep this project instruction last.")
        .with_max_steps(2)
        .with_reasoning_effort(Some(ReasoningEffort::Persistent)),
    );
    let outcome = h.run("Verify the value").await.unwrap();
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("verified"));
    assert_eq!(calls.lock().unwrap().len(), 1);
    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    for (index, req) in requests.iter().enumerate() {
        assert_eq!(req.reasoning_effort, Some(ReasoningEffort::Persistent));
        assert_eq!(req.system_prompt.matches("Persistent mode").count(), 1);
        assert!(req
            .system_prompt
            .ends_with("Keep this project instruction last."));
        let clocks: Vec<_> = req
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .collect();
        assert_eq!(clocks.len(), 1);
        assert_eq!(req.messages.last(), Some(clocks[0]));
        assert!(matches!(&clocks[0].parts[0], MessagePart::Text {text}
            if text.contains(&format!("Step {} of 2", index + 1)) && text.contains("UTC")));
    }
    assert!(requests[1].system_prompt.contains("last model response"));
    assert!(h.messages().iter().all(|m| m.role != Role::System));
}

#[tokio::test]
async fn thinking_models_force_temperature_none_and_keep_reasoning_effort() {
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])])
            .with_model(model_with(false, true))
            .with_temperature(Some(0.9))
            .with_reasoning_effort(Some(ReasoningEffort::Medium)),
    );

    h.run("hello").await.expect("turn succeeds");
    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].temperature, None,
        "temperature must be forced off for supports_thinking models"
    );
    assert_eq!(requests[0].reasoning_effort, Some(ReasoningEffort::Medium));
}

#[tokio::test]
async fn messages_without_cacheable_parts_are_skipped_when_selecting_breakpoints() {
    let (read_a, _) = mock_read_tool("read_a", "a");
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])])
            .with_model(model_with(true, false))
            .with_tools(vec![read_a]),
    );
    let old_user = Message::text(h.session_id, Role::User, "old", 1);
    let skipped = Message::new(
        h.session_id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("thinking only", Some("sig".to_owned())),
            MessagePart::step_meta("test-model", 1, 1, 0, 0, 0.0),
        ],
        2,
    );
    h.seed(&[old_user.clone(), skipped]);

    h.run("new").await.expect("turn succeeds");
    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.messages.len(), 3);
    let new_user = &request.messages[2];
    assert_eq!(
        request.prompt_cache_breakpoints,
        vec![
            opencode_core::provider::PromptCacheBreakpoint::SystemPrompt,
            opencode_core::provider::PromptCacheBreakpoint::Tool { index: 0 },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: old_user.id,
                part_index: 0,
            },
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: new_user.id,
                part_index: 0,
            },
        ],
        "a message with only Reasoning/StepMeta is skipped and the search continues"
    );
}

// ---------------------------------------------------------------------------
// 4. Invalid tool JSON self-heal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conflicting_tool_frames_abort_the_whole_step_and_leave_paired_history() {
    for invalid in [
        call_start("call_2", "different"),
        call_start("call_1", "read_a"),
        call_args("missing", "{}"),
        call_start(" ", "read_a"),
    ] {
        let (tool, calls) = mock_read_tool("read_a", "should not run");
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("call_1", "read_a"),
                    call_args("call_1", "{}"),
                    call_start("call_2", "read_a"),
                    invalid,
                    call_args("call_2", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("recovered"), done()]),
            ])
            .with_tools(vec![tool]),
        );
        assert!(matches!(
            h.run("ambiguous calls").await,
            Err(AgentError::Provider(ProviderError::Stream { .. }))
        ));
        assert!(calls.lock().unwrap().is_empty());
        assert!(tool_started(h.events()).is_empty());
        assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
        let messages = h.messages();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].parts.len(), 2);
        assert!(messages[2]
            .parts
            .iter()
            .all(|part| matches!(part, MessagePart::ToolResult { is_error: true, .. })));
        assert_tool_calls_paired(&messages);
        let next = h.run("resume").await.unwrap();
        assert_eq!(next.final_text.as_deref(), Some("recovered"));
        assert_eq!(h.requests()[1].messages[..3], messages);
    }
}

#[tokio::test]
async fn oversized_provisional_header_aborts_even_a_complete_sibling_and_can_resume() {
    let (read, calls) = mock_read_tool("read_a", "must not run");
    let oversized = "private-".repeat(opencode_core::agent::MAX_TOOL_IDENTITY_BYTES / 8 + 1);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("good", "read_a"),
                call_args("good", "{}"),
                call_start(&oversized, "read_a"),
                done(),
            ]),
            Script::ok(vec![text("recovered"), done()]),
        ])
        .with_tools(vec![read]),
    );
    let Err(AgentError::Provider(ProviderError::Stream { message })) = h.run("inspect").await
    else {
        panic!("overflow should fail")
    };
    assert!(message.contains("identity"));
    assert!(!message.contains("private-"));
    assert!(calls.lock().unwrap().is_empty());
    assert!(tool_started(h.events()).is_empty());
    assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
    assert_tool_calls_paired(&h.messages());
    assert!(!serde_json::to_string(&h.messages())
        .unwrap()
        .contains("private-"));
    assert_eq!(
        h.run("resume").await.unwrap().final_text.as_deref(),
        Some("recovered")
    );
}

#[tokio::test]
async fn relay_duplicate_before_tool_input_executes_once() {
    let (tool, calls) = mock_read_tool("read_a", "ok");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("same", "read_a"),
                call_start("same", "read_a"),
                call_args("same", r#"{"path":"a"}"#),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_tools(vec![tool]),
    );
    assert_eq!(
        h.run("read").await.unwrap().reason,
        TurnStopReason::Completed
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(tool_started(h.events()).len(), 1);
    assert_tool_calls_paired(&h.messages());
}

#[tokio::test]
async fn invalid_tool_arguments_self_heal_without_executing_the_tool() {
    let (read_a, calls) = mock_read_tool("read_a", "should not run");
    let raw = r#"{"path": "a.txt""#;
    let expected_error = serde_json::from_str::<Value>(raw)
        .expect_err("fixture must be malformed")
        .to_string();
    let expected_output = format!("Invalid arguments: {expected_error}");

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "read_a"),
                call_args("call_1", r#"{"path":"#),
                call_args("call_1", r#" "a.txt""#),
                done(),
            ]),
            Script::ok(vec![text("self-healed"), done()]),
        ])
        .with_tools(vec![read_a]),
    );

    let outcome = h.run("call with bad json").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("self-healed"));

    assert!(
        calls.lock().expect("calls lock").is_empty(),
        "a malformed call must never reach the tool"
    );

    let messages = h.messages();
    assert_eq!(messages.len(), 4);
    let assistant_one = &messages[1];
    let tool_message = &messages[2];
    assert_eq!(
        assistant_one.parts[0],
        MessagePart::tool_call("call_1", "read_a", Value::Null)
    );
    assert_eq!(
        tool_message.parts,
        vec![MessagePart::tool_result(
            "call_1",
            "read_a",
            expected_output.clone(),
            true,
            false
        )]
    );
    assert_eq!(messages[3].parts[0], MessagePart::text("self-healed"));
    assert_tool_calls_paired(&messages);

    let events = h.events();
    assert_eq!(
        tool_started(events),
        vec![("call_1".to_owned(), "read_a".to_owned(), Value::Null)]
    );
    let completed = tool_completed(events);
    assert_eq!(completed.len(), 1);
    assert!(completed[0].is_error);
    assert!(!completed[0].truncated);
    assert_eq!(completed[0].output, expected_output);
    assert_eq!(completed[0].diff, None);
    assert!(
        errors(events).is_empty(),
        "invalid JSON is not a fatal error"
    );
    assert_single_turn_finished(events, 2, TurnStopReason::Completed);

    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].messages,
        vec![
            messages[0].clone(),
            assistant_one.clone(),
            tool_message.clone()
        ],
        "the next step sees the invalid call paired with its error result"
    );
    assert_no_spillover_files(&h);
}

#[tokio::test]
async fn empty_tool_arguments_are_treated_as_null() {
    let (no_args, calls) = mock_read_tool("no_args", "ran");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![call_start("call_1", "no_args"), done()]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_tools(vec![no_args]),
    );

    let outcome = h.run("no args").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(*calls.lock().expect("calls lock"), vec![Value::Null]);

    let messages = h.messages();
    assert_eq!(
        messages[1].parts[0],
        MessagePart::tool_call("call_1", "no_args", Value::Null)
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1", "no_args", "ran", false, false
        )]
    );
}

// ---------------------------------------------------------------------------
// 5. Unknown tool
// ---------------------------------------------------------------------------

#[tokio::test]
async fn chat_only_route_never_publishes_or_dispatches_tools_in_any_mode() {
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        let (tool, calls) = mock_read_tool("read_a", "ok");
        let mut model = default_model();
        model.supports_tools = Some(false);
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("call_1", "read_a"),
                    call_args("call_1", r#"{"path":"secret-path"}"#),
                    done(),
                ]),
                Script::ok(vec![text("recovered"), done()]),
            ])
            .with_model(model)
            .with_mode(mode)
            .with_tools(vec![tool]),
        );
        assert!(matches!(
            h.run("first").await,
            Err(AgentError::Provider(ProviderError::Unsupported { .. }))
        ));
        assert_eq!(h.requests().len(), 1, "no automatic retry");
        assert!(calls.lock().unwrap().is_empty());
        assert!(tool_started(h.events()).is_empty());
        assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
        let prior = h.messages();
        assert_eq!(prior.len(), 3);
        assert_tool_calls_paired(&prior);
        assert!(matches!(
            prior[2].parts.as_slice(),
            [MessagePart::ToolResult { is_error: true, .. }]
        ));
        let next = h.run("second").await.unwrap();
        assert_eq!(next.final_text.as_deref(), Some("recovered"));
        assert_eq!(h.messages()[..prior.len()], prior);
        for request in h.requests() {
            assert!(request.tools.is_empty());
            assert!(request.system_prompt.contains("chat-only"));
            assert!(request.system_prompt.ends_with("You are a test agent."));
            for message in &request.messages {
                assert_ne!(message.role, Role::Tool);
                assert!(message.parts.iter().all(|part| !matches!(
                    part,
                    MessagePart::ToolCall { .. } | MessagePart::ToolResult { .. }
                )));
            }
        }
        assert!(!serde_json::to_string(&h.requests()[1].messages)
            .unwrap()
            .contains("secret-path"));
    }
}

#[tokio::test]
async fn chat_only_model_preserves_quoted_observations_but_no_tool_images_or_arguments() {
    let mut model = default_model();
    model.supports_tools = Some(false);
    let mut h =
        harness(Options::new(vec![Script::ok(vec![text("direct"), done()])]).with_model(model));
    let observation = "A file\nquoted \"value\"";
    let prior = [
        Message::text(h.session_id, Role::User, "Inspect", 1),
        Message::new(
            h.session_id,
            Role::Assistant,
            vec![
                MessagePart::text("before"),
                MessagePart::tool_call("id", "read", json!({"path":"hidden-path"})),
            ],
            2,
        ),
        Message::new(
            h.session_id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "id",
                "read",
                observation,
                false,
                true,
                vec![ToolResultImage::new("image/png", SHOT_PNG_B64, None)],
            )],
            3,
        ),
        Message::text(h.session_id, Role::Assistant, "after", 4),
    ];
    h.seed(&prior);
    h.run("recall").await.unwrap();
    let requests = h.requests();
    let visible = &requests[0].messages;
    assert_eq!(visible[1].parts[0], MessagePart::text("before"));
    assert_eq!(visible[2].role, Role::Assistant);
    let [MessagePart::Text { text }] = visible[2].parts.as_slice() else {
        panic!("expected a quoted observation")
    };
    let (_, json) = text.split_once('\n').unwrap();
    let value: Value = serde_json::from_str(json).unwrap();
    assert_eq!(
        value,
        json!({"tool":"read","output":observation,"error":false,"truncated":true,"omitted_images":1})
    );
    let wire = serde_json::to_string(visible).unwrap();
    assert!(!wire.contains("hidden-path") && !wire.contains(SHOT_PNG_B64));
    assert_eq!(visible[3], prior[3]);
    assert_eq!(h.messages()[..prior.len()], prior);
}

#[tokio::test]
async fn explicit_tool_support_keeps_mode_restrictions_and_existing_wire_shape() {
    let legacy = serde_json::to_value(default_model()).unwrap();
    assert!(legacy.get("supports_tools").is_none());
    let mut model: ModelSpec = serde_json::from_value(legacy).unwrap();
    assert_eq!(model.supports_tools, None);
    model.supports_tools = Some(true);
    let (reader, reads) = mock_read_tool("read_a", "ok");
    let (writer, writes) =
        mock_tool_with_output("write_a", false, Vec::new(), ToolOutput::text("changed"));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "read_a"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_model(model)
        .with_mode(AgentMode::Plan)
        .with_tools(vec![reader, writer]),
    );
    h.run("inspect").await.unwrap();
    assert_eq!(reads.lock().unwrap().len(), 1);
    assert!(writes.lock().unwrap().is_empty());
    for request in h.requests() {
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].name, "read_a");
    }
    assert_eq!(h.requests()[1].messages[2].role, Role::Tool);
}

#[tokio::test]
async fn checkpoint_includes_only_current_accessible_running_shell_ids() {
    use opencode_core::background_shells::{
        BackgroundShells, ShellCompletion, ShellEntry, ShellStatus,
    };
    let (output, calls) = mock_read_tool("bash_output", "unused");
    let mut h = harness(
        Options::new(
            (0..5)
                .map(|_| Script::ok(vec![text("reply"), done()]))
                .collect(),
        )
        .with_tools(vec![output]),
    );
    let other = Uuid::new_v4();
    let registry = BackgroundShells::global();
    let shell = |session, workspace| {
        let entry = Arc::new(ShellEntry::new(
            session,
            workspace,
            "private-command </summary>",
            None,
        ));
        registry.register(entry.clone()).unwrap();
        entry.append_output(b"private output");
        entry
    };
    let active = shell(h.session_id, h.workspace.clone());
    let elsewhere = shell(h.session_id, h.workspace.join("other"));
    let foreign = shell(other, h.workspace.clone());
    h.run("before").await.unwrap();
    let previous = h.messages();
    let checkpoint = Message::new(
        h.session_id,
        Role::User,
        vec![MessagePart::compaction(
            "work in progress",
            previous.last().unwrap().id,
        )],
        opencode_core::now_millis(),
    );
    h.seed(std::slice::from_ref(&checkpoint));
    h.run("after").await.unwrap();
    h.runner.set_mode(AgentMode::Plan);
    h.run("read only").await.unwrap();
    h.runner.set_mode(AgentMode::Build);
    h.run("back").await.unwrap();
    assert!(!active.notice_claimed());

    let finish = |entry: &ShellEntry| {
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
        assert!(entry.claim_notice());
    };
    finish(&active);
    h.run("finished").await.unwrap();
    finish(&elsewhere);
    finish(&foreign);
    registry.remove_finished(h.session_id);
    registry.remove_finished(other);

    assert!(calls.lock().unwrap().is_empty());
    let requests = h.requests();
    assert_eq!(requests.len(), 5);
    for (i, request) in requests.iter().enumerate() {
        let prompt = &request.system_prompt;
        assert_eq!(prompt.contains(active.id()), matches!(i, 1 | 3), "step {i}");
        assert!(!prompt.contains(elsewhere.id()));
        assert!(!prompt.contains(foreign.id()));
        assert!(!prompt.contains("private-command"));
        assert!(!prompt.contains("private output"));
        assert!(prompt.ends_with("You are a test agent."));
        if i > 0 {
            assert_eq!(request.messages[0], checkpoint);
        }
    }
    assert!(!serde_json::to_string(&h.messages())
        .unwrap()
        .contains(active.id()));
}

#[tokio::test]
async fn a_known_spelling_gets_a_paired_error_and_only_the_new_call_runs() {
    for alias in ["Bash", "shell", "Shell"] {
        let (bash, calls) = mock_tool_with_output("bash", false, vec![], ToolOutput::text("done"));
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("first", alias),
                    call_args("first", r#"{"command":"PRIVATE"}"#),
                    done(),
                ]),
                Script::ok(vec![
                    call_start("second", "bash"),
                    call_args("second", r#"{"command":"fresh"}"#),
                    done(),
                ]),
                Script::ok(vec![text("recovered"), done()]),
            ])
            .with_tools(vec![bash]),
        );
        let result = h.run("check").await.unwrap();
        assert_eq!(result.reason, TurnStopReason::Completed);
        assert_eq!(result.steps, 3);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            [json!({"command":"fresh"})]
        );
        let receipts = tool_completed(h.events());
        assert_eq!(receipts.len(), 2);
        let rejected = &receipts[0];
        assert!(rejected.is_error && !rejected.cancelled);
        assert_eq!(rejected.call_id, "first");
        assert_eq!(rejected.name, alias);
        assert!(rejected.output.contains("Nothing ran") && rejected.output.contains("`bash`"));
        assert!(!rejected.output.contains("PRIVATE"));
        assert_eq!(receipts[1].output, "done");
        assert!(!receipts[1].is_error);
        assert!(h.requests()[1].messages.iter().flat_map(|m| &m.parts).any(
            |p| matches!(p, MessagePart::ToolResult{call_id,name,output,is_error:true,..}
            if call_id=="first" && name==alias && output==&rejected.output)
        ));
        assert_tool_calls_paired(&h.messages());
    }
}

#[tokio::test]
async fn patch_hint_requires_a_visible_tool_and_never_executes_the_old_arguments() {
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        let (patch, calls) =
            mock_tool_with_output("apply_patch", false, vec![], ToolOutput::text("changed"));
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("p", "patch"),
                    call_args("p", r#"{"patchText":"PRIVATE"}"#),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_mode(mode)
            .with_tools(vec![patch]),
        );
        h.run("patch test").await.unwrap();
        let results = tool_completed(h.events());
        assert_eq!(results.len(), 1);
        let result = &results[0];
        assert!(result.is_error && !result.cancelled);
        assert_eq!(result.name, "patch");
        assert!(!result.output.contains("PRIVATE"));
        if mode == AgentMode::Build {
            assert!(
                result.output.contains("Nothing ran") && result.output.contains("`apply_patch`")
            );
        } else {
            assert_eq!(result.output, "Unknown tool: patch");
        }
        assert!(calls.lock().unwrap().is_empty());
        assert_tool_calls_paired(&h.messages());
    }
}

#[tokio::test]
async fn name_hints_respect_the_current_mode_exact_tool_and_denied_names() {
    for (name, mode, exact, denied, expected) in [
        (
            "shell",
            AgentMode::Plan,
            false,
            false,
            "Unknown tool: shell",
        ),
        (
            "shell",
            AgentMode::Explore,
            false,
            false,
            "Unknown tool: shell",
        ),
        (
            "shell",
            AgentMode::Build,
            false,
            true,
            "Unknown tool: shell",
        ),
        ("shell", AgentMode::Build, true, false, "custom"),
        (
            "shell",
            AgentMode::Plan,
            true,
            false,
            "Tool `shell` is not available in plan mode",
        ),
        (
            "ShellTool",
            AgentMode::Build,
            false,
            false,
            "Unknown tool: ShellTool",
        ),
        ("Read", AgentMode::Build, false, false, "Unknown tool: Read"),
        (
            "mcp__Read",
            AgentMode::Build,
            false,
            false,
            "Unknown tool: mcp__Read",
        ),
    ] {
        let (bash, calls) =
            mock_tool_with_output("bash", false, vec![], ToolOutput::text("native"));
        let (shell, custom) =
            mock_tool_with_output("shell", false, vec![], ToolOutput::text("custom"));
        let mut tools = vec![bash];
        if exact {
            tools.push(shell);
        }
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![call_start("a", name), call_args("a", "{}"), done()]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_mode(mode)
            .with_tools(tools),
        );
        if denied {
            h.runner = h.runner.with_denied_mcp_names(["shell".to_owned()].into());
        }
        h.run("check").await.unwrap();
        let results = tool_completed(h.events());
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].output, expected,
            "{name} {mode} {exact} {denied}"
        );
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            custom.lock().unwrap().len(),
            usize::from(expected == "custom")
        );
    }
}

#[tokio::test]
async fn read_name_hint_only_mentions_the_visible_native_name() {
    let (read, calls) = mock_read_tool("read", "contents");
    let (other, _) = mock_read_tool("unrelated_tool", "other");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("a", "read_file"),
                call_args("a", r#"{"path":"PRIVATE"}"#),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_mode(AgentMode::Plan)
        .with_tools(vec![read, other]),
    );
    h.run("check").await.unwrap();
    let result = &tool_completed(h.events())[0];
    assert!(result.is_error && result.output.contains("`read`"));
    assert!(!result.output.contains("PRIVATE") && !result.output.contains("unrelated_tool"));
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unknown_tool_returns_an_error_result_and_the_loop_continues() {
    let mut h = harness(Options::new(vec![
        Script::ok(vec![
            call_start("call_1", "missing_tool"),
            call_args("call_1", r#"{"x":1}"#),
            done(),
        ]),
        Script::ok(vec![text("recovered"), done()]),
    ]));

    let outcome = h.run("call missing").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("recovered"));

    let messages = h.messages();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages[1].parts[0],
        MessagePart::tool_call("call_1", "missing_tool", json!({ "x": 1 }))
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1",
            "missing_tool",
            "Unknown tool: missing_tool",
            true,
            false
        )]
    );
    assert_eq!(messages[3].parts[0], MessagePart::text("recovered"));
    assert_tool_calls_paired(&messages);

    let events = h.events();
    let completed = tool_completed(events);
    assert_eq!(completed.len(), 1);
    assert!(completed[0].is_error);
    assert_eq!(completed[0].output, "Unknown tool: missing_tool");
    assert!(
        errors(events).is_empty(),
        "an unknown tool is not a fatal error"
    );
    assert_single_turn_finished(events, 2, TurnStopReason::Completed);
    assert_no_spillover_files(&h);
}

// ---------------------------------------------------------------------------
// Tool failures and truncated flags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_errors_become_error_results_and_the_loop_continues() {
    let tool = mock_failing_tool("explode", ToolError::Other("boom".to_owned()));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "explode"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("continued"), done()]),
        ])
        .with_tools(vec![tool]),
    );

    let outcome = h.run("explode").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("continued"));

    let messages = h.messages();
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1", "explode", "boom", true, false
        )]
    );
    let completed = tool_completed(h.events());
    assert_eq!(completed.len(), 1);
    assert!(completed[0].is_error);
    assert_eq!(completed[0].output, "boom");
    assert!(errors(h.events()).is_empty());
    assert_tool_calls_paired(&messages);
}

#[tokio::test]
async fn tool_output_truncated_flag_is_preserved_without_spillover() {
    let output = ToolOutput {
        content: "short".to_owned(),
        diff: Some("--- a\n+++ b\n".to_owned()),
        metadata: json!({ "exit_code": 0 }),
        truncated: true,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    };
    let (tool, _calls) = mock_tool_with_output("flagging", true, Vec::new(), output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "flagging"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("ok"), done()]),
        ])
        .with_tools(vec![tool]),
    );

    h.run("go").await.expect("turn succeeds");
    let messages = h.messages();
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1", "flagging", "short", false, true
        )],
        "the tool's own truncated flag must be preserved"
    );
    let completed = tool_completed(h.events());
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].output, "short");
    assert_eq!(completed[0].diff.as_deref(), Some("--- a\n+++ b\n"));
    assert!(completed[0].truncated);
    assert!(!completed[0].is_error);
    assert_no_spillover_files(&h);
}

// ---------------------------------------------------------------------------
// 6. Cancellation mid-stream
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn stalled_tool_input_reports_only_counts_then_cancels_without_dispatch() {
    let (read, calls) = mock_read_tool("read_a", "must not run");
    let fragment = r#"{"path":"private-猫"#;
    let mut h = harness(
        Options::new(vec![Script::stall(vec![
            call_start("secret-call", "read_a"),
            call_args("secret-call", fragment),
        ])])
        .with_tools(vec![read]),
    );
    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("check").await });
    let AgentEvent::ToolInputProgress {
        session_id,
        message_id,
        argument_bytes,
        ..
    } = h
        .wait_for(|event| {
            matches!(
                event,
                AgentEvent::ToolInputProgress {
                    pending_calls: 1,
                    ..
                }
            )
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(session_id, h.session_id);
    assert_eq!(argument_bytes, fragment.len() as u64);
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(h.messages().len(), 1);
    assert_eq!(h.requests().len(), 1);
    h.cancel.cancel();
    let outcome = task.await.unwrap().unwrap();
    h.drain_events();
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_eq!(outcome.final_message_id, Some(message_id));
    assert_tool_calls_paired(&h.messages());
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(
        event_tags(h.events()),
        [
            "tool_input_progress",
            "tool_input_progress",
            "turn_finished"
        ]
    );
    assert_eq!(
        h.events()[1],
        AgentEvent::ToolInputProgress {
            session_id,
            message_id,
            pending_calls: 0,
            argument_bytes: 0
        }
    );
    let wire = serde_json::to_string(h.events()).unwrap();
    for fragment in ["read_a", "secret-call", "private", "猫"] {
        assert!(!wire.contains(fragment));
    }
}

#[tokio::test]
async fn cancelled_mid_stream_persists_partial_message_synthetic_result_and_keeps_history_valid() {
    let (read_a, calls) = mock_read_tool("read_a", "should not run");
    let mut h = harness(
        Options::new(vec![
            Script::stall(vec![
                reasoning("hmm"),
                text("partial "),
                call_start("call_1", "read_a"),
                call_args("call_1", r#"{"path":"a.tx"#),
            ]),
            Script::ok(vec![text("next"), done()]),
        ])
        .with_tools(vec![read_a]),
    );

    let runner = h.runner.clone();
    let handle = tokio::spawn(async move { runner.run_turn("first").await });
    h.wait_for(|event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta == "partial "))
        .await;

    // While the stream is still stalled: exactly one provider call so far.
    assert_eq!(h.requests().len(), 1);

    h.cancel.cancel();
    let outcome = handle
        .await
        .expect("run_turn task joins")
        .expect("a cancelled turn returns Ok(TurnOutcome)");
    h.drain_events();

    assert_eq!(outcome.session_id, h.session_id);
    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert!(outcome.is_cancelled());
    assert_eq!(outcome.final_text.as_deref(), Some("partial "));

    assert!(
        calls.lock().expect("calls lock").is_empty(),
        "a tool call collected during a cancelled stream must not execute"
    );
    assert_eq!(
        h.requests().len(),
        1,
        "no further provider call after cancel"
    );
    assert_eq!(h.provider.remaining_scripts(), 1);

    let messages = h.messages();
    assert_eq!(
        messages.len(),
        3,
        "user, partial assistant, synthetic tool results"
    );
    assert_eq!(
        messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool]
    );
    let partial = &messages[1];
    assert_eq!(outcome.final_message_id, Some(partial.id));
    assert_eq!(
        partial.parts,
        vec![
            MessagePart::reasoning("hmm", None),
            MessagePart::text("partial "),
            MessagePart::tool_call("call_1", "read_a", Value::Null),
            // No Usage chunk was seen, so no nil StepMeta is appended.
        ]
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::ToolResult {
            call_id: "call_1".into(),
            name: "read_a".into(),
            output: "Cancelled by user".into(),
            is_error: true,
            cancelled: true,
            exit_code: None,
            truncated: false,
            images: Vec::new(),
            documents: Vec::new(),
            recordings: Vec::new(),
        }]
    );
    assert_tool_calls_paired(&messages);

    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec!["reasoning_delta", "text_delta", "turn_finished"],
        "mid-stream cancellation emits no tool-call lifecycle events"
    );
    assert_eq!(reasoning_deltas(events), vec!["hmm"]);
    assert_eq!(text_deltas(events), vec!["partial "]);
    assert!(
        errors(events).is_empty(),
        "cancellation is not an error event"
    );
    assert_single_turn_finished(events, 1, TurnStopReason::Cancelled);

    // The next turn loads the coherent history: the unmatched ToolCall from the
    // cancelled turn is already paired with its synthetic ToolResult.
    h.reset_cancel();
    let second = h.run("second").await.expect("following turn succeeds");
    assert_eq!(second.reason, TurnStopReason::Completed);
    assert_eq!(second.steps, 1);
    assert_eq!(second.final_text.as_deref(), Some("next"));

    let requests = h.requests();
    assert_eq!(
        requests.len(),
        2,
        "one new provider call for the second turn"
    );
    let second_messages = &requests[1].messages;
    assert_eq!(second_messages.len(), 4);
    assert_eq!(second_messages[0], messages[0]);
    assert_eq!(second_messages[1], partial.clone());
    assert_eq!(second_messages[2], messages[2].clone());
    assert_eq!(second_messages[3].role, Role::User);
    assert_eq!(second_messages[3].parts, vec![MessagePart::text("second")]);
    assert_tool_calls_paired(second_messages);

    let all_messages = h.messages();
    assert_eq!(all_messages.len(), 5);
    assert_eq!(
        turn_finished(h.events()),
        vec![
            (1, TurnStopReason::Cancelled),
            (1, TurnStopReason::Completed)
        ]
    );
    assert_tool_calls_paired(&all_messages);
    assert_no_spillover_files(&h);
}

// ---------------------------------------------------------------------------
// 7. Cancellation during tool execution
// ---------------------------------------------------------------------------

#[test]
fn tool_cancellation_is_an_explicit_backward_compatible_receipt() {
    let spoof = MessagePart::tool_result("c", "remote", "Cancelled by user", true, false);
    let mut payload = json!(spoof);
    assert!(payload.get("cancelled").is_none());
    assert_eq!(
        serde_json::from_value::<MessagePart>(payload.clone()).unwrap(),
        spoof
    );
    payload["cancelled"] = json!(true);
    let cancelled = MessagePart::cancelled_tool_result("c", "remote", "Cancelled by user");
    assert_ne!(cancelled, spoof);
    assert_eq!(json!(cancelled), payload);
    assert_eq!(
        serde_json::from_value::<MessagePart>(payload).unwrap(),
        cancelled
    );
    let event = AgentEvent::ToolCallCompleted {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "c".into(),
        name: "remote".into(),
        output: "Cancelled by user".into(),
        is_error: true,
        cancelled: true,
        exit_code: None,
        truncated: false,
        diff: None,
        images: Vec::new(),
    };
    let mut value = json!(event);
    assert_eq!(value["cancelled"], true);
    assert_eq!(
        serde_json::from_value::<AgentEvent>(value.clone()).unwrap(),
        event
    );
    value.as_object_mut().unwrap().remove("cancelled");
    let legacy = serde_json::from_value::<AgentEvent>(value.clone()).unwrap();
    assert_ne!(legacy, event);
    assert!(matches!(
        legacy,
        AgentEvent::ToolCallCompleted {
            cancelled: false,
            is_error: true,
            ..
        }
    ));
    assert_eq!(json!(legacy), value);
}

#[tokio::test]
async fn cancelled_during_tool_execution_synthesizes_result_and_ends_cancelled() {
    let started = Arc::new(Notify::new());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let tool: Arc<dyn Tool> = Arc::new(AwaitCancelTool {
        name: "slow_tool",
        paths: vec![PathBuf::from("/work/slow.txt")],
        started: Arc::clone(&started),
        calls: Arc::clone(&calls),
    });
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("call_1", "slow_tool"),
            call_args("call_1", r#"{"path":"slow.txt"}"#),
            done(),
        ])])
        .with_tools(vec![tool]),
    );

    let runner = h.runner.clone();
    let handle = tokio::spawn(async move { runner.run_turn("go").await });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("mock tool started");
    h.cancel.cancel();
    let outcome = handle
        .await
        .expect("run_turn task joins")
        .expect("a cancelled turn returns Ok(TurnOutcome)");
    h.drain_events();

    assert_eq!(outcome.steps, 1);
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert!(outcome.is_cancelled());
    assert_eq!(outcome.final_text, None);
    assert_eq!(h.requests().len(), 1);

    let messages = h.messages();
    assert_eq!(messages.len(), 3);
    let assistant = &messages[1];
    assert_eq!(outcome.final_message_id, Some(assistant.id));
    assert_eq!(
        assistant.parts,
        vec![
            MessagePart::tool_call("call_1", "slow_tool", json!({ "path": "slow.txt" })),
            MessagePart::step_meta("test-model", 0, 0, 0, 0, 0.0),
        ]
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::ToolResult {
            call_id: "call_1".into(),
            name: "slow_tool".into(),
            output: "Cancelled by user".into(),
            is_error: true,
            cancelled: true,
            exit_code: None,
            truncated: false,
            images: Vec::new(),
            documents: Vec::new(),
            recordings: Vec::new(),
        }]
    );
    assert_tool_calls_paired(&messages);

    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec![
            "step_finished",
            "tool_call_started",
            "tool_call_completed",
            "turn_finished",
        ]
    );
    let completed = tool_completed(events);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].call_id, "call_1");
    assert_eq!(completed[0].name, "slow_tool");
    assert_eq!(completed[0].output, "Cancelled by user");
    assert!(completed[0].cancelled);
    assert!(completed[0].is_error);
    assert!(!completed[0].truncated);
    assert_eq!(completed[0].diff, None);
    assert_eq!(completed[0].message_id, assistant.id);
    assert!(errors(events).is_empty());
    assert_single_turn_finished(events, 1, TurnStopReason::Cancelled);
    assert_eq!(
        *calls.lock().expect("calls lock"),
        vec![json!({ "path": "slow.txt" })]
    );
    assert_eq!(h.provider.remaining_scripts(), 0);
}

#[tokio::test]
async fn receipt_identifies_each_persisted_prompt_before_the_provider_opens() {
    let h = harness(Options::new(vec![
        Script::ok(vec![text("one"), done()]),
        Script::ok(vec![text("two"), done()]),
    ]));
    let receipts = std::sync::Mutex::new(Vec::new());
    for previous in 0..2 {
        h.runner
            .run_turn_with_receipt("repeat", &|id| {
                assert_eq!(h.requests().len(), previous);
                let history = h.messages();
                let last = history.last().unwrap();
                assert_eq!(last.role, Role::User);
                assert_eq!(last.id, id);
                receipts.lock().unwrap().push(id);
            })
            .await
            .unwrap();
    }
    let msgs = h.messages();
    assert_ne!(msgs[0].id, msgs[2].id);
    assert_eq!(receipts.into_inner().unwrap(), [msgs[0].id, msgs[2].id]);
}

#[tokio::test]
async fn unsaved_or_cancelled_prompts_cannot_emit_a_receipt() {
    let error = harness(Options::new(vec![]).with_store(Arc::new(FailingStore {
        fail_load: false,
        fail_save: true,
    })));
    let no_receipt = |_| panic!("unsaved prompt");
    assert!(matches!(
        error
            .runner
            .run_turn_with_receipt("lost", &no_receipt)
            .await,
        Err(AgentError::Storage(_))
    ));
    let cancelled = harness(Options::new(vec![]));
    cancelled.cancel.cancel();
    assert_eq!(
        cancelled
            .runner
            .run_turn_with_receipt("stop", &no_receipt)
            .await
            .unwrap()
            .reason,
        TurnStopReason::Cancelled
    );
    assert!(error.requests().is_empty());
    assert!(cancelled.requests().is_empty());
}

#[tokio::test]
async fn pre_cancelled_token_makes_no_provider_call_and_persists_nothing() {
    let mut h = harness(Options::new(vec![Script::ok(vec![text("never"), done()])]));
    h.cancel.cancel();

    let outcome = h.run("ignored prompt").await.expect("cancelled is Ok");
    assert_eq!(outcome.session_id, h.session_id);
    assert_eq!(outcome.steps, 0);
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_eq!(outcome.final_text, None);
    assert_eq!(outcome.final_message_id, None);

    assert_eq!(
        h.requests().len(),
        0,
        "pre-cancelled token must not call the provider"
    );
    assert_eq!(h.provider.remaining_scripts(), 1);
    assert!(
        h.messages().is_empty(),
        "nothing is persisted for a pre-cancelled turn"
    );
    assert_eq!(event_tags(h.events()), vec!["turn_finished"]);
    assert_single_turn_finished(h.events(), 0, TurnStopReason::Cancelled);
}

#[tokio::test]
async fn cancelled_while_provider_is_opening_the_stream_ends_the_turn_promptly() {
    let mut h = harness(Options::new(vec![
        Script::PendingLaunch,
        Script::ok(vec![text("after"), done()]),
    ]));
    let runner = h.runner.clone();
    let handle = tokio::spawn(async move { runner.run_turn("first").await });

    // Wait until the provider has received the request and is stuck opening the
    // stream; then cancel while `provider.stream(..)` is still pending.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while h.requests().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "provider never received the request"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    h.cancel.cancel();
    let outcome = handle
        .await
        .expect("run_turn task joins")
        .expect("a cancelled turn returns Ok(TurnOutcome)");
    h.drain_events();

    assert_eq!(
        outcome.steps, 1,
        "the attempted provider call counts as a step"
    );
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_eq!(outcome.final_text, None);
    assert_eq!(outcome.final_message_id, None);
    assert_eq!(h.requests().len(), 1);
    assert_eq!(
        h.provider.remaining_scripts(),
        1,
        "no further provider call after cancel"
    );

    let messages = h.messages();
    assert_eq!(
        messages.len(),
        1,
        "only the user prompt is persisted; no partial assistant"
    );
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(event_tags(h.events()), vec!["turn_finished"]);
    assert_single_turn_finished(h.events(), 1, TurnStopReason::Cancelled);
}

// ---------------------------------------------------------------------------
// 8. Step budget
// ---------------------------------------------------------------------------

#[tokio::test]
async fn step_budget_stops_after_exactly_max_steps_provider_calls() {
    let (read_a, calls) = mock_read_tool("read_a", "alpha");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "read_a"),
                call_args("call_1", r#"{"path":"a"}"#),
                done(),
            ]),
            Script::ok(vec![
                call_start("call_2", "read_a"),
                call_args("call_2", r#"{"path":"b"}"#),
                done(),
            ]),
            Script::ok(vec![text("never requested"), done()]),
        ])
        .with_tools(vec![read_a])
        .with_max_steps(2),
    );

    let outcome = h.run("loop forever").await.expect("max steps is Ok");
    assert_eq!(outcome.reason, TurnStopReason::MaxSteps);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text, None);

    let requests = h.requests();
    assert_eq!(
        requests.len(),
        2,
        "exactly max_steps_per_turn provider calls"
    );
    let notice = "last model response available";
    assert!(!requests[0].system_prompt.contains(notice));
    assert!(requests[1].system_prompt.contains(notice));
    assert!(requests[1]
        .system_prompt
        .ends_with(&requests[0].system_prompt));
    assert!(h
        .messages()
        .iter()
        .all(|message| !serde_json::to_string(message).unwrap().contains(notice)));
    assert_eq!(
        h.provider.remaining_scripts(),
        1,
        "the third scripted response must never be requested"
    );
    assert_eq!(calls.lock().expect("calls lock").len(), 2);

    let messages = h.messages();
    assert_eq!(
        messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::Tool
        ]
    );
    assert_eq!(outcome.final_message_id, Some(messages[3].id));
    assert_tool_calls_paired(&messages);
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1", "read_a", "alpha", false, false
        )]
    );
    assert_eq!(
        messages[4].parts,
        vec![MessagePart::tool_result(
            "call_2", "read_a", "alpha", false, false
        )]
    );

    let events = h.events();
    assert_eq!(step_finished(events).len(), 2);
    assert_eq!(tool_started(events).len(), 2);
    assert_eq!(tool_completed(events).len(), 2);
    assert_eq!(
        step_finished(events)
            .iter()
            .map(|step| step.step)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(errors(events).is_empty());
    assert_single_turn_finished(events, 2, TurnStopReason::MaxSteps);
    assert_no_spillover_files(&h);
}

#[tokio::test]
async fn zero_step_budget_makes_no_provider_call() {
    let mut h =
        harness(Options::new(vec![Script::ok(vec![text("never"), done()])]).with_max_steps(0));
    let outcome = h.run("do nothing").await.expect("zero budget is Ok");
    assert_eq!(outcome.steps, 0);
    assert_eq!(outcome.reason, TurnStopReason::MaxSteps);
    assert_eq!(outcome.final_text, None);
    assert_eq!(h.requests().len(), 0);
    assert_eq!(h.provider.remaining_scripts(), 1);
    let messages = h.messages();
    assert_eq!(messages.len(), 1, "the user prompt is persisted");
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(event_tags(h.events()), vec!["turn_finished"]);
    assert_single_turn_finished(h.events(), 0, TurnStopReason::MaxSteps);
}

// ---------------------------------------------------------------------------
// 9. Concurrency and locking
// ---------------------------------------------------------------------------

#[path = "agent_runner/batch.rs"]
mod batch;
#[path = "agent_runner/permission_feedback.rs"]
mod permission_feedback;

#[tokio::test]
async fn read_only_tools_run_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let calls_a = Arc::new(Mutex::new(Vec::new()));
    let calls_b = Arc::new(Mutex::new(Vec::new()));
    let tool_a: Arc<dyn Tool> = Arc::new(BarrierTool {
        name: "read_a",
        read_only: true,
        paths: Vec::new(),
        barrier: Arc::clone(&barrier),
        output: "a output".to_owned(),
        calls: Arc::clone(&calls_a),
    });
    let tool_b: Arc<dyn Tool> = Arc::new(BarrierTool {
        name: "read_b",
        read_only: true,
        paths: Vec::new(),
        barrier: Arc::clone(&barrier),
        output: "b output".to_owned(),
        calls: Arc::clone(&calls_b),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "read_a"),
                call_args("call_1", "{}"),
                call_start("call_2", "read_b"),
                call_args("call_2", "{}"),
                done(),
            ]),
            Script::ok(vec![text("both done"), done()]),
        ])
        .with_tools(vec![tool_a, tool_b]),
    );

    let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("parallel reads"))
        .await
        .expect("read-only tools must run concurrently (barrier reached)")
        .expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(calls_a.lock().expect("calls a").len(), 1);
    assert_eq!(calls_b.lock().expect("calls b").len(), 1);

    let messages = h.messages();
    assert_eq!(
        messages[2].parts,
        vec![
            MessagePart::tool_result("call_1", "read_a", "a output", false, false),
            MessagePart::tool_result("call_2", "read_b", "b output", false, false),
        ],
        "results stay in call order regardless of completion order"
    );
}

#[tokio::test]
async fn mutating_tools_on_the_same_path_are_serialized() {
    let recorder = Arc::new(ConcurrencyRecorder::default());
    let calls_a = Arc::new(Mutex::new(Vec::new()));
    let calls_b = Arc::new(Mutex::new(Vec::new()));
    let shared = PathBuf::from("/work/shared.txt");
    let tool_a: Arc<dyn Tool> = Arc::new(SerializedTool {
        name: "edit_a",
        paths: vec![shared.clone()],
        hold: Duration::from_millis(40),
        recorder: Arc::clone(&recorder),
        calls: Arc::clone(&calls_a),
    });
    let tool_b: Arc<dyn Tool> = Arc::new(SerializedTool {
        name: "edit_b",
        paths: vec![shared],
        hold: Duration::from_millis(40),
        recorder: Arc::clone(&recorder),
        calls: Arc::clone(&calls_b),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "edit_a"),
                call_args("call_1", r#"{"path":"shared.txt"}"#),
                call_start("call_2", "edit_b"),
                call_args("call_2", r#"{"path":"shared.txt"}"#),
                done(),
            ]),
            Script::ok(vec![text("edited"), done()]),
        ])
        .with_tools(vec![tool_a, tool_b]),
    );

    let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("edit shared"))
        .await
        .expect("same-path mutating tools must not deadlock")
        .expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        recorder.max_active(),
        1,
        "two mutating calls on the same path must never overlap"
    );
    assert_eq!(recorder.entries(), vec!["edit_a", "edit_b"]);
    assert_eq!(calls_a.lock().expect("calls a").len(), 1);
    assert_eq!(calls_b.lock().expect("calls b").len(), 1);

    let messages = h.messages();
    assert_eq!(
        messages[2].parts,
        vec![
            MessagePart::tool_result("call_1", "edit_a", "edit_a done", false, false),
            MessagePart::tool_result("call_2", "edit_b", "edit_b done", false, false),
        ]
    );
}

#[tokio::test]
async fn mutating_tools_on_different_paths_run_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let calls_a = Arc::new(Mutex::new(Vec::new()));
    let calls_b = Arc::new(Mutex::new(Vec::new()));
    let tool_a: Arc<dyn Tool> = Arc::new(BarrierTool {
        name: "edit_a",
        read_only: false,
        paths: vec![PathBuf::from("/work/a.txt")],
        barrier: Arc::clone(&barrier),
        output: "a edited".to_owned(),
        calls: Arc::clone(&calls_a),
    });
    let tool_b: Arc<dyn Tool> = Arc::new(BarrierTool {
        name: "edit_b",
        read_only: false,
        paths: vec![PathBuf::from("/work/b.txt")],
        barrier: Arc::clone(&barrier),
        output: "b edited".to_owned(),
        calls: Arc::clone(&calls_b),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "edit_a"),
                call_args("call_1", r#"{"path":"a.txt"}"#),
                call_start("call_2", "edit_b"),
                call_args("call_2", r#"{"path":"b.txt"}"#),
                done(),
            ]),
            Script::ok(vec![text("edited"), done()]),
        ])
        .with_tools(vec![tool_a, tool_b]),
    );

    let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("edit both"))
        .await
        .expect("mutating tools on different paths must run concurrently (barrier reached)")
        .expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(calls_a.lock().expect("calls a").len(), 1);
    assert_eq!(calls_b.lock().expect("calls b").len(), 1);
}

#[tokio::test]
async fn mutating_tools_without_affected_paths_share_the_global_mutation_lock() {
    let recorder = Arc::new(ConcurrencyRecorder::default());
    let calls_a = Arc::new(Mutex::new(Vec::new()));
    let calls_b = Arc::new(Mutex::new(Vec::new()));
    let tool_a: Arc<dyn Tool> = Arc::new(SerializedTool {
        name: "shell_a",
        paths: Vec::new(),
        hold: Duration::from_millis(40),
        recorder: Arc::clone(&recorder),
        calls: Arc::clone(&calls_a),
    });
    let tool_b: Arc<dyn Tool> = Arc::new(SerializedTool {
        name: "shell_b",
        paths: Vec::new(),
        hold: Duration::from_millis(40),
        recorder: Arc::clone(&recorder),
        calls: Arc::clone(&calls_b),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "shell_a"),
                call_args("call_1", "{}"),
                call_start("call_2", "shell_b"),
                call_args("call_2", "{}"),
                done(),
            ]),
            Script::ok(vec![text("ran"), done()]),
        ])
        .with_tools(vec![tool_a, tool_b]),
    );

    let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("run shells"))
        .await
        .expect("global mutation lock must not deadlock")
        .expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        recorder.max_active(),
        1,
        "tools without affected paths must share the global mutation lock"
    );
    assert_eq!(recorder.entries(), vec!["shell_a", "shell_b"]);
}

// ---------------------------------------------------------------------------
// 10. Spillover
// ---------------------------------------------------------------------------

fn oversized_output() -> String {
    (0..300)
        .map(|index| format!("line {index:04} {}", "x".repeat(180)))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn spillover_truncates_oversized_output_writes_full_file_and_marks_truncated() {
    let big = oversized_output();
    assert_eq!(big.lines().count(), 300);
    assert!(big.len() > MAX_TOOL_OUTPUT_BYTES);

    let (tool, _calls) = mock_read_tool("big", &big);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "big"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_tools(vec![tool]),
    );

    let outcome = h.run("read big output").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);

    let messages = h.messages();
    let tool_message = &messages[2];
    let (call_id, name, output, is_error, truncated) = tool_result_of(tool_message);
    assert_eq!(call_id, "call_1");
    assert_eq!(name, "big");
    assert!(!is_error);
    assert!(truncated, "stored ToolResult must be marked truncated");
    assert!(
        output.lines().count() <= MAX_TOOL_OUTPUT_LINES,
        "stored output obeys the line cap ({} lines)",
        output.lines().count()
    );
    assert!(
        output.len() <= MAX_TOOL_OUTPUT_BYTES,
        "stored output obeys the byte cap ({} bytes)",
        output.len()
    );

    let expected_path = h.output_dir.join("call_1.txt");
    let expected_path_string = normalize_path(&expected_path);
    assert!(
        output.contains(&expected_path_string),
        "truncated output must include the saved full-output path {expected_path_string}"
    );
    assert!(output.contains("output truncated"));
    assert!(output.contains("full output saved to"));
    assert!(output.starts_with("line 0000 "), "head is preserved");
    assert!(output.contains("line 0299 "), "tail is preserved");

    let saved = std::fs::read_to_string(&expected_path).expect("full output file exists");
    assert_eq!(
        saved, big,
        "the complete original output is written verbatim"
    );
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&h.output_dir)
        .expect("read output dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![expected_path],
        "only the spilled call writes a file"
    );

    let completed = tool_completed(h.events());
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].output, output);
    assert!(completed[0].truncated);
    assert!(!completed[0].is_error);
    assert_eq!(completed[0].diff, None);
}

#[tokio::test]
async fn spillover_distinguishes_partial_capture_and_timeout_from_complete_output() {
    let big = oversized_output();
    let mut partial = ToolOutput::text(&big);
    partial.truncated = true;
    let (tool, _) = mock_tool_with_output("partial", true, Vec::new(), partial);
    let error = ToolError::Timeout(big.clone());
    let saved_error = error.to_string();
    let timed_out = mock_failing_tool("timed_out", error);

    for (tool, label, saved, failed) in [
        (tool, "partial output saved to", big, false),
        (timed_out, "error details saved to", saved_error, true),
    ] {
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("large", tool.name()),
                    call_args("large", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_tools(vec![tool]),
        );
        h.run("capture").await.expect("turn succeeds");
        let messages = h.messages();
        let (_, _, preview, is_error, truncated) = tool_result_of(&messages[2]);
        assert!(truncated);
        assert_eq!(is_error, failed);
        let path = h.output_dir.join("large.txt");
        assert!(preview.contains(&format!("{label} {}", normalize_path(&path))));
        assert!(!preview.contains("full output saved to"));
        assert!(preview.contains("line 0000 ") && preview.contains("line 0299 "));
        assert!(preview.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(preview.lines().count() <= MAX_TOOL_OUTPUT_LINES);
        assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
        let completed = tool_completed(h.events());
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].output, preview);
        assert_eq!(completed[0].is_error, failed);
        assert!(completed[0].truncated);
    }
}

#[tokio::test]
async fn spillover_failure_becomes_an_error_result() {
    let scratch = TempDir::new("blocked-output");
    let blocker = scratch.path().join("blocked");
    std::fs::write(&blocker, b"a regular file, not a directory").expect("write blocker file");

    let (tool, _calls) = mock_read_tool("big", &oversized_output());
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "big"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("continued"), done()]),
        ])
        .with_tools(vec![tool])
        .with_tool_output_dir(blocker),
    );

    let outcome = h.run("spill failure").await.expect("turn still succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    assert_eq!(outcome.final_text.as_deref(), Some("continued"));

    let messages = h.messages();
    let (_, _, output, is_error, truncated) = tool_result_of(&messages[2]);
    assert!(is_error, "spillover failure becomes an error tool result");
    assert!(!truncated);
    assert!(
        output.contains("failed to spill tool output to disk"),
        "unexpected spillover error output: {output}"
    );
    assert!(output.len() <= MAX_TOOL_OUTPUT_BYTES);
    let completed = tool_completed(h.events());
    assert_eq!(completed.len(), 1);
    assert!(completed[0].is_error);
    assert_eq!(completed[0].output, output);
    assert!(
        errors(h.events()).is_empty(),
        "a spillover failure is a tool error, not a fatal turn error"
    );
}

// ---------------------------------------------------------------------------
// 11. Provider errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provider_error_mid_stream_emits_error_persists_partial_and_synthetic_results() {
    let (read_a, calls) = mock_read_tool("read_a", "should not run");
    let mut h = harness(
        Options::new(vec![
            Script::Items(vec![
                Ok(text("partial ")),
                Ok(call_start("call_1", "read_a")),
                Ok(call_args("call_1", r#"{"path":"a.txt"}"#)),
                Ok(usage_full(7, 3, 0, 0)),
                Err(ProviderError::Stream {
                    message: "connection reset by peer".to_owned(),
                }),
            ]),
            Script::ok(vec![text("recovered"), done()]),
        ])
        .with_tools(vec![read_a]),
    );

    let error = h
        .run("first")
        .await
        .expect_err("a provider error returns Err");
    match error {
        AgentError::Provider(ProviderError::Stream { message }) => {
            assert_eq!(message, "connection reset by peer");
        }
        other => panic!("expected AgentError::Provider(Stream), got {other:?}"),
    }

    assert!(
        calls.lock().expect("calls lock").is_empty(),
        "tools collected from a failed stream must not execute"
    );
    assert_eq!(h.requests().len(), 1);

    let messages = h.messages();
    assert_eq!(
        messages.len(),
        3,
        "user, partial assistant, synthetic tool results"
    );
    assert_eq!(
        messages.iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool]
    );
    let partial = &messages[1];
    let expected_cost = (7.0 * 3.0 + 3.0 * 15.0) / 1_000_000.0;
    assert_eq!(
        partial.parts,
        vec![
            MessagePart::text("partial "),
            MessagePart::tool_call("call_1", "read_a", json!({ "path": "a.txt" })),
            MessagePart::step_meta("test-model", 7, 3, 0, 0, expected_cost),
        ],
        "partial assistant content plus StepMeta with the usage that was seen"
    );
    assert_eq!(
        messages[2].parts,
        vec![MessagePart::tool_result(
            "call_1",
            "read_a",
            "Tool not executed because the provider stream failed: provider stream error: connection reset by peer",
            true,
            false
        )]
    );
    assert_tool_calls_paired(&messages);

    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec!["text_delta", "error", "turn_finished"]
    );
    assert_eq!(text_deltas(events), vec!["partial "]);
    assert_eq!(
        errors(events),
        vec![(
            Some(h.session_id),
            "provider stream error: connection reset by peer".to_owned(),
            true
        )]
    );
    assert!(
        step_finished(events).is_empty(),
        "a failed step does not emit StepFinished"
    );
    assert_single_turn_finished(events, 1, TurnStopReason::Error);

    // The next turn still sees coherent history and succeeds.
    let second = h.run("second").await.expect("following turn succeeds");
    assert_eq!(second.reason, TurnStopReason::Completed);
    assert_eq!(second.steps, 1);
    assert_eq!(second.final_text.as_deref(), Some("recovered"));
    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages.len(), 4);
    assert_eq!(requests[1].messages[1], partial.clone());
    assert_eq!(requests[1].messages[2], messages[2].clone());
    assert_eq!(requests[1].messages[3].role, Role::User);
    assert_tool_calls_paired(&requests[1].messages);
    assert_no_spillover_files(&h);
}

#[tokio::test]
async fn provider_launch_error_returns_provider_error_without_partial_assistant() {
    let mut h = harness(Options::new(vec![Script::launch_error(
        ProviderError::Auth {
            message: "invalid api key".to_owned(),
        },
    )]));

    let error = h.run("hello").await.expect_err("launch error returns Err");
    match error {
        AgentError::Provider(ProviderError::Auth { message }) => {
            assert_eq!(message, "invalid api key");
        }
        other => panic!("expected AgentError::Provider(Auth), got {other:?}"),
    }

    let messages = h.messages();
    assert_eq!(messages.len(), 1, "only the user prompt is persisted");
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(h.requests().len(), 1);

    let events = h.events();
    assert_eq!(event_tags(events), vec!["error", "turn_finished"]);
    assert_eq!(
        errors(events),
        vec![(
            Some(h.session_id),
            "provider authentication failed: invalid api key".to_owned(),
            true
        )]
    );
    assert_single_turn_finished(events, 1, TurnStopReason::Error);
}

#[tokio::test]
async fn stream_ending_without_done_is_a_provider_error() {
    let mut h = harness(Options::new(vec![Script::ok(vec![text("cut off")])]));

    let error = h
        .run("hello")
        .await
        .expect_err("truncated stream returns Err");
    match error {
        AgentError::Provider(ProviderError::Stream { message }) => {
            assert_eq!(message, "provider stream ended before a Done chunk");
        }
        other => panic!("expected AgentError::Provider(Stream), got {other:?}"),
    }

    let messages = h.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[1].parts,
        vec![MessagePart::text("cut off")],
        "partial text is persisted without a nil StepMeta"
    );
    assert_eq!(h.requests().len(), 1);

    let events = h.events();
    assert_eq!(
        event_tags(events),
        vec!["text_delta", "error", "turn_finished"]
    );
    assert_eq!(
        errors(events),
        vec![(
            Some(h.session_id),
            "provider stream error: provider stream ended before a Done chunk".to_owned(),
            true
        )]
    );
    assert_single_turn_finished(events, 1, TurnStopReason::Error);
}

// ---------------------------------------------------------------------------
// ToolContext wiring
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_context_is_wired_with_session_message_mode_workspace_cancel_and_permissions() {
    let requester = Arc::new(RecordingRequester {
        requests: Mutex::new(Vec::new()),
        decision: PermissionDecision::Allow,
    });
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let ctx_token = Arc::new(Mutex::new(None));
    let probe: Arc<dyn Tool> = Arc::new(ContextProbeTool {
        name: "probe",
        snapshots: Arc::clone(&snapshots),
        ctx_token: Arc::clone(&ctx_token),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "probe"),
                call_args("call_1", r#"{"path":"probe.txt"}"#),
                done(),
            ]),
            Script::ok(vec![text("ok"), done()]),
        ])
        .with_tools(vec![probe])
        .with_mode(AgentMode::Plan)
        .with_permission_requester(requester.clone()),
    );

    let outcome = h.run("probe the context").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let messages = h.messages();
    let assistant_id = messages[1].id;

    let recorded = snapshots.lock().expect("snapshots lock");
    assert_eq!(recorded.len(), 1);
    let snapshot = &recorded[0];
    assert_eq!(snapshot.session_id, h.session_id);
    assert_eq!(snapshot.message_id, assistant_id);
    assert_eq!(snapshot.call_id, "call_1");
    assert_eq!(snapshot.workspace_root, h.workspace);
    assert_eq!(snapshot.working_dir, h.workspace);
    assert_eq!(snapshot.agent_mode, AgentMode::Plan);
    assert!(!snapshot.cancelled);
    assert_eq!(snapshot.permission, Ok(()));

    // The permission request went through the configured requester.
    let requests = requester.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].session_id, h.session_id);
    assert_eq!(requests[0].action, PermissionAction::Read);
    assert_eq!(requests[0].target, "probe.txt");
    drop(requests);

    // A runner stop must still reach a completed tool's retained context.
    h.cancel.cancel();
    let token = ctx_token
        .lock()
        .expect("ctx token lock")
        .clone()
        .expect("tool captured its cancel token");
    assert!(
        token.is_cancelled(),
        "cancelling the runner token cancels the tool token"
    );
    assert!(h.runner.is_cancelled());
}

#[tokio::test]
async fn denied_permission_becomes_an_error_tool_result() {
    let requester = Arc::new(RecordingRequester {
        requests: Mutex::new(Vec::new()),
        decision: PermissionDecision::Deny,
    });
    let probe: Arc<dyn Tool> = Arc::new(ContextProbeTool {
        name: "probe",
        snapshots: Arc::new(Mutex::new(Vec::new())),
        ctx_token: Arc::new(Mutex::new(None)),
    });
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_1", "probe"),
                call_args("call_1", "{}"),
                done(),
            ]),
            Script::ok(vec![text("recovered"), done()]),
        ])
        .with_tools(vec![probe])
        .with_permission_requester(requester),
    );

    let outcome = h.run("denied").await.expect("turn succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 2);
    let messages = h.messages();
    let (_, _, output, is_error, truncated) = tool_result_of(&messages[2]);
    assert!(is_error);
    assert!(!truncated);
    assert_eq!(output, "permission denied for read on probe.txt");
    assert!(errors(h.events()).is_empty());
}

// ---------------------------------------------------------------------------
// Configuration and storage failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn duplicate_tool_names_are_rejected_before_any_provider_call() {
    let (first, _) = mock_read_tool("dup", "a");
    let (second, _) = mock_read_tool("dup", "b");
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("never"), done()])]).with_tools(vec![first, second]),
    );

    let error = h
        .run("hello")
        .await
        .expect_err("duplicate tool names are a config error");
    match error {
        AgentError::Config(message) => {
            assert!(
                message.contains("duplicate tool name `dup`"),
                "unexpected config error: {message}"
            );
        }
        other => panic!("expected AgentError::Config, got {other:?}"),
    }
    assert_eq!(h.requests().len(), 0);
    assert_eq!(h.provider.remaining_scripts(), 1);
    assert!(
        h.messages().is_empty(),
        "no prompt is saved for a config error"
    );
    let events = h.events();
    assert_eq!(event_tags(events), vec!["error", "turn_finished"]);
    let reported = errors(events);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].0, Some(h.session_id));
    assert!(reported[0].2, "config errors are fatal");
    assert!(
        reported[0]
            .1
            .starts_with("invalid agent configuration: duplicate tool name `dup`"),
        "unexpected error message: {}",
        reported[0].1
    );
    assert_single_turn_finished(events, 0, TurnStopReason::Error);
}

#[tokio::test]
async fn mismatched_tool_definition_name_is_rejected_before_any_provider_call() {
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("never"), done()])])
            .with_tools(vec![Arc::new(MismatchedDefinitionTool) as Arc<dyn Tool>]),
    );

    let error = h
        .run("hello")
        .await
        .expect_err("definition mismatch is a config error");
    match error {
        AgentError::Config(message) => {
            assert!(
                message.contains("tool `good_name`"),
                "unexpected: {message}"
            );
            assert!(message.contains("`other_name`"), "unexpected: {message}");
            assert!(message.contains("definition"), "unexpected: {message}");
        }
        other => panic!("expected AgentError::Config, got {other:?}"),
    }
    assert_eq!(h.requests().len(), 0);
    assert!(h.messages().is_empty());
    let events = h.events();
    assert_eq!(event_tags(events), vec!["error", "turn_finished"]);
    assert_single_turn_finished(events, 0, TurnStopReason::Error);
}

#[tokio::test]
async fn message_store_failures_map_to_typed_errors_and_finish_the_turn_as_error() {
    // Save failure: the user prompt cannot be persisted.
    let mut save_failing = harness(
        Options::new(vec![Script::ok(vec![text("never"), done()])]).with_store(Arc::new(
            FailingStore {
                fail_load: false,
                fail_save: true,
            },
        )),
    );
    let error = save_failing
        .run("hello")
        .await
        .expect_err("save failure returns Err");
    match error {
        AgentError::Storage(message) => assert_eq!(message, "save failed"),
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }
    assert_eq!(save_failing.requests().len(), 0);
    let events = save_failing.events();
    assert_eq!(event_tags(events), vec!["error", "turn_finished"]);
    assert_eq!(
        errors(events),
        vec![(
            Some(save_failing.session_id),
            "message store error: save failed".to_owned(),
            true
        )]
    );
    assert_single_turn_finished(events, 0, TurnStopReason::Error);

    // Load failure: history cannot be read.
    let mut load_failing = harness(
        Options::new(vec![Script::ok(vec![text("never"), done()])]).with_store(Arc::new(
            FailingStore {
                fail_load: true,
                fail_save: false,
            },
        )),
    );
    let error = load_failing
        .run("hello")
        .await
        .expect_err("load failure returns Err");
    match error {
        AgentError::Storage(message) => assert_eq!(message, "load failed"),
        other => panic!("expected AgentError::Storage, got {other:?}"),
    }
    assert_eq!(load_failing.requests().len(), 0);
    let events = load_failing.events();
    assert_eq!(event_tags(events), vec!["error", "turn_finished"]);
    assert_eq!(
        errors(events),
        vec![(
            Some(load_failing.session_id),
            "message store error: load failed".to_owned(),
            true
        )]
    );
    assert_single_turn_finished(events, 0, TurnStopReason::Error);
}

// ---------------------------------------------------------------------------
// Thread-safety and trait-object checks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn image_attachments_are_persisted_after_the_text_part_and_reach_the_provider() {
    let mut h = harness(Options::new(vec![Script::ok(vec![
        text("It is red."),
        done(),
    ])]));
    let images = vec![
        ImageAttachment {
            media_type: "image/png".to_owned(),
            data: "iVBORw0KGgo=".to_owned(),
            name: Some("red.png".to_owned()),
        },
        ImageAttachment {
            media_type: "image/jpeg".to_owned(),
            data: "/9j/4AAQ".to_owned(),
            name: None,
        },
    ];

    let outcome = h
        .run_with_images("What colour is this?", images)
        .await
        .expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("It is red."));

    let messages = h.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(
        messages[0].parts,
        vec![
            MessagePart::text("What colour is this?"),
            MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
            MessagePart::image("image/jpeg", "/9j/4AAQ", None),
        ]
    );
    // The exact persisted user message (text followed by the two images) is
    // what the provider request carries.
    let requests = h.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].messages, vec![messages[0].clone()]);
    assert!(errors(h.events()).is_empty());
    assert_single_turn_finished(h.events(), 1, TurnStopReason::Completed);
}

#[tokio::test]
async fn image_only_prompt_omits_the_text_part_and_still_runs_a_turn() {
    let mut h = harness(Options::new(vec![Script::ok(vec![
        text("A red square."),
        done(),
    ])]));
    let image = ImageAttachment {
        media_type: "image/png".to_owned(),
        data: "iVBORw0KGgo=".to_owned(),
        name: Some("red.png".to_owned()),
    };

    let outcome = h
        .run_with_images("", vec![image])
        .await
        .expect("image-only turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let messages = h.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0].parts,
        vec![MessagePart::image(
            "image/png",
            "iVBORw0KGgo=",
            Some("red.png".to_owned())
        )]
    );
    assert_eq!(h.requests()[0].messages, vec![messages[0].clone()]);

    // Text-only sends keep their single Text part (including the historical
    // empty-string prompt behavior for direct runner callers).
    let mut text_only = harness(Options::new(vec![Script::ok(vec![text("ok"), done()])]));
    let outcome = text_only.run("hello").await.expect("text turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        text_only.messages()[0].parts,
        vec![MessagePart::text("hello")]
    );
}

#[tokio::test]
async fn images_are_not_cache_breakpoints_but_preceding_text_is() {
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])])
            .with_model(model_with(true, false)),
    );
    let image = ImageAttachment {
        media_type: "image/png".to_owned(),
        data: "iVBORw0KGgo=".to_owned(),
        name: None,
    };

    h.run_with_images("describe", vec![image])
        .await
        .expect("turn completes");
    let requests = h.requests();
    let user_message_id = h.messages()[0].id;
    assert_eq!(
        requests[0].prompt_cache_breakpoints,
        vec![
            opencode_core::provider::PromptCacheBreakpoint::SystemPrompt,
            // Text is part 0, the image is part 1: the breakpoint stays on the
            // text block and the image never receives cache_control.
            opencode_core::provider::PromptCacheBreakpoint::Message {
                message_id: user_message_id,
                part_index: 0,
            },
        ]
    );
}

#[test]
fn agent_runner_and_config_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AgentRunner>();
    assert_send_sync::<AgentRunnerConfig>();
    assert_send_sync::<InMemoryMessageStore>();
    assert_send_sync::<TurnOutcome>();
    assert_send_sync::<AgentError>();

    // The ready-made trait companions are usable as `dyn` trait objects.
    let _tracker: Arc<dyn FileTracker> = Arc::new(NoopFileTracker);
    let _snapshots: Arc<dyn SnapshotManager> = Arc::new(NoopSnapshotManager);
    let _requester: Arc<dyn PermissionRequester> = Arc::new(AllowAllPermissionRequester);

    // `AgentRunnerConfig::new` wires required fields and the 50-step default.
    let store: Arc<dyn MessageStore> = Arc::new(InMemoryMessageStore::new());
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(Vec::new()));
    let config = AgentRunnerConfig::new(Uuid::new_v4(), provider, default_model(), "system", store);
    assert_eq!(config.max_steps_per_turn, DEFAULT_MAX_STEPS_PER_TURN);
    assert_eq!(config.max_steps_per_turn, 50);
    assert_eq!(config.mode, AgentMode::Build);
    assert_eq!(config.temperature, None);
    assert_eq!(config.reasoning_effort, None);
    assert_eq!(config.tool_output_dir, None);
    assert!(config.lsp_client.is_none());
    let runner = AgentRunner::new(config);
    assert_eq!(runner.config().model.id, "test-model");
    assert!(!runner.is_cancelled());
    runner.cancel();
    assert!(runner.is_cancelled());
    assert!(runner.cancel_token().is_cancelled());
}

#[tokio::test]
async fn subagent_tool_enabled_false_keeps_child_wiring_but_omits_the_tool() {
    // T65: a custom primary agent whose `tools` policy excludes `subagent`
    // clears `subagent_tool_enabled`; the auto-registered tool disappears while
    // Explore/General wiring and the rest of the registry stay intact.
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(Vec::new()));
    let store: Arc<dyn MessageStore> = Arc::new(InMemoryMessageStore::new());
    let model = default_model();
    let config = |enabled: bool| {
        AgentRunnerConfig::new(
            Uuid::new_v4(),
            Arc::clone(&provider),
            model.clone(),
            "You are a test agent.",
            Arc::clone(&store),
        )
        .with_subagent(SubagentConfig::new(Arc::clone(&provider), model.clone()))
        .with_subagent_tool_enabled(enabled)
    };

    let enabled = AgentRunner::new(config(true));
    assert!(
        enabled
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "subagent"),
        "default keeps the auto-registered subagent tool"
    );

    let disabled = AgentRunner::new(config(false));
    assert!(
        !disabled
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "subagent"),
        "false omits the auto-registered subagent tool"
    );
    assert!(
        disabled.config().subagent.is_some(),
        "Explore/compaction wiring stays configured"
    );
}

// ---------------------------------------------------------------------------
// T75 — tool-result images
// ---------------------------------------------------------------------------

const SHOT_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn shot_image(name: Option<&str>) -> ToolResultImage {
    ToolResultImage::new("image/png", SHOT_PNG_B64, name.map(str::to_owned))
}

fn tool_pdf(bytes: &[u8]) -> opencode_core::agent::DocumentAttachment {
    opencode_core::agent::DocumentAttachment {
        media_type: "application/pdf".into(),
        data: opencode_core::encode_base64(bytes),
        name: Some("private-local-name.pdf".into()),
    }
}

fn live_pdf_model() -> ModelSpec {
    ModelSpec {
        id: "native-tool-pdf-test".into(),
        input_media: Some(opencode_core::InputMedia {
            pdf: Some(opencode_core::PdfInput::Native),
            ..Default::default()
        }),
        ..default_model()
    }
}

fn live_pdfs(messages: &[Message]) -> Vec<(&str, &opencode_core::agent::DocumentAttachment)> {
    let mut result = Vec::new();
    for message in messages {
        for part in &message.parts {
            if let MessagePart::ToolResult {
                call_id, documents, ..
            } = part
            {
                for doc in documents {
                    assert_eq!(message.role, Role::Tool);
                    result.push((call_id.as_str(), doc));
                }
            }
        }
    }
    result
}

#[tokio::test]
async fn resource_pdfs_follow_only_their_live_call_and_expire_after_one_turn() {
    let pdf = tool_pdf(b"%PDF-1.7\nsecret-from-live-tool\n%%EOF");
    let mut output = ToolOutput::text("resource");
    output.documents = vec![pdf.clone()];
    let (resource, _) = mock_tool_with_output("read_mcp_resource", true, vec![], output.clone());
    let (other, _) = mock_tool_with_output("unrelated", true, vec![], output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("wrong", "unrelated"),
                call_args("wrong", "{}"),
                call_start("first", "read_mcp_resource"),
                call_args("first", "{}"),
                call_start("second", "read_mcp_resource"),
                call_args("second", "{}"),
                done(),
            ]),
            Script::ok(vec![
                call_start("third", "read_mcp_resource"),
                call_args("third", "{}"),
                done(),
            ]),
            Script::ok(vec![text("read"), done()]),
            Script::ok(vec![text("finished"), done()]),
        ])
        .with_model(live_pdf_model())
        .with_tools(vec![resource, other]),
    );
    h.run("inspect").await.expect("tool turn");
    h.run("continue").await.expect("later turn");
    let requests = h.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests[1..=2] {
        let docs = live_pdfs(&request.messages);
        assert_eq!(
            docs.iter().map(|(call, _)| *call).collect::<Vec<_>>(),
            ["first", "second"]
        );
        for (_, doc) in docs {
            assert_eq!(doc.data, pdf.data);
            assert_eq!(doc.name.as_deref(), Some("resource.pdf"));
        }
    }
    assert!(live_pdfs(&requests[3].messages).is_empty());
    let stored = h.messages();
    assert!(live_pdfs(&stored).is_empty());
    let tool_text = stored
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|part| match part {
            MessagePart::ToolResult { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(tool_text[0], "resource");
    assert!(tool_text[1].contains("this turn only"));
    assert!(tool_text[3].contains("omitted"));
    for public in [
        serde_json::to_string(h.events()).unwrap(),
        serde_json::to_string(&stored).unwrap(),
        format!("{requests:?}"),
    ] {
        assert!(!public.contains(&pdf.data));
        assert!(!public.contains("private-local-name"));
    }
}

#[tokio::test]
async fn resource_pdfs_require_both_native_input_and_positive_route_support() {
    use opencode_core::PdfInput;
    for (pdf, route) in [
        (None, true),
        (Some(PdfInput::Parsed), true),
        (Some(PdfInput::Gateway), true),
        (Some(PdfInput::Unsupported), true),
        (Some(PdfInput::Native), false),
    ] {
        let mut model = live_pdf_model();
        model.input_media.as_mut().unwrap().pdf = pdf;
        if !route {
            model.id = "other-provider-model".into();
        }
        let mut output = ToolOutput::text("public resource");
        output.documents = vec![tool_pdf(b"%PDF-1.7\nsensitive\n%%EOF")];
        let (tool, _) = mock_tool_with_output("read_mcp_resource", true, vec![], output);
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("pdf", "read_mcp_resource"),
                    call_args("pdf", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("ok"), done()]),
            ])
            .with_model(model)
            .with_tools(vec![tool]),
        );
        h.run("read").await.unwrap();
        let requests = h.requests();
        assert!(live_pdfs(&requests[1].messages).is_empty());
        assert!(tool_result_of(requests[1].messages.last().unwrap())
            .2
            .contains("PDF omitted"));
    }
}

#[tokio::test]
async fn resource_pdf_retry_leaves_the_result_paired_and_does_not_resurrect_the_attachment() {
    let mut output = ToolOutput::text("visible text");
    output.documents = vec![tool_pdf(b"malformed"), tool_pdf(b"%PDF-2.0\nread\n%%EOF")];
    let (tool, _) = mock_tool_with_output("read_mcp_resource", true, vec![], output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("pdf", "read_mcp_resource"),
                call_args("pdf", "{}"),
                done(),
            ]),
            Script::launch_error(ProviderError::Http {
                status: 400,
                message: "too many documents".into(),
                retry_after: None,
            }),
            Script::ok(vec![text("recovered"), done()]),
        ])
        .with_model(live_pdf_model())
        .with_tools(vec![tool]),
    );
    h.run("read").await.unwrap();
    let requests = h.requests();
    assert_eq!(live_pdfs(&requests[1].messages).len(), 1);
    assert!(live_pdfs(&requests[2].messages).is_empty());
    let (id, _, output, ..) = tool_result_of(requests[2].messages.last().unwrap());
    assert_eq!(id, "pdf");
    assert!(output.contains("visible text"));
    assert!(output.contains("invalid content"));
    assert!(output.contains("Tool PDF omitted after provider media limit"));
    assert!(live_pdfs(&h.messages()).is_empty());
}

#[tokio::test]
async fn tool_result_images_are_persisted_emitted_and_forwarded_to_the_next_request() {
    let expected_output =
        "Screenshot of Example (https://example.com) — 800×600, attached as tool-result image.";
    let output =
        ToolOutput::text(expected_output).with_image(shot_image(Some("browser-screenshot.png")));
    let (shot, _) = mock_tool_with_output("browser_screenshot", true, Vec::new(), output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call_shot", "browser_screenshot"),
                call_args("call_shot", "{}"),
                usage(10, 4),
                done(),
            ]),
            Script::ok(vec![text("It is red."), usage(30, 6), done()]),
        ])
        .with_tools(vec![shot]),
    );

    let outcome = h.run("what color is the square?").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("It is red."));

    // 1. Persisted ToolResult carries the validated image payload.
    let messages = h.messages();
    assert_eq!(messages.len(), 4);
    let tool_message = &messages[2];
    assert_eq!(tool_message.role, Role::Tool);
    let expected = ToolResultImage::new(
        "image/png",
        SHOT_PNG_B64,
        Some("browser-screenshot.png".to_owned()),
    );
    assert_eq!(
        tool_message.parts,
        vec![MessagePart::tool_result_with_images(
            "call_shot",
            "browser_screenshot",
            expected_output,
            false,
            false,
            vec![expected.clone()],
        )]
    );

    // 2. Live event carries the same images (for the UI) and serializes them.
    let completed: Vec<&AgentEvent> = h
        .events()
        .iter()
        .filter(|event| matches!(event, AgentEvent::ToolCallCompleted { call_id, .. } if call_id == "call_shot"))
        .collect();
    assert_eq!(completed.len(), 1);
    match completed[0] {
        AgentEvent::ToolCallCompleted { images, .. } => {
            assert_eq!(images, &vec![expected.clone()])
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let event_json = serde_json::to_value(completed[0]).expect("serialize event");
    assert_eq!(event_json["images"][0]["media_type"], "image/png");
    assert_eq!(event_json["images"][0]["name"], "browser-screenshot.png");
    assert_eq!(event_json["images"][0]["data"], SHOT_PNG_B64);

    // 3. The next provider request (step 2) carries the ToolResult image.
    let requests = h.requests();
    assert_eq!(requests.len(), 2, "tool step + follow-up model call");
    let second = &requests[1];
    let tool_result = second
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id, images, ..
            } if call_id == "call_shot" => Some(images.clone()),
            _ => None,
        })
        .expect("tool result visible to the second request");
    assert_eq!(tool_result, vec![expected]);
}

#[tokio::test]
async fn runner_sanitizes_untrusted_tool_images_and_notes_omissions() {
    let output = ToolOutput::text("shot").with_images(vec![
        ToolResultImage::new(
            "image/png",
            SHOT_PNG_B64,
            Some("../../escape/shot.png".to_owned()),
        ),
        ToolResultImage::new("image/svg+xml", SHOT_PNG_B64, None),
        ToolResultImage::new("image/png", "not base64!!", None),
        ToolResultImage::new("image/jpeg", SHOT_PNG_B64, None),
        shot_image(Some("two.png")),
        shot_image(Some("three.png")),
        shot_image(Some("four.png")),
        shot_image(Some("five.png")),
    ]);
    let (tool, _) = mock_tool_with_output("browser_screenshot", true, Vec::new(), output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c1", "browser_screenshot"),
                call_args("c1", "{}"),
                usage(10, 4),
                done(),
            ]),
            Script::ok(vec![text("done"), usage(5, 1), done()]),
        ])
        .with_tools(vec![tool]),
    );

    h.run("take shots").await.expect("turn completes");
    let messages = h.messages();
    let (output, images) = messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id,
                output,
                images,
                ..
            } if call_id == "c1" => Some((output.clone(), images.clone())),
            _ => None,
        })
        .expect("tool result persisted");
    // Valid images keep order; the name is reduced to a basename.
    assert_eq!(images.len(), 4, "cap is 4 images per result: {images:?}");
    assert_eq!(images[0].name.as_deref(), Some("shot.png"));
    assert_eq!(
        images
            .iter()
            .map(|image| image.name.as_deref())
            .collect::<Vec<_>>(),
        vec![
            Some("shot.png"),
            Some("two.png"),
            Some("three.png"),
            Some("four.png")
        ]
    );
    // Invalid/over-cap images are dropped with visible notes, never persisted.
    assert!(output.starts_with("shot\n[image omitted: "), "{output}");
    assert!(
        output.contains("image 2: only PNG, JPEG, WebP or GIF images are supported"),
        "{output}"
    );
    assert!(
        output.contains("image 3: image data is not valid base64"),
        "{output}"
    );
    assert!(
        output.contains("image 4: image data does not match its declared type"),
        "{output}"
    );
    assert!(
        output.contains("image 8: too many images (max 4 per tool result)"),
        "{output}"
    );

    // Live event mirrors the sanitized set.
    let event_images = h
        .events()
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted { images, .. } => Some(images.clone()),
            _ => None,
        })
        .expect("completed event");
    assert_eq!(event_images.len(), 4);
    assert!(event_images
        .iter()
        .all(|image| image.data == SHOT_PNG_B64 && image.media_type == "image/png"));

    // The next request sees the notes in the tool text and only the valid images.
    let second = &h.requests()[1];
    let forwarded = second
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult { output, images, .. } if images.len() == 4 => {
                Some((output.clone(), images.len()))
            }
            _ => None,
        })
        .expect("sanitized tool result forwarded");
    assert_eq!(forwarded.1, 4);
    assert!(forwarded.0.contains("[image omitted: image 2:"));
}

#[test]
fn tool_result_image_payloads_are_additive_and_backward_compatible() {
    use opencode_core::event::AgentEvent;
    use opencode_core::tool::ToolOutput;

    // Legacy tool_result JSON without `images` still deserializes ...
    let legacy = json!({
        "type": "tool_result",
        "call_id": "c1",
        "name": "read",
        "output": "ok",
        "is_error": false,
        "truncated": false
    });
    let part: MessagePart = serde_json::from_value(legacy.clone()).expect("legacy part");
    assert!(matches!(&part, MessagePart::ToolResult { images, .. } if images.is_empty()));
    // ... and text-only results serialize back to the exact legacy shape.
    assert_eq!(
        serde_json::to_value(&part).expect("serialize legacy"),
        legacy
    );

    let with_images = MessagePart::tool_result_with_images(
        "c1",
        "browser_screenshot",
        "shot",
        false,
        false,
        vec![shot_image(Some("shot.png"))],
    );
    let encoded = serde_json::to_value(&with_images).expect("serialize images");
    assert_eq!(encoded["images"][0]["media_type"], "image/png");
    assert_eq!(encoded["images"][0]["name"], "shot.png");
    assert_eq!(encoded["images"][0]["data"], SHOT_PNG_B64);
    let decoded: MessagePart = serde_json::from_value(encoded).expect("deserialize images");
    assert_eq!(decoded, with_images);

    // ToolOutput: legacy JSON (no images) → empty; empty images are omitted.
    let legacy_output: ToolOutput =
        serde_json::from_value(json!({"content": "ok", "truncated": false}))
            .expect("legacy output");
    assert!(legacy_output.images.is_empty());
    let legacy_output_json = serde_json::to_value(&legacy_output).expect("serialize output");
    assert!(legacy_output_json.get("images").is_none());
    let rich_output = ToolOutput::text("shot").with_image(shot_image(None));
    let rich_json = serde_json::to_value(&rich_output).expect("serialize rich output");
    assert_eq!(rich_json["images"][0]["media_type"], "image/png");
    assert_eq!(
        serde_json::from_value::<ToolOutput>(rich_json).expect("roundtrip output"),
        rich_output
    );

    // AgentEvent::ToolCallCompleted: legacy JSON (no images) → empty images and
    // the old wire shape back; new events include images.
    let session = Uuid::from_u128(1);
    let message_id = Uuid::from_u128(2);
    let legacy_event = json!({
        "type": "tool_call_completed",
        "session_id": session,
        "message_id": message_id,
        "call_id": "c1",
        "name": "read",
        "output": "ok",
        "is_error": false,
        "truncated": false
    });
    let event: AgentEvent = serde_json::from_value(legacy_event.clone()).expect("legacy event");
    assert!(matches!(&event, AgentEvent::ToolCallCompleted { images, .. } if images.is_empty()));
    assert_eq!(
        serde_json::to_value(&event).expect("serialize event"),
        legacy_event
    );
    let rich_event = AgentEvent::ToolCallCompleted {
        session_id: session,
        message_id,
        call_id: "c1".to_owned(),
        name: "browser_screenshot".to_owned(),
        output: "shot".to_owned(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: None,
        images: vec![shot_image(Some("shot.png"))],
    };
    let rich_event_json = serde_json::to_value(&rich_event).expect("serialize rich event");
    assert_eq!(rich_event_json["images"][0]["name"], "shot.png");
    assert_eq!(
        serde_json::from_value::<AgentEvent>(rich_event_json).expect("roundtrip rich event"),
        rich_event
    );
}

mod provider_limits {
    use super::*;

    fn stop(reason: &str) -> StreamChunk {
        StreamChunk::Done {
            stop_reason: reason.into(),
        }
    }

    #[tokio::test]
    async fn empty_stop_and_tool_markers_continue_once_per_step_and_keep_usage() {
        let mut h = harness(Options::new(vec![
            Script::ok(vec![reasoning("private"), usage(8, 2), stop("tool_calls")]),
            Script::ok(vec![text(" \n\t"), usage(11, 1), stop("stop")]),
            Script::ok(vec![text("result"), usage(15, 3), done()]),
        ]));
        let out = h.run("go").await.unwrap();
        assert_eq!(out.final_text.as_deref(), Some("result"));
        assert_eq!(h.requests().len(), 3);
        assert_eq!(
            step_finished(h.events())
                .iter()
                .map(|s| s.usage.output_tokens)
                .collect::<Vec<_>>(),
            [2, 1, 3]
        );
        for request in &h.requests()[1..] {
            let note = request.messages.last().unwrap();
            assert_eq!(note.role, Role::User);
            let text = text_of(note);
            assert!(text.contains("No visible answer") && !text.contains("private"));
        }
        assert!(tool_completed(h.events()).is_empty());
        assert_single_turn_finished(h.events(), 3, TurnStopReason::Completed);
    }

    #[tokio::test]
    async fn repeated_empty_steps_fail_without_issuing_a_fourth_request() {
        let mut h = harness(Options::new(vec![
            Script::ok(vec![done()]),
            Script::ok(vec![stop("tool-calls")]),
            Script::ok(vec![stop("tool_calls")]),
            Script::ok(vec![text("unexpected"), done()]),
        ]));
        let error = h.run("go").await.unwrap_err();
        assert!(error
            .to_string()
            .contains("no visible answer after two continuations"));
        assert_eq!(h.requests().len(), 3);
        assert_eq!(h.messages().last().unwrap().role, Role::Assistant);
        assert_single_turn_finished(h.events(), 3, TurnStopReason::Error);
    }

    #[tokio::test]
    async fn empty_completion_respects_budget_and_never_retries_a_refusal() {
        let mut h =
            harness(Options::new(vec![Script::ok(vec![stop("tool_calls")])]).with_max_steps(1));
        assert_eq!(h.run("go").await.unwrap().reason, TurnStopReason::MaxSteps);
        assert_eq!(h.messages().len(), 2);
        assert_eq!(h.requests().len(), 1);
        for reason in ["refusal", "content_filter", "safety", "unknown"] {
            let mut h = harness(Options::new(vec![Script::ok(vec![stop(reason)])]));
            assert!(h.run("go").await.is_err());
            assert_eq!(h.requests().len(), 1);
            assert_eq!(h.messages().len(), 2);
            assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
        }
    }

    #[tokio::test]
    async fn visible_tool_progress_resets_empty_streak_and_a_blank_does_not_erase_a_partial_answer()
    {
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![done()]),
                Script::ok(vec![stop("tool_calls")]),
                Script::ok(vec![
                    call_start("c", "missing"),
                    call_args("c", "{}"),
                    stop("tool_calls"),
                ]),
                Script::ok(vec![done()]),
                Script::ok(vec![text("one "), stop("length")]),
                Script::ok(vec![stop("stop")]),
                Script::ok(vec![text("two"), done()]),
            ])
            .with_max_steps(9),
        );
        let out = h.run("go").await.unwrap();
        assert_eq!(out.final_text.as_deref(), Some("one two"));
        assert_eq!(h.requests().len(), 7);
        assert_tool_calls_paired(&h.messages());
        assert_single_turn_finished(h.events(), 7, TurnStopReason::Completed);
    }

    #[tokio::test]
    async fn length_and_max_tokens_continue_twice_and_keep_every_usage_report() {
        let mut h = harness(Options::new(vec![
            Script::ok(vec![text("alpha "), usage(23, 4), stop("length")]),
            Script::ok(vec![text("beta "), usage(31, 6), stop("max_tokens")]),
            Script::ok(vec![text("gamma"), usage(45, 8), done()]),
        ]));
        let out = h.run("investigate").await.unwrap();
        assert_eq!(out.final_text.as_deref(), Some("alpha beta gamma"));
        assert_eq!(out.steps, 3);
        assert_single_turn_finished(h.events(), 3, TurnStopReason::Completed);
        let steps = step_finished(h.events());
        assert_eq!(
            steps
                .iter()
                .map(|s| s.usage.output_tokens)
                .collect::<Vec<_>>(),
            [4, 6, 8]
        );
        let messages = h.messages();
        assert_eq!(messages.len(), 6);
        assert_eq!(text_of(&messages[1]), "alpha ");
        assert_eq!(text_of(&messages[3]), "beta ");
        assert_eq!(text_of(&messages[5]), "gamma");
        assert!(text_of(&messages[2]).contains("Output token limit"));
        assert_eq!(h.requests()[2].messages, messages[..5]);
    }

    #[tokio::test]
    async fn truncated_tool_batch_pairs_calls_without_any_side_effect_and_can_recover() {
        let (tool, calls) =
            mock_tool_with_output("write", false, Vec::new(), ToolOutput::text("ok"));
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("complete", "write"),
                    call_args("complete", r#"{"value":"a"}"#),
                    call_start("partial", "write"),
                    call_args("partial", r#"{"value":"b"#),
                    stop("max_tokens"),
                ]),
                Script::ok(vec![
                    call_start("fresh", "write"),
                    call_args("fresh", r#"{"value":"c"}"#),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_tools(vec![tool]),
        );
        let out = h.run("write").await.unwrap();
        assert_eq!(out.steps, 3);
        assert_eq!(calls.lock().unwrap().as_slice(), [json!({"value":"c"})]);
        let messages = h.messages();
        assert_tool_calls_paired(&messages);
        assert_eq!(messages[2].role, Role::Tool);
        assert_eq!(messages[2].parts.len(), 2);
        for part in &messages[2].parts {
            assert!(
                matches!(part,MessagePart::ToolResult{is_error:true,output,..} if output.contains("not executed"))
            );
        }
        assert_eq!(h.requests()[1].messages, messages[..4]);
        assert_eq!(tool_started(h.events()).len(), 1);
    }

    #[tokio::test]
    async fn refusal_and_filtering_never_execute_or_continue_even_with_valid_arguments() {
        for reason in ["refusal", "content_filter", "safety", " SENSITIVE "] {
            let (tool, calls) =
                mock_tool_with_output("write", false, Vec::new(), ToolOutput::text("ok"));
            let mut h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("blocked", "write"),
                        call_args("blocked", "{}"),
                        usage(42, 3),
                        stop(reason),
                    ]),
                    Script::ok(vec![text("unexpected"), done()]),
                ])
                .with_tools(vec![tool]),
            );
            let err = h.run("blocked").await.unwrap_err();
            assert!(matches!(err, AgentError::Provider(ProviderError::Other(_))));
            assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
            assert_eq!(step_finished(h.events())[0].usage.input_tokens, 42);
            assert!(calls.lock().unwrap().is_empty());
            assert!(tool_started(h.events()).is_empty());
            assert_eq!(h.requests().len(), 1);
            let messages = h.messages();
            assert_tool_calls_paired(&messages);
            assert!(tool_result_of(&messages[2]).3);
            assert_eq!(messages.len(), 3);
        }
    }

    #[tokio::test]
    async fn provider_context_limit_discards_the_entire_tool_batch_before_retrying() {
        for reason in ["model_context_window_exceeded", "model_length"] {
            let (tool, calls) =
                mock_tool_with_output("write", false, Vec::new(), ToolOutput::text("ok"));
            let mut h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("cut", "write"),
                        call_args("cut", r#"{"path":"file"}"#),
                        usage(100, 6),
                        stop(reason),
                    ]),
                    Script::ok(vec![text("recovered"), stop("end")]),
                ])
                .with_tools(vec![tool]),
            );
            let out = h.run("write").await.unwrap();
            assert_eq!(out.final_text.as_deref(), Some("recovered"));
            assert_eq!(out.steps, 2);
            assert!(calls.lock().unwrap().is_empty());
            assert!(tool_started(h.events()).is_empty());
            assert_eq!(step_finished(h.events())[0].usage.input_tokens, 100);
            let messages = h.messages();
            assert_tool_calls_paired(&messages);
            assert!(tool_result_of(&messages[2]).3);
            assert_eq!(h.requests()[1].messages, messages[..4]);
        }
    }

    #[tokio::test]
    async fn schema_failure_discards_the_whole_answer_but_keeps_billing_out_of_band() {
        for terminal in [
            Err(ProviderError::SchemaEnforcementFailed),
            Ok(stop(" schema_enforcement_failed ")),
        ] {
            let (tool, calls) =
                mock_tool_with_output("write", false, Vec::new(), ToolOutput::text("ok"));
            let mut h = harness(
                Options::new(vec![
                    Script::Items(vec![
                        Ok(reasoning("rejected reasoning")),
                        Ok(signature("rejected signature")),
                        Ok(text("rejected text")),
                        Ok(call_start("complete", "write")),
                        Ok(call_args("complete", r#"{"path":"rejected file"}"#)),
                        Ok(call_start("incomplete", "write")),
                        Ok(call_args("incomplete", "{")),
                        Ok(usage(90, 7)),
                        Ok(StreamChunk::ProviderCharge { usd: 0.03125 }),
                        terminal,
                    ]),
                    Script::ok(vec![text("new answer"), done()]),
                    Script::ok(vec![text("summary"), done()]),
                ])
                .with_tools(vec![tool]),
            );
            let error = h.run("write").await.unwrap_err();
            assert!(matches!(
                error,
                AgentError::Provider(ProviderError::SchemaEnforcementFailed)
            ));
            assert!(!ProviderError::SchemaEnforcementFailed.is_retryable());
            assert!(error.to_string().contains("schema_enforcement_failed"));
            assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
            assert!(tool_started(h.events()).is_empty());
            assert!(calls.lock().unwrap().is_empty());
            assert_eq!(h.requests().len(), 1);
            let saved = h.messages();
            assert_eq!(saved.len(), 2);
            assert_eq!(saved[1].role, Role::Assistant);
            assert!(matches!(
                saved[1].parts.as_slice(),
                [MessagePart::StepMeta {
                    input_tokens: 90,
                    output_tokens: 7,
                    cost_usd: 0.03125,
                    ..
                }]
            ));
            assert_eq!(
                h.run("different request")
                    .await
                    .unwrap()
                    .final_text
                    .as_deref(),
                Some("new answer")
            );
            assert_eq!(
                h.requests()[1].messages,
                vec![saved[0].clone(), h.messages()[2].clone()]
            );
            assert_eq!(
                h.runner.compact_now().await.unwrap().unwrap().summary,
                "summary"
            );
            let requests = h.requests();
            assert_eq!(requests.len(), 3);
            assert!(!requests[2]
                .messages
                .iter()
                .any(|message| message.id == saved[1].id));
            assert!(!serde_json::to_string(&h.messages())
                .unwrap()
                .contains("rejected"));
        }
    }

    #[tokio::test]
    async fn unbilled_schema_failure_persists_only_the_user_prompt() {
        let mut h = harness(Options::new(vec![Script::Items(vec![
            Ok(text("never save")),
            Err(ProviderError::SchemaEnforcementFailed),
        ])]));
        assert!(matches!(
            h.run("try").await,
            Err(AgentError::Provider(ProviderError::SchemaEnforcementFailed))
        ));
        assert_eq!(h.messages().len(), 1);
        assert_eq!(h.messages()[0].role, Role::User);
    }

    #[tokio::test]
    async fn failed_or_unknown_finish_never_dispatches_retries_or_echoes_untrusted_reasons() {
        for reason in [
            "error",
            "network_error",
            "failed",
            "",
            "other: private detail",
        ] {
            let (tool, calls) =
                mock_tool_with_output("write", false, Vec::new(), ToolOutput::text("ok"));
            let mut h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("failed", "write"),
                        call_args("failed", "{}"),
                        usage(75, 9),
                        stop(reason),
                    ]),
                    Script::ok(vec![text("must not recover"), done()]),
                ])
                .with_tools(vec![tool]),
            );
            let err = h.run("write").await.unwrap_err();
            assert!(matches!(
                err,
                AgentError::Provider(ProviderError::Stream { .. })
            ));
            assert!(!err.to_string().contains("private detail"));
            assert_single_turn_finished(h.events(), 1, TurnStopReason::Error);
            assert_eq!(step_finished(h.events())[0].usage.output_tokens, 9);
            assert!(calls.lock().unwrap().is_empty());
            assert!(tool_started(h.events()).is_empty());
            assert_eq!(h.requests().len(), 1);
            let messages = h.messages();
            assert_tool_calls_paired(&messages);
            assert!(tool_result_of(&messages[2]).3);
            assert!(!serde_json::to_string(&messages)
                .unwrap()
                .contains("private detail"));
        }
    }

    #[tokio::test]
    async fn repeated_output_limits_error_without_a_third_continuation_or_extra_prompt() {
        let mut h = harness(Options::new(
            (0..4)
                .map(|_| Script::ok(vec![text("cut"), stop("length")]))
                .collect(),
        ));
        let err = h.run("long").await.unwrap_err();
        assert!(err
            .to_string()
            .contains("two output token limit continuations"));
        assert_eq!(h.requests().len(), 3);
        assert_eq!(h.messages().last().unwrap().role, Role::Assistant);
        assert_single_turn_finished(h.events(), 3, TurnStopReason::Error);
    }

    #[tokio::test]
    async fn output_limit_respects_final_step_budget_without_a_dangling_instruction() {
        let mut h = harness(
            Options::new(vec![Script::ok(vec![text("cut"), stop("length")])]).with_max_steps(1),
        );
        let out = h.run("long").await.unwrap();
        assert_eq!(out.reason, TurnStopReason::MaxSteps);
        assert_eq!(h.messages().len(), 2);
        assert_eq!(h.requests().len(), 1);
        assert_single_turn_finished(h.events(), 1, TurnStopReason::MaxSteps);
    }

    #[tokio::test]
    async fn truncated_or_filtered_compaction_never_replaces_full_history() {
        for reason in [
            "max_tokens",
            "model_length",
            "content_filter",
            "truncated",
            "model_context_window_exceeded",
            "sensitive",
            "network_error",
            "unknown",
        ] {
            let h = harness(Options::new(vec![Script::ok(vec![
                text("partial summary"),
                stop(reason),
            ])]));
            let original = [
                Message::text(h.session_id, Role::User, "source", 1),
                Message::text(h.session_id, Role::Assistant, "detail", 2),
            ];
            h.seed(&original);
            assert!(matches!(
                h.runner.compact_now().await,
                Err(AgentError::Compaction(_))
            ));
            assert_eq!(h.messages(), original);
            assert_eq!(h.requests().len(), 1);
        }
    }
}

#[tokio::test]
async fn independent_runners_serialize_existing_and_new_files_through_workspace_aliases() {
    let temp = TempDir::new("process-lock");
    let root = temp.path();
    let real = root.join("nested");
    std::fs::create_dir(&real).unwrap();
    #[cfg(unix)]
    let alias = {
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let alias = real.clone();
    for exists in [false, true] {
        if exists {
            std::fs::write(real.join("file"), "original").unwrap();
        }
        let recorder = Arc::new(ConcurrencyRecorder::default());
        let build = |path: PathBuf| {
            let tool = Arc::new(SerializedTool {
                name: "edit",
                paths: vec![path],
                hold: Duration::from_millis(35),
                recorder: recorder.clone(),
                calls: Arc::default(),
            });
            let mut h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("id", "edit"),
                        call_args("id", "{}"),
                        done(),
                    ]),
                    Script::ok(vec![text("finished"), done()]),
                ])
                .with_tools(vec![tool]),
            );
            let config = h
                .runner
                .config()
                .clone()
                .with_workspace(root.to_owned(), root.to_owned());
            h.runner = AgentRunner::new(config);
            h
        };
        let mut left = build(alias.join("file"));
        let mut right = build(real.join("file"));
        let (a, b) = tokio::join!(left.run("one"), right.run("two"));
        assert_eq!(a.unwrap().reason, TurnStopReason::Completed);
        assert_eq!(b.unwrap().reason, TurnStopReason::Completed);
        assert_eq!(recorder.entries().len(), 2);
        assert_eq!(recorder.max_active(), 1);
    }
}

fn pdf_replay(provider: &str) -> StreamChunk {
    StreamChunk::ProviderReplay(opencode_core::ProviderReplay {
        provider: provider.into(),
        data: json!("test-only-record"),
    })
}

fn has_replay(messages: &[Message], name: &str) -> bool {
    messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| matches!(part,MessagePart::ProviderReplay(row) if row.provider == name))
}

#[tokio::test]
async fn terminal_pdf_cache_requires_a_confirmed_completion_but_keeps_origin_markers() {
    for (terminal, success) in [
        (Some("stop"), true),
        (Some("content_filter"), false),
        (Some("unknown"), false),
        (None, false),
    ] {
        let mut chunks = vec![
            pdf_replay("reasoning_origin"),
            text("shown"),
            pdf_replay("openrouter_pdf_chat"),
        ];
        if let Some(reason) = terminal {
            chunks.push(StreamChunk::Done {
                stop_reason: reason.into(),
            });
        }
        let mut h = harness(Options::new(vec![Script::ok(chunks)]));
        assert_eq!(h.run("file").await.is_ok(), success);
        let saved = h.messages();
        assert!(has_replay(&saved, "reasoning_origin"));
        assert_eq!(has_replay(&saved, "openrouter_pdf_chat"), success);
    }
}

#[tokio::test]
async fn cancelling_between_private_pdf_record_and_done_cannot_authorize_replay() {
    let mut h = harness(Options::new(vec![Script::stall(vec![
        pdf_replay("openrouter_pdf_chat"),
        text("partial"),
    ])]));
    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("cancel").await });
    h.wait_for(|event| matches!(event,AgentEvent::TextDelta{delta,..} if delta=="partial"))
        .await;
    h.cancel.cancel();
    let outcome = task.await.unwrap().unwrap();
    assert!(outcome.is_cancelled());
    assert_eq!(outcome.final_text.as_deref(), Some("partial"));
    assert!(!has_replay(&h.messages(), "openrouter_pdf_chat"));
}

fn replay_record(value: &str) -> opencode_core::ProviderReplay {
    opencode_core::ProviderReplay {
        provider: "openai_responses".into(),
        data: json!({"opaque": value}),
    }
}

fn replay_rejection(status: u16, message: &str) -> ProviderError {
    ProviderError::Http {
        status,
        message: message.to_owned(),
        retry_after: None,
    }
}

#[tokio::test]
async fn replay_recovery_uses_visible_history_and_fresh_items_after_a_tool_step() {
    let (tool, calls) = mock_read_tool("read", "once");
    let mut h = harness(
        Options::new(vec![
            Script::launch_error(replay_rejection(400, "invalid_encrypted_content")),
            Script::ok(vec![
                reasoning("new summary"),
                call_start("a", "read"),
                call_args("a", "{}"),
                StreamChunk::ProviderReplay(replay_record("fresh")),
                done(),
            ]),
            Script::ok(vec![text("recovered"), done()]),
        ])
        .with_tools(vec![tool])
        .with_model(model_with(true, true)),
    );
    let previous = Message::new(
        h.session_id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("previous summary", None),
            MessagePart::ProviderReplay(replay_record("stale")),
            MessagePart::text("previous answer"),
        ],
        1001,
    );
    h.seed(&[
        Message::text(h.session_id, Role::User, "previous", 1000),
        previous.clone(),
    ]);
    let outcome = h.run("continue").await.unwrap();
    assert_eq!(outcome.steps, 3);
    assert_eq!(outcome.final_text.as_deref(), Some("recovered"));
    assert_eq!(calls.lock().unwrap().len(), 1);
    let requests = h.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].messages[1], previous);
    let mut cleaned = previous.clone();
    cleaned.parts.remove(1);
    assert_eq!(requests[1].messages[1], cleaned);
    assert_eq!(requests[2].messages[1], cleaned);
    assert_eq!(requests[0].messages[2], requests[1].messages[2]);
    assert!(requests[1].prompt_cache_breakpoints.contains(
        &opencode_core::PromptCacheBreakpoint::Message {
            message_id: previous.id,
            part_index: 1
        }
    ));
    assert!(requests[2].messages[3]
        .parts
        .contains(&MessagePart::ProviderReplay(replay_record("fresh"))));
    assert_tool_calls_paired(&requests[2].messages);
    assert_eq!(h.messages()[1], previous);
    let notices = errors(h.events());
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].2);
    assert!(!notices[0].1.contains("stale"));
}

#[tokio::test]
async fn replay_recovery_needs_a_specific_pre_stream_rejection_and_a_remaining_step() {
    let error = || replay_rejection(400, "invalid_encrypted_content");
    for (script, replay, limit, attempts) in [
        (Script::launch_error(error()), false, 5, 1),
        (Script::launch_error(error()), true, 1, 1),
        (
            Script::launch_error(replay_rejection(400, "invalid_request_error")),
            true,
            5,
            1,
        ),
        (
            Script::launch_error(replay_rejection(403, "invalid_encrypted_content")),
            true,
            5,
            1,
        ),
        (
            Script::launch_error(replay_rejection(
                422,
                "check invalid_encrypted_content field",
            )),
            true,
            5,
            1,
        ),
        (
            Script::Items(vec![Ok(text("partial")), Err(error())]),
            true,
            5,
            1,
        ),
        (
            Script::launch_error(replay_rejection(422, "invalid_encrypted_content")),
            true,
            5,
            2,
        ),
    ] {
        let mut h = harness(
            Options::new(vec![
                script,
                Script::launch_error(error()),
                Script::ok(vec![text("must not run"), done()]),
            ])
            .with_max_steps(limit),
        );
        if replay {
            h.seed(&[Message::new(
                h.session_id,
                Role::Assistant,
                vec![
                    MessagePart::text("previous"),
                    MessagePart::ProviderReplay(replay_record("old")),
                ],
                1000,
            )]);
        }
        assert!(matches!(
            h.run("continue").await,
            Err(AgentError::Provider(_))
        ));
        assert_eq!(h.requests().len(), attempts);
        assert_eq!(h.provider.remaining_scripts(), 3 - attempts);
    }
}

#[tokio::test]
async fn incompatible_new_media_rejects_without_persisting_or_prompting_the_provider() {
    use opencode_core::agent::{DocumentAttachment, UserAttachment};
    use opencode_core::{ImageInput, InputMedia, PdfInput};
    let image = |mime: &str| {
        UserAttachment::Image(ImageAttachment {
            media_type: mime.into(),
            data: "private-data".into(),
            name: Some("private-name".into()),
        })
    };
    let pdf = UserAttachment::Document(DocumentAttachment {
        media_type: "application/pdf".into(),
        data: "private-document".into(),
        name: Some("secret.pdf".into()),
    });
    for (rules, files, expected) in [
        (
            InputMedia {
                images: Some(Default::default()),
                ..Default::default()
            },
            vec![image("image/jpeg")],
            "cannot accept images",
        ),
        (
            InputMedia {
                images: Some([ImageInput::Jpeg, ImageInput::Png].into()),
                ..Default::default()
            },
            vec![image("image/gif")],
            "image format",
        ),
        (
            InputMedia {
                max_images: std::num::NonZeroUsize::new(1),
                ..Default::default()
            },
            vec![image("image/jpeg"), image("image/png")],
            "Too many images",
        ),
        (
            InputMedia {
                max_encoded_image_bytes: std::num::NonZeroUsize::new(23),
                ..Default::default()
            },
            vec![image("image/jpeg"), image("image/png")],
            "size limit",
        ),
        (
            InputMedia {
                pdf: Some(PdfInput::Unsupported),
                ..Default::default()
            },
            vec![pdf],
            "inline PDF",
        ),
    ] {
        let model = ModelSpec {
            input_media: Some(rules),
            ..default_model()
        };
        let mut h = harness(Options::new(Vec::new()).with_model(model));
        let error = h
            .runner
            .run_turn_with_attachments("private draft", files)
            .await
            .unwrap_err()
            .to_string();
        h.drain_events();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("private") && !error.contains("secret"));
        assert!(h.requests().is_empty());
        assert!(h.messages().is_empty());
        assert_single_turn_finished(h.events(), 0, TurnStopReason::Error);
    }
}

fn wav_attachment(name: &str) -> opencode_core::agent::UserAttachment {
    opencode_core::agent::UserAttachment::Recording(opencode_core::agent::RecordingAttachment {
        media_type: "audio/wav".into(),
        data: opencode_core::encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0"),
        name: Some(name.into()),
    })
}

fn audio_model() -> ModelSpec {
    ModelSpec {
        input_media: Some(opencode_core::InputMedia {
            recordings: Some(opencode_core::RecordingInput::Audio),
            ..Default::default()
        }),
        ..default_model()
    }
}

#[tokio::test]
async fn unsupported_oversize_or_invalid_recordings_never_start_a_turn() {
    let mut invalid = wav_attachment("private.wav");
    if let opencode_core::agent::UserAttachment::Recording(file) = &mut invalid {
        file.data = "private recording".to_owned();
    }
    for (model, files) in [
        (default_model(), vec![wav_attachment("private.wav")]),
        (audio_model(), vec![wav_attachment("private.wav"); 5]),
        (audio_model(), vec![invalid]),
    ] {
        let h = harness(Options::new(Vec::new()).with_model(model));
        let error = h
            .runner
            .run_turn_with_attachments("private", files)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("private"));
        assert!(h.requests().is_empty());
        assert!(h.messages().is_empty());
    }
}

#[tokio::test]
async fn rolling_recording_budget_prioritizes_the_draft_and_never_changes_storage() {
    let h =
        harness(Options::new(vec![Script::ok(vec![text("ok"), done()])]).with_model(audio_model()));
    let mut rows = Vec::new();
    for index in 0..4 {
        rows.push(Message::new(
            h.session_id,
            Role::User,
            vec![MessagePart::recording(
                "audio/wav",
                "stored",
                Some(format!("old{index}.wav")),
            )],
            index,
        ));
    }
    h.seed(&rows);
    h.runner
        .run_turn_with_attachments("", vec![wav_attachment("/tmp/latest.wav")])
        .await
        .unwrap();
    let clips: Vec<_> = h.requests()[0]
        .messages
        .iter()
        .flat_map(|row| &row.parts)
        .filter_map(|p| match p {
            MessagePart::Recording { name, .. } => name.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(clips, ["old3.wav", "latest.wav"]);
    assert_eq!(&h.messages()[..4], &rows);
}

#[tokio::test]
async fn rolling_recording_window_keeps_the_fresh_group_and_reuses_the_cut_until_full() {
    let h = harness(
        Options::new(vec![
            Script::ok(vec![text("next"), done()]),
            Script::ok(vec![text("next"), done()]),
            Script::ok(vec![text("next"), done()]),
        ])
        .with_model(audio_model()),
    );
    let rows = [
        Message::new(
            h.session_id,
            Role::User,
            vec![
                MessagePart::recording("audio/wav", "stored", Some("a.wav".into())),
                MessagePart::recording("audio/wav", "stored", Some("b.wav".into())),
            ],
            1,
        ),
        Message::new(
            h.session_id,
            Role::Assistant,
            vec![MessagePart::text("earlier answer")],
            2,
        ),
    ];
    h.seed(&rows);
    for files in [&["c.wav", "d.wav", "e.wav"][..], &["f.wav"], &["g.wav"]] {
        h.runner
            .run_turn_with_attachments(
                "identify",
                files.iter().map(|n| wav_attachment(n)).collect(),
            )
            .await
            .unwrap();
    }

    let requests = h.requests();
    let clips = |index: usize| {
        requests[index]
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|part| match part {
                MessagePart::Recording { name, .. } => name.as_deref(),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(clips(0), ["c.wav", "d.wav", "e.wav"]);
    assert_eq!(clips(1), ["c.wav", "d.wav", "e.wav", "f.wav"]);
    assert_eq!(clips(2), ["f.wav", "g.wav"]);
    let stored = h.messages();
    assert_eq!(&stored[..2], &rows);
    assert_eq!(
        stored
            .iter()
            .flat_map(|m| &m.parts)
            .filter(|part| matches!(part, MessagePart::Recording { .. }))
            .count(),
        7
    );
}

#[tokio::test]
async fn recording_history_is_projected_out_on_an_unknown_route() {
    let mut h = harness(Options::new(vec![Script::ok(vec![text("ok"), done()])]));
    let stored = Message::new(
        h.session_id,
        Role::User,
        vec![MessagePart::recording(
            "audio/wav",
            "private",
            Some("private.wav".to_owned()),
        )],
        1,
    );
    h.seed(std::slice::from_ref(&stored));
    h.run("next").await.unwrap();
    let input = serde_json::to_string(&h.requests()[0].messages).unwrap();
    assert!(!input.contains("private"));
    assert!(input.contains("Earlier audio omitted"));
    assert_eq!(h.messages()[0], stored);
}

#[tokio::test]
async fn audio_rejection_drops_only_historical_audio_once() {
    let h = harness(
        Options::new(vec![
            Script::launch_error(ProviderError::Http {
                status: 400,
                message: "audio_too_large".into(),
                retry_after: None,
            }),
            Script::ok(vec![text("ok"), done()]),
        ])
        .with_model(audio_model()),
    );
    let stored = Message::new(
        h.session_id,
        Role::User,
        vec![
            MessagePart::recording("audio/wav", "private", None),
            MessagePart::document("application/pdf", "kept", None),
        ],
        1,
    );
    h.seed(std::slice::from_ref(&stored));
    h.runner
        .run_turn_with_attachments("try", vec![wav_attachment("latest.wav")])
        .await
        .unwrap();
    let calls = h.requests();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].messages[0], stored);
    assert_eq!(calls[1].messages[0].parts[1], stored.parts[1]);
    assert_eq!(calls[0].messages[1], calls[1].messages[1]);
    let input = serde_json::to_string(&calls[1].messages).unwrap();
    assert!(!input.contains("private"));
    assert!(input.contains("Earlier audio omitted"));
    assert_eq!(h.messages()[0], stored);
}

#[tokio::test]
async fn route_media_projection_reserves_the_current_prompt_and_keeps_tool_pairs_and_original_history(
) {
    use opencode_core::{ImageInput, InputMedia, PdfInput};
    let model = ModelSpec {
        input_media: Some(InputMedia {
            images: Some([ImageInput::Png].into()),
            pdf: Some(PdfInput::Unsupported),
            max_images: std::num::NonZeroUsize::new(2),
            max_encoded_image_bytes: std::num::NonZeroUsize::new(2 * SHOT_PNG_B64.len()),
            recordings: None,
        }),
        ..model_with(true, false)
    };
    let mut h = harness(Options::new(vec![Script::ok(vec![text("ok"), done()])]).with_model(model));
    let id = h.session_id;
    let previous = [
        Message::new(
            id,
            Role::User,
            vec![
                MessagePart::text("context"),
                MessagePart::image("image/png", SHOT_PNG_B64, Some("old.png".into())),
                MessagePart::document("application/pdf", "old-pdf", None),
            ],
            1,
        ),
        Message::new(
            id,
            Role::Assistant,
            vec![MessagePart::tool_call("c", "read", json!({}))],
            2,
        ),
        Message::new(
            id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "c",
                "read",
                "read ok",
                false,
                false,
                vec![
                    ToolResultImage::new("image/webp", "not-for-this-model", None),
                    shot_image(Some("tool.png")),
                ],
            )],
            3,
        ),
    ];
    h.seed(&previous);
    h.run_with_images(
        "now",
        vec![ImageAttachment {
            media_type: "image/png".into(),
            data: SHOT_PNG_B64.into(),
            name: Some("now.png".into()),
        }],
    )
    .await
    .unwrap();

    let stored = h.messages();
    assert_eq!(&stored[..3], &previous);
    let calls = h.requests();
    assert_eq!(calls.len(), 1);
    let sent = &calls[0].messages;
    assert_tool_calls_paired(sent);
    assert_eq!(sent[3], stored[3]);
    assert_eq!(sent[0].parts[0], MessagePart::text("context"));
    assert!(
        matches!(&sent[0].parts[1],MessagePart::Text{text} if text.contains("Earlier image omitted"))
    );
    assert!(
        matches!(&sent[0].parts[2],MessagePart::Text{text} if text.contains("Earlier PDF omitted"))
    );
    assert!(
        matches!(&sent[2].parts[0],MessagePart::ToolResult{output,images,..}
        if images==&[shot_image(Some("tool.png"))] && output.starts_with("read ok") && output.contains("Tool images omitted"))
    );
    assert_eq!(h.events().iter().filter(|e|matches!(e,AgentEvent::Error{fatal:false,message,..} if message.contains("remain in the saved chat"))).count(),1);
}

#[tokio::test]
async fn omitted_media_refreshes_cache_breakpoints_without_changing_saved_documents() {
    use opencode_core::{InputMedia, PdfInput, PromptCacheBreakpoint};
    let model = ModelSpec {
        input_media: Some(InputMedia {
            pdf: Some(PdfInput::Unsupported),
            ..Default::default()
        }),
        ..model_with(true, false)
    };
    let mut h =
        harness(Options::new(vec![Script::ok(vec![text("fine"), done()])]).with_model(model));
    let before = Message::new(
        h.session_id,
        Role::User,
        vec![MessagePart::document("application/pdf", "unchanged", None)],
        1,
    );
    h.seed(std::slice::from_ref(&before));
    h.run("Continue").await.unwrap();
    let calls = h.requests();
    assert!(calls[0]
        .prompt_cache_breakpoints
        .contains(&PromptCacheBreakpoint::Message {
            message_id: before.id,
            part_index: 0
        }));
    assert_eq!(h.messages()[0], before);
}

#[tokio::test]
async fn unsupported_live_tool_images_are_replaced_only_on_the_outbound_request() {
    use opencode_core::InputMedia;
    let model = ModelSpec {
        input_media: Some(InputMedia {
            images: Some(Default::default()),
            ..Default::default()
        }),
        ..default_model()
    };
    let (tool, _) = mock_tool_with_output(
        "read",
        true,
        Vec::new(),
        ToolOutput::text("loaded").with_images(vec![shot_image(None)]),
    );
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("photo", "read"),
                call_args("photo", "{}"),
                done(),
            ]),
            Script::ok(vec![text("complete"), done()]),
        ])
        .with_model(model)
        .with_tools(vec![tool]),
    );
    h.run("Check").await.unwrap();
    let calls = h.requests();
    assert_eq!(calls.len(), 2);
    let sent = &calls[1].messages;
    assert_tool_calls_paired(sent);
    assert!(sent.iter().flat_map(|m|&m.parts).any(|p|matches!(p,MessagePart::ToolResult{images,output,..} if images.is_empty() && output.contains("Tool images omitted"))));
    assert!(h
        .messages()
        .iter()
        .flat_map(|m| &m.parts)
        .any(|p| matches!(p,MessagePart::ToolResult{images,..} if images==&[shot_image(None)])));
    assert!(h
        .events()
        .iter()
        .any(|e| matches!(e,AgentEvent::ToolCallCompleted{images,..} if images.len()==1)));
}

#[tokio::test]
async fn scheduled_provider_retries_are_scoped_progress_and_never_chat_history() {
    let mut h = harness(Options::new(vec![Script::ok(vec![
        text("ok"),
        usage(2, 1),
        done(),
    ])]));
    h.provider.observe_retry.store(true, Ordering::SeqCst);
    h.run("test").await.unwrap();
    let msgs = h.messages();
    assert_eq!(msgs.len(), 2);
    let answer = msgs.last().unwrap();
    assert_eq!(answer.role, Role::Assistant);
    assert_eq!(text_of(answer), "ok");
    let calls: Vec<_> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ProviderRetry {
                session_id,
                message_id,
                attempt,
                delay_ms,
                status,
            } => {
                assert_eq!(*session_id, h.session_id);
                assert_eq!(*message_id, answer.id);
                Some((*attempt, *delay_ms, *status))
            }
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![(1, 250, Some(429)), (2, 500, None)]);
    assert_eq!(h.requests().len(), 1);
    assert!(errors(h.events()).is_empty());
}

#[tokio::test]
async fn reserved_final_step_pairs_the_whole_tool_batch_without_side_effects_or_more_requests() {
    let (read, calls) = mock_read_tool("read_a", "alpha");
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("ran", "read_a"),
                call_args("ran", r#"{"path":"a"}"#),
                done(),
            ]),
            Script::ok(vec![
                text("I inspected a."),
                call_start("blocked", "read_a"),
                call_args("blocked", r#"{"path":"b"}"#),
                call_start("extra", "other"),
                call_args("extra", "{}"),
                usage(123, 10),
                done(),
            ]),
            Script::ok(vec![text("must not run"), done()]),
        ])
        .with_tools(vec![read])
        .with_max_steps(2),
    );
    h.runner = h.runner.with_reserved_final_step();
    let out = h.run("keep reading").await.unwrap();
    assert_eq!(out.reason, TurnStopReason::MaxSteps);
    assert_eq!(out.steps, 2);
    assert_eq!(out.final_text.as_deref(), Some("I inspected a."));
    assert_eq!(h.requests().len(), 2);
    assert_eq!(h.provider.remaining_scripts(), 1);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(!h.requests()[0].system_prompt.contains("Tools are disabled"));
    assert!(h.requests()[1].system_prompt.contains("Tools are disabled"));
    let messages = h.messages();
    assert_tool_calls_paired(&messages);
    assert_eq!(messages.last().unwrap().role, Role::Tool);
    let parts = &messages.last().unwrap().parts;
    assert_eq!(parts.len(), 2);
    for (part, id) in parts.iter().zip(["blocked", "extra"]) {
        assert!(
            matches!(part, MessagePart::ToolResult {call_id,output,is_error:true,..}
            if call_id == id && output.contains("reserved for the final response"))
        );
    }
    assert!(h
        .events()
        .iter()
        .any(|e| matches!(e, AgentEvent::StepFinished {step:2,usage,..}
        if usage.input_tokens == 123 && usage.output_tokens == 10)));
    assert!(!h.events().iter().any(|e| matches!(e,
        AgentEvent::ToolCallStarted {call_id,..} | AgentEvent::ToolCallCompleted {call_id,..} if call_id != "ran")));
    assert_single_turn_finished(h.events(), 2, TurnStopReason::MaxSteps);
}

#[tokio::test]
async fn reserved_final_step_accepts_a_real_answer_keeps_history_clean_and_respects_zero() {
    for budget in [0, 1] {
        let (read, calls) = mock_read_tool("read_a", "alpha");
        let mut h = harness(
            Options::new(vec![Script::ok(vec![text("Ready."), done()])])
                .with_tools(vec![read])
                .with_max_steps(budget),
        );
        h.runner = h.runner.with_reserved_final_step();
        let out = h.run("report").await.unwrap();
        assert_eq!(h.requests().len(), budget);
        assert!(calls.lock().unwrap().is_empty());
        if budget == 0 {
            assert_eq!(out.reason, TurnStopReason::MaxSteps);
        } else {
            assert_eq!(out.reason, TurnStopReason::Completed);
            assert_eq!(out.final_text.as_deref(), Some("Ready."));
            assert!(h.requests()[0].system_prompt.contains("Tools are disabled"));
        }
        assert!(!serde_json::to_string(&h.messages())
            .unwrap()
            .contains("Tools are disabled"));
    }
}

#[tokio::test]
async fn reviewed_turn_compare_and_append_precedes_billing_and_saves_only_the_initial_prompt() {
    let h = harness(Options::new(vec![Script::ok(vec![text("ok"), done()])]));
    let failed = h
        .runner
        .run_reviewed_turn("first attempt", &|message| {
            assert_eq!(message.role, Role::User);
            assert_eq!(message.session_id, h.session_id);
            assert!(h.provider.requests().is_empty());
            Err(AgentError::Storage("stale".into()))
        })
        .await;
    assert!(matches!(failed,Err(AgentError::Storage(ref why)) if why == "stale"));
    assert!(h.requests().is_empty());
    assert!(h.messages().is_empty());

    let result = h
        .runner
        .run_reviewed_turn("approved", &|message| {
            assert!(h.provider.requests().is_empty());
            assert!(h.store.load_messages(h.session_id)?.is_empty());
            assert!(
                matches!(message.parts.as_slice(), [MessagePart::Text{text}] if text == "approved")
            );
            h.store.save_message(message)
        })
        .await
        .unwrap();
    assert_eq!(result.reason, TurnStopReason::Completed);
    assert_eq!(h.requests().len(), 1);
    assert_eq!(
        h.messages().iter().map(|m| m.role).collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant]
    );

    h.cancel.cancel();
    let cancelled = h
        .runner
        .run_reviewed_turn("no", &|_| panic!("cancelled prompt must not be committed"))
        .await
        .unwrap();
    assert_eq!(cancelled.reason, TurnStopReason::Cancelled);
    assert_eq!(h.messages().len(), 2);
    assert_eq!(h.requests().len(), 1);
}

/// Model a native file transaction already handed off to the blocking
/// worker. The worker waits for an explicit signal, never for a time delay.
struct CommitTool {
    file: PathBuf,
    rollback_error: bool,
    entered: Arc<Notify>,
    gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    observe_cancel: Mutex<Option<tokio::sync::oneshot::Sender<CancellationToken>>>,
}

#[async_trait]
impl Tool for CommitTool {
    fn name(&self) -> &str {
        "commit_tool"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "commit under path locks",
            json!({"type":"object"}),
        )
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }
    fn affected_paths(&self, _: &Value) -> Vec<PathBuf> {
        vec![self.file.clone()]
    }
    async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let gate = self.gate.lock().unwrap().take().unwrap();
        if let Some(observer) = self.observe_cancel.lock().unwrap().take() {
            observer.send(ctx.cancel.child_token()).unwrap();
        }
        let entered = Arc::clone(&self.entered);
        let rollback_error = self.rollback_error;
        opencode_core::agent::spawn_file_commit(move || {
            entered.notify_one();
            let _ = gate.blocking_recv();
            if rollback_error {
                Err(ToolError::Io("rollback failures: target changed".into()))
            } else {
                let mut result = ToolOutput::text("committed");
                result.diff = Some("+saved".into());
                Ok(result)
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn cancellation_during_path_resolution_cannot_start_a_mutation() {
    #[derive(Default)]
    struct LateStop {
        token: std::sync::OnceLock<CancellationToken>,
        entered: AtomicUsize,
    }

    #[async_trait]
    impl Tool for LateStop {
        fn name(&self) -> &str {
            "late_stop"
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(
                self.name(),
                "check synchronous admission",
                json!({"type":"object"}),
            )
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            None
        }
        fn is_read_only(&self) -> bool {
            false
        }
        fn affected_paths(&self, args: &Value) -> Vec<PathBuf> {
            // Model a stop from another window while resolving paths. An
            // uncontended lock can succeed on this very poll.
            self.token.get().unwrap().cancel();
            args.get("path")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .into_iter()
                .collect()
        }
        async fn execute(&self, _: Value, _: &ToolContext) -> Result<ToolOutput, ToolError> {
            self.entered.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::text("must not run"))
        }
    }

    for args in ["{}", r#"{"path":"late.txt"}"#] {
        let probe = Arc::new(LateStop::default());
        let mut h = harness(
            Options::new(vec![Script::ok(vec![
                call_start("first", "late_stop"),
                call_args("first", args),
                call_start("second", "late_stop"),
                call_args("second", args),
                done(),
            ])])
            .with_tools(vec![probe.clone()]),
        );
        probe.token.set(h.cancel.clone()).unwrap();
        let outcome = h.run("cancel before execution").await.unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Cancelled);
        assert!(h.cancel.is_cancelled());
        assert_eq!(probe.entered.load(Ordering::SeqCst), 0, "{args}");
        assert_eq!(h.requests().len(), 1);
        let messages = h.messages();
        assert_tool_calls_paired(&messages);
        let results = tool_completed(h.events());
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|row| row.cancelled && row.is_error));
        assert!(!serde_json::to_string(&messages)
            .unwrap()
            .contains("must not run"));
    }
}

#[tokio::test]
async fn typed_cancellation_interrupts_only_pending_siblings_and_leaves_the_runner_usable() {
    // Exercise both join_all strategies. A late cancellation must not wait
    // for the first unfinished call to publish a result in request order.
    for count in [1, 48] {
        assert_interrupted_siblings(count).await;
    }
}

async fn assert_interrupted_siblings(count: usize) {
    let probe = Arc::new(CancellationProbe::default());
    let mut batch = Vec::new();
    for index in 0..count {
        let id = format!("pending-{index}");
        batch.extend([call_start(&id, "step_probe"), call_args(&id, "{}")]);
    }
    batch.extend([
        call_start("done", "step_probe"),
        call_args("done", "{}"),
        call_start("stop", "step_probe"),
        call_args("stop", "{}"),
        done(),
    ]);
    let mut h = harness(
        Options::new(vec![
            Script::ok(batch),
            Script::ok(vec![text("fresh turn"), done()]),
        ])
        .with_tools(vec![probe.clone()]),
    );
    let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("batch"))
        .await
        .expect("typed cancellation left a sibling blocked")
        .unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);
    assert_single_turn_finished(h.events(), 1, TurnStopReason::Cancelled);
    assert!(!h.cancel.is_cancelled() && !h.runner.is_cancelled());
    let pending = std::mem::take(&mut *probe.pending.lock().unwrap());
    let completed = probe.completed.lock().unwrap().take().unwrap();
    assert_eq!(pending.len(), count);
    assert!(pending.iter().all(CancellationToken::is_cancelled));
    assert!(!completed.is_cancelled());
    assert_eq!(h.requests().len(), 1);
    let results = tool_completed(h.events());
    assert_eq!(results.len(), count + 2);
    for (index, result) in results[..count].iter().enumerate() {
        assert_eq!(result.call_id, format!("pending-{index}"));
        assert!(result.is_error && result.cancelled);
    }
    assert_eq!(
        results[count..]
            .iter()
            .map(|e| (e.call_id.as_str(), e.is_error, e.cancelled))
            .collect::<Vec<_>>(),
        [("done", false, false), ("stop", true, true)]
    );
    assert_eq!(results[count].output, "already finished");
    assert_tool_calls_paired(&h.messages());
    let next = tokio::time::timeout(Duration::from_secs(5), h.run("next"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.final_text.as_deref(), Some("fresh turn"));
    assert_eq!(next.reason, TurnStopReason::Completed);
    assert_eq!(h.requests().len(), 2);
    assert!(!completed.is_cancelled());
    h.cancel.cancel();
    assert!(completed.is_cancelled());
}

#[derive(Default)]
struct CancellationProbe {
    started: Arc<Notify>,
    finished: Notify,
    pending: Mutex<Vec<CancellationToken>>,
    completed: Mutex<Option<CancellationToken>>,
}

#[async_trait]
impl Tool for CancellationProbe {
    fn name(&self) -> &str {
        "step_probe"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "step cancellation probe",
            json!({"type":"object"}),
        )
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        match ctx.call_id.as_str() {
            id if id.starts_with("pending-") => {
                self.pending.lock().unwrap().push(ctx.cancel.clone());
                self.started.notify_one();
                // A sibling need not poll its own cancellation token.
                std::future::pending().await
            }
            "done" => {
                *self.completed.lock().unwrap() = Some(ctx.cancel.child_token());
                self.finished.notify_one();
                Ok(ToolOutput::text("already finished"))
            }
            "stop" => {
                self.started.notified().await;
                self.finished.notified().await;
                Err(ToolError::Cancelled)
            }
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn typed_cancellation_is_not_inferred_from_error_text_denials_or_timeouts() {
    for error in [
        ToolError::Other(opencode_core::agent::CANCELLED_BY_USER_OUTPUT.to_owned()),
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            target: "private".into(),
        },
        ToolError::Timeout("tool deadline".into()),
    ] {
        let expected = error.to_string();
        let rejected = mock_failing_tool("rejected", error);
        let (sibling, calls) = mock_read_tool("still_runs", "retained");
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("first", "rejected"),
                    call_args("first", "{}"),
                    call_start("other", "still_runs"),
                    call_args("other", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("continued"), done()]),
            ])
            .with_tools(vec![rejected, sibling]),
        );
        let outcome = tokio::time::timeout(Duration::from_secs(5), h.run("run both"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(h.requests().len(), 2);
        assert_eq!(calls.lock().unwrap().len(), 1);
        let results = tool_completed(h.events());
        assert_eq!(results.len(), 2);
        assert!(results[0].is_error && !results[0].cancelled);
        assert_eq!(results[0].output, expected);
        assert!(!results[1].is_error && !results[1].cancelled);
        assert_eq!(results[1].output, "retained");
    }
}

#[tokio::test]
async fn typed_cancellation_settles_writes_and_rollbacks_before_reusing_the_same_path() {
    for rollback_error in [false, true] {
        let path = PathBuf::from(format!("/work/{}.txt", Uuid::new_v4()));
        let probe = Arc::new(CancellationProbe::default());
        let (release, gate) = tokio::sync::oneshot::channel();
        let (observe, cancellation) = tokio::sync::oneshot::channel();
        let committing = Arc::new(CommitTool {
            file: path.clone(),
            rollback_error,
            entered: probe.started.clone(),
            gate: Mutex::new(Some(gate)),
            observe_cancel: Mutex::new(Some(observe)),
        });
        let (waiting, waiting_calls) = mock_tool_with_output(
            "later_edit",
            false,
            vec![path],
            ToolOutput::text("new turn edit"),
        );
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("write", "commit_tool"),
                    call_args("write", "{}"),
                    call_start("waiter", "later_edit"),
                    call_args("waiter", "{}"),
                    call_start("done", "step_probe"),
                    call_args("done", "{}"),
                    call_start("stop", "step_probe"),
                    call_args("stop", "{}"),
                    done(),
                ]),
                Script::ok(vec![
                    call_start("retry", "later_edit"),
                    call_args("retry", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("recovered"), done()]),
            ])
            .with_tools(vec![committing, waiting, probe]),
        );
        let runner = h.runner.clone();
        let task = tokio::spawn(async move { runner.run_turn("start").await });
        tokio::time::timeout(Duration::from_secs(5), async {
            cancellation.await.unwrap().cancelled().await
        })
        .await
        .expect("a committing tool must see the sibling stop before it finishes");
        assert!(!task.is_finished());
        assert!(!h.runner.is_cancelled());
        assert!(waiting_calls.lock().unwrap().is_empty());
        release.send(()).unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Cancelled);
        assert_eq!(h.requests().len(), 1);
        assert!(waiting_calls.lock().unwrap().is_empty());
        assert_tool_calls_paired(&h.messages());
        h.drain_events();
        let results = tool_completed(h.events());
        assert_eq!(
            results
                .iter()
                .map(|e| (e.call_id.as_str(), e.is_error, e.cancelled))
                .collect::<Vec<_>>(),
            [
                ("write", rollback_error, false),
                ("waiter", true, true),
                ("done", false, false),
                ("stop", true, true),
            ]
        );
        if rollback_error {
            assert!(results[0]
                .output
                .contains("rollback failures: target changed"));
        } else {
            assert_eq!(results[0].output, "committed");
            assert_eq!(results[0].diff.as_deref(), Some("+saved"));
        }
        let next = tokio::time::timeout(Duration::from_secs(5), h.run("reuse path"))
            .await
            .expect("file lock left behind after settlement")
            .unwrap();
        assert_eq!(next.reason, TurnStopReason::Completed);
        assert_eq!(waiting_calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn cancellation_settles_file_commit_without_starting_waiters_or_losing_sibling_results() {
    for rollback_error in [false, true] {
        let path = PathBuf::from(format!("/work/{}.txt", Uuid::new_v4()));
        let entered = Arc::new(Notify::new());
        let (release, gate) = tokio::sync::oneshot::channel();
        let committing = Arc::new(CommitTool {
            file: path.clone(),
            rollback_error,
            entered: entered.clone(),
            gate: Mutex::new(Some(gate)),
            observe_cancel: Mutex::default(),
        });
        let (waiting, waiting_calls) = mock_tool_with_output(
            "later_edit",
            false,
            vec![path],
            ToolOutput::text("must not start"),
        );
        let (quick, _) = mock_read_tool("already_done", "read completed");
        let started = Arc::new(Notify::new());
        let slow = Arc::new(AwaitCancelTool {
            name: "cancel_me",
            paths: vec![PathBuf::from(format!("/work/{}.txt", Uuid::new_v4()))],
            started: started.clone(),
            calls: Arc::default(),
        });
        let mut h = harness(
            Options::new(vec![Script::ok(vec![
                call_start("a", "commit_tool"),
                call_args("a", "{}"),
                call_start("b", "later_edit"),
                call_args("b", "{}"),
                call_start("c", "already_done"),
                call_args("c", "{}"),
                call_start("d", "cancel_me"),
                call_args("d", "{}"),
                done(),
            ])])
            .with_tools(vec![committing, waiting, quick, slow]),
        );
        let runner = h.runner.clone();
        let handle = tokio::spawn(async move { runner.run_turn("start").await });
        tokio::time::timeout(Duration::from_secs(5), async {
            entered.notified().await;
            started.notified().await;
        })
        .await
        .unwrap();
        h.cancel.cancel();
        release.send(()).unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(outcome.reason, TurnStopReason::Cancelled);
        assert!(waiting_calls.lock().unwrap().is_empty());
        assert_eq!(h.requests().len(), 1);
        assert_tool_calls_paired(&h.messages());
        h.drain_events();
        let results = tool_completed(h.events());
        assert_eq!(
            results
                .iter()
                .map(|e| e.call_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
        assert_eq!(results[0].is_error, rollback_error);
        assert_eq!(
            results
                .iter()
                .map(|result| result.cancelled)
                .collect::<Vec<_>>(),
            [false, true, false, true]
        );
        let receipts: Vec<_> = h
            .messages()
            .iter()
            .flat_map(|message| &message.parts)
            .filter_map(|part| match part {
                MessagePart::ToolResult { cancelled, .. } => Some(*cancelled),
                _ => None,
            })
            .collect();
        assert_eq!(receipts, [false, true, false, true]);
        if rollback_error {
            assert!(results[0]
                .output
                .contains("rollback failures: target changed"));
        } else {
            assert_eq!(results[0].output, "committed");
            assert_eq!(results[0].diff.as_deref(), Some("+saved"));
        }
        assert_eq!(results[1].output, "Cancelled by user");
        assert_eq!(results[2].output, "read completed");
        assert_eq!(results[3].output, "Cancelled by user");
    }
}

#[tokio::test]
async fn display_only_changes_preserve_tool_ordinals_and_never_enter_provider_history() {
    #[derive(Default)]
    struct Captured {
        messages: InMemoryMessageStore,
        changes: Mutex<Vec<(Uuid, Uuid, usize, String)>>,
    }

    impl MessageStore for Captured {
        fn load_messages(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
            self.messages.load_messages(id)
        }
        fn save_message(&self, m: &Message) -> Result<(), AgentError> {
            self.messages.save_message(m)
        }
        fn save_tool_message(
            &self,
            assistant: &Message,
            result: &Message,
            diffs: &[(usize, &str)],
        ) -> Result<(), AgentError> {
            assert_eq!(assistant.role, Role::Assistant);
            assert_eq!(result.role, Role::Tool);
            assert_eq!(
                self.load_messages(result.session_id)?.last(),
                Some(assistant)
            );
            self.save_message(result)?;
            for (index, body) in diffs {
                self.changes.lock().unwrap().push((
                    assistant.id,
                    result.id,
                    *index,
                    body.to_string(),
                ));
            }
            Ok(())
        }
    }
    let tools = [
        ("other", "unrelated", false),
        ("write", "verified draft", false),
        ("edit", "incomplete", true),
    ]
    .into_iter()
    .map(|(name, diff, truncated)| {
        let mut output = ToolOutput::text("ok");
        output.diff = Some(diff.into());
        output.truncated = truncated;
        mock_tool_with_output(name, true, Vec::new(), output).0
    })
    .collect();
    let store = Arc::new(Captured::default());
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("a", "other"),
                call_args("a", "{}"),
                call_start("b", "write"),
                call_args("b", "{}"),
                call_start("c", "edit"),
                call_args("c", "{}"),
                usage(8, 3),
                done(),
            ]),
            Script::ok(vec![text("done"), usage(12, 2), done()]),
        ])
        .with_model(model_with(true, false))
        .with_tools(tools)
        .with_store(store.clone()),
    );
    let outcome = h.run("make changes").await.unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let rows = h.messages();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        *store.changes.lock().unwrap(),
        vec![(rows[1].id, rows[2].id, 1, "verified draft".into())]
    );
    assert_eq!(
        rows[2].parts,
        vec![
            MessagePart::tool_result("a", "other", "ok", false, false),
            MessagePart::tool_result("b", "write", "ok", false, false),
            MessagePart::tool_result("c", "edit", "ok", false, true),
        ]
    );
    assert_eq!(h.requests()[1].messages, rows[..3]);
    assert_eq!(
        tool_completed(h.events())[1].diff.as_deref(),
        Some("verified draft")
    );
}

#[tokio::test]
async fn context_estimates_are_optional_private_and_bound_to_each_saved_step() {
    for opt_in in [false, true] {
        let (tool, _) = mock_read_tool("read", "untrusted secret file output");
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("c", "read"),
                    call_args("c", "{}"),
                    usage(30, 3),
                    done(),
                ]),
                Script::ok(vec![text("answer"), usage(47, 5), done()]),
            ])
            .with_tools(vec![tool]),
        );
        if opt_in {
            h.runner = h.runner.with_context_estimates(true);
        }
        h.run("private chat text").await.unwrap();
        let steps = step_finished(h.events());
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].usage.input_tokens, 30);
        assert_eq!(steps[1].usage.input_tokens, 47);
        let mut counts = Vec::new();
        for (i, event) in h.events().iter().enumerate() {
            if let AgentEvent::ContextEstimated {
                session_id,
                message_id,
                estimate,
            } = event
            {
                assert!(opt_in);
                let next = &h.events()[i + 1];
                assert!(
                    matches!(next,AgentEvent::StepFinished {session_id:s,message_id:m,..} if s==session_id && m==message_id)
                );
                assert_eq!(*session_id, h.session_id);
                assert_eq!(*message_id, steps[counts.len()].message_id);
                let report = serde_json::to_value(estimate).unwrap();
                let fields = report.as_object().unwrap();
                assert_eq!(fields.len(), 9);
                assert!(fields.values().all(serde_json::Value::is_u64));
                assert!(
                    estimate.instructions > 0
                        && estimate.tool_definitions > 0
                        && estimate.conversation > 0
                );
                counts.push(*estimate);
            }
        }
        assert_eq!(counts.len(), if opt_in { 2 } else { 0 });
        if opt_in {
            assert_eq!(counts[0].file_results, 0);
            assert_eq!(counts[0].tool_inputs, 0);
            assert!(counts[1].file_results > 0 && counts[1].tool_inputs > 0);
            assert!(counts[1].total() > counts[0].total());
        }
    }
}

#[tokio::test]
async fn context_estimates_ignore_failed_streams_even_after_a_usage_reading() {
    let mut h = harness(Options::new(vec![Script::Items(vec![
        Ok(text("partial")),
        Ok(usage(120, 6)),
        Err(ProviderError::Stream {
            message: "reset".into(),
        }),
    ])]));
    h.runner = h.runner.with_context_estimates(true);
    assert!(h.run("do not count the interrupted request").await.is_err());
    assert!(!h.events().iter().any(|event| matches!(
        event,
        AgentEvent::ContextEstimated { .. } | AgentEvent::StepFinished { .. }
    )));
}

#[tokio::test]
async fn replay_from_a_memory_store_cannot_reactivate_a_tool_pdf() {
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("ok"), done()])]).with_model(live_pdf_model()),
    );
    let mut forged = MessagePart::tool_result("old", "read_mcp_resource", "earlier", false, false);
    if let MessagePart::ToolResult { documents, .. } = &mut forged {
        documents.push(tool_pdf(b"%PDF-2.0\nforged\n%%EOF"));
    }
    h.seed(&[
        Message::new(
            h.session_id,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "old",
                "read_mcp_resource",
                json!({}),
            )],
            10,
        ),
        Message::new(h.session_id, Role::Tool, vec![forged], 11),
    ]);
    assert_eq!(live_pdfs(&h.messages()).len(), 1);
    h.run("next turn").await.unwrap();
    assert!(live_pdfs(&h.requests()[0].messages).is_empty());
}

#[tokio::test]
async fn resource_pdf_budget_counts_decoded_bytes_across_calls_and_estimates_only_visible_documents(
) {
    let mut bytes = b"%PDF-1.6\n".to_vec();
    bytes.resize(3 * 1024 * 1024, b' ');
    bytes.extend_from_slice(b"\n%%EOF\n");
    let mut output = ToolOutput::text("public");
    output.documents.push(tool_pdf(&bytes));
    let (tool, _) = mock_tool_with_output("read_mcp_resource", true, vec![], output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("first", "read_mcp_resource"),
                call_args("first", "{}"),
                call_start("second", "read_mcp_resource"),
                call_args("second", "{}"),
                usage(30, 3),
                done(),
            ]),
            Script::ok(vec![text("ok"), usage(80, 3), done()]),
        ])
        .with_model(live_pdf_model())
        .with_tools(vec![tool]),
    );
    h.runner = h.runner.with_context_estimates(true);
    h.run("inspect").await.unwrap();
    let requests = h.requests();
    let docs = live_pdfs(&requests[1].messages);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].0, "first");
    let counts = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextEstimated { estimate, .. } => Some(estimate.media),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(counts, [0, 2000]);
    assert_eq!(step_finished(h.events())[1].usage.input_tokens, 80);
}

#[tokio::test]
async fn native_pdf_read_requires_explicit_unpaginated_args_and_checks_the_route_before_dispatch() {
    let whole = json!({"path":"drawing.pdf","native_pdf":true});
    for (args, direct, called, attached) in [
        (whole.clone(), true, true, true),
        (whole, false, false, false),
        (json!({"path":"drawing.pdf"}), true, true, false),
        (
            json!({"path":"drawing.pdf","native_pdf":false}),
            true,
            true,
            false,
        ),
        (
            json!({"path":"drawing.pdf","native_pdf":true,"pages":"1"}),
            true,
            false,
            false,
        ),
        (
            json!({"path":"drawing.pdf","native_pdf":true,"offset":2}),
            true,
            false,
            false,
        ),
        (
            json!({"path":"history://search","native_pdf":true}),
            true,
            false,
            false,
        ),
        (
            json!({"path":"output://123","native_pdf":true}),
            true,
            false,
            false,
        ),
    ] {
        let mut output = ToolOutput::text("read");
        output.documents.push(tool_pdf(b"%PDF-1.7\nprivate\n%%EOF"));
        let (read, calls) = mock_tool_with_output("read", true, vec![], output);
        let mut model = live_pdf_model();
        if !direct {
            model.id = "proxy".into();
        }
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("r", "read"),
                    call_args("r", &args.to_string()),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_model(model)
            .with_tools(vec![read]),
        );
        h.run("read").await.unwrap();
        assert_eq!(calls.lock().unwrap().len(), usize::from(called), "{args}");
        let requests = h.requests();
        let result = requests[1].messages.last().unwrap();
        assert_eq!(tool_result_of(result).3, !called);
        assert_eq!(
            live_pdfs(&requests[1].messages).len(),
            usize::from(attached)
        );
        assert!(live_pdfs(&h.messages()).is_empty());
    }
}

#[tokio::test]
async fn native_pdf_read_rejects_multiple_files_even_when_each_is_valid() {
    let mut output = ToolOutput::text("read");
    output.documents = vec![
        tool_pdf(b"%PDF-1.7\none\n%%EOF"),
        tool_pdf(b"%PDF-1.7\ntwo\n%%EOF"),
    ];
    let (read, calls) = mock_tool_with_output("read", true, vec![], output);
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("a", "read"),
                call_args(
                    "a",
                    &json!({"path":"one.pdf","native_pdf":true}).to_string(),
                ),
                done(),
            ]),
            Script::ok(vec![text("done"), done()]),
        ])
        .with_model(live_pdf_model())
        .with_tools(vec![read]),
    );
    h.run("read").await.unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
    let requests = h.requests();
    assert!(live_pdfs(&requests[1].messages).is_empty());
    assert!(tool_result_of(requests[1].messages.last().unwrap())
        .2
        .contains("exactly one PDF"));
    assert!(live_pdfs(&h.messages()).is_empty());
}

#[tokio::test]
async fn mcp_document_dispatch_checks_effective_route_tool_and_arguments_independent_of_name() {
    struct Candidate {
        name: &'static str,
        action: Option<PermissionAction>,
        read_only: bool,
    }
    fn sample(label: &str) -> ToolOutput {
        let mut out = ToolOutput::text(label);
        out.documents.push(tool_pdf(b"%PDF-1.6\npayload\n%%EOF"));
        out
    }
    #[async_trait]
    impl Tool for Candidate {
        fn name(&self) -> &str {
            self.name
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(self.name, "sample", json!({"type":"object"}))
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            self.action
        }
        fn is_read_only(&self) -> bool {
            self.read_only
        }
        async fn execute(&self, _: Value, _: &ToolContext) -> Result<ToolOutput, ToolError> {
            Ok(sample("plain invocation"))
        }
        async fn execute_with_native_documents(
            &self,
            _: Value,
            _: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            Ok(sample("live invocation"))
        }
    }
    let mcp = Some(PermissionAction::Mcp);
    let read = Some(PermissionAction::Read);
    for (name, action, read_only, native, accepted) in [
        ("read_mcp_resource", read, true, true, true),
        ("read_mcp_resource", read, true, false, false),
        ("read_mcp_resource", read, false, true, false),
        ("read_mcp_resource", None, true, true, false),
        ("read_mcp_resource", mcp, false, true, false),
        ("other_mcp_resource", read, true, true, false),
        ("report_export", mcp, false, true, true),
        ("report_export", mcp, false, false, false),
        ("report_export", mcp, true, true, false),
        ("report_export", None, false, true, false),
        (
            "report_export",
            Some(PermissionAction::Read),
            false,
            true,
            false,
        ),
        ("export", mcp, false, true, false),
        ("report:1_export", mcp, false, true, false),
    ] {
        let mut model = live_pdf_model();
        if !native {
            model.id = "proxy".into();
        }
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("r", name),
                    call_args("r", r#"{"native_pdf":true}"#),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_model(model)
            .with_tools(vec![Arc::new(Candidate {
                name,
                action,
                read_only,
            })]),
        );
        h.run("report").await.unwrap();
        let requests = h.requests();
        let result = tool_result_of(requests[1].messages.last().unwrap());
        assert!(!result.3, "{}", result.2);
        assert_eq!(result.2.starts_with("live invocation"), accepted, "{name}");
        assert_eq!(
            live_pdfs(&requests[1].messages).len(),
            usize::from(accepted)
        );
        assert!(live_pdfs(&h.messages()).is_empty());
        assert!(!format!("{:?}", h.events()).contains("JVBERi0"));
    }
}

mod tool_recordings {
    use super::*;
    use opencode_core::{
        agent::{RecordingAttachment, UserAttachment},
        RecordingInput, ToolMediaSupport,
    };

    fn sample() -> RecordingAttachment {
        let UserAttachment::Recording(file) = wav_attachment("private.wav") else {
            unreachable!()
        };
        file
    }
    fn model() -> ModelSpec {
        let mut model = live_pdf_model();
        model.input_media.as_mut().unwrap().recordings = Some(RecordingInput::AudioVideo);
        model
    }
    fn attached(messages: &[Message]) -> Vec<(&str, &RecordingAttachment)> {
        let mut answer = Vec::new();
        for part in messages.iter().flat_map(|m| &m.parts) {
            if let MessagePart::ToolResult {
                call_id,
                recordings,
                ..
            } = part
            {
                answer.extend(recordings.iter().map(|file| (call_id.as_str(), file)));
            }
        }
        answer
    }
    struct Report;
    #[async_trait]
    impl Tool for Report {
        fn name(&self) -> &str {
            "media_report"
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(self.name(), "recorded report", json!({"type":"object"}))
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            Some(PermissionAction::Mcp)
        }
        async fn execute(&self, _: Value, _: &ToolContext) -> Result<ToolOutput, ToolError> {
            let mut output = ToolOutput::text("plain");
            output.recordings.push(sample());
            Ok(output)
        }
        async fn execute_with_native_media(
            &self,
            _: Value,
            _: &ToolContext,
            support: ToolMediaSupport,
        ) -> Result<ToolOutput, ToolError> {
            let mut output =
                ToolOutput::text(if support.recordings == Some(RecordingInput::AudioVideo) {
                    "approved"
                } else {
                    "disabled"
                });
            output.recordings.push(sample());
            if support.documents {
                output.documents.push(tool_pdf(b"%PDF-2.0\npage\n%%EOF"));
            }
            Ok(output)
        }
    }

    #[tokio::test]
    async fn recording_dispatch_requires_the_effective_route_and_expires_in_history() {
        for (route, advertised) in [(true, true), (true, false), (false, true)] {
            let mut spec = model();
            if !route {
                spec.id = "route-alias".into();
            }
            if !advertised {
                spec.input_media.as_mut().unwrap().recordings = None;
            }
            let mut h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("u", "media_report"),
                        call_args("u", r#"{"recordings":true}"#),
                        done(),
                    ]),
                    Script::ok(vec![text("reviewed"), done()]),
                    Script::ok(vec![text("again"), done()]),
                ])
                .with_model(spec)
                .with_tools(vec![Arc::new(Report)]),
            );
            h.run("report").await.unwrap();
            h.run("continue").await.unwrap();
            let req = h.requests();
            let clips = attached(&req[1].messages);
            assert_eq!(clips.len(), usize::from(route && advertised));
            assert_eq!(live_pdfs(&req[1].messages).len(), usize::from(route));
            let output = tool_result_of(req[1].messages.last().unwrap()).2;
            assert_eq!(output.starts_with("approved"), route && advertised);
            if let Some((id, file)) = clips.first() {
                assert_eq!(*id, "u");
                assert_eq!(file.data, sample().data);
                assert!(file.name.is_none());
                assert!(output.contains("this turn only"));
            }
            assert!(attached(&req[2].messages).is_empty());
            assert!(attached(&h.messages()).is_empty());
            let logged = format!("{:?} {:?}", h.messages(), h.events());
            assert!(!logged.contains("private.wav") && !logged.contains(&sample().data));
        }
    }

    #[tokio::test]
    async fn recording_limit_retry_reduces_only_tool_audio_and_keeps_paired_pdf() {
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("u", "media_report"),
                    call_args("u", "{}"),
                    done(),
                ]),
                Script::launch_error(ProviderError::Http {
                    status: 400,
                    message: "too many audio files".into(),
                    retry_after: None,
                }),
                Script::ok(vec![text("ok"), done()]),
            ])
            .with_model(model())
            .with_tools(vec![Arc::new(Report)]),
        );
        h.run("report").await.unwrap();
        let req = h.requests();
        assert_eq!(attached(&req[1].messages).len(), 1);
        assert!(attached(&req[2].messages).is_empty());
        assert_eq!(live_pdfs(&req[2].messages).len(), 1);
        let (id, _, output, ..) = tool_result_of(req[2].messages.last().unwrap());
        assert_eq!(id, "u");
        assert!(
            output.contains("approved") && output.contains("Tool recording omitted"),
            "{output}"
        );
    }

    #[tokio::test]
    async fn explicit_current_clips_keep_priority_over_live_results_and_invalid_or_aliased_outputs()
    {
        let mut data = ToolOutput::text("summary");
        let mut bad = sample();
        bad.media_type = "audio/mpeg".into();
        data.recordings = vec![bad, sample()];
        let (resource, _) = mock_tool_with_output("read_mcp_resource", true, vec![], data.clone());
        let (unrelated, _) = mock_tool_with_output("task_report", true, vec![], data);
        for count in [0, 3, 4] {
            let h = harness(
                Options::new(vec![
                    Script::ok(vec![
                        call_start("wrong", "task_report"),
                        call_args("wrong", "{}"),
                        call_start("first", "read_mcp_resource"),
                        call_args("first", "{}"),
                        call_start("second", "read_mcp_resource"),
                        call_args("second", "{}"),
                        call_start("third", "read_mcp_resource"),
                        call_args("third", "{}"),
                        done(),
                    ]),
                    Script::ok(vec![text("done"), done()]),
                ])
                .with_model(model())
                .with_tools(vec![resource.clone(), unrelated.clone()]),
            );
            h.runner
                .run_turn_with_attachments("report", vec![wav_attachment("prompt.wav"); count])
                .await
                .unwrap();
            let req = h.requests();
            let clips = attached(&req[1].messages);
            assert_eq!(clips.len(), 2.min(4 - count));
            assert!(clips
                .iter()
                .all(|(id, file)| matches!(*id, "first" | "second")
                    && file.media_type == "audio/wav"));
            assert_eq!(
                req[1]
                    .messages
                    .iter()
                    .flat_map(|m| &m.parts)
                    .filter(|p| matches!(p, MessagePart::Recording { .. }))
                    .count(),
                count
            );
            assert!(attached(&h.messages()).is_empty());
        }
    }
}

mod observed_media_limits {
    use super::*;

    fn rejected(message: &str) -> Script {
        Script::launch_error(ProviderError::Http {
            status: 400,
            message: message.into(),
            retry_after: None,
        })
    }

    fn upload(name: &str) -> ImageAttachment {
        ImageAttachment {
            media_type: "image/png".into(),
            data: SHOT_PNG_B64.into(),
            name: Some(name.into()),
        }
    }

    fn history(id: Uuid) -> Vec<Message> {
        vec![
            Message::new(
                id,
                Role::User,
                vec![
                    MessagePart::text("prior question"),
                    MessagePart::image("image/png", SHOT_PNG_B64, Some("first".into())),
                    MessagePart::document("application/pdf", "keep-pdf", None),
                ],
                1,
            ),
            Message::new(
                id,
                Role::Assistant,
                vec![MessagePart::tool_call("old", "read", json!({}))],
                2,
            ),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "old",
                    "read",
                    "caption",
                    false,
                    false,
                    vec![shot_image(Some("second")), shot_image(Some("third"))],
                )],
                3,
            ),
        ]
    }

    fn names(request: &CompletionRequest) -> Vec<&str> {
        let mut names = vec![];
        for part in request.messages.iter().flat_map(|m| &m.parts) {
            match part {
                MessagePart::Image { name, .. } => names.extend(name.as_deref()),
                MessagePart::ToolResult { images, .. } => {
                    names.extend(images.iter().filter_map(|im| im.name.as_deref()))
                }
                _ => {}
            }
        }
        names
    }

    #[tokio::test]
    async fn explicit_bound_keeps_latest_and_current_then_reuses_count_without_replaying_tools() {
        let mut h = harness(Options::new(vec![
            rejected("Too many images (at most 2 images per request)"),
            Script::ok(vec![text("received"), done()]),
            Script::ok(vec![text("again"), done()]),
        ]));
        let old = history(h.session_id);
        h.seed(&old);
        h.run_with_images("current", vec![upload("fourth")])
            .await
            .unwrap();
        h.run("later").await.unwrap();
        let requests = h.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(names(&requests[0]), ["first", "second", "third", "fourth"]);
        for request in &requests[1..] {
            assert_tool_calls_paired(&request.messages);
            assert_eq!(names(request), ["third", "fourth"]);
            assert!(
                matches!(&request.messages[0].parts[2],MessagePart::Document{data,..} if data=="keep-pdf")
            );
            assert!(
                matches!(&request.messages[2].parts[0],MessagePart::ToolResult{call_id,output,..} if call_id=="old" && output.contains("caption") && output.contains("omitted"))
            );
        }
        assert_eq!(&h.messages()[..3], &old);
    }

    #[tokio::test]
    async fn a_limit_below_the_current_prompt_cannot_start_a_paid_retry() {
        let mut h = harness(Options::new(vec![
            rejected("Too many images (at most 1 image per request)"),
            Script::ok(vec![text("unexpected"), done()]),
        ]));
        h.seed(&history(h.session_id));
        assert!(h
            .run_with_images("current", vec![upload("a"), upload("b")])
            .await
            .is_err());
        assert_eq!(h.requests().len(), 1);
    }

    #[tokio::test]
    async fn failed_repair_does_not_restrict_the_next_turn() {
        let mut h = harness(Options::new(vec![
            rejected("Too many images (at most 1 image per request)"),
            rejected("Invalid credentials"),
            Script::ok(vec![text("complete"), done()]),
        ]));
        h.seed(&history(h.session_id));
        assert!(h.run("question").await.is_err());
        h.run("new question").await.unwrap();
        let requests = h.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(names(&requests[1]), ["third"]);
        assert_eq!(names(&requests[2]), ["first", "second", "third"]);
    }

    fn additional_session(h: &Harness, model: Option<&str>) -> AgentRunner {
        let mut config = h.runner.config().clone();
        config.session_id = Uuid::new_v4();
        if let Some(model) = model {
            config.model.id = model.into();
        }
        h.seed(&history(config.session_id));
        AgentRunner::new(config)
    }

    #[tokio::test]
    async fn only_explicit_request_caps_cross_sessions_on_the_exact_provider_and_model() {
        for (reason, expected) in [
            (
                "Too many images (at most 1 image per request)",
                vec!["third"],
            ),
            (
                "Too many images (at most 1 image per message)",
                vec!["first", "second", "third"],
            ),
            ("Too many images", vec!["first", "second", "third"]),
        ] {
            let mut h = harness(Options::new(vec![
                rejected(reason),
                Script::ok(vec![text("ok"), done()]),
                Script::ok(vec![text("next"), done()]),
                Script::ok(vec![text("alternate"), done()]),
            ]));
            h.seed(&history(h.session_id));
            let other_session = additional_session(&h, None);
            let other_model = additional_session(&h, Some("alternate"));
            h.run("learn").await.unwrap();
            other_session.run_turn("same route").await.unwrap();
            other_model.run_turn("alternate model").await.unwrap();
            let calls = h.requests();
            assert_eq!(names(&calls[2]), expected, "{reason}");
            assert_eq!(names(&calls[3]), ["first", "second", "third"]);
            let mut other_provider = harness(Options::new(vec![Script::ok(vec![
                text("separate"),
                done(),
            ])]));
            other_provider.seed(&history(other_provider.session_id));
            other_provider.run("different account").await.unwrap();
            assert_eq!(
                names(&other_provider.requests()[0]),
                ["first", "second", "third"]
            );
        }
    }

    #[tokio::test]
    async fn new_tool_images_can_be_reduced_without_rerunning_the_tool_or_removing_the_upload() {
        let mut output = ToolOutput::text("two images, one call");
        output.images = vec![
            shot_image(Some("first.png")),
            shot_image(Some("second.png")),
        ];
        let (tool, _) = mock_tool_with_output("read", true, vec![], output);
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("once", "read"),
                    call_args("once", "{}"),
                    done(),
                ]),
                rejected("Maximum number of images is 2"),
                Script::ok(vec![text("complete"), done()]),
            ])
            .with_tools(vec![tool]),
        );
        h.run_with_images("compare", vec![upload("current.png")])
            .await
            .unwrap();
        let requests = h.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            names(&requests[1]),
            ["current.png", "first.png", "second.png"]
        );
        assert_eq!(names(&requests[2]), ["current.png", "second.png"]);
        assert_tool_calls_paired(&requests[2].messages);
        let saved = h.messages();
        let results: Vec<_> = saved
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| {
                if let MessagePart::ToolResult {
                    call_id, images, ..
                } = p
                {
                    Some((call_id.as_str(), images.len()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(results, [("once", 2)]);
    }

    fn screenshots(id: Uuid, at: i64) -> Message {
        let mut parts = vec![MessagePart::text("four reference frames")];
        for n in ["a", "b", "c", "d"] {
            parts.push(MessagePart::image(
                "image/png",
                SHOT_PNG_B64,
                Some(n.into()),
            ));
        }
        Message::new(id, Role::User, parts, at)
    }

    #[tokio::test]
    async fn uncertain_caps_survive_turns_but_expire_at_a_compaction_boundary() {
        for (reason, after) in [
            ("Too many images", vec!["a", "b", "c", "d"]),
            (
                "Too many images (at most 2 images per message)",
                vec!["a", "b", "c", "d"],
            ),
            ("Request body too large", vec!["a", "b", "c", "d"]),
            ("At most 2 images per request", vec!["c", "d"]),
        ] {
            let mut h = harness(Options::new(vec![
                rejected(reason),
                Script::ok(vec![text("ok"), done()]),
                Script::ok(vec![text("stable"), done()]),
                Script::ok(vec![text("fresh"), done()]),
            ]));
            let id = h.session_id;
            h.seed(&[screenshots(id, 1)]);
            h.run("first").await.unwrap();
            h.run("unchanged").await.unwrap();
            let previous = h.messages().last().unwrap().id;
            h.seed(&[
                Message::new(
                    id,
                    Role::System,
                    vec![MessagePart::compaction("summary", previous)],
                    opencode_core::now_millis(),
                ),
                screenshots(id, opencode_core::now_millis()),
            ]);
            h.run("after summary").await.unwrap();
            let requests = h.requests();
            assert_eq!(requests.len(), 4);
            assert_eq!(names(&requests[0]), ["a", "b", "c", "d"]);
            assert_eq!(names(&requests[1]), ["c", "d"], "{reason}");
            assert_eq!(names(&requests[2]), ["c", "d"], "{reason}");
            assert_eq!(names(&requests[3]), after, "{reason}");
        }
    }

    #[tokio::test]
    async fn payload_budget_uses_encoded_sizes_keeps_explicit_uploads_and_does_not_spill_into_other_chats(
    ) {
        let mut h = harness(Options::new(vec![
            Script::launch_error(ProviderError::Http {
                status: 413,
                message: "request entity too large".into(),
                retry_after: None,
            }),
            Script::ok(vec![text("ok"), done()]),
            Script::ok(vec![text("new chat"), done()]),
        ]));
        let prior = Message::new(
            h.session_id,
            Role::User,
            vec![
                MessagePart::document("application/pdf", "Q".repeat(12 * 1024), None),
                MessagePart::image("image/png", SHOT_PNG_B64, Some("small".into())),
            ],
            1,
        );
        h.seed(std::slice::from_ref(&prior));
        h.run_with_images("now", vec![upload("reserved")])
            .await
            .unwrap();
        additional_session(&h, None)
            .run_turn("other")
            .await
            .unwrap();
        let requests = h.requests();
        assert_eq!(names(&requests[1]), ["small", "reserved"]);
        assert!(
            matches!(&requests[1].messages[0].parts[0],MessagePart::Text{text} if text.contains("Earlier PDF omitted"))
        );
        assert_eq!(names(&requests[2]), ["first", "second", "third"]);
        assert_eq!(h.messages()[0], prior);
    }

    #[tokio::test]
    async fn concurrent_route_observations_cannot_relax_a_stricter_accepted_cap() {
        struct TwoFailures {
            arrivals: tokio::sync::Barrier,
            index: std::sync::atomic::AtomicUsize,
            accepted: std::sync::Mutex<Vec<usize>>,
        }
        #[async_trait::async_trait]
        impl Provider for TwoFailures {
            fn name(&self) -> &str {
                "mock"
            }
            async fn stream(
                &self,
                request: CompletionRequest,
            ) -> Result<ProviderStream, ProviderError> {
                let index = self.index.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if index < 2 {
                    assert_eq!(names(&request).len(), 3);
                    self.arrivals.wait().await;
                    return Err(ProviderError::Http {
                        status: 400,
                        message: format!("At most {} images per request", index + 1),
                        retry_after: None,
                    });
                }
                self.accepted.lock().unwrap().push(names(&request).len());
                Ok(Box::pin(futures::stream::iter([
                    Ok(text("success")),
                    Ok(done()),
                ])))
            }
        }
        let provider = Arc::new(TwoFailures {
            arrivals: tokio::sync::Barrier::new(2),
            index: std::sync::atomic::AtomicUsize::new(0),
            accepted: Default::default(),
        });
        let h = harness(Options::new(vec![]));
        let next = || {
            let mut config = h.runner.config().clone();
            config.session_id = Uuid::new_v4();
            config.provider = provider.clone();
            h.seed(&history(config.session_id));
            AgentRunner::new(config)
        };
        let (a, b) = (next(), next());
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(a.run_turn("a"), b.run_turn("b"))
        })
        .await
        .unwrap();
        first.unwrap();
        second.unwrap();
        next().run_turn("new session").await.unwrap();
        let mut counts = provider.accepted.lock().unwrap().clone();
        assert_eq!(counts.pop(), Some(1));
        counts.sort_unstable();
        assert_eq!(counts, [1, 2]);
    }
}

#[tokio::test]
async fn shell_exit_code_uses_only_typed_process_metadata_even_after_spill() {
    struct Shell {
        tool: &'static str,
        permission: PermissionAction,
        body: ToolOutput,
    }
    #[async_trait]
    impl Tool for Shell {
        fn name(&self) -> &str {
            self.tool
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(self.name(), "shell fixture", json!({"type":"object"}))
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            Some(self.permission)
        }
        fn is_read_only(&self) -> bool {
            false
        }
        fn affected_paths(&self, _: &Value) -> Vec<PathBuf> {
            Vec::new()
        }
        async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
            ctx.ensure_writable()?;
            Ok(self.body.clone())
        }
    }
    for (name, permission, code, expected, large) in [
        ("bash", PermissionAction::Shell, json!(0), Some(0u32), false),
        ("bash", PermissionAction::Shell, json!(37), Some(37), true),
        (
            "bash",
            PermissionAction::Shell,
            json!(u32::MAX),
            Some(u32::MAX),
            false,
        ),
        ("bash", PermissionAction::Shell, json!(-1), None, false),
        (
            "bash",
            PermissionAction::Shell,
            json!(u64::MAX),
            None,
            false,
        ),
        ("bash", PermissionAction::Shell, json!("3"), None, false),
        ("bash", PermissionAction::Shell, Value::Null, None, false),
        ("bash", PermissionAction::Mcp, json!(2), None, false),
        ("other", PermissionAction::Shell, json!(7), None, false),
    ] {
        let mut body = ToolOutput::text(if large {
            oversized_output()
        } else {
            "Exit code: 99\n".to_owned()
        });
        body.metadata = json!({"exit_code":code,"detail":"PRIVATE_METADATA"});
        let tool = Arc::new(Shell {
            tool: name,
            permission,
            body,
        });
        let mut h = harness(
            Options::new(vec![
                Script::ok(vec![
                    call_start("job", name),
                    call_args("job", "{}"),
                    done(),
                ]),
                Script::ok(vec![text("done"), done()]),
            ])
            .with_tools(vec![tool]),
        );
        assert_eq!(
            h.run("check status").await.unwrap().reason,
            TurnStopReason::Completed
        );
        let events = h
            .events()
            .iter()
            .filter_map(|event| {
                if let AgentEvent::ToolCallCompleted {
                    exit_code,
                    is_error,
                    cancelled,
                    truncated,
                    ..
                } = event
                {
                    assert!(!is_error && !cancelled);
                    assert_eq!(*truncated, large);
                    let encoded = serde_json::to_string(event).unwrap();
                    assert!(!encoded.contains("PRIVATE_METADATA"));
                    Some(*exit_code)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(events, [expected]);
        let receipts = h
            .messages()
            .into_iter()
            .flat_map(|m| m.parts)
            .filter_map(|part| match part {
                MessagePart::ToolResult {
                    call_id,
                    name: tool_name,
                    is_error,
                    cancelled,
                    exit_code,
                    truncated,
                    ..
                } if call_id == "job" => {
                    assert_eq!(tool_name, name);
                    assert!(!is_error && !cancelled);
                    assert_eq!(truncated, large);
                    Some(exit_code)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(receipts, [expected]);
    }
}
