//! Shared model and variant selection for interactive and headless launches.

use opencode_core::provider::ReasoningEffort;

use super::{CliError, ModelCatalog, Runtime};

pub(super) use crate::runtime::model_choice::Variant;
use crate::runtime::model_choice::{self, SelectionError};

/// Apply a validated suffix only after resolving the primary agent. If
/// that agent selected a different model, the requested model's suffix
/// cannot configure it, even when both models support the same effort.
pub(super) fn apply_launch_variant(
    runtime: &mut Runtime,
    agent: Option<&str>,
    requested: Option<&str>,
    variant: Option<Variant>,
    display: &mut super::LaunchDisplay<impl FnMut(super::LaunchNotice)>,
) -> Option<(Option<ReasoningEffort>, Option<ReasoningEffort>)> {
    let custom = agent
        .and_then(|name| runtime.custom_primary_agent(name))
        .filter(|custom| custom.model.id != runtime.model.id);
    if let (Some(requested), Some(custom)) = (requested, custom) {
        display.report(super::LaunchNotice::Warning(format!(
            "agent `{}` defines model `{}`, which takes precedence over --model `{}` for this turn",
            display.name(&custom.definition.name),
            display.name(&custom.model.id),
            display.name(requested),
        )));
        return None;
    }
    let Variant(effort) = variant?;
    let defaults = (
        runtime.reasoning_effort,
        runtime.loaded.config.reasoning_effort,
    );
    // Explicit #default bypasses the saved choice and config fallback.
    // Only the in-memory launch runtime changes.
    runtime.explicit_variant = true;
    runtime.reasoning_effort = effort;
    runtime.loaded.config.reasoning_effort = effort;
    Some(defaults)
}

pub(super) fn resolve(
    catalog: &ModelCatalog,
    requested: &str,
) -> Result<(String, Option<Variant>), CliError> {
    model_choice::resolve(catalog, requested).map_err(|error| match error {
        SelectionError::Config(error) => CliError::Config(error),
        SelectionError::Message(message) => CliError::Message(message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_model_selection_mentions_an_available_alternative() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        for route in ["claude-sonnet-4-5", "anthropic/claude-sonnet-4-5#default"] {
            let message = resolve(&catalog, route).err().expect("retired").to_string();
            assert!(
                message.contains("retired") && message.contains("claude-sonnet-5-5"),
                "{message}"
            );
        }
        assert!(resolve(&catalog, "claude-sonnet-5-5").is_ok());
    }

    #[test]
    fn effort_suffix_uses_the_resolved_bundled_model() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        let (name, variant) = resolve(&catalog, "muse-ember-1.1#minimal").unwrap();
        assert_eq!(name, "muse-ember-1.1");
        assert_eq!(variant.unwrap().0, Some(ReasoningEffort::Minimal));
        let (_, persistent) = resolve(&catalog, "gpt-6.3-astra#persistent").unwrap();
        assert_eq!(persistent.unwrap().0, Some(ReasoningEffort::Persistent));
        assert!(resolve(&catalog, "openai/gpt-6.3-astra#persistent").is_err());
        assert!(resolve(&catalog, "gpt-6.3-astra#disabled").is_err());
        assert!(resolve(&catalog, "gpt-6.2-sol#persistent").is_err());
        assert!(resolve(&catalog, "google/gemini-4-carbon#max").is_err());
        assert!(resolve(&catalog, "groq/openai/gpt-oss-120b#max").is_err());
        assert!(resolve(&catalog, "grok-4.20-0309-reasoning#high").is_err());
        let (_, default) = resolve(&catalog, "grok-4.20-0309-reasoning#default").unwrap();
        assert_eq!(default.unwrap().0, None);
        assert!(resolve(&catalog, "gemini-3.5-flash#minimal").is_ok());
    }
}
