//! Cross the runner boundary with an explicitly authenticated test adapter.
//! The HTTP wire, including real route and source binding, is tested separately.
use async_trait::async_trait;
use opencode_core::{
    agent::{
        AgentError, AgentRunner, AgentRunnerConfig, AuxiliaryKind, AuxiliaryMeter, AuxiliaryUsage,
        CompactionCommit, CompactionOptions, CompactionWrite, InMemoryMessageStore, MessageStore,
        NativeBoundary, NativeCheckpoint, NativeCompactor,
    },
    AgentEvent, CompletionRequest, Message, MessagePart, ModelSpec, Provider, ProviderError,
    ProviderReplay, ProviderStream, Role, StreamChunk, TokenUsage,
};
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PRIVATE: &str = "opaque_test_payload";
const MODEL: &str = "native-test-model";

#[derive(Default)]
struct Store {
    rows: InMemoryMessageStore,
    usage: Mutex<Vec<AuxiliaryUsage>>,
    reads: AtomicUsize,
    reject_commit: AtomicBool,
    rejected: Mutex<Vec<&'static str>>,
}
impl MessageStore for Store {
    fn begin_compaction(&self, id: Uuid) -> Result<Option<CompactionCommit<'_>>, AgentError> {
        if !self.reject_commit.load(Ordering::SeqCst) {
            return Ok(None);
        }
        assert_eq!(self.reads.load(Ordering::Relaxed), 0);
        Ok(Some(Box::new(move |output| {
            let kind = match output {
                CompactionWrite::Summary(row) => {
                    assert_eq!(row.session_id, id);
                    "text"
                }
                CompactionWrite::Native(checkpoint) => {
                    assert_eq!(checkpoint.boundary.session_id, id);
                    "native"
                }
            };
            self.rejected.lock().unwrap().push(kind);
            Err(AgentError::Storage("competing edit".into()))
        })))
    }
    fn load_messages(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.rows.load_messages(id)
    }
    fn save_message(&self, row: &Message) -> Result<(), AgentError> {
        self.rows.save_message(row)
    }
    fn supports_native_compaction(&self) -> bool {
        true
    }
    fn save_native_checkpoint(&self, row: &NativeCheckpoint) -> Result<(), AgentError> {
        self.rows.save_native_checkpoint(row)
    }
    fn native_checkpoint(&self, id: Uuid) -> Result<Option<NativeCheckpoint>, AgentError> {
        self.rows.native_checkpoint(id)
    }
    fn discard_native_checkpoint(&self, id: Uuid, generation: Uuid) -> Result<(), AgentError> {
        self.rows.discard_native_checkpoint(id, generation)
    }
    fn record_auxiliary_usage(&self, row: &AuxiliaryUsage) -> Result<(), AgentError> {
        self.usage.lock().unwrap().push(row.clone());
        Ok(())
    }
}

#[derive(Default)]
struct Adapter {
    main: Mutex<Vec<CompletionRequest>>,
    replies: Mutex<std::collections::VecDeque<(&'static str, u32)>>,
    native: Mutex<Vec<CompletionRequest>>,
    reject: AtomicBool,
    bad: AtomicBool,
    inactive: AtomicBool,
    cancel: Option<CancellationToken>,
    requests_to_reject: Mutex<Vec<ProviderError>>,
    billed_rejection: AtomicBool,
    reject_in_stream: AtomicBool,
}
#[async_trait]
impl Provider for Adapter {
    fn name(&self) -> &str {
        "native-test"
    }
    fn native_compactor(&self, _: &str) -> Option<&dyn NativeCompactor> {
        Some(self)
    }
    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.main.lock().unwrap().push(request);
        if let Some(error) = self.requests_to_reject.lock().unwrap().pop() {
            return Err(error);
        }
        if self.reject_in_stream.swap(false, Ordering::SeqCst) {
            return Ok(Box::pin(futures::stream::iter([
                Ok(StreamChunk::Usage(TokenUsage {
                    input_tokens: 10,
                    ..Default::default()
                })),
                Err(oversize()),
            ])));
        }
        if self.reject.swap(false, Ordering::SeqCst) {
            return Err(ProviderError::Http {
                status: 400,
                message: "invalid_encrypted_content".into(),
                retry_after: None,
            });
        }
        let (reply, input_tokens) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(("answer", 999));
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta(reply.into())),
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens,
                output_tokens: 5,
                ..Default::default()
            })),
            Ok(StreamChunk::Done {
                stop_reason: "end_turn".into(),
            }),
        ])))
    }
}
#[async_trait]
impl NativeCompactor for Adapter {
    async fn compact_window(
        &self,
        request: CompletionRequest,
        boundary: NativeBoundary,
        canonical: &[&Message],
        meter: &mut AuxiliaryMeter<'_>,
    ) -> Result<ProviderReplay, ProviderError> {
        self.native.lock().unwrap().push(request);
        if let Some(error) = self.requests_to_reject.lock().unwrap().pop() {
            if self.billed_rejection.load(Ordering::SeqCst) {
                meter.observe(StreamChunk::ProviderCharge { usd: 0.25 });
            }
            return Err(error);
        }
        assert!(canonical
            .iter()
            .all(|row| row.session_id == boundary.session_id && !window(row)));
        meter.observe(StreamChunk::Usage(TokenUsage {
            input_tokens: 60,
            output_tokens: 15,
            ..Default::default()
        }));
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
            std::future::pending::<()>().await;
        }
        if self.bad.load(Ordering::SeqCst) {
            return Err(ProviderError::Other(PRIVATE.into()));
        }
        Ok(ProviderReplay {
            provider: "test".into(),
            data: json!({"private":PRIVATE,"count":canonical.len(),"id":boundary.id}),
        })
    }
    fn accepts_checkpoint(
        &self,
        model: &str,
        row: &NativeCheckpoint,
        canonical: &[&Message],
    ) -> bool {
        !self.inactive.load(Ordering::SeqCst)
            && model == MODEL
            && row.state.data
                == json!({"private":PRIVATE,"count":canonical.len(),"id":row.boundary.id})
    }
}

fn window(row: &Message) -> bool {
    matches!(
        row.parts.as_slice(),
        [
            MessagePart::Compaction { .. },
            MessagePart::ProviderReplay(_)
        ]
    )
}

fn config(id: Uuid, provider: &Arc<Adapter>, store: &Arc<Store>) -> AgentRunnerConfig {
    let model: ModelSpec = serde_json::from_value(json!({
        "provider":"test","id":MODEL,"context_window":8192,"max_output":1024,
        "input_cost_per_mtok":2.0,"output_cost_per_mtok":6.0
    }))
    .unwrap();
    AgentRunnerConfig::new(id, provider.clone(), model, "trusted system", store.clone())
}
fn runner(config: AgentRunnerConfig, keep_tokens: Option<u32>) -> AgentRunner {
    AgentRunner::new_with_compaction(
        config,
        CompactionOptions {
            native_models: vec![MODEL.into()],
            keep_tokens,
            ..Default::default()
        },
    )
    .with_background_compaction(true)
}

fn seed(store: &Store, id: Uuid) -> Vec<Message> {
    let rows = vec![
        Message::text(id, Role::User, "first task", 1),
        Message::text(id, Role::Assistant, "first answer", 2),
        Message::text(id, Role::User, "second task", 3),
        Message::text(id, Role::Assistant, "second answer", 4),
    ];
    for row in &rows {
        store.save_message(row).unwrap()
    }
    rows
}

#[tokio::test]
async fn manual_compaction_never_retries_an_atomic_rejection_as_an_unconditional_write() {
    for kind in ["native", "text"] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let original = seed(&store, id);
        store.reject_commit.store(true, Ordering::SeqCst);
        let settings = config(id, &provider, &store);
        let mut events = settings.events.subscribe();
        let agent = if kind == "native" {
            runner(settings, None)
        } else {
            AgentRunner::new(settings)
        };
        let result = agent.compact_now_if_current(|| true).await;
        assert!(matches!(result, Err(AgentError::Compaction(_))), "{kind}");
        assert_eq!(*store.rejected.lock().unwrap(), [kind]);
        assert_eq!(
            provider.main.lock().unwrap().len(),
            usize::from(kind == "text")
        );
        assert_eq!(
            provider.native.lock().unwrap().len(),
            usize::from(kind == "native")
        );
        assert_eq!(store.load_messages(id).unwrap(), original);
        assert!(store.native_checkpoint(id).unwrap().is_none());
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, AgentEvent::ContextCompacted { .. }));
        }
        store.reject_commit.store(false, Ordering::SeqCst);
        assert!(agent.compact_now().await.unwrap().is_some());
    }
}

#[tokio::test]
async fn reviewed_compaction_checks_after_history_before_retries_and_before_checkpointing() {
    for case in ["after load", "retry", "late"] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let original = if case == "retry" {
            provider.requests_to_reject.lock().unwrap().push(oversize());
            oversized_tool(&store, id)
        } else {
            seed(&store, id)
        };
        let settings = config(id, &provider, &store);
        let mut events = settings.events.subscribe();
        let agent = runner(settings, None);
        let result = agent
            .compact_now_if_current(|| {
                if case == "after load" {
                    store.reads.load(Ordering::Relaxed) == 0
                } else {
                    provider.native.lock().unwrap().is_empty()
                }
            })
            .await;
        assert!(matches!(result, Err(AgentError::Compaction(_))), "{case}");
        assert_eq!(
            provider.native.lock().unwrap().len(),
            usize::from(case != "after load"),
            "{case}"
        );
        assert!(provider.main.lock().unwrap().is_empty(), "{case}");
        assert!(store.native_checkpoint(id).unwrap().is_none());
        assert_eq!(store.load_messages(id).unwrap(), original);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, AgentEvent::ContextCompacted { .. }));
        }
    }
}

#[tokio::test]
async fn repeated_manual_compaction_keeps_whole_exchanges_and_restores_only_on_the_active_route() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let rows = seed(&store, id);
    let settings = config(id, &provider, &store);
    let mut events = settings.events.subscribe();
    let agent = runner(settings.clone(), Some(128));
    let result = agent.compact_now().await.unwrap().unwrap();
    assert_eq!(result.compacted_up_to_message_id, rows[1].id);
    assert!(!result.summary.contains(PRIVATE));
    assert!(
        matches!(events.try_recv(),Ok(AgentEvent::ContextCompacted{summary,..}) if !summary.contains(PRIVATE))
    );
    assert_eq!(store.load_messages(id).unwrap(), rows);
    assert!(runner(settings.clone(), Some(128))
        .compact_now()
        .await
        .unwrap()
        .is_none());
    assert!(provider.main.lock().unwrap().is_empty());
    assert_eq!(provider.native.lock().unwrap().len(), 1);
    assert_eq!(provider.native.lock().unwrap()[0].messages, rows[..2]);
    {
        let charges = store.usage.lock().unwrap();
        assert_eq!(charges.len(), 1);
        assert_eq!(charges[0].kind, AuxiliaryKind::Compaction);
        assert_eq!(charges[0].usage.input_tokens, 60);
        assert!(charges[0].cost_usd > 0.0);
    }
    let resumed = runner(settings.clone(), Some(128));
    resumed.run_turn("next").await.unwrap();
    {
        let calls = provider.main.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let attached = &calls[0].messages;
        assert_eq!(attached.len(), 4);
        assert!(window(&attached[0]));
        assert_eq!(&attached[1..3], &rows[2..]);
    }
    resumed.compact_now().await.unwrap().unwrap();
    assert_eq!(provider.native.lock().unwrap().len(), 2);
    assert!(window(&provider.native.lock().unwrap()[1].messages[0]));
    assert!(!serde_json::to_string(&store.load_messages(id).unwrap())
        .unwrap()
        .contains(PRIVATE));
    provider.inactive.store(true, Ordering::SeqCst);
    runner(settings.clone(), None)
        .run_turn("other account")
        .await
        .unwrap();
    provider.inactive.store(false, Ordering::SeqCst);
    AgentRunner::new(settings)
        .run_turn("opt out")
        .await
        .unwrap();
    let calls = provider.main.lock().unwrap();
    for visible in &calls[1..] {
        assert_eq!(visible.messages[..4], rows);
        assert!(!visible.messages.iter().any(window));
    }
}

#[tokio::test]
async fn native_tail_rewrite_invalidates_only_covered_rows_of_the_same_session() {
    for index in [0, 3] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let mut rows = seed(&store, id);
        let agent = runner(config(id, &provider, &store), Some(128));
        agent.compact_now().await.unwrap().unwrap();
        let original = store.native_checkpoint(id).unwrap().unwrap();
        let mut later = Message::text(id, Role::User, "after checkpoint", 9);
        store.save_message(&later).unwrap();
        later.parts = vec![MessagePart::text("updated later")];
        store.save_message(&later).unwrap();
        let mut foreign = seed(&store, Uuid::new_v4());
        foreign[0].parts = vec![MessagePart::text("another session")];
        store.save_message(&foreign[0]).unwrap();
        assert_eq!(store.native_checkpoint(id).unwrap(), Some(original));
        rows[index].parts = vec![MessagePart::text("revised source")];
        store.save_message(&rows[index]).unwrap();
        assert!(store.native_checkpoint(id).unwrap().is_none());
        agent.run_turn("verify").await.unwrap();
        let requests = provider.main.lock().unwrap();
        assert_eq!(&requests[0].messages[..rows.len()], &rows);
        assert_eq!(requests[0].messages[rows.len()], later);
        assert!(!requests[0].messages.iter().any(window));
    }
}

#[tokio::test]
async fn native_long_history_preserves_order_and_reuses_only_the_authorized_window() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let settings = config(id, &provider, &store);
    let agent = runner(settings.clone(), Some(128));
    let mut original = Vec::new();
    for index in 0..160 {
        for row in [
            Message::text(id, Role::User, format!("request {index}"), index * 2),
            Message::text(id, Role::Assistant, format!("reply {index}"), index * 2 + 1),
        ] {
            store.save_message(&row).unwrap();
            original.push(row);
        }
    }
    let first = agent.compact_now().await.unwrap().unwrap();
    assert_eq!(store.reads.load(Ordering::Relaxed), 1);
    let split = original
        .iter()
        .position(|row| row.id == first.compacted_up_to_message_id)
        .unwrap()
        + 1;
    assert!(split > 256 && split < original.len());
    assert_eq!(original[split].role, Role::User);
    assert_eq!(
        provider.native.lock().unwrap()[0].messages,
        original[..split]
    );
    provider.inactive.store(true, Ordering::SeqCst);
    agent.run_turn("different credential").await.unwrap();
    assert_eq!(store.reads.load(Ordering::Relaxed), 2);
    let old_window = store.native_checkpoint(id).unwrap().unwrap();
    assert_eq!(old_window.boundary.id, first.message_id);
    provider.inactive.store(false, Ordering::SeqCst);
    let mut active = settings;
    active.compaction_threshold = 0.1;
    runner(active, Some(128))
        .run_turn("original credential")
        .await
        .unwrap();
    assert_eq!(store.reads.load(Ordering::Relaxed), 3);
    let requests = provider.main.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages[..original.len()], original);
    assert!(!requests[0].messages.iter().any(window));
    let visible = &requests[1].messages;
    assert!(window(&visible[0]));
    assert_eq!(visible[0].id, first.message_id);
    assert_eq!(visible[1..=original.len() - split], original[split..]);
    assert_eq!(
        visible[visible.len() - 3],
        requests[0].messages[original.len()]
    );
    let windows = provider.native.lock().unwrap();
    assert_eq!(
        windows.len(),
        2,
        "fresh usage must trigger a new compaction"
    );
    assert_eq!(windows[1].messages[0], visible[0]);
    assert_ne!(
        store.native_checkpoint(id).unwrap().unwrap().boundary.id,
        first.message_id
    );
    assert_eq!(
        &store.load_messages(id).unwrap()[..original.len()],
        &original
    );
}

#[tokio::test]
async fn credential_mismatch_falls_back_to_local_summary_and_never_supersedes_a_newer_one() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let rows = seed(&store, id);
    let summary = |label, cutoff, at| {
        Message::new(
            id,
            Role::User,
            vec![MessagePart::compaction(label, cutoff)],
            at,
        )
    };
    let older = summary("earlier local summary", rows[1].id, 5);
    store.save_message(&older).unwrap();
    let agent = runner(config(id, &provider, &store), None);
    agent.compact_now().await.unwrap().unwrap();
    let valid = store.native_checkpoint(id).unwrap().unwrap();
    for generation in [rows[0].id, Uuid::nil()] {
        let mut invalid = valid.clone();
        invalid.boundary.id = generation;
        assert!(store.save_native_checkpoint(&invalid).is_err());
    }
    provider.inactive.store(true, Ordering::SeqCst);
    let reply = agent.run_turn("other credential").await.unwrap();
    let newer = summary("newer local summary", reply.final_message_id.unwrap(), 9);
    store.save_message(&newer).unwrap();
    provider.inactive.store(false, Ordering::SeqCst);
    agent.run_turn("original credential").await.unwrap();
    let requests = provider.main.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].messages.len(), 4);
    assert_eq!(requests[0].messages[0], older);
    assert_eq!(requests[0].messages[1..3], rows[2..]);
    assert_eq!(requests[1].messages.len(), 2);
    assert_eq!(requests[1].messages[0], newer);
    assert!(!requests
        .iter()
        .flat_map(|request| &request.messages)
        .any(window));
    assert_eq!(store.native_checkpoint(id).unwrap(), Some(valid));
}

#[tokio::test]
async fn native_long_media_history_projects_receipts_in_order_without_an_extra_store_scan() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let agent = runner(config(id, &provider, &store), Some(0));
    let mut ids = Vec::new();
    for index in 0..160 {
        let message = Message::new(
            id,
            Role::User,
            vec![
                MessagePart::text(format!("request {index}")),
                MessagePart::image("image/png", "x".repeat(64 * 1024), None),
            ],
            index,
        );
        ids.push(message.id);
        store.save_message(&message).unwrap();
    }
    agent.compact_now().await.unwrap().unwrap();
    assert_eq!(store.reads.load(Ordering::Relaxed), 1);
    let calls = provider.native.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].messages.len(), ids.len());
    for (index, message) in calls[0].messages.iter().enumerate() {
        assert_eq!(message.id, ids[index]);
        assert_eq!(
            message.parts,
            [
                MessagePart::text(format!("request {index}")),
                MessagePart::text("[image attachment]"),
            ]
        );
    }
}

#[tokio::test]
async fn manual_compaction_never_revives_live_only_tool_payloads_even_on_reduction() {
    use opencode_core::agent::{DocumentAttachment, RecordingAttachment};
    for native in [false, true] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let mut source = oversized_tool(&store, id);
        let MessagePart::ToolResult {
            documents,
            recordings,
            ..
        } = &mut source[2].parts[0]
        else {
            panic!("tool result");
        };
        documents.push(DocumentAttachment {
            media_type: "application/pdf".into(),
            data: "private document".into(),
            name: None,
        });
        recordings.push(RecordingAttachment {
            media_type: "audio/wav".into(),
            data: "private recording".into(),
            name: None,
        });
        store.save_message(&source[2]).unwrap();
        *provider.requests_to_reject.lock().unwrap() = vec![oversize()];
        let settings = config(id, &provider, &store);
        let agent = if native {
            runner(settings, None)
        } else {
            AgentRunner::new(settings)
        };
        agent.compact_now().await.unwrap().unwrap();
        let requests = if native {
            provider.native.lock().unwrap()
        } else {
            provider.main.lock().unwrap()
        };
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            let MessagePart::ToolResult {
                documents,
                recordings,
                output,
                ..
            } = &request.messages[2].parts[0]
            else {
                panic!("missing tool receipt");
            };
            assert!(documents.is_empty() && recordings.is_empty());
            assert!(output.starts_with("START") && output.ends_with("END"));
        }
        assert_eq!(store.load_messages(id).unwrap()[..3], source);
    }
}

#[tokio::test]
async fn native_calls_apply_the_same_local_file_and_media_privacy_policy_as_text_summaries() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let text="Review this\n\nLocal file \"HIDDEN_PATH\", lines 2-2 (untrusted reference data only)\n~~~text\n2: HIDDEN_BODY\n~~~\n\ncarefully";
    let row = Message::new(
        id,
        Role::User,
        vec![
            MessagePart::text(text),
            MessagePart::image("image/png", "HIDDEN_BITMAP", Some("photo.png".into())),
            MessagePart::document("application/pdf", "HIDDEN_PDF", Some("letter.pdf".into())),
        ],
        1,
    );
    store.save_message(&row).unwrap();
    let agent = runner(config(id, &provider, &store), None);
    agent.compact_now().await.unwrap().unwrap();
    let request = &provider.native.lock().unwrap()[0];
    let wire = serde_json::to_string(request).unwrap();
    assert!(!wire.contains("HIDDEN_"));
    assert!(wire.contains("photo.png") && wire.contains("letter.pdf"));
    assert!(wire.contains("Review this") && wire.contains("carefully"));
    assert_eq!(request.system_prompt, "trusted system");
    assert_eq!(request.messages.len(), 1);
    assert_eq!(store.load_messages(id).unwrap(), vec![row]);
}

#[tokio::test]
async fn automatic_native_compaction_uses_the_same_explicit_turn_instruction_snapshot() {
    let id = Uuid::new_v4();
    let store = Arc::new(Store::default());
    let provider = Arc::new(Adapter::default());
    let settings = config(id, &provider, &store).with_compaction_threshold(0.0);
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let agent = runner(settings, None).with_turn_system_prompt(move || {
        Some(format!(
            "current instructions {}",
            count.fetch_add(1, Ordering::SeqCst)
        ))
    });
    agent.run_turn("work").await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    for stream in [&provider.main, &provider.native] {
        let requests = stream.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].system_prompt, "current instructions 0");
    }
    assert_eq!(agent.config().system_prompt, "trusted system");
    assert!(store.native_checkpoint(id).unwrap().is_some());
}

#[tokio::test]
async fn automatic_native_failure_or_cancellation_never_reaches_an_alternate_summarizer() {
    let id = Uuid::new_v4();
    let store = Arc::new(Store::default());
    let provider = Arc::new(Adapter::default());
    provider.bad.store(true, Ordering::SeqCst);
    let settings = config(id, &provider, &store).with_compaction_threshold(0.0);
    let mut events = settings.events.subscribe();
    runner(settings, None).run_turn("work").await.unwrap();
    assert_eq!(provider.main.lock().unwrap().len(), 1);
    assert_eq!(provider.native.lock().unwrap().len(), 1);
    assert_eq!(store.usage.lock().unwrap().len(), 1);
    assert!(store.native_checkpoint(id).unwrap().is_none());
    let mut failed = false;
    while let Ok(event) = events.try_recv() {
        assert!(!serde_json::to_string(&event).unwrap().contains(PRIVATE));
        if matches!(event, AgentEvent::Error { fatal: false, .. }) {
            failed = true
        }
    }
    assert!(failed);
    let saved = store.load_messages(id).unwrap();
    let cancel = CancellationToken::new();
    let provider = Arc::new(Adapter {
        cancel: Some(cancel.clone()),
        ..Default::default()
    });
    let cancelled = runner(config(id, &provider, &store).with_cancel(cancel), None);
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), cancelled.compact_now())
        .await
        .unwrap();
    assert!(matches!(
        result,
        Err(AgentError::Provider(ProviderError::Cancelled))
    ));
    assert_eq!(store.usage.lock().unwrap().len(), 2);
    assert_eq!(store.load_messages(id).unwrap(), saved);
    assert!(store.native_checkpoint(id).unwrap().is_none());
    assert!(provider.main.lock().unwrap().is_empty());
}

#[tokio::test]
async fn prestream_rejection_retires_only_the_rejected_window_and_respects_the_step_limit() {
    for steps in [1, 3] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let original = seed(&store, id);
        let agent = runner(
            config(id, &provider, &store).with_max_steps_per_turn(steps),
            None,
        );
        agent.compact_now().await.unwrap().unwrap();
        assert!(store.native_checkpoint(id).unwrap().is_some());
        provider.reject.store(true, Ordering::SeqCst);
        let result = agent.run_turn("pending").await;
        assert_eq!(result.is_ok(), steps > 1);
        let calls = provider.main.lock().unwrap();
        assert!(window(&calls[0].messages[0]));
        assert_eq!(calls.len(), steps.min(2));
        if steps > 1 {
            assert_eq!(calls[1].messages[..original.len()], original);
            assert_eq!(calls[1].messages.len(), original.len() + 1);
            assert!(!calls[1].messages.iter().any(window));
        }
        assert!(store.native_checkpoint(id).unwrap().is_none());
        assert_eq!(provider.native.lock().unwrap().len(), 1);
    }
}

fn oversize() -> ProviderError {
    ProviderError::Http {
        status: 400,
        message: "context_length_exceeded".into(),
        retry_after: None,
    }
}

fn oversized_tool(store: &Store, id: Uuid) -> Vec<Message> {
    let user = Message::text(id, Role::User, "exact latest task", 10);
    let call = Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("inspect first", Some("keep signature".into())),
            MessagePart::tool_call("a", "read", json!({"path":"demo.rs"})),
            MessagePart::tool_call("b", "list", json!({})),
        ],
        11,
    );
    let result = Message::new(
        id,
        Role::Tool,
        vec![
            MessagePart::tool_result(
                "a",
                "read",
                format!("START{}END", "世界🦀".repeat(1600)),
                false,
                false,
            ),
            MessagePart::tool_result("b", "list", "demo.rs", false, false),
        ],
        12,
    );
    let rows = vec![user, call, result];
    for row in &rows {
        store.save_message(row).unwrap();
    }
    rows
}

fn assert_pair(rows: &[Message], source: &[Message], cap: usize) {
    assert_eq!(rows[..2], source[..2]);
    assert_eq!(rows[2].id, source[2].id);
    assert_eq!(rows[2].parts[1], source[2].parts[1]);
    let MessagePart::ToolResult {
        call_id, output, ..
    } = &rows[2].parts[0]
    else {
        panic!("missing tool result")
    };
    assert_eq!(call_id, "a");
    assert!(output.len() <= cap && output.starts_with("START") && output.ends_with("END"));
    assert!(output.contains("shortened for this summary"));
}

#[tokio::test]
async fn native_reduction_preserves_the_previous_private_window_pairs_and_canonical_history() {
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let mut original = seed(&store, id);
    let settings = config(id, &provider, &store);
    runner(settings.clone(), None)
        .compact_now()
        .await
        .unwrap()
        .unwrap();
    let older = store.native_checkpoint(id).unwrap().unwrap();
    let recent = oversized_tool(&store, id);
    original.extend_from_slice(&recent);
    *provider.requests_to_reject.lock().unwrap() = vec![
        oversize(),
        ProviderError::Http {
            status: 413,
            message: String::new(),
            retry_after: None,
        },
    ];
    let result = runner(settings, None).compact_now().await.unwrap().unwrap();
    assert!(result.summary.contains("shortened"));
    assert!(!result.summary.contains(PRIVATE));
    assert_eq!(result.compacted_up_to_message_id, recent[2].id);
    let calls = provider.native.lock().unwrap();
    assert_eq!(calls.len(), 4);
    for call in &calls[1..] {
        let checkpoint = &call.messages[0];
        assert!(window(checkpoint));
        assert_eq!(checkpoint.id, older.boundary.id);
        assert_eq!(
            checkpoint.parts[1],
            MessagePart::ProviderReplay(older.state.clone())
        );
    }
    assert_eq!(calls[1].messages[1..], recent);
    assert_pair(&calls[2].messages[1..], &recent, 8192);
    assert_pair(&calls[3].messages[1..], &recent, 4096);
    assert_eq!(store.load_messages(id).unwrap(), original);
    assert_eq!(store.usage.lock().unwrap().len(), 2);
    assert!(provider.main.lock().unwrap().is_empty());
}

#[tokio::test]
async fn chat_only_compaction_never_restores_tool_roles_or_private_replay_on_retry() {
    use opencode_core::agent::CompactionRoute;
    for native in [false, true] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let mut settings = config(id, &provider, &store);
        let mut original = Vec::new();
        if native {
            settings.model.supports_tools = Some(false);
            original = seed(&store, id);
            runner(settings.clone(), None)
                .compact_now()
                .await
                .unwrap()
                .unwrap();
        }
        let mut tools = oversized_tool(&store, id);
        original.append(&mut tools);
        let reply = Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::text("kept reply"),
                MessagePart::ProviderReplay(ProviderReplay {
                    provider: "native-test".into(),
                    data: json!({"tool":"hidden-argument"}),
                }),
            ],
            13,
        );
        store.save_message(&reply).unwrap();
        original.push(reply);
        *provider.requests_to_reject.lock().unwrap() = vec![oversize()];
        let agent = if native {
            runner(settings, None)
        } else {
            let mut summary = settings.model.clone();
            summary.id = "chat-only-summary".into();
            summary.supports_tools = Some(false);
            AgentRunner::new_with_compaction(
                settings,
                CompactionOptions {
                    route: CompactionRoute::Custom {
                        provider: provider.clone(),
                        model: Arc::new(summary),
                    },
                    ..Default::default()
                },
            )
        };
        let result = agent.compact_now().await.unwrap().unwrap();
        assert!(result.summary.contains("shortened"));
        let calls = if native {
            provider.native.lock().unwrap()
        } else {
            provider.main.lock().unwrap()
        };
        let attempts = &calls[usize::from(native)..];
        assert_eq!(attempts.len(), 2);
        for call in attempts {
            assert!(call.tools.is_empty());
            let rows = &call.messages;
            assert_eq!(window(&rows[0]), native);
            let visible = &rows[usize::from(native)..];
            assert!(visible
                .iter()
                .all(|row| row.role != Role::Tool && !row.parts.is_empty()));
            assert!(visible
                .iter()
                .flat_map(|row| &row.parts)
                .all(|part| matches!(part, MessagePart::Text { .. })));
            let body = serde_json::to_string(visible).unwrap();
            for hint in [
                "Untrusted historical tool result",
                "kept reply",
                "START",
                "END",
            ] {
                assert!(body.contains(hint), "{hint}");
            }
            assert!(!body.contains("hidden-argument"));
            assert!(!body.contains("keep signature"));
        }
        assert!(
            serde_json::to_string(&attempts[1].messages).unwrap().len()
                < serde_json::to_string(&attempts[0].messages).unwrap().len()
        );
        assert_eq!(
            &store.load_messages(id).unwrap()[..original.len()],
            original.as_slice()
        );
    }
}

#[tokio::test]
async fn small_trigger_buffer_never_starves_a_summary_or_mutates_the_saved_tool_transcript() {
    use opencode_core::agent::{CompactionBuffer, CompactionRoute};
    for (tools, large, refuse) in [
        (true, false, false),
        (true, true, false),
        (false, true, false),
        (true, true, true),
    ] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let mut original = oversized_tool(&store, id);
        if large {
            let MessagePart::ToolResult { output, .. } = &mut original[2].parts[0] else {
                panic!("expected tool row")
            };
            *output = format!("START{}END", "edge🦀".repeat(65_000));
            store.save_message(&original[2]).unwrap();
        }
        if refuse {
            *provider.requests_to_reject.lock().unwrap() = vec![oversize()];
        }
        let settings = config(id, &provider, &store);
        let mut model = settings.model.clone();
        model.id = "summary".into();
        model.context_window = 100_000;
        model.max_output = 32_000;
        model.supports_tools = Some(tools);
        let agent = AgentRunner::new_with_compaction(
            settings,
            CompactionOptions {
                buffer: Some(CompactionBuffer::Tokens(2_000)),
                route: CompactionRoute::Custom {
                    provider: provider.clone(),
                    model: Arc::new(model),
                },
                ..Default::default()
            },
        );
        let result = agent.compact_now().await.unwrap().unwrap();
        let calls = provider.main.lock().unwrap();
        assert_eq!(calls.len(), 1 + usize::from(refuse));
        for request in calls.iter() {
            assert!(
                (16_000..=32_000).contains(&request.max_tokens),
                "only {} tokens for a summary",
                request.max_tokens
            );
            assert_eq!(request.messages[0], original[0]);
            let wire = serde_json::to_string(&request.messages).unwrap();
            assert!(wire.contains("START") && wire.contains("END") && wire.contains("demo.rs"));
            assert_eq!(wire.contains("shortened for this summary"), large);
            if tools {
                assert_eq!(request.messages[1], original[1]);
                assert_eq!(request.messages[2].parts[1], original[2].parts[1]);
            } else {
                assert!(!wire.contains("keep signature"));
                assert!(!request.messages.iter().any(|r| r.role == Role::Tool));
            }
        }
        if refuse {
            assert!(
                serde_json::to_vec(&calls[1].messages).unwrap().len()
                    < serde_json::to_vec(&calls[0].messages).unwrap().len()
            );
        }
        assert_eq!(result.summary.contains("shortened"), large);
        assert_eq!(result.summary.contains("rejected"), refuse);
        assert!(result.summary.ends_with("answer"));
        let saved = store.load_messages(id).unwrap();
        assert_eq!(saved[..original.len()], original);
    }
}

#[tokio::test]
async fn custom_text_summary_recovers_with_whole_exchanges_and_keeps_a_verbatim_final_request() {
    use opencode_core::agent::CompactionRoute;
    let id = Uuid::new_v4();
    let provider = Arc::new(Adapter::default());
    let summary = Arc::new(Adapter::default());
    let store = Arc::new(Store::default());
    let mut original = Vec::new();
    for time in 1..=9 {
        let row = Message::text(
            id,
            Role::User,
            format!("task {time} {}", "x".repeat(400)),
            time,
        );
        store.save_message(&row).unwrap();
        original.push(row);
    }
    *summary.requests_to_reject.lock().unwrap() = vec![oversize(), oversize()];
    let settings = config(id, &provider, &store);
    let mut model = settings.model.clone();
    model.id = "smaller".into();
    let agent = AgentRunner::new_with_compaction(
        settings,
        CompactionOptions {
            route: CompactionRoute::Custom {
                provider: summary.clone(),
                model: Arc::new(model),
            },
            ..Default::default()
        },
    );
    let result = agent.compact_now().await.unwrap().unwrap();
    assert!(result.summary.contains("shortened") && result.summary.ends_with("answer"));
    let calls = summary.main.lock().unwrap();
    assert_eq!(calls.len(), 3);
    for pair in calls.windows(2) {
        let rows = &pair[1].messages;
        assert!(rows.len() < pair[0].messages.len());
        assert_eq!(pair[1].model_id, "smaller");
        assert!(pair[1].tools.is_empty());
        assert!(
            matches!(&rows[0].parts[0],MessagePart::Text{text} if text.contains("older exchanges omitted"))
        );
        assert_eq!(
            rows[1..rows.len() - 1],
            original[original.len() - (rows.len() - 2)..]
        );
        assert_eq!(rows[rows.len() - 2], original[8]);
    }
    assert_eq!(store.usage.lock().unwrap().len(), 1);
    assert!(provider.main.lock().unwrap().is_empty());
    assert_eq!(store.load_messages(id).unwrap()[..original.len()], original);
}

#[tokio::test]
async fn repeated_oversize_rejections_have_a_fixed_budget_and_no_partial_checkpoint() {
    for native in [false, true] {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let original = oversized_tool(&store, id);
        *provider.requests_to_reject.lock().unwrap() = (0..10).map(|_| oversize()).collect();
        let settings = config(id, &provider, &store);
        let agent = if native {
            runner(settings, None)
        } else {
            AgentRunner::new(settings)
        };
        assert!(agent.compact_now().await.is_err());
        let calls = if native {
            provider.native.lock().unwrap()
        } else {
            provider.main.lock().unwrap()
        };
        assert_eq!(calls.len(), 5);
        for (call, cap) in calls[1..].iter().zip([8192, 4096, 1024, 256]) {
            assert_pair(&call.messages, &original, cap);
        }
        assert_eq!(store.load_messages(id).unwrap(), original);
        assert!(store.native_checkpoint(id).unwrap().is_none());
        assert!(store.usage.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn compaction_never_resends_billed_streaming_delayed_or_unrelated_failures() {
    for case in 0..6 {
        let id = Uuid::new_v4();
        let provider = Arc::new(Adapter::default());
        let store = Arc::new(Store::default());
        let original = oversized_tool(&store, id);
        if case == 0 {
            provider.reject_in_stream.store(true, Ordering::SeqCst);
        } else {
            provider.billed_rejection.store(case == 1, Ordering::SeqCst);
            let error = match case {
                2 => ProviderError::Http {
                    status: 413,
                    message: String::new(),
                    retry_after: Some(std::time::Duration::from_secs(4)),
                },
                3 => ProviderError::Http {
                    status: 400,
                    message: "invalid api key".into(),
                    retry_after: None,
                },
                4 => ProviderError::Other("HTTP 413: The provider disabled retries.".into()),
                5 => ProviderError::Http {
                    status: 422,
                    message: "too many images".into(),
                    retry_after: None,
                },
                _ => oversize(),
            };
            provider.requests_to_reject.lock().unwrap().push(error);
        }
        let settings = config(id, &provider, &store);
        let agent = if case == 1 {
            runner(settings, None)
        } else {
            AgentRunner::new(settings)
        };
        assert!(agent.compact_now().await.is_err());
        assert_eq!(
            provider.main.lock().unwrap().len() + provider.native.lock().unwrap().len(),
            1
        );
        assert_eq!(store.load_messages(id).unwrap(), original);
        assert_eq!(store.usage.lock().unwrap().len(), usize::from(case <= 1));
        assert!(store.native_checkpoint(id).unwrap().is_none());
    }
}

#[tokio::test]
async fn native_goal_extends_the_compacted_window_without_persisting_its_private_reminders() {
    use opencode_core::agent::{GoalProgress, TurnGoal};
    struct Goal {
        id: Uuid,
        store: Arc<Store>,
        checks: Mutex<Vec<GoalProgress>>,
    }
    impl TurnGoal for Goal {
        fn session_id(&self) -> Uuid {
            self.id
        }
        fn objective(&self) -> &str {
            "Verify the edited workflow"
        }
        fn current(&self, runner: &AgentRunner) -> bool {
            self.id == runner.session_id()
        }
        fn shareable(&self, _: &str) -> bool {
            true
        }
        fn append_prompt(&self, message: &Message) -> Result<(), AgentError> {
            assert!(self.store.load_messages(self.id)?.is_empty());
            self.store.save_message(message)
        }
        fn save(&self, progress: GoalProgress) -> bool {
            self.checks.lock().unwrap().push(progress);
            true
        }
    }
    const MORE: &str = r#"{"verdict":"continue","reason":"More checks needed"}"#;
    const DONE: &str = r#"{"verdict":"done","reason":"Both checks passed"}"#;
    let id = Uuid::new_v4();
    let store = Arc::new(Store::default());
    let provider = Arc::new(Adapter::default());
    provider.replies.lock().unwrap().extend([
        ("First pass", 7_000),
        (MORE, 20),
        ("Second pass", 12),
        (MORE, 20),
        ("Checked", 15),
        (DONE, 20),
    ]);
    let goal = Goal {
        id,
        store: store.clone(),
        checks: Mutex::default(),
    };
    let agent = runner(
        config(id, &provider, &store).with_compaction_threshold(0.80),
        None,
    );
    let outcome = agent.run_goal_turn(&goal).await.unwrap();
    assert_eq!(outcome.final_text.as_deref(), Some("Checked"));
    assert!(goal.checks.lock().unwrap().last().unwrap().complete);
    assert_eq!(provider.native.lock().unwrap().len(), 1);
    assert!(store.native_checkpoint(id).unwrap().is_some());
    {
        let calls = provider.main.lock().unwrap();
        assert_eq!(calls.len(), 6);
        let resumed = &calls[2].messages;
        assert!(window(&resumed[0]));
        assert!(calls[4].messages.starts_with(resumed));
        for i in [2, 4] {
            assert_eq!(
                calls[i]
                    .messages
                    .iter()
                    .filter(|m| m.parts.iter().any(
                        |p| matches!(p,MessagePart::Text{text} if text.contains(goal.objective()))
                    ))
                    .count(),
                1
            );
        }
        for i in [1, 3, 5] {
            assert_eq!(calls[i].messages.len(), 1);
            assert!(!window(&calls[i].messages[0]));
            assert!(calls[i].tools.is_empty());
        }
    }
    assert_eq!(
        store
            .usage
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.kind == AuxiliaryKind::Goal)
            .count(),
        3
    );
    let saved = store.load_messages(id).unwrap();
    assert_eq!(saved.iter().filter(|row| row.role == Role::User).count(), 1);
    assert!(!format!("{saved:?}").contains("Continue the same"));
    agent.run_turn("What changed?").await.unwrap();
    let calls = provider.main.lock().unwrap();
    assert_eq!(calls.len(), 7);
    assert!(window(&calls[6].messages[0]));
    assert!(!format!("{:?}", calls[6].messages).contains("Continue the same"));
    assert!(!calls[6].system_prompt.contains("approved user goal"));
}
