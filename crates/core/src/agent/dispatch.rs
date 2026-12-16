//! Tool dispatch: concurrency, per-path mutation locks and spillover.
//!
//! All tool calls of one assistant message are started together through
//! `futures::future::join_all`, so **read-only** calls run concurrently. A
//! mutating call (`Tool::is_read_only() == false`) first acquires:
//!
//! * one lock per path returned by [`Tool::affected_paths`] — the lock keys are
//!   resolved (relative paths against `working_dir`), lexically normalized,
//!   sorted and deduplicated, and acquired in sorted order so two calls can
//!   never deadlock on overlapping path sets;
//! * or, when the tool reports no affected paths (for example `bash`), the
//!   runner-wide **global mutation lock**.
//!
//! Different paths therefore proceed concurrently, while calls touching the
//! same path are serialized. The global lock serializes no-path mutating calls
//! with each other; per-path calls deliberately do not take it, which is what
//! lets edits to different paths overlap. Lock ownership is shared across
//! turns of one [`super::AgentRunner`]. Cancellation races the whole batch:
//! when the turn
//! token fires, unfinished calls are dropped and receive synthetic
//! `"Cancelled by user"` results so history stays coherent.
//!
//! Spillover is applied after execution (and also to error text) before any
//! result is stored or emitted.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures::future;
use serde_json::Value;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::event::AgentEvent;
use crate::image::{append_image_notes, sanitize_tool_result_images};
use crate::message::ToolResultImage;
use crate::mode::AgentMode;
use crate::path_util::{normalize_lexical, resolve_path};
use crate::tool::{Tool, ToolContext, ToolError};

use super::call::ParsedCall;
use super::runner::AgentRunner;
use super::truncate::{default_tool_output_dir, truncate_tool_output_to, TruncatedOutput};
use super::CANCELLED_BY_USER_OUTPUT;

/// Per-path and global mutation locks shared by every turn of one runner.
#[derive(Debug, Default)]
pub(crate) struct MutationLocks {
    /// Serializes mutating calls that report no affected paths (`bash`, ...).
    global: Mutex<()>,
    /// One async mutex per normalized path, created on first use.
    paths: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

impl MutationLocks {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Look up (or create) the lock for each sorted, deduplicated path key.
    async fn locks_for(&self, keys: &[PathBuf]) -> Vec<Arc<Mutex<()>>> {
        let mut registry = self.paths.lock().await;
        keys.iter()
            .map(|key| {
                Arc::clone(
                    registry
                        .entry(key.clone())
                        .or_insert_with(|| Arc::new(Mutex::new(()))),
                )
            })
            .collect()
    }
}

/// Final, LLM-bound outcome of one tool call.
///
/// Built after execution and spillover; consumed by the runner to persist one
/// `MessagePart::ToolResult` per call (in call order) and to publish the
/// matching `ToolCallCompleted` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallOutcome {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) output: String,
    pub(crate) is_error: bool,
    pub(crate) truncated: bool,
    pub(crate) diff: Option<String>,
    /// T75: validated, capped images attached by the tool (empty for text
    /// tools, synthetic cancellations and errors).
    pub(crate) images: Vec<ToolResultImage>,
    /// `true` when this outcome is a synthetic `"Cancelled by user"` result.
    pub(crate) cancelled: bool,
}

impl CallOutcome {
    /// Synthetic result for a call that never produced a real result because
    /// the turn was cancelled.
    fn cancelled(call: &ParsedCall) -> Self {
        Self {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            output: CANCELLED_BY_USER_OUTPUT.to_owned(),
            is_error: true,
            truncated: false,
            diff: None,
            images: Vec::new(),
            cancelled: true,
        }
    }
}

impl AgentRunner {
    /// Execute every tool call of one assistant message.
    ///
    /// `active_tools` is the tool list the step advertised (already filtered by
    /// `mode`): a call for a registered tool withheld by the mode is rejected
    /// with an `is_error: true` result and never executed, and `mode` is the
    /// `ToolContext.agent_mode` seen by the tools of this step.
    ///
    /// Emits `ToolCallStarted` for every call (in call order) up front. The
    /// returned outcomes are in call order regardless of completion order; a
    /// call that did not finish before cancellation is returned as a synthetic
    /// `"Cancelled by user"` outcome.
    pub(crate) async fn execute_tool_calls(
        &self,
        assistant_id: Uuid,
        calls: &[ParsedCall],
        active_tools: &[Arc<dyn Tool>],
        mode: AgentMode,
    ) -> Vec<CallOutcome> {
        let session_id = self.config.session_id;
        for call in calls {
            self.emit(AgentEvent::ToolCallStarted {
                session_id,
                message_id: assistant_id,
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.argument_value(),
            });
        }

        // Each call future writes its outcome into its own slot as soon as it
        // finishes, so real results completed before cancellation survive even
        // if the batch is dropped mid-flight.
        let slots: Arc<Mutex<Vec<Option<CallOutcome>>>> =
            Arc::new(Mutex::new((0..calls.len()).map(|_| None).collect()));

        let futures = calls.iter().enumerate().map(|(index, call)| {
            let slots = Arc::clone(&slots);
            async move {
                let outcome = self
                    .execute_one_call(assistant_id, call, active_tools, mode)
                    .await;
                slots.lock().await[index] = Some(outcome);
            }
        });

        tokio::select! {
            biased;
            _ = self.config.cancel.cancelled() => {}
            _ = future::join_all(futures) => {}
        }

        let mut slots = slots.lock().await;
        calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                slots[index]
                    .take()
                    .unwrap_or_else(|| CallOutcome::cancelled(call))
            })
            .collect()
    }

    async fn execute_one_call(
        &self,
        assistant_id: Uuid,
        call: &ParsedCall,
        active_tools: &[Arc<dyn Tool>],
        mode: AgentMode,
    ) -> CallOutcome {
        if let Some(error) = call.invalid_arguments_error() {
            let message = ToolError::InvalidArguments(error.to_owned()).to_string();
            return self.error_outcome(call, message);
        }

        let Some(tool) = active_tools
            .iter()
            .find(|tool| tool.name() == call.name)
            .cloned()
        else {
            // A registered tool withheld by the current mode (mutating tools in
            // Plan/Explore, `subagent` in Explore) is rejected without being
            // executed; anything else is genuinely unknown.
            if self
                .config
                .tools
                .iter()
                .any(|tool| tool.name() == call.name)
            {
                let message = format!("Tool `{}` is not available in {mode} mode", call.name);
                return self.error_outcome(call, message);
            }
            return self.error_outcome(call, format!("Unknown tool: {}", call.name));
        };

        let args = call.argument_value();
        let context = ToolContext {
            session_id: self.config.session_id,
            message_id: assistant_id,
            call_id: call.call_id.clone(),
            workspace_root: self.config.workspace_root.clone(),
            working_dir: self.config.working_dir.clone(),
            agent_mode: mode,
            cancel: self.config.cancel.clone(),
            file_tracker: Arc::clone(&self.config.file_tracker),
            snapshots: Arc::clone(&self.config.snapshots),
            lsp_client: self.config.lsp_client.clone(),
            permission_requester: Arc::clone(&self.config.permission_requester),
            events: self.config.events.clone(),
        };

        let result = if tool.is_read_only() {
            tool.execute(args, &context).await
        } else {
            let keys = self.lock_keys(tool.as_ref(), &args);
            if keys.is_empty() {
                let _guard = self.locks.global.lock().await;
                tool.execute(args, &context).await
            } else {
                let mut guards = Vec::with_capacity(keys.len());
                for lock in self.locks.locks_for(&keys).await {
                    guards.push(lock.lock_owned().await);
                }
                let result = tool.execute(args, &context).await;
                // Explicit drop keeps the lock ordering obvious: every path
                // lock is held until the tool future has completed.
                drop(guards);
                result
            }
        };

        match result {
            Ok(output) => {
                // Preserve the newest todo list across compaction: `todowrite`
                // mirrors its list in `ToolOutput.metadata["todos"]`.
                if call.name == "todowrite" {
                    self.capture_todos(&output.metadata);
                }
                // T75: tools are untrusted. Re-validate every image (MIME,
                // strict base64, magic bytes, 4 MiB each / 8 MiB total / max 4)
                // and drop invalid or over-cap ones with a visible note in the
                // LLM-bound text instead of failing the whole tool call.
                let sanitized_images = sanitize_tool_result_images(output.images);
                let bounded_content = append_image_notes(&output.content, &sanitized_images.notes);
                match self.spill(&bounded_content, &call.call_id) {
                    Ok(truncated) => CallOutcome {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        output: truncated.content,
                        is_error: false,
                        truncated: truncated.truncated || output.truncated,
                        diff: output.diff,
                        images: sanitized_images.images,
                        cancelled: false,
                    },
                    Err(error) => self.error_outcome(
                        call,
                        format!("failed to spill tool output to disk: {error}"),
                    ),
                }
            }
            Err(ToolError::Cancelled) => CallOutcome::cancelled(call),
            Err(error) => self.error_outcome(call, error.to_string()),
        }
    }

    /// Build an `is_error: true` outcome, applying the same LLM-bound spillover
    /// cap as successful output so oversized error text cannot bypass it.
    fn error_outcome(&self, call: &ParsedCall, message: String) -> CallOutcome {
        match self.spill(&message, &call.call_id) {
            Ok(truncated) => CallOutcome {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                output: truncated.content,
                is_error: true,
                truncated: truncated.truncated,
                diff: None,
                images: Vec::new(),
                cancelled: false,
            },
            Err(error) => CallOutcome {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                output: format!("tool failed and its error could not be spilled to disk: {error}"),
                is_error: true,
                truncated: false,
                diff: None,
                images: Vec::new(),
                cancelled: false,
            },
        }
    }

    /// Apply the local spillover implementation using the configured output
    /// directory (or `${TMPDIR}/opencode-rs/outputs`).
    fn spill(&self, content: &str, call_id: &str) -> std::io::Result<TruncatedOutput> {
        let output_dir = self
            .config
            .tool_output_dir
            .clone()
            .unwrap_or_else(default_tool_output_dir);
        truncate_tool_output_to(content, call_id, &output_dir)
    }

    /// Resolve, normalize, sort and deduplicate the lock keys of a mutating
    /// call.
    ///
    /// `Tool::affected_paths` normally returns absolute resolved paths; a
    /// relative path is resolved against `working_dir` so custom tools that
    /// return raw relative paths still share locks with absolute ones.
    fn lock_keys(&self, tool: &dyn Tool, args: &Value) -> Vec<PathBuf> {
        let mut keys: Vec<PathBuf> = tool
            .affected_paths(args)
            .into_iter()
            .map(|path| {
                if path.is_absolute() {
                    normalize_lexical(&path)
                } else {
                    resolve_path(&self.config.working_dir, &path)
                }
            })
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }
}
