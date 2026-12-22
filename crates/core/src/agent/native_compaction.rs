//! A compacted input window is a route-specific cache of existing messages.
//! Keep it outside the transcript. Switching credentials or models, branching,
//! editing and losing a cache entry must all preserve the full conversation.

use super::AuxiliaryMeter;
use crate::{CompletionRequest, Message, ProviderError, ProviderReplay};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Bound the entire serialized checkpoint, including any retained input.
pub const MAX_CHECKPOINT_BYTES: usize = 8 * 1024 * 1024;

/// Position of the private replacement window in the canonical history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeBoundary {
    /// Identity of the replacement. This is never a transcript message ID.
    pub id: Uuid,
    /// Owning conversation. Checkpoints do not travel with forks.
    pub session_id: Uuid,
    /// Last canonical message replaced by the compacted window.
    pub cutoff: Uuid,
    /// Last canonical row at compaction time, including any retained tail.
    pub tail: Uuid,
    /// Creation time in Unix milliseconds.
    pub created_at: i64,
}

/// Only the originating adapter can authenticate and interpret the state.
/// Neither this record nor its contents belong in an event or export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeCheckpoint {
    /// The original session, covered prefix and retained tail.
    pub boundary: NativeBoundary,
    /// Private provider state. May include verbatim input items.
    pub state: ProviderReplay,
}

impl NativeCheckpoint {
    /// Bound storage before serializing or writing a checkpoint. A limiting
    /// writer avoids allocating a second unbounded copy of a provider reply.
    pub fn bounded_json(&self) -> Option<Vec<u8>> {
        #[derive(Default)]
        struct Bounded(Vec<u8>);
        impl std::io::Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > MAX_CHECKPOINT_BYTES.saturating_sub(self.0.len()) {
                    return Err(std::io::Error::other("checkpoint too large"));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut output = Bounded::default();
        serde_json::to_writer(&mut output, self).ok()?;
        Some(output.0)
    }
}

/// Optional capability of a verified foreground provider. Only the session
/// adapter may receive a compact request. There is no cross-provider fallback
/// or retry after a billable compaction attempt.
#[async_trait]
pub trait NativeCompactor: Send + Sync {
    /// Submit the privacy-filtered prefix of the visible conversation. Use
    /// canonical history *only* for local validation, never for transmission.
    /// Report any known usage even if the returned window is unusable.
    async fn compact_window(
        &self,
        request: CompletionRequest,
        boundary: NativeBoundary,
        canonical: &[&Message],
        meter: &mut AuxiliaryMeter<'_>,
    ) -> Result<ProviderReplay, ProviderError>;

    /// Validate a checkpoint against this route and the canonical rows through
    /// its saved tail. A failure must fall back to the ordinary transcript.
    fn accepts_checkpoint(
        &self,
        model: &str,
        checkpoint: &NativeCheckpoint,
        canonical: &[&Message],
    ) -> bool;
}
