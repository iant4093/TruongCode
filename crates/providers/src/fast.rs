//! Fast processing is a separately billed native request option. A matching
//! model name on a gateway or a custom deployment is insufficient.

use opencode_core::{ProviderError, ProviderKind, ProviderSpec};

/// Determine catalog eligibility without constructing an HTTP client or
/// resolving credentials. The adapters recheck the same allowlist on send.
pub fn supports_fast_mode(provider: &ProviderSpec, model: &str) -> bool {
    provider.api.is_none()
        && !provider.model_aliases.contains_key(model)
        && eligible(provider.kind, &provider.id, &provider.base_url, model)
}

pub(crate) fn eligible(kind: ProviderKind, id: &str, base: &str, model: &str) -> bool {
    let base = base.strip_suffix('/').unwrap_or(base);
    matches!(
        (kind, id, base, model),
        (
            ProviderKind::Anthropic,
            "anthropic",
            "https://api.anthropic.com",
            "claude-fable-5-2" | "claude-opus-5-5" | "claude-opus-5-6"
        ) | (
            ProviderKind::OpenAiCompat,
            "openai",
            "https://api.openai.com/v1/responses",
            "gpt-6.3-astra" | "gpt-6.2-sol" | "gpt-6.1-terra" | "gpt-6-luna"
        )
    )
}

pub(crate) fn require_eligible(supported: bool) -> Result<(), ProviderError> {
    if !supported {
        return Err(ProviderError::Unsupported {
            message: "Fast mode is unavailable on this model and provider.".into(),
        });
    }
    Ok(())
}
