//! Session titling. Interactive hosts detach the task.
//!
//! After the first successful (`Completed`) turn of a still-untitled session,
//! Interactive [`AgentRunner::run_turn`](super::AgentRunner::run_turn) spawns a **detached**
//! `tokio::spawn` task (never awaited, so the UI is never blocked) that asks
//! the configured cheap/explore model for a short title, persists it through
//! [`MessageStore::update_session_title`](super::MessageStore::update_session_title)
//! and publishes [`AgentEvent::SessionUpdated`].
//!
//! The title task only names sessions that still exist and are still blank.
//!
//! * a generated title is collapsed to a single line and cut to
//!   [`TITLE_MAX_CHARS`] characters; common prefixes (`Title:`) and wrapping
//!   quotes are stripped;
//! * when no cheap model is configured, the model call fails or times out, or
//!   the result is empty, the fallback is the first [`TITLE_FALLBACK_CHARS`]
//!   characters of the first user prompt, with whitespace/newlines collapsed
//!   and trimmed;
//! * a prompt with no visible text falls back to [`UNTITLED_FALLBACK_TITLE`].
//!
//! Titling never emits a fatal error and never changes [`TurnOutcome`]
//! ([`super::TurnOutcome`]); persistence failures are reported as non-fatal
//! `AgentEvent::Error` events.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use uuid::Uuid;

use crate::event::{AgentEvent, EventBus};
use crate::message::{Message, Role};
use crate::model::ModelSpec;
use crate::now_millis;
use crate::provider::{CompletionRequest, Provider, StreamChunk};

use super::store::MessageStore;

/// Maximum length of a generated title in characters (`<= ~80`).
pub const TITLE_MAX_CHARS: usize = 80;

/// Length of the first-user-prompt fallback title in characters.
pub const TITLE_FALLBACK_CHARS: usize = 60;

/// Default timeout for one title generation provider call.
///
/// The call is detached and never blocks the turn; 30 seconds leaves slow
/// reasoning models (Muse Ember 1.1 can spend several seconds thinking about
/// the title) room to finish instead of permanently falling back to the first
/// prompt characters.
pub const DEFAULT_TITLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Title used when the first user prompt has no visible text.
pub const UNTITLED_FALLBACK_TITLE: &str = "Untitled session";

/// How much of the first user prompt is shown to the title model.
const TITLE_INPUT_MAX_CHARS: usize = 2_000;

/// Maximum output tokens requested for a title (clamped to the model's
/// `max_output`).
///
/// Reasoning models spend tokens thinking before they emit visible text
/// (Muse Ember 1.1 can burn 300–1,000+ reasoning tokens on this prompt), so a
/// small budget like 64 leaves them with nothing to answer: the stream ends
/// with empty text and titling falls back to the first prompt characters.
/// 2048 tokens gives thinking models enough headroom to reach the short title
/// the system prompt asks for while keeping the call cheap; non-reasoning
/// models stop at the title itself.
const TITLE_MAX_TOKENS: u32 = 2048;

/// System instruction sent to the title model.
const TITLE_SYSTEM_PROMPT: &str = "You create short titles for coding-assistant conversations. Reply with only \
the title: at most 80 characters, a single line, no quotes, no trailing punctuation, and no explanation.";

/// Collapse every whitespace run (including newlines) to one space and trim.
fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Fallback title: the first [`TITLE_FALLBACK_CHARS`] characters of the first
/// user prompt after trim/newline normalization.
///
/// Always returns a non-empty title; a blank prompt yields
/// [`UNTITLED_FALLBACK_TITLE`].
pub(crate) fn fallback_title(prompt: &str) -> String {
    let normalized = normalize_whitespace(prompt);
    let title: String = normalized.chars().take(TITLE_FALLBACK_CHARS).collect();
    let title = title.trim();
    if title.is_empty() {
        UNTITLED_FALLBACK_TITLE.to_owned()
    } else {
        title.to_owned()
    }
}

/// Clean up a model-generated title into a single-line title of at most
/// [`TITLE_MAX_CHARS`] characters.
///
/// Returns `None` when nothing visible is left so the caller can fall back to
/// the prompt.
pub(crate) fn sanitize_generated_title(raw: &str) -> Option<String> {
    let single_line = normalize_whitespace(raw);
    if single_line.is_empty() {
        return None;
    }
    let mut title = single_line.as_str();
    for prefix in ["Title:", "title:", "TITLE:"] {
        if let Some(rest) = title.strip_prefix(prefix) {
            title = rest.trim();
            break;
        }
    }
    let title = title
        .trim_matches(|character| matches!(character, '"' | '\'' | '`'))
        .trim();
    let truncated: String = title.chars().take(TITLE_MAX_CHARS).collect();
    let title = truncated.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.to_owned())
    }
}

/// Build the user message shown to the title model from the first prompt.
fn title_input(prompt: &str) -> String {
    let bounded: String = prompt.chars().take(TITLE_INPUT_MAX_CHARS).collect();
    format!("First user message:\n\n{bounded}")
}

/// Ask the cheap model for a title, bounded by `timeout`.
///
/// Returns `None` on any failure (launch error, stream error, truncated
/// stream, timeout, empty result) so the caller falls back to the prompt.
pub(super) async fn request_title(
    provider: Arc<dyn Provider>,
    model: &ModelSpec,
    prompt: &str,
    session_id: Uuid,
    timeout: Duration,
    store: &dyn MessageStore,
    events: &EventBus,
) -> Option<String> {
    if model.retired_replacement.is_some() {
        return None;
    }
    let mut request = CompletionRequest {
        model_id: model.id.clone(),
        system_prompt: TITLE_SYSTEM_PROMPT.to_owned(),
        messages: vec![Message::text(
            session_id,
            Role::User,
            title_input(prompt),
            now_millis(),
        )],
        tools: Vec::new(),
        max_tokens: TITLE_MAX_TOKENS,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    };
    super::budget::fit_title(&mut request, model);
    let mut meter = super::auxiliary::Meter::new(
        session_id,
        super::AuxiliaryKind::Title,
        model,
        provider.as_ref(),
        store,
        events,
    );
    match tokio::time::timeout(timeout, collect_title(provider, request, &mut meter)).await {
        Ok(Some(text)) => sanitize_generated_title(&text),
        _ => None,
    }
}

/// Consume one tool-less title completion, returning the concatenated text once
/// `Done` is received.
async fn collect_title(
    provider: Arc<dyn Provider>,
    request: CompletionRequest,
    meter: &mut super::auxiliary::Meter<'_>,
) -> Option<String> {
    let mut stream = provider.stream(request).await.ok()?;
    let mut text = String::new();
    loop {
        match stream.next().await {
            Some(Ok(StreamChunk::TextDelta(delta))) => text.push_str(&delta),
            Some(Ok(StreamChunk::Done { stop_reason })) => {
                use super::continuation::Finish;
                return (Finish::classify(&stop_reason) == Finish::Complete).then_some(text);
            }
            Some(Ok(chunk)) => meter.observe(chunk),
            Some(Err(_)) | None => return None,
        }
    }
}

/// Name an untitled session from the provider or a bounded local fallback.
/// Interactive hosts detach this future. Short-lived hosts finish it before exit.
pub(crate) async fn finish_title(
    session_id: Uuid,
    first_prompt: String,
    cheap: Option<(Arc<dyn Provider>, ModelSpec)>,
    timeout: Duration,
    store: Arc<dyn MessageStore>,
    events: EventBus,
) {
    let generated = match cheap {
        Some((provider, model)) => {
            request_title(
                provider,
                &model,
                &first_prompt,
                session_id,
                timeout,
                store.as_ref(),
                &events,
            )
            .await
        }
        None => None,
    };
    let title = generated.unwrap_or_else(|| fallback_title(&first_prompt));
    // The title can finish after a manual rename or archive. Publish
    // only if the store accepted the generated value at commit time.
    match store.set_generated_title_if_blank(session_id, &title) {
        Ok(Some(updated_at)) => {
            events.publish(AgentEvent::SessionUpdated {
                session_id,
                title: Some(title),
                updated_at,
            });
        }
        Ok(None) => {}
        Err(error) => {
            events.publish(AgentEvent::Error {
                session_id: Some(session_id),
                message: format!("failed to persist session title: {error}"),
                fatal: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_title_normalizes_whitespace_and_truncates_to_sixty_chars() {
        assert_eq!(fallback_title("  hello\n\nworld  "), "hello world");
        let long = "a".repeat(100);
        let title = fallback_title(&long);
        assert_eq!(title, "a".repeat(TITLE_FALLBACK_CHARS));
        assert_eq!(title.chars().count(), 60);

        let mixed = format!("first line\n{}", "b".repeat(80));
        let title = fallback_title(&mixed);
        assert_eq!(title.chars().count(), TITLE_FALLBACK_CHARS);
        assert!(title.starts_with("first line bbbbb"));
    }

    #[test]
    fn title_budget_leaves_headroom_for_reasoning_models() {
        // Reasoning models (for example Muse Ember 1.1) spend hundreds of
        // tokens thinking before emitting visible text. The old 64-token
        // budget ended the stream with empty text and fell back to the first
        // 60 prompt characters; 2048 tokens plus a 30-second timeout lets
        // them reach the short title even when they think for a while first.
        assert_eq!(TITLE_MAX_TOKENS, 2048);
        assert_eq!(DEFAULT_TITLE_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn blank_prompts_get_a_non_empty_fallback() {
        assert_eq!(fallback_title("   \n\t "), UNTITLED_FALLBACK_TITLE);
        assert!(!fallback_title("").is_empty());
    }

    #[test]
    fn generated_titles_are_sanitized_to_single_line_short_text() {
        assert_eq!(
            sanitize_generated_title("  Fix the login bug  \n"),
            Some("Fix the login bug".to_owned())
        );
        assert_eq!(
            sanitize_generated_title("Title: \"Fix login\""),
            Some("Fix login".to_owned())
        );
        assert_eq!(
            sanitize_generated_title("`Refactor parser`"),
            Some("Refactor parser".to_owned())
        );
        assert_eq!(
            sanitize_generated_title("line one\nline two"),
            Some("line one line two".to_owned())
        );
        let long = "x".repeat(200);
        let title = sanitize_generated_title(&long).expect("non-empty title");
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
        assert_eq!(sanitize_generated_title("   \n "), None);
        assert_eq!(sanitize_generated_title("Title: \"\""), None);
    }
}
