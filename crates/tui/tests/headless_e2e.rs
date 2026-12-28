//! Headless Phase 1 end-to-end gate (T1.D3).
//!
//! Drives the real Phase 1 stack — [`AgentRunner`], `AnthropicProvider` replaying a
//! shared-format JSONL cassette over a loopback mock HTTP server, the real
//! `read`/`edit`/`bash` tools, `SqliteRepository`, `GitSnapshotManager` and
//! `PermissionEngine` — through one coherent session:
//!
//! 1. **read → edit → bash → final answer** in a single `run_turn` (four provider steps);
//! 2. **undo** through `SnapshotManager::restore` using the snapshot the real edit produced;
//! 3. **compact** through `AgentRunner::compact_now` and a follow-up turn whose request
//!    carries the summary but none of the pre-compaction transcript.
//!
//! Everything is offline: the provider only talks to the local replay server, no API keys
//! are read, and the hidden snapshot Git directory / SQLite database live under private
//! `tempfile::TempDir` roots.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::TryRecvError;
use uuid::Uuid;

use opencode_core::agent::{
    compute_cost_usd, AgentRunner, AgentRunnerConfig, MessageStore, COMPACTION_SYSTEM_PROMPT,
};
use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::file_tracker::FileTracker;
use opencode_core::message::{Message, MessagePart, Role, TokenUsage};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::normalize_path;
use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRequester, PermissionRule, PermissionScope,
};
use opencode_core::provider::Provider;
use opencode_core::snapshot::{SnapshotManager, SnapshotRecord};
use opencode_core::tool::Tool;
use opencode_providers::anthropic::{AnthropicConfig, AnthropicProvider};
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_storage::snapshots::GitSnapshotManager;
use opencode_tools::bash::BashTool;
use opencode_tools::edit::EditTool;
use opencode_tools::file_tracker::InMemoryFileTracker;
use opencode_tools::read::ReadTool;

use support::{MockCassetteServer, RecordedRequest};

// ---------------------------------------------------------------------------
// Fixture constants — mirrored by tests/cassettes/e2e/phase1_headless_gate.jsonl
// ---------------------------------------------------------------------------

const MODEL_ID: &str = "claude-sonnet-4-5";
const SESSION_TITLE: &str = "Phase 1 headless E2E gate";
const API_KEY: &str = "test-key";
const CASSETTE_FILE: &str = "tests/cassettes/e2e/phase1_headless_gate.jsonl";

const FIRST_PROMPT: &str =
    "Read greeting.txt, update its greeting line, run the bash check, then confirm.";
const FOLLOW_UP_PROMPT: &str = "After compaction, confirm what changed in the session.";

const ORIGINAL_GREETING: &str = "hello e2e\nsecond line\n";
const EDITED_GREETING: &str = "hello edited e2e\nsecond line\n";

const READ_CALL_ID: &str = "toolu_e2e_read";
const EDIT_CALL_ID: &str = "toolu_e2e_edit";
const BASH_CALL_ID: &str = "toolu_e2e_bash";
const BASH_COMMAND: &str = "echo e2e-bash-ok";

const FINAL_TEXT: &str =
    "All done: greeting.txt was read, edited, and the bash check printed e2e-bash-ok.";
const COMPACTION_SUMMARY: &str = "Compacted summary: the user asked to exercise greeting.txt; \
    it was read, edited to say hello edited e2e, and the bash echo check exited 0.";
const FOLLOW_UP_TEXT: &str =
    "Post-compaction: the summary covers the greeting edit and the bash check.";

/// Per-step usage reported by the cassette: `(input_tokens, output_tokens)` for the four
/// steps of the first turn, then the follow-up turn.
const STEP_USAGE: [(u32, u32); 4] = [(30, 12), (48, 14), (64, 10), (80, 18)];
const FOLLOW_UP_USAGE: (u32, u32) = (50, 9);

/// The `claude-sonnet-4-5` entry from the shipped `config/models.toml`.
///
/// Constructed directly so the E2E test does not need an extra dev-dependency; the real
/// system prompt is still loaded from `config/system_prompt.md`.
fn shipped_model() -> ModelSpec {
    ModelSpec {
        id: MODEL_ID.to_owned(),
        provider: "anthropic".to_owned(),
        context_window: 200_000,
        max_input: None,
        max_output: 16_384,
        supports_thinking: true,
        reasoning_efforts: None,
        retired_replacement: None,
        input_media: None,
        supports_tools: None,
        release: None,
        edit_tools: None,
        supports_caching: true,
        input_cost_per_mtok: 3.0,
        output_cost_per_mtok: 15.0,
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve the opencode-rs repository root")
}

/// Canonical workspace root with any Windows verbatim (`\\?\`) prefix removed.
///
/// `std::fs::canonicalize` resolves symlinks (on macOS `/var` points at `/private/var`, so
/// this is what keeps the session, tools, tracker and snapshot manager on one path) but on
/// Windows also returns an extended-length `\\?\` path. `BashTool` hands its working
/// directory to `CreateProcessW` as the child's current directory, which rejects verbatim
/// paths. The snapshot manager already strips the same prefix before invoking Git, so
/// keeping one canonical, DOS-form path everywhere makes the gate cross-platform.
fn canonical_workspace_root(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().expect("canonicalize workspace root");
    #[cfg(windows)]
    {
        if let Some(text) = canonical.to_str() {
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    canonical
}

// ---------------------------------------------------------------------------
// Event helpers
// ---------------------------------------------------------------------------

fn drain_events(receiver: &mut broadcast::Receiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    loop {
        match receiver.try_recv() {
            Ok(event) => events.push(event),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Lagged(skipped)) => {
                panic!("event receiver lagged: {skipped} events were dropped")
            }
            Err(TryRecvError::Closed) => break,
        }
    }
    events
}

// ---------------------------------------------------------------------------
// Persisted-message helpers
// ---------------------------------------------------------------------------

/// Tool-call completion projected out of `AgentEvent::ToolCallCompleted`.
struct CompletedCall<'a> {
    call_id: &'a str,
    name: &'a str,
    message_id: Uuid,
    output: &'a str,
    is_error: bool,
    truncated: bool,
    diff: Option<&'a str>,
}

fn text_part(message: &Message) -> &str {
    let texts: Vec<&str> = message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts.len(),
        1,
        "expected exactly one Text part in message {}",
        message.id
    );
    texts[0]
}

fn tool_call(message: &Message) -> (&str, &str, &Value) {
    let mut found = None;
    for part in &message.parts {
        if let MessagePart::ToolCall {
            call_id,
            name,
            arguments,
        } = part
        {
            assert!(
                found.is_none(),
                "more than one ToolCall part in message {}",
                message.id
            );
            found = Some((call_id.as_str(), name.as_str(), arguments));
        }
    }
    found.unwrap_or_else(|| panic!("message {} has no ToolCall part", message.id))
}

fn tool_result(message: &Message) -> (&str, &str, &str, bool, bool) {
    let mut found = None;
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
            assert!(
                found.is_none(),
                "more than one ToolResult part in message {}",
                message.id
            );
            found = Some((
                call_id.as_str(),
                name.as_str(),
                output.as_str(),
                *is_error,
                *truncated,
            ));
        }
    }
    found.unwrap_or_else(|| panic!("message {} has no ToolResult part", message.id))
}

fn assert_step_meta(message: &Message, model: &ModelSpec, input_tokens: u32, output_tokens: u32) {
    let meta = message
        .parts
        .iter()
        .find_map(|part| match part {
            MessagePart::StepMeta {
                model_id,
                input_tokens: input,
                output_tokens: output,
                cache_read_tokens,
                cache_write_tokens,
                cost_usd,
            } => Some((
                model_id.as_str(),
                *input,
                *output,
                *cache_read_tokens,
                *cache_write_tokens,
                *cost_usd,
            )),
            _ => None,
        })
        .unwrap_or_else(|| panic!("message {} has no StepMeta part", message.id));
    assert_eq!(meta.0, MODEL_ID, "StepMeta carries the session model id");
    assert_eq!(
        (meta.1, meta.2, meta.3, meta.4),
        (input_tokens, output_tokens, 0, 0),
        "StepMeta token usage"
    );
    let usage = TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };
    let expected_cost = compute_cost_usd(model, &usage);
    assert!(
        (meta.5 - expected_cost).abs() < 1e-12,
        "StepMeta cost {} != expected {expected_cost}",
        meta.5
    );
}

// ---------------------------------------------------------------------------
// Anthropic wire-body helpers
// ---------------------------------------------------------------------------

fn wire_messages(request: &Value) -> &[Value] {
    request["messages"]
        .as_array()
        .expect("wire request has a messages array")
        .as_slice()
}

fn wire_blocks<'a>(request: &'a Value, block_type: &str) -> Vec<&'a Value> {
    wire_messages(request)
        .iter()
        .flat_map(|message| {
            message["content"]
                .as_array()
                .expect("wire message has a content array")
        })
        .filter(|block| block["type"].as_str() == Some(block_type))
        .collect()
}

fn wire_texts(message: &Value) -> Vec<&str> {
    message["content"]
        .as_array()
        .expect("wire message has a content array")
        .iter()
        .filter(|block| block["type"].as_str() == Some("text"))
        .map(|block| {
            block["text"]
                .as_str()
                .expect("wire text block carries a string text")
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

#[tokio::test]
async fn phase1_headless_gate_read_edit_bash_undo_compact() {
    // --- private workspace + XDG-like state root -----------------------------------------
    let workspace_dir = TempDir::new().expect("create workspace temp dir");
    let state_dir = TempDir::new().expect("create state temp dir");
    let workspace_root = canonical_workspace_root(workspace_dir.path());
    let state_root = state_dir.path().to_path_buf();
    let greeting_path = workspace_root.join("greeting.txt");
    std::fs::write(&greeting_path, ORIGINAL_GREETING).expect("seed greeting.txt");

    // --- real SQLite repository + session -------------------------------------------------
    let db_path = state_root.join("opencode-rs").join("opencode.db");
    let repository = SqliteRepository::open(&db_path).expect("open temp SQLite repository");
    let session = repository
        .create_session(
            &NewSession::new(normalize_path(&workspace_root), MODEL_ID)
                .with_title(SESSION_TITLE)
                .with_mode(AgentMode::Build),
        )
        .expect("create session");
    assert_eq!(session.title, SESSION_TITLE);
    assert_eq!(session.model_id, MODEL_ID);
    assert_eq!(session.mode, AgentMode::Build);
    assert_eq!(session.workspace_path, normalize_path(&workspace_root));

    // --- real hidden-directory Git snapshot manager sharing the same DB ------------------
    let snapshot_manager =
        GitSnapshotManager::new(workspace_root.clone(), state_root.clone(), db_path.clone())
            .expect("construct GitSnapshotManager");
    let snapshots: Arc<dyn SnapshotManager> = Arc::new(snapshot_manager.clone());
    assert!(
        snapshot_manager.git_dir().starts_with(&state_root),
        "hidden git dir {} must live under the temp state root {}",
        snapshot_manager.git_dir().display(),
        state_root.display()
    );

    // --- real AnthropicProvider pointed at the local cassette replay server --------------
    let root = repo_root();
    let server = MockCassetteServer::start(root.join(CASSETTE_FILE)).await;
    let provider: Arc<dyn Provider> = Arc::new(AnthropicProvider::new(AnthropicConfig::new(
        server.base_url(),
        API_KEY,
    )));

    // --- shared EventBus + PermissionEngine (AutoApprove with explicit Allow rules) ------
    let events = EventBus::new(512);
    let mut event_rx = events.subscribe();
    let rules = [
        (PermissionAction::Read, "**"),
        (PermissionAction::Edit, "**"),
        (PermissionAction::Shell, "**"),
    ]
    .into_iter()
    .map(|(action, pattern)| PermissionRule {
        action,
        pattern: pattern.to_owned(),
        effect: PermissionEffect::Allow,
        scope: PermissionScope::Project,
    });
    let permission_engine =
        PermissionEngine::new(events.clone(), rules, PermissionMode::AutoApprove)
            .expect("build permission engine");
    let permission_requester: Arc<dyn PermissionRequester> = Arc::new(permission_engine);

    // --- real Wave 1 tools + tracker + runner ---------------------------------------------
    let file_tracker = Arc::new(InMemoryFileTracker::new());
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(ReadTool::new()),
        Arc::new(EditTool::new()),
        Arc::new(BashTool::new()),
    ];
    let model = shipped_model();
    let system_prompt = std::fs::read_to_string(root.join("config/system_prompt.md"))
        .expect("read shipped system prompt");
    assert!(!system_prompt.trim().is_empty());

    let store: Arc<dyn MessageStore> = Arc::new(repository.clone());
    let runner = AgentRunner::new(
        AgentRunnerConfig::new(
            session.id,
            provider,
            model.clone(),
            system_prompt.clone(),
            store,
        )
        .with_tools(tools)
        .with_workspace(workspace_root.clone(), workspace_root.clone())
        .with_mode(AgentMode::Build)
        .with_events(events.clone())
        .with_file_tracker(file_tracker.clone())
        .with_snapshots(snapshots.clone())
        .with_permission_requester(permission_requester)
        .with_tool_output_dir(Some(state_root.join("tool-outputs"))),
    );
    assert_eq!(runner.session_id(), session.id);
    assert_eq!(runner.mode(), AgentMode::Build);

    // =====================================================================================
    // 1. One turn: read -> edit -> bash -> final answer (4 provider steps)
    // =====================================================================================
    let outcome = runner
        .run_turn(FIRST_PROMPT)
        .await
        .expect("first turn should complete");
    assert_eq!(outcome.session_id, session.id);
    assert_eq!(
        outcome.steps, 4,
        "read, edit, bash and the final answer are four provider steps"
    );
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.final_text.as_deref(), Some(FINAL_TEXT));
    let final_message_id = outcome
        .final_message_id
        .expect("the final assistant message was persisted");
    let persisted = repository
        .load_messages(session.id)
        .expect("load persisted messages");

    // 1a. Events emitted during the turn ------------------------------------------------
    let first_events = drain_events(&mut event_rx);

    assert!(
        !first_events
            .iter()
            .any(|event| matches!(event, AgentEvent::Error { .. })),
        "unexpected error events: {first_events:?}"
    );
    assert!(
        !first_events
            .iter()
            .any(|event| matches!(event, AgentEvent::ContextCompacted { .. })),
        "the small cassette usage must not trigger automatic compaction"
    );
    assert!(
        !first_events.iter().any(|event| matches!(
            event,
            AgentEvent::PermissionRequested { .. } | AgentEvent::PermissionResolved { .. }
        )),
        "explicit Allow rules under AutoApprove never surface permission prompts"
    );
    assert!(
        !first_events
            .iter()
            .any(|event| matches!(event, AgentEvent::SessionUpdated { .. })),
        "a non-empty session title skips the detached titling call"
    );

    let started: Vec<(&str, &str, Uuid)> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallStarted {
                message_id,
                call_id,
                name,
                ..
            } => Some((call_id.as_str(), name.as_str(), *message_id)),
            _ => None,
        })
        .collect();
    let started_arguments: Vec<Value> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallStarted { arguments, .. } => Some(arguments.clone()),
            _ => None,
        })
        .collect();

    let completed: Vec<CompletedCall<'_>> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                message_id,
                call_id,
                name,
                output,
                is_error,
                truncated,
                diff,
                ..
            } => Some(CompletedCall {
                call_id: call_id.as_str(),
                name: name.as_str(),
                message_id: *message_id,
                output: output.as_str(),
                is_error: *is_error,
                truncated: *truncated,
                diff: diff.as_deref(),
            }),
            _ => None,
        })
        .collect();
    assert_eq!(
        started,
        vec![
            (READ_CALL_ID, "read", persisted[1].id),
            (EDIT_CALL_ID, "edit", persisted[3].id),
            (BASH_CALL_ID, "bash", persisted[5].id),
        ],
        "ToolCallStarted events fire in call order for read -> edit -> bash"
    );
    assert_eq!(
        started_arguments,
        vec![
            json!({ "path": "greeting.txt" }),
            json!({
                "path": "greeting.txt",
                "old_string": "hello e2e",
                "new_string": "hello edited e2e",
            }),
            json!({ "command": BASH_COMMAND }),
        ]
    );
    assert_eq!(
        completed.len(),
        3,
        "read, edit and bash each complete exactly once"
    );

    // Step 1 tool result: 1-indexed line numbers.
    let read = &completed[0];
    assert_eq!(
        (read.call_id, read.name, read.message_id),
        (READ_CALL_ID, "read", persisted[1].id)
    );
    assert_eq!(
        (read.is_error, read.truncated, read.diff),
        (false, false, None)
    );
    assert_eq!(
        read.output, "1: hello e2e\n2: second line\n",
        "read tool result is emitted with 1-indexed line numbers"
    );

    // Step 2 tool result: unified diff present on ToolCallCompleted.
    let edit = &completed[1];
    assert_eq!(
        (edit.call_id, edit.name, edit.message_id),
        (EDIT_CALL_ID, "edit", persisted[3].id)
    );
    assert_eq!((edit.is_error, edit.truncated), (false, false));
    assert!(
        edit.output.contains("Edited greeting.txt (1 replacement)"),
        "edit output: {}",
        edit.output
    );
    let edit_diff = edit
        .diff
        .expect("ToolCallCompleted for edit carries the unified diff");
    for needle in [
        "--- a/greeting.txt",
        "+++ b/greeting.txt",
        "-hello e2e",
        "+hello edited e2e",
    ] {
        assert!(
            edit_diff.contains(needle),
            "edit diff missing {needle:?}:\n{edit_diff}"
        );
    }

    // Step 3 tool result: command output plus exit code.
    let bash = &completed[2];
    assert_eq!(
        (bash.call_id, bash.name, bash.message_id),
        (BASH_CALL_ID, "bash", persisted[5].id)
    );
    assert_eq!(
        (bash.is_error, bash.truncated, bash.diff),
        (false, false, None)
    );
    assert!(
        bash.output.contains("e2e-bash-ok"),
        "bash output: {}",
        bash.output
    );
    assert!(
        bash.output.contains("Exit code: 0"),
        "bash output: {}",
        bash.output
    );

    // StepFinished: 1-based step numbers, model id, usage and cost.
    let step_finished: Vec<(u32, &str, u32, u32, f64)> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished {
                step,
                model_id,
                usage,
                cost_usd,
                ..
            } => Some((
                *step,
                model_id.as_str(),
                usage.input_tokens,
                usage.output_tokens,
                *cost_usd,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(step_finished.len(), 4, "one StepFinished per provider step");
    assert_eq!(
        step_finished
            .iter()
            .map(|entry| entry.0)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4],
        "StepFinished.step is 1-based"
    );
    assert_eq!(
        step_finished
            .iter()
            .map(|entry| entry.1)
            .collect::<Vec<_>>(),
        vec![MODEL_ID; 4]
    );
    assert_eq!(
        step_finished
            .iter()
            .map(|entry| (entry.2, entry.3))
            .collect::<Vec<_>>(),
        STEP_USAGE.to_vec()
    );
    for &(step, _, input, output, cost) in &step_finished {
        let expected = compute_cost_usd(
            &model,
            &TokenUsage {
                input_tokens: input,
                output_tokens: output,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            },
        );
        assert!(
            (cost - expected).abs() < 1e-12,
            "StepFinished step {step} cost {cost} != expected {expected}"
        );
    }

    // TextDelta: the streamed final answer, tied to the final assistant message.
    let deltas: Vec<(&str, Uuid)> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta {
                message_id, delta, ..
            } => Some((delta.as_str(), *message_id)),
            _ => None,
        })
        .collect();
    assert!(
        deltas.len() >= 2,
        "the cassette streams the final answer in multiple deltas"
    );
    assert_eq!(
        deltas.iter().map(|(delta, _)| *delta).collect::<String>(),
        FINAL_TEXT
    );
    assert!(
        deltas
            .iter()
            .all(|(_, message_id)| *message_id == final_message_id),
        "every TextDelta belongs to the final assistant message"
    );

    // Exactly one TurnFinished, Completed.
    let turn_finished: Vec<(u32, TurnStopReason)> = first_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(turn_finished, vec![(4, TurnStopReason::Completed)]);

    // 1b. Persisted messages (real SQLite round-trip) ------------------------------------
    assert_eq!(
        persisted
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
        ],
        "user prompt, three assistant tool-call rounds with tool results, final assistant reply"
    );
    assert_eq!(persisted[0].parts, vec![MessagePart::text(FIRST_PROMPT)]);

    // Step 1: assistant read call -> tool result with line numbers.
    let (call_id, name, arguments) = tool_call(&persisted[1]);
    assert_eq!((call_id, name), (READ_CALL_ID, "read"));
    assert_eq!(arguments, &json!({ "path": "greeting.txt" }));
    assert_step_meta(&persisted[1], &model, STEP_USAGE[0].0, STEP_USAGE[0].1);

    let (call_id, name, output, is_error, truncated) = tool_result(&persisted[2]);
    assert_eq!(
        (call_id, name, is_error, truncated),
        (READ_CALL_ID, "read", false, false)
    );
    assert_eq!(
        output, "1: hello e2e\n2: second line\n",
        "persisted read tool result keeps its 1-indexed line numbers"
    );

    // Step 2: assistant edit call -> successful tool result.
    let (call_id, name, arguments) = tool_call(&persisted[3]);
    assert_eq!((call_id, name), (EDIT_CALL_ID, "edit"));
    assert_eq!(
        arguments,
        &json!({
            "path": "greeting.txt",
            "old_string": "hello e2e",
            "new_string": "hello edited e2e",
        })
    );
    assert_step_meta(&persisted[3], &model, STEP_USAGE[1].0, STEP_USAGE[1].1);

    let (call_id, name, output, is_error, truncated) = tool_result(&persisted[4]);
    assert_eq!(
        (call_id, name, is_error, truncated),
        (EDIT_CALL_ID, "edit", false, false)
    );
    assert!(
        output.contains("Edited greeting.txt (1 replacement)"),
        "persisted edit tool result: {output}"
    );

    // Step 3: assistant bash call -> tool result with output and exit code.
    let (call_id, name, arguments) = tool_call(&persisted[5]);
    assert_eq!((call_id, name), (BASH_CALL_ID, "bash"));
    assert_eq!(arguments, &json!({ "command": BASH_COMMAND }));
    assert_step_meta(&persisted[5], &model, STEP_USAGE[2].0, STEP_USAGE[2].1);

    let (call_id, name, output, is_error, truncated) = tool_result(&persisted[6]);
    assert_eq!(
        (call_id, name, is_error, truncated),
        (BASH_CALL_ID, "bash", false, false)
    );
    assert!(
        output.contains("e2e-bash-ok"),
        "persisted bash result: {output}"
    );
    assert!(
        output.contains("Exit code: 0"),
        "persisted bash result: {output}"
    );

    // Step 4: final assistant text.
    assert_eq!(persisted[7].id, final_message_id);
    assert_eq!(text_part(&persisted[7]), FINAL_TEXT);
    assert_step_meta(&persisted[7], &model, STEP_USAGE[3].0, STEP_USAGE[3].1);

    // 1c. Changed file, tracker and snapshot row -----------------------------------------
    assert_eq!(
        std::fs::read_to_string(&greeting_path).expect("read edited greeting.txt"),
        EDITED_GREETING,
        "the real edit tool changed the workspace file"
    );

    let tracker_record = file_tracker
        .get(&greeting_path)
        .expect("the real read/edit tools recorded greeting.txt in the tracker");
    assert_eq!(
        tracker_record.path,
        PathBuf::from(normalize_path(&greeting_path))
    );
    assert_eq!(tracker_record.hash.len(), 64, "BLAKE3 hex digest length");
    assert!(
        tracker_record
            .hash
            .chars()
            .all(|character| character.is_ascii_hexdigit()),
        "tracker hash is lowercase hex: {}",
        tracker_record.hash
    );

    let snapshot_rows = repository
        .list_snapshots(session.id)
        .expect("list snapshot rows");
    assert_eq!(
        snapshot_rows.len(),
        1,
        "only the mutating edit call snapshots the workspace"
    );
    let snapshot_row: SnapshotRecord = snapshot_rows[0].clone();
    assert_eq!(snapshot_row.session_id, session.id);
    assert_eq!(
        snapshot_row.message_id, persisted[3].id,
        "the snapshot row belongs to the assistant message that issued the edit"
    );
    assert_eq!(snapshot_row.files, vec!["greeting.txt".to_owned()]);
    assert!(
        snapshot_row.git_tree_oid.len() == 40 || snapshot_row.git_tree_oid.len() == 64,
        "unexpected git tree OID: {}",
        snapshot_row.git_tree_oid
    );
    assert!(
        snapshot_row
            .git_tree_oid
            .chars()
            .all(|character| character.is_ascii_hexdigit()),
        "git tree OID is hex: {}",
        snapshot_row.git_tree_oid
    );
    assert!(snapshot_row.created_at > 0);
    assert_eq!(
        repository
            .get_snapshot(snapshot_row.id)
            .expect("read snapshot row by id"),
        Some(snapshot_row.clone())
    );
    assert_eq!(
        repository
            .latest_snapshot(session.id)
            .expect("read the latest snapshot row"),
        Some(snapshot_row.clone())
    );
    assert_eq!(
        snapshot_manager
            .latest(session.id)
            .await
            .expect("SnapshotManager::latest"),
        Some(snapshot_row.clone())
    );
    assert!(
        snapshot_manager.git_dir().is_dir(),
        "the hidden snapshot git dir was initialized under the temp state root"
    );
    assert!(
        !workspace_root.join(".git").exists(),
        "the workspace's own .git is never read or created"
    );
    let stored_session = repository
        .get_session(session.id)
        .expect("query session row")
        .expect("session row exists");
    assert_eq!(
        stored_session.title, SESSION_TITLE,
        "non-empty title is untouched; no background rename happens"
    );
    assert_eq!(stored_session.mode, AgentMode::Build);

    // 1d. Wire requests of the first turn -------------------------------------------------
    let recorded = server.recorded_requests();
    assert_eq!(
        recorded.len(),
        4,
        "one provider request per step of the first turn"
    );
    assert!(recorded.iter().all(|request| request.method == "POST"));
    assert!(recorded
        .iter()
        .all(|request| request.path == "/v1/messages"));
    assert!(recorded
        .iter()
        .all(|request| request.header("x-api-key") == Some(API_KEY)));
    let bodies: Vec<Value> = recorded.iter().map(RecordedRequest::json).collect();
    for body in &bodies {
        assert_eq!(body["model"], MODEL_ID);
        assert_eq!(body["max_tokens"], json!(model.max_output));
        assert_eq!(body["system"][0]["text"], json!(system_prompt));
        assert_eq!(
            body["tools"]
                .as_array()
                .expect("tools array")
                .iter()
                .map(|tool| tool["name"].as_str().expect("tool name"))
                .collect::<Vec<_>>(),
            vec!["read", "edit", "bash"],
            "Build mode advertises all three registered tools in order"
        );
    }

    // Step 1 request carries only the user prompt.
    let step_one_messages = wire_messages(&bodies[0]);
    assert_eq!(step_one_messages.len(), 1);
    assert_eq!(step_one_messages[0]["role"], "user");
    assert_eq!(wire_texts(&step_one_messages[0]), vec![FIRST_PROMPT]);

    // Step 2 request feeds the read tool result back with line numbers.
    let read_results = wire_blocks(&bodies[1], "tool_result");
    assert_eq!(read_results.len(), 1);
    assert_eq!(read_results[0]["tool_use_id"], READ_CALL_ID);
    assert_eq!(read_results[0]["content"], "1: hello e2e\n2: second line\n");
    assert_eq!(read_results[0]["is_error"], json!(false));
    let read_calls = wire_blocks(&bodies[1], "tool_use");
    assert_eq!(read_calls.len(), 1);
    assert_eq!(read_calls[0]["id"], READ_CALL_ID);
    assert_eq!(read_calls[0]["name"], "read");
    assert_eq!(read_calls[0]["input"], json!({ "path": "greeting.txt" }));

    // Step 3 request carries the edit call and its result.
    let edit_calls = wire_blocks(&bodies[2], "tool_use");
    assert!(edit_calls.iter().any(|call| {
        call["id"] == EDIT_CALL_ID
            && call["name"] == "edit"
            && call["input"]
                == json!({
                    "path": "greeting.txt",
                    "old_string": "hello e2e",
                    "new_string": "hello edited e2e",
                })
    }));
    let edit_results = wire_blocks(&bodies[2], "tool_result");
    assert!(edit_results.iter().any(|result| {
        result["tool_use_id"] == EDIT_CALL_ID
            && result["content"]
                .as_str()
                .is_some_and(|content| content.contains("1 replacement"))
    }));

    // Step 4 request carries the bash output (echo result + exit code).
    let bash_results = wire_blocks(&bodies[3], "tool_result");
    let bash_result = bash_results
        .iter()
        .find(|result| result["tool_use_id"] == BASH_CALL_ID)
        .expect("bash tool result is on the wire");
    let bash_content = bash_result["content"]
        .as_str()
        .expect("bash tool result content is a string");
    assert!(
        bash_content.contains("e2e-bash-ok"),
        "wire bash output: {bash_content}"
    );
    assert!(
        bash_content.contains("Exit code: 0"),
        "wire bash output: {bash_content}"
    );

    // =====================================================================================
    // 2. Undo: restore the latest snapshot through the SnapshotManager
    // =====================================================================================
    let latest = snapshot_manager
        .latest(session.id)
        .await
        .expect("load the latest snapshot")
        .expect("the edit produced a snapshot");
    assert_eq!(latest, snapshot_row);

    snapshot_manager
        .restore(latest.id)
        .await
        .expect("restore the latest snapshot");
    assert_eq!(
        std::fs::read_to_string(&greeting_path).expect("read restored greeting.txt"),
        ORIGINAL_GREETING,
        "undo restores the original bytes"
    );
    let restored_row = repository
        .get_snapshot(latest.id)
        .expect("query the snapshot row after restore")
        .expect("the snapshot row survives restore");
    assert_eq!(restored_row, snapshot_row);
    assert_eq!(restored_row.git_tree_oid, snapshot_row.git_tree_oid);
    assert_eq!(
        repository
            .list_snapshots(session.id)
            .expect("list snapshots after restore")
            .len(),
        1,
        "restore does not delete or duplicate snapshot rows"
    );

    // Simulate the CLI's post-undo tracker reset: a later edit would have to re-read.
    file_tracker.clear();
    assert!(
        file_tracker.get(&greeting_path).is_none(),
        "tracker is reset after undo"
    );

    assert_eq!(server.request_count(), 4, "undo must not call the provider");
    let before_compact = repository
        .load_messages(session.id)
        .expect("load pre-compaction history");
    assert_eq!(
        before_compact, persisted,
        "undo leaves the persisted conversation untouched"
    );

    // =====================================================================================
    // 3. Compact: explicit AgentRunner::compact_now()
    // =====================================================================================
    let compaction = runner
        .compact_now()
        .await
        .expect("explicit compaction succeeds")
        .expect("there is history to compact");
    assert_eq!(compaction.summary, COMPACTION_SUMMARY);
    assert_eq!(
        compaction.compacted_up_to_message_id, persisted[7].id,
        "the cutoff is the last message included in the summary"
    );
    assert_eq!(
        server.request_count(),
        5,
        "compact_now makes exactly one summarizer provider call"
    );

    // Compaction event.
    let compact_events = drain_events(&mut event_rx);
    let compacted: Vec<(Uuid, &str, Uuid)> = compact_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextCompacted {
                session_id,
                summary,
                compacted_up_to_message_id,
            } => Some((*session_id, summary.as_str(), *compacted_up_to_message_id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        compacted,
        vec![(session.id, COMPACTION_SUMMARY, persisted[7].id)],
        "exactly one ContextCompacted event with the summary and cutoff"
    );
    assert_eq!(
        compact_events.len(),
        1,
        "no error, turn-finished, text-delta or todo events during explicit compaction: \
         {compact_events:?}"
    );

    // Persisted compaction message: old rows kept, one Role::User Compaction appended.
    let after_compact = repository
        .load_messages(session.id)
        .expect("load post-compaction history");
    assert_eq!(
        after_compact.len(),
        persisted.len() + 1,
        "old rows stay; one compaction message is appended"
    );
    assert_eq!(
        after_compact[..persisted.len()],
        persisted[..],
        "pre-compaction rows are preserved verbatim"
    );
    let compaction_message = after_compact
        .last()
        .expect("the compaction message was appended");
    assert_eq!(compaction_message.id, compaction.message_id);
    assert_eq!(compaction_message.role, Role::User);
    assert_eq!(
        compaction_message.parts,
        vec![MessagePart::compaction(COMPACTION_SUMMARY, persisted[7].id)],
        "the persisted message carries the Compaction part with the cutoff id"
    );

    // Nothing new to compact: no provider call and no events.
    assert_eq!(
        runner
            .compact_now()
            .await
            .expect("second compact_now succeeds"),
        None,
        "everything is already covered by the compaction"
    );
    assert_eq!(
        server.request_count(),
        5,
        "nothing-to-compact must not call the provider"
    );
    assert!(
        drain_events(&mut event_rx).is_empty(),
        "nothing-to-compact emits no events"
    );

    // The summarizer request: compaction system prompt, no tools, full conversation.
    let summarizer = server.recorded_requests()[4].json();
    assert_eq!(
        summarizer["system"][0]["text"],
        json!(COMPACTION_SYSTEM_PROMPT)
    );
    assert!(
        summarizer.get("tools").is_none(),
        "the summarizer request offers no tools"
    );
    assert_eq!(summarizer["model"], MODEL_ID);
    let summarizer_texts: Vec<&str> = wire_messages(&summarizer)
        .iter()
        .flat_map(wire_texts)
        .collect();
    assert!(
        summarizer_texts.contains(&FIRST_PROMPT),
        "the summarizer sees the original user prompt: {summarizer_texts:?}"
    );
    assert!(
        summarizer_texts.contains(&FINAL_TEXT),
        "the summarizer sees the final assistant reply: {summarizer_texts:?}"
    );

    // =====================================================================================
    // 4. Post-compaction turn: the request carries the summary, not the old transcript
    // =====================================================================================
    let follow_up = runner
        .run_turn(FOLLOW_UP_PROMPT)
        .await
        .expect("post-compaction turn completes");
    assert_eq!(follow_up.session_id, session.id);
    assert_eq!(follow_up.steps, 1);
    assert_eq!(follow_up.reason, TurnStopReason::Completed);
    assert_eq!(follow_up.final_text.as_deref(), Some(FOLLOW_UP_TEXT));
    assert_eq!(
        server.request_count(),
        6,
        "the follow-up turn makes one provider request"
    );

    let after_follow_up = server.recorded_requests();
    let follow_up_request = after_follow_up[5].json();
    let follow_up_body = &after_follow_up[5].body;

    // The compacted view is the summary plus the new prompt, merged into one user turn.
    let follow_up_messages = wire_messages(&follow_up_request);
    assert_eq!(
        follow_up_messages.len(),
        1,
        "compacted view = compaction summary + new user prompt, merged into one user wire message"
    );
    assert_eq!(follow_up_messages[0]["role"], "user");
    assert_eq!(
        wire_texts(&follow_up_messages[0]),
        vec![COMPACTION_SUMMARY, FOLLOW_UP_PROMPT],
        "the provider sees the persisted summary followed by the new prompt"
    );
    let follow_up_content = follow_up_messages[0]["content"]
        .as_array()
        .expect("wire content array");
    assert_eq!(follow_up_content.len(), 2, "summary + new prompt blocks");
    assert!(
        follow_up_content
            .iter()
            .all(|block| block["type"] == "text"),
        "no tool_use/tool_result blocks survive compaction: {follow_up_content:?}"
    );
    assert!(wire_blocks(&follow_up_request, "tool_use").is_empty());
    assert!(wire_blocks(&follow_up_request, "tool_result").is_empty());

    // None of the older pre-compaction transcript is re-sent on the wire.
    for absent in [
        FIRST_PROMPT,
        "1: hello e2e",
        "2: second line",
        "Edited greeting.txt",
        "Exit code: 0",
        READ_CALL_ID,
        EDIT_CALL_ID,
        BASH_CALL_ID,
        "--- a/greeting.txt",
        "\"hello e2e\"",
    ] {
        assert!(
            !follow_up_body.contains(absent),
            "post-compaction request must not resend {absent:?}"
        );
    }
    assert!(
        follow_up_body.contains(COMPACTION_SUMMARY),
        "the summary is present in the post-compaction request body"
    );
    assert!(
        follow_up_body.contains(FOLLOW_UP_PROMPT),
        "the new prompt is present in the post-compaction request body"
    );

    // System prompt and Build-mode tools are still advertised.
    assert_eq!(follow_up_request["system"][0]["text"], json!(system_prompt));
    assert_eq!(
        follow_up_request["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect::<Vec<_>>(),
        vec!["read", "edit", "bash"]
    );
    assert_eq!(follow_up_request["model"], MODEL_ID);

    // Persisted follow-up messages.
    let final_history = repository
        .load_messages(session.id)
        .expect("load final history");
    assert_eq!(
        final_history.len(),
        after_compact.len() + 2,
        "follow-up user prompt + assistant reply appended"
    );
    assert_eq!(
        final_history[..after_compact.len()],
        after_compact[..],
        "compacted rows remain intact"
    );
    let follow_up_user = &final_history[after_compact.len()];
    assert_eq!(follow_up_user.role, Role::User);
    assert_eq!(
        follow_up_user.parts,
        vec![MessagePart::text(FOLLOW_UP_PROMPT)]
    );
    let follow_up_assistant = final_history.last().expect("assistant reply appended");
    assert_eq!(follow_up_assistant.role, Role::Assistant);
    assert_eq!(text_part(follow_up_assistant), FOLLOW_UP_TEXT);
    assert_step_meta(
        follow_up_assistant,
        &model,
        FOLLOW_UP_USAGE.0,
        FOLLOW_UP_USAGE.1,
    );

    // Follow-up events: one step, Completed, streamed final text, no compaction/error.
    let follow_events = drain_events(&mut event_rx);
    assert!(
        !follow_events.iter().any(|event| matches!(
            event,
            AgentEvent::Error { .. } | AgentEvent::ContextCompacted { .. }
        )),
        "unexpected follow-up events: {follow_events:?}"
    );
    let follow_deltas: Vec<&str> = follow_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        follow_deltas.into_iter().collect::<String>(),
        FOLLOW_UP_TEXT
    );
    let follow_steps: Vec<(u32, u32, u32)> = follow_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::StepFinished {
                step,
                model_id,
                usage,
                ..
            } => {
                assert_eq!(model_id.as_str(), MODEL_ID);
                Some((*step, usage.input_tokens, usage.output_tokens))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        follow_steps,
        vec![(1, FOLLOW_UP_USAGE.0, FOLLOW_UP_USAGE.1)],
        "step numbering restarts per turn"
    );
    let follow_turns: Vec<(u32, TurnStopReason)> = follow_events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnFinished { steps, reason, .. } => Some((*steps, *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(follow_turns, vec![(1, TurnStopReason::Completed)]);

    // =====================================================================================
    // 5. Final state + cassette accounting
    // =====================================================================================
    assert_eq!(
        std::fs::read_to_string(&greeting_path).expect("read final greeting.txt"),
        ORIGINAL_GREETING,
        "undo remains the final on-disk state; the follow-up turn only reads history"
    );
    assert_eq!(
        server.remaining_turns(),
        0,
        "every cassette line was consumed exactly once"
    );
    assert_eq!(server.request_count(), 6);

    server.shutdown().await;
}

/// Two syntactically valid writes arrive in one response. Only the first is
/// confirmed. Exercise the HTTP decoder, accumulator, file tool and saved
/// history together, including the second request back to the provider.
#[tokio::test]
async fn an_abandoned_anthropic_write_never_reaches_disk_or_provider_history() {
    use opencode_tools::write::WriteTool;
    for boundary in ["incomplete", "fallback", "pause_turn"] {
        let work = TempDir::new().expect("workspace");
        let root = canonical_workspace_root(work.path());
        let state = TempDir::new().expect("state");
        let store = SqliteRepository::open(state.path().join("test.db")).expect("database");
        let session = store
            .create_session(
                &NewSession::new(normalize_path(&root), MODEL_ID)
                    .with_title("Provisional writes")
                    .with_mode(AgentMode::Build),
            )
            .expect("session");

        let frame = |kind: &str, data: Value| format!("event: {kind}\ndata: {data}\n\n");
        let write = |index: usize, id: &str| {
            frame(
                "content_block_start",
                json!({"index":index, "content_block":{
                    "type":"tool_use","id":id,"name":"write","input":{"path":format!("{id}.txt"), "content":"ok"}
                }}),
            )
        };
        let mut frames = vec![
            write(0, "approved"),
            frame("content_block_stop", json!({"index":0})),
            write(1, "abandoned"),
            frame(
                "content_block_stop",
                json!({"index":1,"incomplete":boundary=="incomplete"}),
            ),
        ];
        if boundary == "fallback" {
            frames.push(frame(
                "content_block_start",
                json!({"index":2,"content_block":{"type":"fallback"}}),
            ));
            frames.push(frame("content_block_stop", json!({"index":2})));
        }
        let reason = if boundary == "pause_turn" {
            "pause_turn"
        } else {
            "tool_use"
        };
        frames.push(frame(
            "message_delta",
            json!({"delta":{"stop_reason":reason},"usage":{"output_tokens":17}}),
        ));
        frames.push(frame("message_stop", json!({})));
        let last = vec![
            frame(
                "content_block_start",
                json!({"index":0,"content_block":{"type":"text","text":"Done"}}),
            ),
            frame("content_block_stop", json!({"index":0})),
            frame("message_stop", json!({"stop_reason":"end_turn"})),
        ];
        let cassette = state.path().join("turns.jsonl");
        let turns = [frames, last].map(|sse| json!({"status":200,"sse_frames":sse}).to_string());
        std::fs::write(&cassette, turns.join("\n")).expect("write local responses");
        let server = MockCassetteServer::start(cassette).await;
        let provider = Arc::new(AnthropicProvider::new(AnthropicConfig::new(
            server.base_url(),
            API_KEY,
        )));
        let events = EventBus::new(128);
        let mut rx = events.subscribe();
        let permissions = PermissionEngine::new(events.clone(), [], PermissionMode::AutoApprove)
            .expect("permission engine");
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                session.id,
                provider,
                shipped_model(),
                "local test",
                Arc::new(store.clone()),
            )
            .with_tools(vec![Arc::new(WriteTool::new())])
            .with_workspace(root.clone(), root.clone())
            .with_mode(AgentMode::Build)
            .with_events(events)
            .with_file_tracker(Arc::new(InMemoryFileTracker::new()))
            .with_permission_requester(Arc::new(permissions)),
        );
        let outcome = runner
            .run_turn("Create a file")
            .await
            .expect("complete turn");
        assert_eq!(outcome.final_text.as_deref(), Some("Done"));
        assert_eq!(outcome.steps, 2);
        assert_eq!(
            std::fs::read_to_string(root.join("approved.txt")).expect("confirmed write"),
            "ok"
        );
        assert!(!root.join("abandoned.txt").try_exists().expect("stat"));
        let calls: Vec<_> = drain_events(&mut rx)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallStarted { call_id, .. } => Some(call_id),
                _ => None,
            })
            .collect();
        assert_eq!(calls, ["approved"]);
        let history = store.load_messages(session.id).expect("history");
        assert!(!format!("{history:?}").contains("abandoned"));
        assert_eq!(server.request_count(), 2);
        let next = server.recorded_requests()[1].json().to_string();
        assert!(next.contains("approved"));
        assert!(!next.contains("abandoned"));
        server.shutdown().await;
    }
}

/// The same two fragments always make a valid write. Only one complete,
/// unambiguous choice may reach the tool or trigger another HTTP request.
#[tokio::test]
async fn chat_write_requires_one_complete_choice_before_dispatch_or_follow_up() {
    let turns = |case: &str| {
        let start = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"staged","type":"function","function":{
                "name":"write","arguments":"{\"path\":\"checked.txt\",\"content\":"
            }
        }]}}]});
        let mut finish = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"function":{"arguments":"\"ok\"}"}
        }]},"finish_reason":"tool_calls"}]});
        match case {
            "alternative" => finish["choices"][0]["index"] = json!(1),
            "error" => finish["choices"][0]["error"] = json!({"message":"hidden-stream-detail"}),
            "pause_turn" => finish["choices"][0]["finish_reason"] = json!("pause_turn"),
            _ => {}
        }
        let usage = json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7}});
        let done = json!({"choices":[{"delta":{"content":"Done"},"finish_reason":"stop"}]});
        [vec![start, finish, usage], vec![done]].map(|values| {
            let mut frames = values
                .iter()
                .map(|v| format!("data: {v}\n\n"))
                .collect::<Vec<_>>();
            frames.push("data: [DONE]\n\n".into());
            json!({"status":200,"sse_frames":frames}).to_string()
        })
    };
    check_write_cases(
        WriteProtocol::Chat,
        &["confirmed", "alternative", "error", "pause_turn"],
        turns,
    )
    .await;
}

#[tokio::test]
async fn responses_write_requires_matching_events_and_an_error_free_item() {
    let turns = |case: &str| {
        let call = json!({
            "type":"function_call","id":"fc","call_id":"staged","name":"write",
            "arguments":json!({"path":"checked.txt","content":"ok"}).to_string(),
            "status":"completed"
        });
        let mut first = json!({"type":"response.completed","response":{
            "status":"completed","usage":{"input_tokens":9,"output_tokens":7},"output":[call]
        }});
        let mut kind = "response.completed";
        match case {
            "conflict" => kind = "response.failed",
            "error" => {
                first["response"]["output"][0]["error"] = json!({"message":"hidden-stream-detail"})
            }
            "pause_turn" => first["response"]["stop_reason"] = json!("pause_turn"),
            _ => {}
        }
        let done = json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","id":"answer","content":[{"type":"output_text","text":"Done"}]}
        ]}});
        [(kind, first), ("response.completed", done)].map(|(event, data)| {
            json!({"status":200,"sse_frames":[format!("event: {event}\ndata: {data}\n\n")]})
                .to_string()
        })
    };
    check_write_cases(
        WriteProtocol::Responses,
        &["confirmed", "conflict", "error", "pause_turn"],
        turns,
    )
    .await;
}

#[tokio::test]
async fn anthropic_write_requires_consistent_events_and_an_error_free_stop() {
    let turns = |case: &str| {
        let mut close = json!({"type":"content_block_stop","index":0});
        let mut finish = json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}});
        match case {
            "conflict" => close["type"] = json!("message_delta"),
            "error" => close["error"] = json!({"message":"hidden-stream-detail"}),
            "nested" => finish["delta"]["error"] = json!({"message":"hidden-stream-detail"}),
            _ => {}
        }
        let frame = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
        let mut first = vec![
            frame(
                "message_start",
                json!({"message":{"usage":{"input_tokens":9}}}),
            ),
            frame(
                "content_block_start",
                json!({"index":0,"content_block":{
                    "type":"tool_use","id":"staged","name":"write","input":{"path":"checked.txt","content":"ok"}
                }}),
            ),
            frame("content_block_stop", close),
            format!("data: {finish}\n\n"),
        ];
        match case {
            "future_named" => first.push(frame(
                "future_event",
                json!({"type":"error","message":"hidden-stream-detail"}),
            )),
            "future_implicit" => first.push(format!(
                "data: {}\n\n",
                json!({"type":"future_payload","error":"hidden-stream-detail"})
            )),
            _ => {}
        }
        first.push(frame("message_stop", json!({})));
        let last = vec![
            frame(
                "content_block_start",
                json!({"index":0,"content_block":{"type":"text","text":"Done"}}),
            ),
            frame("content_block_stop", json!({"index":0})),
            frame("message_stop", json!({"stop_reason":"end_turn"})),
        ];
        [first, last].map(|frames| json!({"status":200,"sse_frames":frames}).to_string())
    };
    check_write_cases(
        WriteProtocol::Messages,
        &[
            "confirmed",
            "conflict",
            "error",
            "nested",
            "future_named",
            "future_implicit",
        ],
        turns,
    )
    .await;
}

enum WriteProtocol {
    Chat,
    Responses,
    Messages,
}

async fn check_write_cases(
    protocol: WriteProtocol,
    cases: &[&str],
    turns: impl Fn(&str) -> [String; 2],
) {
    use opencode_core::agent::AgentError;
    use opencode_core::provider::ProviderError;
    use opencode_providers::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};
    use opencode_tools::write::WriteTool;

    for &case in cases {
        let confirmed = case == "confirmed";
        let work = TempDir::new().expect("workspace");
        let root = canonical_workspace_root(work.path());
        let state = TempDir::new().expect("state");
        let store = SqliteRepository::open(state.path().join("test.db")).expect("database");
        let cassette = state.path().join("turns.jsonl");
        std::fs::write(&cassette, turns(case).join("\n")).expect("local responses");
        let server = MockCassetteServer::start(cassette).await;
        let (model, provider): (ModelSpec, Arc<dyn Provider>) = match protocol {
            WriteProtocol::Messages => (
                shipped_model(),
                Arc::new(AnthropicProvider::new(AnthropicConfig::new(
                    server.base_url(),
                    API_KEY,
                ))),
            ),
            WriteProtocol::Chat | WriteProtocol::Responses => {
                let endpoint = if matches!(protocol, WriteProtocol::Responses) {
                    "/responses"
                } else {
                    ""
                };
                let model = ModelSpec {
                    id: "test/chat".into(),
                    provider: "openai_compat".into(),
                    supports_tools: Some(true),
                    supports_thinking: false,
                    supports_caching: false,
                    ..shipped_model()
                };
                let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
                    base_url: format!("{}{endpoint}", server.base_url()),
                    api_key: API_KEY.into(),
                });
                (model, Arc::new(provider))
            }
        };
        let session = store
            .create_session(
                &NewSession::new(normalize_path(&root), &model.id).with_mode(AgentMode::Build),
            )
            .expect("session");
        let events = EventBus::new(128);
        let mut rx = events.subscribe();
        let permissions = PermissionEngine::new(events.clone(), [], PermissionMode::AutoApprove)
            .expect("permission engine");
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                session.id,
                provider,
                model,
                "local test",
                Arc::new(store.clone()),
            )
            .with_tools(vec![Arc::new(WriteTool::new())])
            .with_workspace(root.clone(), root.clone())
            .with_mode(AgentMode::Build)
            .with_events(events)
            .with_file_tracker(Arc::new(InMemoryFileTracker::new()))
            .with_permission_requester(Arc::new(permissions)),
        );
        let result = runner.run_turn("Create a file").await;
        let events = drain_events(&mut rx);
        let history = store.load_messages(session.id).expect("history");
        assert!(!format!("{events:?}{history:?}").contains("hidden-stream-detail"));
        assert!(history.iter().flat_map(|m| &m.parts).any(|p| matches!(
            p,
            MessagePart::StepMeta {
                input_tokens: 9,
                output_tokens: 7,
                ..
            }
        )));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ToolCallStarted { .. }))
                .count(),
            usize::from(confirmed),
            "{case}"
        );
        assert_eq!(server.request_count(), 1 + usize::from(confirmed), "{case}");
        let path = root.join("checked.txt");
        if confirmed {
            assert_eq!(
                result.expect("completed").final_text.as_deref(),
                Some("Done")
            );
            assert_eq!(std::fs::read_to_string(path).expect("write"), "ok");
        } else {
            assert!(matches!(
                result,
                Err(AgentError::Provider(ProviderError::Stream { .. }))
            ));
            if matches!(protocol, WriteProtocol::Responses) {
                assert!(!history.iter().flat_map(|m| &m.parts).any(|part| matches!(
                    part,
                    MessagePart::ToolCall { .. } | MessagePart::ProviderReplay(_)
                )));
            }
            assert!(!path.try_exists().expect("stat"), "{case}");
        }
        server.shutdown().await;
    }
}
