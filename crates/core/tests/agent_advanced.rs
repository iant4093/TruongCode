//! Integration tests for the T1.D2 agent runtime behaviour:
//!
//! 1. Build / Plan / Explore mode control (tool advertisement, mutation
//!    rejection, runtime mode switching).
//! 2. The built-in read-only `explore` subagent (config wiring, child session,
//!    cheap model, read-only/Explore context, summary-only output, permission
//!    denial, cancellation propagation, recursion guard).
//! 3. Automatic and explicit context compaction (threshold, post-compaction
//!    request contents, failure non-fatal, todo preservation).
//! 4. Detached async session titling (success, fallback, already-titled,
//!    one-time only, non-blocking).
//!
//! Everything runs in-process against scripted mock providers, mock tools, an
//! in-memory metadata-aware store, no-op tracker/snapshots, a recording mock
//! permission requester and a real `EventBus`. No network, no API keys, and
//! every temp directory is private to one test and removed on drop.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::agent::{
    AgentError, AgentRunner, AgentRunnerConfig, AllowAllPermissionRequester, CustomSubagentConfig,
    CustomSubagentTools, ImageAttachment, MessageStore, NoopFileTracker, NoopSnapshotManager,
    SessionInfo, SessionSpec, SubagentConfig, TurnOutcome, DEFAULT_EXPLORE_SYSTEM_PROMPT,
    DEFAULT_GENERAL_SYSTEM_PROMPT, EXPLORE_AGENT, GENERAL_AGENT, SUBAGENT_TOOL_NAME,
    TITLE_FALLBACK_CHARS,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role, TokenUsage, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::normalize_path;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::provider::{
    CompletionRequest, Provider, ProviderError, ProviderStream, StreamChunk,
};
use opencode_core::todo::{TodoItem, TodoStatus};
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

// ---------------------------------------------------------------------------
// Temp directory helper (no extra dev-dependency required)
// ---------------------------------------------------------------------------

/// Self-cleaning temp directory so every test owns its workspace and spillover
/// root and nothing leaks between tests.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("opencode-advanced-{label}-{}", Uuid::new_v4()));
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
// Scripted providers
// ---------------------------------------------------------------------------

/// One scripted provider response.
enum Script {
    /// Yield these stream items in order, then end the stream.
    Items(Vec<Result<StreamChunk, ProviderError>>),
    /// Fail before a stream is opened (`Provider::stream` returns `Err`).
    LaunchError(ProviderError),
}

impl Script {
    fn ok(chunks: Vec<StreamChunk>) -> Self {
        Script::Items(chunks.into_iter().map(Ok).collect())
    }

    fn launch_error(error: ProviderError) -> Self {
        Script::LaunchError(error)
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
        match script {
            Script::Items(items) => {
                let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
                    Box::pin(futures::stream::iter(items));
                Ok(stream)
            }
            Script::LaunchError(error) => Err(error),
        }
    }
}

/// Provider that signals when a stream is opened and then stays pending
/// forever. Used to observe child-provider start and cancellation propagation.
struct GatedStallProvider {
    started: Arc<Notify>,
    requests: Mutex<Vec<CompletionRequest>>,
}

impl GatedStallProvider {
    fn new() -> Self {
        Self {
            started: Arc::new(Notify::new()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl Provider for GatedStallProvider {
    fn name(&self) -> &str {
        "gated-stall"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.requests.lock().expect("requests lock").push(request);
        self.started.notify_one();
        let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
            Box::pin(futures::stream::pending());
        Ok(stream)
    }
}

/// Provider that delays inside `stream()` before answering — used to prove
/// `run_turn` returns before a deliberately slow title provider completes.
struct DelayedTitleProvider {
    delay: Duration,
    delivered: Arc<AtomicBool>,
    requests: Mutex<Vec<CompletionRequest>>,
}

impl DelayedTitleProvider {
    fn new(delay: Duration) -> Self {
        Self {
            delay,
            delivered: Arc::new(AtomicBool::new(false)),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn delivered(&self) -> bool {
        self.delivered.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl Provider for DelayedTitleProvider {
    fn name(&self) -> &str {
        "delayed-title"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.requests.lock().expect("requests lock").push(request);
        tokio::time::sleep(self.delay).await;
        self.delivered.store(true, Ordering::SeqCst);
        let items = vec![Ok(text("Delayed title")), Ok(done())];
        let stream: Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send>> =
            Box::pin(futures::stream::iter(items));
        Ok(stream)
    }
}

// ---------------------------------------------------------------------------
// Chunk constructors
// ---------------------------------------------------------------------------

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

fn usage(input_tokens: u32, output_tokens: u32) -> StreamChunk {
    StreamChunk::Usage(TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    })
}

fn done() -> StreamChunk {
    StreamChunk::Done {
        stop_reason: "end_turn".to_owned(),
    }
}

fn cheap_model() -> ModelSpec {
    ModelSpec {
        id: "cheap-explore-model".to_owned(),
        provider: "cheap".to_owned(),
        context_window: 8_000,
        max_output: 1024,
        supports_thinking: false,
        supports_caching: false,
        input_cost_per_mtok: 0.5,
        output_cost_per_mtok: 1.5,
    }
}

fn general_model() -> ModelSpec {
    ModelSpec {
        id: "general-write-model".to_owned(),
        provider: "general-mock".to_owned(),
        context_window: 16_000,
        max_output: 2048,
        supports_thinking: false,
        supports_caching: false,
        input_cost_per_mtok: 1.0,
        output_cost_per_mtok: 4.0,
    }
}

fn custom_model() -> ModelSpec {
    ModelSpec {
        id: "custom-agent-model".to_owned(),
        provider: "custom-mock".to_owned(),
        context_window: 12_000,
        max_output: 2048,
        supports_thinking: false,
        supports_caching: false,
        input_cost_per_mtok: 2.0,
        output_cost_per_mtok: 8.0,
    }
}

fn default_model() -> ModelSpec {
    ModelSpec {
        id: "test-model".to_owned(),
        provider: "mock".to_owned(),
        context_window: 200_000,
        max_output: 4096,
        supports_thinking: false,
        supports_caching: false,
        input_cost_per_mtok: 3.0,
        output_cost_per_mtok: 15.0,
    }
}

fn model_with_context(context_window: u32) -> ModelSpec {
    ModelSpec {
        context_window,
        ..default_model()
    }
}

// ---------------------------------------------------------------------------
// Metadata-aware in-memory store
// ---------------------------------------------------------------------------

/// In-memory [`MessageStore`] that also models session metadata (title, mode,
/// create-session) so titling, mode persistence and child-session creation can
/// be asserted without SQLite.
struct TestStore {
    state: Mutex<TestStoreState>,
    title_updates: AtomicUsize,
    created: Mutex<Vec<SessionInfo>>,
    mode_updates: Mutex<Vec<(Uuid, AgentMode)>>,
}

#[derive(Default)]
struct TestStoreState {
    messages: Vec<Message>,
    sessions: HashMap<Uuid, SessionInfo>,
}

impl TestStore {
    fn new() -> Self {
        Self {
            state: Mutex::new(TestStoreState::default()),
            title_updates: AtomicUsize::new(0),
            created: Mutex::new(Vec::new()),
            mode_updates: Mutex::new(Vec::new()),
        }
    }

    /// Seed a root session row so `session_title` reports it (the driver for
    /// titling) and `update_session_mode` has a row to update.
    fn seed_session(&self, session_id: Uuid, title: &str, mode: AgentMode) {
        let now = opencode_core::now_millis();
        self.state.lock().expect("state lock").sessions.insert(
            session_id,
            SessionInfo {
                id: session_id,
                parent_id: None,
                title: title.to_owned(),
                workspace_path: "/tmp/seed".to_owned(),
                mode,
                model_id: "test-model".to_owned(),
                created_at: now,
                updated_at: now,
            },
        );
    }

    fn messages_for(&self, session_id: Uuid) -> Vec<Message> {
        self.state
            .lock()
            .expect("state lock")
            .messages
            .iter()
            .filter(|message| message.session_id == session_id)
            .cloned()
            .collect()
    }

    fn title(&self, session_id: Uuid) -> Option<String> {
        self.state
            .lock()
            .expect("state lock")
            .sessions
            .get(&session_id)
            .map(|session| session.title.clone())
    }

    fn title_update_count(&self) -> usize {
        self.title_updates.load(Ordering::SeqCst)
    }

    fn created_sessions(&self) -> Vec<SessionInfo> {
        self.created.lock().expect("created lock").clone()
    }

    fn mode_updates(&self) -> Vec<(Uuid, AgentMode)> {
        self.mode_updates.lock().expect("mode updates lock").clone()
    }
}

impl MessageStore for TestStore {
    fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, AgentError> {
        Ok(self.messages_for(session_id))
    }

    fn save_message(&self, message: &Message) -> Result<(), AgentError> {
        let mut state = self.state.lock().expect("state lock");
        match state
            .messages
            .iter_mut()
            .find(|stored| stored.id == message.id)
        {
            Some(stored) => {
                if stored.session_id != message.session_id {
                    return Err(AgentError::Storage(format!(
                        "message {} belongs to session {}, not {}",
                        message.id, stored.session_id, message.session_id
                    )));
                }
                *stored = message.clone();
            }
            None => state.messages.push(message.clone()),
        }
        Ok(())
    }

    fn update_session_title(&self, session_id: Uuid, title: &str) -> Result<(), AgentError> {
        self.title_updates.fetch_add(1, Ordering::SeqCst);
        let mut state = self.state.lock().expect("state lock");
        let Some(session) = state.sessions.get_mut(&session_id) else {
            return Err(AgentError::Storage(format!(
                "session not found: {session_id}"
            )));
        };
        session.title = title.to_owned();
        session.updated_at = opencode_core::now_millis();
        Ok(())
    }

    fn session_title(&self, session_id: Uuid) -> Result<Option<String>, AgentError> {
        Ok(self
            .state
            .lock()
            .expect("state lock")
            .sessions
            .get(&session_id)
            .map(|session| session.title.clone()))
    }

    fn update_session_mode(&self, session_id: Uuid, mode: AgentMode) -> Result<(), AgentError> {
        self.mode_updates
            .lock()
            .expect("mode updates lock")
            .push((session_id, mode));
        if let Some(session) = self
            .state
            .lock()
            .expect("state lock")
            .sessions
            .get_mut(&session_id)
        {
            session.mode = mode;
        }
        Ok(())
    }

    fn create_session(&self, spec: &SessionSpec) -> Result<SessionInfo, AgentError> {
        let now = opencode_core::now_millis();
        let info = SessionInfo {
            id: Uuid::new_v4(),
            parent_id: spec.parent_id,
            title: spec.title.clone(),
            workspace_path: spec.workspace_path.clone(),
            mode: spec.mode,
            model_id: spec.model_id.clone(),
            created_at: now,
            updated_at: now,
        };
        self.state
            .lock()
            .expect("state lock")
            .sessions
            .insert(info.id, info.clone());
        self.created
            .lock()
            .expect("created lock")
            .push(info.clone());
        Ok(info)
    }
}

// ---------------------------------------------------------------------------
// Mock tools
// ---------------------------------------------------------------------------

/// Snapshot of the `ToolContext` a probe tool saw.
#[derive(Debug, Clone, PartialEq)]
struct ProbeSnapshot {
    session_id: Uuid,
    message_id: Uuid,
    call_id: String,
    agent_mode: AgentMode,
    workspace_root: PathBuf,
    working_dir: PathBuf,
}

/// Read-only probe tool that records its arguments and `ToolContext` fields.
struct ProbeTool {
    name: &'static str,
    snapshots: Arc<Mutex<Vec<ProbeSnapshot>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl ProbeTool {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            snapshots: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn tool(&self) -> Arc<dyn Tool> {
        Arc::new(ProbeToolRef {
            name: self.name,
            snapshots: Arc::clone(&self.snapshots),
            calls: Arc::clone(&self.calls),
        })
    }

    fn snapshots(&self) -> Vec<ProbeSnapshot> {
        self.snapshots.lock().expect("snapshots lock").clone()
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("calls lock").clone()
    }
}

struct ProbeToolRef {
    name: &'static str,
    snapshots: Arc<Mutex<Vec<ProbeSnapshot>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for ProbeToolRef {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name,
            "read-only probe tool",
            json!({ "type": "object" }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        self.snapshots
            .lock()
            .expect("snapshots lock")
            .push(ProbeSnapshot {
                session_id: ctx.session_id,
                message_id: ctx.message_id,
                call_id: ctx.call_id.clone(),
                agent_mode: ctx.agent_mode,
                workspace_root: ctx.workspace_root.clone(),
                working_dir: ctx.working_dir.clone(),
            });
        Ok(ToolOutput::text("probed"))
    }
}

/// Mutating tool that records every execution.
struct WriteTool {
    name: &'static str,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl WriteTool {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn tool(&self) -> Arc<dyn Tool> {
        Arc::new(WriteToolRef {
            name: self.name,
            calls: Arc::clone(&self.calls),
        })
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("calls lock").clone()
    }
}

struct WriteToolRef {
    name: &'static str,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for WriteToolRef {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name,
            "mutating write tool",
            json!({ "type": "object" }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        false
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.lock().expect("calls lock").push(args);
        Ok(ToolOutput::text("wrote"))
    }
}

/// Real file-writing test tool (T47): enforces writable mode, asks the shared
/// permission requester for `Edit` on the resolved path and writes the file
/// into the workspace.
struct FileWriteTool {
    records: Arc<Mutex<Vec<FileWriteRecord>>>,
}

#[derive(Debug, Clone)]
struct FileWriteRecord {
    session_id: Uuid,
    agent_mode: AgentMode,
    path: PathBuf,
}

impl FileWriteTool {
    fn new() -> Self {
        Self {
            records: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn tool(&self) -> Arc<dyn Tool> {
        Arc::new(FileWriteToolRef {
            records: Arc::clone(&self.records),
        })
    }

    fn records(&self) -> Vec<FileWriteRecord> {
        self.records.lock().expect("records lock").clone()
    }
}

struct FileWriteToolRef {
    records: Arc<Mutex<Vec<FileWriteRecord>>>,
}

#[async_trait]
impl Tool for FileWriteToolRef {
    fn name(&self) -> &str {
        "write"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "write",
            "write a file in the workspace",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Edit)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("missing `path`".to_owned()))?;
        let content = args
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("missing `content`".to_owned()))?;
        ctx.ensure_writable()?;
        let resolved = ctx.resolve_path(path);
        ctx.check_permission(PermissionAction::Edit, resolved.display().to_string())
            .await?;
        std::fs::write(&resolved, content)
            .map_err(|error| ToolError::Other(format!("write failed: {error}")))?;
        self.records
            .lock()
            .expect("records lock")
            .push(FileWriteRecord {
                session_id: ctx.session_id,
                agent_mode: ctx.agent_mode,
                path: resolved,
            });
        Ok(ToolOutput::text(format!("wrote {}", path)))
    }
}

/// Read-only tool that switches the runner's live mode from inside a step.
struct SwitchModeTool {
    name: &'static str,
    runner: Arc<Mutex<Option<AgentRunner>>>,
    target: AgentMode,
    seen: Arc<Mutex<Vec<(AgentMode, Uuid)>>>,
}

impl SwitchModeTool {
    fn new(name: &'static str, runner: Arc<Mutex<Option<AgentRunner>>>, target: AgentMode) -> Self {
        Self {
            name,
            runner,
            target,
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn tool(&self) -> Arc<dyn Tool> {
        Arc::new(SwitchModeToolRef {
            name: self.name,
            runner: Arc::clone(&self.runner),
            target: self.target,
            seen: Arc::clone(&self.seen),
        })
    }

    fn seen(&self) -> Vec<(AgentMode, Uuid)> {
        self.seen.lock().expect("seen lock").clone()
    }
}

struct SwitchModeToolRef {
    name: &'static str,
    runner: Arc<Mutex<Option<AgentRunner>>>,
    target: AgentMode,
    seen: Arc<Mutex<Vec<(AgentMode, Uuid)>>>,
}

#[async_trait]
impl Tool for SwitchModeToolRef {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "mode switch tool", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.seen
            .lock()
            .expect("seen lock")
            .push((ctx.agent_mode, ctx.session_id));
        let runner = self.runner.lock().expect("runner slot lock").clone();
        if let Some(runner) = runner {
            runner.set_mode(self.target);
        }
        Ok(ToolOutput::text(format!("switched to {}", self.target)))
    }
}

/// Mock of the built-in `todowrite` tool: replaces the list and mirrors it in
/// `ToolOutput.metadata["todos"]` (the runner captures it for compaction).
struct TodoWriteMock {
    name: &'static str,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[derive(Debug, Deserialize)]
struct TodoWriteArgs {
    todos: Vec<TodoItem>,
}

impl TodoWriteMock {
    fn new() -> Self {
        Self {
            name: "todowrite",
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn tool(&self) -> Arc<dyn Tool> {
        Arc::new(TodoWriteToolRef {
            name: self.name,
            calls: Arc::clone(&self.calls),
        })
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("calls lock").clone()
    }
}

struct TodoWriteToolRef {
    name: &'static str,
    calls: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Tool for TodoWriteToolRef {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name, "mock todowrite", json!({ "type": "object" }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let parsed: TodoWriteArgs = serde_json::from_value(args.clone())
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        self.calls.lock().expect("calls lock").push(args);
        Ok(ToolOutput {
            content: "Todos updated".to_owned(),
            diff: None,
            metadata: json!({ "todos": parsed.todos }),
            truncated: false,
            images: Vec::new(),
        })
    }
}

// ---------------------------------------------------------------------------
// Permission requester mock
// ---------------------------------------------------------------------------

/// Permission requester that records every request and returns a fixed answer.
struct RecordingRequester {
    requests: Mutex<Vec<PermissionRequest>>,
    decision: PermissionDecision,
}

impl RecordingRequester {
    fn new(decision: PermissionDecision) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            decision,
        }
    }

    fn requests(&self) -> Vec<PermissionRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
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

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Options {
    scripts: Vec<Script>,
    model: ModelSpec,
    tools: Vec<Arc<dyn Tool>>,
    max_steps_per_turn: usize,
    mode: AgentMode,
    system_prompt: String,
    permission_requester: Option<Arc<dyn PermissionRequester>>,
    store: Option<Arc<TestStore>>,
    session_id: Option<Uuid>,
    subagent: Option<SubagentConfig>,
    general_subagent: Option<SubagentConfig>,
    title_model: Option<(Arc<dyn Provider>, ModelSpec)>,
    custom_subagents: Vec<CustomSubagentConfig>,
    compaction_threshold: Option<f64>,
    title_timeout: Option<Duration>,
}

impl Options {
    fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts,
            model: default_model(),
            tools: Vec::new(),
            max_steps_per_turn: 50,
            mode: AgentMode::Build,
            system_prompt: "You are a test agent.".to_owned(),
            permission_requester: None,
            store: None,
            session_id: None,
            subagent: None,
            general_subagent: None,
            title_model: None,
            custom_subagents: Vec::new(),
            compaction_threshold: None,
            title_timeout: None,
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

    fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    fn with_permission_requester(mut self, requester: Arc<dyn PermissionRequester>) -> Self {
        self.permission_requester = Some(requester);
        self
    }

    fn with_store(mut self, store: Arc<TestStore>) -> Self {
        self.store = Some(store);
        self
    }

    fn with_session_id(mut self, session_id: Uuid) -> Self {
        self.session_id = Some(session_id);
        self
    }

    fn with_subagent(mut self, subagent: SubagentConfig) -> Self {
        self.subagent = Some(subagent);
        self
    }

    fn with_general_subagent(mut self, general_subagent: SubagentConfig) -> Self {
        self.general_subagent = Some(general_subagent);
        self
    }

    fn with_title_model(mut self, provider: Arc<dyn Provider>, model: ModelSpec) -> Self {
        self.title_model = Some((provider, model));
        self
    }

    fn with_custom_subagents(mut self, custom_subagents: Vec<CustomSubagentConfig>) -> Self {
        self.custom_subagents = custom_subagents;
        self
    }

    fn with_compaction_threshold(mut self, threshold: f64) -> Self {
        self.compaction_threshold = Some(threshold);
        self
    }

    fn with_title_timeout(mut self, timeout: Duration) -> Self {
        self.title_timeout = Some(timeout);
        self
    }
}

struct Harness {
    provider: Arc<ScriptedProvider>,
    store: Arc<TestStore>,
    receiver: broadcast::Receiver<AgentEvent>,
    cancel: CancellationToken,
    session_id: Uuid,
    workspace: PathBuf,
    _temp: TempDir,
    runner: AgentRunner,
    collected: Vec<AgentEvent>,
}

impl Harness {
    fn events(&self) -> &[AgentEvent] {
        &self.collected
    }

    fn messages(&self, session_id: Uuid) -> Vec<Message> {
        self.store.messages_for(session_id)
    }

    fn requests(&self) -> Vec<CompletionRequest> {
        self.provider.requests()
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

    async fn wait_for_session_updated(&mut self) -> AgentEvent {
        let session_id = self.session_id;
        self.wait_for(|event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id: id, .. } if *id == session_id
            )
        })
        .await
    }
}

fn harness(options: Options) -> Harness {
    let Options {
        scripts,
        model,
        tools,
        max_steps_per_turn,
        mode,
        system_prompt,
        permission_requester,
        store,
        session_id,
        subagent,
        general_subagent,
        title_model,
        custom_subagents,
        compaction_threshold,
        title_timeout,
    } = options;

    let temp = TempDir::new("advanced");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("create workspace dir");
    let output_dir = temp.path().join("outputs");

    let provider = Arc::new(ScriptedProvider::new(scripts));
    let store = store.unwrap_or_else(|| Arc::new(TestStore::new()));
    let events = EventBus::new(1024);
    let receiver = events.subscribe();
    let cancel = CancellationToken::new();
    let session_id = session_id.unwrap_or_else(Uuid::new_v4);
    let permission_requester: Arc<dyn PermissionRequester> =
        permission_requester.unwrap_or_else(|| Arc::new(AllowAllPermissionRequester));

    let mut builder = AgentRunnerConfig::new(
        session_id,
        Arc::clone(&provider) as Arc<dyn Provider>,
        model,
        system_prompt,
        Arc::clone(&store) as Arc<dyn MessageStore>,
    )
    .with_tools(tools)
    .with_workspace(workspace.clone(), workspace.clone())
    .with_mode(mode)
    .with_max_steps_per_turn(max_steps_per_turn)
    .with_events(events)
    .with_cancel(cancel.clone())
    .with_file_tracker(Arc::new(NoopFileTracker))
    .with_snapshots(Arc::new(NoopSnapshotManager))
    .with_permission_requester(permission_requester)
    .with_tool_output_dir(Some(output_dir));
    if let Some(subagent) = subagent {
        builder = builder.with_subagent(subagent);
    }
    if let Some(general_subagent) = general_subagent {
        builder = builder.with_general_subagent(general_subagent);
    }
    if !custom_subagents.is_empty() {
        builder = builder.with_custom_subagents(custom_subagents);
    }
    if let Some((provider, model)) = title_model {
        builder = builder.with_title_model(provider, model);
    }
    if let Some(threshold) = compaction_threshold {
        builder = builder.with_compaction_threshold(threshold);
    }
    if let Some(timeout) = title_timeout {
        builder = builder.with_title_timeout(timeout);
    }
    let runner = AgentRunner::new(builder);

    Harness {
        provider,
        store,
        receiver,
        cancel,
        session_id,
        workspace,
        _temp: temp,
        runner,
        collected: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Event / request / message inspection helpers
// ---------------------------------------------------------------------------

fn event_tag(event: &AgentEvent) -> &'static str {
    match event {
        AgentEvent::SessionCreated { .. } => "session_created",
        AgentEvent::SessionUpdated { .. } => "session_updated",
        AgentEvent::TextDelta { .. } => "text_delta",
        AgentEvent::ReasoningDelta { .. } => "reasoning_delta",
        AgentEvent::ToolCallStarted { .. } => "tool_call_started",
        AgentEvent::ToolCallProgress { .. } => "tool_call_progress",
        AgentEvent::ToolCallCompleted { .. } => "tool_call_completed",
        AgentEvent::PermissionRequested { .. } => "permission_requested",
        AgentEvent::PermissionResolved { .. } => "permission_resolved",
        AgentEvent::DiagnosticsUpdated { .. } => "diagnostics_updated",
        AgentEvent::ContextCompacted { .. } => "context_compacted",
        AgentEvent::TodoListUpdated { .. } => "todo_list_updated",
        AgentEvent::SteerInjected { .. } => "steer_injected",
        AgentEvent::StepFinished { .. } => "step_finished",
        AgentEvent::TurnFinished { .. } => "turn_finished",
        AgentEvent::Error { .. } => "error",
    }
}

fn tool_names(request: &CompletionRequest) -> Vec<String> {
    request.tools.iter().map(|tool| tool.name.clone()).collect()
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

#[derive(Debug, Clone, PartialEq)]
struct ToolResultView {
    call_id: String,
    name: String,
    output: String,
    is_error: bool,
    truncated: bool,
}

fn collect_tool_results(messages: &[Message]) -> Vec<ToolResultView> {
    let mut results = Vec::new();
    for message in messages {
        for part in &message.parts {
            if let MessagePart::ToolResult {
                call_id,
                name,
                output,
                is_error,
                truncated,
                ..
            } = part
            {
                results.push(ToolResultView {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    output: output.clone(),
                    is_error: *is_error,
                    truncated: *truncated,
                });
            }
        }
    }
    results
}

fn find_tool_result<'a>(results: &'a [ToolResultView], name: &str) -> &'a ToolResultView {
    results
        .iter()
        .find(|result| result.name == name)
        .unwrap_or_else(|| panic!("no tool result named `{name}` in {results:?}"))
}

#[derive(Debug, Clone, PartialEq)]
struct SessionCreatedView {
    session_id: Uuid,
    parent_id: Option<Uuid>,
    title: String,
    workspace_path: String,
    mode: AgentMode,
    model_id: String,
    created_at: i64,
}

fn session_created(events: &[AgentEvent]) -> Vec<SessionCreatedView> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SessionCreated {
                session_id,
                parent_id,
                title,
                workspace_path,
                mode,
                model_id,
                created_at,
            } => Some(SessionCreatedView {
                session_id: *session_id,
                parent_id: *parent_id,
                title: title.clone(),
                workspace_path: workspace_path.clone(),
                mode: *mode,
                model_id: model_id.clone(),
                created_at: *created_at,
            }),
            _ => None,
        })
        .collect()
}

fn session_updated(events: &[AgentEvent]) -> Vec<(Uuid, Option<String>, i64)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SessionUpdated {
                session_id,
                title,
                updated_at,
            } => Some((*session_id, title.clone(), *updated_at)),
            _ => None,
        })
        .collect()
}

fn context_compacted(events: &[AgentEvent]) -> Vec<(Uuid, String, Uuid)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompacted {
                session_id,
                summary,
                compacted_up_to_message_id,
            } => Some((*session_id, summary.clone(), *compacted_up_to_message_id)),
            _ => None,
        })
        .collect()
}

fn turn_finished_for(events: &[AgentEvent], session_id: Uuid) -> Vec<(u32, TurnStopReason)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished {
                session_id: event_session,
                steps,
                reason,
            } if *event_session == session_id => Some((*steps, *reason)),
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

fn step_finished_for(events: &[AgentEvent], session_id: Uuid) -> Vec<(u32, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished {
                session_id: event_session,
                step,
                model_id,
                ..
            } if *event_session == session_id => Some((*step, model_id.clone())),
            _ => None,
        })
        .collect()
}

fn event_index<F>(events: &[AgentEvent], predicate: F) -> Option<usize>
where
    F: Fn(&AgentEvent) -> bool,
{
    events.iter().position(predicate)
}

/// Normalize a prompt the same way the title fallback documents: collapse
/// whitespace/newlines and trim.
fn normalized_prompt(prompt: &str) -> String {
    prompt.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn expected_fallback_title(prompt: &str) -> String {
    let normalized = normalized_prompt(prompt);
    normalized
        .chars()
        .take(TITLE_FALLBACK_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn direct_context(
    session_id: Uuid,
    workspace: PathBuf,
    mode: AgentMode,
    cancel: CancellationToken,
    permission_requester: Arc<dyn PermissionRequester>,
) -> ToolContext {
    ToolContext {
        session_id,
        message_id: Uuid::new_v4(),
        call_id: "call-direct".to_owned(),
        workspace_root: workspace.clone(),
        working_dir: workspace,
        agent_mode: mode,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester,
        events: EventBus::default(),
    }
}

// ===========================================================================
// 1. Mode handling
// ===========================================================================

#[tokio::test]
async fn build_plan_and_explore_advertise_mode_appropriate_tools() {
    let probe = ProbeTool::new("probe");
    let write = WriteTool::new("write");
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let cheap_model = cheap_model();

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![text("build answer"), done()]),
            Script::ok(vec![text("plan answer"), done()]),
            Script::ok(vec![text("explore answer"), done()]),
            Script::ok(vec![
                call_start("c-restored", "write"),
                call_args("c-restored", r#"{"path":"restored.txt"}"#),
                done(),
            ]),
            Script::ok(vec![text("build restored"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model,
        )),
    );

    // Build: every registered tool, including mutating tools and subagent.
    assert_eq!(h.runner.mode(), AgentMode::Build);
    let outcome = h.run("first").await.expect("build turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        tool_names(&h.requests()[0]),
        vec!["probe", "write", "subagent"]
    );

    // Plan: only read-only tools. `subagent` is read-only; `write` is not.
    h.runner.set_mode(AgentMode::Plan);
    assert_eq!(h.runner.mode(), AgentMode::Plan);
    h.run("second").await.expect("plan turn");
    assert_eq!(tool_names(&h.requests()[1]), vec!["probe", "subagent"]);
    // `config().mode` stays the construction-time value; `mode()` is live.
    assert_eq!(h.runner.config().mode, AgentMode::Build);

    // Explore: read-only tools, never `subagent`.
    h.runner.set_mode(AgentMode::Explore);
    h.run("third").await.expect("explore turn");
    assert_eq!(tool_names(&h.requests()[2]), vec!["probe"]);

    // Switching back to Build restores the mutating tool and it executes again.
    h.runner.set_mode(AgentMode::Build);
    assert_eq!(h.runner.mode(), AgentMode::Build);
    let restored = h.run("fourth").await.expect("restored build turn");
    assert_eq!(restored.reason, TurnStopReason::Completed);
    assert_eq!(restored.final_text.as_deref(), Some("build restored"));
    assert_eq!(
        tool_names(&h.requests()[3]),
        vec!["probe", "write", "subagent"]
    );
    assert_eq!(
        tool_names(&h.requests()[4]),
        vec!["probe", "write", "subagent"]
    );
    assert_eq!(
        write.calls().len(),
        1,
        "switching back to Build must restore mutation execution"
    );

    // Every switch was persisted best-effort through the store.
    assert_eq!(
        h.store.mode_updates(),
        vec![
            (h.session_id, AgentMode::Plan),
            (h.session_id, AgentMode::Explore),
            (h.session_id, AgentMode::Build),
        ]
    );
    // No subagent was ever invoked.
    assert!(cheap.requests().is_empty());
    assert!(h.store.created_sessions().is_empty());
}

#[tokio::test]
async fn plan_mode_rejects_mutations_without_executing_them_and_tools_see_plan_mode() {
    let probe = ProbeTool::new("probe");
    let write = WriteTool::new("write");

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call-w", "write"),
                call_args("call-w", r#"{"path":"a.txt","content":"x"}"#),
                call_start("call-p", "probe"),
                call_args("call-p", "{}"),
                done(),
            ]),
            Script::ok(vec![text("done after rejection"), done()]),
        ])
        .with_mode(AgentMode::Plan)
        .with_tools(vec![probe.tool(), write.tool()]),
    );

    let outcome = h.run("plan it").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("done after rejection"));

    // Only read-only tools were advertised in either request.
    for request in h.requests() {
        assert_eq!(tool_names(&request), vec!["probe"]);
    }
    // The mutating tool was rejected, never executed.
    assert!(
        write.calls().is_empty(),
        "Plan mode must never execute a mutating tool"
    );
    let results = collect_tool_results(&h.messages(h.session_id));
    let rejected = find_tool_result(&results, "write");
    assert!(
        rejected.is_error,
        "withheld mutation must be an error result"
    );
    assert!(
        rejected.output.contains("not available in plan mode"),
        "unexpected rejection output: {}",
        rejected.output
    );
    // The read-only probe ran and saw `agent_mode == Plan` in its ToolContext.
    assert_eq!(probe.calls().len(), 1);
    let snapshots = probe.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].agent_mode, AgentMode::Plan);
    assert_eq!(snapshots[0].session_id, h.session_id);
}

#[tokio::test]
async fn runtime_mode_switch_takes_effect_on_the_next_step() {
    let probe = ProbeTool::new("probe");
    let write = WriteTool::new("write");
    let slot: Arc<Mutex<Option<AgentRunner>>> = Arc::new(Mutex::new(None));
    let switch = SwitchModeTool::new("switch_mode", Arc::clone(&slot), AgentMode::Plan);

    let mut h = harness(
        Options::new(vec![
            // Step 1 (Build): call the tool that flips the mode to Plan.
            Script::ok(vec![
                call_start("c-switch", "switch_mode"),
                call_args("c-switch", "{}"),
                done(),
            ]),
            // Step 2 (Plan): try to call the withheld mutating tool.
            Script::ok(vec![
                call_start("c-write", "write"),
                call_args("c-write", r#"{"path":"b.txt"}"#),
                done(),
            ]),
            // Step 3 (Plan): finish.
            Script::ok(vec![text("planned"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool(), switch.tool()]),
    );
    *slot.lock().expect("slot lock") = Some(h.runner.clone());

    let outcome = h.run("switch mid-turn").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("planned"));

    let requests = h.requests();
    assert_eq!(requests.len(), 3);
    // Build advertised the mutating tool; after the switch Plan did not.
    assert!(tool_names(&requests[0]).contains(&"write".to_owned()));
    assert_eq!(
        tool_names(&requests[1]),
        vec!["probe", "switch_mode"],
        "next step's tool definitions reflect the new mode"
    );
    assert_eq!(tool_names(&requests[2]), vec!["probe", "switch_mode"]);

    // The switch tool itself ran under the old (Build) mode; the write tool
    // was rejected under the new (Plan) mode and never executed.
    assert_eq!(switch.seen(), vec![(AgentMode::Build, h.session_id)]);
    assert!(write.calls().is_empty());
    let results = collect_tool_results(&h.messages(h.session_id));
    let rejected = find_tool_result(&results, "write");
    assert!(rejected.is_error);
    assert!(
        rejected.output.contains("not available in plan mode"),
        "unexpected: {}",
        rejected.output
    );
    assert_eq!(h.runner.mode(), AgentMode::Plan);
    assert_eq!(
        h.store.mode_updates(),
        vec![(h.session_id, AgentMode::Plan)]
    );
}

#[tokio::test]
async fn explore_mode_withholds_subagent_and_rejects_calling_it() {
    let probe = ProbeTool::new("probe");
    let write = WriteTool::new("write");
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("should not run"),
        done(),
    ])]));
    let cheap_model = cheap_model();

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c-sub", "subagent"),
                call_args("c-sub", r#"{"prompt":"sneak a child in"}"#),
                done(),
            ]),
            Script::ok(vec![text("explored"), done()]),
        ])
        .with_mode(AgentMode::Explore)
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model,
        )),
    );

    let outcome = h.run("explore").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    for request in h.requests() {
        assert_eq!(
            tool_names(&request),
            vec!["probe"],
            "Explore advertises read-only tools only and never subagent"
        );
    }
    let results = collect_tool_results(&h.messages(h.session_id));
    let rejected = find_tool_result(&results, "subagent");
    assert!(rejected.is_error);
    assert!(
        rejected.output.contains("not available in explore mode"),
        "unexpected: {}",
        rejected.output
    );
    assert!(
        h.store.created_sessions().is_empty(),
        "Explore must never create a child session"
    );
    assert!(
        cheap.requests().is_empty(),
        "Explore must never invoke the cheap explore provider"
    );
}

// ===========================================================================
// 2. Built-in `subagent` tool (explore)
// ===========================================================================

#[tokio::test]
async fn subagent_tool_runs_explore_child_and_returns_only_its_final_summary() {
    let probe = ProbeTool::new("probe");
    let write = WriteTool::new("write");
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: narrate, then call the read-only probe.
        Script::ok(vec![
            text("Let me look around. "),
            call_start("child-call", "probe"),
            call_args("child-call", r#"{"query":"answer"}"#),
            done(),
        ]),
        // Child step 2: final summary.
        Script::ok(vec![text("child final summary"), done()]),
    ]));

    let mut h = harness(
        Options::new(vec![
            // Parent step 1: call subagent.
            Script::ok(vec![
                call_start("parent-sub", "subagent"),
                call_args(
                    "parent-sub",
                    r#"{"prompt":"find the answer in the codebase"}"#,
                ),
                done(),
            ]),
            // Parent step 2: final answer.
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model.clone(),
        )),
    );

    // Config wiring registers the built-in tool from the final configuration.
    let subagent = h
        .runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == SUBAGENT_TOOL_NAME)
        .expect("subagent tool registered from SubagentConfig");
    assert_eq!(subagent.definition().name, SUBAGENT_TOOL_NAME);
    assert!(subagent.is_read_only());
    assert_eq!(
        subagent.permission_action(),
        Some(PermissionAction::Subagent)
    );

    let outcome = h.run("please investigate").await.expect("parent turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("parent done"));
    assert_eq!(
        tool_names(&h.requests()[0]),
        vec!["probe", "write", "subagent"]
    );

    // The child session was created with parent link, Explore mode and the
    // cheap explore model id in the same workspace.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "exactly one child session");
    let child = &created[0];
    assert_eq!(child.parent_id, Some(h.session_id));
    assert_eq!(child.mode, AgentMode::Explore);
    assert_eq!(child.model_id, cheap_model.id);
    assert_eq!(child.workspace_path, normalize_path(&h.workspace));
    assert_eq!(child.title, "");

    let created_events = session_created(h.events());
    assert_eq!(created_events.len(), 1);
    let created_event = &created_events[0];
    assert_eq!(created_event.session_id, child.id);
    assert_eq!(created_event.parent_id, Some(h.session_id));
    assert_eq!(created_event.mode, AgentMode::Explore);
    assert_eq!(created_event.model_id, cheap_model.id);
    assert_eq!(created_event.workspace_path, normalize_path(&h.workspace));
    assert_eq!(created_event.title, "");
    assert_eq!(created_event.created_at, child.created_at);

    // The cheap provider ran the child: cheap model id, only read-only tools
    // (never subagent), concise explore prompt, fresh child history.
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 2, "child ran two steps");
    for request in &cheap_requests {
        assert_eq!(request.model_id, cheap_model.id);
        assert_eq!(tool_names(request), vec!["probe"]);
        assert!(!request.tools.iter().any(|tool| tool.name == "subagent"));
        assert_eq!(request.system_prompt, DEFAULT_EXPLORE_SYSTEM_PROMPT);
    }
    assert!(cheap_requests[0]
        .messages
        .iter()
        .any(|message| message.role == Role::User
            && text_of(message) == "find the answer in the codebase"));
    assert_eq!(
        cheap_requests[0].messages.len(),
        1,
        "the child starts from a fresh conversation containing only the prompt"
    );

    // The child tool saw mode Explore and the child session id in its context.
    let snapshots = probe.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].session_id, child.id);
    assert_eq!(snapshots[0].agent_mode, AgentMode::Explore);
    assert_eq!(snapshots[0].workspace_root, h.workspace);

    // Child events carry the child session id (StepFinished, TextDelta, ...).
    let child_steps = step_finished_for(h.events(), child.id);
    assert_eq!(child_steps.len(), 2);
    assert_eq!(child_steps[0].1, cheap_model.id);
    let child_text: Vec<String> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta {
                session_id, delta, ..
            } if *session_id == child.id => Some(delta.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        child_text,
        vec![
            "Let me look around. ".to_owned(),
            "child final summary".to_owned()
        ]
    );
    // SessionCreated is published before the child's events.
    let created_position = event_index(h.events(), |event| {
        matches!(event, AgentEvent::SessionCreated { .. })
    })
    .expect("SessionCreated emitted");
    let first_child_step = event_index(h.events(), |event| {
        matches!(event, AgentEvent::StepFinished { session_id, .. } if *session_id == child.id)
    })
    .expect("child StepFinished emitted");
    assert!(created_position < first_child_step);

    // The parent tool result contains ONLY the child's final summary text.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(!subagent_result.is_error);
    assert_eq!(subagent_result.output, "child final summary");
    assert!(
        !subagent_result.output.contains("Let me look around."),
        "no child transcript may leak into the parent tool result"
    );
    // Parent's own history does not contain the child transcript.
    let parent_messages = h.messages(h.session_id);
    assert_eq!(parent_messages.len(), 4);
    assert!(!parent_messages
        .iter()
        .any(|message| message.session_id == child.id));
    // The child's history is intact in the store.
    assert_eq!(h.messages(child.id).len(), 4);
    // Parent kept its own StepFinished events on the parent session.
    assert_eq!(step_finished_for(h.events(), h.session_id).len(), 2);
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(2, TurnStopReason::Completed)]
    );
}

#[tokio::test]
async fn subagent_tool_validates_arguments_and_guards_recursion() {
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let cheap_model = cheap_model();
    let h = harness(
        Options::new(vec![])
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model,
            ))
            .with_permission_requester(Arc::new(AllowAllPermissionRequester)),
    );
    let subagent = h
        .runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == SUBAGENT_TOOL_NAME)
        .expect("subagent tool registered")
        .clone();
    let mut ctx = direct_context(
        h.session_id,
        h.workspace.clone(),
        AgentMode::Build,
        CancellationToken::new(),
        Arc::new(AllowAllPermissionRequester),
    );

    // The schema advertises both roles, with Explore as the default when the
    // optional `agent` argument is omitted.
    let definition = subagent.definition();
    assert_eq!(
        definition.parameters["properties"]["agent"]["enum"],
        json!([EXPLORE_AGENT, GENERAL_AGENT])
    );
    assert!(
        definition.description.contains("write-capable"),
        "description must explain the General role: {}",
        definition.description
    );
    assert!(
        definition.description.contains("read-only"),
        "description must explain the Explore role: {}",
        definition.description
    );
    assert!(subagent.is_read_only());

    // Missing `prompt`.
    match subagent.execute(json!({}), &ctx).await {
        Err(ToolError::InvalidArguments(message)) => {
            assert!(message.contains("prompt"), "unexpected: {message}")
        }
        other => panic!("expected InvalidArguments for missing prompt, got {other:?}"),
    }
    // Wrong type for `prompt`.
    match subagent.execute(json!({ "prompt": 42 }), &ctx).await {
        Err(ToolError::InvalidArguments(_)) => {}
        other => panic!("expected InvalidArguments for non-string prompt, got {other:?}"),
    }
    // Empty prompt.
    match subagent.execute(json!({ "prompt": "   " }), &ctx).await {
        Err(ToolError::InvalidArguments(message)) => {
            assert!(message.contains("prompt"), "unexpected: {message}")
        }
        other => panic!("expected InvalidArguments for empty prompt, got {other:?}"),
    }
    // Unsupported agent (only `explore` is accepted).
    match subagent
        .execute(json!({ "prompt": "hello", "agent": "build" }), &ctx)
        .await
    {
        Err(ToolError::InvalidArguments(message)) => {
            assert!(
                message.contains("unsupported agent `build`"),
                "unexpected: {message}"
            );
            assert!(message.contains(EXPLORE_AGENT), "unexpected: {message}");
        }
        other => panic!("expected InvalidArguments for unsupported agent, got {other:?}"),
    }
    // Unknown extra fields are malformed arguments.
    match subagent
        .execute(json!({ "prompt": "hello", "extra": true }), &ctx)
        .await
    {
        Err(ToolError::InvalidArguments(_)) => {}
        other => panic!("expected InvalidArguments for extra field, got {other:?}"),
    }

    // Recursion guard: an Explore tool context cannot invoke `subagent`.
    ctx.agent_mode = AgentMode::Explore;
    match subagent
        .execute(json!({ "prompt": "go deeper" }), &ctx)
        .await
    {
        Err(ToolError::Other(message)) => {
            assert!(message.contains("explore mode"), "unexpected: {message}")
        }
        other => panic!("expected Other for recursion guard, got {other:?}"),
    }

    // None of the rejected calls created a session or touched the provider.
    assert!(h.store.created_sessions().is_empty());
    assert!(h.store.messages_for(h.session_id).is_empty());
    assert!(cheap.requests().is_empty());
}

#[tokio::test]
async fn subagent_permission_denial_never_creates_a_child_session() {
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("never runs"),
        done(),
    ])]));
    let cheap_model = cheap_model();
    let requester = Arc::new(RecordingRequester::new(PermissionDecision::Deny));

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("sub", "subagent"),
                call_args("sub", r#"{"prompt":"do not run this"}"#),
                done(),
            ]),
            Script::ok(vec![text("parent continued"), done()]),
        ])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model,
        ))
        .with_permission_requester(Arc::clone(&requester) as Arc<dyn PermissionRequester>),
    );

    let outcome = h.run("try a subagent").await.expect("turn continues");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("parent continued"));

    // Permission was requested for the subagent action on `"<agent>: <prompt>"`.
    let requests = requester.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Subagent);
    assert_eq!(requests[0].target, "explore: do not run this");
    assert_eq!(requests[0].session_id, h.session_id);

    // Denied: no child session, no child runner, no cheap provider call.
    assert!(h.store.created_sessions().is_empty());
    assert!(cheap.requests().is_empty());
    assert!(session_created(h.events()).is_empty());

    let results = collect_tool_results(&h.messages(h.session_id));
    let denied = find_tool_result(&results, SUBAGENT_TOOL_NAME);
    assert!(denied.is_error);
    assert!(
        denied.output.contains("permission denied"),
        "unexpected: {}",
        denied.output
    );
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(2, TurnStopReason::Completed)]
    );
}

#[tokio::test]
async fn parent_cancellation_propagates_to_the_explore_child() {
    let cheap = Arc::new(GatedStallProvider::new());
    let cheap_model = cheap_model();
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("sub", "subagent"),
            call_args("sub", r#"{"prompt":"long running search"}"#),
            done(),
        ])])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model,
        )),
    );

    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("go").await });

    // Wait until the child's provider stream is open, then cancel the parent.
    tokio::time::timeout(Duration::from_secs(5), cheap.started.notified())
        .await
        .expect("child provider stream started");
    h.cancel.cancel();
    let outcome = task
        .await
        .expect("join parent task")
        .expect("parent turn result");
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);

    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    let child_id = created[0].id;
    assert_eq!(created[0].parent_id, Some(h.session_id));
    assert_eq!(created[0].mode, AgentMode::Explore);

    // The child inherited the parent's cancellation token and finished its turn
    // as Cancelled with its own session id (child events carry the child id).
    let child_finished = h
        .wait_for(|event| {
            matches!(
                event,
                AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                    if *session_id == child_id
            )
        })
        .await;
    assert_eq!(event_tag(&child_finished), "turn_finished");

    h.drain_events();
    assert!(
        h.events().iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, is_error: true, output, .. }
                if name == SUBAGENT_TOOL_NAME && output == "Cancelled by user"
        )),
        "parent must complete the subagent call with a synthetic cancelled result"
    );

    // Parent: exactly one TurnFinished, Cancelled, with a synthetic tool result.
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(1, TurnStopReason::Cancelled)]
    );
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let cancelled = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(cancelled.is_error);
    assert_eq!(cancelled.output, "Cancelled by user");

    // Child history stayed coherent: just the user prompt (the provider was
    // still pending, so there is no partial assistant message).
    let child_messages = h.messages(child_id);
    assert_eq!(child_messages.len(), 1);
    assert_eq!(child_messages[0].role, Role::User);
    assert_eq!(text_of(&child_messages[0]), "long running search");
    assert_eq!(cheap.requests().len(), 1);
}

#[tokio::test]
async fn subagent_returns_cancelled_when_the_child_is_cancelled() {
    let cheap = Arc::new(GatedStallProvider::new());
    let mut h = harness(
        Options::new(vec![])
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model(),
            ))
            .with_permission_requester(Arc::new(AllowAllPermissionRequester)),
    );
    let subagent = h
        .runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == SUBAGENT_TOOL_NAME)
        .expect("subagent tool registered")
        .clone();
    let cancel = CancellationToken::new();
    let ctx = direct_context(
        h.session_id,
        h.workspace.clone(),
        AgentMode::Build,
        cancel.clone(),
        Arc::new(AllowAllPermissionRequester),
    );
    let task = tokio::spawn(async move {
        subagent
            .execute(json!({ "prompt": "stall the child" }), &ctx)
            .await
    });

    tokio::time::timeout(Duration::from_secs(5), cheap.started.notified())
        .await
        .expect("child provider stream started");
    cancel.cancel();
    let result = task.await.expect("join subagent task");
    match result {
        Err(ToolError::Cancelled) => {}
        other => panic!("expected ToolError::Cancelled from a cancelled child, got {other:?}"),
    }

    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].parent_id, Some(h.session_id));
    // The child observed its inherited cancellation and finished as Cancelled.
    h.wait_for(|event| {
        matches!(
            event,
            AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                if *session_id == created[0].id
        )
    })
    .await;
    assert_eq!(cheap.requests().len(), 1);
}

#[tokio::test]
async fn explore_child_never_advertises_or_runs_subagent() {
    let probe = ProbeTool::new("probe");
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: attempt a recursive subagent call.
        Script::ok(vec![
            call_start("grand", "subagent"),
            call_args("grand", r#"{"prompt":"go deeper"}"#),
            done(),
        ]),
        // Child step 2: recover and finish.
        Script::ok(vec![text("child recovered and finished"), done()]),
    ]));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("sub", "subagent"),
                call_args("sub", r#"{"prompt":"investigate"}"#),
                done(),
            ]),
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model,
        )),
    );

    let outcome = h.run("start").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // The child request advertised only the read-only `probe`, never subagent.
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 2);
    for request in &cheap_requests {
        assert_eq!(tool_names(request), vec!["probe"]);
        assert!(!request.tools.iter().any(|tool| tool.name == "subagent"));
    }

    // Only the first-level child exists; the recursive call created no grandchild.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "no grandchild session may be created");
    let child_id = created[0].id;
    let child_results = collect_tool_results(&h.messages(child_id));
    let rejected = find_tool_result(&child_results, "subagent");
    assert!(rejected.is_error);
    assert!(
        rejected.output.contains("Unknown tool: subagent"),
        "unexpected: {}",
        rejected.output
    );

    // The child recovered and its summary reached the parent.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert_eq!(subagent_result.output, "child recovered and finished");
}

// ===========================================================================
// 2b. Built-in `subagent` tool — General (T47)
// ===========================================================================

#[tokio::test]
async fn subagent_tool_runs_general_child_that_writes_a_real_file_and_returns_only_its_summary() {
    let probe = ProbeTool::new("probe");
    let write = FileWriteTool::new();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("explore must not run"),
        done(),
    ])]));
    let general = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: perform a real file edit through the full toolset.
        Script::ok(vec![
            text("Working. "),
            call_start("child-write", "write"),
            call_args(
                "child-write",
                r#"{"path":"general-output.txt","content":"written by the general child\n"}"#,
            ),
            done(),
        ]),
        // Child step 2: concise final summary.
        Script::ok(vec![text("general final summary"), done()]),
    ]));
    let general_spec = general_model();
    let prompt = "create the general output file";
    let requester = Arc::new(RecordingRequester::new(PermissionDecision::Allow));

    let mut h = harness(
        Options::new(vec![
            // Parent step 1: call the subagent tool with `agent: "general"`.
            Script::ok(vec![
                call_start("parent-general", "subagent"),
                call_args(
                    "parent-general",
                    r#"{"prompt":"create the general output file","agent":"general"}"#,
                ),
                done(),
            ]),
            // Parent step 2: final answer.
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        ))
        .with_general_subagent(SubagentConfig::new(
            Arc::clone(&general) as Arc<dyn Provider>,
            general_spec.clone(),
        ))
        .with_permission_requester(Arc::clone(&requester) as Arc<dyn PermissionRequester>),
    );
    assert!(
        h.runner.config().general_subagent.is_some(),
        "the runner holds the general subagent wiring"
    );
    assert_eq!(
        h.runner
            .config()
            .tools
            .iter()
            .filter(|tool| tool.name() == SUBAGENT_TOOL_NAME)
            .count(),
        1,
        "both wirings register exactly one built-in subagent tool"
    );

    let outcome = h.run("please delegate").await.expect("parent turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("parent done"));
    assert_eq!(
        tool_names(&h.requests()[0]),
        vec!["probe", "write", "subagent"],
        "parent advertises its tools plus the built-in subagent tool"
    );

    // A real child session was created: parent link, Build mode, general model,
    // same workspace and a first-prompt task label.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "exactly one general child session");
    let child = &created[0];
    assert_eq!(child.parent_id, Some(h.session_id));
    assert_eq!(child.mode, AgentMode::Build, "General is write-capable");
    assert_eq!(child.model_id, general_spec.id);
    assert_eq!(child.workspace_path, normalize_path(&h.workspace));
    assert_eq!(child.title, "create the general output file");

    let created_events = session_created(h.events());
    assert_eq!(created_events.len(), 1);
    let created_event = &created_events[0];
    assert_eq!(created_event.session_id, child.id);
    assert_eq!(created_event.parent_id, Some(h.session_id));
    assert_eq!(created_event.mode, AgentMode::Build);
    assert_eq!(created_event.model_id, general_spec.id);
    assert_eq!(created_event.title, "create the general output file");
    assert_eq!(created_event.workspace_path, normalize_path(&h.workspace));
    assert_eq!(created_event.created_at, child.created_at);

    // The general provider ran the child: general model, full non-subagent
    // toolset (mutating `write` included, `subagent` excluded), concise general
    // prompt and a fresh child history.
    let general_requests = general.requests();
    assert_eq!(general_requests.len(), 2, "child ran two steps");
    for request in &general_requests {
        assert_eq!(request.model_id, general_spec.id);
        assert_eq!(tool_names(request), vec!["probe", "write"]);
        assert!(!request.tools.iter().any(|tool| tool.name == "subagent"));
        assert_eq!(request.system_prompt, DEFAULT_GENERAL_SYSTEM_PROMPT);
    }
    assert_eq!(general_requests[0].messages.len(), 1);
    assert!(general_requests[0]
        .messages
        .iter()
        .any(|message| message.role == Role::User && text_of(message) == prompt));
    assert!(
        cheap.requests().is_empty(),
        "the Explore/compaction provider never runs for a general call"
    );
    assert_eq!(
        h.requests().len(),
        2,
        "the main provider only ran the parent"
    );
    assert!(h
        .requests()
        .iter()
        .all(|request| request.model_id == default_model().id));
    assert_eq!(h.requests()[0].system_prompt, "You are a test agent.");

    // The child's write tool really modified the workspace file, saw Build mode
    // and the child session id, and asked the shared permission requester.
    assert_eq!(
        std::fs::read_to_string(h.workspace.join("general-output.txt"))
            .expect("general child wrote the file"),
        "written by the general child\n"
    );
    let writes = write.records();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].session_id, child.id);
    assert_eq!(writes[0].agent_mode, AgentMode::Build);
    assert_eq!(writes[0].path, h.workspace.join("general-output.txt"));

    // Permission prompts reach the parent's requester: the generic subagent
    // action with `"general: <prompt>"` on the parent session, then the child's
    // own Edit request on the child session.
    let permission_requests = requester.requests();
    assert_eq!(
        permission_requests.len(),
        2,
        "subagent + child edit prompts"
    );
    assert_eq!(permission_requests[0].action, PermissionAction::Subagent);
    assert_eq!(
        permission_requests[0].target,
        format!("general: {prompt}"),
        "the permission target identifies the agent and its purpose"
    );
    assert_eq!(permission_requests[0].session_id, h.session_id);
    assert_eq!(permission_requests[1].action, PermissionAction::Edit);
    assert_eq!(permission_requests[1].session_id, child.id);
    assert!(permission_requests[1]
        .target
        .ends_with("general-output.txt"));

    // The parent tool result contains ONLY the child's final summary text.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(
        !subagent_result.is_error,
        "unexpected: {}",
        subagent_result.output
    );
    assert_eq!(subagent_result.output, "general final summary");
    assert!(!subagent_result.output.contains("Working."));
    assert!(!subagent_result.output.contains("Working"));
    // Parent history has no child transcript; child history is intact.
    let parent_messages = h.messages(h.session_id);
    assert_eq!(parent_messages.len(), 4);
    assert!(!parent_messages
        .iter()
        .any(|message| message.session_id == child.id));
    assert_eq!(h.messages(child.id).len(), 4);
    // Child events carry the child session id and general model id.
    let child_steps = step_finished_for(h.events(), child.id);
    assert_eq!(child_steps.len(), 2);
    assert_eq!(child_steps[0].1, general_spec.id);
    assert_eq!(step_finished_for(h.events(), h.session_id).len(), 2);
    let write_started = h.events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::ToolCallStarted { session_id, name, .. }
                if *session_id == child.id && name == "write"
        )
    });
    assert!(
        write_started,
        "the child write tool event carries the child session id"
    );
}

#[tokio::test]
async fn subagent_general_is_refused_from_plan_while_explore_stays_allowed() {
    let probe = ProbeTool::new("probe");
    let write = FileWriteTool::new();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("explore child summary"),
        done(),
    ])]));
    let general = Arc::new(ScriptedProvider::new(Vec::new()));
    let requester = Arc::new(RecordingRequester::new(PermissionDecision::Allow));

    let mut h = harness(
        Options::new(vec![
            // Plan step 1: ask for a write-capable General child.
            Script::ok(vec![
                call_start("plan-general", "subagent"),
                call_args(
                    "plan-general",
                    r#"{"prompt":"edit a file for me","agent":"general"}"#,
                ),
                done(),
            ]),
            Script::ok(vec![text("plan continued after refusal"), done()]),
            // Plan step 2: the read-only Explore child stays available.
            Script::ok(vec![
                call_start("plan-explore", "subagent"),
                call_args(
                    "plan-explore",
                    r#"{"prompt":"read the codebase","agent":"explore"}"#,
                ),
                done(),
            ]),
            Script::ok(vec![text("plan continued after explore"), done()]),
        ])
        .with_mode(AgentMode::Plan)
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        ))
        .with_general_subagent(SubagentConfig::new(
            Arc::clone(&general) as Arc<dyn Provider>,
            general_model(),
        ))
        .with_permission_requester(Arc::clone(&requester) as Arc<dyn PermissionRequester>),
    );

    let outcome = h.run("try a general child from plan").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        tool_names(&h.requests()[0]),
        vec!["probe", "subagent"],
        "Plan keeps the read-only subagent tool advertised for Explore"
    );
    let results = collect_tool_results(&h.messages(h.session_id));
    let refused = find_tool_result(&results, SUBAGENT_TOOL_NAME);
    assert!(refused.is_error);
    assert!(
        refused.output.contains("write-capable") && refused.output.contains("plan mode"),
        "unexpected refusal: {}",
        refused.output
    );
    // Refused before any permission prompt, child session or provider call.
    assert!(
        requester.requests().is_empty(),
        "a refused General call must not prompt for permission: {:?}",
        requester.requests()
    );
    assert!(h.store.created_sessions().is_empty());
    assert!(general.requests().is_empty());
    assert!(cheap.requests().is_empty());

    // Explore from the same Plan parent is still allowed.
    let outcome = h.run("try an explore child from plan").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        outcome.final_text.as_deref(),
        Some("plan continued after explore")
    );
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].mode, AgentMode::Explore);
    assert_eq!(created[0].parent_id, Some(h.session_id));
    let requests = requester.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Subagent);
    assert_eq!(requests[0].target, "explore: read the codebase");
    assert_eq!(cheap.requests().len(), 1);
    assert!(general.requests().is_empty());
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let explore_result = parent_results
        .iter()
        .rev()
        .find(|result| result.name == SUBAGENT_TOOL_NAME)
        .expect("explore subagent result");
    assert_eq!(explore_result.output, "explore child summary");
    assert!(!explore_result.is_error);
}

#[tokio::test]
async fn general_child_cannot_recurse_into_subagent() {
    let probe = ProbeTool::new("probe");
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let general = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: attempt a recursive subagent call.
        Script::ok(vec![
            call_start("grand", "subagent"),
            call_args(
                "grand",
                r#"{"prompt":"spawn a grandchild","agent":"explore"}"#,
            ),
            done(),
        ]),
        // Child step 2: recover and finish.
        Script::ok(vec![text("general recovered and finished"), done()]),
    ]));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("sub", "subagent"),
                call_args("sub", r#"{"prompt":"delegate the work","agent":"general"}"#),
                done(),
            ]),
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        ))
        .with_general_subagent(SubagentConfig::new(
            Arc::clone(&general) as Arc<dyn Provider>,
            general_model(),
        )),
    );

    let outcome = h.run("start").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // The general child advertised the parent's probe but never `subagent`.
    let general_requests = general.requests();
    assert_eq!(general_requests.len(), 2);
    for request in &general_requests {
        assert_eq!(tool_names(request), vec!["probe"]);
        assert!(!request.tools.iter().any(|tool| tool.name == "subagent"));
    }

    // Only the first-level child exists; the recursive call created no
    // grandchild and never reached the Explore/compaction provider.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "no grandchild session may be created");
    let child_id = created[0].id;
    assert_eq!(created[0].mode, AgentMode::Build);
    let child_results = collect_tool_results(&h.messages(child_id));
    let rejected = find_tool_result(&child_results, "subagent");
    assert!(rejected.is_error);
    assert!(
        rejected.output.contains("Unknown tool: subagent"),
        "unexpected: {}",
        rejected.output
    );
    assert!(cheap.requests().is_empty());

    // The child recovered and its summary reached the parent.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(
        !subagent_result.is_error,
        "unexpected: {}",
        subagent_result.output
    );
    assert_eq!(subagent_result.output, "general recovered and finished");
}

#[tokio::test]
async fn parent_cancellation_propagates_to_the_general_child() {
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let general = Arc::new(GatedStallProvider::new());
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("sub", "subagent"),
            call_args(
                "sub",
                r#"{"prompt":"long running write task","agent":"general"}"#,
            ),
            done(),
        ])])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        ))
        .with_general_subagent(SubagentConfig::new(
            Arc::clone(&general) as Arc<dyn Provider>,
            general_model(),
        )),
    );

    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("go").await });

    tokio::time::timeout(Duration::from_secs(5), general.started.notified())
        .await
        .expect("general child provider stream started");
    h.cancel.cancel();
    let outcome = task
        .await
        .expect("join parent task")
        .expect("parent turn result");
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);

    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    let child_id = created[0].id;
    assert_eq!(created[0].parent_id, Some(h.session_id));
    assert_eq!(created[0].mode, AgentMode::Build);
    assert_eq!(created[0].model_id, general_model().id);

    // The child inherited the parent's cancellation token and finished its turn
    // as Cancelled with its own session id.
    h.wait_for(|event| {
        matches!(
            event,
            AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                if *session_id == child_id
        )
    })
    .await;
    h.drain_events();
    assert!(
        h.events().iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, is_error: true, output, .. }
                if name == SUBAGENT_TOOL_NAME && output == "Cancelled by user"
        )),
        "the parent subagent call completes with a synthetic cancelled result"
    );
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(1, TurnStopReason::Cancelled)]
    );
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let cancelled = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(cancelled.is_error);
    assert_eq!(cancelled.output, "Cancelled by user");
    // The general child ran on its own provider only; the Explore/compaction
    // provider was never touched.
    assert_eq!(general.requests().len(), 1);
    assert!(cheap.requests().is_empty());
}

// ===========================================================================
// 2c. Built-in `subagent` tool — custom agents (T52)
// ===========================================================================

#[tokio::test]
async fn subagent_tool_runs_custom_agent_with_its_prompt_tools_model_and_summary() {
    let probe = ProbeTool::new("probe");
    let write = FileWriteTool::new();
    let custom = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: use its one allowlisted (read-only) tool.
        Script::ok(vec![
            call_start("custom-probe", "probe"),
            call_args("custom-probe", "{}"),
            done(),
        ]),
        // Child step 2: concise summary.
        Script::ok(vec![text("reviewer final summary"), done()]),
    ]));
    let custom_spec = custom_model();
    let prompt = "review the change";
    let requester = Arc::new(RecordingRequester::new(PermissionDecision::Allow));

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("parent-custom", "subagent"),
                call_args(
                    "parent-custom",
                    r#"{"prompt":"review the change","agent":"reviewer"}"#,
                ),
                done(),
            ]),
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool()])
        // Custom wiring alone (no Explore/General wiring) registers the tool.
        .with_custom_subagents(vec![CustomSubagentConfig::new(
            "reviewer",
            "Reviews code and reports findings",
            Arc::clone(&custom) as Arc<dyn Provider>,
            custom_spec.clone(),
            "You are the custom reviewer. Read only and report.",
        )
        .with_tools(CustomSubagentTools::Allow(vec!["probe".to_owned()]))
        .with_temperature(0.25)])
        .with_permission_requester(Arc::clone(&requester) as Arc<dyn PermissionRequester>),
    );
    assert_eq!(
        h.runner
            .config()
            .tools
            .iter()
            .filter(|tool| tool.name() == SUBAGENT_TOOL_NAME)
            .count(),
        1,
        "custom wiring registers exactly one subagent tool"
    );
    let subagent_tool = h
        .runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == SUBAGENT_TOOL_NAME)
        .expect("subagent tool registered")
        .clone();
    let definition = subagent_tool.definition();
    assert_eq!(
        definition.parameters["properties"]["agent"]["enum"],
        json!([EXPLORE_AGENT, GENERAL_AGENT, "reviewer"]),
        "the agent enum advertises built-ins plus custom agent names"
    );
    assert!(
        definition
            .description
            .contains("`reviewer` — Reviews code and reports findings"),
        "the tool description lists custom names and descriptions: {}",
        definition.description
    );

    // Unknown agents are clean InvalidArguments naming the available agents.
    let direct = direct_context(
        h.session_id,
        h.workspace.clone(),
        AgentMode::Build,
        CancellationToken::new(),
        Arc::new(AllowAllPermissionRequester),
    );
    match subagent_tool
        .execute(json!({ "prompt": "hi", "agent": "missing" }), &direct)
        .await
    {
        Err(ToolError::InvalidArguments(message)) => {
            assert!(
                message.contains("unsupported agent `missing`"),
                "unexpected: {message}"
            );
            assert!(message.contains("`reviewer`"), "unexpected: {message}");
        }
        other => panic!("expected InvalidArguments for unknown custom agent, got {other:?}"),
    }

    let outcome = h.run("please delegate").await.expect("parent turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("parent done"));

    // A real child session was created: parent link, Explore mode (the
    // allowlist left only a read-only tool), the custom model and a task label.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "exactly one custom child session");
    let child = &created[0];
    assert_eq!(child.parent_id, Some(h.session_id));
    assert_eq!(child.mode, AgentMode::Explore);
    assert_eq!(child.model_id, custom_spec.id);
    assert_eq!(child.workspace_path, normalize_path(&h.workspace));
    assert_eq!(child.title, prompt);

    let created_events = session_created(h.events());
    assert_eq!(created_events.len(), 1);
    assert_eq!(created_events[0].session_id, child.id);
    assert_eq!(created_events[0].parent_id, Some(h.session_id));
    assert_eq!(created_events[0].mode, AgentMode::Explore);
    assert_eq!(created_events[0].model_id, custom_spec.id);
    assert_eq!(created_events[0].title, prompt);

    // The custom provider/model ran the child with the custom system prompt
    // verbatim, only the allowlisted tool (never `subagent`), fresh history.
    let custom_requests = custom.requests();
    assert_eq!(custom_requests.len(), 2, "child ran two steps");
    for request in &custom_requests {
        assert_eq!(request.model_id, custom_spec.id);
        assert_eq!(tool_names(request), vec!["probe"]);
        assert!(!request.tools.iter().any(|tool| tool.name == "subagent"));
        assert_eq!(
            request.system_prompt,
            "You are the custom reviewer. Read only and report."
        );
        assert_eq!(
            request.temperature,
            Some(0.25),
            "a custom temperature reaches the child provider request"
        );
    }
    assert_eq!(custom_requests[0].messages.len(), 1);
    assert!(custom_requests[0]
        .messages
        .iter()
        .any(|message| message.role == Role::User && text_of(message) == prompt));
    assert!(
        h.requests()
            .iter()
            .all(|request| request.model_id == default_model().id),
        "the custom model never changes the parent's model"
    );
    assert_eq!(
        h.requests().len(),
        2,
        "the main provider only ran the parent"
    );
    assert_eq!(
        h.requests()[0].system_prompt,
        "You are a test agent.",
        "the custom prompt never leaks into the parent"
    );
    assert_eq!(
        h.requests()[0].temperature,
        None,
        "the custom temperature never leaks into the parent request"
    );

    // The allowlisted probe ran in the child with the child session id and
    // Explore mode; the write tool was not exposed.
    let snapshots = probe.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].session_id, child.id);
    assert_eq!(snapshots[0].agent_mode, AgentMode::Explore);
    assert!(write.records().is_empty());

    // Permission prompts go through the shared requester: `subagent` on the
    // parent with the custom agent name in the target (probe asks nothing).
    let permission_requests = requester.requests();
    assert_eq!(permission_requests.len(), 1);
    assert_eq!(permission_requests[0].action, PermissionAction::Subagent);
    assert_eq!(permission_requests[0].target, format!("reviewer: {prompt}"));
    assert_eq!(permission_requests[0].session_id, h.session_id);

    // The parent result contains ONLY the child's final summary.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(
        !subagent_result.is_error,
        "unexpected: {}",
        subagent_result.output
    );
    assert_eq!(subagent_result.output, "reviewer final summary");
    assert_eq!(h.messages(h.session_id).len(), 4);
    assert_eq!(h.messages(child.id).len(), 4);
    let child_steps = step_finished_for(h.events(), child.id);
    assert_eq!(child_steps.len(), 2);
    assert_eq!(child_steps[0].1, custom_spec.id);
    assert!(h.events().iter().any(|event| matches!(
        event,
        AgentEvent::ToolCallStarted { session_id, name, .. }
            if *session_id == child.id && name == "probe"
    )));
}

#[tokio::test]
async fn custom_agent_tool_policy_intersects_parent_tools_and_blocks_recursion() {
    let probe = ProbeTool::new("probe");
    let write = FileWriteTool::new();
    let custom = Arc::new(ScriptedProvider::new(vec![
        // Child step 1: try to recurse through the subagent tool.
        Script::ok(vec![
            call_start("recursive", "subagent"),
            call_args("recursive", r#"{"prompt":"spawn","agent":"explore"}"#),
            done(),
        ]),
        // Child step 2: try a write tool that is not in its allowlist.
        Script::ok(vec![
            call_start("forbidden-write", "write"),
            call_args("forbidden-write", r#"{"path":"nope.txt","content":"no"}"#),
            done(),
        ]),
        // Child step 3: use its one allowed tool.
        Script::ok(vec![
            call_start("allowed-probe", "probe"),
            call_args("allowed-probe", "{}"),
            done(),
        ]),
        // Child step 4: final summary.
        Script::ok(vec![text("safe final summary"), done()]),
    ]));
    let custom_spec = custom_model();
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("call-safe", "subagent"),
                call_args("call-safe", r#"{"prompt":"inspect only","agent":"safe"}"#),
                done(),
            ]),
            Script::ok(vec![text("parent done"), done()]),
        ])
        .with_tools(vec![probe.tool(), write.tool()])
        .with_custom_subagents(vec![CustomSubagentConfig::new(
            "safe",
            "Read-only inspector",
            Arc::clone(&custom) as Arc<dyn Provider>,
            custom_spec.clone(),
            "SAFE CUSTOM PROMPT",
        )
        // `subagent`, `write` and a nonexistent name are not allowed; the
        // allowlist intersects with the parent's live toolset (`probe` only).
        .with_tools(CustomSubagentTools::Allow(vec![
            "probe".to_owned(),
            "subagent".to_owned(),
            "missing_tool".to_owned(),
        ]))]),
    );

    let outcome = h.run("start").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // Only the allowlisted parent tool reaches the child; `subagent` (even
    // though listed) and the parent's write tool are absent.
    let custom_requests = custom.requests();
    assert_eq!(custom_requests.len(), 4);
    for request in &custom_requests {
        assert_eq!(tool_names(request), vec!["probe"]);
        assert_eq!(request.system_prompt, "SAFE CUSTOM PROMPT");
        assert_eq!(request.model_id, custom_spec.id);
    }

    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1, "no grandchild session may be created");
    let child_id = created[0].id;
    assert_eq!(created[0].mode, AgentMode::Explore);
    let child_results = collect_tool_results(&h.messages(child_id));
    let rejected = find_tool_result(&child_results, "subagent");
    assert!(rejected.is_error);
    assert!(
        rejected.output.contains("Unknown tool: subagent"),
        "unexpected: {}",
        rejected.output
    );
    let forbidden_write = find_tool_result(&child_results, "write");
    assert!(forbidden_write.is_error);
    assert!(
        forbidden_write.output.contains("Unknown tool: write"),
        "unexpected: {}",
        forbidden_write.output
    );
    assert!(
        write.records().is_empty(),
        "the disallowed write tool must never execute"
    );
    assert!(!h.workspace.join("nope.txt").exists());
    let snapshots = probe.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].session_id, child_id);
    assert_eq!(snapshots[0].agent_mode, AgentMode::Explore);
    assert!(h.events().iter().any(|event| matches!(
        event,
        AgentEvent::ToolCallStarted { session_id, name, .. }
            if *session_id == child_id && name == "probe"
    )));

    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let subagent_result = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(
        !subagent_result.is_error,
        "unexpected: {}",
        subagent_result.output
    );
    assert_eq!(subagent_result.output, "safe final summary");
}

#[tokio::test]
async fn write_capable_custom_agents_are_refused_from_plan_while_read_only_custom_agents_are_allowed(
) {
    let probe = ProbeTool::new("probe");
    let write = FileWriteTool::new();
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let writer_provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let reader_provider = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("reader summary"),
        done(),
    ])]));
    let reader_spec = custom_model();
    let requester = Arc::new(RecordingRequester::new(PermissionDecision::Allow));

    let mut h = harness(
        Options::new(vec![
            // Plan step 1: ask for the write-capable custom agent.
            Script::ok(vec![
                call_start("plan-writer", "subagent"),
                call_args(
                    "plan-writer",
                    r#"{"prompt":"edit a file for me","agent":"writer"}"#,
                ),
                done(),
            ]),
            // Plan step 2: ask for the read-only custom agent (`Except` policy).
            Script::ok(vec![
                call_start("plan-reader", "subagent"),
                call_args(
                    "plan-reader",
                    r#"{"prompt":"read the reader files","agent":"reader"}"#,
                ),
                done(),
            ]),
            Script::ok(vec![text("plan continued after reader"), done()]),
        ])
        .with_mode(AgentMode::Plan)
        .with_tools(vec![probe.tool(), write.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        ))
        // Deliberately not sorted: the runtime sorts custom agents by name.
        .with_custom_subagents(vec![
            CustomSubagentConfig::new(
                "writer",
                "Writes files",
                Arc::clone(&writer_provider) as Arc<dyn Provider>,
                general_model(),
                "WRITER PROMPT",
            ),
            CustomSubagentConfig::new(
                "reader",
                "Reads files",
                Arc::clone(&reader_provider) as Arc<dyn Provider>,
                reader_spec.clone(),
                "READER PROMPT",
            )
            .with_tools(CustomSubagentTools::Except(vec!["write".to_owned()])),
        ])
        .with_permission_requester(Arc::clone(&requester) as Arc<dyn PermissionRequester>),
    );
    let subagent_tool = h
        .runner
        .config()
        .tools
        .iter()
        .find(|tool| tool.name() == SUBAGENT_TOOL_NAME)
        .expect("subagent tool registered")
        .clone();
    assert_eq!(
        subagent_tool.definition().parameters["properties"]["agent"]["enum"],
        json!([EXPLORE_AGENT, GENERAL_AGENT, "reader", "writer"]),
        "custom agent names are sorted deterministically"
    );

    let outcome = h.run("try custom agents from plan").await.expect("turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        outcome.final_text.as_deref(),
        Some("plan continued after reader")
    );

    // The write-capable custom agent was refused before any permission prompt,
    // child session or provider call.
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let refused = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(refused.is_error);
    assert!(
        refused.output.contains("write-capable") && refused.output.contains("plan mode"),
        "unexpected refusal: {}",
        refused.output
    );
    assert!(writer_provider.requests().is_empty());
    assert_eq!(
        requester.requests().len(),
        1,
        "only the read-only custom agent prompted for permission: {:?}",
        requester.requests()
    );
    assert_eq!(requester.requests()[0].action, PermissionAction::Subagent);
    assert_eq!(
        requester.requests()[0].target,
        "reader: read the reader files"
    );
    assert_eq!(requester.requests()[0].session_id, h.session_id);

    // The read-only custom agent (`Except ["write"]`) ran in Explore mode with
    // only the parent's read-only probe tool and its own model/prompt.
    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    let child = &created[0];
    assert_eq!(child.parent_id, Some(h.session_id));
    assert_eq!(child.mode, AgentMode::Explore);
    assert_eq!(child.model_id, reader_spec.id);
    assert_eq!(child.title, "read the reader files");
    let reader_requests = reader_provider.requests();
    assert_eq!(reader_requests.len(), 1);
    assert_eq!(tool_names(&reader_requests[0]), vec!["probe"]);
    assert_eq!(reader_requests[0].system_prompt, "READER PROMPT");
    assert_eq!(reader_requests[0].model_id, reader_spec.id);
    assert!(cheap.requests().is_empty(), "Explore was never called");
    assert!(h
        .requests()
        .iter()
        .all(|request| request.model_id == default_model().id));
}

#[tokio::test]
async fn parent_cancellation_propagates_to_the_custom_child() {
    let custom = Arc::new(GatedStallProvider::new());
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("sub-custom", "subagent"),
            call_args(
                "sub-custom",
                r#"{"prompt":"long running custom task","agent":"longtask"}"#,
            ),
            done(),
        ])])
        .with_custom_subagents(vec![CustomSubagentConfig::new(
            "longtask",
            "Stalls until cancelled",
            Arc::clone(&custom) as Arc<dyn Provider>,
            custom_model(),
            "LONG TASK PROMPT",
        )])
        // An `All`-policy custom agent is write-capable when the parent has a
        // write tool (the real runtime always registers the built-ins).
        .with_tools(vec![FileWriteTool::new().tool()]),
    );

    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("go").await });

    tokio::time::timeout(Duration::from_secs(5), custom.started.notified())
        .await
        .expect("custom child provider stream started");
    h.cancel.cancel();
    let outcome = task
        .await
        .expect("join parent task")
        .expect("parent turn result");
    assert_eq!(outcome.reason, TurnStopReason::Cancelled);

    let created = h.store.created_sessions();
    assert_eq!(created.len(), 1);
    let child_id = created[0].id;
    assert_eq!(created[0].parent_id, Some(h.session_id));
    assert_eq!(created[0].mode, AgentMode::Build);
    assert_eq!(created[0].model_id, custom_model().id);

    h.wait_for(|event| {
        matches!(
            event,
            AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                if *session_id == child_id
        )
    })
    .await;
    h.drain_events();
    assert!(
        h.events().iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, is_error: true, output, .. }
                if name == SUBAGENT_TOOL_NAME && output == "Cancelled by user"
        )),
        "the parent subagent call completes with a synthetic cancelled result"
    );
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(1, TurnStopReason::Cancelled)]
    );
    let parent_results = collect_tool_results(&h.messages(h.session_id));
    let cancelled = find_tool_result(&parent_results, SUBAGENT_TOOL_NAME);
    assert!(cancelled.is_error);
    assert_eq!(cancelled.output, "Cancelled by user");
    assert_eq!(custom.requests().len(), 1);
}

// ===========================================================================
// 3. Auto-compaction
// ===========================================================================

#[tokio::test]
async fn auto_compaction_summarizes_at_threshold_and_next_request_uses_the_compacted_view() {
    let probe = ProbeTool::new("probe");
    let mut h = harness(
        Options::new(vec![
            // Step 1: 700 input + 100 output = 800 of 1000 (exactly the 0.80 threshold) + tool call.
            Script::ok(vec![
                text("step one "),
                call_start("c-probe", "probe"),
                call_args("c-probe", "{}"),
                usage(700, 100),
                done(),
            ]),
            // Summarizer call on the same provider (no cheap model configured).
            Script::ok(vec![text("SUMMARY OF EARLIER WORK"), done()]),
            // Step 2: final answer.
            Script::ok(vec![text("after compaction"), usage(20, 5), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.80)
        .with_tools(vec![probe.tool()]),
    );

    let outcome = h.run("original question").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("after compaction"));

    let requests = h.requests();
    assert_eq!(requests.len(), 3, "step 1, summarizer, step 2");

    // Summarizer request: clear system instruction, no tools, full conversation.
    let summary_request = &requests[1];
    assert_eq!(summary_request.model_id, "test-model");
    assert!(summary_request.tools.is_empty(), "summarizer gets no tools");
    assert!(
        summary_request
            .system_prompt
            .to_lowercase()
            .contains("summar"),
        "unexpected summarizer system prompt: {}",
        summary_request.system_prompt
    );
    assert!(summary_request.messages.iter().any(
        |message| message.role == Role::User && text_of(message).contains("original question")
    ));
    assert!(summary_request
        .messages
        .iter()
        .any(|message| text_of(message).contains("step one ")));
    assert!(summary_request
        .messages
        .iter()
        .any(|message| message.parts.iter().any(
            |part| matches!(part, MessagePart::ToolResult { output, .. } if output == "probed")
        )));

    // Persisted history keeps every old row and appends the compaction message.
    let stored = h.messages(h.session_id);
    assert_eq!(stored.len(), 5);
    assert_eq!(stored[0].role, Role::User);
    assert_eq!(stored[1].role, Role::Assistant);
    assert_eq!(stored[2].role, Role::Tool);
    assert_eq!(stored[3].role, Role::User);
    assert!(matches!(
        stored[3].parts.as_slice(),
        [MessagePart::Compaction { .. }]
    ));
    assert_eq!(stored[4].role, Role::Assistant);
    assert_eq!(text_of(&stored[0]), "original question");
    let cutoff = stored[2].id;
    assert_eq!(
        stored[3].parts,
        vec![MessagePart::compaction("SUMMARY OF EARLIER WORK", cutoff)],
        "compacted_up_to_message_id is the last message included in the summary"
    );

    // ContextCompacted event.
    let compacted = context_compacted(h.events());
    assert_eq!(compacted.len(), 1);
    assert_eq!(compacted[0].0, h.session_id);
    assert_eq!(compacted[0].1, "SUMMARY OF EARLIER WORK");
    assert_eq!(compacted[0].2, cutoff);
    // Event ordering: after step 1's tool completion, before step 2's StepFinished.
    let compact_position = event_index(h.events(), |event| {
        matches!(event, AgentEvent::ContextCompacted { .. })
    })
    .expect("ContextCompacted emitted");
    let step_one_tool_completed = event_index(h.events(), |event| {
        matches!(event, AgentEvent::ToolCallCompleted { .. })
    })
    .expect("tool completion emitted");
    let step_two_finished = event_index(h.events(), |event| {
        matches!(event, AgentEvent::StepFinished { step: 2, .. })
    })
    .expect("step 2 finished emitted");
    assert!(step_one_tool_completed < compact_position);
    assert!(compact_position < step_two_finished);

    // The next provider request omits old messages and includes the summary.
    let post = &requests[2];
    assert_eq!(
        post.messages.len(),
        1,
        "only the compaction summary is in view"
    );
    let summary_message = &post.messages[0];
    assert_eq!(summary_message.id, stored[3].id);
    assert_eq!(summary_message.role, Role::User);
    assert_eq!(
        summary_message.parts,
        vec![MessagePart::compaction("SUMMARY OF EARLIER WORK", cutoff)]
    );
    assert!(!post
        .messages
        .iter()
        .any(|message| message.id == stored[0].id
            || message.id == stored[1].id
            || message.id == stored[2].id));

    // Exactly one TurnFinished for the parent: 2 steps, Completed.
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(2, TurnStopReason::Completed)]
    );
}

#[tokio::test]
async fn auto_compaction_does_not_trigger_below_threshold() {
    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            text("light answer"),
            usage(100, 50),
            done(),
        ])])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.80),
    );

    let outcome = h.run("small question").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        h.requests().len(),
        1,
        "no summarizer call below the threshold"
    );
    assert!(context_compacted(h.events()).is_empty());
    assert_eq!(h.messages(h.session_id).len(), 2);
}

#[tokio::test]
async fn auto_compaction_uses_the_configured_cheap_explore_model() {
    let probe = ProbeTool::new("probe");
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("CHEAP SUMMARY"),
        done(),
    ])]));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c1", "probe"),
                call_args("c1", "{}"),
                usage(700, 100),
                done(),
            ]),
            Script::ok(vec![text("final"), usage(10, 5), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.8)
        .with_tools(vec![probe.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model.clone(),
        )),
    );

    let outcome = h
        .run("use the cheap summary model")
        .await
        .expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(
        h.requests().len(),
        2,
        "the parent provider only handled its two steps"
    );
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 1);
    assert_eq!(cheap_requests[0].model_id, cheap_model.id);
    assert!(cheap_requests[0].tools.is_empty());
    assert!(cheap_requests[0]
        .system_prompt
        .to_lowercase()
        .contains("summar"));

    let compacted = context_compacted(h.events());
    assert_eq!(compacted.len(), 1);
    assert_eq!(compacted[0].1, "CHEAP SUMMARY");
    // The next parent request includes the summary produced by the cheap model.
    let post = &h.requests()[1];
    assert!(post.messages.iter().any(|message| {
        message.parts.iter().any(|part| {
            matches!(part, MessagePart::Compaction { summary, .. } if summary == "CHEAP SUMMARY")
        })
    }));
}

// ===========================================================================
// 3b. Explicit compaction
// ===========================================================================

#[tokio::test]
async fn compaction_summarizer_replaces_image_parts_with_text_notes() {
    let probe = ProbeTool::new("probe");
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("SUMMARY OF IMAGE TURN"),
        done(),
    ])]));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c1", "probe"),
                call_args("c1", "{}"),
                usage(700, 100),
                done(),
            ]),
            Script::ok(vec![text("final"), usage(10, 5), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.8)
        .with_tools(vec![probe.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model.clone(),
        )),
    );

    let outcome = h
        .run_with_images(
            "look at this diagram",
            vec![ImageAttachment {
                media_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
                name: Some("diagram.png".to_owned()),
            }],
        )
        .await
        .expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // The text-only cheap summarizer never sees image bytes; the attachment is
    // represented by a short textual note instead.
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 1);
    assert!(cheap_requests[0]
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .all(|part| !matches!(part, MessagePart::Image { .. })));
    assert!(cheap_requests[0]
        .messages
        .iter()
        .any(|message| text_of(message).contains("[image attachment: diagram.png]")));
    // After compaction the provider view is the summary + post-cutoff messages
    // (the image-bearing prompt is now covered by the summary and no longer
    // resent); the original image part stays persisted in the canonical history.
    let post = &h.requests()[1];
    assert!(post
        .messages
        .iter()
        .any(|message| message.parts.iter().any(|part| matches!(
            part,
            MessagePart::Compaction { summary, .. } if summary.contains("SUMMARY OF IMAGE TURN")
        ))));
    assert!(post
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .all(|part| !matches!(part, MessagePart::Image { .. })));
    assert!(h
        .messages(h.session_id)
        .iter()
        .flat_map(|message| message.parts.iter())
        .any(|part| matches!(
            part,
            MessagePart::Image { name: Some(name), .. } if name == "diagram.png"
        )));
}

#[tokio::test]
async fn explicit_compact_now_with_empty_history_returns_none() {
    let h = harness(Options::new(vec![]));
    let result = h
        .runner
        .compact_now()
        .await
        .expect("empty history is not an error");
    assert_eq!(result, None);
    assert_eq!(
        h.requests().len(),
        0,
        "nothing to summarize, no provider call"
    );
    assert_eq!(h.messages(h.session_id).len(), 0);
}

#[tokio::test]
async fn explicit_compact_now_reports_summarizer_failure_without_touching_history() {
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![text("first answer"), usage(10, 5), done()]),
            Script::launch_error(ProviderError::Other("summarizer down".to_owned())),
        ])
        .with_compaction_threshold(0.99),
    );

    let first = h.run("first question").await.expect("first turn");
    assert_eq!(first.reason, TurnStopReason::Completed);
    let before = h.messages(h.session_id);
    assert_eq!(before.len(), 2);

    match h.runner.compact_now().await {
        Err(AgentError::Compaction(message)) => {
            assert!(message.contains("summarizer"), "unexpected: {message}")
        }
        other => panic!("expected AgentError::Compaction, got {other:?}"),
    }
    h.drain_events();
    let reported = errors(h.events());
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].0, Some(h.session_id));
    assert!(
        !reported[0].2,
        "explicit summarizer failure is reported as non-fatal"
    );
    assert!(context_compacted(h.events()).is_empty());
    assert_eq!(
        h.messages(h.session_id),
        before,
        "history is unchanged on failure"
    );
    assert_eq!(
        h.requests().len(),
        2,
        "turn 1 + one failed summarizer attempt"
    );
}

#[tokio::test]
async fn explicit_compact_now_persists_a_summary_and_the_next_turn_uses_it() {
    let mut h = harness(
        Options::new(vec![
            // Turn 1: plain text answer; small usage → no automatic compaction.
            Script::ok(vec![text("first answer"), usage(10, 5), done()]),
            // Explicit compact_now summarizer.
            Script::ok(vec![text("EXPLICIT SUMMARY"), done()]),
            // Follow-up turn.
            Script::ok(vec![text("follow-up answer"), usage(10, 5), done()]),
        ])
        .with_compaction_threshold(0.99),
    );

    let first = h.run("first question").await.expect("first turn");
    assert_eq!(first.reason, TurnStopReason::Completed);
    let before = h.messages(h.session_id);
    assert_eq!(before.len(), 2);
    h.drain_events();

    let result = h
        .runner
        .compact_now()
        .await
        .expect("explicit compaction succeeds")
        .expect("there was history to compact");
    assert_eq!(result.summary, "EXPLICIT SUMMARY");
    assert_eq!(result.compacted_up_to_message_id, before[1].id);

    let after = h.messages(h.session_id);
    assert_eq!(
        after.len(),
        3,
        "old rows kept + one compaction message appended"
    );
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1], before[1]);
    assert_eq!(after[2].id, result.message_id);
    assert_eq!(after[2].role, Role::User);
    assert_eq!(
        after[2].parts,
        vec![MessagePart::compaction("EXPLICIT SUMMARY", before[1].id)]
    );

    h.drain_events();
    assert_eq!(
        context_compacted(h.events()),
        vec![(h.session_id, "EXPLICIT SUMMARY".to_owned(), before[1].id)]
    );

    // Nothing new to compact: no extra provider call.
    let second = h.runner.compact_now().await.expect("second compact_now");
    assert_eq!(second, None);
    assert_eq!(h.requests().len(), 2, "turn 1 + summarizer only so far");

    // Follow-up turn: the request view is the compaction summary + the new prompt.
    let follow = h.run("follow-up question").await.expect("follow-up turn");
    assert_eq!(follow.reason, TurnStopReason::Completed);
    let follow_request = &h.requests()[2];
    assert_eq!(follow_request.messages.len(), 2);
    assert_eq!(follow_request.messages[0].id, result.message_id);
    assert_eq!(
        follow_request.messages[0].parts,
        vec![MessagePart::compaction("EXPLICIT SUMMARY", before[1].id)]
    );
    assert_eq!(follow_request.messages[1].role, Role::User);
    assert_eq!(text_of(&follow_request.messages[1]), "follow-up question");
    assert!(
        !follow_request
            .messages
            .iter()
            .any(|message| message.id == before[0].id || message.id == before[1].id),
        "old messages are dropped from the provider view"
    );
}

// ===========================================================================
// 3c. Compaction failure + todo preservation
// ===========================================================================

#[tokio::test]
async fn summarizer_failure_is_non_fatal_and_is_not_retried_in_a_loop() {
    let probe = ProbeTool::new("probe");
    let mut h = harness(
        Options::new(vec![
            // Step 1: high usage + tool call.
            Script::ok(vec![
                call_start("c1", "probe"),
                call_args("c1", "{}"),
                usage(700, 100),
                done(),
            ]),
            // Summarizer launch failure.
            Script::launch_error(ProviderError::Other("summarizer down".to_owned())),
            // Step 2: final answer with HIGH usage too — must not trigger another summary this turn.
            Script::ok(vec![text("finished anyway"), usage(700, 100), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.8)
        .with_tools(vec![probe.tool()]),
    );

    let outcome = h.run("carry on").await.expect("turn still succeeds");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("finished anyway"));

    // Only step 1, the failed summarizer and step 2: no retry loop.
    assert_eq!(h.requests().len(), 3, "summarizer must not be retried");
    assert!(context_compacted(h.events()).is_empty());
    let reported = errors(h.events());
    assert_eq!(
        reported.len(),
        1,
        "one non-fatal error for the failed summarizer"
    );
    assert_eq!(reported[0].0, Some(h.session_id));
    assert!(!reported[0].2, "summarizer failure must be non-fatal");
    assert!(
        reported[0].1.contains("summarizer"),
        "unexpected error: {}",
        reported[0].1
    );
    // No TurnFinished Error: the turn still ends Completed exactly once.
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(2, TurnStopReason::Completed)]
    );

    // The next request kept the full uncompacted history.
    let stored = h.messages(h.session_id);
    assert_eq!(
        stored.len(),
        4,
        "user, assistant step1, tool message, assistant step2"
    );
    let second_request = &h.requests()[2];
    assert!(second_request
        .messages
        .iter()
        .any(|message| message.id == stored[0].id));
    assert_eq!(
        second_request.messages.len(),
        3,
        "uncompacted history: user prompt, assistant step 1, tool message"
    );
    assert!(second_request
        .messages
        .iter()
        .any(|message| message.id == stored[2].id));
    assert!(second_request.messages.iter().all(|message| !message
        .parts
        .iter()
        .any(|part| matches!(part, MessagePart::Compaction { .. }))));
}

#[tokio::test]
async fn todo_list_survives_compaction_in_the_summary_and_events() {
    let todo_tool = TodoWriteMock::new();
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c-todo", "todowrite"),
                call_args(
                    "c-todo",
                    r#"{"todos":[{"id":"t1","content":"Fix the parser","status":"in_progress"},{"id":"t2","content":"Add regression tests","status":"pending"}]}"#,
                ),
                usage(700, 100),
                done(),
            ]),
            Script::ok(vec![text("SUMMARY TEXT"), done()]),
            Script::ok(vec![text("all done"), usage(10, 5), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.8)
        .with_tools(vec![todo_tool.tool()]),
    );

    let outcome = h.run("track the work").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(todo_tool.calls().len(), 1);

    // Runner state captured the newest todo list from metadata["todos"].
    let expected_todos = vec![
        TodoItem {
            id: "t1".to_owned(),
            content: "Fix the parser".to_owned(),
            status: TodoStatus::InProgress,
        },
        TodoItem {
            id: "t2".to_owned(),
            content: "Add regression tests".to_owned(),
            status: TodoStatus::Pending,
        },
    ];
    assert_eq!(h.runner.latest_todos(), Some(expected_todos.clone()));

    // ContextCompacted carries the summary including the todo section.
    let compacted = context_compacted(h.events());
    assert_eq!(compacted.len(), 1);
    let summary = &compacted[0].1;
    assert!(summary.contains("SUMMARY TEXT"));
    assert!(summary.contains("## Current todo list"));
    assert!(summary.contains("Fix the parser"));
    assert!(summary.contains("Add regression tests"));
    assert!(summary.contains("in_progress"));

    // The persisted compaction message stores the augmented summary.
    let stored = h.messages(h.session_id);
    let compaction_message = stored
        .iter()
        .find(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Compaction { .. }))
        })
        .expect("compaction message persisted");
    match &compaction_message.parts[0] {
        MessagePart::Compaction {
            summary: stored_summary,
            ..
        } => assert_eq!(stored_summary, summary),
        other => panic!("expected a Compaction part, got {other:?}"),
    }

    // The next provider request sees the todo section in the summary.
    let post = &h.requests()[2];
    assert!(post.messages.iter().any(|message| {
        message.parts.iter().any(|part| {
            matches!(part, MessagePart::Compaction { summary, .. } if summary.contains("Fix the parser"))
        })
    }));

    // TodoListUpdated is re-published after ContextCompacted with the full list.
    let events = h.events();
    let compact_position = event_index(events, |event| {
        matches!(event, AgentEvent::ContextCompacted { .. })
    })
    .expect("ContextCompacted emitted");
    let republished: Vec<Vec<TodoItem>> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            AgentEvent::TodoListUpdated { todos, .. } if index > compact_position => {
                Some(todos.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(republished, vec![expected_todos]);
}

// ===========================================================================
// 4. Async titling
// ===========================================================================

#[tokio::test]
async fn first_completed_turn_generates_and_persists_a_title() {
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("  \"Fix the login bug\"  \n"),
        done(),
    ])]));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), usage(10, 2), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model.clone(),
            )),
    );

    let outcome = h
        .run("Please fix the login bug in the auth module")
        .await
        .expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("answer"));

    // Detached titling: wait (bounded) for SessionUpdated.
    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated {
            session_id: updated_id,
            title,
            updated_at,
        } => {
            assert_eq!(updated_id, h.session_id);
            assert_eq!(title.as_deref(), Some("Fix the login bug"));
            assert!(updated_at > 0);
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Fix the login bug")
    );
    assert_eq!(h.store.title_update_count(), 1);

    // The cheap model was asked for a title with no tools and the first prompt.
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 1);
    assert_eq!(cheap_requests[0].model_id, cheap_model.id);
    assert!(cheap_requests[0].tools.is_empty());
    assert!(cheap_requests[0]
        .system_prompt
        .to_lowercase()
        .contains("title"));
    assert!(cheap_requests[0].messages.iter().any(|message| {
        message.role == Role::User
            && text_of(message).contains("Please fix the login bug in the auth module")
    }));

    // Titling did not alter the outcome or emit errors / extra TurnFinished.
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![(1, TurnStopReason::Completed)]
    );
    assert!(errors(h.events()).is_empty());
}

#[tokio::test]
async fn image_only_first_turn_uses_the_image_name_for_the_title_fallback() {
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("A red square."), done()])])
            .with_store(store)
            .with_session_id(session_id),
    );

    let outcome = h
        .run_with_images(
            "",
            vec![ImageAttachment {
                media_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
                name: Some("red.png".to_owned()),
            }],
        )
        .await
        .expect("image-only turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some("Image: red.png"));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Image: red.png")
    );
}

#[tokio::test]
async fn image_only_first_turn_without_a_name_uses_the_generic_image_title() {
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);
    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("An image."), done()])])
            .with_store(store)
            .with_session_id(session_id),
    );

    let outcome = h
        .run_with_images(
            "",
            vec![ImageAttachment {
                media_type: "image/png".to_owned(),
                data: "iVBORw0KGgo=".to_owned(),
                name: None,
            }],
        )
        .await
        .expect("image-only turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some("Image"));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
}

#[tokio::test]
async fn dedicated_title_model_overrides_the_explore_wiring_without_touching_the_main_turn() {
    let explore_model = cheap_model();
    let explore = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![text(
        "explore title",
    )])]));
    let title = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("Dedicated title"),
        done(),
    ])]));
    let title_model = ModelSpec {
        id: "title-dedicated-model".to_owned(),
        provider: "title-provider".to_owned(),
        ..default_model()
    };
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), usage(10, 2), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_subagent(SubagentConfig::new(
                Arc::clone(&explore) as Arc<dyn Provider>,
                explore_model,
            ))
            .with_title_model(Arc::clone(&title) as Arc<dyn Provider>, title_model.clone()),
    );

    let outcome = h
        .run("Please fix the login bug in the auth module")
        .await
        .expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some("answer"));

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated {
            title: generated, ..
        } => {
            assert_eq!(generated.as_deref(), Some("Dedicated title"));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Dedicated title")
    );

    // The main turn kept the runner's own provider/model and tools.
    let main_requests = h.requests();
    assert_eq!(main_requests.len(), 1);
    assert_eq!(main_requests[0].model_id, default_model().id);
    assert!(!main_requests[0].tools.is_empty());

    // The explore/subagent wiring is untouched: only the dedicated title
    // provider was asked, with a tool-less request for the chosen model.
    assert!(
        explore.requests().is_empty(),
        "the shared explore wiring must not be used for titling when a title model is set"
    );
    let title_requests = title.requests();
    assert_eq!(title_requests.len(), 1);
    assert_eq!(title_requests[0].model_id, title_model.id);
    assert!(title_requests[0].tools.is_empty());
    assert!(title_requests[0]
        .system_prompt
        .to_lowercase()
        .contains("title"));
    assert!(title_requests[0].messages.iter().any(|message| {
        message.role == Role::User
            && text_of(message).contains("Please fix the login bug in the auth module")
    }));
    assert!(errors(h.events()).is_empty());
}

#[tokio::test]
async fn titling_falls_back_to_sixty_normalized_prompt_characters_when_the_model_fails() {
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::launch_error(
        ProviderError::Other("title model down".to_owned()),
    )]));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model,
            )),
    );

    let prompt = "Refactor the auth module\nplease keep the public API stable\nand add regression tests for every changed behavior";
    let expected = expected_fallback_title(prompt);
    assert_eq!(expected.chars().count(), TITLE_FALLBACK_CHARS);

    let outcome = h.run(prompt).await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(h.store.title_update_count(), 1);
    // The title model was attempted once (and failed); it fell back cleanly.
    assert_eq!(cheap.requests().len(), 1);
    assert!(
        errors(h.events()).is_empty(),
        "fallback must not emit errors"
    );
}

#[tokio::test]
async fn titling_falls_back_when_the_model_returns_empty_or_blank_text() {
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("   \n\t  "),
        done(),
    ])]));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model,
            )),
    );

    let prompt = "Explain the compaction design in detail";
    let outcome = h.run(prompt).await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some(prompt));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(h.store.title(h.session_id).as_deref(), Some(prompt));
    assert_eq!(h.store.title_update_count(), 1);
    assert_eq!(cheap.requests().len(), 1);
}

#[tokio::test]
async fn titling_falls_back_when_the_title_model_times_out() {
    // The cheap provider opens a stream and never answers; the title timeout
    // must fire and fall back to the normalized first prompt.
    let cheap = Arc::new(GatedStallProvider::new());
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_title_timeout(Duration::from_millis(60))
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model(),
            )),
    );

    let prompt = "A prompt long enough to need the fallback truncation because it keeps going and going and going past the limit";
    let expected = expected_fallback_title(prompt);
    let started = std::time::Instant::now();
    let outcome = h.run(prompt).await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some(expected.as_str()));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the title timeout must be bounded, waited {:?}",
        started.elapsed()
    );
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(h.store.title_update_count(), 1);
    assert_eq!(cheap.requests().len(), 1);
    assert!(
        errors(h.events()).is_empty(),
        "timeout fallback emits no errors"
    );
}

#[tokio::test]
async fn titling_is_not_attempted_after_a_non_completed_turn() {
    let probe = ProbeTool::new("probe");
    let cheap = Arc::new(ScriptedProvider::new(Vec::new()));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            call_start("c", "probe"),
            call_args("c", "{}"),
            usage(10, 2),
            done(),
        ])])
        .with_store(store)
        .with_session_id(session_id)
        .with_max_steps(1)
        .with_tools(vec![probe.tool()])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        )),
    );

    let outcome = h
        .run("never finishes")
        .await
        .expect("turn returns an outcome");
    assert_eq!(outcome.reason, TurnStopReason::MaxSteps);
    tokio::time::sleep(Duration::from_millis(120)).await;
    h.drain_events();

    assert_eq!(
        h.store.title_update_count(),
        0,
        "only Completed turns may title"
    );
    assert_eq!(
        cheap.requests().len(),
        0,
        "no title model call for MaxSteps"
    );
    assert!(session_updated(h.events()).is_empty());
    assert_eq!(h.store.title(h.session_id).as_deref(), Some(""));
}

#[tokio::test]
async fn titling_without_a_cheap_model_uses_the_prompt_fallback_without_a_model_call() {
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), done()])])
            .with_store(store)
            .with_session_id(session_id),
    );

    let prompt = "Explain the compaction design in detail";
    let outcome = h.run(prompt).await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some(prompt));
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(h.store.title(h.session_id).as_deref(), Some(prompt));
    assert_eq!(h.store.title_update_count(), 1);
    assert_eq!(h.requests().len(), 1, "only the parent turn provider call");
}

#[tokio::test]
async fn titling_is_skipped_when_the_session_already_has_a_title() {
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("SHOULD NOT RUN"),
        done(),
    ])]));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "Existing title", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![text("answer"), done()])])
            .with_store(store)
            .with_session_id(session_id)
            .with_subagent(SubagentConfig::new(
                Arc::clone(&cheap) as Arc<dyn Provider>,
                cheap_model(),
            )),
    );

    let outcome = h.run("hello").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    // Give any (incorrectly) spawned detached task a chance to run.
    tokio::time::sleep(Duration::from_millis(150)).await;
    h.drain_events();

    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Existing title")
    );
    assert_eq!(h.store.title_update_count(), 0);
    assert_eq!(
        cheap.requests().len(),
        0,
        "no title model call for an already-titled session"
    );
    assert!(session_updated(h.events()).is_empty());
}

#[tokio::test]
async fn titling_runs_once_and_later_turns_do_not_retitle() {
    let cheap = Arc::new(ScriptedProvider::new(vec![
        Script::ok(vec![text("Generated Title"), done()]),
        Script::ok(vec![text("SECOND TITLE"), done()]),
    ]));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![text("first answer"), usage(10, 2), done()]),
            Script::ok(vec![text("second answer"), usage(10, 2), done()]),
        ])
        .with_store(store)
        .with_session_id(session_id)
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model(),
        )),
    );

    let first = h.run("first question").await.expect("first turn");
    assert_eq!(first.reason, TurnStopReason::Completed);
    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some("Generated Title"))
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(cheap.requests().len(), 1);

    let second = h.run("second question").await.expect("second turn");
    assert_eq!(second.reason, TurnStopReason::Completed);
    tokio::time::sleep(Duration::from_millis(150)).await;
    h.drain_events();

    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Generated Title"),
        "later turns must not re-title the session"
    );
    assert_eq!(h.store.title_update_count(), 1);
    assert_eq!(cheap.requests().len(), 1, "no second title model call");
    assert_eq!(session_updated(h.events()).len(), 1);
    assert_eq!(
        h.requests().len(),
        2,
        "only the two parent turns called the parent provider"
    );
    assert_eq!(
        turn_finished_for(h.events(), h.session_id),
        vec![
            (1, TurnStopReason::Completed),
            (1, TurnStopReason::Completed)
        ]
    );
}

#[tokio::test]
async fn run_turn_returns_before_a_delayed_title_provider_completes() {
    let delay = Duration::from_millis(500);
    let delayed = Arc::new(DelayedTitleProvider::new(delay));
    let store = Arc::new(TestStore::new());
    let session_id = Uuid::new_v4();
    store.seed_session(session_id, "", AgentMode::Build);

    let mut h = harness(
        Options::new(vec![Script::ok(vec![
            text("fast answer"),
            usage(10, 2),
            done(),
        ])])
        .with_store(store)
        .with_session_id(session_id)
        .with_title_timeout(Duration::from_secs(5))
        .with_subagent(SubagentConfig::new(
            Arc::clone(&delayed) as Arc<dyn Provider>,
            cheap_model(),
        )),
    );

    let started = std::time::Instant::now();
    let outcome = h
        .run("name this conversation")
        .await
        .expect("turn completes");
    let elapsed = started.elapsed();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert!(
        elapsed < delay / 2,
        "run_turn blocked for {elapsed:?}; the delayed title provider ({delay:?}) must be detached"
    );
    assert!(
        !delayed.delivered(),
        "the title provider must not have completed when run_turn returns"
    );
    // No title yet: the detached task is still waiting on the delayed provider.
    h.drain_events();
    assert!(session_updated(h.events()).is_empty());
    assert_eq!(h.store.title_update_count(), 0);

    // The detached task still finishes and names the session afterwards.
    let updated = h.wait_for_session_updated().await;
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some("Delayed title"))
        }
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert!(delayed.delivered());
    assert_eq!(delayed.requests().len(), 1);
    assert_eq!(
        h.store.title(h.session_id).as_deref(),
        Some("Delayed title")
    );
    assert_eq!(h.store.title_update_count(), 1);
}

// ---------------------------------------------------------------------------
// T75 — compaction never forwards tool-result image bytes to the summarizer
// ---------------------------------------------------------------------------

const TOOL_SHOT_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

struct ScreenshotResultTool;

#[async_trait]
impl Tool for ScreenshotResultTool {
    fn name(&self) -> &str {
        "browser_screenshot"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "screenshot tool returning an image payload",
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
        Ok(
            ToolOutput::text("Screenshot of Fixture — 800×600, attached as tool-result image.")
                .with_image(ToolResultImage::new(
                    "image/png",
                    TOOL_SHOT_PNG_B64,
                    Some("browser-screenshot.png".to_owned()),
                )),
        )
    }
}

#[tokio::test]
async fn compaction_summarizer_strips_tool_result_images_to_text_markers() {
    let cheap_model = cheap_model();
    let cheap = Arc::new(ScriptedProvider::new(vec![Script::ok(vec![
        text("SUMMARY OF SCREENSHOT TURN"),
        done(),
    ])]));
    let mut h = harness(
        Options::new(vec![
            Script::ok(vec![
                call_start("c1", "browser_screenshot"),
                call_args("c1", "{}"),
                usage(700, 100),
                done(),
            ]),
            Script::ok(vec![text("final"), usage(10, 5), done()]),
        ])
        .with_model(model_with_context(1000))
        .with_compaction_threshold(0.8)
        .with_tools(vec![Arc::new(ScreenshotResultTool) as Arc<dyn Tool>])
        .with_subagent(SubagentConfig::new(
            Arc::clone(&cheap) as Arc<dyn Provider>,
            cheap_model.clone(),
        )),
    );

    let outcome = h.run("screenshot the page").await.expect("turn completes");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // The text-only summarizer never sees ToolResult image bytes; each image
    // becomes a short text marker appended to the tool output.
    let cheap_requests = cheap.requests();
    assert_eq!(cheap_requests.len(), 1);
    let summarizer = &cheap_requests[0];
    let all_parts = || {
        summarizer
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
    };
    assert!(all_parts().all(|part| match part {
        MessagePart::Image { .. } => false,
        MessagePart::ToolResult { images, .. } => images.is_empty(),
        _ => true,
    }));
    assert!(
        summarizer
            .messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .any(|part| matches!(
                part,
                MessagePart::ToolResult { output, images, .. }
                    if images.is_empty()
                        && output.contains("[image attachment: browser-screenshot.png]")
            )),
        "summarizer records the tool image as a text marker, with no image payload"
    );
    assert!(
        !serde_json::to_string(&summarizer.messages)
            .expect("serialize summarizer messages")
            .contains(TOOL_SHOT_PNG_B64),
        "no tool image bytes reach the summarizer"
    );

    // The canonical persisted history keeps the image payload untouched.
    let persisted_images: Vec<ToolResultImage> = h
        .messages(h.session_id)
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::ToolResult { images, .. } => Some(images.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(persisted_images.len(), 1);
    assert_eq!(persisted_images[0].data, TOOL_SHOT_PNG_B64);
}
