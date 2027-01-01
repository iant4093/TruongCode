//! Guided first-run setup: provider/model presentation, API-key detection and
//! the safe auth + global-config writes behind `get_setup_info` and
//! `complete_setup`.
//!
//! Everything here is deterministic and testable without a running Tauri app:
//! the catalog, global/project config and auth file are read through explicit
//! [`ConfigPaths`], and environment lookups are injected as a closure so tests
//! never mutate the process environment.
//!
//! The onboarding flow is deliberately data-driven: provider labels, model
//! names, context windows and key environment variables all come from the
//! loaded model catalog (`config/models.toml`, or the `opencode-rs` catalog
//! override). Only presentation metadata (friendly provider name, key console
//! URL, placeholder) is mapped by provider id, with a readable fallback for
//! providers this build does not know.

use std::collections::{HashMap, HashSet};

mod gateway;
mod model_settings;
pub use model_settings::CustomModelSettings;
use std::fs;
use std::path::{Path, PathBuf};

use opencode_core::mode::AgentMode;
use opencode_core::model::{ModelCatalog, ModelSpec, ProviderApi, ProviderKind, ProviderSpec};
use opencode_core::provider::ReasoningEffort;
use opencode_integrations::config::{
    catalog_for, catalog_from_source, load_config, load_model_catalog, provider_auth_env_aliases,
    AuthStore, ConfigError, ConfigPaths,
};
use opencode_tui::{runtime::canonicalize_workspace, tui::commit_preference_change};
use serde::{Deserialize, Serialize};

/// Console page where an Anthropic API key can be created.
pub const ANTHROPIC_KEY_URL: &str = "https://console.anthropic.com/settings/keys";
/// Console page where an OpenAI API key can be created.
pub const OPENAI_KEY_URL: &str = "https://platform.openai.com/api-keys";

/// Stored placeholder key for a custom provider saved without a key (local
/// OpenAI-compatible servers such as Ollama/LM Studio ignore the Authorization
/// header). It lets the runtime resolve a key and build the provider without
/// weakening the requirement for bundled hosted providers.
pub const CUSTOM_LOCAL_KEY_PLACEHOLDER: &str = "local-no-key";

/// Console page where an OpenCode API key / plan can be obtained.
pub const OPENCODE_KEY_URL: &str = "https://opencode.ai/auth";
/// Console pages for the expanded API-key provider catalog (T7). Mirrored by
/// the `shell:allow-open` allowlist in `tauri.conf.json`.
pub const GOOGLE_KEY_URL: &str = "https://aistudio.google.com/apikey";
pub const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/keys";
pub const GROQ_KEY_URL: &str = "https://console.groq.com/keys";
pub const XAI_KEY_URL: &str = "https://console.x.ai/";
pub const DEEPSEEK_KEY_URL: &str = "https://platform.deepseek.com/api_keys";
pub const MISTRAL_KEY_URL: &str = "https://console.mistral.ai/api-keys";
pub const TOGETHER_KEY_URL: &str = "https://api.together.ai/settings/api-keys";
pub const FIREWORKS_KEY_URL: &str = "https://fireworks.ai/account/api-keys";
pub const CEREBRAS_KEY_URL: &str = "https://cloud.cerebras.ai/";
pub const VERCEL_KEY_URL: &str = "https://vercel.com/account/settings/ai-gateway";

/// Permission defaults written on first-run setup when the global config has
/// no `[permissions]` table yet: the read-only discovery tools are allowed so
/// a first prompt does not stall on prompts, while `edit`, `shell`, `webfetch`
/// and `mcp` (configured MCP tools) stay at their safe `ask` default so every
/// mutation and external tool call still gets an explicit confirmation.
/// Existing permission configuration is never touched.
pub const ONBOARDING_DEFAULT_PERMISSIONS: [(&str, &str); 4] = [
    ("read", "allow"),
    ("glob", "allow"),
    ("grep", "allow"),
    ("subagent", "allow"),
];

/// Where the API key for one provider comes from. Environment wins over a key
/// saved in `auth.toml`, matching [`AuthStore::resolve_api_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// The provider's `api_key_env` environment variable is set and non-empty.
    Environment,
    /// A key is saved in the desktop auth file.
    Stored,
    /// No key is available yet.
    Missing,
}

/// One model of a provider, as offered by the onboarding model picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupModel {
    /// Actual wire name for a custom alias. Omitted for literal and bundled models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
    /// Stable catalog model id sent back to `complete_setup`.
    pub id: String,
    /// Friendly label derived from the catalog id (`claude-sonnet-4-5` →
    /// `Claude Sonnet 4.5`), falling back to the raw id.
    pub label: String,
    /// Kept in the raw catalog for diagnostics and historical lookups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_replacement: Option<String>,
    /// Known file support at the active endpoint, omitted for custom routes without rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_media: Option<opencode_core::InputMedia>,
    /// Whether the model accepts tool calls, if reported and approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    /// Context window size in tokens.
    pub context_window: u32,
    /// Effective prompt ceiling when specified separately by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input: Option<u32>,
    /// Whether this model exposes reasoning variants (badge in the picker).
    pub reasoning: bool,
    /// True when the model is genuinely free with the user's own key (OpenRouter
    /// free routes; T16). OpenCode zero-cost models are never marked free here.
    pub free: bool,
}

/// One provider choice shown on the onboarding screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupProvider {
    /// Opaque binding to the destination and model declarations shown.
    pub route_revision: String,
    /// Stable catalog provider id (`anthropic`, `openai`, ...).
    pub id: String,
    /// Friendly name (`Anthropic (Claude)`, `OpenAI (GPT)`).
    pub label: String,
    /// One-line description of what this provider is good for.
    pub description: String,
    /// Environment variable consulted before the auth file.
    pub env_var: String,
    /// True if the trusted catalog rules out saved keys for this provider.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub env_only: bool,
    /// Where the existing key was detected.
    pub key_source: KeySource,
    /// Console URL for creating a key, when known.
    pub key_url: Option<String>,
    /// Placeholder hint for the API-key input (`sk-ant-…`, `sk-…`).
    pub key_placeholder: String,
    /// First model of this provider in the catalog (the default selection).
    pub recommended_model: String,
    /// Every catalog model belonging to this provider, in catalog order.
    pub models: Vec<SetupModel>,
    /// Required for hosted providers and custom providers that mandate
    /// an environment binding. Local servers can still omit the key.
    pub key_required: bool,
    /// True for user-defined custom providers from `<config dir>/models.toml`.
    pub custom: bool,
    /// The connected provider has a verified anonymous catalog endpoint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_models: bool,
}

/// Everything the onboarding screen needs to render, returned by
/// `get_setup_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupInfo {
    /// Workspace the flow starts from: the live runtime workspace when one is
    /// running, otherwise the app's startup workspace.
    pub workspace_path: String,
    /// The same owner key as WorkspaceSnapshot. The native spelling above
    /// remains the value to show and submit through the folder picker.
    pub workspace_key: String,
    /// Effective configured model for `build` mode, when one is configured.
    pub configured_model: Option<String>,
    /// Provider to preselect: the configured model's provider, else the first
    /// provider with a detected key, else the first catalog provider.
    pub preferred_provider: Option<String>,
    /// Provider choices in catalog order.
    pub providers: Vec<SetupProvider>,
}

impl SetupInfo {
    /// Only offer supported models when starting or reconfiguring a client.
    pub(crate) fn selectable(mut self) -> Self {
        for provider in &mut self.providers {
            provider
                .models
                .retain(|model| model.retired_replacement.is_none());
            provider.recommended_model = provider
                .models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default();
        }
        // The selected default may have been retired. Prefer a working
        // provider that already has credentials before offering a blank card.
        if !self
            .providers
            .iter()
            .any(|p| Some(&p.id) == self.preferred_provider.as_ref() && !p.models.is_empty())
        {
            self.preferred_provider = self
                .providers
                .iter()
                .filter(|p| !p.models.is_empty())
                .min_by_key(|p| p.key_source == KeySource::Missing)
                .map(|p| p.id.clone());
        }
        self
    }
}

/// Friendly presentation metadata for a provider id. A provider id outside the
/// known set still renders with its catalog id and env var.
struct ProviderPresentation {
    label: String,
    description: String,
    key_url: Option<String>,
    key_placeholder: String,
}

fn provider_presentation(provider_id: &str) -> ProviderPresentation {
    match provider_id {
        "anthropic" => ProviderPresentation {
            label: "Anthropic (Claude)".to_owned(),
            description: "Claude Sonnet and Haiku models for careful, high-quality coding."
                .to_owned(),
            key_url: Some(ANTHROPIC_KEY_URL.to_owned()),
            key_placeholder: "sk-ant-…".to_owned(),
        },
        "openai" => ProviderPresentation {
            label: "OpenAI (GPT)".to_owned(),
            description: "GPT models for fast, general-purpose coding assistance.".to_owned(),
            key_url: Some(OPENAI_KEY_URL.to_owned()),
            key_placeholder: "sk-…".to_owned(),
        },
        "meta" => ProviderPresentation {
            label: "Meta (Muse)".to_owned(),
            description: "Muse Ember models for long-context, reasoning-heavy coding tasks."
                .to_owned(),
            key_url: None,
            key_placeholder: "Paste your Muse API key".to_owned(),
        },
        "google" => ProviderPresentation {
            label: "Google (Gemini)".to_owned(),
            description:
                "Gemini 4 and Flash models with a 1M-token context for long-context coding."
                    .to_owned(),
            key_url: Some(GOOGLE_KEY_URL.to_owned()),
            key_placeholder: "AIza…".to_owned(),
        },
        "openrouter" => ProviderPresentation {
            label: "OpenRouter".to_owned(),
            description:
                "One key for Claude, GPT, Gemini, Muse, DeepSeek, Qwen, Kimi and more — or use a free OpenRouter key for the free-tier models (including the Free Models Router)."
                    .to_owned(),
            key_url: Some(OPENROUTER_KEY_URL.to_owned()),
            key_placeholder: "sk-or-v1-…".to_owned(),
        },
        "opencode" => ProviderPresentation {
            label: "OpenCode".to_owned(),
            description:
                "OpenCode models. Requires an OpenCode API key or paid plan — free usage inside OpenCode does not carry over here."
                    .to_owned(),
            key_url: Some(OPENCODE_KEY_URL.to_owned()),
            key_placeholder: "Paste your OpenCode API key".to_owned(),
        },
        "deepseek" => ProviderPresentation {
            label: "DeepSeek".to_owned(),
            description: "DeepSeek V4 Flash and Pro models for fast, affordable coding.".to_owned(),
            key_url: Some(DEEPSEEK_KEY_URL.to_owned()),
            key_placeholder: "sk-…".to_owned(),
        },
        "xai" => ProviderPresentation {
            label: "xAI (Grok)".to_owned(),
            description: "Grok 4.x models for reasoning-heavy and long-context coding tasks."
                .to_owned(),
            key_url: Some(XAI_KEY_URL.to_owned()),
            key_placeholder: "xai-…".to_owned(),
        },
        "groq" => ProviderPresentation {
            label: "Groq".to_owned(),
            description: "Ultra-fast inference for GPT-OSS, Qwen and Llama models.".to_owned(),
            key_url: Some(GROQ_KEY_URL.to_owned()),
            key_placeholder: "gsk_…".to_owned(),
        },
        "mistral" => ProviderPresentation {
            label: "Mistral AI".to_owned(),
            description: "Mistral Large, Medium, Small, Magistral and hosted open models."
                .to_owned(),
            key_url: Some(MISTRAL_KEY_URL.to_owned()),
            key_placeholder: "Paste your Mistral API key".to_owned(),
        },
        "togetherai" => ProviderPresentation {
            label: "Together AI".to_owned(),
            description: "Open flagships including Kimi, DeepSeek, Qwen, MiniMax and Muse Spark."
                .to_owned(),
            key_url: Some(TOGETHER_KEY_URL.to_owned()),
            key_placeholder: "Paste your Together API key".to_owned(),
        },
        "fireworks" => ProviderPresentation {
            label: "Fireworks AI".to_owned(),
            description: "High-throughput hosted DeepSeek, Qwen, Kimi and Inkling models."
                .to_owned(),
            key_url: Some(FIREWORKS_KEY_URL.to_owned()),
            key_placeholder: "fw_…".to_owned(),
        },
        "cerebras" => ProviderPresentation {
            label: "Cerebras".to_owned(),
            description: "Ultra-fast inference for Inkling, Qwen and GPT-OSS models.".to_owned(),
            key_url: Some(CEREBRAS_KEY_URL.to_owned()),
            key_placeholder: "csk-…".to_owned(),
        },
        "vercel" => ProviderPresentation {
            label: "Vercel AI Gateway".to_owned(),
            description: "One gateway key for Claude, GPT, Gemini, Muse, DeepSeek, Qwen and more."
                .to_owned(),
            key_url: Some(VERCEL_KEY_URL.to_owned()),
            key_placeholder: "Paste your Vercel AI Gateway key".to_owned(),
        },
        other => ProviderPresentation {
            label: other.to_owned(),
            description: format!("Use your `{other}` API key with the models in your catalog."),
            key_url: None,
            key_placeholder: "Paste your API key".to_owned(),
        },
    }
}

/// Short provider name without the model family suffix: `Anthropic (Claude)` →
/// `Anthropic`, `OpenAI (GPT)` → `OpenAI`, anything else unchanged.
pub fn provider_short_label(label: &str) -> String {
    match label.find(" (") {
        Some(index) if label.trim_end().ends_with(')') => label[..index].trim().to_owned(),
        _ => label.trim().to_owned(),
    }
}

/// Friendly display name for a catalog model id.
///
/// `claude-sonnet-4-5` → `Claude Sonnet 4.5`, `claude-haiku-4-5` → `Claude
/// Haiku 4.5`, `gpt-4.1` → `GPT-4.1`, `muse-ember-1.1` → `Muse Ember 1.1`.
/// Unknown ids are returned unchanged so custom catalog entries always render
/// something meaningful.
pub fn model_label(model_id: &str) -> String {
    // T16: curated friendly names for curated catalog entries (OpenRouter free
    // tier + OpenCode models). Raw ids stay in tooltips/data.
    if let Some(label) = free_model_label(model_id) {
        return label.to_owned();
    }
    if let Some(rest) = model_id.strip_prefix("claude-") {
        let tokens: Vec<&str> = rest
            .split('-')
            .filter(|token| !token.is_empty())
            // A trailing eight-digit token is a snapshot date (`...-20250929`).
            .filter(|token| !(token.len() == 8 && token.chars().all(|c| c.is_ascii_digit())))
            .collect();
        if tokens.is_empty() {
            return model_id.to_owned();
        }
        let mut words: Vec<String> = Vec::new();
        let mut version: Vec<&str> = Vec::new();
        let flush_version = |version: &mut Vec<&str>, words: &mut Vec<String>| {
            if !version.is_empty() {
                words.push(version.join("."));
                version.clear();
            }
        };
        for token in tokens {
            if token.chars().all(|c| c.is_ascii_digit()) {
                version.push(token);
            } else {
                flush_version(&mut version, &mut words);
                words.push(capitalize(token));
            }
        }
        flush_version(&mut version, &mut words);
        return format!("Claude {}", words.join(" "));
    }
    if let Some(rest) = model_id.strip_prefix("gpt-") {
        if !rest.is_empty() {
            return format!("GPT-{rest}");
        }
    }
    if let Some(rest) = model_id.strip_prefix("muse-") {
        let words: Vec<String> = rest
            .split('-')
            .filter(|token| !token.is_empty())
            .map(|token| {
                if token.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    token.to_owned()
                } else {
                    capitalize(token)
                }
            })
            .collect();
        if !words.is_empty() {
            return format!("Muse {}", words.join(" "));
        }
    }
    model_id.to_owned()
}

/// Friendly labels for curated model ids (T16). Kept in sync with
/// `FREE_MODEL_LABELS` in `apps/desktop/src/lib/format.ts`; unknown ids return
/// `None` so the generic label logic still applies.
pub fn free_model_label(model_id: &str) -> Option<&'static str> {
    match model_id {
        // OpenCode models (T16) — no Free suffix: they need an OpenCode key.
        "big-pickle" => Some("Big Pickle"),
        "muse-ember-1.1-free" => Some("Muse Ember 1.1"),
        "deepseek-v4.1-flash-free" => Some("DeepSeek V4.1 Flash"),
        "mimo-v2.6-flash-free" => Some("MiMo V2.6 Flash"),
        "nemotron-3.5-super-vl-free" => Some("Nemotron 3.5 Super VL"),
        "nemotron-3.5-lightning-free" => Some("Nemotron 3.5 Lightning"),
        "hy4-flash-free" => Some("Hy4 Flash"),
        "iceman-free" => Some("Iceman"),
        "subq-savant-1.4-free" => Some("SubQ Savant 1.4"),
        "flint-v1.1-free" => Some("Flint 1.1"),
        // OpenRouter free tier (T16) — existing + newly added free models.
        "meta/muse-ember-1.1:free" => Some("Muse Ember 1.1 Free"),
        "openrouter/free" => Some("OpenRouter Free"),
        "scaledown/toolcall-fast:free" => Some("Toolcall Fast (free)"),
        "scaledown/toolcall:free" => Some("Toolcall (free)"),
        "~recursive/flint-latest:free" => Some("Flint Latest (free)"),
        "recursive/flint-v1.1:free" => Some("Flint 1.1 (free)"),
        "liquid/lfm-3-1.7b:free" => Some("LFM 3 1.7B (free)"),
        "nvidia/nemotron-3.5-super-vl:free" => Some("Nemotron 3.5 Super VL (free)"),
        "~z-ai/glm-latest:free" => Some("GLM Latest (free)"),
        "z-ai/glm-5.3:free" => Some("GLM 5.3 (free)"),
        "nvidia/nemotron-3.5-lightning:free" => Some("Nemotron 3.5 Lightning (free)"),
        "nvidia/nemotron-3-ultra-550b-a55b:free" => Some("Nemotron 3 Ultra 550B A55B (free)"),
        "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free" => {
            Some("Nemotron 3 Nano Omni 30B A3B (free)")
        }
        "google/gemma-4-26b-a4b-it:free" => Some("Gemma 4 26B A4B (free)"),
        "google/gemma-4-31b-it:free" => Some("Gemma 4 31B (free)"),
        _ => None,
    }
}

fn setup_model_label(model: &ModelSpec, bundled: &ModelCatalog, free: bool) -> String {
    // A gateway can expose the bundled ID directly or as a qualified alias.
    // Only remove suffixes that we added in the friendly-name table.
    let label = free_model_label(&model.id).or_else(|| {
        let remote = model.id.strip_prefix(&model.provider)?.strip_prefix('/')?;
        free_model_label(remote)
    });
    let Some(neutral) = label.and_then(|name| {
        name.strip_suffix(" Free")
            .or_else(|| name.strip_suffix(" (free)"))
    }) else {
        return model_label(&model.id);
    };
    if let Some(release) = &model.release {
        if bundled
            .model(&model.id)
            .and_then(|row| row.release.as_ref())
            != Some(release)
        {
            return release.name.clone();
        }
    }
    if free {
        model_label(&model.id)
    } else {
        neutral.to_owned()
    }
}

fn capitalize(token: &str) -> String {
    let mut characters = token.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => String::new(),
    }
}

// Never interpolate control characters or arbitrary catalog text into
// recovery messages. Only display plain variable names.
fn environment_label(name: &str) -> Option<&str> {
    (name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some(name)
}

/// Detect where a provider's API key currently comes from. The injected
/// `env` receives the provider's catalog `api_key_env` name so tests stay
/// parallel-safe without touching the process environment.
pub fn detect_key_source<F>(
    auth: &AuthStore,
    provider: &ProviderSpec,
    env: &F,
) -> Result<KeySource, String>
where
    F: Fn(&str) -> Option<String>,
{
    let aliases = provider_auth_env_aliases(provider);
    if std::iter::once(provider.api_key_env.as_str())
        .chain(aliases.iter().copied())
        .any(|name| {
            env(name)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
        })
    {
        return Ok(KeySource::Environment);
    }
    if provider.env_only {
        return Ok(KeySource::Missing);
    }
    match auth.stored_api_key(&provider.id) {
        Ok(Some(_)) => Ok(KeySource::Stored),
        Ok(None) => Ok(KeySource::Missing),
        Err(error) => Err(format!("Could not read your saved credentials: {error}")),
    }
}

/// Only file/position diagnostics from the redacted TOML loader are safe
/// to pass on to the setup webview. Semantic errors can quote arbitrary
/// keys and values supplied by a workspace.
pub(crate) fn setup_config_error(error: ConfigError) -> String {
    let detail = match &error {
        ConfigError::Parse { .. } | ConfigError::Read { .. } => error.to_string(),
        ConfigError::Invalid { path, .. } => format!(
            "Invalid setting in {}. Check model, permission and server settings",
            path.display()
        ),
        _ => "Check the selected model and provider in your configuration".to_owned(),
    };
    format!("Could not read your current configuration: {detail}. Correct the file and try again.")
}

pub(crate) const SETUP_ROUTE_CHANGED: &str =
    "The provider or model changed. Refresh setup and try again.";

fn setup_models(catalog: &ModelCatalog) -> HashMap<&str, Vec<&ModelSpec>> {
    // A model selection persists its exact ID. Resolve duplicates before
    // grouping by provider or suppressing retired rows. A later declaration
    // must not offer a choice the host will resolve to a different endpoint.
    let mut ids = HashSet::new();
    let mut grouped: HashMap<&str, Vec<&ModelSpec>> = HashMap::new();
    for model in &catalog.models {
        if ids.insert(model.id.as_str()) {
            grouped
                .entry(model.provider.as_str())
                .or_default()
                .push(model);
        }
    }
    grouped
}

// Bind only catalog declarations, never a key, profile or environment
// value. A per-process nonce keeps private paths out of portable digests.
fn setup_route_revision(provider: &ProviderSpec, models: &[&ModelSpec]) -> Result<String, String> {
    setup_binding(&(provider, models))
}

fn setup_binding(value: &impl Serialize) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::sync::OnceLock;
    static NONCE: OnceLock<uuid::Uuid> = OnceLock::new();
    let mut digest = Sha256::new();
    digest.update(NONCE.get_or_init(uuid::Uuid::new_v4).as_bytes());
    digest.update(serde_json::to_vec(value).map_err(|_| SETUP_ROUTE_CHANGED)?);
    Ok(format!("{:x}", digest.finalize()))
}

pub(crate) fn verify_setup_route(
    catalog: &ModelCatalog,
    id: &str,
    custom: bool,
    revision: &str,
) -> Result<(), String> {
    let mut matches = catalog
        .providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(id));
    let Some(provider) = matches.next() else {
        // The custom form can create a provider only while the reviewed
        // absence is still true. Missing revisions never imply a new ID.
        return if custom && revision == "new" {
            Ok(())
        } else {
            Err(SETUP_ROUTE_CHANGED.to_owned())
        };
    };
    if provider.id != id || matches.next().is_some() {
        return Err(SETUP_ROUTE_CHANGED.to_owned());
    }
    let models = setup_models(catalog).remove(id).unwrap_or_default();
    if setup_route_revision(provider, &models)? != revision {
        return Err(SETUP_ROUTE_CHANGED.to_owned());
    }
    Ok(())
}

/// Build the complete onboarding description for `paths` and `workspace_path`.
///
/// Provider/model lists come from the loaded catalog; the configured model and
/// key detection come from the effective config and auth store. Malformed
/// config or auth files surface as a clean, readable error string (the UI
/// shows its fallback card rather than crashing).
pub fn build_setup_info<F>(
    paths: &ConfigPaths,
    workspace_path: &Path,
    env: F,
) -> Result<SetupInfo, String>
where
    F: Fn(&str) -> Option<String>,
{
    let catalog =
        catalog_for(paths).map_err(|error| format!("Could not load the model catalog: {error}"))?;
    let config = load_config(paths).map_err(setup_config_error)?;
    let configured_model = config
        .model_id_for_mode(AgentMode::Build)
        .map(str::to_owned);
    let auth = paths.auth_store();

    let bundled = load_model_catalog(None)
        .map_err(|error| format!("Could not load the bundled model catalog: {error}"))?;
    let mut grouped = setup_models(&catalog);
    let mut provider_ids = HashSet::new();
    let mut bindings = HashMap::new();
    let mut ambiguous = HashSet::new();
    for provider in &catalog.providers {
        let id = provider.id.as_str();
        if bindings
            .insert(id, provider.env_only)
            .is_some_and(|env| env != provider.env_only)
        {
            ambiguous.insert(id);
        }
    }
    let mut providers = Vec::with_capacity(catalog.providers.len());
    let mut keyed_provider: Option<String> = None;
    let mut first_provider: Option<String> = None;
    for provider in &catalog.providers {
        if ambiguous.contains(provider.id.as_str()) || !provider_ids.insert(provider.id.as_str()) {
            continue;
        }
        if first_provider.is_none() {
            first_provider = Some(provider.id.clone());
        }
        let key_source = detect_key_source(&auth, provider, &env)?;
        if key_source != KeySource::Missing && keyed_provider.is_none() {
            keyed_provider = Some(provider.id.clone());
        }
        let custom = bundled.provider(&provider.id).is_none();
        let mut presentation = if custom {
            ProviderPresentation {
                label: provider.id.clone(),
                description: "Custom OpenAI-compatible endpoint from your user model catalog."
                    .to_owned(),
                key_url: None,
                key_placeholder: "API key (optional for local servers)".to_owned(),
            }
        } else {
            provider_presentation(&provider.id)
        };
        let declarations = grouped.remove(provider.id.as_str()).unwrap_or_default();
        let route_revision = setup_route_revision(provider, &declarations)?;
        let models: Vec<SetupModel> = declarations
            .into_iter()
            .map(|model| {
                // Unknown and plan-based routes may also have zero placeholders.
                let free = model.input_cost_per_mtok == 0.0
                    && model.output_cost_per_mtok == 0.0
                    && opencode_integrations::config::model_pricing_known(&catalog, model);
                SetupModel {
                    remote_id: provider
                        .model_aliases
                        .get(&model.id)
                        .filter(|wire| custom && !provider.env_only && *wire != &model.id)
                        .cloned(),
                    id: model.id.clone(),
                    label: setup_model_label(model, &bundled, free),
                    retired_replacement: model.retired_replacement.clone(),
                    input_media: model.input_media.clone(),
                    supports_tools: model.supports_tools,
                    context_window: model.context_window,
                    max_input: model.max_input.map(|_| model.input_window()),
                    reasoning: model.supports_reasoning_effort(),
                    free,
                }
            })
            .collect();
        if provider.id == "openrouter"
            && !models.iter().any(|model| {
                model.id == "openrouter/free" && model.free && model.retired_replacement.is_none()
            })
        {
            presentation.description =
                "Check your provider's pricing and plan limits for the selected model.".to_owned();
        }
        let recommended_model = models
            .first()
            .map(|model| model.id.clone())
            .unwrap_or_default();
        providers.push(SetupProvider {
            route_revision,
            id: provider.id.clone(),
            label: presentation.label,
            description: presentation.description,
            env_var: if provider.env_only {
                environment_label(&provider.api_key_env)
                    .unwrap_or_default()
                    .to_owned()
            } else {
                provider.api_key_env.clone()
            },
            env_only: provider.env_only,
            key_source,
            key_url: if provider.env_only {
                None
            } else {
                presentation.key_url
            },
            key_placeholder: if provider.env_only {
                String::new()
            } else {
                presentation.key_placeholder
            },
            recommended_model,
            models,
            // Every bundled hosted provider (including OpenCode) requires a
            // real API key; only custom OpenAI-compatible endpoints may omit it.
            key_required: provider.env_only || !custom,
            custom,
            public_models: paths.model_catalog.is_none()
                && key_source != KeySource::Missing
                && opencode_integrations::config::gateway_models::Gateway::from_catalog(
                    &catalog,
                    &provider.id,
                )
                .is_some(),
        });
    }

    let preferred_provider = configured_model
        .as_deref()
        .and_then(|model_id| catalog.model(model_id))
        .map(|model| model.provider.clone())
        .filter(|provider_id| providers.iter().any(|p| p.id == *provider_id))
        .or(keyed_provider)
        .or(first_provider);

    Ok(SetupInfo {
        workspace_path: workspace_path.display().to_string(),
        workspace_key: opencode_core::normalize_path(workspace_path),
        configured_model,
        preferred_provider,
        providers,
    })
}

/// Validate the workspace before any setup write happens: it must name an
/// existing, readable directory. Returns the canonical path.
pub fn validate_workspace(raw: &str) -> Result<PathBuf, String> {
    let path = raw.trim();
    if path.is_empty() {
        return Err("Choose a workspace folder to continue.".to_owned());
    }
    let canonical = canonicalize_workspace(Path::new(path))
        .map_err(|error| format!("Cannot open workspace `{path}`: {error}"))?;
    let metadata = fs::metadata(&canonical)
        .map_err(|error| format!("Cannot open workspace `{path}`: {error}"))?;
    if !metadata.is_dir() {
        return Err(format!(
            "`{path}` is not a folder. Choose a folder, then try again."
        ));
    }
    fs::read_dir(&canonical).map_err(|error| format!("Cannot read workspace `{path}`: {error}"))?;
    Ok(canonical)
}

/// Validate that `provider` exists in `catalog` and that `model` belongs to it.
///
/// Both ids are trimmed. The returned references borrow from `catalog`.
pub fn validate_provider_model<'a>(
    catalog: &'a ModelCatalog,
    provider_id: &str,
    model_id: &str,
) -> Result<(&'a ProviderSpec, &'a ModelSpec), String> {
    let provider_id = provider_id.trim();
    let model_id = model_id.trim();
    let provider = catalog.provider(provider_id).ok_or_else(|| {
        format!("Unknown provider `{provider_id}`. Refresh setup and choose a provider again.")
    })?;
    if catalog
        .providers
        .iter()
        .any(|p| p.id == provider_id && p.env_only != provider.env_only)
    {
        return Err(
            "This provider has conflicting credential settings. Choose a different provider."
                .to_owned(),
        );
    }
    if model_id.is_empty() {
        return Err("Choose a model to continue.".to_owned());
    }
    let model = catalog
        .model(model_id)
        .ok_or_else(|| format!("`{model_id}` is not in the model catalog. Pick another model."))?;
    if model.provider != provider.id {
        return Err(format!(
            "`{model_id}` is not available for {}. Pick another model.",
            provider_short_label(&provider_presentation(&provider.id).label)
        ));
    }
    if let Some(message) = model.retirement_notice() {
        return Err(message);
    }
    Ok((provider, model))
}

/// Check that setup has a usable key without writing anything yet.
///
/// A non-empty `api_key` argument is the key the user pasted (trimmed and
/// returned for saving); otherwise an environment or already stored key must
/// exist. A missing key returns a short inline message; malformed auth files
/// return a readable error instead of being overwritten.
pub fn validate_api_key(
    auth: &AuthStore,
    provider: &ProviderSpec,
    api_key: Option<&str>,
    key_required: bool,
) -> Result<Option<String>, String> {
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        if provider.env_only {
            return Err("This provider only accepts an environment key. Choose another provider to save a key.".into());
        }
        return Ok(Some(key.to_owned()));
    }
    let short = provider_short_label(&provider_presentation(&provider.id).label);
    match auth.has_api_key_with_env(provider, |name| std::env::var(name).ok()) {
        Ok(true) => Ok(None),
        Ok(false) if provider.env_only => {
            let name = environment_label(&provider.api_key_env)
                .unwrap_or("the configured environment variable");
            Err(format!(
                "Set {name} and restart TruongCode, or choose a different provider."
            ))
        }
        Ok(false) if !key_required => Ok(None),
        Ok(false) => Err(format!("Paste your {short} API key to continue.")),
        Err(error) => Err(format!("Could not read your saved API key: {error}")),
    }
}

/// Read the raw global config as a TOML table for an in-place update. A
/// missing file is an empty table; malformed TOML is a clean error so the
/// existing file is never overwritten or destroyed.
pub fn read_global_config(path: &Path) -> Result<toml::Table, String> {
    read_global_config_with_source(path).map(|(_, table)| table)
}

pub(crate) fn read_global_config_with_source(
    path: &Path,
) -> Result<(Option<String>, toml::Table), String> {
    match fs::read_to_string(path) {
        Ok(source) => source
            .parse::<toml::Table>()
            .map(|table| (Some(source), table))
            .map_err(|_| {
                "Your existing config could not be read. Correct the TOML, then retry.".to_owned()
            }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok((None, toml::Table::new()))
        }
        Err(error) => Err(format!(
            "Could not read the config at `{}`: {error}",
            path.display()
        )),
    }
}

/// Apply onboarding defaults to a parsed global config table in place.
///
/// Always sets `default_model` to the selected model. When the table has no
/// `permissions` key, adds the read-only onboarding defaults; an existing
/// `[permissions]` table (even an empty one) is left exactly as written, and
/// every other key is preserved.
pub fn apply_onboarding_config(config: &mut toml::Table, model: &str) {
    config.insert(
        "default_model".to_owned(),
        toml::Value::String(model.to_owned()),
    );
    if !config.contains_key("permissions") {
        let mut permissions = toml::Table::new();
        for (action, effect) in ONBOARDING_DEFAULT_PERMISSIONS {
            permissions.insert(action.to_owned(), toml::Value::String(effect.to_owned()));
        }
        config.insert("permissions".to_owned(), toml::Value::Table(permissions));
    }
}

/// Remember a model picked from the workbench as the default for future
/// sessions, matching opencode's last-used-model behavior.
///
/// Only `default_model` is changed; every other key is preserved as written.
/// Project-level config still wins over this global default on the next launch.
pub fn persist_default_model(paths: &ConfigPaths, model: &str) -> Result<(), String> {
    let (previous, mut config) = read_global_config_with_source(&paths.global_config)?;
    config.insert(
        "default_model".to_owned(),
        toml::Value::String(model.to_owned()),
    );
    let serialized = serialize_global_config(&config)?;
    commit_preference_change(&paths.global_config, previous.as_deref(), Some(&serialized))
        .map_err(str::to_owned)
}

/// Remember the reasoning variant picked in the composer as the global
/// preference for future launches/new sessions (T6.1).
///
/// Writes top-level `reasoning_effort = "<variant>"` (`"xhigh"`, `"max"`, …)
/// or `"default"` when [`None`] is selected. `default_model`, permissions and
/// every other key are preserved exactly as written; the config loader treats a
/// missing key as `None` for backward compatibility and the runtime falls back
/// to Default when the stored variant is unsupported by the active model.
pub fn persist_reasoning_effort(
    paths: &ConfigPaths,
    effort: Option<ReasoningEffort>,
) -> Result<(), String> {
    ModelConfigEdit::save(paths, None, effort).map(|_| ())
}

/// A model or effort switch can fail after writing the preference, including
/// when the project has its own explicit choice. Keep the original bytes
/// until the new runtime has been checked and committed.
pub(crate) struct ModelConfigEdit {
    path: PathBuf,
    original: Option<String>,
    written: String,
}

/// Version of a file shown in model setup. Retain no configuration contents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PreferenceRevision(Option<[u8; 32]>);

impl PreferenceRevision {
    fn from_bytes(contents: Option<&[u8]>) -> Self {
        use sha2::{Digest, Sha256};
        Self(contents.map(|value| Sha256::digest(value).into()))
    }

    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => Ok(Self::from_bytes(Some(&bytes))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self(None)),
            Err(_) => Err("Could not verify model preferences.".to_owned()),
        }
    }
}

impl ModelConfigEdit {
    pub(crate) fn save(
        paths: &ConfigPaths,
        model: Option<&str>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, String> {
        Self::save_checked(paths, model, effort, None)
    }

    pub(crate) fn save_checked(
        paths: &ConfigPaths,
        model: Option<&str>,
        effort: Option<ReasoningEffort>,
        reviewed: Option<PreferenceRevision>,
    ) -> Result<Self, String> {
        let path = paths.global_config.clone();
        let (original, mut config) = read_global_config_with_source(&path)?;
        if reviewed.is_some_and(|expected| {
            PreferenceRevision::from_bytes(original.as_ref().map(String::as_bytes)) != expected
        }) {
            return Err("Preferences changed. Review the model again.".to_owned());
        }
        if let Some(id) = model {
            config.insert(
                "default_model".to_owned(),
                toml::Value::String(id.to_owned()),
            );
        }
        config.insert(
            "reasoning_effort".to_owned(),
            toml::Value::String(effort.map_or("default", ReasoningEffort::as_str).to_owned()),
        );
        let written = serialize_global_config(&config)?;
        commit_preference_change(&path, original.as_deref(), Some(&written))?;
        Ok(Self {
            path,
            original,
            written,
        })
    }

    pub(crate) fn is_current(&self) -> bool {
        fs::read_to_string(&self.path).is_ok_and(|text| text == self.written)
    }

    pub(crate) fn rollback(self) {
        // Do not overwrite an intervening edit from another process.
        if let Err(error) =
            commit_preference_change(&self.path, Some(&self.written), self.original.as_deref())
        {
            tracing::warn!(%error, "could not roll back model preferences");
        }
    }
}

/// Restore a file to a previously captured text snapshot (rollback after a
/// failed write/build). A `None` snapshot means the file did not exist before,
/// so it is removed again. Missing files are already at the desired state.
pub fn restore_text_file(path: &Path, previous: Option<&str>) -> Result<(), String> {
    match previous {
        Some(text) => write_global_config(path, text),
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "Could not remove the file at `{}`: {error}",
                path.display()
            )),
        },
    }
}

/// Restore a global config file to a previously captured text snapshot
/// (T6.3 rollback when a runtime rebuild fails after a config write). A `None`
/// snapshot means the file did not exist before, so it is removed again.
pub fn restore_global_config(path: &Path, previous: Option<&str>) -> Result<(), String> {
    restore_text_file(path, previous)
}

// ---------------------------------------------------------------------------
// Custom OpenAI-compatible providers (T7)
// ---------------------------------------------------------------------------

/// User-supplied custom provider from onboarding (camelCase IPC payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProviderInput {
    /// Lowercase slug id (`ollama`, `my-gateway`), never a bundled provider id.
    pub id: String,
    /// OpenAI-compatible base URL (`http://` / `https://`, localhost allowed).
    pub base_url: String,
    /// Explicit OpenAI-compatible inference route. Omit to keep an existing
    /// route, or use the adapter default for a new provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ProviderApi>,
    /// Optional API key; when blank a local placeholder is stored so keyless
    /// local servers (Ollama/LM Studio) work through the normal auth path.
    #[serde(default)]
    pub api_key: Option<String>,
    /// One or more model ids; the first becomes the default model.
    pub model_ids: Vec<String>,
    /// Optional context window for every model (default 128000).
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Reviewed per-model limits for selected wire IDs. Every value is
    /// validated independently from the provider's discovery response.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_settings: Vec<CustomModelSettings>,
    /// Consent from the exact reviewed replacement. Never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_replace: Option<String>,
}

/// Validated custom provider ready to write into the user catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedCustomProvider {
    pub id: String,
    pub base_url: String,
    pub api_key_env: String,
    pub model_ids: Vec<String>,
    pub context_window: u32,
    /// A new or changed address must not silently inherit another
    /// endpoint's active or inactive credentials.
    pub(crate) new_endpoint: bool,
    /// Serialized user `models.toml` (existing custom entries preserved).
    pub serialized: String,
    /// Bundled catalog + the updated user overlay (includes the new provider).
    pub catalog: ModelCatalog,
}

/// A normal setup error stays a string over IPC. A gateway replacement is
/// a read-only request for explicit review, with no saved address or key.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SetupFailure {
    Message(String),
    Replacement(Box<GatewayReplacement>),
}

impl From<String> for SetupFailure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for SetupFailure {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

impl SetupFailure {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Message(message) => message,
            Self::Replacement(_) => "Review the saved provider before replacing it.".to_owned(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayReplacement {
    #[serde(rename = "type")]
    kind: &'static str,
    provider: String,
    endpoint_changed: bool,
    removed_ids: Vec<String>,
    remapped_ids: Vec<String>,
    review: String,
}

fn wire_name<'a>(provider: &'a ProviderSpec, local: &'a str) -> &'a str {
    provider
        .model_aliases
        .get(local)
        .map_or(local, String::as_str)
}

impl PreparedCustomProvider {
    /// Compare local chat identities and their actual upstream names. An
    /// alias with the same local spelling can still reach a different model.
    pub(crate) fn review_replacement(
        &self,
        prior: &ModelCatalog,
        revision: &str,
        selected_model: &str,
        confirmation: Option<&str>,
    ) -> Result<(), SetupFailure> {
        verify_setup_route(prior, &self.id, true, revision)?;
        let unchanged = || {
            if confirmation.is_some() {
                Err(SetupFailure::from(SETUP_ROUTE_CHANGED))
            } else {
                Ok(())
            }
        };
        let Some(before) = prior.provider(&self.id) else {
            return unchanged();
        };
        let after = self.catalog.provider(&self.id).ok_or(SETUP_ROUTE_CHANGED)?;
        let declarations = setup_models(&self.catalog)
            .remove(self.id.as_str())
            .unwrap_or_default();
        let ids: HashSet<_> = declarations.iter().map(|model| model.id.as_str()).collect();
        let mut removed_ids = Vec::new();
        let mut remapped_ids = Vec::new();
        for model in setup_models(prior)
            .remove(self.id.as_str())
            .unwrap_or_default()
        {
            if !ids.contains(model.id.as_str()) {
                removed_ids.push(model.id.clone());
            } else if wire_name(before, &model.id) != wire_name(after, &model.id) {
                remapped_ids.push(model.id.clone());
            }
        }
        if !self.new_endpoint && removed_ids.is_empty() && remapped_ids.is_empty() {
            return unchanged();
        }

        // Bind consent to the exact before/after declarations, selected
        // model and submitted wire order. Never hash a credential or profile.
        let review = setup_binding(&(
            "gateway_replacement",
            revision,
            after,
            &declarations,
            &self.model_ids,
            selected_model,
        ))?;
        if confirmation == Some(review.as_str()) {
            return Ok(());
        }
        Err(SetupFailure::Replacement(Box::new(GatewayReplacement {
            kind: "gateway_replacement",
            provider: self.id.clone(),
            endpoint_changed: self.new_endpoint,
            removed_ids,
            remapped_ids,
            review,
        })))
    }
}

fn validate_custom_id(raw: &str, bundled: &ModelCatalog) -> Result<String, String> {
    let id = raw.trim().to_ascii_lowercase();
    if id.is_empty() {
        return Err("Enter a provider ID, for example `ollama` or `my-gateway`.".to_owned());
    }
    if id.len() > 40 {
        return Err("Provider ID must be 40 characters or fewer.".to_owned());
    }
    let mut chars = id.chars();
    let starts_ok = chars
        .next()
        .map(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        .unwrap_or(false);
    let rest_ok =
        chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
    if !starts_ok || !rest_ok {
        return Err(
            "Use lowercase letters, numbers, `-` or `_` for the provider ID (start with a letter or number)."
                .to_owned(),
        );
    }
    if bundled.provider(&id).is_some() {
        return Err(format!(
            "`{id}` is a built-in provider. Choose a different ID for your custom provider."
        ));
    }
    Ok(id)
}

fn validate_custom_base_url(raw: &str) -> Result<String, String> {
    let base = raw.trim();
    opencode_integrations::config::discovery::parse_gateway_base(base)
        .map_err(|_| "Enter an http:// or https:// base URL with a valid host. Leave out credentials, query parameters and fragments.".to_owned())?;
    Ok(base.trim_end_matches('/').to_owned())
}

fn validate_custom_api(api: &ProviderApi, base_url: &str) -> Result<(), String> {
    if !matches!(
        api,
        ProviderApi::Responses(_) | ProviderApi::ChatCompletions(_)
    ) || api.endpoint(base_url).is_none()
    {
        return Err(
            "Choose Chat Completions or Responses and a valid request path on this provider."
                .to_owned(),
        );
    }
    Ok(())
}

fn validate_custom_model_ids(raw: &[String]) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = Vec::new();
    for entry in raw {
        let id = entry.trim();
        if id.is_empty() {
            continue;
        }
        if id.len() > 200 {
            return Err("Model IDs must be 200 characters or fewer.".to_owned());
        }
        if id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == ',')
        {
            return Err(format!(
                "Model ID `{id}` cannot contain spaces, commas or control characters."
            ));
        }
        if !ids.iter().any(|existing| existing == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err("Enter at least one model ID, for example `llama3.1:8b`.".to_owned());
    }
    if ids.len() > 64 {
        return Err("Add at most 64 models per custom provider.".to_owned());
    }
    Ok(ids)
}

pub fn validate_custom_context_window(raw: Option<u32>) -> Result<u32, String> {
    match raw {
        None => Ok(128_000),
        Some(value) if (1024..=10_000_000).contains(&value) => Ok(value),
        Some(_) => Err("Context window must be between 1,024 and 10,000,000 tokens.".to_owned()),
    }
}

/// Validate a custom provider and compute the updated user catalog **without
/// writing anything**. Existing custom providers/overrides in the user overlay
/// are preserved; an existing custom provider with the same id is replaced.
/// Bundled providers cannot be overridden or shadowed.
pub fn prepare_custom_provider(
    paths: &ConfigPaths,
    bundled: &ModelCatalog,
    input: &CustomProviderInput,
) -> Result<PreparedCustomProvider, String> {
    let source = read_custom_catalog(paths)?;
    prepare_custom_provider_from_source(paths, bundled, input, source.as_deref())
}

pub(crate) fn read_custom_catalog(paths: &ConfigPaths) -> Result<Option<String>, String> {
    if paths.model_catalog.is_some() {
        return Err(
            "Custom providers cannot be saved while OPENCODE_RS_MODELS overrides the model catalog. Unset it and retry."
                .to_owned(),
        );
    }
    let path = paths.user_model_catalog();
    match fs::read_to_string(&path) {
        Ok(source) => Ok(Some(source)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "Could not read your user model catalog at `{}`. {error}",
            path.display()
        )),
    }
}

// Parse and edit the very bytes used for review and the compare-and-save.
pub(crate) fn prepare_custom_provider_from_source(
    paths: &ConfigPaths,
    bundled: &ModelCatalog,
    input: &CustomProviderInput,
    source: Option<&str>,
) -> Result<PreparedCustomProvider, String> {
    let id = validate_custom_id(&input.id, bundled)?;
    let base_url = validate_custom_base_url(&input.base_url)?;
    let model_ids = validate_custom_model_ids(&input.model_ids)?;
    let context_window = validate_custom_context_window(input.context_window)?;
    let api_key_env = format!(
        "{}_API_KEY",
        id.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    let mut user = match source {
        Some(text) => toml::from_str::<ModelCatalog>(text).map_err(|_| {
            format!(
                "Your existing user model catalog at `{}` could not be read. Check the TOML and field types, then retry.",
                paths.user_model_catalog().display()
            )
        })?,
        None => ModelCatalog::default(),
    };
    // The setup form creates a route with local credentials. Rebuilding an
    // environment-only route here would silently re-enable saved profiles.
    if user
        .providers
        .iter()
        .any(|p| p.id.eq_ignore_ascii_case(&id) && p.env_only)
    {
        return Err(
            "This provider uses environment credentials only. Choose a different provider ID."
                .to_owned(),
        );
    }
    // The effective overlay uses the last declaration for an ID. Never
    // take an API path or credential binding from an ambiguous earlier row.
    let mut matching = user
        .providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(&id));
    let previous = matching.next();
    if matching.next().is_some() || previous.is_some_and(|p| p.id != id) {
        return Err(
            "This provider ID is ambiguous in your model catalog. Choose a different provider ID."
                .to_owned(),
        );
    }
    let same_binding = previous.is_some_and(|p| {
        p.kind == ProviderKind::OpenAiCompat
            && p.api_key_env == api_key_env
            && p.base_url.trim_end_matches('/') == base_url
    });
    // A model-only edit must not switch a custom path back to an adapter
    // default, or silently carry it across a change of destination.
    let saved_api = previous.and_then(|p| p.api.as_ref());
    if saved_api.is_some() && input.api.is_none() && !same_binding {
        return Err("This provider has a custom API route. Choose a different provider ID for a new address or key setting.".to_owned());
    }
    let api = input.api.as_ref().or(saved_api);
    if let Some(api) = api {
        validate_custom_api(api, &base_url)?;
    }
    let (model_aliases, catalog_ids) =
        gateway::resolve_ids(bundled, &user, &id, &api_key_env, &model_ids)?;
    let spec = ProviderSpec {
        api: api.cloned(),
        model_aliases,
        env_only: false,
        id: id.clone(),
        kind: ProviderKind::OpenAiCompat,
        base_url: base_url.clone(),
        api_key_env: api_key_env.clone(),
    };
    // Path and codec are both part of the endpoint. Even a path that
    // resembles a built-in default requires a fresh credential binding.
    let new_endpoint = !same_binding || saved_api != api;
    let specs = model_settings::build_specs(
        &spec,
        &model_ids,
        catalog_ids,
        input.context_window,
        &input.model_settings,
        previous.filter(|_| !new_endpoint).map(|p| (p, &user)),
    )?;
    user.providers.retain(|provider| provider.id != id);
    user.providers.push(spec);
    user.models.retain(|model| model.provider != id);
    user.models.extend(specs);
    let serialized = toml::to_string_pretty(&user)
        .map_err(|error| format!("Could not serialize your user model catalog: {error}"))?;
    // Use the same effective media and reasoning policy as the reload.
    let catalog = catalog_from_source(paths, Some(&serialized)).map_err(setup_config_error)?;
    Ok(PreparedCustomProvider {
        new_endpoint,
        id,
        base_url,
        api_key_env,
        model_ids,
        context_window,
        serialized,
        catalog,
    })
}

/// Serialize a global config table ready for writing.
pub fn serialize_global_config(config: &toml::Table) -> Result<String, String> {
    toml::to_string_pretty(config)
        .map_err(|error| format!("Could not serialize the global config: {error}"))
}

/// Write the serialized global config atomically, creating parent directories.
///
/// The document is written to a temporary file next to the target and renamed
/// over it, so an interrupted write never leaves a half-written config.
pub fn write_global_config(path: &Path, serialized: &str) -> Result<(), String> {
    use std::io::Write;
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let save = || -> std::io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(serialized.as_bytes())?;
        staged.as_file().sync_all()?;
        match path.symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                staged.persist_noclobber(path).map_err(|e| e.error)?;
            }
            Ok(meta) if meta.is_file() => {
                staged.persist(path).map_err(|e| e.error)?;
            }
            _ => return Err(std::io::Error::other("invalid preference destination")),
        }
        Ok(())
    };
    save().map_err(|_| "Could not write the configuration. Check access and try again.".to_owned())
}

#[cfg(test)]
mod global;

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_integrations::config::ConfigPaths;
    use tempfile::TempDir;

    fn setup_paths(root: &TempDir, workspace: &Path) -> ConfigPaths {
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        ConfigPaths::from_roots(&config_home, &data_home, workspace)
    }

    fn workspace_fixture() -> (TempDir, PathBuf, ConfigPaths) {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace).expect("create workspace");
        let paths = setup_paths(&root, &workspace);
        (root, workspace, paths)
    }

    // --- model + provider labels ------------------------------------------

    #[test]
    fn model_labels_are_friendly_for_the_bundled_catalog_ids() {
        assert_eq!(model_label("claude-sonnet-4-5"), "Claude Sonnet 4.5");
        assert_eq!(model_label("claude-haiku-4-5"), "Claude Haiku 4.5");
        assert_eq!(model_label("gpt-4.1"), "GPT-4.1");
        assert_eq!(model_label("muse-ember-1.1"), "Muse Ember 1.1");
        assert_eq!(model_label("muse-spark-1.3"), "Muse Spark 1.3");
        // T16 labels: OpenCode models (key required) + OpenRouter free tier.
        assert_eq!(model_label("big-pickle"), "Big Pickle");
        assert_eq!(
            model_label("deepseek-v4.1-flash-free"),
            "DeepSeek V4.1 Flash"
        );
        assert_eq!(model_label("muse-ember-1.1-free"), "Muse Ember 1.1");
        assert_eq!(model_label("mimo-v2.6-flash-free"), "MiMo V2.6 Flash");
        assert_eq!(model_label("openrouter/free"), "OpenRouter Free");
        assert_eq!(
            model_label("meta/muse-ember-1.1:free"),
            "Muse Ember 1.1 Free"
        );
        assert_eq!(model_label("z-ai/glm-5.3:free"), "GLM 5.3 (free)");
        assert_eq!(
            model_label("nvidia/nemotron-3.5-super-vl:free"),
            "Nemotron 3.5 Super VL (free)"
        );
        assert_eq!(
            model_label("google/gemma-4-31b-it:free"),
            "Gemma 4 31B (free)"
        );
    }

    #[test]
    fn model_labels_handle_dated_snapshots_older_versions_and_unknown_ids() {
        assert_eq!(
            model_label("claude-sonnet-4-5-20250929"),
            "Claude Sonnet 4.5"
        );
        assert_eq!(model_label("claude-3-5-sonnet"), "Claude 3.5 Sonnet");
        assert_eq!(model_label("gpt-4o-mini"), "GPT-4o-mini");
        assert_eq!(model_label("custom-model"), "custom-model");
        assert_eq!(model_label("claude-"), "claude-");
        assert_eq!(model_label("gpt-"), "gpt-");
    }

    #[test]
    fn provider_presentation_covers_known_providers_and_falls_back_for_custom_ones() {
        let anthropic = provider_presentation("anthropic");
        assert_eq!(anthropic.label, "Anthropic (Claude)");
        assert_eq!(anthropic.key_url.as_deref(), Some(ANTHROPIC_KEY_URL));
        assert_eq!(anthropic.key_placeholder, "sk-ant-…");

        let openai = provider_presentation("openai");
        assert_eq!(openai.label, "OpenAI (GPT)");
        assert_eq!(openai.key_url.as_deref(), Some(OPENAI_KEY_URL));
        assert_eq!(openai.key_placeholder, "sk-…");

        let meta = provider_presentation("meta");
        assert_eq!(meta.label, "Meta (Muse)");
        assert!(meta.key_url.is_none());
        assert_eq!(meta.key_placeholder, "Paste your Muse API key");

        let custom = provider_presentation("acme");
        assert_eq!(custom.label, "acme");
        assert!(custom.key_url.is_none());
    }

    #[test]
    fn provider_short_label_strips_only_a_trailing_parenthetical() {
        assert_eq!(provider_short_label("Anthropic (Claude)"), "Anthropic");
        assert_eq!(provider_short_label("OpenAI (GPT)"), "OpenAI");
        assert_eq!(provider_short_label("Google"), "Google");
        assert_eq!(provider_short_label("Acme (Labs) Pro"), "Acme (Labs) Pro");
    }

    // --- info detection ----------------------------------------------------

    #[test]
    fn setup_free_titles_follow_endpoint_and_wire_model_changes() {
        let (_root, workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        for (url, aliases, router_free, gemma_free) in [
            ("https://openrouter.ai/api/v1/", "", true, true),
            ("https://example.invalid/v1", "", false, false),
            (
                "https://openrouter.ai/api/v1",
                "model_aliases = { 'openrouter/free' = 'free' }",
                false,
                true,
            ),
        ] {
            fs::write(paths.user_model_catalog(), format!(
                "[[providers]]\nid='openrouter'\nkind='openai_compat'\nbase_url='{url}'\napi_key_env='TEST_KEY'\n{aliases}\n"
            )).unwrap();
            let info = build_setup_info(&paths, &workspace, |_| None).unwrap();
            let provider = info
                .providers
                .iter()
                .find(|p| p.id == "openrouter")
                .unwrap();
            let route = |id: &str| provider.models.iter().find(|m| m.id == id).unwrap();
            let router = route("openrouter/free");
            let gemma = route("google/gemma-4-31b-it:free");
            assert_eq!(router.free, router_free);
            assert_eq!(
                router.label,
                if router_free {
                    "OpenRouter Free"
                } else {
                    "OpenRouter"
                }
            );
            assert_eq!(gemma.free, gemma_free);
            assert_eq!(
                gemma.label,
                if gemma_free {
                    "Gemma 4 31B (free)"
                } else {
                    "Gemma 4 31B"
                }
            );
            assert_eq!(
                provider.description.contains("Free Models Router"),
                router_free
            );
        }
    }

    #[test]
    fn setup_separates_declared_titles_from_price_suffixes_for_paid_and_custom_routes() {
        let (_root, workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(
            paths.user_model_catalog(),
            r#"
[[models]]
id = "google/gemma-4-31b-it:free"
provider = "openrouter"
context_window = 4096
max_output = 1024
input_cost_per_mtok = 0
output_cost_per_mtok = 1

[[models]]
id = "meta/muse-ember-1.1:free"
provider = "openrouter"
context_window = 4096
max_output = 1024
release = { name = "Free Thinking", released = "2026-01-02" }
input_cost_per_mtok = 2
output_cost_per_mtok = 0

[[providers]]
id = "proxy"
kind = "openai_compat"
base_url = "https://example.invalid/v1"
api_key_env = "TEST_KEY"
model_aliases = { "proxy/google/gemma-4-31b-it:free" = "google/gemma-4-31b-it:free" }

[[models]]
id = "proxy/google/gemma-4-31b-it:free"
provider = "proxy"
context_window = 4096
max_output = 1024
"#,
        )
        .unwrap();
        let info = build_setup_info(&paths, &workspace, |_| None).unwrap();
        for (id, title) in [
            ("google/gemma-4-31b-it:free", "Gemma 4 31B"),
            ("meta/muse-ember-1.1:free", "Free Thinking"),
            ("proxy/google/gemma-4-31b-it:free", "Gemma 4 31B"),
        ] {
            let entry = info
                .providers
                .iter()
                .flat_map(|p| &p.models)
                .find(|m| m.id == id)
                .unwrap();
            assert!(!entry.free);
            assert_eq!(
                entry.remote_id.as_deref(),
                id.starts_with("proxy/")
                    .then_some("google/gemma-4-31b-it:free")
            );
            assert_eq!(entry.label, title);
        }
    }

    #[test]
    fn setup_info_is_empty_when_missing_and_prefers_configured_model_provider() {
        let (_root, workspace, paths) = workspace_fixture();
        // Configure the OpenAI model globally so the configured provider wins
        // over the first-provider fallback.
        fs::create_dir_all(paths.global_config_dir.clone()).expect("create config dir");
        fs::write(&paths.global_config, "default_model = \"gpt-4.1\"\n")
            .expect("write global config");

        let info = build_setup_info(&paths, &workspace, |_| None).expect("setup info");
        assert_eq!(info.workspace_path, workspace.display().to_string());
        assert_eq!(info.configured_model.as_deref(), Some("gpt-4.1"));
        assert_eq!(info.preferred_provider.as_deref(), Some("openai"));
        let ids: Vec<&str> = info.providers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "anthropic",
                "opencode",
                "openai",
                "google",
                "openrouter",
                "meta",
                "deepseek",
                "xai",
                "groq",
                "mistral",
                "togetherai",
                "fireworks",
                "cerebras",
                "vercel",
            ]
        );
        // All bundled providers (including OpenCode) require a real key.
        assert!(info.providers.iter().all(|p| p.key_required && !p.custom));
        let opencode = info
            .providers
            .iter()
            .find(|p| p.id == "opencode")
            .expect("opencode provider");
        assert!(opencode.key_required);
        assert!(!opencode.custom);
        assert_eq!(opencode.label, "OpenCode");
        assert_eq!(opencode.env_var, "OPENCODE_API_KEY");
        assert_eq!(opencode.key_source, KeySource::Missing);
        assert_eq!(opencode.key_url.as_deref(), Some(OPENCODE_KEY_URL));
        assert_eq!(opencode.recommended_model, "big-pickle");
        assert_eq!(opencode.models.len(), 10);
        assert!(opencode.models.iter().all(|model| !model.free));
        assert_eq!(opencode.models[0].label, "Big Pickle");
        assert_eq!(opencode.models[1].label, "Muse Ember 1.1");
        // Anthropic stays first/recommended; OpenRouter's free models carry
        // friendly labels + the Free flag.
        assert_eq!(info.providers[0].id, "anthropic");
        let openrouter = info
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .expect("openrouter");
        let free = openrouter
            .models
            .iter()
            .find(|model| model.id == "openrouter/free")
            .expect("openrouter/free router");
        assert!(free.free);
        assert_eq!(free.label, "OpenRouter Free");
        let paid = openrouter
            .models
            .iter()
            .find(|model| model.id == "anthropic/claude-fable-5.2")
            .expect("paid openrouter model");
        assert!(!paid.free);

        let anthropic = &info.providers[0];
        assert_eq!(anthropic.label, "Anthropic (Claude)");
        assert_eq!(anthropic.env_var, "ANTHROPIC_API_KEY");
        assert_eq!(anthropic.key_source, KeySource::Missing);
        assert_eq!(anthropic.key_url.as_deref(), Some(ANTHROPIC_KEY_URL));
        assert_eq!(anthropic.key_placeholder, "sk-ant-…");
        assert_eq!(anthropic.recommended_model, "claude-fable-5-2");
        assert_eq!(
            anthropic
                .models
                .iter()
                .map(|m| (m.id.as_str(), m.label.as_str(), m.context_window))
                .collect::<Vec<_>>(),
            [
                ("claude-fable-5-2", "Claude Fable 5.2", 1_000_000),
                ("claude-opus-5-6", "Claude Opus 5.6", 1_000_000),
                ("claude-sonnet-5-6", "Claude Sonnet 5.6", 1_000_000),
                ("claude-opus-5-5", "Claude Opus 5.5", 1_000_000),
                ("claude-sonnet-5-5", "Claude Sonnet 5.5", 1_000_000),
                ("claude-haiku-5-5", "Claude Haiku 5.5", 1_000_000),
                ("claude-sonnet-4-5", "Claude Sonnet 4.5", 200_000),
                ("claude-haiku-4-5", "Claude Haiku 4.5", 200_000),
            ]
        );
        // The raw catalog also preserves models used in historical sessions.
        assert!(anthropic.models.iter().any(|m| m.id == "claude-sonnet-4-5"));
        assert!(anthropic.models.iter().any(|m| m.id == "claude-haiku-4-5"));
        assert!(
            anthropic.models.iter().all(|m| m.reasoning),
            "Anthropic models carry the reasoning flag"
        );

        let openai = info
            .providers
            .iter()
            .find(|p| p.id == "openai")
            .expect("openai provider");
        assert_eq!(openai.label, "OpenAI (GPT)");
        assert_eq!(openai.recommended_model, "gpt-6.3-astra");
        assert_eq!(openai.models.len(), 8);
        let mini = openai
            .models
            .iter()
            .find(|m| m.id == "gpt-5.4-mini")
            .unwrap();
        assert_eq!(mini.context_window, 400_000);
        assert_eq!(mini.max_input, Some(272_000));
        assert_eq!(serde_json::to_value(mini).unwrap()["max_input"], 272_000);
        let legacy = openai.models.iter().find(|m| m.id == "gpt-4.1").unwrap();
        assert!(serde_json::to_value(legacy)
            .unwrap()
            .get("max_input")
            .is_none());
        assert_eq!(openai.models[0].id, "gpt-6.3-astra");
        assert_eq!(openai.models[0].context_window, 1_050_000);
        assert!(openai.models.iter().any(|m| m.id == "gpt-4.1"));

        // Expanded providers carry their own labels, console links and env vars.
        let google = info
            .providers
            .iter()
            .find(|p| p.id == "google")
            .expect("google provider");
        assert_eq!(google.label, "Google (Gemini)");
        assert_eq!(google.env_var, "GEMINI_API_KEY");
        assert_eq!(google.key_url.as_deref(), Some(GOOGLE_KEY_URL));
        assert_eq!(google.recommended_model, "gemini-4-neon");
        assert!(google.models.len() >= 4);
        let openrouter = info
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .expect("openrouter");
        assert_eq!(openrouter.recommended_model, "anthropic/claude-fable-5.2");
        assert!(openrouter
            .models
            .iter()
            .any(|m| m.id == "meta/muse-ember-1.1:free"));
        let vercel = info
            .providers
            .iter()
            .find(|p| p.id == "vercel")
            .expect("vercel");
        assert!(vercel.models.iter().any(|m| m.id == "meta/muse-ember-1.1"));
        assert_eq!(vercel.key_url.as_deref(), Some(VERCEL_KEY_URL));
    }

    #[test]
    fn setup_groups_only_resolvable_rows_and_skips_a_retired_default_provider() {
        let (_root, workspace, paths) = workspace_fixture();
        let path = workspace.join("catalog.toml");
        let mut catalog = load_model_catalog(None).unwrap();
        let a = catalog.provider("anthropic").unwrap().clone();
        let b = catalog.provider("openai").unwrap().clone();
        let mut shadow = b.clone();
        shadow.api_key_env = "OTHER_KEY".into();
        shadow.base_url = "https://unknown.invalid".into();
        let history = catalog.model("claude-sonnet-4-5").unwrap().clone();
        let mut fake = history.clone();
        fake.retired_replacement = None;
        fake.provider = b.id.clone();
        let primary = catalog.model("gpt-4.1").unwrap().clone();
        let mut other = primary.clone();
        other.provider = a.id.clone();
        // The first provider has only a retired row and a duplicated ID.
        catalog.providers = vec![a, b.clone(), shadow];
        catalog.models = vec![primary.clone(), history.clone(), other, fake];
        fs::write(&path, toml::to_string(&catalog).unwrap()).unwrap();
        let paths = paths.with_model_catalog(&path);
        let all = build_setup_info(&paths, &workspace, |_| None).unwrap();
        assert_eq!(all.providers.len(), 2);
        assert_eq!(all.providers[0].models.len(), 1);
        assert_eq!(all.providers[0].models[0].id, history.id);
        assert_eq!(all.providers[1].env_var, b.api_key_env);
        let info = all.selectable();
        assert_eq!(info.preferred_provider.as_deref(), Some(b.id.as_str()));
        assert!(info.providers[0].models.is_empty());
        assert_eq!(info.providers[1].models.len(), 1);
        assert_eq!(info.providers[1].recommended_model, primary.id);
        for provider in &info.providers {
            for model in &provider.models {
                let (_, resolved) =
                    validate_provider_model(&catalog, &provider.id, &model.id).unwrap();
                assert_eq!(resolved.provider, provider.id);
            }
        }
    }

    #[test]
    fn retired_routes_remain_identifiable_but_cannot_be_selected_for_setup() {
        let (_root, workspace, paths) = workspace_fixture();
        let info = build_setup_info(&paths, &workspace, |_| None)
            .unwrap()
            .selectable();
        let anthropic = info.providers.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(anthropic.models.iter().any(|m| m.id == "claude-sonnet-5-5"));
        assert!(!anthropic.models.iter().any(|m| m.id == "claude-sonnet-4-5"));
        let catalog = load_model_catalog(None).unwrap();
        let error =
            validate_provider_model(&catalog, "anthropic", "claude-sonnet-4-5").unwrap_err();
        assert!(
            error.contains("retired") && error.contains("claude-sonnet-5-5"),
            "{error}"
        );
    }

    #[test]
    fn setup_info_falls_back_to_first_provider_without_config_or_keys() {
        let (_root, workspace, paths) = workspace_fixture();
        let info = build_setup_info(&paths, &workspace, |_| None).expect("setup info");
        assert_eq!(info.configured_model, None);
        assert_eq!(info.preferred_provider.as_deref(), Some("anthropic"));
        assert!(info
            .providers
            .iter()
            .all(|provider| provider.key_source == KeySource::Missing));
    }

    #[test]
    fn setup_info_detects_stored_and_environment_keys_and_environment_wins() {
        let (_root, workspace, paths) = workspace_fixture();
        paths
            .auth_store()
            .save_api_key("openai", "sk-stored-openai")
            .expect("save stored openai key");

        let info = build_setup_info(&paths, &workspace, |_| None).expect("setup info");
        assert_eq!(
            info.providers[0].key_source,
            KeySource::Missing,
            "anthropic"
        );
        // T16: opencode (index 1) requires a key and reports Missing; openai
        // is the first provider with a stored/environment key.
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "opencode")
                .expect("opencode")
                .key_source,
            KeySource::Missing
        );
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "openai")
                .expect("openai")
                .key_source,
            KeySource::Stored
        );
        assert_eq!(info.preferred_provider.as_deref(), Some("openai"));

        // Environment wins over a stored key for the same provider.
        paths
            .auth_store()
            .save_api_key("anthropic", "sk-stored-anthropic")
            .expect("save stored anthropic key");
        let info = build_setup_info(&paths, &workspace, |name| {
            (name == "ANTHROPIC_API_KEY").then(|| "sk-env-anthropic".to_owned())
        })
        .expect("setup info with env");
        assert_eq!(info.providers[0].key_source, KeySource::Environment);
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "openai")
                .expect("openai")
                .key_source,
            KeySource::Stored
        );
        // Configured model still has no provider, so the keyed provider order
        // decides: anthropic comes before openai in the catalog.
        assert_eq!(info.preferred_provider.as_deref(), Some("anthropic"));

        // Blank environment values do not count as a detected key.
        let info = build_setup_info(&paths, &workspace, |_| Some("   ".to_owned()))
            .expect("setup info with blank env");
        assert_eq!(info.providers[0].key_source, KeySource::Stored);
    }

    #[test]
    fn setup_info_reports_malformed_config_and_auth_as_clean_errors() {
        let (_root, workspace, paths) = workspace_fixture();
        fs::create_dir_all(paths.global_config_dir.clone()).expect("create config dir");
        fs::write(&paths.global_config, "default_model = \"unterminated\n").expect("write config");
        let error = build_setup_info(&paths, &workspace, |_| None).expect_err("malformed config");
        assert!(
            error.contains("Could not read your current configuration"),
            "error: {error}"
        );
        assert!(
            error.contains(&paths.global_config.display().to_string()),
            "error names the file: {error}"
        );

        fs::remove_file(&paths.global_config).expect("remove malformed config");
        fs::create_dir_all(paths.data_dir.clone()).expect("create data dir");
        fs::write(&paths.auth_file, "[providers.anthropic\napi_key = \"x\"").expect("write auth");
        let error = build_setup_info(&paths, &workspace, |_| None).expect_err("malformed auth");
        assert!(
            error.contains("Could not read your saved credentials"),
            "error: {error}"
        );
    }

    #[test]
    fn setup_keeps_malformed_catalog_and_project_values_out_of_webview_errors() {
        let (_root, workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        for (path, source) in [
            (
                paths.global_config.clone(),
                "default_model = \"private-canary\n",
            ),
            (
                paths.project_config.clone(),
                "[permissions]\nprivate-canary = \"deny\"\n",
            ),
            (
                paths.user_model_catalog(),
                "models = \"private-canary\" # secret-neighbor\n",
            ),
        ] {
            fs::write(&path, source).unwrap();
            let error = build_setup_info(&paths, &workspace, |_| None).unwrap_err();
            assert!(error.contains(&path.display().to_string()), "{error}");
            assert!(!error.contains("private-canary"), "{error}");
            assert!(!error.contains("secret-neighbor"), "{error}");
            if path == paths.user_model_catalog() {
                let bundled = load_model_catalog(None).unwrap();
                let input = custom_input("local-safe", "http://127.0.0.1:11434/v1", &["review"]);
                let error = prepare_custom_provider(&paths, &bundled, &input).unwrap_err();
                assert!(error.contains(&path.display().to_string()), "{error}");
                assert!(!error.contains("private-canary"), "{error}");
                assert!(!error.contains("secret-neighbor"), "{error}");
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
            fs::remove_file(&path).unwrap();
        }
        assert!(build_setup_info(&paths, &workspace, |_| None).is_ok());
    }

    // --- config merge ------------------------------------------------------

    #[test]
    fn onboarding_config_adds_default_model_and_default_permissions() {
        let mut config = toml::Table::new();
        apply_onboarding_config(&mut config, "claude-sonnet-4-5");
        assert_eq!(
            config.get("default_model").and_then(toml::Value::as_str),
            Some("claude-sonnet-4-5")
        );
        let permissions = config
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table");
        assert_eq!(
            permissions
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str().unwrap_or_default()))
                .collect::<Vec<_>>(),
            [
                ("read", "allow"),
                ("glob", "allow"),
                ("grep", "allow"),
                ("subagent", "allow"),
            ]
        );
        // Sensible safe defaults: mutations and external MCP tools are not allowed implicitly.
        for action in ["edit", "shell", "webfetch", "mcp"] {
            assert!(
                !permissions.contains_key(action),
                "unexpected {action} rule"
            );
        }

        // The serialized document must remain valid TOML with values before tables.
        let serialized = serialize_global_config(&config).expect("serialize config");
        let reparsed: toml::Table = serialized.parse().expect("reparse config");
        assert_eq!(reparsed, config);
    }

    #[test]
    fn onboarding_config_preserves_existing_settings_and_permissions() {
        let existing = r#"
compaction_threshold = 0.6
max_steps_per_turn = 12
default_model = "old-model"

[agents.explore]
model = "claude-haiku-4-5"

[permissions]
edit = "allow"
shell = "deny"
"#;
        let mut config: toml::Table = existing.parse().expect("parse existing config");
        apply_onboarding_config(&mut config, "claude-sonnet-4-5");

        assert_eq!(
            config.get("default_model").and_then(toml::Value::as_str),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            config
                .get("compaction_threshold")
                .and_then(toml::Value::as_float),
            Some(0.6)
        );
        assert_eq!(
            config
                .get("max_steps_per_turn")
                .and_then(toml::Value::as_integer),
            Some(12)
        );
        assert_eq!(
            config
                .get("agents")
                .and_then(toml::Value::as_table)
                .and_then(|agents| agents.get("explore"))
                .and_then(toml::Value::as_table)
                .and_then(|explore| explore.get("model"))
                .and_then(toml::Value::as_str),
            Some("claude-haiku-4-5")
        );
        let permissions = config
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("existing permissions kept");
        assert_eq!(
            permissions
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str().unwrap_or_default()))
                .collect::<Vec<_>>(),
            [("edit", "allow"), ("shell", "deny")]
        );

        // Round-trip through the serializer + real config loader.
        let serialized = serialize_global_config(&config).expect("serialize config");
        let reparsed: toml::Table = serialized.parse().expect("reparse config");
        assert_eq!(reparsed, config);
    }

    #[test]
    fn read_global_config_is_empty_when_missing_and_errors_on_malformed_toml() {
        let root = TempDir::new().expect("temp root");
        let path = root.path().join("nested").join("config.toml");
        let empty = read_global_config(&path).expect("missing config is empty");
        assert!(empty.is_empty());

        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, "default_model = [").expect("write malformed config");
        let error = read_global_config(&path).expect_err("malformed config rejected");
        assert!(error.contains("could not be read"), "error: {error}");
        // The malformed file is left untouched.
        assert_eq!(
            fs::read_to_string(&path).expect("read back"),
            "default_model = ["
        );
    }

    #[test]
    fn write_global_config_creates_parent_directories_and_replaces_atomically() {
        let root = TempDir::new().expect("temp root");
        let path = root.path().join("deep").join("nested").join("config.toml");
        write_global_config(&path, "default_model = \"a\"\n").expect("first write");
        assert_eq!(
            fs::read_to_string(&path).expect("read first"),
            "default_model = \"a\"\n"
        );
        write_global_config(&path, "default_model = \"b\"\n").expect("second write");
        assert_eq!(
            fs::read_to_string(&path).expect("read second"),
            "default_model = \"b\"\n"
        );
        let leftovers: Vec<_> = fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    // --- validation --------------------------------------------------------

    #[test]
    fn validate_workspace_accepts_existing_directories_and_rejects_invalid_input() {
        let root = TempDir::new().expect("temp root");
        let workspace = root.path().join("project");
        fs::create_dir_all(&workspace).expect("create workspace");
        let canonical = validate_workspace(&format!("  {}  ", workspace.display()))
            .expect("existing directory accepted");
        assert_eq!(
            canonical,
            opencode_tui::runtime::canonicalize_workspace(&workspace).expect("canonical")
        );

        for raw in ["", "   "] {
            let error = validate_workspace(raw).expect_err("empty workspace rejected");
            assert_eq!(error, "Choose a workspace folder to continue.");
        }

        let missing = root.path().join("does-not-exist");
        let error = validate_workspace(&missing.display().to_string())
            .expect_err("missing workspace rejected");
        assert!(error.contains("Cannot open workspace"), "error: {error}");

        let file = root.path().join("file.txt");
        fs::write(&file, "hello").expect("write file");
        let error =
            validate_workspace(&file.display().to_string()).expect_err("file workspace rejected");
        assert!(error.contains("is not a folder"), "error: {error}");
    }

    #[test]
    fn validate_provider_model_rejects_unknown_provider_unknown_model_and_mismatches() {
        let catalog = catalog_for(&ConfigPaths::from_roots("/tmp/a", "/tmp/b", "/tmp/c"))
            .expect("bundled catalog");

        let (provider, model) =
            validate_provider_model(&catalog, "anthropic", "claude-haiku-4-5").expect("valid pair");
        assert_eq!(provider.id, "anthropic");
        assert_eq!(model.id, "claude-haiku-4-5");
        // Surrounding whitespace is trimmed.
        let (_, trimmed) =
            validate_provider_model(&catalog, " openai ", " gpt-4.1 ").expect("trimmed pair");
        assert_eq!(trimmed.id, "gpt-4.1");

        let error = validate_provider_model(&catalog, "acme", "claude-sonnet-4-5")
            .expect_err("unknown provider");
        assert!(error.contains("Unknown provider `acme`"), "error: {error}");

        let error = validate_provider_model(&catalog, "anthropic", "gpt-4.1")
            .expect_err("model from another provider");
        assert!(
            error.contains("not available for Anthropic"),
            "error: {error}"
        );

        let error =
            validate_provider_model(&catalog, "anthropic", "nope").expect_err("unknown model");
        assert!(error.contains("not in the model catalog"), "error: {error}");

        let error = validate_provider_model(&catalog, "anthropic", "  ").expect_err("empty model");
        assert_eq!(error, "Choose a model to continue.");
    }

    #[test]
    fn environment_only_setup_keeps_bindings_private_and_handles_conflicting_rules() {
        let (root, workspace, mut paths) = workspace_fixture();
        let path = root.path().join("test-routes.toml");
        paths.model_catalog = Some(path.clone());
        let route = r#"
[[providers]]
id = "local"
kind = "openai_compat"
base_url = "http://127.0.0.1:9"
api_key_env = "Env_Fixture9"
env_only = true
"#;
        let model = r#"
[[models]]
id = "local-model"
provider = "local"
context_window = 16384
max_output = 2048
"#;
        fs::write(&path, format!("{route}{model}")).unwrap();
        fs::create_dir_all(paths.auth_file.parent().unwrap()).unwrap();
        fs::write(&paths.auth_file, "invalid-credential-data = [").unwrap();
        let info = build_setup_info(&paths, &workspace, |_| None).unwrap();
        assert_eq!(info.providers[0].key_source, KeySource::Missing);
        assert_eq!(info.providers[0].env_var, "Env_Fixture9");
        let present = build_setup_info(&paths, &workspace, |name| {
            (name == "Env_Fixture9").then(|| " private ".to_owned())
        })
        .unwrap();
        assert_eq!(present.providers[0].key_source, KeySource::Environment);
        assert!(!serde_json::to_string(&present)
            .unwrap()
            .contains(" private "));
        let unsafe_route = route.replace("Env_Fixture9", "hidden\\nvalue");
        fs::write(&path, format!("{unsafe_route}{model}")).unwrap();
        let info = build_setup_info(&paths, &workspace, |_| None).unwrap();
        assert!(info.providers[0].env_var.is_empty());
        let catalog = catalog_for(&paths).unwrap();
        let error =
            validate_api_key(&paths.auth_store(), &catalog.providers[0], None, false).unwrap_err();
        assert!(error.contains("configured environment variable") && !error.contains("hidden"));
        assert_eq!(environment_label("_alpha9"), Some("_alpha9"));
        assert!(environment_label("9X").is_none());
        assert!(environment_label(&"x".repeat(129)).is_none());
        let ordinary = route.replace("env_only = true", "env_only = false");
        for declarations in [format!("{ordinary}{route}"), format!("{route}{ordinary}")] {
            fs::write(&path, format!("{declarations}{model}")).unwrap();
            let setup = build_setup_info(&paths, &workspace, |_| None).unwrap();
            assert!(setup.providers.is_empty());
            let catalog = catalog_for(&paths).unwrap();
            assert!(validate_provider_model(&catalog, "local", "local-model").is_err());
        }
        assert_eq!(
            fs::read_to_string(&paths.auth_file).unwrap(),
            "invalid-credential-data = ["
        );
    }

    #[test]
    fn validate_api_key_prefers_a_pasted_key_and_requires_one_only_when_absent() {
        let (_root, _workspace, paths) = workspace_fixture();
        let catalog = catalog_for(&paths).expect("catalog");
        let provider = catalog.provider("anthropic").expect("anthropic provider");
        let auth = paths.auth_store();

        // A pasted key is trimmed and returned for saving without reading auth.
        let key = validate_api_key(&auth, provider, Some("  sk-ant-pasted  "), true)
            .expect("pasted key accepted");
        assert_eq!(key.as_deref(), Some("sk-ant-pasted"));

        // Missing key: readable inline prompt naming the provider.
        let error = validate_api_key(&auth, provider, None, true).expect_err("missing key");
        assert_eq!(error, "Paste your Anthropic API key to continue.");
        // A blank paste is treated the same as no key.
        let error = validate_api_key(&auth, provider, Some("   "), true).expect_err("blank key");
        assert_eq!(error, "Paste your Anthropic API key to continue.");

        // A stored key satisfies the check without asking the user to retype.
        auth.save_api_key("anthropic", "sk-ant-stored")
            .expect("save stored key");
        assert_eq!(
            validate_api_key(&auth, provider, None, true).expect("stored key accepted"),
            None
        );
        assert_eq!(
            validate_api_key(&auth, provider, Some("  "), true)
                .expect("blank paste keeps stored key"),
            None
        );
    }

    #[test]
    fn persist_default_model_updates_only_the_default_and_preserves_other_keys() {
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(
            paths
                .global_config
                .parent()
                .expect("global config has a parent"),
        )
        .expect("create config dir");
        fs::write(
            &paths.global_config,
            "default_model = \"old-model\"\n\n[permissions]\nedit = \"ask\"\n",
        )
        .expect("seed global config");

        persist_default_model(&paths, "new-model").expect("persist default model");

        let text = fs::read_to_string(&paths.global_config).expect("read global config");
        let parsed: toml::Table = toml::from_str(&text).expect("parse global config");
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("new-model")
        );
        let permissions = parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table preserved");
        assert_eq!(
            permissions.get("edit").and_then(toml::Value::as_str),
            Some("ask")
        );
        assert!(
            !permissions.contains_key("read"),
            "model switches must not add onboarding defaults"
        );
    }

    #[test]
    fn persist_reasoning_effort_updates_only_the_variant_and_preserves_other_keys() {
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(
            paths
                .global_config
                .parent()
                .expect("global config has a parent"),
        )
        .expect("create config dir");
        fs::write(
            &paths.global_config,
            "default_model = \"muse-ember-1.1\"\ncompaction_threshold = 0.70\n\n[permissions]\nedit = \"ask\"\n",
        )
        .expect("seed global config");

        persist_reasoning_effort(&paths, Some(ReasoningEffort::XHigh)).expect("persist xhigh");
        let text = fs::read_to_string(&paths.global_config).expect("read global config");
        let parsed: toml::Table = toml::from_str(&text).expect("parse global config");
        assert_eq!(
            parsed.get("reasoning_effort").and_then(toml::Value::as_str),
            Some("xhigh")
        );
        assert_eq!(
            parsed.get("default_model").and_then(toml::Value::as_str),
            Some("muse-ember-1.1")
        );
        assert_eq!(
            parsed
                .get("compaction_threshold")
                .and_then(toml::Value::as_float),
            Some(0.70)
        );
        let permissions = parsed
            .get("permissions")
            .and_then(toml::Value::as_table)
            .expect("permissions table preserved");
        assert_eq!(
            permissions.get("edit").and_then(toml::Value::as_str),
            Some("ask")
        );

        // Selecting Default writes the explicit "default" sentinel.
        persist_reasoning_effort(&paths, Some(ReasoningEffort::Max)).expect("persist max");
        let parsed_again: toml::Table =
            toml::from_str(&fs::read_to_string(&paths.global_config).expect("read global config"))
                .expect("parse global config");
        assert_eq!(
            parsed_again
                .get("reasoning_effort")
                .and_then(toml::Value::as_str),
            Some("max")
        );
        persist_reasoning_effort(&paths, None).expect("persist default");
        let default_parsed: toml::Table =
            toml::from_str(&fs::read_to_string(&paths.global_config).expect("read global config"))
                .expect("parse global config");
        assert_eq!(
            default_parsed
                .get("reasoning_effort")
                .and_then(toml::Value::as_str),
            Some("default")
        );
        // Still preserves unrelated keys after repeated updates.
        assert_eq!(
            default_parsed
                .get("default_model")
                .and_then(toml::Value::as_str),
            Some("muse-ember-1.1")
        );
    }

    // --- custom providers (T7) ---------------------------------------------

    fn custom_input(id: &str, base_url: &str, model_ids: &[&str]) -> CustomProviderInput {
        CustomProviderInput {
            id: id.to_owned(),
            base_url: base_url.to_owned(),
            api: None,
            api_key: None,
            model_ids: model_ids.iter().map(|id| (*id).to_owned()).collect(),
            context_window: None,
            model_settings: Vec::new(),
            confirm_replace: None,
        }
    }

    #[test]
    fn gateway_replacement_requires_the_exact_prior_and_proposed_routes_before_removal() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let base = "https://private.example.invalid/private-route";
        let mut draft = custom_input("lab", base, &["one", "two", "old"]);
        draft.api = Some(ProviderApi::Responses("hidden/infer".into()));
        let first = prepare_custom_provider(&paths, &bundled, &draft).unwrap();
        first
            .review_replacement(&bundled, "new", "one", None)
            .unwrap();
        let old = &first.catalog;
        let revision = setup_route_revision(
            old.provider("lab").unwrap(),
            &setup_models(old).remove("lab").unwrap(),
        )
        .unwrap();
        let propose = |input: &CustomProviderInput| {
            prepare_custom_provider_from_source(&paths, &bundled, input, Some(&first.serialized))
                .unwrap()
        };
        draft.api = None;
        let complete = propose(&draft);
        complete
            .review_replacement(old, &revision, "one", None)
            .unwrap();
        draft.model_ids.pop();
        draft.api_key = Some("staged-value".to_owned());
        let less = propose(&draft);
        let rejected = less
            .review_replacement(old, &revision, "one", None)
            .unwrap_err();
        let text = serde_json::to_string(&rejected).unwrap();
        assert!(!text.contains("private"));
        assert!(!text.contains("hidden"));
        assert!(!text.contains("staged-value"));
        let SetupFailure::Replacement(details) = rejected else {
            panic!("expected a typed replacement review");
        };
        assert_eq!(details.removed_ids, ["old"]);
        assert!(details.remapped_ids.is_empty());
        assert!(!details.endpoint_changed);
        let accepted = Some(details.review.as_str());
        less.review_replacement(old, &revision, "one", accepted)
            .unwrap();
        assert!(less
            .review_replacement(old, &revision, "two", accepted)
            .is_err());
        assert!(less
            .review_replacement(old, "new", "one", accepted)
            .is_err());
        assert!(complete
            .review_replacement(old, &revision, "one", accepted)
            .is_err());
        let mut prior_changed = old.clone();
        prior_changed
            .models
            .iter_mut()
            .find(|m| m.id == "old")
            .unwrap()
            .max_output = 123;
        let changed_revision = setup_route_revision(
            prior_changed.provider("lab").unwrap(),
            &setup_models(&prior_changed).remove("lab").unwrap(),
        )
        .unwrap();
        assert!(less
            .review_replacement(&prior_changed, &changed_revision, "one", accepted)
            .is_err());
        for change in ["model", "order", "limit", "api", "base"] {
            let mut edited = draft.clone();
            match change {
                "model" => edited.model_ids[1] = "another".to_owned(),
                "order" => edited.model_ids.reverse(),
                "limit" => edited.context_window = Some(4096),
                "api" => edited.api = Some(ProviderApi::Responses("hidden/moved".into())),
                _ => {
                    edited.base_url = "https://second.example.invalid/v1".to_owned();
                    edited.api = Some(ProviderApi::Responses("hidden/infer".into()));
                }
            }
            assert!(
                propose(&edited)
                    .review_replacement(old, &revision, "one", accepted)
                    .is_err(),
                "{change}"
            );
        }
        assert!(!paths.user_model_catalog().exists());
    }

    #[test]
    fn gateway_replacement_detects_destination_and_wire_changes_even_with_all_local_ids() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let mut input = custom_input("lab", "https://first.example.invalid/v1", &["custom-first"]);
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let old = &first.catalog;
        let revision = setup_route_revision(
            old.provider("lab").unwrap(),
            &setup_models(old).remove("lab").unwrap(),
        )
        .unwrap();
        input.api = Some(ProviderApi::ChatCompletions("new/path".into()));
        let moved =
            prepare_custom_provider_from_source(&paths, &bundled, &input, Some(&first.serialized))
                .unwrap();
        let Err(SetupFailure::Replacement(change)) =
            moved.review_replacement(old, &revision, "custom-first", None)
        else {
            panic!("a new route requires review");
        };
        assert!(change.endpoint_changed);
        assert!(change.removed_ids.is_empty() && change.remapped_ids.is_empty());
        moved
            .review_replacement(old, &revision, "custom-first", Some(&change.review))
            .unwrap();

        let mut previous_alias = old.clone();
        previous_alias
            .providers
            .iter_mut()
            .find(|p| p.id == "lab")
            .unwrap()
            .model_aliases
            .insert("custom-first".into(), "former-wire".into());
        let alias_revision = setup_route_revision(
            previous_alias.provider("lab").unwrap(),
            &setup_models(&previous_alias).remove("lab").unwrap(),
        )
        .unwrap();
        input.api = None;
        let literal =
            prepare_custom_provider_from_source(&paths, &bundled, &input, Some(&first.serialized))
                .unwrap();
        let Err(SetupFailure::Replacement(alias)) =
            literal.review_replacement(&previous_alias, &alias_revision, "custom-first", None)
        else {
            panic!("a new upstream for the same local ID requires review");
        };
        assert_eq!(alias.remapped_ids, ["custom-first"]);
        assert!(alias.removed_ids.is_empty() && !alias.endpoint_changed);
        assert_ne!(alias.review, change.review);
    }

    #[test]
    fn gateway_setup_keeps_manual_lan_and_rejects_credential_bearing_or_ambiguous_urls() {
        for url in [
            "http://buildbox:8000/v1",
            "https://gateway/api",
            "http://[::1]:11434/v1",
            "http://192.168.0.14:8080",
        ] {
            assert_eq!(validate_custom_base_url(&format!(" {url}/ ")).unwrap(), url);
        }
        for url in [
            "https://user:secret@site.example/v1",
            "https://site.example/v1?key=secret",
            "http://site.example/v1#secret",
            "https://site.example/./secret",
            "http://site.example/../a",
            "http://site.example:0",
            "https://site.example:",
            "https://site.example:99999",
            "https://site.example/path%2fsecret",
            "https:///site.example",
            "https://site.example\\path",
            "http://[bad-ip]",
        ] {
            let error = validate_custom_base_url(url).unwrap_err();
            assert!(
                !error.contains("secret") && !error.contains("site.example"),
                "{error}"
            );
        }
    }

    #[test]
    fn setup_route_revisions_bind_exact_catalog_declarations_and_absence() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let mut input = custom_input("lab", "https://gateway.example.invalid/v1", &["m"]);
        input.api = Some(ProviderApi::Responses("private/infer".into()));
        let prepared = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let catalog = &prepared.catalog;
        let provider = catalog.provider("lab").unwrap();
        let models = setup_models(catalog).remove("lab").unwrap();
        let revision = setup_route_revision(provider, &models).unwrap();
        assert_eq!(revision.len(), 64);
        assert!(revision
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_eq!(setup_route_revision(provider, &models).unwrap(), revision);
        for custom in [false, true] {
            verify_setup_route(catalog, "lab", custom, &revision).unwrap();
            for stale in ["", "new", "other", &revision[..63]] {
                assert!(verify_setup_route(catalog, "lab", custom, stale).is_err());
            }
            assert!(verify_setup_route(&bundled, "lab", custom, &revision).is_err());
            assert!(verify_setup_route(catalog, "LAB", custom, &revision).is_err());
        }
        verify_setup_route(&bundled, "lab", true, "new").unwrap();
        assert!(verify_setup_route(&bundled, "lab", false, "new").is_err());
        assert!(verify_setup_route(catalog, "LAB", true, "new").is_err());
        for change in [
            "base",
            "path",
            "protocol",
            "env",
            "policy",
            "alias",
            "model",
            "duplicate",
        ] {
            let mut next = catalog.clone();
            let row = next.providers.iter_mut().find(|p| p.id == "lab").unwrap();
            match change {
                "base" => row.base_url.push_str("/private"),
                "path" => row.api = Some(ProviderApi::Responses("private/moved".into())),
                "protocol" => row.api = Some(ProviderApi::ChatCompletions("private/infer".into())),
                "env" => row.api_key_env = "PRIVATE_KEY".into(),
                "policy" => row.env_only = true,
                "alias" => {
                    row.model_aliases.insert("m".into(), "private".into());
                }
                "model" => {
                    next.models
                        .iter_mut()
                        .find(|m| m.id == "m")
                        .unwrap()
                        .supports_tools = Some(false);
                }
                _ => next.providers.push(provider.clone()),
            }
            assert_eq!(
                verify_setup_route(&next, "lab", true, &revision).unwrap_err(),
                SETUP_ROUTE_CHANGED,
                "{change}"
            );
        }
        let mut other = catalog.clone();
        other.providers[0].base_url.push_str("/different");
        verify_setup_route(&other, "lab", false, &revision).unwrap();
    }

    #[test]
    fn custom_setup_prepares_only_from_the_reviewed_catalog_bytes() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let mut input = custom_input("lab", "https://gateway.example.invalid/v1", &["m"]);
        let before = read_custom_catalog(&paths).unwrap();
        assert_eq!(before, None);
        input.api = Some(ProviderApi::Responses("private/infer".into()));
        let concurrent = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(paths.user_model_catalog(), &concurrent.serialized).unwrap();
        input.api = None;
        let prepared =
            prepare_custom_provider_from_source(&paths, &bundled, &input, before.as_deref())
                .unwrap();
        assert_eq!(prepared.catalog.provider("lab").unwrap().api, None);
        assert!(prepared.new_endpoint);
        assert!(verify_setup_route(&catalog_for(&paths).unwrap(), "lab", true, "new").is_err());
        assert_eq!(
            read_custom_catalog(&paths).unwrap(),
            Some(concurrent.serialized)
        );
    }

    #[test]
    fn model_only_gateway_edits_round_trip_saved_api_and_aliases() {
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let bundled = load_model_catalog(None).unwrap();
        let base = "https://gateway.example.invalid/v1/";
        let remote = "gpt-5.4-mini";
        let mut input = custom_input("lab", base, &[remote]);
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let mut overlay: ModelCatalog = toml::from_str(&first.serialized).unwrap();
        let alias = first.selected_model(remote);
        assert_eq!(alias, "lab/gpt-5.4-mini");
        overlay.models[0].max_input = std::num::NonZeroU32::new(8192);
        input.model_ids.insert(0, "another".to_owned());
        for api in [
            ProviderApi::Responses("tenant/infer".into()),
            ProviderApi::ChatCompletions("/custom/chat/".into()),
            ProviderApi::Responses("/".into()),
        ] {
            overlay.providers[0].api = Some(api.clone());
            let original = toml::to_string(&overlay).unwrap();
            fs::write(paths.user_model_catalog(), &original).unwrap();
            let edit = prepare_custom_provider(&paths, &bundled, &input).unwrap();
            assert!(!edit.new_endpoint);
            assert_eq!(edit.selected_model(remote), alias);
            assert_eq!(
                edit.catalog.provider("lab").unwrap().api.as_ref(),
                Some(&api)
            );
            assert_eq!(
                fs::read_to_string(paths.user_model_catalog()).unwrap(),
                original
            );
            fs::write(paths.user_model_catalog(), &edit.serialized).unwrap();
            let reload = catalog_for(&paths).unwrap();
            assert_eq!(reload.provider("lab"), edit.catalog.provider("lab"));
            assert_eq!(reload.model(alias).unwrap().input_window(), 8192);
            assert_eq!(reload.model(remote), bundled.model(remote));
        }
    }

    #[test]
    fn unreviewed_api_replacement_fails_before_any_write() {
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let bundled = load_model_catalog(None).unwrap();
        let input = custom_input("lab", "https://gateway.example.invalid/v1", &["m"]);
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let mut overlay: ModelCatalog = toml::from_str(&first.serialized).unwrap();
        overlay.providers[0].api = Some(ProviderApi::Responses("private-route".into()));
        for change in [
            "base",
            "env",
            "kind",
            "protocol",
            "path",
            "duplicate",
            "case",
        ] {
            let mut current = overlay.clone();
            let row = &mut current.providers[0];
            match change {
                "base" => row.base_url.push_str("/other"),
                "env" => row.api_key_env = "PRIVATE_BINDING".into(),
                "kind" => {
                    row.kind = ProviderKind::Anthropic;
                    row.api = Some(ProviderApi::Messages("private-route".into()));
                }
                "protocol" => row.api = Some(ProviderApi::Messages("private-route".into())),
                "path" => row.api = Some(ProviderApi::Responses("../private-route".into())),
                "case" => row.id = "LAB".into(),
                _ => current.providers.push(overlay.providers[0].clone()),
            }
            let original = toml::to_string(&current).unwrap();
            fs::write(paths.user_model_catalog(), &original).unwrap();
            let error = prepare_custom_provider(&paths, &bundled, &input).unwrap_err();
            for hidden in ["private-route", "PRIVATE_BINDING", "gateway.example"] {
                assert!(!error.contains(hidden), "{change}");
            }
            assert_eq!(
                fs::read_to_string(paths.user_model_catalog()).unwrap(),
                original
            );
        }
    }

    #[test]
    fn explicit_gateway_api_validates_the_protocol_and_relative_request_path() {
        use serde_json::json;
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let payload = |api| {
            json!({
                "id":"lab", "baseUrl":"https://gateway.example.invalid/root",
                "modelIds":["m"], "api":api
            })
        };
        for api in [
            json!({"protocol":"unknown","path":"private"}),
            json!({"protocol":"responses"}),
            json!({"protocol":"responses","path":"private","url":"private"}),
            json!({"protocol":"chat_completions","path":42}),
        ] {
            assert!(serde_json::from_value::<CustomProviderInput>(payload(api)).is_err());
        }
        for (protocol, path) in [
            ("messages", "private"),
            ("responses", ""),
            ("responses", "/../private"),
            ("chat_completions", "https://private.example"),
            ("chat_completions", "query?private"),
        ] {
            let input: CustomProviderInput =
                serde_json::from_value(payload(json!({"protocol":protocol, "path":path}))).unwrap();
            let error = prepare_custom_provider(&paths, &bundled, &input).unwrap_err();
            assert!(!error.contains("private"));
        }
        assert!(!paths.user_model_catalog().exists());
    }

    #[test]
    fn explicit_gateway_api_changes_rebind_and_do_not_reuse_prompt_caps() {
        use serde_json::json;
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let bundled = load_model_catalog(None).unwrap();
        let mut input: CustomProviderInput = serde_json::from_value(json!({
            "id":"lab", "baseUrl":"https://gateway.example.invalid/root", "modelIds":["m"],
            "api":{"protocol":"responses","path":"tenant/infer"},
            "modelSettings":[{"id":"m","maxInput":4096}]
        }))
        .unwrap();
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        assert!(first.new_endpoint);
        fs::write(paths.user_model_catalog(), &first.serialized).unwrap();
        let saved = catalog_for(&paths).unwrap();
        assert_eq!(saved.provider("lab").unwrap().api, input.api);
        input.model_settings.clear();
        let same = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        assert!(!same.new_endpoint);
        assert_eq!(same.catalog.model("m").unwrap().input_window(), 4096);

        for api in [
            ProviderApi::Responses("tenant/other".into()),
            ProviderApi::ChatCompletions("tenant/infer".into()),
        ] {
            input.api = Some(api);
            let changed = prepare_custom_provider(&paths, &bundled, &input).unwrap();
            assert!(changed.new_endpoint);
            assert_eq!(changed.catalog.model("m").unwrap().max_input, None);
            assert_eq!(changed.catalog.provider("lab").unwrap().api, input.api);
        }
        let mut legacy: ModelCatalog = toml::from_str(&first.serialized).unwrap();
        legacy.providers[0].api = None;
        fs::write(
            paths.user_model_catalog(),
            toml::to_string(&legacy).unwrap(),
        )
        .unwrap();
        let explicit = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        assert!(explicit.new_endpoint);
        assert_eq!(explicit.catalog.model("m").unwrap().max_input, None);
    }

    #[test]
    fn gateway_setup_held_credentials_never_follow_an_unreviewed_binding() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let auth = paths.auth_store();
        let first = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("gateway", "http://localhost:1234/v1", &["custom"]),
        )
        .unwrap();
        let provider = first.catalog.provider("gateway").unwrap();
        first
            .check_key_binding(&auth, provider, None, |_| None)
            .unwrap();
        let environment =
            |name: &str| (name == "GATEWAY_API_KEY").then(|| "sensitive-value".to_owned());
        let error = first
            .check_key_binding(&auth, provider, None, environment)
            .unwrap_err();
        assert!(!error.contains("sensitive-value"));
        auth.save_api_key("gateway", CUSTOM_LOCAL_KEY_PLACEHOLDER)
            .unwrap();
        let saved = auth.load().unwrap();
        first
            .check_key_binding(&auth, provider, saved.providers.get("gateway"), |_| None)
            .unwrap();
        auth.save_profile("gateway", "personal", "different-value")
            .unwrap();
        auth.save_profile("gateway", "local", CUSTOM_LOCAL_KEY_PLACEHOLDER)
            .unwrap();
        let saved = auth.load().unwrap();
        assert!(first
            .check_key_binding(&auth, provider, saved.providers.get("gateway"), |_| None)
            .is_err());
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(paths.user_model_catalog(), &first.serialized).unwrap();
        let same = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("gateway", "http://localhost:1234/v1/", &["changed"]),
        )
        .unwrap();
        same.check_key_binding(&auth, provider, saved.providers.get("gateway"), environment)
            .unwrap();
        let other = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("gateway", "http://localhost:1234/v2", &["changed"]),
        )
        .unwrap();
        assert!(other
            .check_key_binding(
                &auth,
                other.catalog.provider("gateway").unwrap(),
                saved.providers.get("gateway"),
                |_| None
            )
            .is_err());
    }

    #[test]
    fn custom_provider_validation_normalizes_fields_and_rejects_bad_input() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).expect("bundled catalog");
        let prepared = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input(
                "  Ollama  ",
                " http://localhost:11434/v1/ ",
                &["llama3.1:8b", "llama3.1:8b", " qwen2.5-coder:32b "],
            ),
        )
        .expect("valid custom provider");
        assert_eq!(prepared.id, "ollama");
        assert_eq!(prepared.base_url, "http://localhost:11434/v1");
        assert_eq!(prepared.api_key_env, "OLLAMA_API_KEY");
        assert_eq!(prepared.model_ids, ["llama3.1:8b", "qwen2.5-coder:32b"]);
        assert_eq!(prepared.context_window, 128_000);
        let model = prepared
            .catalog
            .model("llama3.1:8b")
            .expect("custom model in merged catalog");
        assert_eq!(model.provider, "ollama");
        assert_eq!(model.context_window, 128_000);
        assert_eq!(model.max_output, 32_000);
        assert!(!model.supports_thinking);
        assert_eq!(
            prepared
                .catalog
                .provider("ollama")
                .expect("custom provider")
                .base_url,
            "http://localhost:11434/v1"
        );
        // Bundled providers remain in the merged catalog and are not persisted in the overlay.
        assert!(prepared.catalog.provider("anthropic").is_some());
        let overlay: ModelCatalog = toml::from_str(&prepared.serialized).expect("overlay parses");
        assert_eq!(overlay.providers.len(), 1);
        assert!(overlay.provider("anthropic").is_none());

        // Explicit context window + custom id with underscore; https + key.
        let mut keyed = custom_input("my_gateway", "https://api.example.com/v1", &["m1", "m2"]);
        keyed.context_window = Some(65_536);
        keyed.api_key = Some(" sk-ignored-by-prepare ".to_owned());
        let prepared = prepare_custom_provider(&paths, &bundled, &keyed).expect("keyed custom");
        assert_eq!(prepared.id, "my_gateway");
        assert_eq!(prepared.api_key_env, "MY_GATEWAY_API_KEY");
        assert_eq!(prepared.context_window, 65_536);
        assert_eq!(prepared.catalog.model("m1").expect("m1").max_output, 16_384);

        // Built-in ids cannot be shadowed.
        let error = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("google", "http://localhost:1234/v1", &["m"]),
        )
        .expect_err("built-in collision");
        assert!(error.contains("built-in provider"), "{error}");
        // Bad ids.
        for bad in ["", "bad id!", "-leading", "x".repeat(41).as_str()] {
            let error = prepare_custom_provider(
                &paths,
                &bundled,
                &custom_input(bad, "http://localhost:1234/v1", &["m"]),
            )
            .expect_err("bad id");
            assert!(
                error.contains("provider ID") || error.contains("Provider ID"),
                "{bad:?}: {error}"
            );
        }
        // Bad URLs: scheme, whitespace, missing host.
        for bad in [
            "",
            "ftp://example.com/v1",
            "http://",
            "not a url",
            "http://local host/v1",
        ] {
            let error =
                prepare_custom_provider(&paths, &bundled, &custom_input("local", bad, &["m"]))
                    .expect_err("bad url");
            assert!(
                error.contains("base URL") || error.contains("URL") || error.contains("http"),
                "{bad:?}: {error}"
            );
        }
        // Missing/empty model ids, whitespace in ids, bad context window.
        let error = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("local", "http://localhost:1234/v1", &[]),
        )
        .expect_err("empty models");
        assert!(error.contains("at least one model ID"), "{error}");
        let error = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("local", "http://localhost:1234/v1", &["bad model"]),
        )
        .expect_err("space in model id");
        assert!(error.contains("cannot contain spaces"), "{error}");
        let mut bad_context = custom_input("local", "http://localhost:1234/v1", &["m"]);
        bad_context.context_window = Some(10);
        let error =
            prepare_custom_provider(&paths, &bundled, &bad_context).expect_err("bad context");
        assert!(error.contains("1,024"), "{error}");
        // Validation never writes the overlay.
        assert!(!paths.user_model_catalog().exists());
    }

    #[test]
    fn reviewed_gateway_constraints_are_bound_to_the_wire_id_across_aliases_and_reload() {
        use opencode_core::{ImageInput, PdfInput};
        use serde_json::json;
        let (_root, workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let input = serde_json::from_value::<CustomProviderInput>(json!({
            "id":"reviewed", "baseUrl":"https://example.test/v1","apiKey":"never-serialize",
            "modelIds":["gpt-6.3-astra", "vendor/direct", "manual", "default-reasoning", "levels"],
            "contextWindow": 40_000,
            "modelSettings":[
              {"id":"vendor/direct","contextWindow":8192,"tools":false,"vision":false,
               "pdf":false,"reasoning":false},
              {"id":"levels","efforts":["low","xhigh"]},
              {"id":"default-reasoning","reasoning":true},
              {"id":"gpt-6.3-astra","contextWindow":262144,"maxOutput":32768,
               "tools":true,"vision":true,"pdf":true,"reasoning":true,"efforts":["high","minimal"]}
            ]
        }))
        .unwrap();
        let prepared = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        assert!(!prepared.serialized.contains("never-serialize"));
        assert!(!paths.user_model_catalog().exists());
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(paths.user_model_catalog(), &prepared.serialized).unwrap();
        let catalog = catalog_for(&paths).unwrap();
        assert_eq!(
            catalog.model("gpt-6.3-astra"),
            bundled.model("gpt-6.3-astra")
        );
        let active = catalog.model("reviewed/gpt-6.3-astra").unwrap();
        assert_eq!(
            (active.context_window, active.max_output),
            (262_144, 32_768)
        );
        assert_eq!(active.supports_tools, Some(true));
        assert!(active.supports_thinking);
        assert_eq!(
            active.reasoning_efforts(),
            [ReasoningEffort::Minimal, ReasoningEffort::High]
        );
        assert_eq!(
            active.input_media.as_ref().unwrap().pdf,
            Some(PdfInput::Gateway)
        );
        assert!(active
            .input_media
            .as_ref()
            .unwrap()
            .images
            .as_ref()
            .unwrap()
            .contains(&ImageInput::Webp));
        let direct = catalog.model("vendor/direct").unwrap();
        assert_eq!((direct.context_window, direct.max_output), (8192, 2048));
        assert_eq!(direct.supports_tools, Some(false));
        assert!(!direct
            .input_media
            .as_ref()
            .unwrap()
            .permits_image("image/png"));
        assert_eq!(
            direct.input_media.as_ref().unwrap().pdf,
            Some(PdfInput::Unsupported)
        );
        let dto = crate::dto::ModelDto::from(direct);
        assert_eq!(dto.supports_tools, Some(false));
        assert!(dto.pricing_unknown);
        let manual = catalog.model("manual").unwrap();
        assert_eq!((manual.context_window, manual.max_output), (40_000, 10_000));
        assert_eq!(manual.supports_tools, None);
        assert_eq!(manual.input_media, None);
        assert_eq!(manual.reasoning_efforts, None);
        let defaults = catalog.model("default-reasoning").unwrap();
        assert!(defaults.supports_thinking);
        assert!(defaults.reasoning_efforts().is_empty());
        let levels = catalog.model("levels").unwrap();
        assert!(levels.supports_thinking);
        assert_eq!(
            levels.reasoning_efforts(),
            [ReasoningEffort::Low, ReasoningEffort::XHigh]
        );
        let info = build_setup_info(&paths, &workspace, |_| None).unwrap();
        let provider = info
            .providers
            .iter()
            .find(|item| item.id == "reviewed")
            .unwrap();
        assert!(!provider.models.iter().any(|item| item.free));
        assert_eq!(
            provider
                .models
                .iter()
                .find(|item| item.id == "vendor/direct")
                .unwrap()
                .supports_tools,
            Some(false)
        );
    }

    #[test]
    fn reviewed_gateway_settings_reject_invalid_limits_unselected_ids_billing_and_routing() {
        use serde_json::json;
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        let mut input = custom_input("mine", "https://example.test/v1", &["a", "b"]);
        for value in [
            json!([{"id":"b","tools":true},{"id":"b","tools":false}]),
            json!([{"id":"unticked","tools":true}]),
            json!([{"id":" a","tools":true}]),
            json!([{"id":"mine/a","tools":true}]),
            json!([{"id":"a","contextWindow":1023}]),
            json!([{"id":"a","contextWindow":10_000_001}]),
            json!([{"id":"a","maxOutput":0}]),
            json!([{"id":"a","maxInput":0}]),
            json!([{"id":"mine/a","maxInput":4096}]),
            json!([{"id":"a","maxOutput":128_001}]),
            json!([{"id":"a","contextWindow":10_000_000,"maxOutput":1_000_001}]),
            json!([{"id":"a","contextWindow":4096,"maxOutput":4097}]),
            json!([{"id":"a","reasoning":false,"efforts":["low"]}]),
            json!([{"id":"a","efforts":["low","low"]}]),
            json!([{"id":"a","efforts":["persistent"]}]),
        ] {
            input.model_settings = serde_json::from_value(value.clone()).unwrap();
            assert!(
                prepare_custom_provider(&paths, &bundled, &input).is_err(),
                "{value}"
            );
        }
        for value in [
            json!({"id":"a","outputCostPerMtok":1}),
            json!({"id":"a","baseUrl":"https://example.test"}),
            json!({"id":"a","apiKey":"private"}),
            json!({"id":"a","upstream":"unselected"}),
            json!({"id":"a","efforts":["malformed"]}),
            json!({"id":"a","maxOutput":1.5}),
            json!({"id":"a","maxInput":42.5}),
            json!({"id":"a","maxInput":-1}),
            json!({"id":"a","maxInput":"8192"}),
            json!({"id":"a","maxInput":4_294_967_296_u64}),
        ] {
            assert!(serde_json::from_value::<CustomModelSettings>(value).is_err());
        }
        assert!(!paths.user_model_catalog().exists());
    }

    #[test]
    fn reviewed_input_limits_follow_remote_ids_and_never_widen_saved_caps() {
        use serde_json::json;
        let (_dir, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let catalog = load_model_catalog(None).unwrap();
        let endpoint = "http://localhost:1234/v1";
        let remote = "gpt-5.4-mini";
        let mut input = custom_input("mine", endpoint, &[remote, "local", "manual"]);
        input.model_settings = serde_json::from_value(json!([
            {"id":"local","contextWindow":8192,"maxInput":32000},
            {"id":remote,"contextWindow":131072,"maxInput":8192,"maxOutput":16384}
        ]))
        .unwrap();
        let first = prepare_custom_provider(&paths, &catalog, &input).unwrap();
        let alias = first.selected_model(remote);
        assert_eq!(alias, "mine/gpt-5.4-mini");
        fs::write(paths.user_model_catalog(), &first.serialized).unwrap();
        let loaded = catalog_for(&paths).unwrap();
        let model = loaded.model(alias).unwrap();
        assert_eq!(
            (model.context_window, model.input_window(), model.max_output),
            (131072, 8192, 16384)
        );
        assert_eq!(loaded.model(remote), catalog.model(remote));
        let local = loaded.model("local").unwrap();
        assert_eq!(local.max_input.unwrap().get(), 32000);
        assert_eq!(local.input_window(), 8192);
        assert_eq!(loaded.model("manual").unwrap().max_input, None);

        input.model_ids.reverse();
        input.model_settings = serde_json::from_value(json!([
            {"id":remote,"maxInput":64000},
            {"id":"local","maxInput":512},
            {"id":"manual","maxInput":u32::MAX}
        ]))
        .unwrap();
        let edit = prepare_custom_provider(&paths, &catalog, &input).unwrap();
        let saved: ModelCatalog = toml::from_str(&edit.serialized).unwrap();
        assert_eq!(saved.model(alias).unwrap().input_window(), 8192);
        assert_eq!(saved.model("local").unwrap().input_window(), 512);
        assert_eq!(
            saved.model("manual").unwrap().max_input.unwrap().get(),
            u32::MAX
        );
        input.base_url = "http://localhost:4321/v1".to_owned();
        let redirected = prepare_custom_provider(&paths, &catalog, &input).unwrap();
        assert_eq!(
            redirected.catalog.model(alias).unwrap().input_window(),
            64000
        );
        assert_eq!(
            fs::read_to_string(paths.user_model_catalog()).unwrap(),
            first.serialized
        );
    }

    #[test]
    fn same_gateway_partial_edits_keep_unmentioned_limits_and_restrictions() {
        use opencode_core::{EditTools, PdfInput, ReasoningEffort, RecordingInput};
        use serde_json::json;
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let bundled = load_model_catalog(None).unwrap();
        let remote = "gpt-5.4-mini";
        let mut input = custom_input("lab", "https://gateway.example.invalid/v1", &[remote]);
        input.api = Some(ProviderApi::Responses("tenant/infer".into()));
        input.model_settings = serde_json::from_value(json!([{
            "id":remote, "contextWindow":49152, "maxInput":20000, "maxOutput":15360,
            "tools":false, "vision":false, "pdf":false, "efforts":["medium"]
        }]))
        .unwrap();
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let alias = first.selected_model(remote);
        let mut rows: ModelCatalog = toml::from_str(&first.serialized).unwrap();
        let old = &mut rows.models[0];
        old.reasoning_efforts
            .as_mut()
            .unwrap()
            .push(ReasoningEffort::Persistent);
        old.edit_tools = Some(EditTools::Patch);
        old.input_cost_per_mtok = 3.5;
        let media = old.input_media.as_mut().unwrap();
        media.max_images = std::num::NonZeroUsize::new(2);
        media.recordings = Some(RecordingInput::Audio);
        let path = paths.user_model_catalog();
        fs::write(&path, toml::to_string(&rows).unwrap()).unwrap();
        let loaded = catalog_for(&paths).unwrap();

        input.model_ids.insert(0, "other".into());
        input.model_settings.clear();
        let same = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let model = same.catalog.model(alias).unwrap();
        assert_eq!(Some(model), loaded.model(alias));
        assert_eq!(model.supports_tools, Some(false));
        assert!(model
            .reasoning_efforts()
            .contains(&ReasoningEffort::Persistent));
        assert_eq!(model.input_media.as_ref().unwrap().recordings, None);
        assert_eq!(same.catalog.model("other").unwrap().supports_tools, None);

        input.context_window = Some(12288);
        input.model_settings = serde_json::from_value(json!([{
            "id":remote, "pdf":true, "tools":true, "reasoning":false
        }]))
        .unwrap();
        let edit = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let updated = edit.catalog.model(alias).unwrap();
        assert_eq!(updated.context_window, 12288);
        assert_eq!(updated.max_output, 12288);
        assert_eq!(updated.max_input.unwrap().get(), 20000);
        assert_eq!(updated.input_window(), 12288);
        assert_eq!(updated.supports_tools, Some(true));
        assert!(!updated.supports_thinking);
        assert!(updated.reasoning_efforts().is_empty());
        let media = updated.input_media.as_ref().unwrap();
        assert_eq!(media.pdf, Some(PdfInput::Gateway));
        assert!(media.images.as_ref().unwrap().is_empty());
        assert_eq!(media.max_images.unwrap().get(), 2);

        fs::write(&path, &edit.serialized).unwrap();
        input.context_window = None;
        input.model_settings = serde_json::from_value(json!([{
            "id":remote, "contextWindow":8192, "maxOutput":2048, "vision":true
        }]))
        .unwrap();
        let next = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let model = next.catalog.model(alias).unwrap();
        assert_eq!((model.context_window, model.max_output), (8192, 2048));
        assert!(model.reasoning_efforts().is_empty());
        let media = model.input_media.as_ref().unwrap();
        assert!(media.permits_image("image/png"));
        assert_eq!(media.pdf, Some(PdfInput::Gateway));
        fs::write(&path, &next.serialized).unwrap();
        assert_eq!(catalog_for(&paths).unwrap().model(alias), Some(model));
    }

    #[test]
    fn gateway_edits_do_not_transfer_or_revive_removed_capabilities() {
        use serde_json::json;
        let (_root, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let bundled = load_model_catalog(None).unwrap();
        let mut input = custom_input("lab", "https://gateway.example.invalid/v1", &["before"]);
        input.api = Some(ProviderApi::Responses("tenant/infer".into()));
        input.model_settings = serde_json::from_value(json!([{
            "id":"before", "contextWindow":8192, "maxOutput":2048,
            "tools":false, "vision":true, "pdf":true, "efforts":["medium"]
        }]))
        .unwrap();
        let first = prepare_custom_provider(&paths, &bundled, &input).unwrap();
        let path = paths.user_model_catalog();
        fs::write(&path, &first.serialized).unwrap();
        input.model_settings.clear();
        for change in ["base", "path", "protocol", "id"] {
            let mut edit = input.clone();
            match change {
                "base" => edit.base_url.push_str("/other"),
                "path" => edit.api = Some(ProviderApi::Responses("other".into())),
                "protocol" => edit.api = Some(ProviderApi::ChatCompletions("tenant/infer".into())),
                _ => edit.model_ids[0] = "after".into(),
            }
            let next = prepare_custom_provider(&paths, &bundled, &edit).unwrap();
            let model = next.catalog.model(&edit.model_ids[0]).unwrap();
            assert_eq!(model.context_window, 128000, "{change}");
            assert_eq!(model.max_output, 32000, "{change}");
            assert_eq!(model.supports_tools, None, "{change}");
            assert_eq!(model.input_media, None, "{change}");
            assert_eq!(model.reasoning_efforts, None, "{change}");
            if change == "id" {
                fs::write(&path, &next.serialized).unwrap();
                let restored = prepare_custom_provider(&paths, &bundled, &input).unwrap();
                let fresh = restored.catalog.model("before").unwrap();
                assert_eq!(fresh.input_media, None);
                assert_eq!(fresh.supports_tools, None);
                assert_eq!(fresh.reasoning_efforts, None);
            }
        }
    }

    #[test]
    fn independent_input_limit_survives_only_same_gateway_and_remote_id() {
        let (_dir, _workspace, paths) = workspace_fixture();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let base = load_model_catalog(None).unwrap();
        let id = "gpt-5.4-mini";
        let gateway = "http://localhost:1234/v1";
        let custom = custom_input("mine", gateway, &[id, "own"]);
        let first = prepare_custom_provider(&paths, &base, &custom).unwrap();
        let alias = first.selected_model(id);
        assert_eq!(alias, "mine/gpt-5.4-mini");
        assert_eq!(first.catalog.model(alias).unwrap().max_input, None);
        let mut saved: ModelCatalog = toml::from_str(&first.serialized).unwrap();
        for model in &mut saved.models {
            assert_eq!(model.provider, "mine");
            model.max_input =
                std::num::NonZeroU32::new(if model.id == alias { 20_000 } else { 30_000 });
        }
        let path = paths.user_model_catalog();
        fs::write(&path, toml::to_string(&saved).unwrap()).unwrap();
        let mut edit = custom_input("mine", "http://localhost:1234/v1/", &["new", "own", id]);
        edit.context_window = Some(24_000);
        let next = prepare_custom_provider(&paths, &base, &edit).unwrap();
        assert_eq!(next.catalog.model(alias).unwrap().input_window(), 20_000);
        assert_eq!(next.catalog.model("own").unwrap().input_window(), 24_000);
        assert_eq!(next.catalog.model("new").unwrap().max_input, None);
        assert_eq!(next.catalog.model(id).unwrap().input_window(), 272_000);
        let persisted: ModelCatalog = toml::from_str(&next.serialized).unwrap();
        assert_eq!(
            persisted.model("own").unwrap().max_input.unwrap().get(),
            30_000
        );
        edit.base_url = "http://localhost:2345/v1".into();
        let changed = prepare_custom_provider(&paths, &base, &edit).unwrap();
        assert!(changed
            .catalog
            .models
            .iter()
            .filter(|m| m.provider == "mine")
            .all(|m| m.max_input.is_none()));
        saved.providers[0]
            .model_aliases
            .insert("own".into(), "old-remote".into());
        fs::write(&path, toml::to_string(&saved).unwrap()).unwrap();
        let swapped = prepare_custom_provider(&paths, &base, &custom).unwrap();
        let other = swapped.selected_model("own");
        assert_ne!(other, "own");
        assert_eq!(swapped.catalog.model(other).unwrap().max_input, None);
        let raw = toml::to_string(&saved)
            .unwrap()
            .replace("max_input = 30000", "max_input = 0");
        assert!(raw.contains("max_input = 0"));
        fs::write(&path, &raw).unwrap();
        assert!(prepare_custom_provider(&paths, &base, &custom).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
    }

    #[test]
    fn gateway_aliases_preserve_bundled_and_custom_routes_across_reload_and_edits() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let base = "http://localhost:1234/v1";
        let model = "gpt-6.3-astra";
        let first = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input(
                "first",
                base,
                &[model, "custom", "vendor/literal", "openai/gpt-6.3-astra"],
            ),
        )
        .unwrap();
        assert_eq!(first.selected_model(model), "first/gpt-6.3-astra");
        assert_eq!(
            first.selected_model("openai/gpt-6.3-astra"),
            "first/openai/gpt-6.3-astra"
        );
        assert_eq!(first.selected_model("vendor/literal"), "vendor/literal");
        fs::write(paths.user_model_catalog(), &first.serialized).unwrap();
        let second = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("second", base, &[model, "custom", "vendor/literal"]),
        )
        .unwrap();
        assert_eq!(second.selected_model(" custom "), "second/custom");
        fs::write(paths.user_model_catalog(), &second.serialized).unwrap();
        let loaded = catalog_for(&paths).unwrap();
        assert_eq!(loaded.model(model), bundled.model(model));
        assert_eq!(loaded.model("custom").unwrap().provider, "first");
        assert_eq!(loaded.model("second/custom").unwrap().provider, "second");
        assert_eq!(
            loaded.model("second/vendor/literal").unwrap().provider,
            "second"
        );
        for name in ["first", "second"] {
            let local = format!("{name}/{model}");
            assert_eq!(loaded.provider(name).unwrap().model_aliases[&local], model);
            assert_eq!(
                validate_provider_model(&loaded, name, &local)
                    .unwrap()
                    .1
                    .provider,
                name
            );
        }
        assert!(validate_provider_model(&loaded, "second", "first/gpt-6.3-astra").is_err());
        let other = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("first", base, &["replacement"]),
        )
        .unwrap();
        fs::write(paths.user_model_catalog(), &other.serialized).unwrap();
        let again = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("second", base, &["custom", model]),
        )
        .unwrap();
        assert_eq!(again.selected_model("custom"), "second/custom");
        assert!(again.catalog.model("custom").is_none());
        assert_eq!(again.catalog.model(model), bundled.model(model));
        assert!(!toml::to_string(&bundled).unwrap().contains("model_aliases"));
    }

    #[test]
    fn gateway_aliases_reject_ambiguous_routes_and_shared_environment_keys_without_writes() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let base = "http://localhost:1234/v1";
        let first = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("local-lab", base, &["shared", "second/blocked"]),
        )
        .unwrap();
        fs::write(paths.user_model_catalog(), &first.serialized).unwrap();
        for (provider, ids) in [
            ("local_lab", vec!["sample"]),
            ("meta-model", vec!["sample"]),
            ("second", vec!["shared", "second/shared"]),
            ("second", vec!["blocked"]),
        ] {
            let error =
                prepare_custom_provider(&paths, &bundled, &custom_input(provider, base, &ids))
                    .unwrap_err();
            assert!(
                error.contains("key environment variable") || error.contains("existing route"),
                "{error}"
            );
            assert_eq!(
                fs::read_to_string(paths.user_model_catalog()).unwrap(),
                first.serialized
            );
        }
    }

    #[test]
    fn gateway_aliases_keep_existing_manual_overrides_on_the_same_provider() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let base = "http://localhost:1234/v1";
        let legacy = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("legacy", base, &["my-legacy-model"]),
        )
        .unwrap();
        let overlay = legacy
            .serialized
            .replace("my-legacy-model", "gpt-6.3-astra");
        fs::write(paths.user_model_catalog(), &overlay).unwrap();
        let resaved = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("legacy", base, &["gpt-6.3-astra"]),
        )
        .unwrap();
        assert_eq!(resaved.selected_model("gpt-6.3-astra"), "gpt-6.3-astra");
        assert_eq!(
            resaved.catalog.model("gpt-6.3-astra").unwrap().provider,
            "legacy"
        );
        assert!(!resaved.serialized.contains("model_aliases"));
    }

    #[test]
    fn environment_only_gateway_cannot_be_replaced_by_a_local_key_form() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).unwrap();
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        let path = paths.user_model_catalog();
        let source = r#"
[[providers]]
id="secure-team"
kind="openai_compat"
base_url="https://example.invalid/v1"
api_key_env="SECURE_TEAM_API_KEY"
env_only=true
[[models]]
id="team-model"
provider="secure-team"
context_window=8192
max_output=2048
"#;
        fs::write(&path, source).unwrap();
        let edit = custom_input("secure-team", "https://example.invalid/v1", &["team-model"]);
        assert!(
            matches!(prepare_custom_provider(&paths,&bundled,&edit),Err(reason) if reason.contains("environment credentials only"))
        );
        let another = custom_input("local-team", "http://127.0.0.1:11434/v1", &["local-model"]);
        let result = prepare_custom_provider(&paths, &bundled, &another).unwrap();
        let catalog: ModelCatalog = toml::from_str(&result.serialized).unwrap();
        assert!(catalog.provider("secure-team").unwrap().env_only);
        assert!(!catalog.provider("local-team").unwrap().env_only);
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[test]
    fn prepare_custom_provider_preserves_other_custom_entries_and_replaces_same_id() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).expect("bundled catalog");
        fs::create_dir_all(&paths.global_config_dir).expect("config dir");
        fs::write(
            paths.user_model_catalog(),
            "[[providers]]\nid = \"existing\"\nkind = \"openai_compat\"\nbase_url = \"http://localhost:9999/v1\"\napi_key_env = \"EXISTING_API_KEY\"\n\n[[models]]\nid = \"existing-model\"\nprovider = \"existing\"\ncontext_window = 8000\nmax_output = 2000\n",
        )
        .expect("seed overlay");

        let first = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input(
                "ollama",
                "http://localhost:11434/v1",
                &["llama3.1:8b", "qwen2.5-coder:32b"],
            ),
        )
        .expect("first custom");
        fs::write(paths.user_model_catalog(), &first.serialized).expect("write overlay");
        let merged: ModelCatalog = toml::from_str(&first.serialized).expect("overlay parses");
        assert!(
            merged.provider("existing").is_some(),
            "unrelated custom provider preserved"
        );
        assert!(
            merged.model("existing-model").is_some(),
            "unrelated custom model preserved"
        );
        assert!(merged.provider("ollama").is_some());

        // Re-saving the same id replaces only its provider/models; a third custom provider is added alongside.
        let updated = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("ollama", "https://new.example.com/v1", &["new-model"]),
        )
        .expect("update custom");
        let overlay: ModelCatalog = toml::from_str(&updated.serialized).expect("parses");
        let ollama_providers: Vec<_> = overlay
            .providers
            .iter()
            .filter(|p| p.id == "ollama")
            .collect();
        assert_eq!(ollama_providers.len(), 1);
        assert_eq!(ollama_providers[0].base_url, "https://new.example.com/v1");
        assert!(
            overlay.model("llama3.1:8b").is_none(),
            "old models of the replaced custom provider removed"
        );
        assert!(overlay.model("new-model").is_some());
        assert!(overlay.provider("existing").is_some());
        assert!(overlay.model("existing-model").is_some());

        let third = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("my-gateway", "https://gw.example.com/v1", &["gw-model"]),
        )
        .expect("third custom");
        let overlay: ModelCatalog = toml::from_str(&third.serialized).expect("parses");
        assert_eq!(overlay.providers.len(), 3);
        assert!(overlay.provider("existing").is_some());
        assert!(overlay.provider("ollama").is_some());
        assert!(overlay.provider("my-gateway").is_some());
    }

    #[test]
    fn provider_auth_env_aliases_match_the_active_setup_binding() {
        let (_root, _, paths) = workspace_fixture();
        let auth = paths.auth_store();
        let catalog = load_model_catalog(None).unwrap();
        for (id, alias) in [("google", "GOOGLE_API_KEY"), ("meta", "META_MODEL_API_KEY")] {
            let mut provider = catalog.provider(id).unwrap().clone();
            let foreign = |name: &str| (name == alias).then(|| "known-foreign".to_owned());
            assert_eq!(
                detect_key_source(&auth, &provider, &foreign).unwrap(),
                KeySource::Environment
            );
            provider.api_key_env = "PRIVATE_GATEWAY_KEY".into();
            assert_eq!(
                detect_key_source(&auth, &provider, &foreign).unwrap(),
                KeySource::Missing
            );
            auth.save_api_key(id, "profile").unwrap();
            assert_eq!(
                detect_key_source(&auth, &provider, &foreign).unwrap(),
                KeySource::Stored
            );
            assert_eq!(
                detect_key_source(&auth, &provider, &|name| {
                    assert_eq!(name, "PRIVATE_GATEWAY_KEY");
                    Some("proxy".into())
                })
                .unwrap(),
                KeySource::Environment
            );
        }
    }

    #[test]
    fn setup_info_includes_custom_providers_as_key_optional_and_detects_key_env_aliases() {
        let (_root, workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).expect("bundled catalog");
        let prepared = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input(
                "ollama",
                "http://localhost:11434/v1",
                &["llama3.1:8b", "qwen2.5-coder:32b"],
            ),
        )
        .expect("custom provider");
        fs::create_dir_all(&paths.global_config_dir).expect("config dir");
        fs::write(paths.user_model_catalog(), &prepared.serialized).expect("write overlay");

        let info = build_setup_info(&paths, &workspace, |_| None).expect("setup info");
        assert_eq!(info.providers.len(), 15, "14 bundled + custom ollama");
        let custom = info
            .providers
            .iter()
            .find(|p| p.id == "ollama")
            .expect("custom provider in setup info");
        assert_eq!(custom.label, "ollama");
        assert!(custom.custom);
        assert!(!custom.key_required);
        assert_eq!(custom.recommended_model, "llama3.1:8b");
        assert_eq!(custom.models.len(), 2);
        assert_eq!(custom.models[0].label, "llama3.1:8b");
        assert!(!custom.models[0].reasoning);
        assert_eq!(custom.key_source, KeySource::Missing);
        assert!(custom.key_url.is_none());
        // Every bundled provider (including OpenCode) requires a key; only the
        // custom local endpoint may be key-optional.
        assert!(info
            .providers
            .iter()
            .filter(|p| !p.custom)
            .all(|p| p.key_required));

        // The local placeholder (or a real key) satisfies detection later.
        paths
            .auth_store()
            .save_api_key("ollama", CUSTOM_LOCAL_KEY_PLACEHOLDER)
            .expect("save placeholder");
        let info =
            build_setup_info(&paths, &workspace, |_| None).expect("setup info with placeholder");
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "ollama")
                .expect("ollama")
                .key_source,
            KeySource::Stored
        );

        // Google accepts GOOGLE_API_KEY as an alias; Meta accepts META_MODEL_API_KEY.
        let info = build_setup_info(&paths, &workspace, |name| {
            (name == "GOOGLE_API_KEY").then(|| "AIza-alias".to_owned())
        })
        .expect("setup info alias");
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "google")
                .expect("google")
                .key_source,
            KeySource::Environment
        );
        let info = build_setup_info(&paths, &workspace, |name| {
            (name == "META_MODEL_API_KEY").then(|| "meta-alias".to_owned())
        })
        .expect("setup info meta alias");
        assert_eq!(
            info.providers
                .iter()
                .find(|p| p.id == "meta")
                .expect("meta")
                .key_source,
            KeySource::Environment
        );
    }

    #[test]
    fn validate_api_key_allows_missing_keys_only_for_optional_custom_providers() {
        let (_root, _workspace, paths) = workspace_fixture();
        let bundled = load_model_catalog(None).expect("bundled catalog");
        let prepared = prepare_custom_provider(
            &paths,
            &bundled,
            &custom_input("ollama", "http://localhost:11434/v1", &["llama3.1:8b"]),
        )
        .expect("custom");
        let custom_provider = prepared
            .catalog
            .provider("ollama")
            .expect("custom provider spec");
        let auth = paths.auth_store();
        // Missing key is fine for optional custom providers…
        assert_eq!(
            validate_api_key(&auth, custom_provider, None, false).expect("optional key"),
            None
        );
        // …but still required when the caller says the provider needs one.
        let error = validate_api_key(&auth, custom_provider, None, true).expect_err("required");
        assert!(error.contains("API key"), "{error}");
        // A pasted key is trimmed/returned for an optional provider too.
        assert_eq!(
            validate_api_key(&auth, custom_provider, Some("  sk-ollama  "), false).expect("pasted"),
            Some("sk-ollama".to_owned())
        );
        // Hosted bundled providers keep requiring a key (unchanged security).
        let anthropic = bundled.provider("anthropic").expect("anthropic");
        let error =
            validate_api_key(&auth, anthropic, None, true).expect_err("hosted key required");
        assert_eq!(error, "Paste your Anthropic API key to continue.");
    }

    #[test]
    fn validate_api_key_requires_a_real_key_for_opencode() {
        let (_root, _workspace, paths) = workspace_fixture();
        let catalog = catalog_for(&paths).expect("bundled catalog");
        let opencode = catalog.provider("opencode").expect("opencode provider");
        assert_eq!(opencode.id, "opencode");
        let auth = paths.auth_store();

        // OpenCode models require an OpenCode API key: there is no keyless
        // `public` fallback anymore (free usage is only inside OpenCode).
        let error =
            validate_api_key(&auth, opencode, None, true).expect_err("opencode key is required");
        assert!(error.contains("OpenCode API key"), "{error}");
        let error = validate_api_key(&auth, opencode, Some("   "), true)
            .expect_err("blank opencode key is required");
        assert!(error.contains("OpenCode API key"), "{error}");
        assert!(
            !paths.auth_file.exists(),
            "no key/public placeholder must be written without input"
        );

        // A real key is trimmed and returned for saving.
        let saved = validate_api_key(&auth, opencode, Some("  sk-opencode-real  "), true)
            .expect("real opencode key accepted");
        assert_eq!(saved.as_deref(), Some("sk-opencode-real"));
    }
}
