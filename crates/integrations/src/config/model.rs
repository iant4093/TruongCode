//! Model catalog loading and model/provider resolution.
//!
//! The catalog has the shape of `config/models.toml` (parsed into the frozen
//! [`opencode_core::ModelCatalog`] type). By default the compiled-in bundled
//! catalog ([`BUNDLED_MODELS_TOML`]) is merged with the user overlay at
//! `<global config dir>/models.toml` (custom providers/models, T7); an explicit
//! [`ConfigPaths::model_catalog`] override (`OPENCODE_RS_MODELS`) replaces the
//! whole catalog and ignores the overlay, matching the previous semantics.

use std::collections::HashMap;
use std::path::Path;

use opencode_core::{ModelCatalog, ModelSpec, ProviderSpec};

use super::error::{ConfigError, Schema};
use super::paths::ConfigPaths;

/// The bundled `config/models.toml` catalog source.
pub const BUNDLED_MODELS_TOML: &str = include_str!("../../../../config/models.toml");

/// A model together with the provider that serves it, both borrowed from a
/// [`opencode_core::ModelCatalog`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedModel<'a> {
    /// Catalog entry for the requested model.
    pub model: &'a ModelSpec,
    /// Catalog entry for the provider named by [`ModelSpec::provider`].
    pub provider: &'a ProviderSpec,
}

/// Zero is also the default for unknown prices. Recognize a genuinely
/// free model only at its bundled OpenRouter endpoint and wire ID. In
/// particular, do not advertise gateway estimates or plans as free.
pub fn model_pricing_known(catalog: &ModelCatalog, model: &ModelSpec) -> bool {
    let prices = [model.input_cost_per_mtok, model.output_cost_per_mtok];
    if prices
        .iter()
        .any(|price| !price.is_finite() || *price < 0.0)
    {
        return false;
    }
    if prices != [0.0, 0.0] {
        return true;
    }
    if model.provider != "openrouter" {
        return false;
    }
    static BUNDLED: std::sync::OnceLock<Option<ModelCatalog>> = std::sync::OnceLock::new();
    let Some(bundled) = BUNDLED.get_or_init(|| load_model_catalog(None).ok()) else {
        return false;
    };
    let Some(provider) = catalog.provider(&model.provider) else {
        return false;
    };
    bundled.provider(&model.provider).is_some_and(|original| {
        provider.kind == original.kind
            && provider.base_url.trim_end_matches('/') == original.base_url.trim_end_matches('/')
            && provider.api == original.api
            && !provider.model_aliases.contains_key(&model.id)
    }) && bundled.model(&model.id).is_some_and(|row| {
        row.provider == model.provider
            && row.input_cost_per_mtok == 0.0
            && row.output_cost_per_mtok == 0.0
    })
}

/// Parse a model catalog from TOML text.
///
/// Errors are reported as [`ConfigError::Parse`] with the placeholder path
/// `<model catalog>`; use [`load_model_catalog`] to load from a file with a
/// real path.
pub fn parse_model_catalog(source: &str) -> Result<ModelCatalog, ConfigError> {
    parse_catalog_at(source, Path::new("<model catalog>"))
}

// Standalone catalogs feed setup previews as well as the runtime. Derive
// capabilities on every complete catalog, including after merging overlays.
// An untrusted TOML declaration cannot grant a relay recording access.
fn validate_api_routes(catalog: &ModelCatalog, path: &Path) -> Result<(), ConfigError> {
    use opencode_core::{model::ProviderApi, ProviderKind};
    for provider in &catalog.providers {
        let Some(api) = &provider.api else { continue };
        let invalid = || {
            ConfigError::Parse {
            path: path.to_owned(),
            message: "Invalid provider API. Choose messages for Anthropic or chat_completions or responses for an OpenAI-compatible provider. Use an HTTP(S) base URL and a path without credentials, queries or parent segments.".into(),
        }
        };
        if !matches!(
            (provider.kind, api),
            (ProviderKind::Anthropic, ProviderApi::Messages(_))
                | (
                    ProviderKind::OpenAiCompat,
                    ProviderApi::ChatCompletions(_) | ProviderApi::Responses(_)
                )
        ) {
            return Err(invalid());
        }
        let base = reqwest::Url::parse(&provider.base_url).map_err(|_| invalid())?;
        let joined = api.endpoint(&provider.base_url).ok_or_else(invalid)?;
        let destination = reqwest::Url::parse(&joined).map_err(|_| invalid())?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.origin() != destination.origin()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn parse_catalog_at(source: &str, path: &Path) -> Result<ModelCatalog, ConfigError> {
    let mut catalog = toml::from_str(source)
        .map_err(|error| ConfigError::malformed_toml(path, source, &error, Schema::Catalog))?;
    validate_api_routes(&catalog, path)?;
    recording_routes(&mut catalog);
    Ok(catalog)
}

/// Load the model catalog from `path` when given, otherwise the compiled-in
/// bundled `config/models.toml`.
pub fn load_model_catalog(path: Option<&Path>) -> Result<ModelCatalog, ConfigError> {
    match path {
        Some(path) => {
            let source = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
                path: path.to_path_buf(),
                source,
            })?;
            parse_catalog_at(&source, path)
        }
        None => parse_catalog_at(
            BUNDLED_MODELS_TOML,
            Path::new("<bundled config/models.toml>"),
        ),
    }
}

// Index the first position of each ID once. The last overlay declaration
// wins without moving that row or losing any historical base rows.
fn overlay_entries<'a, T: Clone>(base: &'a [T], overlay: &'a [T], id: fn(&T) -> &str) -> Vec<T> {
    let mut result = base.to_vec();
    let mut positions = HashMap::with_capacity(base.len() + overlay.len());
    for (index, row) in base.iter().enumerate() {
        positions.entry(id(row)).or_insert(index);
    }
    for row in overlay {
        let index = *positions.entry(id(row)).or_insert(result.len());
        if index == result.len() {
            result.push(row.clone());
        } else {
            result[index] = row.clone();
        }
    }
    result
}

fn providers_by_id(providers: &[ProviderSpec]) -> HashMap<&str, &ProviderSpec> {
    let mut first = HashMap::with_capacity(providers.len());
    for provider in providers {
        first.entry(provider.id.as_str()).or_insert(provider);
    }
    first
}

/// Merge a user overlay catalog over the bundled base catalog (T7).
///
/// * providers are appended in overlay order; an overlay provider with the
///   same id **replaces** the base provider in place (base order preserved);
/// * models are merged by id: an overlay model with the same id replaces the
///   base model in place, new models are appended after the base models.
///
/// This lets user-defined custom providers (and overrides of bundled models)
/// flow into onboarding, the composer model picker and the runtime resolver.
pub fn merge_model_catalogs(base: &ModelCatalog, overlay: &ModelCatalog) -> ModelCatalog {
    let providers = overlay_entries(&base.providers, &overlay.providers, |row| &row.id);
    let original = providers_by_id(&base.providers);
    let effective = providers_by_id(&providers);
    let mut models = overlay_entries(&base.models, &overlay.models, |row| &row.id);
    let declared: std::collections::HashSet<_> =
        overlay.models.iter().map(|m| m.id.as_str()).collect();
    // An overlay may replace a provider without redefining its models.
    // A proxy may use different prices, models, tool formats or limits.
    // Compare the endpoint that will actually be used. A duplicate provider
    // in an overlay replaces an earlier one. Explicit models keep their
    // own declared levels, formats and prompt limits.
    for model in &mut models {
        if declared.contains(model.id.as_str()) {
            continue;
        }
        if let (Some(old), Some(new)) = (
            original.get(model.provider.as_str()),
            effective.get(model.provider.as_str()),
        ) {
            if new.kind != old.kind
                || new.api != old.api
                || new.base_url.trim_end_matches('/') != old.base_url.trim_end_matches('/')
                || new.model_aliases.get(&model.id) != old.model_aliases.get(&model.id)
            {
                model.max_input = None;
                model.reasoning_efforts = None;
                model.retired_replacement = None;
                model.input_media = None;
                model.release = None;
                model.edit_tools = None;
                // Unknown rates use zero placeholders. The previous route's
                // prices must not become a cost estimate for this endpoint.
                model.input_cost_per_mtok = 0.0;
                model.output_cost_per_mtok = 0.0;
            }
        }
    }
    let mut catalog = ModelCatalog { providers, models };
    recording_routes(&mut catalog);
    catalog
}

/// Load the catalog configured by `paths`.
///
/// An explicit [`ConfigPaths::model_catalog`] override replaces the bundled
/// catalog (and ignores the user overlay). Otherwise the compiled-in bundled
/// catalog is merged with `<global config dir>/models.toml` when that overlay
/// exists. A malformed overlay is a clean [`ConfigError::Parse`] naming the
/// user file; absent overlays leave the bundled catalog untouched.
pub fn catalog_for(paths: &ConfigPaths) -> Result<ModelCatalog, ConfigError> {
    let path = paths
        .model_catalog
        .clone()
        .unwrap_or_else(|| paths.user_model_catalog());
    let source = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if paths.model_catalog.is_none() && e.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    catalog_from_source(paths, source.as_deref())
}

/// Apply the same precedence and validation as [`catalog_for`] to one
/// already-read source. `None` represents an absent optional user overlay.
/// Callers verifying a live route can inspect the exact bytes they read
/// without opening a potentially changed file a second time.
pub fn catalog_from_source(
    paths: &ConfigPaths,
    source: Option<&str>,
) -> Result<ModelCatalog, ConfigError> {
    let mut catalog = if let Some(explicit) = paths.model_catalog.as_deref() {
        let text = source.ok_or_else(|| ConfigError::Read {
            path: explicit.to_owned(),
            source: std::io::ErrorKind::NotFound.into(),
        })?;
        parse_catalog_at(text, explicit)?
    } else {
        let bundled = load_model_catalog(None)?;
        if let Some(text) = source {
            let overlay = toml::from_str(text).map_err(|error| {
                ConfigError::malformed_toml(
                    paths.user_model_catalog(),
                    text,
                    &error,
                    Schema::Catalog,
                )
            })?;
            validate_api_routes(&overlay, &paths.user_model_catalog())?;
            merge_model_catalogs(&bundled, &overlay)
        } else {
            bundled
        }
    };
    // A stale or malformed mapping must never silently send the local
    // selection to a different route. Validate after merging both layers.
    for provider in &catalog.providers {
        for (local, remote) in &provider.model_aliases {
            if provider.kind != opencode_core::ProviderKind::OpenAiCompat
                || remote.is_empty()
                || remote.len() > 200
                || remote
                    .chars()
                    .any(|ch| ch.is_control() || ch.is_whitespace() || ch == ',')
                || local.split_once('/') != Some((provider.id.as_str(), remote.as_str()))
                || catalog
                    .model(local)
                    .is_none_or(|m| m.provider != provider.id)
            {
                return Err(ConfigError::Parse {
                    path: paths.model_catalog.clone().unwrap_or_else(|| paths.user_model_catalog()),
                    message: "Invalid gateway model mapping. Use a provider-qualified local ID and a matching model on that provider.".to_owned(),
                });
            }
        }
    }
    // Honor explicit support from a user catalog only on a Responses
    // transport. A provider override may have changed the wire protocol.
    let providers = providers_by_id(&catalog.providers);
    for model in &mut catalog.models {
        let Some(levels) = &mut model.reasoning_efforts else {
            continue;
        };
        let responses = providers
            .get(model.provider.as_str())
            .is_some_and(|provider| {
                provider.kind == opencode_core::ProviderKind::OpenAiCompat
                    && match &provider.api {
                        Some(opencode_core::model::ProviderApi::Responses(_)) => true,
                        Some(_) => false,
                        None => provider
                            .base_url
                            .trim_end_matches('/')
                            .ends_with("/responses"),
                    }
            });
        if !responses {
            levels.retain(|level| *level != opencode_core::ReasoningEffort::Persistent);
        }
    }
    google_documents(&mut catalog);
    gateway_pdf_notice(&mut catalog);
    Ok(catalog)
}

// User catalogs can replace endpoints or change model aliases. A declaration
// in a catalog cannot turn an unrelated relay into a native recording route.
fn recording_routes(catalog: &mut ModelCatalog) {
    let providers = providers_by_id(&catalog.providers);
    for model in &mut catalog.models {
        let verified = providers.get(model.provider.as_str()).and_then(|provider| {
            if provider.kind != opencode_core::ProviderKind::OpenAiCompat
                || provider.api.is_some()
                || provider.model_aliases.contains_key(&model.id)
            {
                return None;
            }
            opencode_core::recording::direct_recording_input(
                &provider.id,
                &provider.base_url,
                &model.id,
            )
        });
        if verified.is_some() || model.input_media.is_some() {
            model
                .input_media
                .get_or_insert_with(Default::default)
                .recordings = verified;
        }
    }
}

// Direct Gemini document turns use the stateless Interactions protocol.
// Infer support only after overlays resolve the actual serving endpoint.
fn google_documents(catalog: &mut ModelCatalog) {
    let Some(provider) = catalog.provider("google") else {
        return;
    };
    if provider.kind != opencode_core::ProviderKind::OpenAiCompat
        || provider.api.is_some()
        || !matches!(
            provider.base_url.trim_end_matches('/'),
            "https://generativelanguage.googleapis.com/v1beta/openai"
                | "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
                | "https://generativelanguage.googleapis.com/v1beta/interactions"
        )
    {
        return;
    }
    for model in &mut catalog.models {
        // Match the explicit Google capability guard in opencode-providers.
        if model.provider == "google"
            && matches!(
                model.id.as_str(),
                "gemini-4-neon"
                    | "gemini-helium"
                    | "gemini-4-hydrogen"
                    | "gemini-4-carbon"
                    | "gemini-4-argon"
                    | "gemini-3.8-flash"
                    | "gemini-3.6-flash"
                    | "gemini-3.5-flash"
                    | "gemini-3.5-flash-lite"
                    | "gemini-3.1-flash-lite"
            )
        {
            model
                .input_media
                .get_or_insert_with(Default::default)
                .pdf
                .get_or_insert(opencode_core::PdfInput::Native);
        }
    }
}

// An alias on the same public Chat endpoint still has the gateway's
// potential OCR fees. Do not infer them from a provider or model name.
fn gateway_pdf_notice(catalog: &mut ModelCatalog) {
    for provider in &catalog.providers {
        if provider.kind != opencode_core::ProviderKind::OpenAiCompat {
            continue;
        }
        let configured = provider
            .api
            .as_ref()
            .and_then(|api| api.endpoint(&provider.base_url));
        let Ok(url) = reqwest::Url::parse(configured.as_deref().unwrap_or(&provider.base_url))
        else {
            continue;
        };
        if url.scheme() != "https"
            || url.host_str() != Some("openrouter.ai")
            || url.port().is_some()
            || !matches!(
                url.path().trim_end_matches('/'),
                "/api/v1" | "/api/v1/chat/completions"
            )
        {
            continue;
        }
        for model in catalog
            .models
            .iter_mut()
            .filter(|model| model.provider == provider.id)
        {
            let media = model.input_media.get_or_insert_with(Default::default);
            if media.pdf.is_none() {
                media.pdf = Some(opencode_core::PdfInput::Gateway);
            }
        }
    }
}

/// Model choices that can be saved by literal ID and reopened unambiguously.
/// Index all entries before filtering retirement, including inactive siblings
/// which could otherwise hide a collision. Credentials are checked separately.
pub fn selectable_model_routes(catalog: &ModelCatalog) -> impl Iterator<Item = ResolvedModel<'_>> {
    fn unique<T>(rows: &[T], id: impl Fn(&T) -> &str) -> HashMap<&str, Option<&T>> {
        let mut index = HashMap::with_capacity(rows.len());
        for row in rows {
            index
                .entry(id(row))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(row));
        }
        index
    }
    let models = unique(&catalog.models, |row| &row.id);
    let providers = unique(&catalog.providers, |row| &row.id);
    catalog.models.iter().filter_map(move |row| {
        let model = models.get(row.id.as_str()).copied().flatten()?;
        let provider = providers.get(model.provider.as_str()).copied().flatten()?;
        model
            .retired_replacement
            .is_none()
            .then_some(ResolvedModel { model, provider })
    })
}

/// Resolve `model_id` to its catalog model and provider entries.
///
/// Returns [`ConfigError::UnknownModel`] when the model id is not in the
/// catalog and [`ConfigError::UnknownProvider`] when the model names a provider
/// that is not in the catalog. Duplicate IDs produce distinct ambiguity
/// errors so a saved choice cannot trigger the missing-model fallback.
pub fn resolve_model<'a>(
    catalog: &'a ModelCatalog,
    model_id: &str,
) -> Result<ResolvedModel<'a>, ConfigError> {
    let mut models = catalog.models.iter().filter(|model| model.id == model_id);
    let model = models.next().ok_or_else(|| ConfigError::UnknownModel {
        model: model_id.to_owned(),
    })?;
    if models.next().is_some() {
        return Err(ConfigError::AmbiguousModel);
    }
    let provider = resolve_provider(catalog, &model.provider)?;
    Ok(ResolvedModel { model, provider })
}

pub(super) fn resolve_provider<'a>(
    catalog: &'a ModelCatalog,
    id: &str,
) -> Result<&'a ProviderSpec, ConfigError> {
    let mut providers = catalog
        .providers
        .iter()
        .filter(|provider| provider.id == id);
    let provider = providers
        .next()
        .ok_or_else(|| ConfigError::UnknownProvider {
            provider: id.to_owned(),
        })?;
    if providers.next().is_some() {
        return Err(ConfigError::AmbiguousProvider);
    }
    Ok(provider)
}

#[cfg(test)]
mod media_tests {
    use super::*;
    use opencode_core::{InputMedia, PdfInput, ProviderKind};

    #[test]
    fn prompt_limits_follow_only_exact_routes_or_explicit_overlay_values() {
        let base = load_model_catalog(None).unwrap();
        let id = "gpt-5.4-mini";
        let original = base.provider("openai").unwrap();
        let mut overlay = ModelCatalog::default();
        let mut still_direct = original.clone();
        still_direct.api_key_env = "OTHER_KEY".into();
        still_direct.base_url.push('/');
        overlay.providers.push(still_direct.clone());
        let input = |overlay: &ModelCatalog, id: &str| {
            let catalog = merge_model_catalogs(&base, overlay);
            catalog.model(id).unwrap().max_input.map(|cap| cap.get())
        };
        assert_eq!(input(&overlay, id), Some(272_000));
        let mut changed = original.clone();
        changed
            .model_aliases
            .insert(id.into(), "chat-remote".into());
        overlay.providers.push(changed.clone());
        assert_eq!(input(&overlay, id), None);
        assert_eq!(input(&overlay, "gpt-6.3-astra"), Some(922_000));
        changed.model_aliases.clear();
        changed.kind = ProviderKind::Anthropic;
        overlay.providers.push(changed);
        assert_eq!(input(&overlay, id), None);
        overlay.providers.push(still_direct.clone());
        assert_eq!(input(&overlay, id), Some(272_000));
        still_direct.base_url = "https://gateway.test/v1".into();
        overlay.providers.push(still_direct);
        assert_eq!(input(&overlay, id), None);
        let mut explicit = base.model(id).unwrap().clone();
        explicit.max_input = std::num::NonZeroU32::new(24_000);
        overlay.models.push(explicit.clone());
        assert_eq!(input(&overlay, id), Some(24_000));
        explicit.max_input = None;
        overlay.models.push(explicit);
        overlay.providers.clear();
        assert_eq!(input(&overlay, id), None);
        assert_eq!(input(&overlay, "big-pickle"), Some(160_000));
    }

    #[test]
    fn custom_input_limit_requires_positive_values_and_round_trips_only_when_set() {
        let src = r#"
[[models]]
id="custom"
provider="local"
context_window=12000
max_output=512
"#;
        let catalog = parse_model_catalog(src).unwrap();
        assert_eq!(catalog.models[0].input_window(), 12_000);
        assert!(!toml::to_string(&catalog).unwrap().contains("max_input"));
        for limit in ["0", "-1", "1.5", "4294967296"] {
            assert!(parse_model_catalog(&format!("{src}max_input={limit}")).is_err());
        }
        let catalog = parse_model_catalog(&format!("{src}max_input=8000")).unwrap();
        let loaded = parse_model_catalog(&toml::to_string(&catalog).unwrap()).unwrap();
        assert_eq!(loaded.models[0].input_window(), 8000);
        assert_eq!(loaded.models[0].context_window, 12_000);
        assert_eq!(loaded.models[0].max_output, 512);
    }

    #[test]
    fn version_metadata_requires_a_real_date_and_does_not_follow_provider_overlays() {
        let src = r#"
[[models]]
id="test"
provider="local"
context_window=4096
max_output=500
release={name="Local Chat",released="2024-02-29",family="local-chat"}
"#;
        let catalog = parse_model_catalog(src).unwrap();
        assert_eq!(
            catalog.models[0].release.as_ref().unwrap().name,
            "Local Chat"
        );
        for date in [
            "2026-02-29",
            "2026-01-32",
            "0000-13-50",
            "2026-1-1",
            "12:00:00",
        ] {
            assert!(
                parse_model_catalog(&src.replace("2024-02-29", date)).is_err(),
                "{date}"
            );
        }
        for name in ["", "<file>", "Look at https://invalid", "hidden\\ntext"] {
            assert!(parse_model_catalog(&src.replace("Local Chat", name)).is_err());
        }
        let base = load_model_catalog(None).unwrap();
        let mut overlay = ModelCatalog::default();
        let mut gateway = base.provider("openrouter").unwrap().clone();
        gateway
            .model_aliases
            .insert("openrouter/free".into(), "free".into());
        overlay.providers.push(gateway);
        let mut provider = base.provider("openai").unwrap().clone();
        provider.base_url = "https://example.test/v1".into();
        overlay.providers.push(provider);
        let effective = merge_model_catalogs(&base, &overlay);
        assert!(base.model("openrouter/free").unwrap().release.is_some());
        assert!(effective
            .model("openrouter/free")
            .unwrap()
            .release
            .is_none());
        assert!(base.model("gpt-6.3-astra").unwrap().release.is_some());
        assert!(effective.model("gpt-6.3-astra").unwrap().release.is_none());
        assert!(effective
            .model("claude-opus-5-6")
            .unwrap()
            .release
            .is_some());
    }

    #[test]
    fn standalone_catalog_agrees_with_merged_catalog_and_distrusts_forged_media() {
        let bundled = load_model_catalog(None).unwrap();
        let merged = merge_model_catalogs(&bundled, &ModelCatalog::default());
        assert_eq!(merged, bundled);
        let direct = bundled.model("gpt-6.3-astra").unwrap();
        assert!(direct
            .input_media
            .as_ref()
            .unwrap()
            .permits_recording("audio/wav"));
        let untrusted = r#"
[[providers]]
id="openai"
kind="openai_compat"
base_url="https://example.test/v1/responses"
api_key_env="TEST_KEY"
[[models]]
provider="openai"
id="gpt-6.3-astra"
context_window=8192
max_output=2048
input_media={recordings="audio_video"}
"#;
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), untrusted).unwrap();
        let parsed = parse_model_catalog(untrusted).unwrap();
        assert_eq!(parsed, load_model_catalog(Some(file.path())).unwrap());
        let mut forged = parsed.clone();
        forged.models[0].input_media = direct.input_media.clone();
        for catalog in [parsed, merge_model_catalogs(&bundled, &forged)] {
            let model = catalog.model("gpt-6.3-astra").unwrap();
            assert!(model.input_media.as_ref().unwrap().recordings.is_none());
        }
    }

    #[test]
    fn recording_support_is_derived_after_provider_overrides() {
        let mut catalog = load_model_catalog(None).unwrap();
        recording_routes(&mut catalog);
        for (id, audio, video) in [
            ("gpt-6.3-astra", true, false),
            ("gemini-4-neon", true, true),
            ("openai/gpt-6.3-astra", false, false),
        ] {
            let media = catalog
                .model(id)
                .unwrap()
                .input_media
                .clone()
                .unwrap_or_default();
            assert_eq!(media.permits_recording("audio/wav"), audio);
            assert_eq!(media.permits_recording("video/mp4"), video);
        }
        for provider in &mut catalog.providers {
            provider.base_url = "https://example.test/v1/responses".to_owned();
        }
        recording_routes(&mut catalog);
        for model in &catalog.models {
            assert!(model
                .input_media
                .as_ref()
                .is_none_or(|rules| rules.recordings.is_none()));
        }
    }

    #[test]
    fn only_direct_chat_aliases_inherit_the_pdf_parser_warning() {
        for (endpoint, expected) in [
            ("https://openrouter.ai/api/v1/", true),
            ("https://openrouter.ai/api/v1/chat/completions", true),
            ("https://openrouter.ai/api/v1/responses", false),
            ("https://openrouter.ai.invalid/api/v1", false),
            ("https://openrouter.ai:8443/api/v1", false),
            ("http://openrouter.ai/api/v1", false),
        ] {
            let provider = ProviderSpec {
                id: "alias".into(),
                kind: ProviderKind::OpenAiCompat,
                base_url: endpoint.into(),
                api_key_env: "TEST_ONLY".into(),
                env_only: false,
                api: None,
                model_aliases: Default::default(),
            };
            let mut model: ModelSpec = serde_json::from_value(serde_json::json!({
                "id":"custom","provider":"alias","context_window":1024,"max_output":128
            }))
            .unwrap();
            let mut catalog = ModelCatalog {
                providers: vec![provider],
                models: vec![model.clone()],
            };
            gateway_pdf_notice(&mut catalog);
            assert_eq!(
                catalog.models[0]
                    .input_media
                    .as_ref()
                    .and_then(|media| media.pdf),
                expected.then_some(PdfInput::Gateway)
            );
            model.input_media = Some(InputMedia {
                pdf: Some(PdfInput::Unsupported),
                ..Default::default()
            });
            catalog.models[0] = model.clone();
            gateway_pdf_notice(&mut catalog);
            assert_eq!(catalog.models[0], model);
        }
    }
}

#[cfg(test)]
mod price_tests {
    use super::*;

    #[test]
    fn inherited_prices_follow_the_effective_route() {
        let base = load_model_catalog(None).unwrap();
        let original = base.provider("openrouter").unwrap();
        let paid = "anthropic/claude-fable-5.2";
        let free = "openrouter/free";
        let merge = |providers| {
            merge_model_catalogs(
                &base,
                &ModelCatalog {
                    providers,
                    models: vec![],
                },
            )
        };
        let mut same = original.clone();
        same.base_url.push('/');
        same.api_key_env = "MY_KEY".into();
        same.env_only = true;
        let mut proxy = original.clone();
        proxy.base_url = "https://example.invalid/v1".into();
        let mut other_kind = original.clone();
        other_kind.kind = opencode_core::ProviderKind::Anthropic;
        let restored = merge(vec![proxy.clone(), same.clone()]);
        for id in [paid, free] {
            assert_eq!(restored.model(id), base.model(id));
            assert!(model_pricing_known(&restored, restored.model(id).unwrap()));
        }
        assert!(restored.model(paid).unwrap().output_cost_per_mtok > 0.0);
        for replacement in [proxy, other_kind] {
            let changed = merge(vec![same.clone(), replacement]);
            for id in [paid, free] {
                let row = changed.model(id).unwrap();
                assert_eq!(
                    (row.input_cost_per_mtok, row.output_cost_per_mtok),
                    (0.0, 0.0)
                );
                assert!(!model_pricing_known(&changed, row));
            }
            assert_eq!(changed.model("gpt-5.4-mini"), base.model("gpt-5.4-mini"));
        }
    }

    #[test]
    fn alias_changes_only_invalidate_the_affected_model_price() {
        let mut base = load_model_catalog(None).unwrap();
        let mut row = base.model("gpt-5.4-mini").unwrap().clone();
        row.id = "openai/other".into();
        base.models.push(row.clone());
        let mut provider = base.provider("openai").unwrap().clone();
        provider
            .model_aliases
            .insert(row.id.clone(), "other".into());
        let merged = merge_model_catalogs(
            &base,
            &ModelCatalog {
                providers: vec![provider],
                models: vec![],
            },
        );
        let changed = merged.model(&row.id).unwrap();
        assert!(!model_pricing_known(&merged, changed));
        assert_eq!(merged.model("gpt-5.4-mini"), base.model("gpt-5.4-mini"));
    }

    #[test]
    fn only_a_known_free_route_can_inherit_a_zero_price() {
        let mut catalog = load_model_catalog(None).unwrap();
        let free = catalog.model("openrouter/free").unwrap().clone();
        assert!(model_pricing_known(&catalog, &free));
        let mut other = free.clone();
        other.provider = "my-gateway".into();
        assert!(!model_pricing_known(&catalog, &other));
        other.input_cost_per_mtok = 2.5;
        assert!(model_pricing_known(&catalog, &other));
        other.output_cost_per_mtok = f64::INFINITY;
        assert!(!model_pricing_known(&catalog, &other));
        other = free.clone();
        other.id = "unknown".into();
        assert!(!model_pricing_known(&catalog, &other));
        let index = catalog
            .providers
            .iter()
            .position(|p| p.id == "openrouter")
            .unwrap();
        catalog.providers[index]
            .model_aliases
            .insert(free.id.clone(), "paid".into());
        assert!(!model_pricing_known(&catalog, &free));
        catalog.providers[index].model_aliases.clear();
        catalog.providers[index].base_url = "https://example.test".into();
        assert!(!model_pricing_known(&catalog, &free));
    }
}

#[cfg(test)]
mod provider_api_tests {
    use super::*;
    use opencode_core::model::ProviderApi;

    const GATEWAY: &str = r#"[[providers]]
id="relay"
kind="openai_compat"
base_url="https://example.test/team/"
api_key_env="RELAY_KEY"
"#;

    #[test]
    fn provider_api_paths_round_trip_without_changing_older_catalogs() {
        let legacy = parse_model_catalog(GATEWAY).unwrap();
        assert!(legacy.providers[0].api.is_none());
        assert!(!toml::to_string(&legacy).unwrap().contains("protocol"));
        for (protocol, path, suffix) in [
            ("chat_completions", "custom/chat", "team/custom/chat"),
            ("responses", "/models/v1:stream", "team/models/v1:stream"),
            ("responses", "/", "team"),
        ] {
            let source = format!("{GATEWAY}api={{protocol={protocol:?},path={path:?}}}\n");
            let catalog = parse_model_catalog(&source).unwrap();
            let provider = &catalog.providers[0];
            let api = provider.api.as_ref().unwrap();
            assert_eq!(
                api.endpoint(&provider.base_url),
                Some(format!("https://example.test/{suffix}"))
            );
            assert_eq!(
                parse_model_catalog(&toml::to_string(&catalog).unwrap()).unwrap(),
                catalog
            );
        }
    }

    #[test]
    fn provider_api_paths_reject_invalid_targets_and_never_print_the_bad_path() {
        for path in [
            "",
            "..",
            "a/./b",
            "/a/../b",
            "//host.test",
            "https://host.test/call",
            "a\\b",
            "%2e%2e/private",
            "a?key=private-token",
            "a#private-token",
            "a\tb",
            "a\nb",
            "a b",
            "a/@host",
        ] {
            let source = format!("{GATEWAY}api={{protocol=\"responses\",path={path:?}}}\n");
            let error = parse_model_catalog(&source).unwrap_err().to_string();
            assert!(!error.contains("private-token"));
        }
        for base in [
            "https://x:y@example.test",
            "data:opaque",
            "https://example.test?next=1",
            "https://example.test#next",
        ] {
            let source = GATEWAY.replace("https://example.test/team/", base);
            assert!(parse_model_catalog(&format!(
                "{source}api={{protocol=\"chat_completions\",path=\"/call\"}}\n"
            ))
            .is_err());
        }
        for api in [
            r#"{protocol="messages",path="/call"}"#,
            r#"{protocol="completions",path="/call"}"#,
            r#"{protocol="chat_completions",path="/call",other=1}"#,
        ] {
            assert!(parse_model_catalog(&format!("{GATEWAY}api={api}\n")).is_err());
        }
    }

    #[test]
    fn provider_api_switch_invalidates_inherited_pricing_and_native_media() {
        let base = load_model_catalog(None).unwrap();
        let mut route = base.provider("openai").unwrap().clone();
        route.api = Some(ProviderApi::Responses("tenant/infer".into()));
        let mut changed = merge_model_catalogs(
            &base,
            &ModelCatalog {
                providers: vec![route],
                models: Vec::new(),
            },
        );
        recording_routes(&mut changed);
        let model = changed.model("gpt-6.3-astra").unwrap();
        assert!(!model_pricing_known(&changed, model));
        assert!(!model
            .input_media
            .as_ref()
            .is_some_and(|media| media.permits_recording("audio/wav")));
    }
}
