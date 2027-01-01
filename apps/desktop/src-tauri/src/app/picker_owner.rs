//! Bind picker actions to the chat and routes shown before the IPC or phone
//! request arrived. A detail reply can change the chat without replacing the
//! visible list of models, so clients must be able to compare these separately.

use super::*;
use crate::dto::PickerReceipt;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const CHANGED: &str = "The chat or model changed. Reopen the picker and choose again.";

// As in setup, bind only local declarations, with a process-local nonce.
// No prompt, API key, credential store or environment lookup is involved.
fn binding(value: &impl serde::Serialize) -> Option<String> {
    static NONCE: OnceLock<Uuid> = OnceLock::new();
    let mut digest = Sha256::new();
    digest.update(NONCE.get_or_init(Uuid::new_v4).as_bytes());
    digest.update(serde_json::to_vec(value).ok()?);
    Some(format!("{:x}", digest.finalize()))
}

fn catalog(runtime: &Runtime) -> Option<String> {
    let catalog = &runtime.loaded.catalog;
    // Price, label and usage changes do not redirect a choice. Provider
    // declarations include the actual path, API and local-to-wire aliases.
    let models = catalog
        .models
        .iter()
        .map(|model| {
            (
                &model.id,
                &model.provider,
                model.reasoning_efforts(),
                &model.retired_replacement,
            )
        })
        .collect::<Vec<_>>();
    let agents = runtime
        .primary_agents()
        .into_iter()
        .map(|row| (&row.definition.name, &row.definition.model))
        .collect::<Vec<_>>();
    binding(&(&catalog.providers, models, agents))
}

pub(super) fn capture(
    runtime: &Runtime,
    session: Option<&SessionRecord>,
    mode: AgentMode,
    agent: &str,
    effective: &ModelSpec,
    effort: Option<ReasoningEffort>,
) -> Option<PickerReceipt> {
    let stored = session.map(|row| (row.id, row.created_at, row.parent_id, &row.model_id));
    // Automatic and unavailable primary overrides can follow the base model.
    // Their resolution belongs to this owner, not to the stable catalog.
    let primaries = runtime
        .primary_agents()
        .into_iter()
        .map(|row| (&row.definition.name, &row.model.id, &row.model.provider))
        .collect::<Vec<_>>();
    let owner = binding(&(
        &runtime.workspace_key,
        stored,
        mode,
        agent,
        &runtime.model.id,
        &runtime.model.provider,
        &effective.id,
        &effective.provider,
        effort,
        primaries,
    ))?;
    Some(PickerReceipt {
        owner,
        catalog: catalog(runtime)?,
    })
}

/// Preserve the original EffortTarget contract used by unrelated actions.
/// Only picker operations may carry the additional rendered-state receipt.
pub struct PickerTarget {
    pub(crate) owner: EffortTarget,
    pub(crate) picker: Option<PickerReceipt>,
}

impl From<EffortTarget> for PickerTarget {
    fn from(owner: EffortTarget) -> Self {
        Self {
            owner,
            picker: None,
        }
    }
}

impl PickerTarget {
    pub(crate) fn from_parts(
        target: Option<EffortTarget>,
        picker: Option<PickerReceipt>,
    ) -> Result<Option<Self>, String> {
        match (target, picker) {
            (Some(owner), picker) => Ok(Some(Self { owner, picker })),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(CHANGED.to_owned()),
        }
    }

    pub(super) fn check(&self, state: &Inner, runtime: &Arc<Runtime>) -> Result<(), String> {
        self.owner.check_picker(state, runtime)?;
        let Some(expected) = &self.picker else {
            return Ok(());
        };
        let session = state.session.as_ref();
        let model = runtime.effective_model_for_agent(&state.agent);
        let effort = state.draft_effort(runtime).map_or_else(
            || runtime.chat_effort(session, &state.agent, &model),
            |draft| draft.effort,
        );
        if capture(runtime, session, state.mode, &state.agent, &model, effort).as_ref()
            != Some(expected)
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }

    pub(super) fn check_rebuild(
        &self,
        state: &Inner,
        runtime: &Arc<Runtime>,
        rebuilt: &Runtime,
    ) -> Result<(), String> {
        self.check(state, runtime)?;
        if self
            .picker
            .as_ref()
            .is_some_and(|expected| catalog(rebuilt).as_ref() != Some(&expected.catalog))
        {
            return Err(CHANGED.to_owned());
        }
        Ok(())
    }
}
