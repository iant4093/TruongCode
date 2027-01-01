//! Additional fields of the two public gateway catalogs. Match the original
//! configured route, never a model ID, owner label or link from a response.
//! These are read-only hints for a model list, not per-request charges.

use super::{
    models::{count, least, price},
    DiscoveredModel, Source,
};
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub(super) enum Gateway {
    OpenRouter,
    Vercel,
    #[default]
    Other,
}

impl Gateway {
    pub(super) fn for_base(raw: &str) -> Self {
        let base = raw.strip_suffix('/').unwrap_or(raw);
        let base = base
            .strip_suffix("/chat/completions")
            .or_else(|| base.strip_suffix("/responses"))
            .unwrap_or(base);
        match base {
            "https://openrouter.ai/api/v1" => Self::OpenRouter,
            "https://ai-gateway.vercel.sh/v1" => Self::Vercel,
            _ => Self::Other,
        }
    }

    pub(super) fn refine(
        self,
        mut model: DiscoveredModel,
        source: Source,
        info: &Value,
    ) -> Option<DiscoveredModel> {
        if !matches!(source, Source::Models | Source::Fallback) {
            return Some(model);
        }
        // Public catalogs can still advertise routes on their way out.
        // Omit the entire ID if even one listed deployment is retiring.
        if !matches!(self, Self::Other)
            && (!info["expiration_date"].is_null()
                || info["deprecated"] == true
                || matches!(
                    info["status"].as_str(),
                    Some("deprecated" | "retired" | "disabled")
                ))
        {
            return None;
        }
        match self {
            Self::Other => return Some(model),
            Self::OpenRouter => {
                // The selected serving provider can have a smaller limit
                // than the route's advertised maximum.
                let top = &info["top_provider"];
                model.context_window = least(model.context_window, count(&top["context_length"]));
                model.max_output = least(model.max_output, count(&top["max_completion_tokens"]));
            }
            Self::Vercel => {
                // Several non-language APIs also report text output. Only
                // language models with text input and output can take chats.
                let inputs = info["modalities"]["input"].as_array()?;
                let outputs = info["modalities"]["output"].as_array()?;
                if info["type"] != "language"
                    || !inputs.iter().any(|item| item == "text")
                    || !outputs.iter().any(|item| item == "text")
                {
                    return None;
                }
                model.context_window = least(model.context_window, count(&info["context_window"]));
                model.max_output = least(model.max_output, count(&info["max_tokens"]));
                model.vision =
                    Some(model.vision != Some(false) && inputs.iter().any(|item| item == "image"));
                model.pdf =
                    Some(model.pdf != Some(false) && inputs.iter().any(|item| item == "pdf"));
                model.input_cost_per_mtok = price(&info["pricing"]["input"]);
                model.output_cost_per_mtok = price(&info["pricing"]["output"]);
            }
        }
        model.max_output = model
            .max_output
            .map(|output| output.min(model.context_window.unwrap_or(output)));
        Some(model)
    }
}

#[cfg(test)]
mod tests;
