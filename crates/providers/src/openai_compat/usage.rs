//! Chat usage is a cumulative snapshot. Keep previously reported fields
//! when a trailing frame contains only completion counts. Never sum frames.

use super::{value_as_u32, OpenAiCompatProvider, Provider};
use opencode_core::TokenUsage;
use serde_json::Value;

pub(super) fn direct(provider: &str, base: &str) -> bool {
    let base = base.strip_suffix('/').unwrap_or(base);
    if provider == "google" && base == super::interactions::ENDPOINT {
        return true;
    }
    if provider == "openai" && base == "https://api.openai.com/v1/responses" {
        return true;
    }
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    matches!(
        (provider, base),
        ("openai", "https://api.openai.com/v1")
            | (
                "google",
                "https://generativelanguage.googleapis.com/v1beta/openai"
            )
            | ("xai", "https://api.x.ai/v1")
            | ("meta", "https://api.meta.ai/v1")
            | ("groq", "https://api.groq.com/openai/v1")
            | ("mistral", "https://api.mistral.ai/v1")
    )
}

#[derive(Default)]
pub(super) struct Accumulator {
    groq: bool,
    xai: bool,
    usage: Option<TokenUsage>,
    total: Option<u32>,
    reasoning: Option<u32>,
}

impl Accumulator {
    pub(super) fn for_route(client: &OpenAiCompatProvider) -> Self {
        Self {
            groq: client.uses_direct_pricing("groq"),
            xai: client.uses_direct_pricing("xai"),
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, event: &Value) {
        // Groq's official example: https://github.com/groq/groq-python/blob/main/examples/chat_completion_streaming.py
        // Prefer standard usage if both envelopes carry the same counter.
        if self.groq {
            self.merge(&event["x_groq"]["usage"]);
        }
        if event["usage"].is_null() {
            self.merge(&event["choices"][0]["usage"]);
        } else {
            self.merge(&event["usage"]);
        }
    }

    fn merge(&mut self, raw: &Value) {
        let Some(object) = raw.as_object() else {
            return;
        };
        let input = object.get("prompt_tokens").and_then(value_as_u32);
        let output = object.get("completion_tokens").and_then(value_as_u32);
        let details = &raw["prompt_tokens_details"];
        let read = value_as_u32(&details["cached_tokens"])
            .or_else(|| value_as_u32(&raw["prompt_cache_hit_tokens"]))
            .or_else(|| value_as_u32(&raw["cached_tokens"]))
            .or_else(|| value_as_u32(&raw["cache_read_input_tokens"]));
        let write = value_as_u32(&details["cache_write_tokens"])
            .or_else(|| value_as_u32(&raw["cache_created_input_tokens"]))
            .or_else(|| value_as_u32(&raw["cache_write_input_tokens"]));
        if self.xai {
            self.total = value_as_u32(&raw["total_tokens"]).or(self.total);
            self.reasoning = value_as_u32(&raw["completion_tokens_details"]["reasoning_tokens"])
                .or(self.reasoning);
        }
        if input.is_none() && output.is_none() && read.is_none() && write.is_none() {
            return;
        }
        let previous = self.usage.unwrap_or_default();
        self.usage = Some(TokenUsage {
            input_tokens: input.unwrap_or(previous.input_tokens),
            output_tokens: output.unwrap_or(previous.output_tokens),
            cache_read_tokens: read.unwrap_or(previous.cache_read_tokens),
            cache_write_tokens: write.unwrap_or(previous.cache_write_tokens),
        });
    }

    pub(super) fn take(&mut self) -> Option<TokenUsage> {
        let mut usage = self.usage.take()?;
        // Grok can report reasoning outside completion_tokens. Count it
        // only when the provider's total reconciles exactly, unlike a
        // conventional Chat breakdown where completion already includes it.
        // https://docs.grok.com/developers/rest-api-reference/inference/chat-completions
        if let (Some(total), Some(reasoning)) = (self.total.take(), self.reasoning.take()) {
            let reported = u64::from(usage.input_tokens)
                + u64::from(usage.output_tokens)
                + u64::from(reasoning);
            if reported == u64::from(total) {
                usage.output_tokens = total - usage.input_tokens;
            }
        }
        Some(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{OpenAiCompatConfig, ResponseState, StreamChunk};
    use super::*;
    use serde_json::json;

    fn client(id: &str, base: &str) -> OpenAiCompatProvider {
        OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: base.into(),
            api_key: "unused".into(),
        })
        .with_provider_id(id)
    }

    #[test]
    fn pricing_requires_exact_route_and_configured_provider() {
        for (id, base) in [
            ("openai", "https://api.openai.com/v1"),
            (
                "google",
                "https://generativelanguage.googleapis.com/v1beta/openai",
            ),
            ("xai", "https://api.x.ai/v1"),
            ("meta", "https://api.meta.ai/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
            ("mistral", "https://api.mistral.ai/v1"),
        ] {
            for suffix in ["", "/", "/chat/completions", "/chat/completions/"] {
                assert!(direct(id, &format!("{base}{suffix}")));
            }
            let native = client(id, base);
            assert!(native.uses_direct_pricing(id));
            assert!(!native.uses_direct_pricing("other"));
            assert!(!client("other", base).uses_direct_pricing(id));
            for suffix in [
                "//",
                "/extra",
                "?key=fake",
                "#test",
                "/responses/chat/completions",
            ] {
                assert!(!direct(id, &format!("{base}{suffix}")));
            }
            assert!(!direct(id, &base.replace("https:", "http:")));
        }
        assert!(direct("openai", "https://api.openai.com/v1/responses/"));
        assert!(!direct(
            "openai",
            "https://api.openai.com.invalid/v1/responses"
        ));
        assert!(!direct("openrouter", "https://openrouter.ai/api/v1"));
    }

    #[test]
    fn groq_final_usage_falls_back_only_on_the_verified_route() {
        let frame = json!({"choices":[],"x_groq":{"usage":{"prompt_tokens":8192,"completion_tokens":333,"prompt_tokens_details":{"cached_tokens":4096}}}});
        let mut native = Accumulator::for_route(&client("groq", "https://api.groq.com/openai/v1"));
        native.observe(&frame);
        native.observe(&frame);
        native.observe(&json!({"usage":{"completion_tokens":334},"x_groq":frame["x_groq"]}));
        assert_eq!(
            native.take(),
            Some(TokenUsage {
                input_tokens: 8192,
                output_tokens: 334,
                cache_read_tokens: 4096,
                cache_write_tokens: 0
            })
        );
        assert_eq!(native.take(), None);
        let mut other = Accumulator::for_route(&client("groq", "https://example.invalid/v1"));
        other.observe(&frame);
        assert_eq!(other.take(), None);
    }

    #[test]
    fn only_separately_counted_xai_reasoning_is_added_once() {
        for (id, total, expected) in [
            ("xai", 135, 103),
            ("xai", 41, 9),
            ("other", 135, 9),
            ("xai", 134, 9),
        ] {
            let mut acc = Accumulator::for_route(&client(id, "https://api.x.ai/v1"));
            let frame = json!({"usage":{"prompt_tokens":32,"completion_tokens":9,"total_tokens":total,
                "prompt_tokens_details":{"cached_tokens":6},"completion_tokens_details":{"reasoning_tokens":94}}});
            acc.observe(&frame);
            acc.observe(&frame);
            let usage = acc.take().unwrap();
            assert_eq!(usage.input_tokens, 32);
            assert_eq!(usage.output_tokens, expected);
            assert_eq!(usage.cache_read_tokens, 6);
        }
    }

    #[test]
    fn interrupted_partial_usage_survives_eof_and_decode_errors() {
        for malformed in [false, true] {
            let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
            state
                .handle_json(&json!({"usage":{"prompt_tokens":900,"prompt_cache_hit_tokens":400}}));
            state.handle_json(&json!({"usage":{"completion_tokens":15}}));
            if malformed {
                state.buffer.extend_from_slice(b"data: {bad");
            }
            state.finalize_on_eof();
            assert_eq!(
                state.queue.pop_front(),
                Some(Ok(StreamChunk::Usage(TokenUsage {
                    input_tokens: 900,
                    output_tokens: 15,
                    cache_read_tokens: 400,
                    cache_write_tokens: 0
                })))
            );
            assert!(matches!(state.queue.pop_front(), Some(Err(_))));
            assert!(state.queue.is_empty());
        }
    }

    #[test]
    fn partial_usage_reports_preserve_cache_and_explicit_zero_overrides() {
        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
        state.handle_json(&json!({"usage":{"prompt_tokens":150,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":73,"cache_write_tokens":5}}}));
        state.handle_json(
            &json!({"choices":[{"usage":{"completion_tokens":12},"finish_reason":"stop"}]}),
        );
        state.handle_json(
            &json!({"usage":{"prompt_tokens_details":{"cache_write_tokens":0}},"choices":[]}),
        );
        state.finalize_on_eof();
        assert_eq!(
            state.queue.pop_front(),
            Some(Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 150,
                output_tokens: 12,
                cache_read_tokens: 73,
                cache_write_tokens: 0
            })))
        );
        assert!(matches!(
            state.queue.pop_front(),
            Some(Ok(StreamChunk::Done { .. }))
        ));
        assert!(state.queue.is_empty());
    }
}
