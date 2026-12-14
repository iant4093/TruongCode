//! Model catalog loading and model/provider resolution.
//!
//! The catalog has the shape of `config/models.toml` (parsed into the frozen
//! [`opencode_core::ModelCatalog`] type). By default the compiled-in bundled
//! catalog ([`BUNDLED_MODELS_TOML`]) is used; [`ConfigPaths::model_catalog`]
//! can point at an external file instead.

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

/// Load the catalog configured by `paths` (bundled unless an override is set).
pub fn catalog_for(paths: &ConfigPaths) -> Result<ModelCatalog, ConfigError> {
    load_model_catalog(paths.model_catalog.as_deref())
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
