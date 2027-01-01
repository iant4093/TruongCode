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

/// Chat providers can carry a final bill outside the usage object.
pub(super) enum Chat {
    Usage(Source),
    Vercel { skip_usage: bool },
}

impl Chat {
    pub(super) fn for_route(
        provider: &str,
        base: &str,
        protocol: &super::Protocol,
    ) -> Option<Self> {
        if provider == "vercel"
            && matches!(protocol, super::Protocol::Chat)
            && super::routes::direct_chat(provider, base).is_some()
        {
            return Some(Self::Vercel { skip_usage: false });
        }
        Source::for_route(provider, base).map(Self::Usage)
    }

    pub(super) fn observe(
        &mut self,
        usage: &Value,
        choice: Option<&serde_json::Map<String, Value>>,
    ) -> Option<StreamChunk> {
        let skip_usage = match self {
            Self::Usage(source) => return source.reported(usage),
            Self::Vercel { skip_usage } => skip_usage,
        };
        // The separate trailing usage frame carries the pre-surcharge amount.
        // Never replace a terminal gateway bill with that smaller snapshot.
        if let Some(gateway) = choice.and_then(vercel_metadata) {
            if let Some(total) = gateway.get("gatewayCost") {
                // A missing or corrupt total on a surcharged request is
                // not permission to treat the smaller subtotal as the bill.
                *skip_usage = true;
                return decimal_usd(total).map(|usd| StreamChunk::ProviderCharge { usd });
            }
            if !*skip_usage {
                let breakdown = gateway
                    .keys()
                    .any(|key| key.ends_with("Cost") && key != "marketCost");
                if breakdown || gateway.contains_key("cost") {
                    *skip_usage = true;
                    let cost = decimal_usd(gateway.get("cost")?)?;
                    let usd = if breakdown {
                        cost + decimal_usd(gateway.get("surchargeCost")?)?
                    } else {
                        cost
                    };
                    return usd
                        .is_finite()
                        .then_some(StreamChunk::ProviderCharge { usd });
                }
            }
        }
        if *skip_usage {
            return None;
        }
        let usd = usage["cost"].as_f64()?;
        (usd.is_finite() && usd >= 0.0).then_some(StreamChunk::ProviderCharge { usd })
    }
}

// https://vercel.com/docs/ai-gateway/observability-and-spend/response-metadata
// Billing metadata belongs to the final delta on the single accepted choice.
// Market rates, routing details and component surcharges are not totals.
fn vercel_metadata(
    choice: &serde_json::Map<String, Value>,
) -> Option<&serde_json::Map<String, Value>> {
    let reason = choice.get("finish_reason")?.as_str()?;
    if !matches!(
        reason,
        "stop" | "length" | "content_filter" | "tool_calls" | "function_call"
    ) {
        return None;
    }
    choice.get("delta")?["provider_metadata"]["gateway"].as_object()
}

fn decimal_usd(value: &Value) -> Option<f64> {
    let text = value.as_str()?;
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|ch| ch.is_ascii_digit());
    if !text.split_once('.').map_or_else(
        || digits(text),
        |(whole, fraction)| digits(whole) && digits(fraction),
    ) {
        return None;
    }
    text.parse::<f64>().ok().filter(|usd| usd.is_finite())
}

#[cfg(test)]
mod tests;
