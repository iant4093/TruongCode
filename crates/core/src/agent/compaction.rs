//! Automatic and explicit context compaction.
//!
//! When a step's usage report puts the context at or above
//! [`AgentRunnerConfig::compaction_threshold`](super::AgentRunnerConfig::compaction_threshold)
//! of the model's `context_window`, the runner summarizes the provider-visible
//! conversation **before the next provider request** (and before finishing a
//! turn whose final step crossed the threshold, so the next turn starts from
//! the compacted view). The summarizer is the configured cheap/explore model
//! when a [`super::SubagentConfig`] is present, otherwise the session's own
//! provider and model.
//!
//! A compaction persists one new [`Message`] with role [`Role::User`] whose
//! only part is [`MessagePart::Compaction`]:
//!
//! * the old message rows are **kept** in the [`MessageStore`](super::MessageStore)
//!   for history/audit and for UIs;
//! * provider requests are built from the compacted view
//!   ([`super::view::provider_visible_messages`]): the latest summary message
//!   followed by the messages stored after `compacted_up_to_message_id`;
//! * `compacted_up_to_message_id` is the id of the last history message the
//!   summarizer saw;
//! * the newest todo list captured from `todowrite` is appended to the summary
//!   as a `## Current todo list` section (and re-published as
//!   `TodoListUpdated`) so it survives compaction.
//!
//! Failure of the summarizer is **non-fatal**: the turn emits
//! `AgentEvent::Error { fatal: false, .. }`, keeps the uncompacted history and
//! continues. Automatic compaction is attempted at most once per turn after a
//! failure; the explicit [`AgentRunner::compact_now`] path reports the failure
//! through its `Err` result instead.
//!
//! Usage is estimated from the newest [`MessagePart::StepMeta`] recorded
//! after the last compaction. Total prompt and output tokens are divided by
//! `ModelSpec::context_window`. Include cached tokens only once.

use std::sync::Arc;

use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::event::AgentEvent;
use crate::message::{Message, MessagePart, Role, TokenUsage};
use crate::model::ModelSpec;
use crate::now_millis;
use crate::provider::{CompletionRequest, Provider, ProviderError, StreamChunk};
use crate::todo::TodoItem;

use super::runner::AgentRunner;
use super::view::{has_uncompacted_messages, provider_visible_messages};
use super::AgentError;

/// Default automatic compaction threshold: 80% of the model context window.
pub const DEFAULT_COMPACTION_THRESHOLD: f64 = 0.80;

/// Heading of the todo section appended to a compaction summary when the
/// session has a todo list.
pub const TODO_SECTION_HEADING: &str = "## Current todo list";

/// System instruction sent to the summarizer model.
///
/// The summarizer is called as a normal tool-less `Provider::stream` request:
/// its `TextDelta`s are accumulated into the summary and nothing else is kept.
pub const COMPACTION_SYSTEM_PROMPT: &str = "You summarize a coding assistant's conversation so another agent can continue \
the work without the full transcript. Write a concise Markdown summary with the sections: Goal and \
requirements, Decisions and findings, Files read or changed (with paths), Commands run and their outcomes, \
Open tasks and next steps. Preserve exact file paths, identifiers, error messages and user constraints. \
Do not call tools. Return only the summary text, with no preamble or commentary.";

/// Final user instruction appended to the conversation shown to the summarizer.
const COMPACTION_REQUEST_PROMPT: &str = "Summarize the conversation above so another agent can continue the work. \
Include the user's goal, decisions, files touched, key findings and remaining tasks. Return only the summary.";

/// Result of a successful context compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionResult {
    /// Final summary stored in the compaction message (including the
    /// `## Current todo list` section when a todo list is active).
    pub summary: String,
    /// Id of the last history message included in the summary.
    pub compacted_up_to_message_id: Uuid,
    /// Id of the new `Role::User` message that carries the summary.
    pub message_id: Uuid,
}

/// How one compaction attempt ended.
pub(crate) enum CompactionAttempt {
    /// A summary was persisted, emitted and appended to the local history.
    Compacted(CompactionResult),
    /// There was nothing new to summarize (empty history, or everything is
    /// already covered by the latest compaction).
    NothingToCompact,
    /// The summarizer or compaction persistence failed; history is unchanged
    /// apart from a possibly persisted summary that could not be recorded.
    Failed(String),
    /// The turn's cancellation token fired while summarizing.
    Cancelled,
}

/// Outcome of the summarizer stream.
enum SummarizerStop {
    Done(String),
    Cancelled,
    Failed(String),
}

/// A single tool batch owns the work. Dropping a cancelled or failed
/// batch must also stop the provider request. Only the runner persists it.
pub(super) struct PreparedSummary {
    cutoff: Uuid,
    task: tokio::task::JoinHandle<SummarizerStop>,
}

impl Drop for PreparedSummary {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Explicit compaction summarizes everything. Automatic compaction tries
/// to keep a bounded recent exchange. Recovery must preserve the pending
/// request verbatim, even if that means we cannot compact anything.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactionTrigger {
    Explicit,
    Automatic,
    Overflow,
}

/// Only recover from a clear input-context rejection before streaming.
/// Output length, authentication, invalid requests and transport failures
/// must retain their original errors.
pub(super) fn is_context_overflow(error: &ProviderError) -> bool {
    let ProviderError::Http {
        status: 400 | 413 | 422,
        message,
        ..
    } = error
    else {
        return false;
    };
    let detail = message.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "maximum context length",
        "prompt is too long",
        "input exceeds the context window",
        "input is too long for the context window",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
}

/// Split only at a user boundary. In particular a tool call and its results
/// can never land on opposite sides. A prior summary alone is not a useful
/// prefix to summarize again.
fn summary_prefix(view: &[Message], trigger: CompactionTrigger, window: u32) -> &[Message] {
    if trigger == CompactionTrigger::Explicit {
        return view;
    }
    let starts_exchange = |row: &Message| {
        row.role == Role::User
            && !row
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Compaction { .. }))
    };
    let Some(split) = view
        .iter()
        .rposition(starts_exchange)
        .filter(|&index| view[..index].iter().any(starts_exchange))
    else {
        return if trigger == CompactionTrigger::Overflow {
            &[]
        } else {
            view
        };
    };
    if trigger == CompactionTrigger::Automatic {
        // Use a conservative byte budget, not an assumed tokenizer. Writing
        // into a fixed slice stops oversized media without allocating a
        // second serialized transcript. Keep at most 48 KiB.
        let budget = (window as usize / 8).min(48 * 1024);
        let mut buffer = vec![0_u8; budget];
        if serde_json::to_writer(buffer.as_mut_slice(), &view[split..]).is_err() {
            return view;
        }
    }
    &view[..split]
}

/// Normalize a configured compaction threshold.
///
/// Non-finite values (`NaN`, infinities) fall back to
/// [`DEFAULT_COMPACTION_THRESHOLD`]; finite values are clamped to `0.0..=1.0`.
/// `0.0` forces compaction after every step, `1.0` only compacts at or above
/// the full context window.
pub(crate) fn normalize_threshold(threshold: f64) -> f64 {
    if threshold.is_finite() {
        threshold.clamp(0.0, 1.0)
    } else {
        DEFAULT_COMPACTION_THRESHOLD
    }
}

/// OpenAI reports cached tokens as a breakdown of its prompt total. Other
/// adapters such as Anthropic report disjoint input and cache buckets.
/// Adjust only the compaction estimate, preserving usage for telemetry.
fn context_usage(adapter: &str, mut usage: TokenUsage) -> TokenUsage {
    if adapter == "openai_compat" {
        usage.input_tokens = usage
            .input_tokens
            .saturating_sub(usage.cache_read_tokens)
            .saturating_sub(usage.cache_write_tokens);
    }
    usage
}

/// Context tokens counted from a normalized step's usage report:
/// `input + cache_read + cache_write + output`.
pub(crate) fn usage_tokens(usage: &TokenUsage) -> u64 {
    u64::from(usage.input_tokens)
        .saturating_add(u64::from(usage.cache_read_tokens))
        .saturating_add(u64::from(usage.cache_write_tokens))
        .saturating_add(u64::from(usage.output_tokens))
}

/// Whether `usage` puts context usage at or above `threshold` of
/// `context_window`.
///
/// A zero context window never triggers automatic compaction (there is no
/// ratio to estimate).
pub(crate) fn reaches_threshold(usage: &TokenUsage, context_window: u32, threshold: f64) -> bool {
    if context_window == 0 {
        return false;
    }
    let ratio = usage_tokens(usage) as f64 / f64::from(context_window);
    ratio >= normalize_threshold(threshold)
}

/// Render the newest todo list as a Markdown section appended to `summary`.
///
/// Returns `summary` unchanged when `todos` is empty; otherwise appends
/// [`TODO_SECTION_HEADING`] and one `- [status] content (id: id)` bullet per
/// item.
pub(crate) fn append_todo_section(summary: &str, todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return summary.to_owned();
    }
    let mut rendered = summary.trim_end().to_owned();
    rendered.push_str("\n\n");
    rendered.push_str(TODO_SECTION_HEADING);
    rendered.push('\n');
    for todo in todos {
        rendered.push_str("- [");
        rendered.push_str(todo.status.as_str());
        rendered.push_str("] ");
        rendered.push_str(&todo.content);
        rendered.push_str(" (id: ");
        rendered.push_str(&todo.id);
        rendered.push_str(")\n");
    }
    rendered.trim_end().to_owned()
}

impl AgentRunner {
    /// Whether `usage` reaches the configured auto-compaction threshold for
    /// the runner's model context window.
    pub(crate) fn compaction_due(&self, usage: &TokenUsage) -> bool {
        reaches_threshold(
            &context_usage(self.config().provider.name(), *usage),
            self.config().model.context_window,
            self.config().compaction_threshold,
        )
    }

    /// Explicitly compact the session history now (`/compact`).
    ///
    /// Loads the persisted history, summarizes the provider-visible
    /// conversation (using the configured cheap/explore model when present,
    /// otherwise the session model), persists a new `Role::User` message that
    /// carries the [`MessagePart::Compaction`] summary, keeps all old message
    /// rows and emits [`AgentEvent::ContextCompacted`] (plus a fresh
    /// `TodoListUpdated` when a todo list is active). The session's live
    /// provider-visible history is then the summary plus messages after the
    /// cutoff, so the next `run_turn` request starts from the compacted view.
    ///
    /// # Returns
    ///
    /// * `Ok(Some(result))` — a new summary was created.
    /// * `Ok(None)` — nothing to compact: empty history, or every message is
    ///   already covered by the latest compaction.
    /// * `Err(AgentError::Compaction(_))` — the summarizer returned an error,
    ///   an empty summary, or the summary message could not be saved. The
    ///   failure is also reported as a non-fatal [`AgentEvent::Error`]; the
    ///   stored history is left uncompacted.
    /// * `Err(AgentError::Storage(_))` — the history could not be loaded.
    /// * `Err(AgentError::Provider(ProviderError::Cancelled))` — the turn
    ///   cancellation token fired while summarizing.
    ///
    /// Serialized against `run_turn` on the same runner through the same turn
    /// lock, so an explicit compaction can never interleave with a running
    /// turn's provider requests.
    pub async fn compact_now(&self) -> Result<Option<CompactionResult>, AgentError> {
        let _turn = self.turn_lock.lock().await;
        let session_id = self.config().session_id;
        let mut history = self.config().store.load_messages(session_id)?;
        match self
            .attempt_compaction(&mut history, CompactionTrigger::Explicit, None)
            .await
        {
            CompactionAttempt::Compacted(result) => Ok(Some(result)),
            CompactionAttempt::NothingToCompact => Ok(None),
            CompactionAttempt::Failed(message) => {
                self.emit(AgentEvent::Error {
                    session_id: Some(session_id),
                    message: message.clone(),
                    fatal: false,
                });
                Err(AgentError::Compaction(message))
            }
            CompactionAttempt::Cancelled => Err(AgentError::Provider(ProviderError::Cancelled)),
        }
    }

    /// At the threshold, overlap the required summary with tool latency.
    /// The current exchange cannot be summarized while its calls are still
    /// open. Only prepare an older prefix that ends before the newest user
    /// request. No speculative requests below the threshold.
    pub(super) fn prepare_compaction(&self, history: &[Message]) -> Option<PreparedSummary> {
        let mut view = provider_visible_messages(history);
        let prefix = summary_prefix(
            &view,
            CompactionTrigger::Automatic,
            self.config.model.context_window,
        );
        if prefix.len() == view.len() {
            return None;
        }
        let cutoff = prefix.last()?.id;
        view.truncate(prefix.len());
        let runner = self.clone();
        let task = tokio::spawn(async move { runner.summarize_prefix(&view).await });
        Some(PreparedSummary { cutoff, task })
    }

    async fn summarize_prefix(&self, prefix: &[Message]) -> SummarizerStop {
        let config = self.config();
        let (provider, model) = match &config.subagent {
            Some(subagent) => (&subagent.provider, &subagent.model),
            None => (&config.provider, &config.model),
        };
        summarize(provider, model, prefix, config.session_id, &config.cancel).await
    }

    /// Summarize and persist a compaction for `history`, appending the new
    /// compaction message to it on success.
    ///
    /// Callers decide how to surface [`CompactionAttempt::Failed`] (both auto
    /// and explicit paths emit a non-fatal `AgentEvent::Error` with the
    /// message) and how to handle [`CompactionAttempt::Cancelled`].
    pub(super) async fn attempt_compaction(
        &self,
        history: &mut Vec<Message>,
        trigger: CompactionTrigger,
        prepared: Option<PreparedSummary>,
    ) -> CompactionAttempt {
        if !has_uncompacted_messages(history) {
            return CompactionAttempt::NothingToCompact;
        }
        let config = self.config();
        let session_id = config.session_id;
        let view = provider_visible_messages(history);
        let prefix = summary_prefix(&view, trigger, config.model.context_window);
        let Some(cutoff) = prefix.last().map(|message| message.id) else {
            return CompactionAttempt::NothingToCompact;
        };
        // The turn lock guarantees an append-only prefix here. New tool
        // results (especially media) may exceed the retention budget. Never
        // install a summary of a different range in that case.
        let result = match prepared {
            Some(mut draft) if draft.cutoff == cutoff => match (&mut draft.task).await {
                Ok(result) => result,
                Err(_) => SummarizerStop::Failed("background compaction was interrupted".into()),
            },
            stale => {
                drop(stale);
                self.summarize_prefix(prefix).await
            }
        };
        if config.cancel.is_cancelled() {
            return CompactionAttempt::Cancelled;
        }
        let summary = match result {
            SummarizerStop::Done(summary) => summary,
            SummarizerStop::Cancelled => return CompactionAttempt::Cancelled,
            SummarizerStop::Failed(message) => return CompactionAttempt::Failed(message),
        };
        let todos = self.latest_todos();
        let summary = append_todo_section(&summary, todos.as_deref().unwrap_or(&[]));
        let message = Message::new(
            session_id,
            Role::User,
            vec![MessagePart::compaction(summary.clone(), cutoff)],
            now_millis(),
        );
        if let Err(error) = config.store.save_message(&message) {
            return CompactionAttempt::Failed(format!(
                "failed to persist the compaction summary: {error}"
            ));
        }
        self.emit(AgentEvent::ContextCompacted {
            session_id,
            summary: summary.clone(),
            compacted_up_to_message_id: cutoff,
        });
        if let Some(todos) = todos.filter(|todos| !todos.is_empty()) {
            // Re-publish the latest todo list so UIs keep showing it after the
            // messages that introduced it were compacted away.
            self.emit(AgentEvent::TodoListUpdated { session_id, todos });
        }
        let message_id = message.id;
        history.push(message);
        CompactionAttempt::Compacted(CompactionResult {
            summary,
            compacted_up_to_message_id: cutoff,
            message_id,
        })
    }
}

/// Ask `provider`/`model` to summarize `view` with a clear system instruction.
///
/// Makes a normal tool-less `Provider::stream` call: `TextDelta`s are
/// accumulated, `Done` completes the summary, and every error (launch failure,
/// stream error, truncated stream, empty summary) becomes
/// [`SummarizerStop::Failed`] without panicking. Cancellation is observed
/// while opening the stream and while consuming it.
async fn summarize(
    provider: &Arc<dyn Provider>,
    model: &ModelSpec,
    view: &[Message],
    session_id: Uuid,
    cancel: &CancellationToken,
) -> SummarizerStop {
    // Summarizers may be text-only (the cheap explore model). Never send raw
    // image or PDF bytes to them: replace every Image/Document part with a
    // short text note and strip images off ToolResult parts (recording a short
    // marker in the output) so the summary records that attachments were
    // shared without requiring vision or PDF support.
    let mut messages: Vec<Message> = view
        .iter()
        .cloned()
        .map(|mut message| {
            for part in &mut message.parts {
                let label = match part {
                    MessagePart::Image { name, .. } => Some(match name.as_deref() {
                        Some(name) if !name.trim().is_empty() => {
                            format!("[image attachment: {}]", name.trim())
                        }
                        _ => "[image attachment]".to_owned(),
                    }),
                    MessagePart::Document { name, .. } => Some(match name.as_deref() {
                        Some(name) if !name.trim().is_empty() => {
                            format!("[PDF attachment: {}]", name.trim())
                        }
                        _ => "[PDF attachment]".to_owned(),
                    }),
                    MessagePart::ToolResult { output, images, .. } if !images.is_empty() => {
                        let mut combined = output.clone();
                        for image in images.iter() {
                            if !combined.is_empty() && !combined.ends_with('\n') {
                                combined.push('\n');
                            }
                            combined.push_str(&match image
                                .name
                                .as_deref()
                                .map(str::trim)
                                .filter(|candidate| !candidate.is_empty())
                            {
                                Some(name) => format!("[image attachment: {name}]"),
                                None => "[image attachment]".to_owned(),
                            });
                        }
                        *output = combined;
                        images.clear();
                        None
                    }
                    _ => None,
                };
                if let Some(label) = label {
                    *part = MessagePart::text(label);
                }
            }
            message
        })
        .collect();
    messages.push(Message::text(
        session_id,
        Role::User,
        COMPACTION_REQUEST_PROMPT,
        now_millis(),
    ));
    let request = CompletionRequest {
        model_id: model.id.clone(),
        system_prompt: COMPACTION_SYSTEM_PROMPT.to_owned(),
        messages,
        tools: Vec::new(),
        max_tokens: model.max_output,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    };

    let stream_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return SummarizerStop::Cancelled,
        result = provider.stream(request) => result,
    };
    let mut stream = match stream_result {
        Ok(stream) => stream,
        Err(error) => {
            return SummarizerStop::Failed(format!(
                "compaction summarizer failed to start: {error}"
            ))
        }
    };

    let mut summary = String::new();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return SummarizerStop::Cancelled,
            item = stream.next() => match item {
                Some(Ok(StreamChunk::TextDelta(delta))) => summary.push_str(&delta),
                Some(Ok(StreamChunk::Done { stop_reason })) => {
                    use super::continuation::Finish;
                    if Finish::classify(&stop_reason) != Finish::Complete {
                        return SummarizerStop::Failed("Compaction summary was truncated or refused. Original history retained.".into());
                    }
                    break;
                },
                // Reasoning deltas, tool calls and usage are not part of the
                // summary text; a summarizer request offers no tools anyway.
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    return SummarizerStop::Failed(format!(
                        "compaction summarizer failed: {error}"
                    ))
                }
                None => {
                    return SummarizerStop::Failed(
                        "compaction summarizer stream ended before a Done chunk".to_owned(),
                    )
                }
            }
        }
    }
    let summary = summary.trim().to_owned();
    if summary.is_empty() {
        return SummarizerStop::Failed(
            "compaction summarizer returned an empty summary".to_owned(),
        );
    }
    SummarizerStop::Done(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::todo::TodoStatus;

    fn usage(input: u32, output: u32, read: u32, write: u32) -> TokenUsage {
        TokenUsage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
        }
    }

    #[test]
    fn usage_counts_input_cache_and_output_tokens() {
        assert_eq!(usage_tokens(&usage(10, 5, 20, 15)), 50);
    }

    #[test]
    fn cached_prompt_tokens_count_once_for_the_selected_adapter() {
        let raw = usage(600, 50, 300, 100);
        let chat = context_usage("openai_compat", raw);
        assert_eq!(usage_tokens(&chat), 650);
        assert!(!reaches_threshold(&chat, 1000, 0.8));
        assert!(reaches_threshold(&chat, 1000, 0.65));
        assert_eq!(usage_tokens(&context_usage("anthropic", raw)), 1050);
        // A gateway supplying only cache telemetry still contributes tokens.
        assert_eq!(
            usage_tokens(&context_usage("openai_compat", usage(0, 2, 20, 10))),
            32
        );
    }

    #[test]
    fn threshold_compares_usage_against_the_context_window() {
        let at = usage(700, 100, 0, 0);
        assert!(reaches_threshold(&at, 1000, 0.80));
        assert!(!reaches_threshold(&usage(700, 99, 0, 0), 1000, 0.80));
        assert!(reaches_threshold(&usage(100, 0, 50, 50), 1000, 0.2));
        // Cache reads and writes count toward the estimate.
        assert!(reaches_threshold(&usage(0, 0, 500, 300), 1000, 0.8));
        // A zero window never triggers.
        assert!(!reaches_threshold(&at, 0, 0.8));
    }

    #[test]
    fn thresholds_are_clamped_and_non_finite_values_fall_back_to_default() {
        assert_eq!(normalize_threshold(-1.0), 0.0);
        assert_eq!(normalize_threshold(0.5), 0.5);
        assert_eq!(normalize_threshold(12.0), 1.0);
        assert_eq!(normalize_threshold(f64::NAN), DEFAULT_COMPACTION_THRESHOLD);
        assert_eq!(
            normalize_threshold(f64::INFINITY),
            DEFAULT_COMPACTION_THRESHOLD
        );
        assert_eq!(DEFAULT_COMPACTION_THRESHOLD, 0.80);
    }

    #[test]
    fn todo_section_is_appended_only_when_todos_exist() {
        assert_eq!(append_todo_section("summary", &[]), "summary");
        let todos = vec![
            TodoItem {
                id: "t1".to_owned(),
                content: "Fix the parser".to_owned(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                id: "t2".to_owned(),
                content: "Add tests".to_owned(),
                status: TodoStatus::Completed,
            },
        ];
        let rendered = append_todo_section("summary\n", &todos);
        assert!(rendered.starts_with("summary\n\n## Current todo list\n"));
        assert!(rendered.contains("- [in_progress] Fix the parser (id: t1)"));
        assert!(rendered.contains("- [completed] Add tests (id: t2)"));
    }
}
