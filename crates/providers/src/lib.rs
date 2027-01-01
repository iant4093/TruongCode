//! Streaming model provider adapters for `opencode-rs`.
//!
//! Phase 0 freezes the [`opencode_core::provider::Provider`] contract only.
//! Implementations arrive in Phase 1 Wave 1:
//!
//! * `anthropic` — T1.A1, `AnthropicProvider`
//! * `openai_compat` — T1.A2, `OpenAiCompatProvider`

pub mod anthropic;
mod api_path;
mod context_window;
mod fast;
pub mod openai_compat;
mod pdf;
mod response_error;
mod stream_limits;
mod timeout;
mod tool_documents;
mod tool_ids;
mod tool_updates;

pub use fast::supports_fast_mode;
pub use openai_compat::supports_native_compaction;
pub use timeout::ProviderTimeouts;

use opencode_core::agent::provider_interruption as interruption;

/// Derive separate keys for each protocol, catalog entry, endpoint and model.
/// The key stays in memory. Only content-bound authentication tags are saved.
fn replay_key(
    domain: &'static str,
    provider: &str,
    endpoint: &str,
    model: &str,
    credential: &str,
) -> [u8; 32] {
    let key = blake3::derive_key(domain, credential.as_bytes());
    let mut hasher = blake3::Hasher::new_keyed(&key);
    for value in [provider, endpoint, model] {
        hasher.update(&(value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    }
    hasher.finalize().into()
}
