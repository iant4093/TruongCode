//! `CompletionRequest` construction, prompt-cache breakpoints and cost math.
//!
//! Kept separate from the turn loop so the request shape can be unit-tested
//! without a provider.

use crate::message::{Message, MessagePart, TokenUsage};
use crate::model::ModelSpec;
use crate::provider::{CompletionRequest, PromptCacheBreakpoint};
use crate::tool::ToolDefinition;

use super::runner::AgentRunnerConfig;
use super::view::provider_visible_messages;

/// Build the provider request for one step from the full conversation history.
///
/// * `model_id`, `max_tokens` (`model.max_output`), `system_prompt`, `messages`
///   and the tool registry definitions come straight from the runner config /
///   model catalog.
/// * `messages` is the **provider-visible** history after compaction (see
///   [`provider_visible_messages`]): the full history when nothing was
///   compacted, otherwise the latest [`MessagePart::Compaction`] summary message
///   followed by the messages stored after the message it summarizes. The old
///   message rows stay in the store; they are only dropped from this view.
/// * `temperature` uses the configured value but is forced to `None` when
///   `model.supports_thinking` is `true` (OpenAI-compatible thinking models
///   reject a temperature).
/// * `reasoning_effort` is forwarded only when configured.
/// * `prompt_cache_breakpoints` are computed by
///   [`prompt_cache_breakpoints`] over the provider-visible messages and are
///   empty when the model does not support caching.
pub(crate) fn build_completion_request(
    config: &AgentRunnerConfig,
    tool_definitions: &[ToolDefinition],
    history: &[Message],
) -> CompletionRequest {
    let messages = super::view::pair_interrupted_calls(provider_visible_messages(history));
    let breakpoints = prompt_cache_breakpoints(&config.model, tool_definitions.len(), &messages);
    CompletionRequest {
        model_id: config.model.id.clone(),
        system_prompt: config.system_prompt.clone(),
        messages,
        tools: tool_definitions.to_vec(),
        max_tokens: config.model.max_output,
        temperature: effective_temperature(&config.model, config.temperature),
        reasoning_effort: config.reasoning_effort,
        prompt_cache_breakpoints: breakpoints,
    }
}

/// Configured temperature, dropped for thinking models.
pub(crate) fn effective_temperature(model: &ModelSpec, configured: Option<f32>) -> Option<f32> {
    if model.supports_thinking {
        None
    } else {
        configured
    }
}

/// Compute prompt-cache breakpoints for one provider call.
///
/// When `model.supports_caching` is `false` the result is empty: the runner
/// never invents breakpoints for models that do not price/accept them. When it
/// is `true` the breakpoints are, in order:
///
/// 1. [`PromptCacheBreakpoint::SystemPrompt`] — always;
/// 2. [`PromptCacheBreakpoint::Tool`] for the **last** registered tool, when
///    the registry is non-empty;
/// 3. [`PromptCacheBreakpoint::Message`] for up to the **two most recent**
///    history messages that contain a cacheable part. Each message contributes
///    exactly one breakpoint at its **last cacheable part index**.
///
/// Cacheable parts are `Text`, `ToolCall`, `ToolResult` and `Compaction`.
/// `Reasoning` parts are not cache targets, `Image`/`Document` attachments are
/// never cache targets (T34/T115), and `StepMeta` telemetry is never a cache
/// target; a message with no cacheable part (for example a StepMeta-only or
/// attachment-only message) is skipped and the search continues with older
/// messages. Message breakpoints are ordered oldest-to-newest.
pub(crate) fn prompt_cache_breakpoints(
    model: &ModelSpec,
    tool_count: usize,
    history: &[Message],
) -> Vec<PromptCacheBreakpoint> {
    if !model.supports_caching {
        return Vec::new();
    }

    let mut breakpoints = vec![PromptCacheBreakpoint::SystemPrompt];
    if tool_count > 0 {
        breakpoints.push(PromptCacheBreakpoint::Tool {
            index: tool_count - 1,
        });
    }

    let mut message_breakpoints = Vec::new();
    for message in history.iter().rev() {
        if message_breakpoints.len() >= 2 {
            break;
        }
        if let Some(part_index) = last_cacheable_part_index(&message.parts) {
            message_breakpoints.push(PromptCacheBreakpoint::Message {
                message_id: message.id,
                part_index,
            });
        }
    }
    message_breakpoints.reverse();
    breakpoints.extend(message_breakpoints);
    breakpoints
}

/// Index of the last cacheable part in `parts`, if any.
///
/// Cacheable kinds are `Text`, `ToolCall`, `ToolResult` and `Compaction`; a
/// trailing `StepMeta` (or `Reasoning`) never hides an earlier cacheable part.
pub(crate) fn last_cacheable_part_index(parts: &[MessagePart]) -> Option<usize> {
    parts
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, part)| match part {
            MessagePart::Text { .. }
            | MessagePart::ToolCall { .. }
            | MessagePart::ToolResult { .. }
            | MessagePart::Compaction { .. } => Some(index),
            MessagePart::Reasoning { .. }
            | MessagePart::ProviderReplay(_)
            | MessagePart::StepMeta { .. }
            | MessagePart::Image { .. }
            | MessagePart::Document { .. } => None,
        })
}

/// Convert token usage into a USD cost estimate for `model`.
///
/// The catalog only carries per-million-token input/output prices, so the
/// documented formula is:
///
/// ```text
/// cost_usd = (input_tokens * input_cost_per_mtok
///             + output_tokens * output_cost_per_mtok) / 1_000_000
/// ```
///
/// `cache_read_tokens` and `cache_write_tokens` are recorded in `StepMeta` for
/// telemetry but are **not** priced separately because
/// [`ModelSpec`] has no cache-specific rates. Values are plain `f64`
/// arithmetic; the result is persisted in `StepMeta.cost_usd` and published on
/// `StepFinished`.
pub fn compute_cost_usd(model: &ModelSpec, usage: &TokenUsage) -> f64 {
    let input = f64::from(usage.input_tokens) * model.input_cost_per_mtok;
    let output = f64::from(usage.output_tokens) * model.output_cost_per_mtok;
    (input + output) / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn model(supports_caching: bool, supports_thinking: bool) -> ModelSpec {
        ModelSpec {
            id: "test-model".to_owned(),
            provider: "mock".to_owned(),
            context_window: 100_000,
            max_output: 4096,
            supports_thinking,
            supports_caching,
            input_cost_per_mtok: 3.0,
            output_cost_per_mtok: 15.0,
        }
    }

    fn message(role: crate::message::Role, parts: Vec<MessagePart>) -> Message {
        Message::new(Uuid::new_v4(), role, parts, 1)
    }

    fn text_message(text: &str) -> Message {
        message(crate::message::Role::User, vec![MessagePart::text(text)])
    }

    #[test]
    fn cost_uses_input_and_output_prices_per_million_tokens() {
        let usage = TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 1_000,
            cache_write_tokens: 500,
        };
        // (100 * 3.0 + 20 * 15.0) / 1_000_000 = 0.0006
        let cost = compute_cost_usd(&model(false, false), &usage);
        assert!((cost - 0.0006).abs() < 1e-12, "unexpected cost {cost}");
        assert_eq!(
            compute_cost_usd(&model(false, false), &TokenUsage::default()),
            0.0
        );
    }

    #[test]
    fn temperature_is_forced_off_for_thinking_models() {
        assert_eq!(
            effective_temperature(&model(false, false), Some(0.3)),
            Some(0.3)
        );
        assert_eq!(effective_temperature(&model(false, true), Some(0.3)), None);
        assert_eq!(effective_temperature(&model(false, false), None), None);
    }

    #[test]
    fn caching_off_never_invents_breakpoints() {
        let history = vec![text_message("hello")];
        assert!(prompt_cache_breakpoints(&model(false, false), 2, &history).is_empty());
    }

    #[test]
    fn breakpoints_cover_system_last_tool_and_two_most_recent_cacheable_messages() {
        let older = text_message("older question");
        let middle = message(
            crate::message::Role::Assistant,
            vec![
                MessagePart::reasoning("thinking", None),
                MessagePart::text("older answer"),
                MessagePart::step_meta("test-model", 1, 1, 0, 0, 0.0),
            ],
        );
        let newest = message(
            crate::message::Role::Tool,
            vec![MessagePart::tool_result(
                "call-1", "read", "output", false, false,
            )],
        );
        let history = vec![older.clone(), middle.clone(), newest.clone()];

        let breakpoints = prompt_cache_breakpoints(&model(true, false), 3, &history);
        assert_eq!(
            breakpoints,
            vec![
                PromptCacheBreakpoint::SystemPrompt,
                PromptCacheBreakpoint::Tool { index: 2 },
                // Last cacheable part of `middle` is the Text at index 1, not StepMeta.
                PromptCacheBreakpoint::Message {
                    message_id: middle.id,
                    part_index: 1,
                },
                PromptCacheBreakpoint::Message {
                    message_id: newest.id,
                    part_index: 0,
                },
            ]
        );
    }

    #[test]
    fn empty_tool_registry_omits_the_tool_breakpoint() {
        let breakpoints = prompt_cache_breakpoints(&model(true, false), 0, &[]);
        assert_eq!(breakpoints, vec![PromptCacheBreakpoint::SystemPrompt]);
    }

    #[test]
    fn messages_without_cacheable_parts_are_skipped() {
        let oldest = text_message("oldest");
        let skipped = message(
            crate::message::Role::Assistant,
            vec![
                MessagePart::reasoning("only thinking", Some("sig".to_owned())),
                MessagePart::step_meta("test-model", 1, 1, 0, 0, 0.0),
            ],
        );
        let newest = text_message("newest");
        let history = vec![oldest.clone(), skipped, newest.clone()];

        let breakpoints = prompt_cache_breakpoints(&model(true, false), 0, &history);
        assert_eq!(
            breakpoints,
            vec![
                PromptCacheBreakpoint::SystemPrompt,
                PromptCacheBreakpoint::Message {
                    message_id: oldest.id,
                    part_index: 0,
                },
                PromptCacheBreakpoint::Message {
                    message_id: newest.id,
                    part_index: 0,
                },
            ]
        );
    }

    #[test]
    fn compaction_parts_are_cacheable() {
        let target = Uuid::new_v4();
        let parts = vec![
            MessagePart::text("summary?"),
            MessagePart::compaction("short summary", target),
            MessagePart::step_meta("test-model", 1, 1, 0, 0, 0.0),
        ];
        assert_eq!(last_cacheable_part_index(&parts), Some(1));
        assert_eq!(
            last_cacheable_part_index(&[MessagePart::step_meta("m", 0, 0, 0, 0, 0.0)]),
            None
        );
    }

    #[test]
    fn images_are_not_cacheable_but_text_before_them_is() {
        let image = MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned()));
        let with_text = vec![MessagePart::text("describe"), image.clone()];
        assert_eq!(last_cacheable_part_index(&with_text), Some(0));
        // An image-only user message contributes no cache breakpoint and is
        // skipped in favour of older messages with cacheable parts.
        assert_eq!(last_cacheable_part_index(&[image]), None);
    }
}
