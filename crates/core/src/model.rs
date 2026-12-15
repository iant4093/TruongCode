//! Data-driven model-catalog types.
//!
//! These mirror the shape of `config/models.toml`; the loader lives in
//! `opencode-integrations` (T2.G1) and may wrap or extend these types.

use crate::provider::ReasoningEffort;
use serde::{Deserialize, Serialize};

/// Provider implementation kind for a `[[providers]]` catalog entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
}

/// One `[[providers]]` entry from `config/models.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub id: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key_env: String,
}

/// One `[[models]]` entry from `config/models.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    /// Matches [`ProviderSpec::id`].
    pub provider: String,
    pub context_window: u32,
    pub max_output: u32,
    #[serde(default)]
    pub supports_thinking: bool,
    #[serde(default)]
    pub supports_caching: bool,
    #[serde(default)]
    pub input_cost_per_mtok: f64,
    #[serde(default)]
    pub output_cost_per_mtok: f64,
}

/// Deserialized `config/models.toml` document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    #[serde(default)]
    pub providers: Vec<ProviderSpec>,
    #[serde(default)]
    pub models: Vec<ModelSpec>,
}

impl ModelSpec {
    /// Whether the desktop should offer reasoning variants for this model.
    ///
    /// Extended-thinking Anthropic models qualify via `supports_thinking`.
    /// Models served by the `meta` provider (Muse Ember) reason even though the
    /// catalog keeps `supports_thinking = false` for them, so they qualify by
    /// provider id as well. Everything else (e.g. `gpt-4.1`) is non-reasoning
    /// and only exposes the implicit `Default` variant.
    pub fn supports_reasoning_effort(&self) -> bool {
        self.supports_thinking || self.provider == "meta"
    }

    /// Selectable non-default reasoning efforts, weakest → strongest.
    ///
    /// Empty for non-reasoning models. `Default` (no explicit effort) is always
    /// implicit first and maps to `None`; the desktop DTO prepends it.
    pub fn reasoning_efforts(&self) -> Vec<ReasoningEffort> {
        if self.supports_reasoning_effort() {
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ]
        } else {
            Vec::new()
        }
    }
}

impl ModelCatalog {
    /// Look up a model by its stable id.
    pub fn model(&self, id: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|model| model.id == id)
    }

    /// Look up a provider by its stable id.
    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|provider| provider.id == id)
    }
}
