//! Resolve CLI and reviewed chat model references against the same catalog.
//! A session persists only its model ID, so ambiguous routes are rejected.
use super::{ConfigError, Runtime};
use opencode_core::{model::ModelCatalog, ModelSpec, ReasoningEffort, ToolError};

/// Absence of a variant inherits the user's setting. An explicit `#default`
/// suppresses it for the current invocation.
pub(crate) struct Variant(pub(crate) Option<ReasoningEffort>);

pub(crate) enum SelectionError {
    Config(ConfigError),
    Message(String),
}

impl From<ConfigError> for SelectionError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

/// A generated gateway ID already includes its provider. A slash in a
/// literal upstream ID is not sufficient evidence to strip a prefix.
pub(crate) fn qualified_id(catalog: &ModelCatalog, model: &ModelSpec) -> String {
    if catalog
        .provider(&model.provider)
        .is_some_and(|p| p.model_aliases.contains_key(&model.id))
    {
        model.id.clone()
    } else {
        format!("{}/{}", model.provider, model.id)
    }
}

pub(crate) fn resolve(
    catalog: &ModelCatalog,
    requested: &str,
) -> Result<(String, Option<Variant>), SelectionError> {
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
        return Err(SelectionError::Message(
            "Ambiguous --model selection. Use unique model and provider IDs in the catalog.".into(),
        ));
    }
    if let Some(message) = model.retirement_notice() {
        return Err(SelectionError::Message(message));
    }
    let variant = match suffix {
        None => None,
        Some("default") => Some(Variant(None)),
        Some(raw) => {
            let effort = ReasoningEffort::parse(raw)
                .filter(|effort| raw.trim() == raw && model.reasoning_efforts().contains(effort))
                .ok_or_else(|| SelectionError::Message(format!(
                    "Unsupported reasoning variant for model `{}`. Use #default for the provider default.", model.id
                )))?;
            Some(Variant(Some(effort)))
        }
    };
    Ok((model.id.clone(), variant))
}

/// The base model saved in the new chat can differ from the effective
/// model selected by a custom primary. Preview and bill only the latter.
#[derive(PartialEq)]
pub struct NewChatModel {
    /// Catalog ID saved on the chat.
    pub stored: String,
    /// Exact effective model, including capabilities and limits.
    pub effective: ModelSpec,
    /// Effective reasoning effort for both review and persistence.
    pub effort: Option<ReasoningEffort>,
}

impl Runtime {
    /// Resolve a chat action without echoing untrusted input in an error.
    pub fn handoff_model(&self, agent: &str, requested: &str) -> Result<NewChatModel, ToolError> {
        let invalid = || {
            ToolError::InvalidInput(
            "Choose an available primary agent, unique catalog model and supported reasoning effort.".into(),
        )
        };
        let (stored, variant) = resolve(&self.loaded.catalog, requested).map_err(|_| invalid())?;
        let declared = if agent == "build" {
            None
        } else {
            self.custom_primary_agent(agent)
                .ok_or_else(invalid)?
                .definition
                .model
                .as_deref()
        };
        let model_id = declared.unwrap_or(&stored);
        // A custom agent definition stores a literal ID. Never let a
        // duplicate or an unsupported variant select another provider.
        if declared.is_some()
            && !resolve(&self.loaded.catalog, model_id)
                .is_ok_and(|(id, v)| id == model_id && v.is_none())
        {
            return Err(invalid());
        }
        let selected = self.loaded.resolve_model(model_id).map_err(|_| invalid())?;
        let default_effort = self.chat_effort(None, agent, selected.model);
        let effort = if let Some(Variant(effort)) = variant {
            if selected.model.id != stored
                || ((self.loaded.config.project_effort || self.explicit_variant)
                    && effort != default_effort)
            {
                return Err(ToolError::InvalidInput(
                    "The current agent or effort preference would override this model variant. Choose a matching variant or omit the suffix.".into(),
                ));
            }
            effort
        } else {
            default_effort
        };
        Ok(NewChatModel {
            stored,
            effective: selected.model.clone(),
            effort,
        })
    }

    /// A paid handoff cannot inherit approval after a catalog or agent edit.
    pub fn handoff_settings_current(&self) -> bool {
        super::aside::settings_current(&self.loaded)
    }
}
