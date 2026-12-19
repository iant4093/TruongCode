//! Streaming model provider adapters for `opencode-rs`.
//!
//! Phase 0 freezes the [`opencode_core::provider::Provider`] contract only.
//! Implementations arrive in Phase 1 Wave 1:
//!
//! * `anthropic` — T1.A1, `AnthropicProvider`
//! * `openai_compat` — T1.A2, `OpenAiCompatProvider`

pub mod anthropic;
mod fast;
pub mod openai_compat;
mod timeout;

pub use fast::supports_fast_mode;
pub use timeout::ProviderTimeouts;

use opencode_core::agent::provider_interruption as interruption;
