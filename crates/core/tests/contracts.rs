//! Phase 0 contract freeze tests: serialization shapes, helper behavior and
//! object-safe trait usage.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::event::{AgentEvent, EventBus, TurnStopReason};
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::message::{Message, MessagePart, Role, TokenUsage};
use opencode_core::mode::AgentMode;
use opencode_core::path_util::{normalize_lexical, normalize_path, resolve_path};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
    PermissionRule, PermissionScope,
};
use opencode_core::provider::{
    CompletionRequest, PromptCacheBreakpoint, ProviderError, ReasoningEffort, StreamChunk,
    RETRYABLE_STATUSES,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::todo::{TodoItem, TodoStatus};
use opencode_core::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};

fn sample_message() -> Message {
    Message {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        role: Role::Assistant,
        parts: vec![MessagePart::text("hello")],
        created_at: 1_700_000_000_000,
    }
}

#[test]
fn message_part_json_is_tagged_and_round_trips() {
    let text = MessagePart::text("hi");
    assert_eq!(
        serde_json::to_value(&text).expect("serialize text part"),
        json!({ "type": "text", "text": "hi" })
    );

    let message = sample_message();
    let decoded: Message =
        serde_json::from_str(&serde_json::to_string(&message).expect("serialize message"))
            .expect("deserialize message");
    assert_eq!(decoded, message);
    assert_eq!(text.kind(), "text");
}

#[test]
fn every_message_part_variant_survives_json_round_trip() {
    let target = Uuid::new_v4();
    let parts = vec![
        MessagePart::text("body"),
        MessagePart::reasoning("thinking", Some("sig-123".to_owned())),
        MessagePart::reasoning("unsigned", None),
        MessagePart::tool_call("call-1", "read", json!({ "path": "a.txt" })),
        MessagePart::tool_result("call-1", "read", "1: hello", false, false),
        MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
        MessagePart::image("image/jpeg", "/9j/4AAQ", None),
        MessagePart::compaction("short summary", target),
        MessagePart::step_meta("claude-sonnet-4-5", 10, 20, 3, 4, 0.25),
    ];
    for part in &parts {
        let encoded = serde_json::to_string(part).expect("serialize part");
        let decoded: MessagePart = serde_json::from_str(&encoded).expect("deserialize part");
        assert_eq!(&decoded, part);
        assert!(serde_json::to_value(part)
            .expect("part to value")
            .get("type")
            .is_some());
        assert!(!part.kind().is_empty());
    }
    let unsigned = serde_json::to_value(&parts[2]).expect("serialize unsigned reasoning");
    assert!(unsigned.get("signature").is_none());
    let signed = serde_json::to_value(&parts[1]).expect("serialize signed reasoning");
    assert_eq!(signed["signature"], json!("sig-123"));
}

#[test]
fn image_part_has_the_image_kind_and_optional_name_shape() {
    let named = MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned()));
    assert_eq!(named.kind(), "image");
    assert_eq!(
        serde_json::to_value(&named).expect("serialize named image"),
        json!({
            "type": "image",
            "media_type": "image/png",
            "data": "iVBORw0KGgo=",
            "name": "red.png"
        })
    );
    let unnamed = MessagePart::image("image/webp", "UklGRg==", None);
    assert_eq!(unnamed.kind(), "image");
    let encoded = serde_json::to_value(&unnamed).expect("serialize unnamed image");
    assert_eq!(
        encoded,
        json!({"type": "image", "media_type": "image/webp", "data": "UklGRg=="})
    );
    assert!(encoded.get("name").is_none());
    // `name` is optional when deserializing older/hand-written payloads.
    let decoded: MessagePart = serde_json::from_value(json!({
        "type": "image",
        "media_type": "image/gif",
        "data": "R0lGODlh"
    }))
    .expect("deserialize image without name");
    assert_eq!(
        decoded,
        MessagePart::Image {
            media_type: "image/gif".to_owned(),
            data: "R0lGODlh".to_owned(),
            name: None
        }
    );
}

#[test]
fn stream_chunks_round_trip_with_type_and_data_tags() {
    let chunks = vec![
        StreamChunk::TextDelta("a".to_owned()),
        StreamChunk::ReasoningDelta("r".to_owned()),
        StreamChunk::ReasoningSignature("s".to_owned()),
        StreamChunk::ReasoningBoundary,
        StreamChunk::ServiceTier(opencode_core::ServiceTier::Fast),
        StreamChunk::ServiceTier(opencode_core::ServiceTier::Standard),
        StreamChunk::ProviderCharge { usd: 0.005 },
        StreamChunk::ToolCallStart {
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
        },
        StreamChunk::ToolCallArgsDelta {
            call_id: "call-1".to_owned(),
            delta: "{".to_owned(),
        },
        StreamChunk::Usage(TokenUsage {
            input_tokens: 1,
            output_tokens: 2,
            cache_read_tokens: 3,
            cache_write_tokens: 4,
        }),
        StreamChunk::Done {
            stop_reason: "end_turn".to_owned(),
        },
        StreamChunk::ToolCallDiscarded {
            call_id: "call-1".to_owned(),
        },
    ];
    for chunk in &chunks {
        let encoded = serde_json::to_string(chunk).expect("serialize chunk");
        let decoded: StreamChunk = serde_json::from_str(&encoded).expect("deserialize chunk");
        assert_eq!(&decoded, chunk);
    }
    assert_eq!(
        serde_json::to_value(&chunks[0]).expect("serialize chunk"),
        json!({ "type": "text_delta", "data": "a" })
    );
}

#[test]
fn completion_request_contains_the_frozen_fields() {
    let request = CompletionRequest {
        model_id: "claude-sonnet-4-5".to_owned(),
        system_prompt: "You are helpful.".to_owned(),
        messages: vec![sample_message()],
        tools: vec![ToolDefinition::new(
            "read",
            "Read a file",
            json!({ "type": "object" }),
        )],
        max_tokens: 1024,
        temperature: Some(0.2),
        reasoning_effort: Some(ReasoningEffort::Medium),
        prompt_cache_breakpoints: vec![
            PromptCacheBreakpoint::SystemPrompt,
            PromptCacheBreakpoint::Tool { index: 0 },
            PromptCacheBreakpoint::Message {
                message_id: Uuid::new_v4(),
                part_index: 0,
            },
        ],
    };
    let encoded = serde_json::to_string(&request).expect("serialize request");
    let decoded: CompletionRequest = serde_json::from_str(&encoded).expect("deserialize request");
    assert_eq!(decoded.model_id, request.model_id);
    assert_eq!(decoded.messages, request.messages);
    assert_eq!(decoded.tools, request.tools);
    assert_eq!(decoded.max_tokens, request.max_tokens);
    assert_eq!(decoded.temperature, request.temperature);
    assert_eq!(decoded.reasoning_effort, request.reasoning_effort);
    assert_eq!(
        decoded.prompt_cache_breakpoints,
        request.prompt_cache_breakpoints
    );
}

#[test]
fn provider_error_retry_classification_matches_the_blueprint() {
    assert_eq!(RETRYABLE_STATUSES, [429, 500, 502, 503, 529]);
    for status in [429, 500, 502, 503, 529] {
        let error = ProviderError::Http {
            status,
            message: "try again".to_owned(),
            retry_after: Some(Duration::from_secs(2)),
        };
        assert!(error.is_retryable(), "status {status} should retry");
        assert_eq!(error.status(), Some(status));
        assert_eq!(error.retry_after(), Some(Duration::from_secs(2)));
    }
    for status in [400, 401, 403, 404] {
        let error = ProviderError::Http {
            status,
            message: "nope".to_owned(),
            retry_after: None,
        };
        assert!(!error.is_retryable(), "status {status} must not retry");
    }
    assert!(ProviderError::RateLimited {
        message: "slow down".to_owned(),
        retry_after: None,
    }
    .is_retryable());
    assert!(!ProviderError::Auth {
        message: "bad key".to_owned(),
    }
    .is_retryable());
    assert!(!ProviderError::Decode {
        message: "bad json".to_owned(),
    }
    .is_retryable());
}

#[test]
fn agent_modes_parse_and_mark_read_only_variants() {
    assert_eq!(
        "build".parse::<AgentMode>().expect("build"),
        AgentMode::Build
    );
    assert_eq!("plan".parse::<AgentMode>().expect("plan"), AgentMode::Plan);
    assert_eq!(
        "explore".parse::<AgentMode>().expect("explore"),
        AgentMode::Explore
    );
    assert!("nope".parse::<AgentMode>().is_err());
    assert!(!AgentMode::Build.is_read_only());
    assert!(AgentMode::Plan.is_read_only());
    assert!(AgentMode::Explore.is_read_only());
    assert_eq!(
        serde_json::to_value(AgentMode::Explore).expect("serialize mode"),
        json!("explore")
    );
}

#[test]
fn permission_actions_accept_bash_alias_and_round_trip() {
    for action in PermissionAction::ALL {
        let parsed: PermissionAction =
            serde_json::from_str(&serde_json::to_string(&action).expect("serialize action"))
                .expect("deserialize action");
        assert_eq!(parsed, action);
    }
    assert_eq!(
        serde_json::from_str::<PermissionAction>("\"bash\"").expect("bash alias"),
        PermissionAction::Shell
    );
    assert_eq!(
        "bash".parse::<PermissionAction>().expect("bash parse"),
        PermissionAction::Shell
    );
    assert_eq!(
        serde_json::to_value(PermissionAction::Shell).expect("serialize shell"),
        json!("shell")
    );
    let rule = PermissionRule {
        action: PermissionAction::Read,
        pattern: "**/.env*".to_owned(),
        effect: opencode_core::permission::PermissionEffect::Ask,
        scope: PermissionScope::Project,
    };
    let encoded = serde_json::to_string(&rule).expect("serialize rule");
    assert_eq!(
        serde_json::from_str::<PermissionRule>(&encoded).expect("deserialize rule"),
        rule
    );
}

#[test]
fn agent_event_wire_tags_and_round_trips_cover_every_variant() {
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Edit,
        target: "src/main.rs".to_owned(),
        description: Some("Edit file".to_owned()),
    };
    let events = vec![
        AgentEvent::SessionCreated {
            session_id,
            parent_id: None,
            title: "demo".to_owned(),
            workspace_path: "/tmp/work".to_owned(),
            mode: AgentMode::Build,
            model_id: "claude-sonnet-4-5".to_owned(),
            created_at: 1,
        },
        AgentEvent::SessionHandoff {
            session_id,
            source_session_id: Uuid::new_v4(),
            title: "Review".into(),
            workspace_path: "/tmp/work".into(),
            mode: AgentMode::Build,
            model_id: "test".into(),
            created_at: 1,
            message_id: Some(message_id),
            prompt: Some("Inspect changes".into()),
        },
        AgentEvent::ExternalPrompt {
            session_id,
            message_id,
            workspace_path: "/tmp/work".into(),
            text: "Continue here".into(),
        },
        AgentEvent::SessionUpdated {
            session_id,
            title: Some("renamed".to_owned()),
            updated_at: 2,
        },
        AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: "hi".to_owned(),
        },
        AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: "thinking".to_owned(),
        },
        AgentEvent::ToolInputProgress {
            session_id,
            message_id,
            pending_calls: 2,
            argument_bytes: 1536,
        },
        AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
            arguments: json!({ "path": "a.txt" }),
        },
        AgentEvent::ToolCallProgress {
            session_id,
            call_id: "call-1".to_owned(),
            delta: "chunk".to_owned(),
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
            output: "1: hello".to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: Vec::new(),
        },
        AgentEvent::PermissionRequested {
            request: request.clone(),
        },
        AgentEvent::PermissionResolved {
            request_id: request.id,
            decision: PermissionDecision::Allow,
        },
        AgentEvent::DiagnosticsUpdated {
            session_id,
            path: "src/main.rs".to_owned(),
            diagnostics: Vec::new(),
        },
        AgentEvent::ContextCompacted {
            session_id,
            summary: "earlier work".to_owned(),
            compacted_up_to_message_id: message_id,
        },
        AgentEvent::TodoListUpdated {
            session_id,
            todos: vec![TodoItem {
                id: "1".to_owned(),
                content: "do it".to_owned(),
                status: TodoStatus::InProgress,
            }],
        },
        AgentEvent::ProviderRetry {
            session_id,
            message_id,
            attempt: 1,
            delay_ms: 250,
            status: Some(429),
        },
        AgentEvent::ContextEstimated {
            session_id,
            message_id,
            estimate: opencode_core::agent::ContextEstimate {
                instructions: 42,
                file_results: 26,
                ..Default::default()
            },
        },
        AgentEvent::StepFinished {
            session_id,
            message_id,
            step: 1,
            model_id: "claude-sonnet-4-5".to_owned(),
            usage: TokenUsage::default(),
            cost_usd: 0.0,
        },
        AgentEvent::BackgroundWait {
            session_id,
            shell_ids: vec!["sh_1234abcd".into()],
            worker_ids: vec![Uuid::new_v4()],
        },
        AgentEvent::TurnFinished {
            session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        },
        AgentEvent::Error {
            session_id: Some(session_id),
            message: "boom".to_owned(),
            fatal: true,
        },
    ];
    let mut tags = Vec::new();
    for event in &events {
        let value = serde_json::to_value(event).expect("event to value");
        let tag = value["type"]
            .as_str()
            .expect("event has string type tag")
            .to_owned();
        tags.push(tag);
        let decoded: AgentEvent =
            serde_json::from_str(&serde_json::to_string(event).expect("serialize event"))
                .expect("deserialize event");
        assert_eq!(&decoded, event);
    }
    assert_eq!(
        tags,
        vec![
            "session_created",
            "session_handoff",
            "external_prompt",
            "session_updated",
            "text_delta",
            "reasoning_delta",
            "tool_input_progress",
            "tool_call_started",
            "tool_call_progress",
            "tool_call_completed",
            "permission_requested",
            "permission_resolved",
            "diagnostics_updated",
            "context_compacted",
            "todo_list_updated",
            "provider_retry",
            "context_estimated",
            "step_finished",
            "background_wait",
            "turn_finished",
            "error",
        ]
    );
}

#[tokio::test]
async fn event_bus_publishes_to_subscribers_without_failing_when_empty() {
    let bus = EventBus::new(0);
    assert_eq!(
        bus.publish(AgentEvent::Error {
            session_id: None,
            message: "no listeners".to_owned(),
            fatal: false,
        }),
        0
    );
    let mut receiver = bus.subscribe();
    let event = AgentEvent::TurnFinished {
        session_id: Uuid::new_v4(),
        steps: 2,
        reason: TurnStopReason::MaxSteps,
    };
    assert_eq!(bus.publish(event.clone()), 1);
    let received = receiver.recv().await.expect("receive event");
    assert_eq!(received, event);
}

#[test]
fn path_helpers_normalize_and_resolve_lexically() {
    assert_eq!(
        normalize_path(Path::new("a/b/c.rs")),
        "a/b/c.rs".replace('\\', "/")
    );
    assert_eq!(
        normalize_lexical(Path::new("a/./b/../c")),
        PathBuf::from("a").join("c")
    );
    assert_eq!(
        resolve_path(Path::new("work"), Path::new("src/../README.md")),
        PathBuf::from("work").join("README.md")
    );
}

struct NoopTracker;

impl FileTracker for NoopTracker {
    fn record(&self, _path: &Path, _hash: &str) {}
    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }
    fn invalidate(&self, _path: &Path) {}
    fn clear(&self) {}
}

struct NoopSnapshots;

#[async_trait]
impl SnapshotManager for NoopSnapshots {
    async fn snapshot(
        &self,
        _session_id: Uuid,
        _message_id: Uuid,
        _paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Err(SnapshotError::Other("not used in this test".to_owned()))
    }

    async fn restore(&self, snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Err(SnapshotError::NotFound(snapshot_id))
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

struct FixedRequester(Result<PermissionDecision, PermissionError>);

#[async_trait]
impl PermissionRequester for FixedRequester {
    async fn request(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.0.clone()
    }
}

fn context_with(requester: Arc<dyn PermissionRequester>) -> ToolContext {
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "call-test".to_owned(),
        workspace_root: PathBuf::from("/tmp/work"),
        working_dir: PathBuf::from("/tmp/work"),
        agent_mode: AgentMode::Build,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopTracker),
        snapshots: Arc::new(NoopSnapshots),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

#[tokio::test]
async fn check_permission_maps_decisions_and_errors_to_tool_errors() {
    let allowed = context_with(Arc::new(FixedRequester(Ok(PermissionDecision::Allow))));
    assert!(allowed
        .check_permission(PermissionAction::Read, "a.txt")
        .await
        .is_ok());

    let allow_always = context_with(Arc::new(FixedRequester(Ok(
        PermissionDecision::AllowAlways,
    ))));
    assert!(allow_always
        .check_permission(PermissionAction::Edit, "a.txt")
        .await
        .is_ok());

    let denied = context_with(Arc::new(FixedRequester(Ok(PermissionDecision::Deny))));
    assert!(matches!(
        denied
            .check_permission(PermissionAction::Shell, "rm -rf /")
            .await,
        Err(ToolError::PermissionDenied { .. })
    ));

    let cancelled = context_with(Arc::new(FixedRequester(Err(PermissionError::Cancelled))));
    assert_eq!(
        cancelled
            .check_permission(PermissionAction::Read, "a.txt")
            .await,
        Err(ToolError::Cancelled)
    );

    let unavailable = context_with(Arc::new(FixedRequester(Err(PermissionError::Unavailable))));
    assert!(matches!(
        unavailable
            .check_permission(PermissionAction::Read, "a.txt")
            .await,
        Err(ToolError::PermissionDenied { .. })
    ));
}

#[test]
fn read_only_modes_reject_mutation_through_ensure_writable() {
    let mut ctx = context_with(Arc::new(FixedRequester(Ok(PermissionDecision::Allow))));
    assert!(ctx.ensure_writable().is_ok());
    ctx.agent_mode = AgentMode::Plan;
    assert!(matches!(
        ctx.ensure_writable(),
        Err(ToolError::Unsupported(_))
    ));
    ctx.agent_mode = AgentMode::Explore;
    assert!(matches!(
        ctx.ensure_writable(),
        Err(ToolError::Unsupported(_))
    ));
}

#[test]
fn tool_output_and_error_shapes_are_serializable() {
    let output = ToolOutput::text("1: hello");
    let value = serde_json::to_value(&output).expect("serialize output");
    assert_eq!(value["content"], json!("1: hello"));
    assert_eq!(value["truncated"], json!(false));
    assert_eq!(
        serde_json::from_value::<ToolOutput>(value).expect("deserialize output"),
        output
    );
    assert_eq!(
        ToolError::InvalidArguments("missing field `path`".to_owned()).to_string(),
        "Invalid arguments: missing field `path`"
    );
}

#[test]
fn tool_pdfs_are_live_only_and_never_deserialized_or_printed() {
    let doc = opencode_core::agent::DocumentAttachment {
        media_type: "application/pdf".into(),
        data: "private-contents".into(),
        name: Some("private-filename.pdf".into()),
    };
    let mut output = ToolOutput::text("read");
    output.documents.push(doc.clone());
    let mut part = MessagePart::tool_result("c", "read_mcp_resource", "read", false, false);
    if let MessagePart::ToolResult { documents, .. } = &mut part {
        documents.push(doc);
    }
    assert!(!format!("{output:?} {part:?}").contains("private"));
    let injected = json!([{"media_type":"application/pdf","data":"private-contents","name":null}]);
    let mut wire = serde_json::to_value(&part).unwrap();
    assert_eq!(
        wire,
        serde_json::to_value(MessagePart::tool_result(
            "c",
            "read_mcp_resource",
            "read",
            false,
            false
        ))
        .unwrap()
    );
    assert!(wire.get("documents").is_none());
    wire["documents"] = injected.clone();
    assert!(
        matches!(serde_json::from_value::<MessagePart>(wire).unwrap(),MessagePart::ToolResult{documents,..} if documents.is_empty())
    );
    let mut public = serde_json::to_value(output).unwrap();
    assert!(public.get("documents").is_none());
    public["documents"] = injected;
    assert!(serde_json::from_value::<ToolOutput>(public)
        .unwrap()
        .documents
        .is_empty());
}

#[test]
fn provider_replay_is_persistable_but_excluded_from_public_parts_and_debug() {
    let replay = opencode_core::ProviderReplay {
        provider: "adapter".into(),
        data: json!([{"opaque":"encrypted test item"}]),
    };
    let chunk = StreamChunk::ProviderReplay(replay.clone());
    let encoded = serde_json::to_string(&chunk).unwrap();
    assert_eq!(
        serde_json::from_str::<StreamChunk>(&encoded).unwrap(),
        chunk
    );
    let part = MessagePart::ProviderReplay(replay);
    let encoded = serde_json::to_value(&part).unwrap();
    assert_eq!(encoded["type"], "provider_replay");
    assert_eq!(part.kind(), "provider_replay");
    assert_eq!(
        serde_json::from_value::<MessagePart>(encoded).unwrap(),
        part
    );
    let message = Message::new(
        Uuid::nil(),
        Role::Assistant,
        vec![MessagePart::text("answer"), part],
        0,
    );
    assert_eq!(
        message.public_parts().cloned().collect::<Vec<_>>(),
        vec![MessagePart::text("answer")]
    );
    assert!(!format!("{message:?} {chunk:?}").contains("encrypted test item"));
}

#[test]
fn live_tool_recordings_never_import_serialize_or_print_attachments() {
    use opencode_core::{agent::RecordingAttachment, ToolMediaSupport};
    let support = ToolMediaSupport::default();
    assert!(support.recordings.is_none());
    assert!(!support.documents);
    let clip = RecordingAttachment {
        media_type: "audio/wav".into(),
        data: "private-recording".into(),
        name: Some("private-filename".into()),
    };
    let mut output = ToolOutput::text("caption");
    output.recordings.push(clip.clone());
    let mut row = MessagePart::tool_result("c", "media_export", "caption", false, false);
    if let MessagePart::ToolResult { recordings, .. } = &mut row {
        recordings.push(clip);
    }
    assert!(!format!("{row:?} {output:?}").contains("private"));
    let mut wire = json!(row);
    let mut log = json!(output);
    assert_eq!(
        wire,
        json!(MessagePart::tool_result(
            "c",
            "media_export",
            "caption",
            false,
            false
        ))
    );
    assert_eq!(log, json!(ToolOutput::text("caption")));
    for candidate in [&mut wire, &mut log] {
        assert!(candidate.get("recordings").is_none());
        candidate["recordings"] = json!([{"media_type":"audio/wav","data":"forged","name":null}]);
    }
    assert!(
        matches!(serde_json::from_value::<MessagePart>(wire).unwrap(),MessagePart::ToolResult{recordings,..} if recordings.is_empty())
    );
    assert!(serde_json::from_value::<ToolOutput>(log)
        .unwrap()
        .recordings
        .is_empty());
}

#[test]
fn optional_shell_exit_code_round_trips_without_changing_old_completion_events() {
    let legacy = json!({
        "type":"tool_call_completed", "session_id":Uuid::new_v4(), "message_id":Uuid::new_v4(),
        "call_id":"legacy", "name":"bash", "output":"Exit code: 0\n", "is_error":false,
        "truncated":false
    });
    let mut event = serde_json::from_value::<AgentEvent>(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&event).unwrap(), legacy);
    let AgentEvent::ToolCallCompleted { exit_code, .. } = &mut event else {
        panic!("wrong event")
    };
    assert_eq!(*exit_code, None);
    *exit_code = Some(0xc000_013a);
    let encoded = serde_json::to_value(&event).unwrap();
    assert_eq!(encoded["exit_code"], 0xc000_013au32);
    assert_eq!(
        serde_json::from_value::<AgentEvent>(encoded).unwrap(),
        event
    );
}

#[test]
fn optional_process_status_keeps_legacy_tool_results_and_windows_codes_intact() {
    let legacy = json!({"type":"tool_result","call_id":"job","name":"bash",
        "output":"Exit code: 99\n", "is_error":false, "truncated":false});
    let original: MessagePart = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&original).unwrap(), legacy);
    assert!(matches!(
        original,
        MessagePart::ToolResult {
            exit_code: None,
            ..
        }
    ));
    for status in [0, 23, 0xc000_013a, u32::MAX] {
        let mut wire = legacy.clone();
        wire["exit_code"] = json!(status);
        let receipt: MessagePart = serde_json::from_value(wire.clone()).unwrap();
        assert!(
            matches!(receipt, MessagePart::ToolResult{exit_code:Some(n),is_error:false,..} if n==status)
        );
        assert_eq!(serde_json::to_value(receipt).unwrap(), wire);
    }
    for invalid in [
        json!(-1),
        json!(4294967296u64),
        json!(0.5),
        json!("0"),
        json!(false),
    ] {
        let mut wire = legacy.clone();
        wire["exit_code"] = invalid;
        assert!(serde_json::from_value::<MessagePart>(wire).is_err());
    }
    let cancelled = MessagePart::cancelled_tool_result("job", "bash", "Exit code: 1");
    assert!(serde_json::to_value(cancelled)
        .unwrap()
        .get("exit_code")
        .is_none());
}

#[test]
fn environment_only_providers_round_trip_without_changing_existing_catalog_entries() {
    use opencode_core::ProviderSpec;
    let original = json!({"id":"fixture", "kind":"openai_compat", "api_key_env":"TEST_KEY", "base_url":"https://example.invalid"});
    let mut parsed: ProviderSpec = serde_json::from_value(original.clone()).unwrap();
    assert!(!parsed.env_only);
    assert_eq!(serde_json::to_value(&parsed).unwrap(), original);
    parsed.env_only = true;
    let encoded = serde_json::to_value(&parsed).unwrap();
    assert_eq!(encoded["env_only"], true);
    assert_eq!(
        serde_json::from_value::<ProviderSpec>(encoded).unwrap(),
        parsed
    );
    let mut bad = original;
    bad["env_only"] = json!("false");
    assert!(serde_json::from_value::<ProviderSpec>(bad).is_err());
}

#[test]
fn independent_input_window_preserves_legacy_json_and_never_expands_context() {
    use opencode_core::ModelSpec;
    use serde_json::{from_value, json, to_value};
    let legacy =
        json!({"id":"example","provider":"mock","context_window":400000,"max_output":128000});
    let spec: ModelSpec = from_value(legacy.clone()).unwrap();
    assert_eq!(spec.input_window(), 400_000);
    assert!(!to_value(&spec)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("max_input"));
    for (window, limit, effective) in [
        (400_000, 272_000, 272_000),
        (400_000, 390_000, 390_000),
        (400_000, 500_000, 400_000),
        (0, 4096, 4096),
        (1, 1, 1),
        (u32::MAX, u32::MAX, u32::MAX),
    ] {
        let mut row = legacy.clone();
        row["context_window"] = json!(window);
        row["max_input"] = json!(limit);
        let spec: ModelSpec = from_value(row).unwrap();
        assert_eq!(spec.input_window(), effective);
        assert_eq!(spec.context_window, window);
        assert_eq!(spec.max_output, 128_000);
        let saved = to_value(&spec).unwrap();
        assert_eq!(saved["max_input"], limit);
        assert_eq!(from_value::<ModelSpec>(saved).unwrap(), spec);
    }
    for bad in [
        json!(-1),
        json!(0),
        json!(4294967296_u64),
        json!("123"),
        json!(false),
    ] {
        let mut row = legacy.clone();
        row["max_input"] = bad;
        assert!(from_value::<ModelSpec>(row).is_err());
    }
}
