//! A custom agent may name a literal, a qualified route, or a route with
//! an effort suffix. An absent provider is the existing warned fallback.
//! Ambiguous or changed declarations cannot silently select that fallback.
use super::{model_choice, CommandModelError, ConfigError, PrimaryOverride, Runtime};
use opencode_core::{ModelCatalog, ModelSpec, ReasoningEffort};

pub(super) fn review<'a>(
    catalog: &'a ModelCatalog,
    live: &ModelCatalog,
    requested: &'a str,
) -> Result<PrimaryOverride<'a>, &'static str> {
    use CommandModelError::{Catalog, Invalid};
    use ConfigError::{AmbiguousModel, AmbiguousProvider, UnknownModel, UnknownProvider};
    match (
        model_choice::select(catalog, requested),
        model_choice::select(live, requested),
    ) {
        (Ok((route, variant)), Ok(now)) if now == (route, variant) => {
            Ok(PrimaryOverride::Selected(route, variant))
        }
        (Err(Catalog(UnknownModel { .. })), Err(Catalog(UnknownModel { .. }))) => {
            Ok(PrimaryOverride::Unavailable(requested))
        }
        (
            Err(Catalog(UnknownProvider { provider })),
            Err(Catalog(UnknownProvider { provider: current })),
        ) if provider == current
            && model_choice::catalog_match(&catalog.models, requested).ok()
                == model_choice::catalog_match(&live.models, requested).ok() =>
        {
            Ok(PrimaryOverride::Unavailable(requested))
        }
        (Err(Catalog(AmbiguousModel | AmbiguousProvider)), _)
        | (_, Err(Catalog(AmbiguousModel | AmbiguousProvider))) => {
            Err("Duplicate model or provider IDs. Check the agent model and reload.")
        }
        (Err(Invalid(_)), Err(Invalid(_))) => {
            Err("Unavailable agent model or reasoning variant. Check the agent model and reload.")
        }
        _ => Err("The agent model or provider changed. Reload the project and retry."),
    }
}

impl Runtime {
    /// A missing route can fall back to Automatic. Conflicts and invalid
    /// effort suffixes require correction before the agent can be used.
    pub fn invalid_agent_model(&self, requested: &str) -> bool {
        review(&self.loaded.catalog, &self.loaded.catalog, requested).is_err()
    }

    /// Whether the actual loaded model honors the full agent declaration.
    /// Missing credentials can leave the agent on the chat's automatic model.
    pub fn agent_model_matches(&self, requested: &str, model: &ModelSpec) -> bool {
        model_choice::select(&self.loaded.catalog, requested).is_ok_and(|(selected, _)| {
            selected.model.id == model.id && selected.model.provider == model.provider
        })
    }

    pub(super) fn agent_variant(
        &self,
        agent: &str,
        model: &ModelSpec,
    ) -> Option<model_choice::Variant> {
        let requested = self.loaded.custom_agents.get(agent)?.model.as_deref()?;
        let (route, variant) = model_choice::select(&self.loaded.catalog, requested).ok()?;
        if route.model.id == model.id && route.model.provider == model.provider {
            variant
        } else {
            None
        }
    }
}

pub(super) fn worker_effort(
    variant: Option<model_choice::Variant>,
    inherited: Option<ReasoningEffort>,
    model: &ModelSpec,
) -> Option<ReasoningEffort> {
    variant.map_or(inherited, |v| v.0).filter(|effort| {
        *effort != ReasoningEffort::Persistent && model.reasoning_efforts().contains(effort)
    })
}
