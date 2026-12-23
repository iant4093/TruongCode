//! Model catalog loading and model/provider resolution.
//!
//! The catalog has the shape of `config/models.toml` (parsed into the frozen
//! [`opencode_core::ModelCatalog`] type). By default the compiled-in bundled
//! catalog ([`BUNDLED_MODELS_TOML`]) is merged with the user overlay at
//! `<global config dir>/models.toml` (custom providers/models, T7); an explicit
//! [`ConfigPaths::model_catalog`] override (`OPENCODE_RS_MODELS`) replaces the
//! whole catalog and ignores the overlay, matching the previous semantics.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use opencode_core::{ModelCatalog, ModelSpec, ProviderSpec};

use super::error::ConfigError;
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
    toml::from_str(source).map_err(|error| ConfigError::Parse {
        path: PathBuf::from("<model catalog>"),
        message: error.to_string(),
    })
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
            toml::from_str(&source).map_err(|error| ConfigError::Parse {
                path: path.to_path_buf(),
                message: error.to_string(),
            })
        }
        None => toml::from_str(BUNDLED_MODELS_TOML).map_err(|error| ConfigError::Parse {
            path: PathBuf::from("<bundled config/models.toml>"),
            message: error.to_string(),
        }),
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
    // A proxy may use different models, tool formats, reasoning levels or media limits.
    // Compare the endpoint that will actually be used. A duplicate provider
    // in an overlay replaces an earlier one. Explicit models keep their
    // own declared levels and formats.
    for model in &mut models {
        if declared.contains(model.id.as_str()) {
            continue;
        }
        if let (Some(old), Some(new)) = (
            original.get(model.provider.as_str()),
            effective.get(model.provider.as_str()),
        ) {
            if new.kind != old.kind
                || new.base_url.trim_end_matches('/') != old.base_url.trim_end_matches('/')
            {
                model.reasoning_efforts = None;
                model.retired_replacement = None;
                model.input_media = None;
                model.edit_tools = None;
            }
        }
    }
    ModelCatalog { providers, models }
}

/// Load the user overlay `models.toml` next to the global config, if present.
/// A missing file is `Ok(None)`; malformed TOML carries the user file's path.
fn load_user_catalog(path: &Path) -> Result<Option<ModelCatalog>, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(source) => toml::from_str(&source)
            .map(Some)
            .map_err(|error| ConfigError::Parse {
                path: path.to_path_buf(),
                message: error.to_string(),
            }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Load the catalog configured by `paths`.
///
/// An explicit [`ConfigPaths::model_catalog`] override replaces the bundled
/// catalog (and ignores the user overlay). Otherwise the compiled-in bundled
/// catalog is merged with `<global config dir>/models.toml` when that overlay
/// exists. A malformed overlay is a clean [`ConfigError::Parse`] naming the
/// user file; absent overlays leave the bundled catalog untouched.
pub fn catalog_for(paths: &ConfigPaths) -> Result<ModelCatalog, ConfigError> {
    let mut catalog = if let Some(explicit) = paths.model_catalog.as_deref() {
        load_model_catalog(Some(explicit))?
    } else {
        let bundled = load_model_catalog(None)?;
        match load_user_catalog(&paths.user_model_catalog())? {
            Some(overlay) => merge_model_catalogs(&bundled, &overlay),
            None => bundled,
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
                    && provider
                        .base_url
                        .trim_end_matches('/')
                        .ends_with("/responses")
            });
        if !responses {
            levels.retain(|level| *level != opencode_core::ReasoningEffort::Persistent);
        }
    }
    google_documents(&mut catalog);
    gateway_pdf_notice(&mut catalog);
    Ok(catalog)
}

// Direct Gemini document turns use the stateless Interactions protocol.
// Infer support only after overlays resolve the actual serving endpoint.
fn google_documents(catalog: &mut ModelCatalog) {
    let Some(provider) = catalog.provider("google") else {
        return;
    };
    if provider.kind != opencode_core::ProviderKind::OpenAiCompat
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
        let Ok(url) = reqwest::Url::parse(&provider.base_url) else {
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

/// Resolve `model_id` to its catalog model and provider entries.
///
/// Returns [`ConfigError::UnknownModel`] when the model id is not in the
/// catalog and [`ConfigError::UnknownProvider`] when the model names a provider
/// that is not in the catalog.
pub fn resolve_model<'a>(
    catalog: &'a ModelCatalog,
    model_id: &str,
) -> Result<ResolvedModel<'a>, ConfigError> {
    let model = catalog
        .model(model_id)
        .ok_or_else(|| ConfigError::UnknownModel {
            model: model_id.to_owned(),
        })?;
    let provider =
        catalog
            .provider(&model.provider)
            .ok_or_else(|| ConfigError::UnknownProvider {
                provider: model.provider.clone(),
            })?;
    Ok(ResolvedModel { model, provider })
}

#[cfg(test)]
mod media_tests {
    use super::*;
    use opencode_core::{InputMedia, PdfInput, ProviderKind};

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
