//! Tool dispatch: concurrency, per-path mutation locks and spillover.
//!
//! Poll a whole step together, leaving independent controls responsive when
//! file, network and MCP readers reach their shared admission limit. Collect
//! each outcome as it settles and restore model order before publication.
//! A mutating call (`Tool::is_read_only() == false`) first acquires:
//!
//! * one lock per path returned by [`Tool::affected_paths`] — the lock keys are
//!   resolved (relative paths against `working_dir`), canonicalized where possible,
//!   sorted and deduplicated, and acquired in sorted order so two calls can
//!   never deadlock on overlapping path sets;
//! * or, when the tool reports no affected paths (for example `bash`), the
//!   runner-wide **global mutation lock**.
//!
//! Different paths therefore proceed concurrently, while calls touching the
//! same path are serialized. The global lock serializes no-path mutating calls
//! with each other; per-path calls deliberately do not take it, which is what
//! lets edits to different paths overlap. Path lock ownership spans all
//! runners, including workers of [`super::AgentRunner`]. Cancellation races
//! each call independently. A started file commit settles under its locks.
//! Interrupting a sibling never erases the committed call's diff or error.
//!
//! Spillover is applied after execution (and also to error text) before any
//! result is stored or emitted.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Weak};

use futures::{stream::FuturesUnordered, StreamExt};
use serde_json::Value;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::event::AgentEvent;
use crate::image::{append_image_notes, sanitize_tool_result_images};
use crate::message::ToolResultImage;
use crate::mode::AgentMode;
use crate::path_util::{normalize_lexical, resolve_path};
use crate::tool::{Tool, ToolContext, ToolError};

mod batch;
pub(super) mod feedback;
mod repeated;

use super::call::ParsedCall;
use super::file_commit;
use super::runner::AgentRunner;
use super::truncate::{default_tool_output_dir, truncate_capture_to, Capture, TruncatedOutput};
use super::CANCELLED_BY_USER_OUTPUT;

/// Per-path and global mutation locks shared by every turn of one runner.
#[derive(Debug, Default)]
pub(crate) struct MutationLocks {
    /// Serializes mutating calls that report no affected paths (`bash`, ...).
    global: Mutex<()>,
}

type PathRegistry = HashMap<PathBuf, Weak<Mutex<()>>>;

impl MutationLocks {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Share file locks across all runners. The no-path lock stays local to
    /// the runner family so a waiting shell cannot block unrelated chats.
    async fn locks_for(keys: &[PathBuf]) -> Vec<Arc<Mutex<()>>> {
        static PATHS: LazyLock<Mutex<PathRegistry>> = LazyLock::new(Mutex::default);
        let mut registry = PATHS.lock().await;
        if registry.len() >= 512 {
            registry.retain(|_, lock| lock.strong_count() > 0);
        }
        keys.iter()
            .map(|key| {
                let slot = registry.entry(key.clone()).or_default();
                if let Some(lock) = slot.upgrade() {
                    return lock;
                }
                let lock = Arc::new(Mutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
            .collect()
    }
}

/// Resolve aliases even for new files beneath linked directories. This only
/// chooses a lock identity. Tools still check containment and permissions on
/// their original arguments immediately before filesystem I/O.
fn physical_key(root: &std::path::Path, path: &std::path::Path) -> Option<PathBuf> {
    for ancestor in path.ancestors().take_while(|p| p.starts_with(root)) {
        match std::fs::canonicalize(ancestor) {
            Ok(mut resolved) => {
                let tail = path.strip_prefix(ancestor).ok()?;
                if !tail.as_os_str().is_empty() {
                    resolved.push(tail);
                }
                #[cfg(any(windows, target_os = "macos"))]
                resolved.as_mut_os_string().make_ascii_lowercase();
                return Some(resolved);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => break,
        }
    }
    None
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
    /// Consumed by the active turn before creating a durable result.
    pub(crate) documents: Vec<super::DocumentAttachment>,
    pub(crate) recordings: Vec<super::RecordingAttachment>,
    /// `true` when this outcome is a synthetic `"Cancelled by user"` result.
    pub(crate) cancelled: bool,
    pub(crate) exit_code: Option<u32>,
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
            documents: Vec::new(),
            recordings: Vec::new(),
            cancelled: true,
            exit_code: None,
        }
    }
}

// Models can carry tool names over from other harnesses. Hint only at
// known spellings from this step, with no fuzzy matching or automatic retry.
// A new call must provide its own arguments and pass every ordinary check.
fn suggested_tool(name: &str, active: &[Arc<dyn Tool>]) -> Option<&'static str> {
    let candidate = match name {
        "Bash" | "shell" | "Shell" => "bash",
        "Read" | "read_file" => "read",
        "List" | "list_dir" => "list",
        "Glob" => "glob",
        "Grep" => "grep",
        "Edit" | "edit_file" => "edit",
        "Write" | "write_file" => "write",
        "ApplyPatch" | "applyPatch" | "patch" => "apply_patch",
        "TodoWrite" => "todowrite",
        "AskUserQuestion" => "question",
        _ => return None,
    };
    active
        .iter()
        .any(|tool| {
            tool.name() == candidate
                && tool.permission_action() != Some(crate::PermissionAction::Mcp)
        })
        .then_some(candidate)
}

impl AgentRunner {
    pub(super) fn step_context(
        &self,
        assistant_id: Uuid,
        call_id: String,
        mode: AgentMode,
        directory: &super::cwd::StepDirectory,
    ) -> ToolContext {
        ToolContext {
            session_id: self.config.session_id,
            message_id: assistant_id,
            call_id,
            workspace_root: self.config.workspace_root.clone(),
            working_dir: directory.path.clone(),
            agent_mode: mode,
            cancel: self.config.cancel.clone(),
            file_tracker: Arc::clone(&self.config.file_tracker),
            snapshots: Arc::clone(&self.config.snapshots),
            lsp_client: self.config.lsp_client.clone(),
            permission_requester: Arc::clone(&self.config.permission_requester),
            events: self.config.events.clone(),
        }
    }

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
    pub(super) async fn execute_tool_calls(
        &self,
        assistant_id: Uuid,
        calls: &[ParsedCall],
        active_tools: &[Arc<dyn Tool>],
        mode: AgentMode,
        mut directory: super::cwd::StepDirectory,
        history: &[crate::Message],
    ) -> Vec<CallOutcome> {
        directory.multiple_changes = calls
            .iter()
            .filter(|call| call.name == "cd")
            .take(2)
            .count()
            > 1;
        let directory = &directory;
        let session_id = self.config.session_id;
        for call in calls {
            self.emit(AgentEvent::ToolCallStarted {
                session_id,
                message_id: assistant_id,
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.recorded_arguments(),
            });
        }

        // A typed cancellation stops this step as soon as it is returned.
        // Keep each call's token independent of that signal: only pending
        // calls are interrupted. A completed launch may own background work.
        let stop = &self.config.cancel.child_token();
        let readers = &tokio::sync::Semaphore::new(batch::PARALLEL_READERS);
        let skipped = match calls {
            [call] => repeated_failure(history, call),
            _ => repeated::batch(history, calls, session_id, assistant_id),
        };
        let work = calls.iter().enumerate().map(|(index, call)| async move {
            let mut context = self.step_context(assistant_id, call.call_id.clone(), mode, directory);
            context.cancel = context.cancel.child_token();
            let note = feedback::Note::new(&context, &call.name, Arc::clone(&self.config.store));
            let outcome = file_commit::interruptible(stop, &context.cancel, async {
                if skipped {
                    self.error_outcome(
                        call,
                        "Skipped a call that failed three consecutive times with the same arguments. \
                         Inspect the previous errors, change the approach or report the blocker.".into(),
                    )
                } else {
                    note.scope(self.execute_one_call(call, active_tools, directory, &context, readers, &note)).await
                }
            }).await;
            if outcome.as_ref().is_some_and(|result| result.cancelled) {
                stop.cancel();
            }
            (index, outcome.unwrap_or_else(|| CallOutcome::cancelled(call)))
        });
        // Never wait for a slow first call to finish before releasing
        // excess payloads or observing another sibling's cancellation.
        let mut work: FuturesUnordered<_> = work.collect();
        let mut batch = batch::Batch::new();
        while let Some((index, result)) = work.next().await {
            batch.record(index, result);
        }
        batch.into_order()
    }

    async fn execute_one_call(
        &self,
        call: &ParsedCall,
        active_tools: &[Arc<dyn Tool>],
        directory: &super::cwd::StepDirectory,
        context: &ToolContext,
        readers: &tokio::sync::Semaphore,
        note: &feedback::Note,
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
                let mode = context.agent_mode;
                let message = if self
                    .config
                    .tools
                    .iter()
                    .all(|t| t.name() != super::runner::SELECTOR)
                    && active_tools
                        .iter()
                        .any(|t| t.name() == super::runner::SELECTOR)
                    && self
                        .tools_for_mode(mode)
                        .iter()
                        .any(|t| t.name() == call.name)
                {
                    format!("Tool {} is not in this step. Request it with select_tools and wait for its definition before calling it.",call.name)
                } else if mode == AgentMode::Build {
                    format!("Tool `{}` is unavailable for this model. Use the editing tools listed in this request.",call.name)
                } else {
                    format!("Tool `{}` is not available in {mode} mode", call.name)
                };
                return self.error_outcome(call, message);
            }
            // A withheld MCP tool can still be named by prior history.
            // Record that particular denial just as an ordinary MCP call
            // would. Never dispatch the hidden tool, even if policy changed.
            let action = crate::PermissionAction::Mcp;
            if self.denied_mcp.contains(&call.name)
                && context
                    .permission_requester
                    .is_explicitly_denied(action, &call.name)
            {
                match context.check_permission(action, &call.name).await {
                    Err(ToolError::Cancelled) => return CallOutcome::cancelled(call),
                    Err(error) => return self.error_outcome(call, note.include(error.to_string())),
                    Ok(()) => {}
                }
            }
            let mut message = format!("Unknown tool: {}", call.name);
            if !self.denied_mcp.contains(&call.name) {
                if let Some(name) = suggested_tool(&call.name, active_tools) {
                    message.push_str(&format!(
                        ". Nothing ran. If you meant `{name}`, use its advertised name and input schema."
                    ));
                }
            }
            return self.error_outcome(call, message);
        };

        // Admission lives inside the interruptible scope and precedes any
        // argument copy, permission request, file open or resource claim.
        let _reader = if batch::needs_slot(tool.as_ref()) {
            match readers.acquire().await {
                Ok(permit) => Some(permit),
                Err(_) => return CallOutcome::cancelled(call),
            }
        } else {
            None
        };
        let args = call.argument_value();
        let resource_read = args.is_object() && super::tool_documents::resource_call(tool.as_ref());
        let mcp_media = if resource_read
            || (args.is_object() && super::tool_documents::mcp_call(tool.as_ref()))
        {
            super::tool_documents::support(&self.config)
        } else {
            crate::ToolMediaSupport::default()
        };
        let native_pdf = call.name == "read"
            && args.get("native_pdf").and_then(serde_json::Value::as_bool) == Some(true);
        if native_pdf
            && (!crate::document::native_pdf_read(&args)
                || !super::tool_documents::supported(&self.config))
        {
            return self.error_outcome(call,
                "This read cannot send a whole PDF. Native PDFs require a supported direct model and only path and native_pdf. Omit native_pdf for text extraction.".into());
        }
        if call.name == "cd" && directory.multiple_changes {
            return self.error_outcome(
                call,
                "Choose one directory change per step. No directory change applied.".into(),
            );
        }
        if directory.unavailable {
            let reset = call.name == "cd"
                && args.get("path").is_some_and(|v| {
                    v.is_null()
                        || v.as_str()
                            .is_some_and(|p| std::path::Path::new(p).is_absolute())
                });
            if !reset
                && !matches!(
                    call.name.as_str(),
                    "bash_output" | "bash_wait" | "bash_kill"
                )
            {
                return self.error_outcome(call,"Saved working directory unavailable. Use cd with path=null or an absolute workspace directory.".into());
            }
        }
        let execute = async {
            // A tool waiting on another call's mutation lock is not yet working.
            let run = |args| async {
                // Path resolution and ownership validation can take time,
                // yet both may finish in one poll of the outer select. Do
                // not enter a new tool after a stop received in that gap.
                if self.config.store.check_submitted_turn().is_err()
                    || context.cancel.is_cancelled()
                {
                    return Err(ToolError::Cancelled);
                }
                let _resource = self.active_children.executing(context.session_id);
                if mcp_media != crate::ToolMediaSupport::default() {
                    tool.execute_with_native_media(args, context, mcp_media)
                        .await
                } else {
                    tool.execute(args, context).await
                }
            };
            if tool.is_read_only() {
                run(args).await
            } else {
                let keys = self.lock_keys(tool.as_ref(), &args, &context.working_dir);
                if keys.is_empty() {
                    let _guard = self.locks.global.lock().await;
                    run(args).await
                } else {
                    let mut guards = Vec::with_capacity(keys.len());
                    for lock in MutationLocks::locks_for(&keys).await {
                        guards.push(lock.lock_owned().await);
                    }
                    file_commit::with_paths(guards, run(args)).await
                }
            }
        };
        // Only the passive wait is interruptible. A steer never interrupts a
        // command or edit and the assistant call still gets a paired result.
        let result = if call.name == "bash_wait" {
            tokio::select! {
                biased;
                _ = self.steer.wait_for_input() => Ok(crate::ToolOutput::text(
                    "Wait interrupted by a new user message. No shell was stopped. Check the message before waiting again."
                )),
                outcome = execute => outcome,
            }
        } else {
            execute.await
        };

        // A started tool can finish after a rewind. Avoid mirroring its
        // output into the next turn or spilling it to another local file.
        if self.config.store.check_submitted_turn().is_err() {
            return CallOutcome::cancelled(call);
        }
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
                let capture = if output.truncated {
                    Capture::Partial
                } else {
                    Capture::Complete
                };
                // A permission-aware tool may still return partial output.
                let bounded_content = note.include(bounded_content);
                match self.spill(&bounded_content, &call.call_id, capture) {
                    Ok(truncated) => CallOutcome {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        output: truncated.content,
                        is_error: false,
                        truncated: truncated.truncated || output.truncated,
                        diff: output.diff,
                        images: sanitized_images.images,
                        recordings: if mcp_media.recordings.is_some() {
                            output.recordings
                        } else {
                            Vec::new()
                        },
                        documents: if resource_read || native_pdf || mcp_media.documents {
                            output.documents
                        } else {
                            Vec::new()
                        },
                        cancelled: false,
                        exit_code: if call.name == "bash"
                            && !tool.is_read_only()
                            && tool.permission_action() == Some(crate::PermissionAction::Shell)
                        {
                            output
                                .metadata
                                .get("exit_code")
                                .and_then(serde_json::Value::as_u64)
                                .and_then(|code| u32::try_from(code).ok())
                        } else {
                            None
                        },
                    },
                    Err(error) => self.error_outcome(
                        call,
                        format!("failed to spill tool output to disk: {error}"),
                    ),
                }
            }
            Err(ToolError::Cancelled) => CallOutcome::cancelled(call),
            Err(error) => self.error_outcome(call, note.include(error.to_string())),
        }
    }

    /// Build an `is_error: true` outcome, applying the same LLM-bound spillover
    /// cap as successful output so oversized error text cannot bypass it.
    fn error_outcome(&self, call: &ParsedCall, message: String) -> CallOutcome {
        match self.spill(&message, &call.call_id, Capture::Error) {
            Ok(truncated) => CallOutcome {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                output: truncated.content,
                is_error: true,
                truncated: truncated.truncated,
                diff: None,
                images: Vec::new(),
                documents: Vec::new(),
                recordings: Vec::new(),
                cancelled: false,
                exit_code: None,
            },
            Err(error) => CallOutcome {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                output: format!("tool failed and its error could not be spilled to disk: {error}"),
                is_error: true,
                truncated: false,
                diff: None,
                images: Vec::new(),
                documents: Vec::new(),
                recordings: Vec::new(),
                cancelled: false,
                exit_code: None,
            },
        }
    }

    /// Apply the local spillover implementation using the configured output
    /// directory (or `${TMPDIR}/opencode-rs/outputs`).
    fn spill(
        &self,
        content: &str,
        call_id: &str,
        capture: Capture,
    ) -> std::io::Result<TruncatedOutput> {
        let output_dir = self
            .config
            .tool_output_dir
            .clone()
            .unwrap_or_else(default_tool_output_dir);
        truncate_capture_to(content, call_id, &output_dir, capture)
    }

    /// Resolve, normalize, sort and deduplicate the lock keys of a mutating
    /// call.
    ///
    /// `Tool::affected_paths` normally returns absolute resolved paths; a
    /// relative path is resolved against `working_dir` so custom tools that
    /// return raw relative paths still share locks with absolute ones.
    fn lock_keys(
        &self,
        tool: &dyn Tool,
        args: &Value,
        working_dir: &std::path::Path,
    ) -> Vec<PathBuf> {
        let mut keys: Vec<PathBuf> = super::cwd::MUTATION_BASE
            .sync_scope(working_dir.to_owned(), || tool.affected_paths(args))
            .into_iter()
            .map(|path| {
                if path.is_absolute() {
                    normalize_lexical(&path)
                } else {
                    resolve_path(working_dir, &path)
                }
            })
            .collect();
        let aliases: Vec<_> = keys
            .iter()
            .filter_map(|path| physical_key(&self.config.workspace_root, path))
            .collect();
        keys.extend(aliases);
        keys.sort();
        keys.dedup();
        keys
    }
}

/// Look only at the previous three complete request/result pairs in this
/// turn. A steer, another request, any successful sibling or a compaction
/// breaks the streak. A user may always explicitly ask to try again.
fn repeated_failure(history: &[crate::Message], call: &ParsedCall) -> bool {
    use super::call::CallArguments;
    use crate::{MessagePart, Role};
    let CallArguments::Parsed(args) = &call.arguments else {
        return false;
    };
    if matches!(call.name.as_str(), "bash_wait" | "bash_output")
        || (call.name == "subagent"
            && matches!(
                args.get("action").and_then(|v| v.as_str()),
                Some("wait" | "list")
            ))
    {
        return false;
    }
    let mut previous = history.iter().rev().skip(1); // current assistant is already stored
    for _ in 0..3 {
        let (Some(results), Some(request)) = (previous.next(), previous.next()) else {
            return false;
        };
        if results.role != Role::Tool || request.role != Role::Assistant || results.parts.len() != 1
        {
            return false;
        }
        let MessagePart::ToolResult {
            call_id,
            is_error: true,
            name,
            ..
        } = &results.parts[0]
        else {
            return false;
        };
        if name != &call.name {
            return false;
        }
        let mut attempts = request
            .parts
            .iter()
            .filter(|p| matches!(p, MessagePart::ToolCall { .. }));
        if !matches!(attempts.next(),Some(MessagePart::ToolCall{call_id:id,name:tool,arguments}) if id==call_id && tool==name && arguments==args)
            || attempts.next().is_some()
        {
            return false;
        }
    }
    true
}
