//! Optional per-model overrides approved at custom provider setup. Only these
//! fields can cross from the preview into the catalog, never prices or routing.

use std::collections::BTreeMap;

use opencode_core::{ImageInput, ModelCatalog, ModelSpec, PdfInput, ProviderSpec, ReasoningEffort};
use serde::{Deserialize, Serialize};

use super::validate_custom_context_window;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomModelSettings {
    /// The remote model ID, before any local disambiguation.
    pub id: String,
    pub context_window: Option<u32>,
    pub max_input: Option<u32>,
    pub max_output: Option<u32>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub pdf: Option<bool>,
    pub reasoning: Option<bool>,
    pub efforts: Option<Vec<ReasoningEffort>>,
}

impl CustomModelSettings {
    fn apply(&self, model: &mut ModelSpec) -> Result<(), String> {
        if let Some(input) = self.max_input {
            // Discovery can narrow an existing prompt cap but cannot raise
            // it. The shared context independently limits actual requests.
            let limit = std::num::NonZeroU32::new(input)
                .ok_or_else(|| "The input limit must be at least one token.".to_owned())?;
            model.max_input = Some(model.max_input.map_or(limit, |old| old.min(limit)));
        }
        if let Some(output) = self.max_output {
            if !(1..=model.context_window.min(1_000_000)).contains(&output) {
                return Err("The output limit must fit the context window and be between 1 and 1,000,000 tokens.".into());
            }
            model.max_output = output;
        }
        if let Some(tools) = self.tools {
            model.supports_tools = Some(tools);
        }
        if let Some(enabled) = self.vision {
            let media = model.input_media.get_or_insert_with(Default::default);
            media.images = Some(if enabled {
                [
                    ImageInput::Png,
                    ImageInput::Jpeg,
                    ImageInput::Gif,
                    ImageInput::Webp,
                ]
                .into_iter()
                .collect()
            } else {
                Default::default()
            });
        }
        if let Some(enabled) = self.pdf {
            // Discovery cannot prove the gateway will avoid a paid parser.
            let media = model.input_media.get_or_insert_with(Default::default);
            media.pdf = Some(if enabled {
                PdfInput::Gateway
            } else {
                PdfInput::Unsupported
            });
        }
        if self.reasoning.is_none() && self.efforts.is_none() {
            return Ok(());
        }
        if let Some(levels) = self.efforts.as_deref() {
            if levels.len() > 6
                || levels.contains(&ReasoningEffort::Persistent)
                || levels
                    .iter()
                    .enumerate()
                    .any(|(i, level)| levels[..i].contains(level))
                || (self.reasoning == Some(false) && !levels.is_empty())
            {
                return Err("Review the selected reasoning levels for this model.".into());
            }
        }
        model.supports_thinking = self.reasoning.unwrap_or_else(|| {
            self.efforts
                .as_ref()
                .is_some_and(|levels| !levels.is_empty())
        });
        // A gateway advertising reasoning does not imply it accepts every
        // effort. No advertised levels means use only its provider default.
        model.reasoning_efforts = (model.supports_thinking || self.efforts.is_some())
            .then(|| self.efforts.clone().unwrap_or_default());
        Ok(())
    }
}

fn default_output(context_window: u32) -> u32 {
    (context_window / 4).clamp(1024, 32_768)
}

pub(super) fn build_specs(
    provider: &ProviderSpec,
    remote_ids: &[String],
    catalog_ids: Vec<String>,
    context_window: Option<u32>,
    settings: &[CustomModelSettings],
    same_endpoint: Option<(&ProviderSpec, &ModelCatalog)>,
) -> Result<Vec<ModelSpec>, String> {
    let invalid = || "Use settings once per selected model ID.".to_owned();
    if settings.len() > remote_ids.len() || catalog_ids.len() != remote_ids.len() {
        return Err(invalid());
    }
    let mut by_id = BTreeMap::new();
    for row in settings {
        if by_id.insert(row.id.as_str(), row).is_some() {
            return Err(invalid());
        }
    }
    let mut specs = Vec::with_capacity(catalog_ids.len());
    for (id, remote) in catalog_ids.into_iter().zip(remote_ids) {
        // A settings row may contain just one reviewed field. Restore
        // other declarations only for the same local ID and wire model.
        // As in the user overlay, the final row for a local ID wins.
        let prior = same_endpoint.and_then(|(old, catalog)| {
            if old.model_aliases.get(&id) != provider.model_aliases.get(&id) {
                return None;
            }
            catalog
                .models
                .iter()
                .rfind(|m| m.id == id)
                .filter(|m| m.provider == provider.id)
        });
        let row = by_id.remove(remote.as_str());
        let context_window = validate_custom_context_window(
            row.and_then(|r| r.context_window)
                .or(context_window)
                .or_else(|| prior.map(|old| old.context_window)),
        )?;
        let mut model = prior.cloned().unwrap_or_else(|| ModelSpec {
            id,
            provider: provider.id.clone(),
            context_window,
            max_input: None,
            max_output: default_output(context_window),
            supports_thinking: false,
            reasoning_efforts: None,
            retired_replacement: None,
            input_media: None,
            supports_tools: None,
            release: None,
            edit_tools: None,
            supports_caching: false,
            input_cost_per_mtok: 0.0,
            output_cost_per_mtok: 0.0,
        });
        model.context_window = context_window;
        model.max_output = model.max_output.min(context_window);
        if let Some(row) = row {
            row.apply(&mut model)?;
        }
        specs.push(model);
    }
    if !by_id.is_empty() {
        return Err(invalid());
    }
    Ok(specs)
}
