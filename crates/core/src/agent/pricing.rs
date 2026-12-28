//! Per-request estimates for verified direct model APIs. Rates below are
//! multipliers on the configured USD per million input/output tokens. The
//! adapters request only default cache lifetimes. Do not apply these rules
//! to aliases, regional deployments, routers or custom endpoints.

use super::compute_cost_usd;
use crate::{ModelSpec, ServiceTier, TokenUsage};

// Largest prompts still charged at the base rate. Grok's surcharge starts
// at 200,000 (inclusive), while the others apply above the stated limit.
const OPENAI_REGULAR: u32 = 272_000;
const HAIKU_REGULAR: u32 = 100_000;
const GROK_REGULAR: u32 = 199_999;
const EMBER_REGULAR: u32 = 200_000;

/// Suggested automatic compaction window on an already verified direct
/// endpoint. Never infer a price tier from a model family or routed alias.
pub(super) fn metered_window(model: &ModelSpec) -> u32 {
    if !model.input_cost_per_mtok.is_finite()
        || model.input_cost_per_mtok <= 0.0
        || !model.output_cost_per_mtok.is_finite()
        || model.output_cost_per_mtok <= 0.0
    {
        return model.input_window();
    }
    let cap = match (model.provider.as_str(), model.id.as_str()) {
        (
            "openai",
            "gpt-6.3-astra" | "gpt-6.2-sol" | "gpt-6.1-terra" | "gpt-6-luna" | "gpt-6-sol"
            | "gpt-5.6",
        ) => OPENAI_REGULAR,
        ("anthropic", "claude-haiku-5-5") => HAIKU_REGULAR,
        // OpenCode's claude-context-caps.ts limits repeated billing of
        // the full transcript on 1M Claude models even without a surcharge.
        (
            "anthropic",
            "claude-fable-5-2" | "claude-opus-5-5" | "claude-sonnet-5-5" | "claude-opus-5-6"
            | "claude-sonnet-5-6",
        ) if model.context_window >= 1_000_000 => 432_000,
        ("xai", "grok-4.7" | "grok-4.6" | "grok-4.5" | "grok-4.3") => GROK_REGULAR,
        ("meta", "muse-ember-1.0") => EMBER_REGULAR,
        _ => return model.input_window(),
    };
    cap.min(model.input_window())
}

/// For Chat and Responses, cache hits and writes break down an inclusive
/// input total. A malformed breakdown must never discount all input, create
/// additional tokens, or increase a request's effective context length.
fn inclusive(usage: &TokenUsage, hit_rate: f64, write_rate: f64) -> f64 {
    let input = f64::from(usage.input_tokens);
    let read = f64::from(usage.cache_read_tokens);
    let write = f64::from(usage.cache_write_tokens);
    if read + write > input {
        return input;
    }
    input - read - write + read * hit_rate + write * write_rate
}

pub(super) fn tier_cost_usd(model: &ModelSpec, usage: &TokenUsage, tier: ServiceTier) -> f64 {
    let speed = if tier == ServiceTier::Fast { 2.0 } else { 1.0 };
    let id = model.id.as_str();
    let output = f64::from(usage.output_tokens);
    let (input, output) = match (model.provider.as_str(), id) {
        // https://platform.claude.com/docs/en/about-claude/pricing
        // https://platform.claude.com/docs/en/build-with-claude/prompt-caching
        // Anthropic's ordinary input count excludes BOTH cache buckets.
        ("anthropic", _) => {
            let ordinary = f64::from(usage.input_tokens);
            let read = f64::from(usage.cache_read_tokens);
            let write = f64::from(usage.cache_write_tokens);
            let (hit, multiplier) = match id {
                "claude-fable-5-2" => (0.025, speed),
                "claude-opus-5-5" | "claude-opus-5-6" => (0.05, speed),
                "claude-sonnet-5-5" | "claude-sonnet-5-6" => (0.05, 1.0),
                "claude-haiku-5-5" if ordinary + read + write > f64::from(HAIKU_REGULAR) => {
                    (0.10, 5.0)
                }
                "claude-haiku-5-5" | "claude-haiku-4-5" | "claude-sonnet-4-5" => (0.10, 1.0),
                _ => return compute_cost_usd(model, usage),
            };
            (
                (ordinary + read * hit + write * 1.25) * multiplier,
                output * multiplier,
            )
        }
        // https://developers.openai.com/api/docs/pricing
        // https://developers.openai.com/api/docs/guides/prompt-caching
        // https://developers.openai.com/api/docs/models/gpt-6-sol
        // https://developers.openai.com/api/docs/models/gpt-5.6-sol
        // https://developers.openai.com/api/docs/models/gpt-4.1
        ("openai", "gpt-4.1") => (inclusive(usage, 0.25, 1.0), output),
        // https://developers.openai.com/api/docs/models/gpt-5.4-mini
        // Cached tokens are part of input. Only the hit portion is discounted.
        ("openai", "gpt-5.4-mini") => (inclusive(usage, 0.10, 1.0), output),
        ("openai", _) => {
            let (hit, multiplier) = match id {
                "gpt-6.3-astra" | "gpt-6.2-sol" | "gpt-6.1-terra" => (0.05, speed),
                "gpt-6-luna" => (0.10, speed),
                "gpt-6-sol" | "gpt-5.6" => (0.10, 1.0),
                _ => return compute_cost_usd(model, usage),
            };
            let billed = inclusive(usage, hit, 1.25) * multiplier;
            if usage.input_tokens > OPENAI_REGULAR {
                (billed * 2.0, output * multiplier * 1.5)
            } else {
                (billed, output * multiplier)
            }
        }
        // https://docs.grok.com/developers/pricing
        // Grok uses an inclusive threshold. Reaching 200k is sufficient.
        ("xai", _) => {
            let hit = match id {
                "grok-4.7" | "grok-4.6" => 0.50 / 2.0,
                "grok-4.5" => 0.30 / 2.0,
                "grok-4.3" => 0.20 / 1.25,
                _ => return compute_cost_usd(model, usage),
            };
            let multiplier = if usage.input_tokens > GROK_REGULAR {
                2.0
            } else {
                1.0
            };
            (inclusive(usage, hit, 1.0) * multiplier, output * multiplier)
        }
        // https://aistudio.google.com/docs/pricing
        // Existing Argon projects are billed as Carbon since 2026-12-15.
        // https://aistudio.google.com/docs/deprecations
        (
            "google",
            "gemini-4-neon" | "gemini-helium" | "gemini-4-hydrogen" | "gemini-4-carbon"
            | "gemini-4-argon",
        ) => (inclusive(usage, 0.05, 1.0), output),
        (
            "google",
            "gemini-3.8-flash"
            | "gemini-3.6-flash"
            | "gemini-3.5-flash-lite"
            | "gemini-3.1-flash-lite",
        ) => (inclusive(usage, 0.10, 1.0), output),
        // https://dev.meta.ai/docs/pricing-rate-limits
        // https://dev.meta.ai/docs/prompt-caching
        ("meta", "muse-ember-1.1") => (inclusive(usage, 0.002 / 0.07, 1.0), output),
        ("meta", "muse-ember-1.0") => {
            let multiplier = if usage.input_tokens > EMBER_REGULAR {
                3.0
            } else {
                1.0
            };
            (
                inclusive(usage, 0.004 / 0.10, 1.0) * multiplier,
                output * multiplier,
            )
        }
        ("meta", "muse-wonder-1.0") => (inclusive(usage, 0.20 / 4.00, 1.0), output),
        ("meta", "muse-spark-1.3") => (inclusive(usage, 0.15 / 1.25, 1.0), output),
        // https://console.groq.com/docs/prompt-caching
        ("groq", "openai/gpt-oss-20b" | "openai/gpt-oss-120b" | "openai/gpt-oss-safeguard-20b") => {
            (inclusive(usage, 0.50, 1.0), output)
        }
        // https://docs.mistral.ai/inference/pricing
        // https://docs.mistral.ai/inference/conversations/advanced/prompt-caching
        ("mistral", "mistral-large-4") => (inclusive(usage, 0.07 / 0.70, 1.0), output),
        ("mistral", "mistral-5-flash") => (inclusive(usage, 0.025 / 0.21, 1.0), output),
        ("mistral", "mistral-5-nano") => (inclusive(usage, 0.0125 / 0.105, 1.0), output),
        ("mistral", "zai-glm-5-4") => (inclusive(usage, 0.18 / 1.40, 1.0), output),
        ("mistral", "deepseek-v4-1-flash-1017") => (inclusive(usage, 0.007 / 0.30, 1.0), output),
        _ => return compute_cost_usd(model, usage),
    };
    (input * model.input_cost_per_mtok + output * model.output_cost_per_mtok) / 1_000_000.0
}
