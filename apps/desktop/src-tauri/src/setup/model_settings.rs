//! Optional per-model overrides approved at custom provider setup. Only these
//! fields can cross from the preview into the catalog, never prices or routing.

use std::collections::BTreeMap;

use opencode_core::{ImageInput, InputMedia, ModelSpec, PdfInput, ReasoningEffort};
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
        if let Some(window) = self.context_window {
            model.context_window = validate_custom_context_window(Some(window))?;
        }
        if let Some(input) = self.max_input {
            // Store the reported limit. The shared context can further
            // constrain actual requests without changing this declaration.
            model.max_input = Some(
                std::num::NonZeroU32::new(input)
                    .ok_or_else(|| "The input limit must be at least one token.".to_owned())?,
            );
        }
        if let Some(output) = self.max_output {
            if !(1..=model.context_window.min(1_000_000)).contains(&output) {
                return Err("The output limit must fit the context window and be between 1 and 1,000,000 tokens.".into());
            }
            model.max_output = output;
        } else {
            model.max_output = default_output(model.context_window);
        }
        model.supports_tools = self.tools;
        if self.vision.is_some() || self.pdf.is_some() {
            model.input_media = Some(InputMedia {
                images: self.vision.map(|enabled| {
                    if enabled {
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
                    }
                }),
                // Discovery cannot prove the gateway will avoid a paid parser.
                pdf: self.pdf.map(|enabled| {
                    if enabled {
                        PdfInput::Gateway
                    } else {
                        PdfInput::Unsupported
                    }
                }),
                ..Default::default()
            });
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
        if model.supports_thinking || self.efforts.is_some() {
            model.reasoning_efforts = Some(self.efforts.clone().unwrap_or_default());
        }
        Ok(())
    }
}

fn default_output(context_window: u32) -> u32 {
    (context_window / 4).clamp(1024, 32_768)
}

pub(super) fn build_specs(
    provider: &str,
    remote_ids: &[String],
    catalog_ids: Vec<String>,
    context_window: u32,
    settings: &[CustomModelSettings],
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
        let mut model = ModelSpec {
            id,
            provider: provider.to_owned(),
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
        };
        if let Some(row) = by_id.remove(remote.as_str()) {
            row.apply(&mut model)?;
        }
        specs.push(model);
    }
    if !by_id.is_empty() {
        return Err(invalid());
    }
    Ok(specs)
}
