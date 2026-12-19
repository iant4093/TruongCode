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
    /// Explicit selectable levels for this route. An empty list means the
    /// provider chooses. Absence preserves the legacy catalog defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<ReasoningEffort>>,
    /// Retained for historical lookup only. The replacement is a suggestion
    /// and must never be substituted automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_replacement: Option<String>,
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
    /// Explain a retired catalog entry before attempting a paid request.
    pub fn retirement_notice(&self) -> Option<String> {
        self.retired_replacement.as_ref().map(|replacement| {
            format!("Model `{}` has been retired by `{}`. Choose `{replacement}` or another available model.", self.id, self.provider)
        })
    }

    /// Whether this model has any controls beyond the provider default.
    pub fn supports_reasoning_effort(&self) -> bool {
        match &self.reasoning_efforts {
            Some(levels) => !levels.is_empty(),
            None => self.supports_thinking || self.provider == "meta",
        }
    }

    /// Selectable non-default reasoning efforts, weakest → strongest.
    ///
    /// The implicit Default always omits the effort from the request.
    /// Custom catalogs without explicit levels retain the original choices.
    pub fn reasoning_efforts(&self) -> Vec<ReasoningEffort> {
        use ReasoningEffort::{High, Low, Max, Medium, Minimal, XHigh};
        let levels = [Minimal, Low, Medium, High, XHigh, Max];
        match &self.reasoning_efforts {
            Some(allowed) => levels
                .into_iter()
                .filter(|level| allowed.contains(level))
                .collect(),
            None if self.supports_reasoning_effort() => levels[1..].to_vec(),
            None => Vec::new(),
        }
    }
}

impl ModelCatalog {
    /// Models available for new work, in catalog order. Historical model
    /// lookups and cost calculations still use the full catalog.
    pub fn selectable_models(&self) -> impl Iterator<Item = &ModelSpec> {
        self.models
            .iter()
            .filter(|model| model.retired_replacement.is_none())
    }

    /// Look up a model by its stable id.
    pub fn model(&self, id: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|model| model.id == id)
    }

    /// Look up a provider by its stable id.
    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|provider| provider.id == id)
    }
}
