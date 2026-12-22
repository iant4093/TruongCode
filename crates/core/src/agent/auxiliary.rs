//! Usage for tool-less requests is separate from the visible transcript.
//! An existing step should never acquire a summary model's token counts.
use super::{compute_cost_usd, pricing, MessageStore};
use crate::{
    now_millis, AgentEvent, EventBus, ModelSpec, Provider, ServiceTier, StreamChunk, TokenUsage,
};
use uuid::Uuid;

/// What the provider was asked to produce alongside a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuxiliaryKind {
    /// A generated session name, including an explicit suggestion.
    Title,
    /// A history summary, including a prepared summary that was discarded.
    Compaction,
    /// A one-off side question. Its prompt and answer stay off the transcript.
    Aside,
    /// A check of progress toward a user-defined session goal.
    Goal,
}

/// One provider request, without chat contents or generated text.
#[derive(Clone, Debug, PartialEq)]
pub struct AuxiliaryUsage {
    /// Distinct billing record. Repeated writes must be idempotent.
    pub id: Uuid,
    /// Session that owned the request, even if it is no longer displayed.
    pub session_id: Uuid,
    /// Request purpose.
    pub kind: AuxiliaryKind,
    /// Model actually used, which may differ from the chat model.
    pub model_id: String,
    /// Last cumulative token counters reported by this request.
    pub usage: TokenUsage,
    /// Provider charge, or a catalog estimate if none was supplied.
    pub cost_usd: f64,
    /// End of the request as Unix epoch milliseconds.
    pub created_at: i64,
}

/// Owned by the stream consumer. Finalize once on every exit, including
/// timeouts, interrupted streams and discarded background summaries.
pub struct Meter<'a> {
    session_id: Uuid,
    kind: AuxiliaryKind,
    model: &'a ModelSpec,
    store: &'a dyn MessageStore,
    events: &'a EventBus,
    direct: bool,
    tokens: Option<TokenUsage>,
    charge: Option<f64>,
}

impl<'a> Meter<'a> {
    /// Start one standard-speed provider request. Dropping the meter
    /// records only reported counters or charges, including on cancellation.
    pub fn new(
        session_id: Uuid,
        kind: AuxiliaryKind,
        model: &'a ModelSpec,
        provider: &dyn Provider,
        store: &'a dyn MessageStore,
        events: &'a EventBus,
    ) -> Self {
        Self {
            session_id,
            kind,
            model,
            store,
            events,
            direct: provider.uses_direct_pricing(&model.provider),
            tokens: None,
            charge: None,
        }
    }

    /// Observe a cumulative usage or charge chunk. No text is retained.
    pub fn observe(&mut self, chunk: StreamChunk) {
        match chunk {
            StreamChunk::ProviderCharge { usd } if usd.is_finite() && usd >= 0.0 => {
                self.charge = Some(usd);
            }
            StreamChunk::Usage(tokens) => self.tokens = Some(tokens),
            _ => {}
        }
    }

    /// An input-size recovery is safe only before any billing event.
    pub(super) fn reported_usage(&self) -> bool {
        self.tokens.is_some() || self.charge.is_some()
    }
}

impl Drop for Meter<'_> {
    fn drop(&mut self) {
        if (self.tokens.is_none() && self.charge.is_none()) || std::thread::panicking() {
            return;
        }
        let usage = self.tokens.unwrap_or_default();
        let cost_usd = self.charge.unwrap_or_else(|| {
            // Auxiliary requests never use Fast mode.
            if self.direct {
                pricing::tier_cost_usd(self.model, &usage, ServiceTier::Standard)
            } else {
                compute_cost_usd(self.model, &usage)
            }
        });
        let record = AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: self.session_id,
            kind: self.kind,
            model_id: self.model.id.clone(),
            usage,
            cost_usd,
            created_at: now_millis(),
        };
        if self.store.record_auxiliary_usage(&record).is_err() {
            self.events.publish(AgentEvent::Error {
                session_id: Some(self.session_id),
                message:
                    "Could not save usage for an additional request. Recorded cost may be incomplete."
                        .into(),
                fatal: false,
            });
        }
    }
}
