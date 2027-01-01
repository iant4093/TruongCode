//! Per-call child model routing. Only catalog model IDs can select a
//! provider. No user-supplied endpoint or credential enters the resolver.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::live_provider;
use opencode_core::agent::{
    AgentRunnerConfig, ChildModel, ChildModelResolver, DEFAULT_EXPLORE_SYSTEM_PROMPT,
    DEFAULT_GENERAL_SYSTEM_PROMPT,
};
use opencode_core::model::{ModelCatalog, ModelSpec};
use opencode_core::provider::{Provider, ReasoningEffort};
use opencode_core::{PermissionRule, ToolError};
use opencode_integrations::config::{AuthStore, ConfigPaths};

use super::{
    build_provider, compose_system_prompt, optimize_system_prompt, ProviderPreferences,
    ProviderWorkspace, Runtime,
};

/// Keep guidance separate from authored text. A per-call model override
/// can change tool support in either direction.
#[derive(Default)]
pub(super) struct WorkerPrompts {
    pub explore: Option<String>,
    pub general: Option<String>,
    custom: BTreeMap<String, (String, String)>,
}

impl WorkerPrompts {
    pub(super) fn new(explore: Option<String>, general: Option<String>) -> Self {
        Self {
            explore,
            general,
            custom: BTreeMap::new(),
        }
    }

    pub(super) fn custom(
        &mut self,
        name: &str,
        body: &str,
        model: &ModelSpec,
        section: Option<String>,
    ) -> String {
        let Some(section) = section else {
            return body.to_owned();
        };
        let prompt = custom_prompt(body, &section, model);
        self.custom
            .insert(name.to_owned(), (body.to_owned(), section));
        prompt
    }
}

fn custom_prompt(body: &str, section: &str, model: &ModelSpec) -> String {
    if model.supports_tools == Some(false) {
        body.to_owned()
    } else {
        compose_system_prompt(body, section)
    }
}

pub(super) struct CatalogModels {
    catalog: ModelCatalog,
    custom_endpoints: BTreeMap<String, String>,
    auth: AuthStore,
    paths: ConfigPaths,
    permissions: Vec<PermissionRule>,
    review_check: Box<dyn Fn() -> Option<opencode_core::agent::TaskTextCheck> + Send + Sync>,
    workspace: ProviderWorkspace,
    preferences: ProviderPreferences,
    main: (String, Arc<dyn Provider>),
    effort: Option<ReasoningEffort>,
    worker_prompts: WorkerPrompts,
    agents: BTreeMap<
        String,
        (
            opencode_integrations::config::CustomAgentDefinition,
            ModelSpec,
        ),
    >,
    // None marks a collision. For example, meta/muse-ember-1.1 is both
    // an OpenRouter model ID and a qualified ID on the direct provider.
    routes: BTreeMap<String, Option<usize>>,
}

fn safe_id(id: &str) -> bool {
    id.len() <= 256 && ChildModel::valid_route_id(id)
}

fn safe_provider(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-~:+".contains(&b))
}

fn routes(catalog: &ModelCatalog) -> BTreeMap<String, Option<usize>> {
    let mut names = BTreeMap::new();
    for (index, model) in catalog.models.iter().enumerate() {
        if !safe_provider(&model.provider) || !safe_id(&model.id) {
            continue;
        }
        let qualified = super::model_choice::qualified_id(catalog, model);
        let literal = (model.id != qualified).then(|| model.id.clone());
        for name in std::iter::once(qualified).chain(literal) {
            names
                .entry(name)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    names
}

impl CatalogModels {
    /// Metadata for the directory. Always take selectable routes from
    /// chat_routes, which rechecks credentials and collisions on each call.
    pub(super) fn directory_catalog(&self) -> (&ModelCatalog, &str) {
        (&self.catalog, &self.main.0)
    }

    /// Return only routes which can be selected both now and when the
    /// session is reopened. Session storage persists the unqualified ID.
    pub(super) fn chat_routes(&self) -> Vec<(String, &ModelSpec)> {
        let mut counts = BTreeMap::new();
        for model in &self.catalog.models {
            *counts.entry(&model.id).or_insert(0usize) += 1;
        }
        let primary_available = self
            .catalog
            .provider(&self.main.0)
            .is_some_and(|p| self.auth.has_api_key(p).unwrap_or(false));
        self.models()
            .into_iter()
            .filter_map(|reference| {
                let index = self.routes.get(&reference).copied().flatten()?;
                let model = &self.catalog.models[index];
                ((primary_available || model.provider != self.main.0)
                    && counts.get(&model.id) == Some(&1)
                    && self
                        .catalog
                        .providers
                        .iter()
                        .filter(|p| p.id == model.provider)
                        .count()
                        == 1)
                    .then_some((reference, model))
            })
            .collect()
    }

    pub(super) fn new(
        runtime: &Runtime,
        parent: &AgentRunnerConfig,
        worker_prompts: WorkerPrompts,
    ) -> Self {
        Self {
            routes: routes(&runtime.loaded.catalog),
            catalog: runtime.loaded.catalog.clone(),
            custom_endpoints: runtime
                .loaded
                .catalog
                .providers
                .iter()
                .filter_map(|spec| {
                    Some((
                        spec.id.clone(),
                        spec.api.as_ref()?.endpoint(&spec.base_url)?,
                    ))
                })
                .collect(),
            auth: runtime.loaded.auth_store(),
            paths: runtime.loaded.paths.clone(),
            permissions: runtime.loaded.config.permission_rules().to_vec(),
            review_check: Box::new(runtime.task_guard()),
            workspace: ProviderWorkspace::active(&runtime.workspace_root, &runtime.repository),
            preferences: ProviderPreferences::from_loaded(&runtime.loaded),
            main: (parent.model.provider.clone(), parent.provider.clone()),
            effort: runtime
                .reasoning_effort
                .or(runtime.loaded.config.reasoning_effort),
            worker_prompts,
            agents: runtime
                .custom_agents
                .iter()
                .filter(|custom| {
                    custom.is_subagent_selectable() && custom.definition.model.is_some()
                })
                .map(|custom| {
                    (
                        custom.definition.name.clone(),
                        (custom.definition.clone(), custom.model.clone()),
                    )
                })
                .collect(),
        }
    }
}

fn worker_efforts(model: &ModelSpec) -> impl Iterator<Item = ReasoningEffort> {
    model
        .reasoning_efforts()
        .into_iter()
        .filter(|level| *level != ReasoningEffort::Persistent)
}

// Report only explicitly configured input capabilities. In particular an
// absent or replaced catalog route says nothing about a gateway's PDF fees.
fn media_summary(model: &ModelSpec) -> Option<String> {
    use opencode_core::PdfInput;
    let media = model.input_media.as_ref()?;
    let mut notes = Vec::new();
    if let Some(images) = &media.images {
        if images.is_empty() {
            notes.push("no images".into());
        } else {
            notes.push(
                images
                    .iter()
                    .map(|kind| kind.mime())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
    }
    if let Some(pdf) = media.pdf {
        notes.push(
            match pdf {
                PdfInput::Native => "inline PDF",
                PdfInput::Parsed => "PDF extraction",
                PdfInput::Gateway => "PDF via gateway (parsing may cost extra)",
                PdfInput::Unsupported => "no PDF",
            }
            .into(),
        );
    }
    if let Some(recordings) = media.recordings {
        notes.push(
            match recordings {
                opencode_core::RecordingInput::Audio => "audio (except FLAC)",
                opencode_core::RecordingInput::AudioVideo => "audio and video",
            }
            .to_owned(),
        );
    }
    (!notes.is_empty()).then(|| notes.join(" · "))
}

impl ChildModelResolver for CatalogModels {
    fn configured_effort(
        &self,
        agent: &str,
        inherited: Option<ReasoningEffort>,
    ) -> Result<Option<ReasoningEffort>, ToolError> {
        let Some((definition, model)) = self.agents.get(agent) else {
            return Ok(inherited);
        };
        let changed = || {
            ToolError::InvalidInput(
            "The worker's configured model or agent changed. Reload the project before retrying.".into()
        )
        };
        let name = definition.model.as_deref().ok_or_else(changed)?;
        if !opencode_integrations::config::load_custom_agents(&self.paths)
            .is_ok_and(|current| current.agents.get(agent) == Some(definition))
        {
            return Err(changed());
        }
        let live = super::offline_catalog(&self.paths).ok_or_else(changed)?;
        let variant = match super::agent_selectors::review(&self.catalog, &live, name)
            .map_err(|reason| ToolError::InvalidInput(reason.into()))?
        {
            super::PrimaryOverride::Selected(route, effort)
                if route.model.id == model.id && route.provider.id == model.provider =>
            {
                effort
            }
            // An unavailable declared model uses the existing fallback. Its
            // variant must not affect a request to another destination.
            _ => None,
        };
        Ok(super::agent_selectors::worker_effort(
            variant, inherited, model,
        ))
    }

    fn review_description(
        &self,
        route: &opencode_core::agent::ChildRoute,
        details: &str,
        prompt: &str,
    ) -> Option<String> {
        let (kind, endpoint) = route.endpoint.as_ref()?;
        if self.endpoint(&route.provider)? != (*kind, endpoint.as_str()) {
            return None;
        }
        let url = reqwest::Url::parse(endpoint).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return None;
        }
        let origin = url.origin().ascii_serialization();
        if origin.len() > 300 {
            return None;
        }
        let description = format!("Destination {origin}\n{details}");
        let check = (self.review_check)()?;
        (check(prompt) && check(&description)).then_some(description)
    }

    fn endpoint(&self, provider: &str) -> Option<(opencode_core::ProviderKind, &str)> {
        let spec = self.catalog.provider(provider)?;
        let endpoint = if spec.api.is_some() {
            self.custom_endpoints.get(provider)?
        } else {
            &spec.base_url
        };
        Some((spec.kind, endpoint.as_str()))
    }

    fn models(&self) -> Vec<String> {
        let mut available = BTreeMap::new();
        // Match the catalog order within each group. Prefer the parent
        // provider so that cross-provider routing is always a deliberate choice.
        let mut choices = self
            .catalog
            .models
            .iter()
            .enumerate()
            .filter(|(_, model)| model.retired_replacement.is_none())
            .filter_map(|(index, model)| {
                let provider = self.catalog.provider(&model.provider)?;
                let qualified = super::model_choice::qualified_id(&self.catalog, model);
                let choice = [qualified, model.id.clone()]
                    .into_iter()
                    .find(|name| self.routes.get(name) == Some(&Some(index)))?;
                let configured = available.entry(provider.id.as_str()).or_insert_with(|| {
                    provider.id == self.main.0 || self.auth.has_api_key(provider).unwrap_or(false)
                });
                configured.then_some((provider.id != self.main.0, choice))
            })
            .collect::<Vec<_>>();
        choices.sort_by_key(|(other, _)| *other);
        choices.into_iter().map(|(_, name)| name).collect()
    }

    fn provider_id(&self, id: &str) -> Option<&str> {
        let index = self.routes.get(id).copied().flatten()?;
        Some(&self.catalog.models[index].provider)
    }

    fn describe(&self, id: &str) -> Option<String> {
        let index = self.routes.get(id).copied().flatten()?;
        let model = &self.catalog.models[index];
        let mut description = format!("{} context", model.context_window);
        if model.max_input.is_some() {
            description.push_str(&format!(" · {} max input", model.input_window()));
        }
        description.push_str(&format!(" · {} max output", model.max_output));
        if model.supports_tools == Some(false) {
            description.insert_str(0, "chat only, no tools · ");
        }
        let (input, output) = (model.input_cost_per_mtok, model.output_cost_per_mtok);
        if opencode_integrations::config::model_pricing_known(&self.catalog, model) {
            description.push_str(&format!(" · ${input}/${output} per Mtok in/out"));
        } else {
            description.push_str(" · pricing unspecified");
        }
        if model.supports_reasoning_effort() {
            description.push_str(" · #default");
            for effort in worker_efforts(model) {
                description.push_str(" #");
                description.push_str(effort.as_str());
            }
        }
        if let Some(media) = media_summary(model) {
            description.push_str(" · ");
            description.push_str(&media);
        }
        Some(description)
    }

    fn resolve(&self, id: &str) -> Result<ChildModel, ToolError> {
        let (name, variant) = id
            .split_once('#')
            .map_or((id, None), |(name, variant)| (name, Some(variant)));
        let index = match self.routes.get(name) {
            Some(Some(index)) => *index,
            Some(None) => {
                return Err(ToolError::InvalidInput(
                    "Ambiguous child model. Use an unambiguous choice from subagent action=models."
                        .into(),
                ))
            }
            None => {
                return Err(ToolError::InvalidInput(
                    "Unknown child model. Choose a catalog ID from subagent action=models.".into(),
                ))
            }
        };
        let model = &self.catalog.models[index];
        if let Some(message) = model.retirement_notice() {
            return Err(ToolError::InvalidInput(message));
        }
        let spec = self.catalog.provider(&model.provider).ok_or_else(|| {
            ToolError::InvalidInput("The child model has no configured provider.".into())
        })?;
        let reasoning_effort = match variant {
            Some("default") => None,
            Some(value)
                if value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
            {
                Some(
                    ReasoningEffort::parse(value)
                        .filter(|effort| worker_efforts(model).any(|allowed| allowed == *effort))
                        .ok_or_else(|| {
                            ToolError::InvalidInput(
                                "Unsupported child model reasoning variant.".into(),
                            )
                        })?,
                )
            }
            Some(_) => {
                return Err(ToolError::InvalidInput(
                    "Unsupported child model reasoning variant.".into(),
                ))
            }
            None => self
                .effort
                .filter(|effort| worker_efforts(model).any(|allowed| allowed == *effort)),
        };
        let provider = if spec.id == self.main.0 {
            self.main.1.clone()
        } else {
            let key = live_provider::key(
                &self.paths,
                &self.permissions,
                spec,
                model,
                |catalog| {
                    // A new literal ID can shadow a previously qualified route.
                    routes(catalog)
                        .get(name)
                        .copied()
                        .flatten()
                        .is_some_and(|index| catalog.models[index] == *model)
                },
                || self.auth.resolve_api_key(spec),
            )
            .map_err(|error| {
                ToolError::InvalidInput(
                    match error {
                        live_provider::KeyError::Stale => live_provider::STALE,
                        live_provider::KeyError::Unavailable(_) => {
                            "Child model provider credentials are missing or unavailable."
                        }
                    }
                    .to_owned(),
                )
            })?;
            build_provider(spec, &key, &self.workspace, self.preferences)
        };
        Ok(ChildModel {
            provider,
            model: model.clone(),
            reasoning_effort,
        })
    }

    fn system_prompt(&self, agent: &str, model: &ModelSpec) -> Option<String> {
        let (base, section) = match agent {
            "explore" => (
                DEFAULT_EXPLORE_SYSTEM_PROMPT,
                self.worker_prompts.explore.as_deref(),
            ),
            "general" => (
                DEFAULT_GENERAL_SYSTEM_PROMPT,
                self.worker_prompts.general.as_deref(),
            ),
            name => {
                return self
                    .worker_prompts
                    .custom
                    .get(name)
                    .map(|(body, section)| custom_prompt(body, section, model))
            }
        };
        Some(worker_prompt(base, model, section))
    }
}

pub(super) fn worker_prompt(base: &str, model: &ModelSpec, section: Option<&str>) -> String {
    let prompt = optimize_system_prompt(base, &model.id);
    match section {
        Some(section) if model.supports_tools != Some(false) => {
            compose_system_prompt(&prompt, section)
        }
        _ => prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_integrations::config::load_model_catalog;

    #[test]
    fn model_notes_distinguish_unknown_disabled_and_gateway_media() {
        use opencode_core::{ImageInput, InputMedia, PdfInput};
        let catalog = load_model_catalog(None).unwrap();
        let mut model = catalog.model("gpt-6.3-astra").unwrap().clone();
        model.input_media = None;
        assert_eq!(media_summary(&model), None);
        model.input_media = Some(InputMedia::default());
        assert_eq!(media_summary(&model), None);
        for (input, phrase) in [
            (PdfInput::Native, "inline PDF"),
            (PdfInput::Unsupported, "no PDF"),
            (
                PdfInput::Gateway,
                "PDF via gateway (parsing may cost extra)",
            ),
            (PdfInput::Parsed, "PDF extraction"),
        ] {
            model.input_media = Some(InputMedia {
                pdf: Some(input),
                images: Some([ImageInput::Png, ImageInput::Webp].into()),
                ..Default::default()
            });
            assert_eq!(
                media_summary(&model).unwrap(),
                format!("image/png, image/webp · {phrase}")
            );
        }
        model.input_media = Some(InputMedia {
            images: Some(Default::default()),
            ..Default::default()
        });
        assert_eq!(media_summary(&model).as_deref(), Some("no images"));
        for (input, note) in [
            (opencode_core::RecordingInput::Audio, "audio (except FLAC)"),
            (opencode_core::RecordingInput::AudioVideo, "audio and video"),
        ] {
            model.input_media.as_mut().unwrap().recordings = Some(input);
            assert_eq!(
                media_summary(&model).unwrap(),
                format!("no images · {note}")
            );
        }
    }

    #[test]
    fn bundled_model_routes_have_unambiguous_spellings_for_each_provider() {
        let catalog = load_model_catalog(None).unwrap();
        let astra = catalog.model("gpt-6.3-astra").unwrap();
        assert!(astra
            .reasoning_efforts()
            .contains(&ReasoningEffort::Persistent));
        assert!(!worker_efforts(astra).any(|level| level == ReasoningEffort::Persistent));
        assert!(worker_efforts(astra).any(|level| level == ReasoningEffort::Max));
        let routes = routes(&catalog);
        for (i, model) in catalog.models.iter().enumerate() {
            let qualified = format!("{}/{}", model.provider, model.id);
            assert!(
                routes.get(&qualified) == Some(&Some(i)) || routes.get(&model.id) == Some(&Some(i)),
                "{qualified}"
            );
        }
        assert_eq!(routes.get("meta/muse-ember-1.1"), Some(&None));
        assert!(!safe_id("https://host"));
        assert!(!safe_id("id\nother"));
        assert!(!safe_id("id#variant"));
        assert!(safe_id("@org/模型@v3"));
        assert!(!safe_provider("@org"));
        assert!(!safe_provider("模型"));
        assert!(!safe_provider("vendor/group"));
    }
}
