//! Model selection for explicit headless turns.

use opencode_core::provider::ReasoningEffort;

use super::{CliError, ConfigError, ModelCatalog, Runtime};

/// Absence of a variant inherits the user's setting. An explicit `#default`
/// suppresses it for the current invocation.
pub(super) struct Variant(Option<ReasoningEffort>);

impl Variant {
    pub(super) fn apply(self, runtime: &mut Runtime) {
        runtime.reasoning_effort = self.0;
        // Agent runners fall back to loaded settings when the effort is None.
        // Only the one-shot runtime's in-memory copy changes.
        runtime.loaded.config.reasoning_effort = self.0;
    }
}

pub(super) fn resolve(
    catalog: &ModelCatalog,
    requested: &str,
) -> Result<(String, Option<Variant>), CliError> {
    // A literal catalog ID can contain slashes (e.g. OpenRouter's
    // meta/muse-ember-1.1). Never reinterpret it as a provider switch.
    let (name, suffix) = if catalog.model(requested).is_some() {
        (requested, None)
    } else {
        requested
            .split_once('#')
            .map_or((requested, None), |(name, variant)| (name, Some(variant)))
    };
    let model = catalog
        .model(name)
        .or_else(|| {
            let (provider, id) = name.split_once('/')?;
            catalog
                .models
                .iter()
                .find(|m| m.provider == provider && m.id == id)
        })
        .ok_or_else(|| ConfigError::UnknownModel {
            model: name.to_owned(),
        })?;

    // Sessions store the model ID alone. Reject a duplicate rather than
    // authenticating against one provider and resuming against another.
    if catalog.models.iter().filter(|m| m.id == model.id).count() != 1
        || catalog
            .providers
            .iter()
            .filter(|p| p.id == model.provider)
            .count()
            > 1
    {
        return Err(CliError::Message(
            "Ambiguous --model selection. Use unique model and provider IDs in the catalog.".into(),
        ));
    }
    let variant = match suffix {
        None => None,
        Some("default") => Some(Variant(None)),
        Some(raw) => {
            let effort = ReasoningEffort::parse(raw)
                .filter(|effort| raw.trim() == raw && model.reasoning_efforts().contains(effort))
                .ok_or_else(|| CliError::Message(format!(
                    "Unsupported reasoning variant for model `{}`. Use #default for the provider default.", model.id
                )))?;
            Some(Variant(Some(effort)))
        }
    };
    Ok((model.id.clone(), variant))
}
