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

use std::fs;
use std::path::{Path, PathBuf};

use opencode_core::mode::AgentMode;
use opencode_core::model::{ModelCatalog, ModelSpec, ProviderSpec};
use opencode_core::provider::ReasoningEffort;
use opencode_integrations::config::{catalog_for, load_config, AuthStore, ConfigPaths};
use opencode_tui::runtime::canonicalize_workspace;
use serde::{Deserialize, Serialize};

/// Console page where an Anthropic API key can be created.
pub const ANTHROPIC_KEY_URL: &str = "https://console.anthropic.com/settings/keys";
/// Console page where an OpenAI API key can be created.
pub const OPENAI_KEY_URL: &str = "https://platform.openai.com/api-keys";

/// Permission defaults written on first-run setup when the global config has
/// no `[permissions]` table yet: the read-only discovery tools are allowed so
/// a first prompt does not stall on prompts, while `edit`, `shell` and
/// `webfetch` stay at their safe `ask` default so every mutation still gets an
/// explicit confirmation. Existing permission configuration is never touched.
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
    /// Stable catalog model id sent back to `complete_setup`.
    pub id: String,
    /// Friendly label derived from the catalog id (`claude-sonnet-4-5` →
    /// `Claude Sonnet 4.5`), falling back to the raw id.
    pub label: String,
    /// Context window size in tokens.
    pub context_window: u32,
}

/// One provider choice shown on the onboarding screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupProvider {
    /// Stable catalog provider id (`anthropic`, `openai`, ...).
    pub id: String,
    /// Friendly name (`Anthropic (Claude)`, `OpenAI (GPT)`).
    pub label: String,
    /// One-line description of what this provider is good for.
    pub description: String,
    /// Environment variable consulted before the auth file.
    pub env_var: String,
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
}

/// Everything the onboarding screen needs to render, returned by
/// `get_setup_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupInfo {
    /// Workspace the flow starts from: the live runtime workspace when one is
    /// running, otherwise the app's startup workspace.
    pub workspace_path: String,
    /// Effective configured model for `build` mode, when one is configured.
    pub configured_model: Option<String>,
    /// Provider to preselect: the configured model's provider, else the first
    /// provider with a detected key, else the first catalog provider.
    pub preferred_provider: Option<String>,
    /// Provider choices in catalog order.
    pub providers: Vec<SetupProvider>,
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

fn capitalize(token: &str) -> String {
    let mut characters = token.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => String::new(),
    }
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
    if env(&provider.api_key_env)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
    {
        return Ok(KeySource::Environment);
    }
    match auth.stored_api_key(&provider.id) {
        Ok(Some(_)) => Ok(KeySource::Stored),
        Ok(None) => Ok(KeySource::Missing),
        Err(error) => Err(format!("Could not read your saved credentials: {error}")),
    }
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
    let config = load_config(paths).map_err(|error| {
        format!("Could not read your current configuration: {error}. Fix or remove the file, then retry.")
    })?;
    let configured_model = config
        .model_id_for_mode(AgentMode::Build)
        .map(str::to_owned);
    let auth = paths.auth_store();

    let mut providers = Vec::with_capacity(catalog.providers.len());
    let mut keyed_provider: Option<String> = None;
    let mut first_provider: Option<String> = None;
    for provider in &catalog.providers {
        if first_provider.is_none() {
            first_provider = Some(provider.id.clone());
        }
        let key_source = detect_key_source(&auth, provider, &env)?;
        if key_source != KeySource::Missing && keyed_provider.is_none() {
            keyed_provider = Some(provider.id.clone());
        }
        let presentation = provider_presentation(&provider.id);
        let models: Vec<SetupModel> = catalog
            .models
            .iter()
            .filter(|model| model.provider == provider.id)
            .map(|model| SetupModel {
                id: model.id.clone(),
                label: model_label(&model.id),
                context_window: model.context_window,
            })
            .collect();
        let recommended_model = models
            .first()
            .map(|model| model.id.clone())
            .unwrap_or_default();
        providers.push(SetupProvider {
            id: provider.id.clone(),
            label: presentation.label,
            description: presentation.description,
            env_var: provider.api_key_env.clone(),
            key_source,
            key_url: presentation.key_url,
            key_placeholder: presentation.key_placeholder,
            recommended_model,
            models,
        });
    }

    let preferred_provider = configured_model
        .as_deref()
        .and_then(|model_id| catalog.model(model_id))
        .map(|model| model.provider.clone())
        .filter(|provider_id| catalog.provider(provider_id).is_some())
        .or(keyed_provider)
        .or(first_provider);

    Ok(SetupInfo {
        workspace_path: workspace_path.display().to_string(),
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
) -> Result<Option<String>, String> {
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(Some(key.to_owned()));
    }
    let short = provider_short_label(&provider_presentation(&provider.id).label);
    match auth.has_api_key_with_env(provider, |name| std::env::var(name).ok()) {
        Ok(true) => Ok(None),
        Ok(false) => Err(format!("Paste your {short} API key to continue.")),
        Err(error) => Err(format!("Could not read your saved API key: {error}")),
    }
}

/// Read the raw global config as a TOML table for an in-place update. A
/// missing file is an empty table; malformed TOML is a clean error so the
/// existing file is never overwritten or destroyed.
pub fn read_global_config(path: &Path) -> Result<toml::Table, String> {
    match fs::read_to_string(path) {
        Ok(source) => source.parse::<toml::Table>().map_err(|error| {
            format!(
                "Your existing config at `{}` could not be read: {error}. Fix or remove the file, then retry.",
                path.display()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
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
    let mut config = read_global_config(&paths.global_config)?;
    config.insert(
        "default_model".to_owned(),
        toml::Value::String(model.to_owned()),
    );
    let serialized = serialize_global_config(&config)?;
    write_global_config(&paths.global_config, &serialized)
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
    let mut config = read_global_config(&paths.global_config)?;
    config.insert(
        "reasoning_effort".to_owned(),
        toml::Value::String(effort.map_or("default", |value| value.as_str()).to_owned()),
    );
    let serialized = serialize_global_config(&config)?;
    write_global_config(&paths.global_config, &serialized)
}

/// Restore a global config file to a previously captured text snapshot
/// (T6.3 rollback when a runtime rebuild fails after a config write). A `None`
/// snapshot means the file did not exist before, so it is removed again.
pub fn restore_global_config(path: &Path, previous: Option<&str>) -> Result<(), String> {
    match previous {
        Some(text) => write_global_config(path, text),
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "Could not remove the config at `{}`: {error}",
                path.display()
            )),
        },
    }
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
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Could not create the config directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_owned());
    let temporary = path.with_file_name(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()));
    let result = fs::write(&temporary, serialized).and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "Could not write the config at `{}`: {error}",
            path.display()
        ));
    }
    Ok(())
}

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
        assert_eq!(ids, ["anthropic", "openai", "meta"]);

        let anthropic = &info.providers[0];
        assert_eq!(anthropic.label, "Anthropic (Claude)");
        assert_eq!(anthropic.env_var, "ANTHROPIC_API_KEY");
        assert_eq!(anthropic.key_source, KeySource::Missing);
        assert_eq!(anthropic.key_url.as_deref(), Some(ANTHROPIC_KEY_URL));
        assert_eq!(anthropic.key_placeholder, "sk-ant-…");
        assert_eq!(anthropic.recommended_model, "claude-sonnet-4-5");
        assert_eq!(
            anthropic
                .models
                .iter()
                .map(|m| (m.id.as_str(), m.label.as_str(), m.context_window))
                .collect::<Vec<_>>(),
            [
                ("claude-sonnet-4-5", "Claude Sonnet 4.5", 200_000),
                ("claude-haiku-4-5", "Claude Haiku 4.5", 200_000),
            ]
        );

        let openai = &info.providers[1];
        assert_eq!(openai.label, "OpenAI (GPT)");
        assert_eq!(openai.recommended_model, "gpt-4.1");
        assert_eq!(openai.models.len(), 1);
        assert_eq!(openai.models[0].label, "GPT-4.1");
        assert_eq!(openai.models[0].context_window, 1_047_576);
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
        assert_eq!(info.providers[0].key_source, KeySource::Missing);
        assert_eq!(info.providers[1].key_source, KeySource::Stored);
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
        assert_eq!(info.providers[1].key_source, KeySource::Stored);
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
        // Sensible safe defaults: mutations are not allowed implicitly.
        for action in ["edit", "shell", "webfetch"] {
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
    fn validate_api_key_prefers_a_pasted_key_and_requires_one_only_when_absent() {
        let (_root, _workspace, paths) = workspace_fixture();
        let catalog = catalog_for(&paths).expect("catalog");
        let provider = catalog.provider("anthropic").expect("anthropic provider");
        let auth = paths.auth_store();

        // A pasted key is trimmed and returned for saving without reading auth.
        let key = validate_api_key(&auth, provider, Some("  sk-ant-pasted  "))
            .expect("pasted key accepted");
        assert_eq!(key.as_deref(), Some("sk-ant-pasted"));

        // Missing key: readable inline prompt naming the provider.
        let error = validate_api_key(&auth, provider, None).expect_err("missing key");
        assert_eq!(error, "Paste your Anthropic API key to continue.");
        // A blank paste is treated the same as no key.
        let error = validate_api_key(&auth, provider, Some("   ")).expect_err("blank key");
        assert_eq!(error, "Paste your Anthropic API key to continue.");

        // A stored key satisfies the check without asking the user to retype.
        auth.save_api_key("anthropic", "sk-ant-stored")
            .expect("save stored key");
        assert_eq!(
            validate_api_key(&auth, provider, None).expect("stored key accepted"),
            None
        );
        assert_eq!(
            validate_api_key(&auth, provider, Some("  ")).expect("blank paste keeps stored key"),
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
}
