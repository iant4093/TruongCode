//! Cross the runner boundary with an explicitly authenticated test adapter.
//! The HTTP wire, including real route and source binding, is tested separately.
use async_trait::async_trait;
use opencode_core::{
    agent::{
        AgentError, AgentRunner, AgentRunnerConfig, AuxiliaryKind, AuxiliaryMeter, AuxiliaryUsage,
        CompactionOptions, InMemoryMessageStore, MessageStore, NativeBoundary, NativeCheckpoint,
        NativeCompactor,
    },
    AgentEvent, CompletionRequest, Message, MessagePart, ModelSpec, Provider, ProviderError,
    ProviderReplay, ProviderStream, Role, StreamChunk, TokenUsage,
};
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, Ordering},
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
}
impl MessageStore for Store {
    fn load_messages(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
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
    native: Mutex<Vec<CompletionRequest>>,
    reject: AtomicBool,
    bad: AtomicBool,
    inactive: AtomicBool,
    cancel: Option<CancellationToken>,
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
        if self.reject.swap(false, Ordering::SeqCst) {
            return Err(ProviderError::Http {
                status: 400,
                message: "invalid_encrypted_content".into(),
                retry_after: None,
            });
        }
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta("answer".into())),
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 999,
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
