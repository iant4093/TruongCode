//! Resolve CLI and reviewed chat model references against the same catalog.
//! A session persists only its model ID, so ambiguous routes are rejected.
use super::{ConfigError, Runtime};
use opencode_core::model::{ModelCatalog, ProviderSpec};
use opencode_core::{ModelSpec, ReasoningEffort, ToolError};
use std::collections::HashMap;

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
    qualify(catalog.provider(&model.provider), model)
}

fn qualify(provider: Option<&ProviderSpec>, model: &ModelSpec) -> String {
    if provider.is_some_and(|p| p.model_aliases.contains_key(&model.id)) {
        model.id.clone()
    } else {
        format!("{}/{}", model.provider, model.id)
    }
}

/// Share literal, provider prefix and variant precedence between a single
/// launch and the indexed lookups used when listing the whole catalog.
fn lookup<'m, 'r>(
    requested: &'r str,
    literal: impl Fn(&str) -> Option<&'m ModelSpec>,
    qualified: impl FnOnce(&str, &str) -> Option<&'m ModelSpec>,
) -> Result<(&'m ModelSpec, Option<&'r str>), ConfigError> {
    // Literal IDs may themselves contain both '/' and '#'.
    if let Some(model) = literal(requested) {
        return Ok((model, None));
    }
    let (name, suffix) = requested
        .split_once('#')
        .map_or((requested, None), |(name, variant)| (name, Some(variant)));
    let model = literal(name)
        .or_else(|| {
            let (provider, id) = name.split_once('/')?;
            qualified(provider, id)
        })
        .ok_or_else(|| ConfigError::UnknownModel {
            model: name.to_owned(),
        })?;
    Ok((model, suffix))
}

/// Index all IDs, including shadowing entries from other providers and retired
/// rows. Keep the first row for literal precedence and mark duplicates.
fn index<T>(rows: &[T], id: fn(&T) -> &str) -> HashMap<&str, (&T, bool)> {
    let mut entries: HashMap<_, (&T, bool)> = HashMap::with_capacity(rows.len());
    for row in rows {
        entries
            .entry(id(row))
            .and_modify(|(_, unique)| *unique = false)
            .or_insert((row, true));
    }
    entries
}

/// Sort whole selectors like the CLI's locale-aware model list for printable
/// ASCII. A case difference only breaks ties after the *entire* route.
/// Other UTF-8 bytes retain their order, independent of the host locale.
pub(crate) fn sort_selectors(names: &mut [String]) {
    // Punctuation including space sorts before digits, then letters. Build
    // this table once so common provider prefixes require no allocations.
    const WEIGHTS: [u8; 256] = {
        let punctuation = br#" _-,;:!?.'"()[]{}@*/\&#%`^+<=>|~$"#;
        let mut weights = [0; 256];
        let mut byte = 0;
        while byte < weights.len() {
            weights[byte] = (byte as u8).to_ascii_lowercase();
            byte += 1;
        }
        let mut position = 0;
        while position < punctuation.len() {
            weights[punctuation[position] as usize] = position as u8;
            position += 1;
        }
        weights
    };
    let rank = |byte: u8| WEIGHTS[byte as usize];
    names.sort_unstable_by(|a, b| {
        a.bytes()
            .map(rank)
            .cmp(b.bytes().map(rank))
            // Only ASCII case can still differ. Lowercase comes first.
            .then_with(|| b.cmp(a))
    });
}

/// Generate one reusable selector per active row, or None if the selection
/// would be ambiguous. Filtering the display must never change the lookup.
pub(crate) fn reusable_ids<'a>(
    catalog: &'a ModelCatalog,
    filter: Option<&'a str>,
) -> impl Iterator<Item = Option<String>> + 'a {
    let providers = index(&catalog.providers, |p| &p.id);
    let models = index(&catalog.models, |m| &m.id);
    catalog
        .models
        .iter()
        .filter(move |m| m.retired_replacement.is_none() && filter.is_none_or(|p| p == m.provider))
        .map(move |model| {
            let &(provider, true) = providers.get(model.provider.as_str())? else {
                return None;
            };
            if !models.get(model.id.as_str())?.1
                || model.id.trim().is_empty()
                || provider.id.trim().is_empty()
            {
                return None;
            }
            let literal = |name: &str| models.get(name).map(|&(m, _)| m);
            let qualified = qualify(Some(provider), model);
            // The bare ID is exact and unique by construction, even when
            // another provider owns the literal spelling of the qualified ID.
            if lookup(&qualified, literal, |p, id| {
                literal(id).filter(|m| m.provider == p)
            })
            .is_ok_and(|(selected, variant)| variant.is_none() && selected.id == model.id)
            {
                Some(qualified)
            } else {
                Some(model.id.clone())
            }
        })
}

fn catalog_match<'c, 'r>(
    catalog: &'c ModelCatalog,
    requested: &'r str,
) -> Result<(&'c ModelSpec, Option<&'r str>), ConfigError> {
    lookup(
        requested,
        |id| catalog.model(id),
        |provider, id| {
            catalog
                .models
                .iter()
                .find(|m| m.provider == provider && m.id == id)
        },
    )
}

/// Check the CLI interpretation of a non-literal agent declaration without
/// enabling that spelling as an override. A literal ID still takes priority.
pub(super) fn conflicting_reference(catalog: &ModelCatalog, requested: &str) -> bool {
    catalog_match(catalog, requested).is_ok_and(|(model, _)| {
        matches!(
            opencode_integrations::config::resolve_model(catalog, &model.id),
            Err(ConfigError::AmbiguousModel | ConfigError::AmbiguousProvider)
        )
    })
}

pub(crate) fn resolve(
    catalog: &ModelCatalog,
    requested: &str,
) -> Result<(String, Option<Variant>), SelectionError> {
    let (model, suffix) = catalog_match(catalog, requested)?;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_order_delays_case_ties_and_preserves_exact_spelling() {
        let mut names = [
            "α", "Z", "ä", "9", "~", "alpha", "Ab", "ab", "aB", "ab", "a-b", "A-b", "a/b", "a.b",
            "a_b", "10", "Alpha", "A-b!", "Ab/a", "ab/z", "a-B",
        ]
        .map(String::from);
        sort_selectors(&mut names);
        assert_eq!(
            names,
            [
                "~", "10", "9", "a_b", "a-b", "a-B", "A-b", "A-b!", "a.b", "a/b", "ab", "ab", "aB",
                "Ab", "Ab/a", "ab/z", "alpha", "Alpha", "Z", "ä", "α"
            ]
        );
    }

    #[test]
    fn every_active_bundled_model_selector_resolves_to_its_catalog_provider_without_a_variant() {
        let catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        for filter in
            std::iter::once(None).chain(catalog.providers.iter().map(|p| Some(p.id.as_str())))
        {
            let rows: Vec<_> = catalog
                .models
                .iter()
                .filter(|m| {
                    m.retired_replacement.is_none() && filter.is_none_or(|p| p == m.provider)
                })
                .collect();
            let ids: Vec<_> = reusable_ids(&catalog, filter).collect();
            assert_eq!(ids.len(), rows.len());
            for (row, name) in rows.into_iter().zip(ids) {
                let name = name.unwrap();
                let Ok((stored, variant)) = resolve(&catalog, &name) else {
                    panic!("unselectable bundled choice {name}");
                };
                assert!(variant.is_none());
                assert_eq!(stored, row.id);
                assert_eq!(catalog.model(&stored).unwrap().provider, row.provider);
            }
        }
    }
}
