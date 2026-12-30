//! Bind the agent the user reviewed to the independently built turn runtime.
//! Keep the selection owned across the await. A rejected send must not clear
//! a saved agent, create a root or worker, or issue a provider request.

use super::*;
use opencode_core::model::{ModelSpec, ProviderSpec};
use opencode_tui::runtime::AgentModelReview;

pub(super) const CHANGED: &str =
    "The agent or its model changed. Reload the workspace and try again.";

#[derive(PartialEq)]
enum Choice {
    Chat(Box<(ModelSpec, ProviderSpec)>),
    Explicit(Option<Box<CustomAgentDefinition>>),
    Agent(AgentModelReview, Option<Box<(ModelSpec, ProviderSpec)>>),
}

fn choice(
    runtime: &Runtime,
    name: &str,
    explicit_model: bool,
    chat_model: &str,
) -> Result<Choice, String> {
    if name == DEFAULT_AGENT_ID {
        // An explicit command model has its own route review in send_prompt.
        // For an ordinary chat the model ID alone does not bind the provider
        // endpoint. Compare the full route across both runtime builds.
        if explicit_model {
            return Ok(Choice::Explicit(None));
        }
        let route = checked_model_route(runtime, chat_model, |_| CHANGED.to_owned())?;
        return Ok(Choice::Chat(Box::new((
            route.model.clone(),
            route.provider.clone(),
        ))));
    }
    let custom = match name {
        "general" | "explore" => None,
        _ => {
            let loaded = runtime
                .custom_agents
                .iter()
                .find(|item| item.definition.name == name)
                .map(|item| &item.definition)
                .ok_or(CHANGED)?;
            let current = load_custom_agents(&runtime.loaded.paths).map_err(|_| CHANGED)?;
            if current.agents.get(name) != Some(loaded) {
                return Err(CHANGED.into());
            }
            Some(loaded)
        }
    };
    // The separately checked command model overrides only model selection.
    // The selected agent's prompt, tools and permissions still have to match.
    if explicit_model {
        return Ok(Choice::Explicit(custom.cloned().map(Box::new)));
    }
    let reviewed = runtime.review_agent_model(name)?;
    // Inherited models need a receipt for the actual chat route too, whether
    // inherited intentionally or because the configured choice is unavailable.
    let automatic = match name {
        "general" => runtime.loaded.config.agents.general.is_none(),
        "explore" => runtime.loaded.config.agents.explore.is_none(),
        _ => custom.is_some_and(|a| a.model.is_none()),
    };
    let inherited = if automatic || reviewed.uses_fallback() {
        let route = checked_model_route(runtime, chat_model, |_| CHANGED.to_owned())?;
        Some(Box::new((route.model.clone(), route.provider.clone())))
    } else {
        None
    };
    Ok(Choice::Agent(reviewed, inherited))
}

pub(super) fn select(runtime: &Runtime, name: &str) -> Result<(), String> {
    choice(runtime, name, false, &runtime.model.id).map(|_| ())
}

fn stored(runtime: &Runtime, session: Option<&SessionRecord>) -> Result<Option<String>, String> {
    session
        .map(|row| runtime.repository.get_session_agent(row.id))
        .transpose()
        .map(Option::flatten)
        .map_err(|_| CHANGED.into())
}

pub(super) struct Review {
    saved: Option<String>,
    choice: Option<Choice>,
}

impl Review {
    pub(super) fn capture(
        runtime: &Runtime,
        session: Option<&SessionRecord>,
        displayed: Option<&str>,
        command: &CommandOverrides,
    ) -> Result<Self, String> {
        let saved = stored(runtime, session)?;
        // A hidden queue can belong to a different checkout. Never resolve
        // an agent against the displayed project's unrelated registration.
        if session.is_some_and(|row| row.workspace_path != runtime.workspace_key) {
            return Ok(Self {
                saved,
                choice: None,
            });
        }
        let prior = saved.as_deref().unwrap_or(DEFAULT_AGENT_ID);
        if session.is_some() && displayed.is_some_and(|selected| selected != prior) {
            return Err(CHANGED.into());
        }
        let (agent, _) = resolve_command_agent(runtime, command)?;
        let name = agent.as_deref().or(displayed).unwrap_or(prior);
        // A reopened chat can show a fallback for a removed catalog entry.
        // Only a background target can differ from the displayed base model.
        let model = match (displayed, session) {
            (None, Some(row)) => &row.model_id,
            _ => &runtime.model.id,
        };
        let choice = Some(choice(runtime, name, command.model.is_some(), model)?);
        Ok(Self { saved, choice })
    }

    pub(super) fn confirm(
        &self,
        runtime: &Runtime,
        session: Option<&SessionRecord>,
        draft: Option<&str>,
        command_agent: Option<&str>,
        explicit_model: bool,
    ) -> Result<String, String> {
        if self.saved != stored(runtime, session)? {
            return Err(CHANGED.into());
        }
        let selected = self.saved.as_deref().or(draft).unwrap_or(DEFAULT_AGENT_ID);
        let primary = normalize_agent(runtime, selected);
        if primary != selected && command_agent.is_none() {
            return Err(CHANGED.into());
        }
        let name = command_agent.unwrap_or(&primary);
        let current = choice(runtime, name, explicit_model, &runtime.model.id)?;
        if self
            .choice
            .as_ref()
            .is_some_and(|expected| expected != &current)
        {
            return Err(CHANGED.into());
        }
        Ok(primary)
    }
}
