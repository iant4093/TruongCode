//! A provider can echo prompts, inline media and extracted PDF text on failure.
//! Use only static diagnostics for these requests, including the first turn.

use opencode_core::{agent::InputLimit, CompletionRequest, MessagePart};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Media {
    None,
    Image,
    Recording,
    Document,
}

impl Media {
    pub(crate) fn has_recording(request: &CompletionRequest) -> bool {
        request
            .messages
            .iter()
            .flat_map(|row| &row.parts)
            .any(|part| matches!(part, MessagePart::Recording { .. }) ||
                    matches!(part, MessagePart::ToolResult{recordings,..} if !recordings.is_empty()))
    }

    pub(crate) fn in_request(request: &CompletionRequest) -> Self {
        let mut media = Self::None;
        for part in request.messages.iter().flat_map(|m| &m.parts) {
            match part {
                MessagePart::Document { .. } => return Self::Document,
                MessagePart::ToolResult { documents, .. } if !documents.is_empty() => {
                    return Self::Document
                }
                MessagePart::Recording { .. } => media = Self::Recording,
                MessagePart::ToolResult { recordings, .. } if !recordings.is_empty() => {
                    media = Self::Recording
                }
                MessagePart::Image { .. } if media == Self::None => media = Self::Image,
                MessagePart::ToolResult { images, .. }
                    if media == Self::None && !images.is_empty() =>
                {
                    media = Self::Image
                }
                _ => {}
            }
        }
        media
    }

    /// OpenRouter can run paid OCR even for free models. Mistral Document
    /// QnA also preprocesses the document. A configured proxy can forward
    /// these requests, and a custom provider id can target the real endpoint.
    /// This check only restricts retries and never authorizes replay.
    pub(crate) fn may_parse_pdf(self, provider: &str, endpoint: &str) -> bool {
        self == Self::Document
            && (matches!(provider, "openrouter" | "mistral")
                || reqwest::Url::parse(endpoint).is_ok_and(|url| {
                    matches!(url.host_str(), Some("openrouter.ai" | "api.mistral.ai"))
                }))
    }
}

pub(crate) const PARSING_NOTICE: &str =
    "PDF processing may have been billed. Automatic retry skipped to avoid a second charge.";

/// OpenRouter can return already parsed content even after downstream
/// inference fails. Recognize truncated JSON too. This can only veto a retry.
/// <https://openrouter.ai/docs/guides/overview/multimodal/pdfs>
pub(crate) fn parsed_document(body: &str) -> bool {
    match serde_json::from_str::<Value>(body) {
        Ok(value) => !value["error"]["metadata"]["file_annotations"].is_null(),
        Err(_) => body.contains("file_annotations"),
    }
}

/// Keep confirmed input-limit signals recoverable, but never turn a fragment
/// of a truncated JSON body (possibly the echoed request) into a retry.
pub(crate) fn input_limit(status: u16, body: &str) -> Option<InputLimit> {
    if !matches!(status, 400 | 413 | 422) {
        return None;
    }
    if body.trim_start().starts_with(['{', '['])
        && !matches!(serde_json::from_str::<Value>(body), Ok(Value::Object(_)))
    {
        return (status == 413).then_some(InputLimit::Payload);
    }
    InputLimit::classify(status, body)
}

/// The private-history error filter has already approved a fixed
/// diagnostic. Carry over only its matching, bounded media count. An
/// authentication error, vetoed repair or unrelated error stays unchanged.
pub(crate) fn with_media_count(diagnostic: &str, raw: &str) -> String {
    [
        InputLimit::Images,
        InputLimit::Documents,
        InputLimit::Audio,
        InputLimit::Video,
    ]
    .into_iter()
    .find(|kind| diagnostic == kind.diagnostic())
    .map_or_else(
        || diagnostic.to_owned(),
        |kind| kind.diagnostic_with_count(raw),
    )
}

/// A rate-limit envelope can actually describe an exhausted spending budget.
/// Trust only machine codes on the error itself. Never scan an echoed prompt,
/// include server text in the diagnostic, or authorize a retry from these fields.
pub(crate) fn quota_message(value: &Value) -> Option<&'static str> {
    let error = value.get("error").unwrap_or(value);
    [
        &error["details"]["error_code"],
        &error["code"],
        &error["type"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find_map(|code| {
        if ["contract_spend_limit_reached", "enforced_spend_limit_reached"]
            .iter()
            .any(|limit| code.eq_ignore_ascii_case(limit))
        {
            return Some("Provider spending limit reached. Check the organization's spending limits before retrying.");
        }
        [
            "insufficient_quota",
            "usage_not_included",
            "billing_error",
            "billing_hard_limit_reached",
            "GoUsageLimitError",
            "BudgetLimitError",
            "FreeLimitGoActiveError",
            "CreditLimitExceeded",
        ]
        .iter()
        .any(|limit| code.eq_ignore_ascii_case(limit))
        .then_some("Provider quota exhausted. Check your plan, credits and billing settings before retrying.")
    })
}

pub(crate) fn quota_from_body(body: &str) -> Option<&'static str> {
    quota_message(&serde_json::from_str::<Value>(body).ok()?)
}

/// Non-retryable input issues worth explaining without quoting the server.
pub(crate) fn rejection(status: u16, body: &str) -> Option<&'static str> {
    if status == 402 {
        return Some("Payment required. Check the provider's credit balance and billing settings.");
    }
    if status == 415 {
        return Some("The provider does not accept this attachment format.");
    }
    if !matches!(status, 400 | 422) {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(body).ok();
    let detail = match parsed.as_ref() {
        Some(value) => {
            let error = value.get("error").unwrap_or(value);
            if let Some(text) = error.as_str() {
                text.to_owned()
            } else {
                ["code", "type", "message", "detail", "param"]
                    .iter()
                    .filter_map(|key| error[*key].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        }
        None if body.trim_start().starts_with(['{', '[']) => return None,
        None => body.to_owned(),
    };
    let detail = detail.to_ascii_lowercase().replace('_', " ");
    if [
        "max tokens",
        "max output tokens",
        "max completion tokens",
        "output token limit",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
    {
        return Some("Provider rejected the output token budget. Check the model output limit.");
    }
    if detail.contains("password protected") || detail.contains("password-protected") {
        return Some("Provider cannot read a password-protected document.");
    }
    if [
        "image too large",
        "file too large",
        "too many pdf pages",
        "too many pixels",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
    {
        return Some("An attachment exceeds the provider's file size, page or pixel limit.");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_requires_an_error_code_and_never_matches_an_echo_or_ramp_limit() {
        use serde_json::json;
        for code in [
            "Insufficient_Quota",
            "usage_not_included",
            "billing_error",
            "billing_hard_limit_reached",
            "GoUsageLimitError",
            "BudgetLimitError",
            "FreeLimitGoActiveError",
            "CreditLimitExceeded",
        ] {
            for error in [json!({"type":code}), json!({"code":code})] {
                assert!(quota_message(&error).is_some_and(|msg| msg.contains("quota exhausted")));
                assert_eq!(
                    quota_message(&json!({"error":error})),
                    quota_message(&error)
                );
            }
        }
        let code = "enforced_spend_limit_reached";
        for other in [
            json!({"message":code,"code":"rate_limit_exceeded"}),
            json!({"details":{"error_code":"ramp_limit_exceeded"}}),
            json!({"details":{"message":code}}),
            json!({"details":[{"error_code":code}]}),
            json!({"input":{"error":{"code":code}}}),
            json!({"code":"almost_insufficient_quota"}),
            json!({"error":{"code":"throttled"},"code":code}),
            json!({"type":"FreeUsageLimitError"}),
            json!(code),
        ] {
            assert_eq!(quota_message(&other), None, "{other}");
        }
        assert_eq!(
            quota_from_body(r#"{"error":{"code":"insufficient_quota"}"#),
            None
        );
    }

    #[test]
    fn possible_pdf_billing_is_scoped_to_actual_providers_and_documents() {
        for target in [
            "https://api.mistral.ai/v1/chat/completions",
            "https://openrouter.ai/api/v1/chat/completions",
            "https://openrouter.ai/api/v1/responses",
        ] {
            assert!(Media::Document.may_parse_pdf("custom", target));
            assert!(!Media::Image.may_parse_pdf("openrouter", target));
            assert!(!Media::None.may_parse_pdf("mistral", target));
        }
        let proxy = "https://relay.test/chat/completions";
        assert!(Media::Document.may_parse_pdf("openrouter", proxy));
        assert!(Media::Document.may_parse_pdf("mistral", proxy));
        assert!(!Media::Document.may_parse_pdf("custom", "https://openrouter.ai.example/"));
        assert!(!Media::Document.may_parse_pdf("custom", "https://relay.test/openrouter.ai"));
    }

    #[test]
    fn annotations_and_truncated_bodies_never_trigger_inferred_context_repairs() {
        assert!(parsed_document(
            r#"{"error":{"metadata":{"file_annotations":"#
        ));
        assert!(parsed_document(
            r#"{"error":{"metadata":{"file\u005fannotations":[]}}}"#
        ));
        assert!(!parsed_document(
            r#"{"error":{"message":"Too many images"}}"#
        ));
        assert!(!parsed_document(
            r#"{"error":{"message":"Unknown property file_annotations"}}"#
        ));
        let fragment = r#"{"input":"too many images or context_length_exceeded"#;
        assert_eq!(input_limit(400, fragment), None);
        assert_eq!(input_limit(400, r#"["context_length_exceeded"]"#), None);
        assert_eq!(input_limit(413, fragment), Some(InputLimit::Payload));
        assert_eq!(rejection(400, r#"{"input":"max_tokens"}"#), None);
        assert_eq!(
            input_limit(400, r#"{"error":{"code":"too_many_images"}}"#),
            Some(InputLimit::Images)
        );
    }
}
