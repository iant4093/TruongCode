//! Resolve all model-dependent services without starting project services.
//! Live terminal tabs share one workspace, MCP, LSP and snapshot manager, but
//! the selected provider, defaults and prompts must follow each individual chat.
use super::{
    build_provider, resolve_agent_model_wiring, resolve_auxiliary_model, resolve_explore_model,
    resolve_general_model, AgentMode, CompactionRoute, LoadedConfig, ModelSpec, Provider,
    ProviderPreferences, ProviderWorkspace, ReasoningEffort, ResolvedCustomAgent, Runtime,
    RuntimeError,
};
use std::{path::Path, sync::Arc};

pub(super) struct ChatModels {
    pub(super) provider_workspace: ProviderWorkspace,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) model: ModelSpec,
    pub(super) reasoning_effort: Option<ReasoningEffort>,
    pub(super) explore_provider: Arc<dyn Provider>,
    pub(super) explore_model: ModelSpec,
    pub(super) general_provider: Arc<dyn Provider>,
    pub(super) general_model: ModelSpec,
    pub(super) custom_agents: Vec<ResolvedCustomAgent>,
    pub(super) title_generation: Option<(Arc<dyn Provider>, ModelSpec)>,
    pub(super) compaction_route: CompactionRoute,
}

impl ChatModels {
    pub(super) fn resolve(
        loaded: &LoadedConfig,
        workspace_root: &Path,
        mode: AgentMode,
        requested: Option<&str>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, RuntimeError> {
        // --- model + provider for the selected mode / --model override -------
        let (provider_spec, model) = match requested {
            Some(model_id) => {
                let resolved = loaded.resolve_model(model_id)?;
                (resolved.provider.clone(), resolved.model.clone())
            }
            None => {
                let resolved = loaded.resolve_mode_model(mode)?;
                (resolved.provider.clone(), resolved.model.clone())
            }
        };
        // Reasoning effort: an explicit options override wins; otherwise the
        // persisted global/per-project `reasoning_effort` is used when the
        // selected model supports it. Unsupported/invalid persisted values fall
        // back to Default (None) safely instead of failing startup.
        let reasoning_effort = effort
            .or(loaded.config.reasoning_effort)
            .filter(|effort| model.reasoning_efforts().contains(effort));
        let provider_workspace = ProviderWorkspace::new(workspace_root);
        let api_key = loaded.resolve_api_key_for_provider(&provider_spec.id)?;
        let provider = build_provider(
            &provider_spec,
            &api_key,
            &provider_workspace,
            ProviderPreferences::from_loaded(loaded),
        );

        // --- cheap explore model/provider (T41) ------------------------------
        // `[agents.explore] model` is the Explore subagent / compaction /
        // Automatic-title model. Missing = Automatic (the selected chat model).
        // A stale preference (unknown model/provider or a provider key that is
        // unavailable) must never block startup: log a warning and fall back to
        // the selected chat model, exactly like an unavailable `title_model`.
        let (explore_provider_spec, explore_provider, explore_model) = match resolve_explore_model(
            loaded,
            &provider_workspace,
            &provider_spec,
            &provider,
        ) {
            Ok(Some(wiring)) => (wiring.provider_spec, wiring.provider, wiring.model),
            Ok(None) => (provider_spec.clone(), Arc::clone(&provider), model.clone()),
            Err(reason) => {
                tracing::warn!(
                    model = loaded.config.agents.explore.as_deref().unwrap_or_default(),
                    %reason,
                    "configured subagent model is unavailable; falling back to Automatic (the chat model)"
                );
                (provider_spec.clone(), Arc::clone(&provider), model.clone())
            }
        };

        // --- general subagent model/provider (T47) ----------------------------
        // `[agents.general] model` is used only by the write-capable General
        // child of the `subagent` tool. Missing = Automatic (the selected chat
        // model). A stale preference (unknown model/provider or a provider key
        // that is unavailable) must never block startup: log a warning and fall
        // back to the selected chat model, exactly like `[agents.explore]`.
        let (general_provider, general_model) = match resolve_general_model(
            loaded,
            &provider_workspace,
            &provider_spec,
            &provider,
            &explore_provider_spec,
            &explore_provider,
        ) {
            Ok(Some(wiring)) => (wiring.provider, wiring.model),
            Ok(None) => (Arc::clone(&provider), model.clone()),
            Err(reason) => {
                tracing::warn!(
                    model = loaded.config.agents.general.as_deref().unwrap_or_default(),
                    %reason,
                    "configured general subagent model is unavailable; falling back to Automatic (the chat model)"
                );
                (Arc::clone(&provider), model.clone())
            }
        };

        // --- custom subagents (T52) -------------------------------------------
        // Each loaded `.opencode/agents/*.md` definition's optional `model`
        // override is resolved against the catalog. Missing = Automatic (the
        // selected chat model). A stale/unknown model or a provider without a
        // key never blocks startup: log a warning and fall back to Automatic.
        // Custom agents never affect the main turn, Explore, General,
        // compaction or titling.
        let custom_agents: Vec<ResolvedCustomAgent> = loaded
            .custom_agents
            .values()
            .map(|definition| {
                let (provider, model) = match definition.model.as_deref() {
                    Some(model_id) => match super::model_choice::select(&loaded.catalog, model_id)
                        .map_err(|error| error.to_string())
                        .and_then(|(route, _)| resolve_agent_model_wiring(
                            loaded,
                            &provider_workspace,
                            &route.model.id,
                            &provider_spec,
                            &provider,
                            &explore_provider_spec,
                            &explore_provider,
                        )) {
                        Ok(wiring) => (wiring.provider, wiring.model),
                        Err(reason) => {
                            tracing::warn!(
                                agent = %definition.name,
                                model = %model_id,
                                %reason,
                                "configured custom agent model is unavailable; falling back to Automatic (the chat model)"
                            );
                            (Arc::clone(&provider), model.clone())
                        }
                    },
                    None => (Arc::clone(&provider), model.clone()),
                };
                ResolvedCustomAgent {
                    definition: definition.clone(),
                    provider,
                    model,
                }
            })
            .collect();

        // --- optional dedicated title-generation model (T19) -------------------
        // `title_model` missing = Automatic (unchanged explore/subagent wiring).
        // A stale preference (unknown model/provider or missing key) must never
        // block startup: log a warning and fall back to Automatic titling.
        let title_generation = match loaded.config.title_model.as_deref() {
            Some(model_id) => match resolve_auxiliary_model(
                loaded,
                &provider_workspace,
                model_id,
                &provider_spec,
                &provider,
                &explore_provider_spec,
                &explore_provider,
            ) {
                Ok(resolved) => Some(resolved),
                Err(reason) => {
                    tracing::warn!(
                        %model_id,
                        %reason,
                        "title model unavailable; falling back to Automatic title generation"
                    );
                    None
                }
            },
            None => None,
        };

        // Only a trusted global preference can opt in to another provider.
        // An unavailable custom route must not leak history to Explore, which
        // can have its own workspace-specific model.
        let compaction_route = match loaded.config.compaction_model.as_deref() {
            None => CompactionRoute::Automatic,
            Some(id) => match resolve_auxiliary_model(
                loaded,
                &provider_workspace,
                id,
                &provider_spec,
                &provider,
                &explore_provider_spec,
                &explore_provider,
            ) {
                Ok((provider, model)) if model.retired_replacement.is_none() => {
                    CompactionRoute::Custom {
                        provider,
                        model: Arc::new(model),
                    }
                }
                Ok(_) | Err(_) => {
                    tracing::warn!("Configured compaction model unavailable, using the chat model for summaries");
                    CompactionRoute::Session
                }
            },
        };

        Ok(Self {
            provider_workspace,
            provider,
            model,
            reasoning_effort,
            explore_provider,
            explore_model,
            general_provider,
            general_model,
            custom_agents,
            title_generation,
            compaction_route,
        })
    }
}

impl Runtime {
    /// Called only on a newly constructed, independent terminal tab. Never
    /// mutate or retire the foreground host when another provider is missing.
    pub(crate) fn select_tab_model(mut self, id: &str) -> Result<Self, &'static str> {
        if self.model.id == id {
            return Ok(self);
        }
        const STALE: &str =
            "The model, agent or settings changed. Reload before opening this chat.";
        const UNAVAILABLE: &str =
            "This model is unavailable. Check the provider settings before opening this chat.";
        if !self.handoff_settings_current() {
            return Err(STALE);
        }
        let (selected, variant) =
            super::model_choice::resolve(&self.loaded.catalog, id).map_err(|_| UNAVAILABLE)?;
        if variant.is_some() || selected != id {
            return Err(UNAVAILABLE);
        }
        let models = ChatModels::resolve(
            &self.loaded,
            &self.workspace_root,
            self.mode,
            Some(id),
            None,
        )
        .map_err(|_| UNAVAILABLE)?;
        if !self.handoff_settings_current() || models.model.id != id {
            return Err(STALE);
        }
        models.provider_workspace.bind(&self.repository);
        let section = self.mcp_instructions_for(&models.model);
        self.system_prompt = self.main_system_prompt_for_model(section.as_deref(), &models.model);
        self.provider = models.provider;
        self.model = models.model;
        self.reasoning_effort = models.reasoning_effort;
        self.explicit_variant = false;
        self.explore_provider = models.explore_provider;
        self.explore_model = models.explore_model;
        self.general_provider = models.general_provider;
        self.general_model = models.general_model;
        self.custom_agents = models.custom_agents;
        self.title_generation = models.title_generation;
        self.compaction_route = models.compaction_route;
        Ok(self)
    }
}
