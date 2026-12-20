//! Provider-reported request totals are separate from token counters and
//! catalog estimates. No model ID or server-supplied routing hint is trusted.

use super::{StreamChunk, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    OpenRouter,
    OpenCode,
    Xai,
}

impl Source {
    /// Check both the selected provider and the original configured URL.
    /// Request construction can trim multiple slashes or select Responses
    /// for a specific model. Neither should expand this allowlist.
    pub(super) fn for_route(provider: &str, base: &str) -> Option<Self> {
        let base = base.strip_suffix('/').unwrap_or(base);
        let base = base
            .strip_suffix("/chat/completions")
            .or_else(|| base.strip_suffix("/responses"))
            .unwrap_or(base);
        match (provider, base) {
            ("openrouter", "https://openrouter.ai/api/v1") => Some(Self::OpenRouter),
            ("opencode", "https://opencode.ai/inference/openai/v1") => Some(Self::OpenCode),
            ("xai", "https://api.x.ai/v1" | "https://api.grok.com/v1") => Some(Self::Xai),
            _ => None,
        }
    }

    pub(super) fn reported(self, usage: &Value) -> Option<StreamChunk> {
        let usd = match self {
            // Cost already includes any router-run tools. Never add upstream
            // cost details or infer a charge from the BYOK flag.
            // https://openrouter.ai/docs/cookbook/administration/usage-accounting
            Self::OpenRouter => usage["cost"].as_f64()?,
            // With a user-provided key OpenCode may only know list pricing.
            // https://opencode.ai/docs/console/api/inference/
            Self::OpenCode => {
                if let Some(details) = usage.get("opencode") {
                    if !matches!(
                        details.as_object()?.get("estimated"),
                        None | Some(Value::Bool(false))
                    ) {
                        return None;
                    }
                }
                usage["cost"].as_f64()?
            }
            // https://docs.grok.com/developers/cost-tracking
            Self::Xai => {
                let ticks = usage["cost_in_usd_ticks"].as_f64()?;
                if ticks.fract() != 0.0 {
                    return None;
                }
                ticks / 10_000_000_000.0
            }
        };
        (usd.is_finite() && usd >= 0.0).then_some(StreamChunk::ProviderCharge { usd })
    }
}

#[cfg(test)]
mod tests;
