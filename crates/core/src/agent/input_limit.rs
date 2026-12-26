//! Classify a rejected request before deciding whether to resend it. Used by
//! the runner and by adapters that cannot retain the original error text.

use crate::ProviderError;

mod context;
mod count;

fn lower_detail(message: &str) -> String {
    let detail = serde_json::from_str::<serde_json::Value>(message)
        .ok()
        .filter(serde_json::Value::is_object)
        .map(|body| {
            let error = body.get("error").unwrap_or(&body);
            if let Some(text) = error.as_str() {
                return text.to_owned();
            }
            ["code", "type", "message", "detail", "error_description"]
                .iter()
                .filter_map(|key| error[*key].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        });
    detail
        .as_deref()
        .unwrap_or(message)
        .to_ascii_lowercase()
        .replace('_', " ")
}

/// An input limit we can recover from by changing the outbound projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputLimit {
    Context,
    Payload,
    Images,
    Documents,
    Audio,
    Video,
    Media,
}

impl InputLimit {
    /// Non-sensitive signal for providers that echo private history. This
    /// diagnosis must also classify to the same limit on its own.
    pub fn diagnostic(self) -> &'static str {
        match self {
            Self::Context => "context_length_exceeded",
            Self::Payload => "Request body too large",
            Self::Images => "Too many images",
            Self::Documents => "Too many documents",
            Self::Audio => "Too many audio recordings",
            Self::Video => "Too many video recordings",
            Self::Media => "Too many images and documents",
        }
    }

    pub(super) fn from_error(error: &ProviderError) -> Option<Self> {
        match error {
            ProviderError::Http {
                status,
                message,
                retry_after,
            } if retry_after.is_none_or(|delay| delay.is_zero()) => {
                Self::classify(*status, message)
            }
            _ => None,
        }
    }

    /// Inspect a bounded provider error body. Rate limits, output budgets and
    /// byte caps can mention the context window too. Handle those first.
    pub fn classify(status: u16, message: &str) -> Option<Self> {
        if !matches!(status, 400 | 413 | 422) {
            return None;
        }
        // A relay may echo the entire prompt or tool schema next to an
        // unrelated error. Prefer the provider error fields when available.
        let lower = lower_detail(message);
        let contains = |markers: &[&str]| markers.iter().any(|s| lower.contains(s));
        if contains(&[
            "rate limit",
            "rate-limit",
            "too many requests",
            "throttl",
            "service unavailable",
            "please wait",
            "tokens per minute",
            "tokens per day",
            "quota exceeded",
            "quota limit",
            "token quota",
            "exceeded your current quota",
            "too many tokens per ",
            "tokens/min",
            "tokens per second",
            "tokens per hour",
            "tokens per month",
            "try again later",
            "retry after",
            "max tokens must be less",
            "max output tokens must be less",
            "output token limit",
            "output tokens exceed",
            "invalid api key",
        ]) {
            return None;
        }
        if contains(&[
            "request entity too large",
            "payload too large",
            "request body too large",
            "request body is too large",
            "request size exceeds the limit",
            "request bodies must be at most",
            "exceeds the body size limit",
            "request exceeds the maximum size",
            "request exceeds the maximum number of bytes",
            "use a smaller request size",
        ]) || (contains(&["decoded body exceeds", "message size", "request too large"])
            && contains(&["bytes", " mb", " mib", " kb", " kib"]))
        {
            return Some(Self::Payload);
        }

        if contains(&["audio too large", "too many audio"]) {
            return Some(Self::Audio);
        }
        if contains(&["video too large", "too many video"]) {
            return Some(Self::Video);
        }
        if contains(&["at most ", "may include ", "maximum "]) {
            for kind in [Self::Audio, Self::Video, Self::Images, Self::Documents] {
                if kind.count_bound(&lower).is_some() {
                    return Some(kind);
                }
            }
        }
        let mut words = lower.split(|c: char| !c.is_ascii_alphanumeric());
        if contains(&[
            "too many ",
            "maximum number of ",
            "at most ",
            "image count exceeds",
            "document count exceeds",
            "pdf count exceeds",
            "image limit exceeded",
            "pdf limit exceeded",
            "maximum allowed number of ",
        ]) && !contains(&[
            "too many tokens",
            "too many image tokens",
            "too many pdf pages",
            "too many document pages",
            "too many pixels",
            "too many bytes",
        ]) {
            let images = words.clone().any(|word| matches!(word, "image" | "images"));
            let docs = words.any(|word| matches!(word, "document" | "documents" | "pdf" | "pdfs"));
            match (images, docs) {
                (true, true) => return Some(Self::Media),
                (true, false) => return Some(Self::Images),
                (false, true) => return Some(Self::Documents),
                _ => {}
            }
        }
        if contains(&[
            "context length exceeded",
            "context window exceeded",
            "maximum context length",
            "context window exceeds limit",
            "context length is only",
            "prompt is too long",
            "prompt too long",
            "prompt exceeds max length",
            "prompt 超长",
            "maximum prompt length is",
            "input exceeds the context window",
            "input is too long for the context window",
            "exceeds the available context size",
            "exceeds maximum input length",
            "exceeds the maximum allowed input length",
            "greater than the context length",
            "reduce the length of the messages",
            "exceeded model token limit",
            "tokens in request more than max tokens allowed",
            "contextwindowexceedederror",
        ]) || context::input_exceeds_window(&lower)
            || (lower.contains("input length")
                && lower.contains("exceeds")
                && lower.contains("context length"))
            || (lower.contains("prompt has ") && lower.contains("configured context size"))
        {
            return Some(Self::Context);
        }
        (status == 413 || lower.contains("request too large")).then_some(Self::Payload)
    }
}

#[cfg(test)]
mod tests {
    use super::InputLimit::*;

    #[test]
    fn context_aliases_and_private_diagnostics_are_stable() {
        for reason in [
            "model_context_window_exceeded",
            "Prompt too long",
            "Prompt exceeds max length",
            "Prompt 超长",
            "ContextWindowExceededError",
            "context_length_exceeded",
            "context window exceeds limit",
            "input length 100 exceeds the context length of 20",
        ] {
            assert_eq!(
                super::InputLimit::classify(400, reason),
                Some(Context),
                "{reason}"
            );
        }
        for status in [400, 413, 422] {
            for kind in [Context, Payload, Images, Documents, Media] {
                assert_eq!(
                    super::InputLimit::classify(status, kind.diagnostic()),
                    Some(kind)
                );
            }
        }
    }

    #[test]
    fn context_limits_distinguish_provider_wording_from_token_throttling() {
        for reason in [
            "The input is too long for the requested model.",
            "Input is too long for selected model",
            "Your request is too large for the model's configured input limit",
            "Input token count 50000 exceeds the maximum of 8000.",
            "Input (9300 tokens) is longer than the model's context length",
            "The input is longer than the models context length (2048)",
            "The number of input tokens exceeds maximum length",
            "Input tokens exceed the model context limit",
            "Input tokens (64,694) exceed the model's context limit",
            "Input tokens (908) plus max_tokens (200) total 1108, which exceeds the model context limit 1024",
            "Model context limit exceeded",
            "Input too long: model context limit 32,768 tokens exceeded",
            "The total input and maximum output exceeded this model context window limit",
            "The request exceeds the context window",
            "Range of input length should be [1, 8192]",
            "Input validation error: `inputs` tokens + `max_new_tokens` must be <= 4096",
            "Too many tokens",
            "too_many_tokens: size limit exceeded by 400 tokens",
            r#"{"error":{"message":"Token limit exceeded."}}"#,
            r#"{"error":{"code":"bad_request","message":"[400003] Input tokens exceed the model context limit."}}"#,
        ] {
            for status in [400, 413, 422] {
                assert_eq!(super::InputLimit::classify(status,reason),Some(Context),"{reason}");
            }
        }
        for message in [
            "Input tokens are below the model context limit and output is malformed",
            "Output token limit exceeded",
            "Output exceeds the context window",
            "Tool token limit exceeded",
            "Too many tokens per hour",
            "Too many tokens, please try again later",
            "Too many tokens in the API key",
            "Image token count exceeds the maximum",
            "Daily token quota: Token limit exceeded",
            "Input tokens exceed the model context limit. Rate limit exceeded",
            r#"{"error":{"message":"Invalid tool"},"request":{"input":"Too many tokens"}}"#,
        ] {
            assert_eq!(super::InputLimit::classify(400, message), None, "{message}");
        }
    }

    #[test]
    fn byte_caps_media_limits_throttles_and_prompt_echoes_do_not_trigger_compaction() {
        for (status, message, expected) in [
            (
                413,
                r#"{"error":{"code":"context_length_exceeded","message":"Request bodies must be at most 64 MiB"}}"#,
                Some(Payload),
            ),
            (
                400,
                "context_length_exceeded: request body too large",
                Some(Payload),
            ),
            (
                413,
                "context_length_exceeded: decoded body exceeds 1024 bytes",
                Some(Payload),
            ),
            (413, "too_many_pdfs", Some(Documents)),
            (
                422,
                "maximum allowed number of images reached",
                Some(Images),
            ),
            (400, "Too many image tokens", None),
            (400, "Too many PDF pages", None),
            (400, "Rate limit: prompt too long", None),
            (400, "Too many tokens per day, please wait", None),
            (
                400,
                "max_tokens must be less than maximum context length",
                None,
            ),
            (
                400,
                r#"{"error":{"code":"invalid_schema"},"input":"Prompt too long"}"#,
                None,
            ),
            (429, "context_length_exceeded", None),
            (503, "model_context_window_exceeded", None),
        ] {
            assert_eq!(
                super::InputLimit::classify(status, message),
                expected,
                "{message}"
            );
        }
    }
}
