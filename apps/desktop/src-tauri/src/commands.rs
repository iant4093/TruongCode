//! Thin Tauri invoke commands.
//!
//! Commands delegate to [`AppRuntime`] or a dedicated service.
//! Argument names are `snake_case` in Rust and become
//! `camelCase` JS keys under Tauri's default command renaming
//! (`session_id` → `sessionId`, `request_id` → `requestId`, `model_id` →
//! `modelId`). Returned DTO fields stay `snake_case`.
//!
//! See `apps/desktop/src/contract.ts` for the exact TypeScript shapes.

use std::sync::Arc;

use opencode_core::mode::AgentMode;
use opencode_core::permission::PermissionDecision;
use opencode_integrations::config::discovery;
use tauri::{Manager, State};

use crate::app::{AppRuntime, ReviewedDecline};
use crate::attachments::{
    read_image_attachment as read_image_attachment_file,
    read_pdf_attachment as read_pdf_attachment_file, AttachmentInput, ReadImageAttachment,
    ReadPdfAttachment,
};
use crate::dto::{
    CommandOverridesDto, ComposerMenu, CustomAgentInputDto, CustomCommandInputDto,
    CustomSkillInputDto, EnvSecretInputDto, EnvSecretsOverview, HomeOverview, McpAuthStatusDto,
    McpImportApplyResult, McpImportPreview, McpPromptResultDto, ModelDto, MoveTargets,
    PickerReceipt, ProjectDto, ReviewPatchExport, SendPromptResult, SessionDetail, SessionDto,
    SessionReview, SettingsOverview, SteerPromptResult, UndoResult, WebsearchTestResultDto,
    WorkspaceSnapshot,
};
use crate::open_in::OpenInEditor;
use crate::questions::{PendingQuestion, QuestionAnswerInput, QuestionResolved};
use crate::secret_requests::{PendingSecretRequest, SecretRequestResolved};
use crate::session_search::{SearchReply, SearchVisibility};
use crate::settings::McpServerInput;
use crate::setup::{CustomProviderInput, SetupFailure, SetupInfo};
use crate::workspace_files::{
    WorkspaceFileContent, WorkspaceFileMatch, WorkspaceFileStat, WorkspaceMedia,
    WorkspaceTreeListing,
};
use crate::workspace_watch::WorkspaceWatchStatus;
use crate::worktrees::{WorktreeCreateResult, WorktreeList, WorktreeSettings};

/// Restore the existing workbench after a live notification tap. Routing is
/// guarded by the same in-memory owner as the originating notification. This
/// command accepts no session, destination, or permission decision.
#[tauri::command]
pub fn reveal_notified_workbench<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
) -> Result<(), String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err("Only the workbench can restore this window.".into());
    }
    #[cfg(any(target_os = "macos", windows, test))]
    {
        crate::window_placement::reveal(webview.app_handle())
    }
    #[cfg(not(any(target_os = "macos", windows, test)))]
    Err("Notification activation is unavailable.".into())
}

/// Runtime snapshot for initial load and for recovering from a startup error.
#[tauri::command]
pub async fn bootstrap(state: State<'_, Arc<AppRuntime>>) -> Result<WorkspaceSnapshot, String> {
    state.inner().desktop_bootstrap().await
}

/// Reload configuration for the reviewed display without disturbing other chats.
#[tauri::command]
pub async fn reload_workspace(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::EffortTarget,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().reload_workspace(target).await
}

/// Start a turn for `prompt` with optional image attachments; events stream
/// over `"agent-event"`. `attachments` may be omitted by older callers.
///
/// T91: `overrides` is the optional per-invocation override expanded from a
/// typed custom command's frontmatter (`agent`, `model`, `subtask`, `title`).
/// The workbench supplies the display target on direct sends. It narrows
/// admission to the existing displayed owner and never selects another chat.
/// Older callers may omit it.
#[tauri::command]
pub async fn send_prompt(
    state: State<'_, Arc<AppRuntime>>,
    prompt: String,
    attachments: Option<Vec<AttachmentInput>>,
    overrides: Option<CommandOverridesDto>,
    fast: Option<crate::dto::FastTarget>,
    queue_target: Option<crate::app::QueueTarget>,
    display_target: Option<crate::app::QueueTarget>,
) -> Result<SendPromptResult, String> {
    if let Some(owner) = display_target {
        if queue_target.is_some() {
            return Err("Choose either a direct or a queued prompt.".into());
        }
        return state
            .inner()
            .send_displayed_prompt(
                &prompt,
                attachments.unwrap_or_default(),
                overrides,
                fast,
                owner,
            )
            .await;
    }
    if let Some(target) = queue_target {
        if fast.is_some() || attachments.is_some_and(|files| !files.is_empty()) {
            return Err("Queued prompts only accept text and command overrides.".into());
        }
        return state
            .inner()
            .send_queued_prompt(None, &prompt, overrides, target)
            .await;
    }
    if let Some(fast) = fast {
        if overrides.is_some() {
            return Err("Fast mode cannot be applied to a custom command.".into());
        }
        return state
            .inner()
            .send_fast_prompt(&prompt, attachments.unwrap_or_default(), fast)
            .await;
    }
    if overrides.is_some() {
        let attachments = attachments.unwrap_or_default();
        return state
            .inner()
            .send_prompt_command(&prompt, attachments, overrides)
            .await;
    }
    match attachments {
        Some(attachments) if !attachments.is_empty() => {
            state
                .inner()
                .send_prompt_with_attachments(&prompt, attachments)
                .await
        }
        _ => state.inner().send_prompt(&prompt).await,
    }
}

/// Consume one displayed completion for an explicitly queued attachment prompt.
#[tauri::command]
pub(crate) async fn send_queued_files<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::queued_files::Request,
) -> Result<SendPromptResult, String> {
    state
        .inner()
        .send_queued_files(request, move || visible_main_document(&webview))
        .await
}

/// T70: start a turn in an explicit session without changing the displayed
/// session (used by per-session hidden queue auto-drain). Refused at the
/// concurrency cap or when that session is already running.
#[tauri::command]
pub async fn send_prompt_to_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    prompt: String,
    overrides: Option<CommandOverridesDto>,
    queue_target: Option<crate::app::QueueTarget>,
) -> Result<SendPromptResult, String> {
    if let Some(target) = queue_target {
        return state
            .inner()
            .send_queued_prompt(Some(&session_id), &prompt, overrides, target)
            .await;
    }
    if overrides.is_some() {
        return state
            .inner()
            .send_prompt_to_session_command(&session_id, &prompt, overrides)
            .await;
    }
    state
        .inner()
        .send_prompt_to_session(&session_id, &prompt)
        .await
}

/// Read one dialog-selected image file into validated base64 for composer
/// staging (T34). Local Tauri command only; the remote server never exposes
/// it. The path must be absolute, point at a regular PNG/JPEG/WebP/GIF file
/// within the size cap and match its extension's signature. Image bytes are
/// never logged.
#[tauri::command]
pub async fn read_image_attachment(path: String) -> Result<ReadImageAttachment, String> {
    read_image_attachment_file(&path)
}

/// Read one dialog-selected PDF file into validated base64 for composer
/// staging (T115). Local Tauri command only; the remote server never exposes
/// it. The path must be absolute, point at a regular `.pdf` file within the
/// 16 MiB cap and carry a `%PDF-` header within the leading 1024 bytes. PDF
/// bytes are never logged.
#[tauri::command]
pub async fn read_pdf_attachment(path: String) -> Result<ReadPdfAttachment, String> {
    read_pdf_attachment_file(&path)
}

/// Read only an explicitly selected local file, without decoding media tracks.
#[tauri::command]
pub(crate) async fn read_recording_attachment(
    path: String,
) -> Result<crate::attachments::recording::ReadRecordingAttachment, String> {
    crate::attachments::recording::process(move || crate::attachments::recording::read(&path)).await
}

/// Validate an explicit WebView drop without opening any path or echoing bytes.
#[tauri::command]
pub(crate) async fn inspect_recording_attachment(
    name: String,
    data: String,
) -> Result<crate::attachments::recording::RecordingInfo, String> {
    crate::attachments::recording::process(move || {
        crate::attachments::recording::inspect(&name, &data)
    })
    .await
}

/// Cancel the displayed turn (idempotent; `true` when a turn was signalled).
///
/// T78: an optional `sessionId` (camelCase in JS) targets a specific running
/// turn instead — the displayed session is unchanged and an idle/unknown
/// target is the clean `No turn is running in this session.` error. Omitting
/// `sessionId` keeps the original displayed-session command unchanged.
#[tauri::command]
pub async fn cancel_turn(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
    expected_turn: Option<uuid::Uuid>,
) -> Result<bool, String> {
    match (session_id, expected_turn) {
        (Some(session_id), expected) => {
            state
                .inner()
                .cancel_registered_turn(&session_id, expected)
                .await
        }
        (None, Some(_)) => Err("Stopping an accepted turn requires its session.".into()),
        (None, None) => state.inner().cancel_turn().await,
    }
}

/// T78: cancel the running turn of `sessionId` (background or displayed).
/// Explicit-session Stop used by the session row/tab/Inbox controls. Idle or
/// unknown sessions are a clean error; other sessions' turns are untouched.
#[tauri::command]
pub async fn stop_session_turn(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
) -> Result<bool, String> {
    state.inner().cancel_session_turn(&session_id).await
}

/// Background already running, approved shells in the displayed turn.
#[tauri::command]
pub async fn background_session_shells(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    workspace: String,
    message_id: uuid::Uuid,
    call_ids: Vec<String>,
) -> Result<usize, String> {
    state
        .inner()
        .background_session_shells(&session_id, &workspace, message_id, &call_ids)
        .await
}

/// Opening a review binds the current display, without scanning the database.
#[tauri::command]
pub(crate) async fn open_workspace_stats(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::stats::Target,
) -> Result<uuid::Uuid, String> {
    state.open_workspace_stats(target).await
}

#[tauri::command]
pub(crate) async fn read_workspace_stats(
    state: State<'_, Arc<AppRuntime>>,
    id: uuid::Uuid,
    revision: u32,
    period: crate::app::stats::Period,
) -> Result<crate::app::stats::Report, String> {
    state.read_workspace_stats(id, revision, period).await
}

#[tauri::command]
pub(crate) async fn close_workspace_stats(
    state: State<'_, Arc<AppRuntime>>,
    id: uuid::Uuid,
) -> Result<(), String> {
    state.close_workspace_stats(id).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn read_goal(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
) -> Result<crate::app::goal::View, String> {
    state.read_goal(target).await
}

#[tauri::command]
pub(crate) async fn prepare_goal(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::goal::Request,
) -> Result<crate::app::goal::Preview, String> {
    state.prepare_goal(request).await
}

#[tauri::command]
pub(crate) async fn approve_goal(
    state: State<'_, Arc<AppRuntime>>,
    approval: crate::app::goal::Approval,
) -> Result<crate::app::goal::Receipt, String> {
    state.approve_goal(approval).await
}

#[tauri::command]
pub(crate) async fn cancel_goal_review(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
) -> Result<bool, String> {
    Ok(state.cancel_goal_review(request_id).await)
}

#[tauri::command]
pub(crate) async fn pause_goal(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
    turn: uuid::Uuid,
) -> Result<bool, String> {
    state.pause_goal(target, turn).await
}

#[tauri::command]
pub(crate) async fn prepare_aside(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    target: crate::app::aside::Target,
    question: String,
    include_context: bool,
    thread: Option<crate::app::aside::ThreadRequest>,
) -> Result<crate::app::aside::Preview, String> {
    if let Some(thread) = thread {
        state
            .prepare_thread_question(request_id, target, question, include_context, Some(thread))
            .await
    } else {
        state
            .prepare_aside(request_id, target, question, include_context)
            .await
    }
}

#[tauri::command]
pub(crate) async fn prepare_aside_selection(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    target: crate::app::aside::Target,
    question: String,
    selection: crate::app::aside::Selection,
) -> Result<crate::app::aside::Preview, String> {
    state
        .prepare_aside_selection(request_id, target, question, selection)
        .await
}

#[tauri::command]
pub(crate) async fn prepare_aside_lookup(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    target: crate::app::aside::Target,
    question: String,
    include_context: bool,
    thread: crate::app::aside::ThreadRequest,
) -> Result<crate::app::aside::Preview, String> {
    state
        .prepare_aside_lookup(request_id, target, question, include_context, thread)
        .await
}

#[tauri::command]
pub(crate) async fn ask_aside_lookup(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    review_id: uuid::Uuid,
) -> Result<crate::app::aside::LookupReply, String> {
    state.ask_aside_lookup(request_id, review_id).await
}

#[tauri::command]
pub(crate) async fn approve_aside_lookup(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    approval_id: uuid::Uuid,
) -> Result<crate::app::aside::Preview, String> {
    state.approve_aside_lookup(request_id, approval_id).await
}

#[tauri::command]
pub(crate) async fn ask_aside(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    review_id: uuid::Uuid,
) -> Result<String, String> {
    state.ask_aside(request_id, review_id).await
}

#[tauri::command]
pub(crate) async fn list_aside_threads(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
) -> Result<Vec<crate::app::aside::Summary>, String> {
    state.list_aside_threads(target).await
}

#[tauri::command]
pub(crate) async fn open_aside_thread(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
    target: crate::app::aside::Target,
    key: crate::app::aside::Key,
) -> Result<crate::app::aside::Opened, String> {
    state.open_aside_thread(request_id, target, key).await
}

#[tauri::command]
pub(crate) async fn save_aside_thread(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
    source: crate::app::aside::ThreadRequest,
    previous: Option<crate::app::aside::Key>,
) -> Result<crate::app::aside::Key, String> {
    state.save_aside_thread(target, source, previous).await
}

#[tauri::command]
pub(crate) async fn delete_aside_thread(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
    key: crate::app::aside::Key,
) -> Result<(), String> {
    state.delete_aside_thread(target, key).await
}

#[tauri::command]
pub(crate) async fn aside_handoff(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::aside::Target,
    source: crate::app::aside::ThreadRequest,
) -> Result<String, String> {
    state.aside_handoff(target, source).await
}

#[tauri::command]
pub(crate) async fn cancel_aside(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
) -> Result<bool, String> {
    Ok(state.cancel_aside(request_id).await)
}

/// Read-only status for background calls already displayed on the main
/// transcript. This path never mints or invalidates a worker review.
#[tauri::command]
pub(crate) async fn session_worker_launches<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::workers::Target,
    turn_id: uuid::Uuid,
) -> Result<Vec<crate::app::workers::Launch>, String> {
    if webview.label() != "main" {
        return Err("Worker status is available in the main window.".into());
    }
    state.session_worker_launches(target, turn_id).await
}

/// Direct live children of the exact displayed primary. No transcript data.
#[tauri::command]
pub(crate) async fn list_session_workers(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::workers::Target,
) -> Result<crate::app::workers::Activity, String> {
    state.list_session_workers(target).await
}

#[tauri::command]
pub(crate) async fn stop_session_worker(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::workers::Target,
    review_id: uuid::Uuid,
    id: uuid::Uuid,
    ticket: uuid::Uuid,
) -> Result<bool, String> {
    state
        .stop_session_worker(target, review_id, id, ticket)
        .await
}

#[tauri::command]
pub(crate) async fn dismiss_session_workers(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    state.dismiss_session_workers(review_id).await;
    Ok(())
}

/// Read-only identities and timings for shells owned by the displayed primary.
#[tauri::command]
pub(crate) async fn list_session_jobs(
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
    workspace: String,
) -> Result<Vec<crate::app::jobs::JobRow>, String> {
    state.list_session_jobs(session_id, &workspace).await
}

/// Review only the selected, credential-filtered in-memory job tail.
#[tauri::command]
pub(crate) async fn read_session_job(
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
    workspace: String,
    id: String,
    notification_id: uuid::Uuid,
) -> Result<crate::app::jobs::JobOutput, String> {
    state
        .read_session_job(session_id, &workspace, &id, notification_id)
        .await
}

/// Stop one job. Its completion is still delivered to the owning turn.
#[tauri::command]
pub(crate) async fn stop_session_job(
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
    workspace: String,
    id: String,
    notification_id: uuid::Uuid,
) -> Result<crate::app::jobs::JobRow, String> {
    state
        .stop_session_job(session_id, &workspace, &id, notification_id)
        .await
}

/// Recover the live steering target for an already displayed chat.
#[tauri::command]
pub(crate) async fn current_steer_turn(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::steering::Chat,
) -> Result<Option<uuid::Uuid>, String> {
    state.current_steer_turn(request).await
}

/// Only a positive response authorizes returning a pending steer to the user.
#[tauri::command]
pub(crate) async fn withdraw_active_steer(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::steering::Withdrawal,
) -> Result<bool, String> {
    Ok(state.withdraw_active_steer(request).await)
}

/// Confirm receipt of a locally queued follow-up after a missed event.
#[tauri::command]
pub(crate) async fn queued_steer_delivered(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::steering::Delivery,
) -> Result<Option<bool>, String> {
    Ok(state.queued_steer_delivered(request).await)
}

/// Steering cannot switch to a replacement turn, even in the same session.
#[tauri::command]
pub(crate) async fn steer_active_turn(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::steering::Steer,
) -> Result<SteerPromptResult, String> {
    state.steer_active_turn(request).await
}

/// T55: steer the running turn. The prompt is injected at the next step
/// boundary and persisted as a normal user message carrying `message_id`;
/// the runner emits `steer_injected` when it is saved. Refused cleanly when no
/// turn is running (the frontend falls back to its follow-up queue).
///
/// T78: an optional `sessionId` steers that session's running turn instead
/// (background or displayed); omitting it keeps the displayed-session command
/// unchanged. Idle/unknown targets reject with `No turn is running in this
/// session.`; the target session is not displayed or switched.
#[tauri::command]
pub async fn steer_prompt(
    state: State<'_, Arc<AppRuntime>>,
    prompt: String,
    session_id: Option<String>,
) -> Result<SteerPromptResult, String> {
    match session_id {
        Some(session_id) => {
            state
                .inner()
                .steer_session_prompt(&session_id, &prompt)
                .await
        }
        None => state.inner().steer_prompt(&prompt).await,
    }
}

/// T78: steer the running turn of `sessionId` (background or displayed) using
/// the same T55 queue/caps/validation as `steer_prompt`. API only — the
/// desktop UI does not expose a background Steer control. Idle/unknown
/// targets reject with `No turn is running in this session.`; the displayed
/// session is not changed.
#[tauri::command]
pub async fn steer_session_prompt(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    prompt: String,
) -> Result<SteerPromptResult, String> {
    state
        .inner()
        .steer_session_prompt(&session_id, &prompt)
        .await
}

/// Answer a pending permission request with `allow`, `allow_always` or `deny`.
#[tauri::command]
pub async fn reply_permission<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request_id: String,
    decision: PermissionDecision,
    automatic: Option<bool>,
    reviewed_session_id: Option<String>,
    deny_step_reads: Option<bool>,
) -> Result<bool, String> {
    // A step denial must carry the reviewed chat. An incomplete, stale
    // or automatic request must never fall through to an ordinary reply.
    if reviewed_session_id.is_some() || deny_step_reads.is_some() {
        let Some(session) = reviewed_session_id else {
            return Ok(false);
        };
        let action = match deny_step_reads {
            Some(true) => ReviewedDecline::DenyStepReads,
            None => ReviewedDecline::Deny,
            Some(false) => return Ok(false),
        };
        return Ok(decision == PermissionDecision::Deny
            && !automatic.unwrap_or(false)
            && state
                .inner()
                .reviewed_decline(&request_id, &session, action, || {
                    visible_main_document(&webview)
                })
                .await);
    }
    state
        .inner()
        .reply_checked_permission(&request_id, decision, automatic.unwrap_or(false))
        .await
}

/// Preview the quoted literal pattern for an exact, already visible request.
#[tauri::command]
pub(crate) async fn preview_permission_rule<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request_id: String,
    session_id: String,
    action: opencode_core::permission::PermissionAction,
    target: String,
) -> Result<Option<String>, String> {
    Ok(state
        .inner()
        .preview_permission_rule(&request_id, &session_id, action, &target, || {
            visible_main_document(&webview)
        })
        .await)
}

/// Probe only a displayed tool request. No prompt data leaves the host.
#[tauri::command]
pub async fn can_deny_permission_with_feedback<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request_id: String,
    session_id: String,
    reviewed_batch: Option<bool>,
) -> Result<bool, String> {
    if reviewed_batch == Some(true) {
        return Ok(state
            .inner()
            .reviewed_decline(&request_id, &session_id, ReviewedDecline::Probe, || {
                visible_main_document(&webview)
            })
            .await);
    }
    Ok(state
        .inner()
        .permission_feedback(&request_id, &session_id, None)
        .await)
}

/// Explicit denial with an instruction for the requesting assistant.
/// This path never approves, saves a rule or sends a follow-up prompt.
#[tauri::command]
pub async fn deny_permission_with_feedback(
    state: State<'_, Arc<AppRuntime>>,
    request_id: String,
    session_id: String,
    feedback: String,
) -> Result<bool, String> {
    Ok(state
        .inner()
        .permission_feedback(&request_id, &session_id, Some(&feedback))
        .await)
}

/// Main-only, read-only recovery for a delayed or lost permission reply.
#[tauri::command]
pub async fn check_permission_pending(
    state: State<'_, Arc<AppRuntime>>,
    request_id: String,
) -> Result<bool, String> {
    state.inner().check_permission_pending(&request_id).await
}

/// T43: questions currently awaiting an answer, oldest first. The frontend
/// calls this on mount so a pending question survives a reload even though the
/// `question-asked` event was missed. The turn is still blocked in the tool.
#[tauri::command]
pub fn pending_questions(state: State<'_, Arc<AppRuntime>>) -> Vec<PendingQuestion> {
    state.inner().pending_questions()
}

/// T43: submit answers for one pending question. `answers` carries exactly one
/// entry per question with 0-based option indices and optional custom text;
/// the backend validates the whole set against the pending question. Invalid
/// answers leave it pending; unknown/stale ids are a clean error.
#[tauri::command]
pub async fn answer_question(
    state: State<'_, Arc<AppRuntime>>,
    question_id: String,
    answers: Vec<QuestionAnswerInput>,
) -> Result<QuestionResolved, String> {
    state.inner().answer_question(&question_id, &answers).await
}

/// T43: skip one pending question (the turn resumes with a "user declined"
/// tool result). `question_id` is the UUID from `pending_questions` or the
/// `question-asked` event.
#[tauri::command]
pub async fn skip_question(
    state: State<'_, Arc<AppRuntime>>,
    question_id: String,
) -> Result<QuestionResolved, String> {
    state.inner().skip_question(&question_id).await
}

/// T111: secret requests currently awaiting a user-entered value, oldest
/// first. The frontend calls this on mount so a pending masked prompt survives
/// a reload even though the `secret-requested` event was missed.
#[tauri::command]
pub fn pending_secret_requests(state: State<'_, Arc<AppRuntime>>) -> Vec<PendingSecretRequest> {
    state.inner().pending_secret_requests()
}

/// T111: save the value the user typed into the masked secret modal.
///
/// `value` is write-only: it is validated and written directly into the T107
/// store (for the requesting turn's workspace) and never returned, logged or
/// echoed in an error. `scope` is the user's choice in the modal
/// (`project` / `global`); omit/`null` keeps the scope the model requested.
/// Invalid values leave the request pending for an inline retry.
#[tauri::command]
pub async fn answer_secret_request(
    state: State<'_, Arc<AppRuntime>>,
    secret_request_id: String,
    value: String,
    scope: Option<String>,
) -> Result<SecretRequestResolved, String> {
    state
        .inner()
        .answer_secret_request(&secret_request_id, &value, scope.as_deref())
        .await
}

/// T111: skip a pending secret request (Esc / Skip). The waiting tool resumes
/// with a normal "User declined to provide the secret." result; the turn
/// continues.
#[tauri::command]
pub async fn skip_secret_request(
    state: State<'_, Arc<AppRuntime>>,
    secret_request_id: String,
) -> Result<SecretRequestResolved, String> {
    state.inner().skip_secret_request(&secret_request_id).await
}

/// Switch the live agent mode (`build` / `plan`); persists and applies to the
/// next step.
#[tauri::command]
pub async fn switch_mode(
    state: State<'_, Arc<AppRuntime>>,
    mode: AgentMode,
    expected_session_id: Option<uuid::Uuid>,
    expected_draft_workspace: Option<String>,
) -> Result<AgentMode, String> {
    state
        .inner()
        .switch_mode_for_session(
            mode,
            expected_session_id,
            expected_draft_workspace.as_deref(),
        )
        .await
}

/// Sessions for the active workspace, newest first.
#[tauri::command]
pub async fn list_sessions(state: State<'_, Arc<AppRuntime>>) -> Result<Vec<SessionDto>, String> {
    state.inner().list_sessions().await
}

/// Explicit local archive overrides keyed by session UUID.
#[tauri::command]
pub async fn get_session_archives(
    state: State<'_, Arc<AppRuntime>>,
) -> Result<std::collections::BTreeMap<uuid::Uuid, bool>, String> {
    state.inner().get_session_archives().await
}

/// Save an explicit archive or restore in shared local storage.
#[tauri::command]
pub async fn set_session_archived(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    archived: bool,
) -> Result<(), String> {
    state
        .inner()
        .set_session_archived(&session_id, archived)
        .await
}

/// Change only previously verified owners with the opposite archive decision.
#[tauri::command]
pub async fn replay_session_archives(
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    owners: Vec<(uuid::Uuid, String, i64)>,
    archived: bool,
    expected_archived: Option<String>,
) -> Result<bool, String> {
    let legacy = match expected_archived.as_deref() {
        None => false,
        Some("legacy") => true,
        Some(_) => return Err("Invalid archive review.".to_owned()),
    };
    state
        .inner()
        .replay_session_archives(&expected_workspace, &owners, archived, legacy)
        .await
}

/// Recent projects derived from session history plus the active workspace.
#[tauri::command]
pub async fn list_projects(state: State<'_, Arc<AppRuntime>>) -> Result<Vec<ProjectDto>, String> {
    state.inner().list_projects().await
}

/// Settings overview: global config path, effective global permission settings
/// and the read-only global MCP server list (T6.3).
#[tauri::command]
pub async fn get_settings_overview(
    state: State<'_, Arc<AppRuntime>>,
) -> Result<SettingsOverview, String> {
    state.inner().settings_overview().await
}

/// T107: Settings → Secrets metadata for the active workspace (global +
/// project scopes). Metadata only: name, scope and `updated_at` — secret
/// values, lengths and hashes never cross IPC.
#[tauri::command]
pub async fn list_env_secrets(
    state: State<'_, Arc<AppRuntime>>,
) -> Result<EnvSecretsOverview, String> {
    state.inner().list_env_secrets().await
}

/// T107: create or rotate one env secret (`scope`: `project` | `global`).
/// `value` is write-only: it is stored in the `0600` secrets file and never
/// echoed in the response or an error. `workspacePath` is an optional
/// active-workspace guard (must canonicalize to the workspace the host is
/// displaying). Resolves with refreshed metadata.
#[tauri::command]
pub async fn set_env_secret(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
    value: String,
    scope: String,
    workspace_path: Option<String>,
) -> Result<EnvSecretsOverview, String> {
    state
        .inner()
        .set_env_secret(EnvSecretInputDto {
            name,
            value,
            scope,
            workspace_path,
        })
        .await
}

/// T107: remove one env secret (`scope`: `project` | `global`) and resolve
/// with refreshed metadata. `workspacePath` is the same optional
/// active-workspace guard as `set_env_secret`. Removing a missing name is an
/// idempotent success.
#[tauri::command]
pub async fn remove_env_secret(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
    scope: String,
    workspace_path: Option<String>,
) -> Result<EnvSecretsOverview, String> {
    state
        .inner()
        .remove_env_secret(&name, &scope, workspace_path.as_deref())
        .await
}

/// Set one global permission action to allow/ask/deny; persists to the global
/// config, applies to the live runtime and resolves with the refreshed overview.
#[tauri::command]
pub async fn set_permission(
    state: State<'_, Arc<AppRuntime>>,
    action: String,
    effect: String,
) -> Result<SettingsOverview, String> {
    state.inner().set_simple_permission(&action, &effect).await
}

#[tauri::command]
pub(crate) async fn set_permission_here(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::permission_settings::DefaultEdit,
) -> Result<SettingsOverview, String> {
    state.set_permission_here(request).await
}

#[tauri::command]
pub(crate) async fn add_permission_rule_here(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::permission_settings::RuleEdit,
) -> Result<SettingsOverview, String> {
    state.edit_permission_rule_here(request, true).await
}

#[tauri::command]
pub(crate) async fn remove_permission_rule_here(
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::permission_settings::RuleEdit,
) -> Result<SettingsOverview, String> {
    state.edit_permission_rule_here(request, false).await
}

/// Set the dedicated title-generation model (`null`/blank = Automatic); persists
/// to the global config, rebuilds the runtime so the active session's runner
/// picks it up, and resolves with the refreshed overview.
#[tauri::command]
pub async fn set_title_model(
    state: State<'_, Arc<AppRuntime>>,
    model: Option<String>,
) -> Result<SettingsOverview, String> {
    state.inner().set_title_model(model.as_deref()).await
}

/// T90: enable/disable automatic background-shell resume (`auto_resume` in the
/// global config, default on). Persists the preference and applies it
/// immediately to the live host without rebuilding the runtime or disturbing
/// running turns; resolves with the refreshed settings overview.
#[tauri::command]
pub async fn set_auto_resume(
    state: State<'_, Arc<AppRuntime>>,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state.inner().set_auto_resume(enabled).await
}

const INVALID_CLASSIFICATION: &str = "Review the classification setting and try again.";

/// Exact request shapes prevent the old command from silently ignoring a
/// workspace guard and the new commands from accepting an unbound request.
fn workspace_choice<'a>(
    invalid: &'static str,
    body: &'a tauri::ipc::InvokeBody,
) -> Result<(Option<&'a str>, bool), &'static str> {
    let tauri::ipc::InvokeBody::Json(serde_json::Value::Object(fields)) = body else {
        return Err(invalid);
    };
    let enabled = fields
        .get("enabled")
        .and_then(|value| value.as_bool())
        .ok_or(invalid)?;
    if fields.len() == 1 {
        return Ok((None, enabled));
    }
    let workspace = fields
        .get("workspacePath")
        .and_then(|value| value.as_str())
        .ok_or(invalid)?;
    if fields.len() != 2 || workspace.is_empty() {
        return Err(invalid);
    }
    Ok((Some(workspace), enabled))
}

/// Opt into explicit navigation. No server is probed by this command.
#[tauri::command]
pub(crate) async fn set_lsp_navigation(
    state: State<'_, Arc<AppRuntime>>,
    request: tauri::ipc::Request<'_>,
) -> Result<SettingsOverview, String> {
    const INVALID: &str = "Review the language navigation setting and try again.";
    let (Some(workspace), enabled) = workspace_choice(INVALID, request.body())? else {
        return Err(INVALID.into());
    };
    state.inner().set_lsp_navigation(workspace, enabled).await
}

/// Compatibility for clients that only supply an explicit boolean.
#[tauri::command]
pub async fn set_openai_decisions(
    state: State<'_, Arc<AppRuntime>>,
    request: tauri::ipc::Request<'_>,
) -> Result<SettingsOverview, String> {
    let (None, enabled) = workspace_choice(INVALID_CLASSIFICATION, request.body())? else {
        return Err(INVALID_CLASSIFICATION.into());
    };
    state.inner().set_openai_decisions(enabled).await
}

async fn set_classification_here(
    host: &AppRuntime,
    request: tauri::ipc::Request<'_>,
    feature: crate::settings::LocalFeature,
) -> Result<SettingsOverview, String> {
    let (Some(workspace), enabled) = workspace_choice(INVALID_CLASSIFICATION, request.body())?
    else {
        return Err(INVALID_CLASSIFICATION.into());
    };
    host.set_local_feature(workspace, feature, enabled).await
}

#[tauri::command]
pub(crate) async fn set_openai_decisions_here(
    state: State<'_, Arc<AppRuntime>>,
    request: tauri::ipc::Request<'_>,
) -> Result<SettingsOverview, String> {
    set_classification_here(
        state.inner(),
        request,
        crate::settings::LocalFeature::OpenAiDecisions,
    )
    .await
}

#[tauri::command]
pub(crate) async fn set_google_decisions(
    state: State<'_, Arc<AppRuntime>>,
    request: tauri::ipc::Request<'_>,
) -> Result<SettingsOverview, String> {
    set_classification_here(
        state.inner(),
        request,
        crate::settings::LocalFeature::GoogleDecisions,
    )
    .await
}

/// Review remembered project decisions without returning permission patterns.
#[tauri::command]
pub(crate) async fn preview_project_approvals<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::project_approvals::Target,
) -> Result<crate::app::project_approvals::Preview, String> {
    if webview.label() != "main" {
        return Err(crate::app::project_approvals::CHANGED.into());
    }
    state.inner().preview_project_approvals(request).await
}

#[tauri::command]
pub(crate) async fn forget_project_approvals<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::project_approvals::Forget,
) -> Result<crate::app::project_approvals::ResultCount, String> {
    if webview.label() != "main" {
        return Err(crate::app::project_approvals::CHANGED.into());
    }
    state.inner().forget_project_approvals(request).await
}

/// Switch a previously reviewed local account. The WebView can select
/// a label, never an endpoint, key or a different authentication source.
#[tauri::command]
pub(crate) async fn switch_provider_profile<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::account_settings::Selection,
) -> Result<SettingsOverview, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::account_settings::CHANGED.into());
    }
    state.inner().switch_provider_profile(request).await
}

/// Update the global primary for new chats without changing the active one.
#[tauri::command]
pub(crate) async fn set_default_agent<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::default_agent::Selection,
) -> Result<SettingsOverview, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::default_agent::CHANGED.into());
    }
    state.inner().set_default_agent(request).await
}

/// Review only recognized preferences in one manually chosen config file.
#[tauri::command]
pub(crate) async fn preview_opencode_settings(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    path: String,
) -> Result<crate::app::opencode_settings::Preview, String> {
    state
        .inner()
        .preview_opencode_settings(&workspace_path, path.into())
        .await
}

#[tauri::command]
pub(crate) async fn apply_opencode_settings(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    review_id: uuid::Uuid,
    selected: Vec<String>,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .apply_opencode_settings(&workspace_path, review_id, &selected)
        .await
}

/// Save a reviewed, complete global summary policy in the workbench.
#[tauri::command]
pub(crate) async fn set_compaction(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    expected: crate::dto::CompactionSettings,
    settings: crate::dto::CompactionSettings,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .set_compaction(&workspace_path, expected, settings)
        .await
}

/// Toggle read-only discovery of supplemental project skill files.
#[tauri::command]
pub(crate) async fn set_compatible_skills(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .set_local_feature(
            &workspace_path,
            crate::settings::LocalFeature::CompatibleSkills,
            enabled,
        )
        .await
}

/// Change an optional global preference, bound to the visible workspace.
#[tauri::command]
pub(crate) async fn set_local_feature(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    feature: crate::settings::LocalFeature,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .set_local_feature(&workspace_path, feature, enabled)
        .await
}

/// Toggle individually reviewed handoffs between local desktop chats.
#[tauri::command]
pub async fn set_session_control(
    state: State<'_, Arc<AppRuntime>>,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state.inner().set_session_control(enabled).await
}

/// Resolve programs for the active workspace without running them.
#[tauri::command]
pub async fn get_formatter_status(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
) -> Result<crate::dto::FormatterStatus, String> {
    state.inner().formatter_status(&workspace_path).await
}

/// Save the global format-on-edit preference and refresh the idle runtime.
#[tauri::command]
pub async fn set_format_on_edit(
    state: State<'_, Arc<AppRuntime>>,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state.inner().set_format_on_edit(enabled).await
}

/// T116: persist the default web-search provider preference (`auto` | `tavily`
/// | `exa` | `off`) in the global config's `[websearch] provider` key. The runtime
/// `websearch` tool and `test_websearch` read the global config live, so the
/// change applies to the next search without a rebuild or restart; runs are
/// not disturbed. Resolves with the refreshed settings overview.
#[tauri::command]
pub async fn set_websearch_provider(
    state: State<'_, Arc<AppRuntime>>,
    provider: String,
) -> Result<SettingsOverview, String> {
    state.inner().set_websearch_provider(&provider).await
}

/// T116: run an explicit user-triggered Settings **Test search** against the
/// real fixed Tavily/Exa endpoints: `query` 1–200 characters, optional
/// `provider` (`auto` | `tavily` | `exa`, defaults to the saved preference).
/// A disabled preference prevents all provider tests.
/// Returns `{provider, fallback, fallback_note, results_count, top, latency_ms}`
/// with no secrets, snippets or raw bodies. This is not an agent tool and
/// needs no agent permission.
#[tauri::command]
pub async fn test_websearch(
    state: State<'_, Arc<AppRuntime>>,
    query: String,
    provider: Option<String>,
) -> Result<WebsearchTestResultDto, String> {
    state
        .inner()
        .test_websearch(&query, provider.as_deref())
        .await
}

/// Set the Explore subagent model (`null`/blank = Automatic); persists
/// `[agents.explore] model` in the global config, rebuilds the runtime so
/// Explore subagents pick it up, and resolves with the refreshed overview.
#[tauri::command]
pub async fn set_subagent_model(
    state: State<'_, Arc<AppRuntime>>,
    model: Option<String>,
) -> Result<SettingsOverview, String> {
    state.inner().set_subagent_model(model.as_deref()).await
}

/// Set the write-capable General subagent model (`null`/blank = Automatic,
/// T47); persists `[agents.general] model` in the global config, rebuilds the
/// runtime so General subagents pick it up, and resolves with the refreshed
/// overview.
#[tauri::command]
pub async fn set_general_model(
    state: State<'_, Arc<AppRuntime>>,
    model: Option<String>,
) -> Result<SettingsOverview, String> {
    state.inner().set_general_model(model.as_deref()).await
}

/// Add (or update) one global permission pattern rule for an action; persists
/// to the global config, applies to the live runtime and resolves with the
/// refreshed overview.
#[tauri::command]
pub async fn add_permission_rule(
    state: State<'_, Arc<AppRuntime>>,
    action: String,
    pattern: String,
    effect: String,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .add_permission_rule(&action, &pattern, &effect)
        .await
}

/// Remove one global permission pattern rule for an action; persists to the
/// global config, applies to the live runtime and resolves with the refreshed
/// overview.
#[tauri::command]
pub async fn remove_permission_rule(
    state: State<'_, Arc<AppRuntime>>,
    action: String,
    pattern: String,
    effect: String,
) -> Result<SettingsOverview, String> {
    state
        .inner()
        .remove_permission_rule(&action, &pattern, &effect)
        .await
}

/// Add or edit one global MCP server (stdio or HTTP, with env/header entries);
/// persists to the global config, reconnects MCP servers live and resolves with
/// the refreshed overview. Blank secret values keep the stored secret.
#[tauri::command]
pub async fn upsert_mcp_server(
    state: State<'_, Arc<AppRuntime>>,
    input: McpServerInput,
) -> Result<SettingsOverview, String> {
    state.inner().upsert_mcp_server(input).await
}

/// Remove one global MCP server from the global config and reconnect MCP
/// servers so its tools disappear; resolves with the refreshed overview.
#[tauri::command]
pub async fn delete_mcp_server(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
) -> Result<SettingsOverview, String> {
    state.inner().delete_mcp_server(&name).await
}

/// The active @ menu can compare inert catalog entries before insertion.
#[tauri::command]
pub(crate) async fn list_mcp_skill_mentions<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
) -> Result<crate::dto::McpSkillMentions, String> {
    let visible = || {
        let window = webview.window();
        webview.label() == "main"
            && window.label() == "main"
            && window.is_visible().is_ok_and(|shown| shown)
            && window.is_minimized().is_ok_and(|minimized| !minimized)
            && webview
                .url()
                .is_ok_and(|url| crate::settings_window::local_document(&url))
    };
    if !visible() {
        return Err(crate::app::mcp_mentions::CHANGED.into());
    }
    let rows = state.list_mcp_skill_mentions(&expected_workspace).await?;
    if !visible() {
        return Err(crate::app::mcp_mentions::CHANGED.into());
    }
    Ok(rows)
}

/// Change metadata discovery for one reviewed global MCP registration.
#[tauri::command]
pub(crate) async fn set_mcp_server_skills<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    edit: crate::app::mcp_skills::Edit,
) -> Result<SettingsOverview, String> {
    if webview.label() != "main" {
        return Err(crate::app::mcp_skills::CHANGED.into());
    }
    state.set_mcp_server_skills(edit).await
}

/// Enable/disable one global MCP server (connection config preserved), reconnect
/// live and resolve with the refreshed overview.
#[tauri::command]
pub async fn set_mcp_server_enabled(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state.inner().set_mcp_server_enabled(&name, enabled).await
}

/// T67: current OAuth auth state (`none` / `needs_auth` / `pending` /
/// `authorized` / `error` + a clean message) for one global MCP server. Never
/// returns tokens or client secrets.
#[tauri::command]
pub async fn mcp_auth_status(
    state: State<'_, Arc<AppRuntime>>,
    server: String,
) -> Result<McpAuthStatusDto, String> {
    state.inner().mcp_auth_status(&server).await
}

/// T67: start the interactive browser OAuth sign-in for one HTTP MCP server.
/// Returns `{auth: "pending"}` immediately (the command never blocks on the
/// browser); completion/error arrives as the `mcp-auth-changed` event and in
/// `get_settings_overview`.
#[tauri::command]
pub async fn start_mcp_oauth<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    server: String,
    revision: Option<String>,
) -> Result<McpAuthStatusDto, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::mcp_auth_review::CHANGED.into());
    }
    state
        .inner()
        .reviewed_mcp_oauth(&server, revision.as_deref(), false)
        .await
}

/// T67: sign out of one remote MCP server (deletes its stored OAuth tokens and
/// client registration, rebuilds the runtime so its tools disappear) and
/// resolves with the refreshed overview.
#[tauri::command]
pub async fn sign_out_mcp<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    server: String,
    revision: Option<String>,
) -> Result<SettingsOverview, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::mcp_auth_review::CHANGED.into());
    }
    state
        .inner()
        .sign_out_mcp(&server, revision.as_deref())
        .await
}

/// T67: retry a failed sign-in or reconnect an already-authorized remote MCP
/// server; returns the current auth status. With no stored tokens this starts
/// a fresh sign-in (same as `start_mcp_oauth`).
#[tauri::command]
pub async fn retry_mcp_auth<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    server: String,
    revision: Option<String>,
) -> Result<McpAuthStatusDto, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::mcp_auth_review::CHANGED.into());
    }
    state
        .inner()
        .reviewed_mcp_oauth(&server, revision.as_deref(), true)
        .await
}

/// Preview an explicit OpenCode `opencode.json`/`.jsonc` MCP import (T29):
/// maps `mcp.servers` + legacy V1 entries to TruongCode configs and returns a
/// secret-free review DTO (env/header key names only, sanitized remote URL).
/// Read-only; only the explicitly chosen path is read.
#[tauri::command]
pub async fn preview_opencode_mcp_import<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
) -> Result<McpImportPreview, String> {
    if webview.label() != "main" {
        return Err(crate::app::mcp_import::CHANGED.into());
    }
    state
        .inner()
        .preview_opencode_mcp_import(&path, &workspace_path, session_id)
        .await
}

/// Dismiss only the matching review. A late close cannot revoke a new one.
#[tauri::command]
pub(crate) async fn cancel_opencode_mcp_import<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err(crate::app::mcp_import::CHANGED.into());
    }
    state.inner().cancel_opencode_mcp_import(review_id).await;
    Ok(())
}

/// Apply the reviewed selection from an OpenCode config file: re-reads and
/// re-validates the file, replaces only the selected servers in the global
/// config, reconnects MCP servers live (busy turns refused) and resolves with
/// the imported/replaced names (callers refresh the overview separately).
/// All-or-nothing: any invalid selection rejects with nothing written.
#[tauri::command]
pub async fn apply_opencode_mcp_import<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
    names: Vec<String>,
) -> Result<McpImportApplyResult, String> {
    if webview.label() != "main" {
        return Err(crate::app::mcp_import::CHANGED.into());
    }
    state
        .inner()
        .apply_opencode_mcp_import(review_id, &names)
        .await
}

/// Fork a session in the current workspace (optionally a specific session id);
/// resolves with a ready snapshot whose active session is the new fork.
#[tauri::command]
pub async fn fork_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().fork_session(session_id.as_deref()).await
}

/// T36: fork the transcript through the end of a selected message's turn into
/// a new session and open it; resolves with the ready snapshot.
#[tauri::command]
pub async fn fork_session_from_message(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    message_id: String,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .fork_session_from_message(&session_id, &message_id)
        .await
}

/// A separate preview type on the host prevents a reversible undo
/// ticket from ever authorizing the permanent operation.
#[tauri::command]
pub(crate) async fn prepare_session_turn_undo(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    message_id: String,
    expected_workspace: Option<String>,
    keep_files: Option<crate::app::rewind::KeepFiles>,
) -> Result<crate::app::rewind::Preview, String> {
    state
        .prepare_session_turn_undo(
            &session_id,
            &message_id,
            expected_workspace.as_deref(),
            keep_files,
        )
        .await
}

#[tauri::command]
pub(crate) async fn undo_session_turn(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    message_id: String,
    ticket: Option<uuid::Uuid>,
    keep_files: Option<crate::app::rewind::KeepTicket>,
) -> Result<crate::app::rewind::Undone, String> {
    let (ticket, keep_files) = crate::app::rewind::turn_ticket(ticket, keep_files)?;
    state
        .undo_session_turn(&session_id, &message_id, ticket, keep_files)
        .await
}

#[tauri::command]
pub(crate) async fn redo_session_turn(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    ticket: Option<uuid::Uuid>,
    keep_files: Option<crate::app::rewind::KeepTicket>,
) -> Result<WorkspaceSnapshot, String> {
    let (ticket, keep_files) = crate::app::rewind::turn_ticket(ticket, keep_files)?;
    state
        .redo_session_turn(&session_id, ticket, keep_files)
        .await
}

#[tauri::command]
pub(crate) async fn discard_turn_redo(
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<(), String> {
    state.discard_turn_redo(ticket).await;
    Ok(())
}

/// The renderer can select a message, never a snapshot or a path.
#[tauri::command]
pub(crate) async fn prepare_session_rewind<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    message_id: String,
    expected_workspace: String,
) -> Result<crate::app::rewind::Preview, String> {
    if webview.label() != "main" {
        return Err("Review this rewind in the main window.".into());
    }
    state
        .prepare_rewind(&session_id, &message_id, Some(&expected_workspace))
        .await
}

#[tauri::command]
pub(crate) async fn discard_session_rewind<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Review this rewind in the main window.".into());
    }
    state.discard_rewind(ticket).await;
    Ok(())
}

/// Only the exact reviewed turn and files may be restored.
#[tauri::command]
pub async fn rewind_session_to_message<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    message_id: String,
    ticket: Option<uuid::Uuid>,
) -> Result<WorkspaceSnapshot, String> {
    if webview.label() != "main" {
        return Err("Review this rewind in the main window.".into());
    }
    state.confirm_rewind(&session_id, &message_id, ticket).await
}

/// Pin the reviewed session family before enabling confirmation.
#[tauri::command]
pub async fn prepare_session_delete(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    review: crate::app::SessionDeleteRequest,
    pending_review_id: Option<uuid::Uuid>,
) -> Result<uuid::Uuid, String> {
    state
        .inner()
        .prepare_session_delete(&session_id, review, pending_review_id)
        .await
}

#[tauri::command]
pub async fn discard_session_delete(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    state.inner().discard_session_delete(review_id).await;
    Ok(())
}

/// Commit one reviewed deletion after the Undo window.
#[tauri::command]
pub async fn delete_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    review_id: uuid::Uuid,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .delete_reviewed_session(&session_id, review_id)
        .await
}

/// Resolve a native-picker file path to a `/`-separated workspace-relative path
/// (canonicalized containment check; read-only).
#[tauri::command]
pub async fn workspace_relative_path(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
) -> Result<String, String> {
    state.inner().workspace_relative_path(&path).await
}

/// T65: select the primary agent for the active chat (`build` or a loaded
/// custom primary agent). Idle-only; the host persists the per-session
/// selection and rebuilds the main runner (custom prompt/model/tools).
#[tauri::command]
pub async fn set_agent(
    state: State<'_, Arc<AppRuntime>>,
    agent_id: String,
    target: Option<crate::app::EffortTarget>,
    picker: Option<PickerReceipt>,
) -> Result<WorkspaceSnapshot, String> {
    let target = crate::app::PickerTarget::from_parts(target, picker)?;
    state.inner().select_agent(&agent_id, target).await
}

/// Set the current chat's reasoning effort and the preference for new chats.
/// A picker opened on a different chat must never update this selection.
#[tauri::command]
pub async fn set_reasoning_effort(
    state: State<'_, Arc<AppRuntime>>,
    effort: Option<String>,
    target: Option<crate::app::EffortTarget>,
    picker: Option<PickerReceipt>,
) -> Result<WorkspaceSnapshot, String> {
    let target = crate::app::PickerTarget::from_parts(target, picker)?;
    state.inner().select_effort(effort.as_deref(), target).await
}

/// Run a one-shot local command without sending it to a model.
#[tauri::command]
pub async fn run_session_shell(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    workspace: String,
    command: String,
    request_id: uuid::Uuid,
) -> Result<opencode_tui::runtime::user_shell::ShellResult, String> {
    state
        .inner()
        .run_session_shell(&session_id, &workspace, command, request_id)
        .await
}

/// Stop just the command matching the caller's request.
#[tauri::command]
pub async fn cancel_session_shell(
    state: State<'_, Arc<AppRuntime>>,
    request_id: uuid::Uuid,
) -> Result<bool, String> {
    Ok(state.inner().cancel_session_shell(request_id).await)
}

/// Set the active chat's local working directory, or reset it with null.
#[tauri::command]
pub async fn change_session_directory(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    workspace: String,
    path: Option<String>,
) -> Result<String, String> {
    state
        .inner()
        .change_session_directory(&session_id, &workspace, path)
        .await
}

/// Preview a title without renaming the chat.
#[tauri::command]
pub async fn generate_title(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::TitleTarget,
) -> Result<String, String> {
    state.inner().generate_title(target).await
}

/// Rename the active session; resolves with the refreshed workspace snapshot.
#[tauri::command]
pub async fn rename_session(
    state: State<'_, Arc<AppRuntime>>,
    title: String,
    expected: Option<crate::app::TitleTarget>,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().rename_checked(&title, expected).await
}

/// Export a session as pretty-printed JSON (metadata + messages/parts).
/// `session_id` selects any session in the current workspace; omit/null for
/// the active session.
#[tauri::command]
pub async fn export_session_json(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
) -> Result<String, String> {
    state
        .inner()
        .export_session_json(session_id.as_deref())
        .await
}

/// Copy-safe diagnostics for one session in the current workspace.
#[tauri::command]
pub async fn export_sanitized_session_json(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
) -> Result<String, String> {
    state
        .inner()
        .export_sanitized_session_json(&session_id)
        .await
}

/// Atomically write a session export JSON payload to a user-selected absolute
/// `.json` path (native save dialog → `dialog:allow-save`); resolves with the
/// final path (with `.json` appended when the picker omitted it).
#[tauri::command]
pub async fn write_session_export(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    json: String,
) -> Result<String, String> {
    state.inner().write_session_export(&path, &json).await
}

/// T58: import a session JSON export selected in the native open dialog.
/// Validates/bounds the absolute `.json` path, reads the file, then creates a
/// fresh session in the current workspace and opens it. Returns the ready
/// `WorkspaceSnapshot` (same shape as `fork_session`). The source file is
/// never written to.
#[tauri::command]
pub async fn import_session_file(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    from_opencode: Option<bool>,
    owner: Option<crate::session_import::Target>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .import_selected_session(path, from_opencode.unwrap_or(false), owner)
        .await
}

/// Only the native picker can supply a file for a media review. IPC gets
/// counts and a one-shot ticket, never the export or its path.
#[tauri::command]
pub(crate) async fn review_opencode_import<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    owner: crate::session_import::Target,
) -> Result<Option<crate::app::session_imports::Preview>, String> {
    use tauri_plugin_dialog::DialogExt;
    let main = app
        .get_webview_window("main")
        .ok_or("The main window is unavailable.")?;
    state
        .inner()
        .review_opencode_import_with(owner, |reply| {
            app.dialog()
                .file()
                .set_parent(&main)
                .set_title("Review OpenCode conversation with images and PDFs")
                .add_filter("OpenCode session", &["json"])
                .pick_file(reply);
        })
        .await
}

#[tauri::command]
pub(crate) async fn confirm_opencode_import(
    state: State<'_, Arc<AppRuntime>>,
    owner: crate::session_import::Target,
    ticket: uuid::Uuid,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().confirm_opencode_import(owner, ticket).await
}

#[tauri::command]
pub(crate) async fn cancel_opencode_import(
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<(), String> {
    state.inner().cancel_opencode_import(ticket).await;
    Ok(())
}

/// Home overview: used projects plus recent top-level sessions across workspaces.
#[tauri::command]
pub async fn get_home_overview(
    state: State<'_, Arc<AppRuntime>>,
    workspace: Option<String>,
    anchor: Option<crate::dto::HomePageAnchor>,
) -> Result<HomeOverview, String> {
    state
        .inner()
        .home_overview_page(workspace.as_deref(), anchor.as_ref())
        .await
}

/// Verify at most the ten saved closed tabs outside Home's recent rows.
#[tauri::command]
pub async fn closed_chat_owners(
    state: State<'_, Arc<AppRuntime>>,
    session_ids: Vec<String>,
) -> Result<Vec<crate::dto::ClosedChatOwner>, String> {
    state.inner().closed_chat_owners(session_ids).await
}

/// Open a session from any workspace, switching the runtime to its project.
#[tauri::command]
pub async fn open_session_anywhere(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    expected_workspace: Option<String>,
    expected_created_at: Option<i64>,
    expected_archived: Option<serde_json::Value>,
) -> Result<WorkspaceSnapshot, String> {
    if let Some(source) = expected_archived {
        let (Some(workspace), Some(created_at)) = (expected_workspace, expected_created_at) else {
            return Err("The archived chat identity is incomplete.".to_owned());
        };
        let legacy = match source {
            serde_json::Value::Bool(true) => false,
            serde_json::Value::String(value) if value == "legacy" => true,
            _ => return Err("Invalid archive review.".to_owned()),
        };
        return state
            .inner()
            .open_archived_session(&session_id, &workspace, created_at, legacy)
            .await;
    }
    match (expected_workspace, expected_created_at) {
        (None, None) => state.inner().open_session_anywhere(&session_id).await,
        (Some(workspace), Some(created_at)) => {
            state
                .inner()
                .reopen_closed_session(&session_id, &workspace, created_at)
                .await
        }
        _ => Err("The closed chat identity is incomplete.".to_owned()),
    }
}

/// T89: valid move targets for one session, grouped by project (project roots
/// plus Git worktrees of every known project). `sessionId` is camelCase on the
/// JS wire; the moved session's current workspace is flagged `is_current`.
#[tauri::command]
pub async fn move_session_targets(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
) -> Result<MoveTargets, String> {
    state.inner().move_session_targets(&session_id).await
}

/// Pin one selected destination and the chat family before showing the consequences.
#[tauri::command]
pub async fn prepare_session_move(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    workspace_path: String,
    proposal_id: Option<uuid::Uuid>,
) -> Result<crate::dto::SessionMovePreview, String> {
    match proposal_id {
        Some(id) => {
            state
                .inner()
                .prepare_proposed_move(&session_id, &workspace_path, id)
                .await
        }
        None => {
            state
                .inner()
                .prepare_session_move(&session_id, &workspace_path)
                .await
        }
    }
}

#[tauri::command]
pub async fn discard_session_move(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    state.inner().discard_session_move(review_id).await;
    Ok(())
}

/// T89: move an idle session to a known project workspace or worktree.
/// `sessionId` / `workspacePath` are camelCase on the JS wire. Refuses a running
/// target session (`Turn is running. Stop it first, then move the session.`)
/// without cancelling any turn; paths outside the known target catalog are
/// rejected host-side. Resolves with the refreshed workspace snapshot.
#[tauri::command]
pub async fn move_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    workspace_path: String,
    review_id: uuid::Uuid,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .move_checked(&session_id, &workspace_path, Some(review_id))
        .await
}

/// Built-in + custom slash commands and `@` workspace files for the composer.
#[tauri::command]
pub async fn get_composer_menu(state: State<'_, Arc<AppRuntime>>) -> Result<ComposerMenu, String> {
    state.inner().composer_menu().await
}

/// Current MCP prompt definitions from the displayed project's live cache.
/// This never scans workspace files, starts a server or invokes a prompt.
#[tauri::command]
pub async fn list_mcp_prompts(
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
) -> Result<Vec<crate::dto::ComposerMcpPrompt>, String> {
    state.inner().list_mcp_prompts(&expected_workspace).await
}

/// T79: create or edit one custom slash command Markdown file in the project
/// `.opencode/commands/` or global `commands/` directory. Returns the
/// refreshed Settings overview (including the new list and notices); the
/// composer slash menu picks the command up immediately without a restart.
#[tauri::command]
pub async fn save_custom_command(
    state: State<'_, Arc<AppRuntime>>,
    input: CustomCommandInputDto,
) -> Result<SettingsOverview, String> {
    state.inner().save_custom_command(input).await
}

/// T79: delete one custom command file from the project or global scope and
/// return the refreshed Settings overview. A missing command is a clean error.
#[tauri::command]
pub async fn delete_custom_command(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
    scope: String,
) -> Result<SettingsOverview, String> {
    state.inner().delete_custom_command(&name, &scope).await
}

/// T82: create or edit one custom agent Markdown file in the project
/// `.opencode/agents/` or global `agents/` directory. Returns the refreshed
/// Settings overview; the composer picker/subagent schema refresh when idle
/// (deferred to the next idle snapshot while a displayed turn runs).
#[tauri::command]
pub async fn save_custom_agent(
    state: State<'_, Arc<AppRuntime>>,
    input: CustomAgentInputDto,
) -> Result<SettingsOverview, String> {
    state.inner().save_custom_agent(input).await
}

/// T82: delete one custom agent file from the project or global scope and
/// return the refreshed Settings overview. A missing agent is a clean error.
#[tauri::command]
pub async fn delete_custom_agent(
    state: State<'_, Arc<AppRuntime>>,
    name: String,
    scope: String,
) -> Result<SettingsOverview, String> {
    state.inner().delete_custom_agent(&name, &scope).await
}

/// T86: create or edit one custom skill `SKILL.md` in the project
/// `.opencode/skills/<id>/` or global `skills/<id>/` directory. Returns the
/// refreshed Settings overview; `@Skills` reads the skill files live and the
/// `skill` tool registry refreshes when idle (deferred to the next idle
/// snapshot while a displayed turn runs; the next turn is always fresh).
#[tauri::command]
pub async fn save_custom_skill(
    state: State<'_, Arc<AppRuntime>>,
    input: CustomSkillInputDto,
) -> Result<SettingsOverview, String> {
    state.inner().save_custom_skill(input).await
}

/// T86: delete one custom skill's `SKILL.md` from the project or global scope
/// and return the refreshed Settings overview. A missing skill is a clean
/// error; extra files in the skill folder are left untouched.
#[tauri::command]
pub async fn delete_custom_skill(
    state: State<'_, Arc<AppRuntime>>,
    id: String,
    scope: String,
) -> Result<SettingsOverview, String> {
    state.inner().delete_custom_skill(&id, &scope).await
}

/// Invoke one connected MCP prompt (`prompts/get`) and return the rendered prompt
/// text ready to send as the next user prompt (T57).
///
/// `arguments` maps declared prompt argument names to values; missing required
/// or unknown arguments, unknown prompts/servers and transport failures are
/// clean error strings.
#[tauri::command]
pub async fn invoke_mcp_prompt(
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    expected: crate::dto::ComposerMcpPrompt,
    arguments: std::collections::BTreeMap<String, String>,
) -> Result<McpPromptResultDto, String> {
    state
        .inner()
        .invoke_mcp_prompt(&expected_workspace, &expected, arguments)
        .await
}

/// Compact the active session's conversation context now (`/compact`).
/// Resolves to `true` when a new summary was written and `false` when there was
/// nothing left to compact; rejects with a clean error while a turn is running
/// or before a session exists.
#[tauri::command]
pub async fn compact_now(
    state: State<'_, Arc<AppRuntime>>,
    target: Option<crate::app::CompactTarget>,
) -> Result<bool, String> {
    state.inner().compact_reviewed(target).await
}

/// Restore the latest snapshot of the active (or given) session.
#[tauri::command]
pub async fn undo_snapshot(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
) -> Result<UndoResult, String> {
    state.inner().undo_snapshot(session_id.as_deref()).await
}

/// T58: redo the most recently undone snapshot of the active (or given)
/// session. Pops the newest redo point, restores it and pushes the paired
/// persisted snapshot back onto the undo stack. Returns the same `UndoResult`
/// shape plus the remaining undo/redo stack depths.
#[tauri::command]
pub async fn redo_snapshot(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
) -> Result<UndoResult, String> {
    state.inner().redo_snapshot(session_id.as_deref()).await
}

/// T30: bounded, read-only review of the active (or given) session's changes
/// from the earliest snapshot baseline to the current workspace.
#[tauri::command]
pub async fn review_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Option<String>,
) -> Result<SessionReview, String> {
    state.inner().review_session(session_id.as_deref()).await
}

/// T68: source-aware review — `source` is `session` (default snapshot review),
/// `uncommitted` (Git working tree vs HEAD) or `branch` (working tree vs the
/// merge base of the chosen or default branch and HEAD), or
/// "committed" (that merge base to HEAD, without local edits).
/// Branch and Committed accept a base.
/// `sessionId` is optional and defaults to the active session.
///
/// T102: `ignoreWhitespace` (optional, default `false`) applies
/// `git diff --ignore-all-space` to the Git-backed sources; asking for it on
/// the Session snapshot source is a clean error (the UI disables the toggle).
#[tauri::command]
pub async fn review_changes(
    state: State<'_, Arc<AppRuntime>>,
    source: String,
    base: Option<String>,
    session_id: Option<String>,
    ignore_whitespace: Option<bool>,
    files_target: Option<crate::app::FilesReviewTarget>,
    expected_workspace: Option<String>,
) -> Result<crate::app::review_export::Reply, String> {
    if let Some(target) = files_target {
        if source != "uncommitted"
            || base.is_some()
            || ignore_whitespace == Some(true)
            || expected_workspace.is_some()
        {
            return Err("Choose a changed file from Files again.".into());
        }
        return state
            .inner()
            .review_listed_change(target, session_id.as_deref())
            .await
            .map(Into::into);
    }
    state
        .inner()
        .read_review(
            &source,
            base.as_deref(),
            session_id.as_deref(),
            ignore_whitespace.unwrap_or(false),
            expected_workspace.as_deref(),
        )
        .await
}

/// Page within the last displayed comparison. No paths or revision
/// expressions are accepted from the caller.
#[tauri::command]
pub(crate) async fn review_page<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    review_ticket: uuid::Uuid,
    direction: crate::app::review_export::Direction,
) -> Result<crate::app::review_export::Reply, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err("Only the current Review window can open another page.".into());
    }
    state.inner().review_page(review_ticket, direction).await
}

/// Only untracked entries below the selected, current project folder.
#[tauri::command]
pub(crate) async fn review_untracked_folder<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    session_id: Option<String>,
    folder: String,
) -> Result<opencode_storage::review::SessionReview, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::review_export::FOLDER_CHANGED.into());
    }
    state
        .inner()
        .review_untracked_folder(&expected_workspace, session_id.as_deref(), folder)
        .await
}

/// Expand one file in an exact, already displayed review. This does not
/// reserve or change the patch selected for export.
#[tauri::command]
pub(crate) async fn read_review_context(
    state: State<'_, Arc<AppRuntime>>,
    review_ticket: uuid::Uuid,
    path: String,
) -> Result<crate::app::review_export::ContextReply, String> {
    state
        .inner()
        .read_review_context(review_ticket, &path)
        .await
}

/// Expand the new side of one already displayed committed patch. Never
/// substitute local context, even if a working copy has the same changes.
#[tauri::command]
pub(crate) async fn read_committed_review_context<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    review_ticket: uuid::Uuid,
    path: String,
) -> Result<crate::app::review_export::ContextReply, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err("Full context is unavailable for this file.".into());
    }
    state
        .inner()
        .read_committed_review_context(review_ticket, &path)
        .await
}

/// Inspect a working-tree raster on request. This command never attaches it
/// to a chat or accepts a filesystem URL, image data or a destination.
#[tauri::command]
pub(crate) async fn read_review_image<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    review_ticket: String,
    path: String,
) -> Result<crate::app::review_export::ImageReply, String> {
    use crate::app::review_export::IMAGE_UNAVAILABLE;
    let ticket = uuid::Uuid::parse_str(&review_ticket).map_err(|_| IMAGE_UNAVAILABLE)?;
    if ticket.to_string() != review_ticket {
        return Err(IMAGE_UNAVAILABLE.into());
    }
    state
        .inner()
        .read_review_image(ticket, &path, move || visible_main_document(&webview))
        .await
}

/// Revalidate the displayed review and bind the exact scope before the dialog.
#[tauri::command]
pub(crate) async fn prepare_review_export(
    state: State<'_, Arc<AppRuntime>>,
    review_ticket: uuid::Uuid,
    scope: crate::app::review_export::Scope,
) -> Result<uuid::Uuid, String> {
    state
        .inner()
        .prepare_review_export(review_ticket, scope)
        .await
}

/// Consume the approved save once. No destination means the dialog was cancelled.
#[tauri::command]
pub(crate) async fn export_reviewed_patch(
    state: State<'_, Arc<AppRuntime>>,
    save_ticket: uuid::Uuid,
    path: Option<String>,
) -> Result<Option<ReviewPatchExport>, String> {
    state
        .inner()
        .export_reviewed_patch(save_ticket, path.as_deref())
        .await
}

/// T92: re-read the selected review source (same validation as
/// `review_changes`), assemble the unified patch — all files, or only the
/// reviewed `file` path — and atomically write it to the `.patch` path chosen
/// in the native save dialog. The frontend never sends patch content.
///
/// T102: `ignoreWhitespace` (optional, default `false`) re-reads the review
/// with the same `git diff --ignore-all-space` filter the panel is showing,
/// so an exported patch matches the loaded filtered diff.
#[tauri::command]
pub async fn export_review_patch(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    source: Option<String>,
    base: Option<String>,
    session_id: Option<String>,
    file: Option<String>,
    ignore_whitespace: Option<bool>,
) -> Result<ReviewPatchExport, String> {
    state
        .inner()
        .export_review_patch(
            &path,
            source.as_deref(),
            base.as_deref(),
            session_id.as_deref(),
            file.as_deref(),
            ignore_whitespace.unwrap_or(false),
        )
        .await
}

/// Create a new empty session and make it active.
#[tauri::command]
pub async fn new_session(state: State<'_, Arc<AppRuntime>>) -> Result<SessionDetail, String> {
    state.inner().new_session().await
}

/// T71: enter the ephemeral new-thread composer without creating a session row.
#[tauri::command]
pub async fn begin_new_thread(
    state: State<'_, Arc<AppRuntime>>,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().begin_new_thread().await
}

/// Restore an unsent draft's local choices without editing global settings.
#[tauri::command]
pub async fn restore_new_thread_selection(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::EffortTarget,
    selection: crate::app::DraftSelection,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .restore_new_thread_selection(target, selection)
        .await
}

/// T71: ids of abandoned empty sessions (top-level, childless, untitled, zero
/// messages) that the WebView may hide and safely prune.
#[tauri::command]
pub async fn list_empty_sessions(state: State<'_, Arc<AppRuntime>>) -> Result<Vec<String>, String> {
    state.inner().list_empty_sessions().await
}

/// Delete abandoned chats only in the project that supplied the keep list.
/// Older clients omit the origin and safely skip this optional cleanup.
#[tauri::command]
pub async fn prune_empty_sessions<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    mut keep_ids: Vec<String>,
    expected_workspace: Option<String>,
) -> Result<Vec<String>, String> {
    let Some(workspace) = expected_workspace.filter(|key| !key.trim().is_empty()) else {
        return Ok(Vec::new());
    };
    // Never let an optional cleanup race a creation, recovery or re-open.
    // A child draft is not part of the main window's saved draft book.
    let bridge = app.state::<crate::chat_window::Bridge>();
    let Some(_open) = bridge.guard_empty_cleanup(&mut keep_ids)? else {
        return Ok(Vec::new());
    };
    state
        .inner()
        .prune_empty_sessions_checked(&keep_ids, Some(&workspace))
        .await
}

/// Make an existing workspace session active and return its stored transcript.
#[tauri::command]
pub async fn load_session(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    target: Option<crate::app::session_load::Selection>,
) -> Result<SessionDetail, String> {
    match target {
        Some(owner) => state.inner().load_local_session(&session_id, &owner).await,
        // Compatibility for legacy callers that predate the local picker.
        None => state.inner().load_session(&session_id).await,
    }
}

/// Follow a source or direct copy of the displayed conversation.
#[tauri::command]
pub async fn load_fork_relative(
    state: State<'_, Arc<AppRuntime>>,
    session_id: String,
    from_session_id: String,
    workspace: String,
) -> Result<SessionDetail, String> {
    state
        .inner()
        .load_fork_relative(&session_id, &from_session_id, &workspace)
        .await
}

/// Every model in the loaded catalog.
#[tauri::command]
pub async fn list_models(state: State<'_, Arc<AppRuntime>>) -> Result<Vec<ModelDto>, String> {
    state.inner().list_models().await
}

/// Rebuild the runtime for another catalog model, keeping workspace and session.
#[tauri::command]
pub async fn set_model(
    state: State<'_, Arc<AppRuntime>>,
    model_id: String,
    preset: Option<crate::app::ModelPresetInput>,
    target: Option<crate::app::EffortTarget>,
    fallback: Option<crate::app::ModelFallback>,
    picker: Option<PickerReceipt>,
) -> Result<WorkspaceSnapshot, String> {
    let target = crate::app::PickerTarget::from_parts(target, picker)?;
    if let Some(fallback) = fallback {
        let (Some(owner), None) = (target, preset) else {
            return Err("Choose a replacement model in the current chat.".to_owned());
        };
        return state
            .inner()
            .confirm_model_fallback(&model_id, &owner, &fallback)
            .await;
    }
    state.inner().select_model(&model_id, preset, target).await
}

/// Review the exact credential destination for the active chat or draft.
#[tauri::command]
pub(crate) async fn prepare_model_setup(
    state: State<'_, Arc<AppRuntime>>,
    provider: String,
    model_id: String,
    target: crate::app::EffortTarget,
) -> Result<crate::app::model_setup::Preview, String> {
    state
        .inner()
        .prepare_model_setup(&provider, &model_id, target)
        .await
}

#[tauri::command]
pub(crate) async fn complete_model_setup(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
    api_key: Option<String>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .inner()
        .complete_model_setup(review_id, api_key.as_deref())
        .await
}

#[tauri::command]
pub(crate) async fn cancel_model_setup(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    state.inner().cancel_model_setup(review_id).await;
    Ok(())
}

/// The public listing accepts a catalog ID only. No credentials or URLs
/// cross the webview boundary for this flow.
#[tauri::command]
pub(crate) async fn preview_provider_models(
    state: State<'_, Arc<AppRuntime>>,
    provider: String,
    target: crate::app::EffortTarget,
) -> Result<crate::app::provider_models::Preview, String> {
    state
        .inner()
        .preview_provider_models(&provider, target)
        .await
}

#[tauri::command]
pub(crate) async fn add_provider_model(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
    model_id: String,
) -> Result<crate::app::provider_models::Added, String> {
    state.inner().add_provider_model(review_id, model_id).await
}

#[tauri::command]
pub(crate) async fn cancel_provider_models(
    state: State<'_, Arc<AppRuntime>>,
    review_id: uuid::Uuid,
) -> Result<(), String> {
    state.inner().cancel_model_setup(review_id).await;
    Ok(())
}

/// Rebuild the runtime for another project directory.
#[tauri::command]
pub async fn open_workspace(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    confirmed_turn: Option<uuid::Uuid>,
) -> Result<WorkspaceSnapshot, String> {
    match confirmed_turn {
        Some(_) => {
            state
                .inner()
                .open_workspace_reviewed(&path, confirmed_turn)
                .await
        }
        None => state.inner().open_workspace(&path).await,
    }
}

/// Capture the exact checkout at the root of the active workspace.
#[tauri::command]
pub async fn draft_checkout(
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
) -> Result<crate::worktrees::DraftCheckout, String> {
    state.inner().draft_checkout(&expected_workspace).await
}

/// Reuse a previously selected checkout for a still-empty new draft.
#[tauri::command]
pub async fn restore_draft_checkout(
    state: State<'_, Arc<AppRuntime>>,
    source: crate::worktrees::DraftCheckout,
    target: crate::worktrees::DraftCheckout,
) -> Result<WorkspaceSnapshot, String> {
    state.inner().restore_draft_checkout(source, target).await
}

/// T37: worktrees of the Git repository containing the active workspace.
#[tauri::command]
pub async fn list_worktrees<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
) -> Result<crate::app::ReviewedWorktrees, String> {
    if webview.label() != "main" || webview.window().label() != "main" {
        return Err(crate::app::worktree_open::CHANGED.into());
    }
    state.inner().reviewed_worktrees().await
}

fn visible_main_document<R: tauri::Runtime>(webview: &tauri::Webview<R>) -> bool {
    let window = webview.window();
    webview.label() == "main"
        && window.label() == "main"
        && window.is_visible().is_ok_and(|shown| shown)
        && window.is_minimized().is_ok_and(|minimized| !minimized)
        && webview
            .url()
            .is_ok_and(|url| crate::settings_window::local_document(&url))
}

/// Activate only an unchanged checkout reviewed in the main workbench.
#[tauri::command]
pub(crate) async fn open_worktree<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    path: String,
    review_id: uuid::Uuid,
) -> Result<WorkspaceSnapshot, String> {
    let visible = || visible_main_document(&webview);
    state
        .inner()
        .open_worktree(&expected_workspace, review_id, &path, visible)
        .await
}

/// T37/T48: create a worktree (`truongcode/<name>`) at the app-managed
/// location; `base` is `null`/blank for the current HEAD or an existing local
/// branch. Resolves with `{ worktree, startup }`: the startup script (configured
/// in the base repo's `opencode.toml`) runs once in the new worktree and its
/// outcome (`skipped`/`ok`/`failed`/`timeout`) never undoes the worktree.
#[tauri::command]
pub async fn create_worktree<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    name: String,
    base: Option<String>,
    creation_id: uuid::Uuid,
    commit: String,
) -> Result<WorktreeCreateResult, String> {
    state
        .inner()
        .create_worktree_for_workspace(
            &expected_workspace,
            &name,
            base.as_deref(),
            creation_id,
            &commit,
            move || visible_main_document(&webview),
        )
        .await
}

/// T37: remove a listed worktree (never forced; the branch is kept). Resolves
/// with the refreshed worktree inventory.
#[tauri::command]
pub async fn remove_worktree(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
) -> Result<WorktreeList, String> {
    state.inner().remove_worktree(&path).await
}

/// T48: project-level worktree settings (startup script) for the active
/// repository, read from the primary checkout's `opencode.toml`.
#[tauri::command]
pub async fn get_worktree_settings(
    state: State<'_, Arc<AppRuntime>>,
) -> Result<WorktreeSettings, String> {
    state.inner().get_worktree_settings().await
}

/// T48: save the project-level worktree startup script (blank clears it) in
/// the active repository's primary-checkout `opencode.toml`. Every other
/// project config key is preserved; invalid scripts return clean errors.
#[tauri::command]
pub async fn set_worktree_startup(
    state: State<'_, Arc<AppRuntime>>,
    script: String,
) -> Result<WorktreeSettings, String> {
    state.inner().set_worktree_startup(&script).await
}

/// Provider/model choices, prefilled workspace and key detection for guided
/// first-run setup. Rejects with a clean string when config/auth cannot load.
#[tauri::command]
pub async fn get_setup_info(state: State<'_, Arc<AppRuntime>>) -> Result<SetupInfo, String> {
    state.inner().setup_info().await
}

/// Explicit, read-only setup preview. Never look up credentials for
/// an address supplied by the webview, even if a provider ID matches.
#[tauri::command]
pub async fn discover_custom_models(
    state: State<'_, Arc<AppRuntime>>,
    base_url: String,
    format: discovery::Format,
    api_key: Option<String>,
) -> Result<discovery::Preview, String> {
    let workspace = state.inner().model_discovery_workspace().await?;
    discovery::discover_in_workspace(&base_url, format, api_key.as_deref(), Some(&workspace))
        .await
        .map_err(|error| error.to_string())
}

/// Save the chosen key (when pasted) and global config, then open the chosen
/// workspace with the chosen model and return the ready `WorkspaceSnapshot`.
#[tauri::command]
pub async fn complete_setup(
    state: State<'_, Arc<AppRuntime>>,
    provider: String,
    model: String,
    api_key: Option<String>,
    workspace: String,
    custom_provider: Option<CustomProviderInput>,
    route_revision: Option<String>,
) -> Result<WorkspaceSnapshot, SetupFailure> {
    let revision = route_revision
        .as_deref()
        .ok_or(crate::setup::SETUP_ROUTE_CHANGED)?;
    state
        .inner()
        .complete_setup_reviewed(
            &provider,
            &model,
            api_key.as_deref(),
            &workspace,
            custom_provider,
            Some(revision),
        )
        .await
}

/// T24 full-text session search: search titles and stored transcripts across
/// every visible project. Empty/one-character queries return `[]`; `limit`
/// defaults to 50 and clamps to 1..=100. Hits carry session metadata, match
/// counts and up to two sanitized plain-text snippets with UTF-16 highlight
/// offsets. With an explicit visibility policy eligible and pinned hits
/// are selected before truncation. Older callers receive all archive states.
#[tauri::command]
pub async fn search_sessions<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    query: String,
    limit: Option<u32>,
    workspace: Option<String>,
    request: Option<crate::session_search::SearchRequest>,
    payload: tauri::ipc::Request<'_>,
) -> Result<SearchReply, String> {
    if webview.label() != "main" {
        return Err("Use the main window to search sessions.".into());
    }
    let visibility = SearchVisibility::read(payload.body(), request.is_some())?;
    state
        .inner()
        .search_sessions_reply(
            &query,
            limit,
            workspace.as_deref(),
            request.map(|token| (webview.label(), token)),
            visibility,
        )
        .await
}

/// Cancel one pending or running generation of the requesting Search view.
#[tauri::command]
pub(crate) fn cancel_session_search<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::session_search::SearchRequest,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Use the main window to search sessions.".into());
    }
    state.searches.cancel(webview.label(), request)
}

/// T17 Quick Open: search workspace files (bounded, `.gitignore`-aware).
#[tauri::command]
pub async fn search_workspace_files<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    query: String,
    limit: Option<usize>,
    expected_workspace: Option<String>,
    request: Option<crate::session_search::SearchRequest>,
) -> Result<Vec<WorkspaceFileMatch>, String> {
    if webview.label() != "main" {
        return Err("Use the main window to search files.".into());
    }
    state
        .inner()
        .search_files_scoped(
            &query,
            limit,
            expected_workspace.as_deref(),
            request.map(|r| (webview.label(), r)),
        )
        .await
}

/// Read a single metadata page for the main window’s reviewed tree.
#[tauri::command]
pub(crate) async fn list_workspace_directory<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    listing_ticket: uuid::Uuid,
    directory: crate::workspace_files::DirectoryQuery,
    request: crate::session_search::SearchRequest,
) -> Result<crate::workspace_files::DirectoryPage, String> {
    state
        .inner()
        .list_workspace_directory(
            &expected_workspace,
            listing_ticket,
            directory,
            (webview.label(), request),
        )
        .await
}

/// Stop exactly one pending or running Quick Open, tree filter or palette generation.
#[tauri::command]
pub(crate) fn cancel_workspace_file_search<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::session_search::SearchRequest,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Use the main window to search files.".into());
    }
    state.file_searches.cancel(webview.label(), request)
}

/// Only a user-requested outline can start the trusted language server.
#[tauri::command]
pub(crate) async fn workspace_file_symbols<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
    path: String,
    expected_workspace: String,
    request: crate::session_search::SearchRequest,
) -> Result<opencode_integrations::lsp::DocumentOutline, String> {
    if webview.label() != "main" {
        return Err("Open the file in the main window.".into());
    }
    state
        .viewer_symbols(ticket, &path, &expected_workspace, request)
        .await
}

#[tauri::command]
pub(crate) async fn workspace_file_definitions<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    ticket: uuid::Uuid,
    path: String,
    expected_workspace: String,
    line: u32,
    column: u32,
    request: crate::session_search::SearchRequest,
) -> Result<crate::app::file_outline::DefinitionLocations, String> {
    if webview.label() != "main" {
        return Err("Open the file in the main window.".into());
    }
    let state = webview
        .try_state::<Arc<AppRuntime>>()
        .ok_or("The main window is unavailable.")?;
    state
        .viewer_definitions(ticket, &path, &expected_workspace, (line, column), request)
        .await
}

#[tauri::command]
pub(crate) async fn workspace_file_locations<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
    path: String,
    expected_workspace: String,
    query: crate::app::file_outline::LocationQuery,
    request: crate::session_search::SearchRequest,
) -> Result<crate::app::file_outline::DefinitionLocations, String> {
    if webview.label() != "main" {
        return Err("Open the file in the main window.".into());
    }
    state
        .viewer_locations(ticket, &path, &expected_workspace, query, request)
        .await
}

#[tauri::command]
pub(crate) async fn open_workspace_definition<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
    path: String,
    expected_workspace: String,
    id: uuid::Uuid,
    request: crate::session_search::SearchRequest,
) -> Result<crate::app::file_outline::OpenedDefinition, String> {
    if webview.label() != "main" {
        return Err("Open the file in the main window.".into());
    }
    state
        .viewer_open_definition(ticket, &path, &expected_workspace, id, request)
        .await
}

#[tauri::command]
pub(crate) fn cancel_workspace_file_symbols<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::session_search::SearchRequest,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Use the main window to cancel a lookup.".into());
    }
    state.outline_requests.cancel(webview.label(), request)
}

fn choose_copy_destination<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    name: &str,
    extension: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .set_title("Save a copy as a new file")
        .set_file_name(name)
        .add_filter("File copy", &[extension])
        .blocking_save_file()
        .map(|path| {
            path.into_path()
                .map_err(|_| "Choose a new local file.".to_owned())
        })
        .transpose()
}

/// Bind Save As to a visible, saved chat image. Neither a destination
/// path nor any file bytes are accepted from the webview.
#[tauri::command]
pub async fn save_chat_image<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    expected_workspace: String,
    session_id: uuid::Uuid,
    message_id: uuid::Uuid,
    call_id: Option<String>,
    sha256: String,
) -> Result<bool, String> {
    if webview.label() != "main" {
        return Err("This command is unavailable from this window.".into());
    }
    let app = webview.app_handle().clone();
    state
        .save_chat_image(
            &expected_workspace,
            session_id,
            message_id,
            call_id,
            sha256,
            move |name, extension| choose_copy_destination(&app, name, extension),
        )
        .await
}

/// Save the displayed document with its native bytes. Paths and byte
/// buffers never arrive as arguments and never leave the host.
#[tauri::command]
pub async fn save_workspace_copy<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<bool, String> {
    if webview.label() != "main" {
        return Err("Save a copy from the main file viewer.".into());
    }
    state
        .save_copy(ticket, move |name, extension| {
            choose_copy_destination(&app, name, extension)
        })
        .await
}

/// T17 read-only file viewer: read a workspace-relative file (path-guarded,
/// size-capped, binary-safe).
#[tauri::command]
pub async fn read_workspace_file<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    terminal: Option<crate::terminal::TerminalFileLink>,
    expected_workspace: Option<String>,
    viewer_workspace: Option<String>,
) -> Result<WorkspaceFileContent, String> {
    if let Some(workspace) = viewer_workspace {
        if terminal.is_some() || expected_workspace.is_some() {
            return Err("Choose a single file source.".into());
        }
        return state
            .read_viewer_file(&path, &workspace, webview.label() == "main")
            .await;
    }
    let Some(link) = terminal else {
        return state
            .inner()
            .read_workspace_file(&path, expected_workspace.as_deref())
            .await;
    };
    if expected_workspace.is_some() {
        return Err("Choose a single file source.".to_owned());
    }
    let terminals = app
        .try_state::<Arc<crate::terminal::TerminalManager>>()
        .ok_or("Terminal is unavailable.")?;
    state
        .read_terminal_file(Arc::clone(terminals.inner()), link, &path)
        .await
}

/// T59/T83 FileViewer media preview: read an allowlisted workspace-relative
/// image (`png`/`jpg`/`jpeg`/`gif`/`webp`/`bmp`/`svg`, 8 MiB), audio
/// (`mp3`/`wav`/`m4a`/`ogg`/`flac`, 24 MiB), video (`mp4`/`webm`/`mov`,
/// 32 MiB) or PDF (32 MiB) as standard base64. Same path guard as
/// `read_workspace_file`, per-category cap (clean rejection above it), MIME
/// sniffed and matched to the extension. Local-only — never exposed by the
/// remote HTTP server.
#[tauri::command]
pub async fn read_workspace_media(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    expected_workspace: Option<String>,
) -> Result<WorkspaceMedia, String> {
    state
        .inner()
        .read_media_scoped(&path, expected_workspace.as_deref())
        .await
}

/// T83 FileViewer live refresh: lightweight path-guarded stat probe for the
/// open file (`{path, exists, size, mtime_ms}`). Never reads file bytes and is
/// local-only — never exposed by the remote HTTP server.
#[tauri::command]
pub async fn workspace_file_stat(
    state: State<'_, Arc<AppRuntime>>,
    path: String,
    expected_workspace: Option<String>,
    missing_reference: Option<bool>,
) -> Result<WorkspaceFileStat, String> {
    if missing_reference == Some(true) {
        return state
            .stat_missing_reference(&path, expected_workspace.as_deref().unwrap_or_default())
            .await;
    }
    state
        .inner()
        .stat_file_scoped(&path, expected_workspace.as_deref())
        .await
}

/// T32: workspace Files tree listing (bounded ≤2000, sorted, `.gitignore`-aware).
#[tauri::command]
pub async fn list_workspace_tree(
    state: State<'_, Arc<AppRuntime>>,
    limit: Option<usize>,
    expected_workspace: Option<String>,
    status_ticket: Option<String>,
) -> Result<WorkspaceTreeListing, String> {
    state
        .inner()
        .list_workspace_tree(
            limit,
            expected_workspace.as_deref(),
            status_ticket.as_deref(),
        )
        .await
}

/// T105: active workspace filesystem-watcher state for QA/debug (watched
/// workspace root, last non-fatal start error, ignore list and debounce/cap
/// limits). Local-only — never exposed by the remote HTTP server; contains no
/// file content or secrets.
#[tauri::command]
pub fn workspace_watch_status(state: State<'_, Arc<AppRuntime>>) -> WorkspaceWatchStatus {
    state.inner().workspace_watch_status()
}

/// T32: installed editors for the Open in editor menu (`system` is always
/// available; VS Code / Cursor / Zed / Sublime Text only when detected).
#[tauri::command]
pub async fn open_in_editors(
    state: State<'_, Arc<AppRuntime>>,
    include_terminals: Option<bool>,
) -> Result<Vec<OpenInEditor>, String> {
    state
        .inner()
        .open_in_targets(include_terminals.unwrap_or_default())
        .await
}

/// Open the project or the directory containing a selected file in a
/// specific installed terminal. The WebView never supplies an executable.
#[tauri::command]
pub async fn open_in_terminal(
    state: State<'_, Arc<AppRuntime>>,
    path: Option<String>,
    terminal: String,
    expected_workspace: String,
) -> Result<(), String> {
    state
        .inner()
        .open_in_terminal(path, terminal, expected_workspace)
        .await
}

/// T32: reveal a workspace-relative file/folder (or the workspace root when
/// `path` is omitted) in Finder / File Explorer / the Linux file manager.
/// Path-guarded, argv-only; blocks on a worker thread.
#[tauri::command]
pub async fn reveal_in_file_manager(
    state: State<'_, Arc<AppRuntime>>,
    path: Option<String>,
    expected_workspace: String,
) -> Result<Option<crate::open_in::LaunchNotice>, String> {
    state
        .inner()
        .reveal_in_file_manager(path, expected_workspace)
        .await
}

/// T32: open a workspace-relative file/folder (or the workspace root) in an
/// allowlisted installed editor, or the system default handler when `editor`
/// is omitted. Path-guarded, argv-only; blocks on a worker thread.
#[tauri::command]
pub async fn open_in_editor(
    state: State<'_, Arc<AppRuntime>>,
    path: Option<String>,
    editor: Option<String>,
    expected_workspace: String,
) -> Result<Option<crate::open_in::LaunchNotice>, String> {
    state
        .inner()
        .open_in_editor(path, editor, expected_workspace)
        .await
}

/// Open only a complete text preview and its own active checkout together.
#[tauri::command]
pub(crate) async fn open_file_in_project<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::open_in::ProjectEditor,
) -> Result<(), String> {
    state
        .inner()
        .open_file_in_project(
            request,
            move || visible_main_document(&webview),
            crate::open_in::prepare_project_editor,
            crate::open_in::Prepared::launch_project,
        )
        .await
}

/// T27: read the system clipboard as text for the right-click **Paste** action.
///
/// WKWebView cannot read the clipboard from frontend JS, so the host runs the
/// platform helper (`pbpaste` / PowerShell / `xclip` / `wl-paste`) on a
/// blocking worker thread. The text is returned to the caller only and never
/// logged; an unavailable/oversized clipboard is a clean error string.
#[tauri::command]
pub async fn read_clipboard_text() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(crate::clipboard::read_system_clipboard)
        .await
        .map_err(|error| format!("Could not read the clipboard: {error}"))?
}

/// Select a full copy or a new draft before a specific user message.
#[tauri::command]
pub(crate) async fn prepare_session_fork<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    request: crate::app::fork::Request,
) -> Result<crate::app::fork::Preview, String> {
    if webview.label() != "main" {
        return Err("Use the main window to fork a chat.".into());
    }
    state.prepare_session_fork(request).await
}

#[tauri::command]
pub(crate) async fn confirm_session_fork<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<WorkspaceSnapshot, String> {
    if webview.label() != "main" {
        return Err("Use the main window to fork a chat.".into());
    }
    state.confirm_session_fork(ticket).await
}

#[tauri::command]
pub(crate) async fn discard_session_fork<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<(), String> {
    if webview.label() != "main" {
        return Err("Use the main window to fork a chat.".into());
    }
    state.discard_session_fork(ticket).await;
    Ok(())
}

/// Recheck a single displayed request before the user edits it.
#[tauri::command]
pub(crate) async fn read_user_draft<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::request_draft::Target,
) -> Result<crate::dto::MessageDto, String> {
    if webview.label() != "main" {
        return Err("Use the main window to edit a request.".into());
    }
    state.read_user_draft(target).await
}

/// Only the visible local workbench may load the selected clip.
#[tauri::command]
pub(crate) async fn read_chat_recording<R: tauri::Runtime>(
    webview: tauri::Webview<R>,
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::request_draft::Target,
    ordinal: usize,
    sha256: String,
    media_type: String,
    name: String,
) -> Result<crate::app::chat_recording::Playback, String> {
    let visible = || {
        let window = webview.window();
        webview.label() == "main"
            && window.label() == "main"
            && window.is_visible().is_ok_and(|shown| shown)
            && window.is_minimized().is_ok_and(|minimized| !minimized)
            && webview
                .url()
                .is_ok_and(|url| crate::settings_window::local_document(&url))
    };
    if !visible() {
        return Err(crate::app::chat_recording::UNAVAILABLE.into());
    }
    let playback = state
        .read_chat_recording(target, ordinal, sha256, media_type, name)
        .await?;
    if !visible() {
        return Err(crate::app::chat_recording::UNAVAILABLE.into());
    }
    Ok(playback)
}

/// Management returns only the same public listing and an opaque ticket.
#[tauri::command]
pub(crate) async fn get_reference_management(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
) -> Result<crate::app::local_context::ManagementView, String> {
    state
        .inner()
        .get_reference_management(&workspace_path, session_id)
        .await
}

#[tauri::command]
pub(crate) async fn add_global_reference<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
    ticket: uuid::Uuid,
    name: String,
) -> Result<Option<crate::app::local_context::ManagementView>, String> {
    use tauri_plugin_dialog::DialogExt;
    let main = app
        .get_webview_window("main")
        .ok_or("The main window is unavailable.")?;
    state
        .inner()
        .add_global_reference_with(&workspace_path, session_id, ticket, name, move |reply| {
            app.dialog()
                .file()
                .set_parent(&main)
                .set_title("Choose a local reference folder")
                .pick_folder(reply);
        })
        .await
}

#[tauri::command]
pub(crate) async fn remove_global_reference(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
    ticket: uuid::Uuid,
    name: String,
) -> Result<crate::app::local_context::ManagementView, String> {
    state
        .inner()
        .remove_global_reference(&workspace_path, session_id, ticket, name)
        .await
}

/// Only the local main composer can request or consume a file preview.
/// The host verifies the owner, path and policy on both calls.
#[tauri::command]
pub(crate) async fn preview_workspace_context(
    state: State<'_, Arc<AppRuntime>>,
    target: crate::app::mention_context::Target,
) -> Result<crate::app::mention_context::Preview, String> {
    state.inner().preview_workspace_context(target).await
}

#[tauri::command]
pub(crate) async fn attach_workspace_context(
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<crate::app::local_context::PickedContext, String> {
    state.inner().attach_workspace_context(ticket).await
}

#[tauri::command]
pub(crate) async fn discard_workspace_context(
    state: State<'_, Arc<AppRuntime>>,
    ticket: uuid::Uuid,
) -> Result<(), String> {
    state.inner().discard_workspace_context(ticket).await;
    Ok(())
}

/// List only public alias metadata for the live, primary composer.
#[tauri::command]
pub(crate) async fn list_local_references(
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
) -> Result<opencode_integrations::config::ReferenceList, String> {
    state
        .inner()
        .list_local_references(&workspace_path, session_id)
        .await
}

/// A bare alias can set the starting directory. Only the native chooser can
/// identify the file or directory to attach. No WebView path is accepted.
#[tauri::command]
pub(crate) async fn pick_local_reference<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
    name: String,
    expected_scope: Option<opencode_integrations::config::ConfigScope>,
    directory: bool,
    line_range: Option<String>,
) -> Result<Option<crate::app::local_context::PickedContext>, String> {
    use tauri_plugin_dialog::DialogExt;
    let selection =
        opencode_tui::reference::ReferenceSelection::new(directory, line_range.as_deref())?;
    let state = app
        .try_state::<Arc<AppRuntime>>()
        .ok_or("The main window is unavailable.")?;
    let main = app
        .get_webview_window("main")
        .ok_or("The main window is unavailable.")?;
    state
        .inner()
        .pick_local_reference_with(
            &workspace_path,
            session_id,
            name,
            expected_scope,
            selection,
            |root, reply| {
                let picker = app.dialog().file().set_parent(&main).set_directory(root);
                if directory {
                    picker
                        .set_title("Attach a reference folder listing")
                        .pick_folder(reply);
                } else {
                    picker
                        .set_title("Attach a reference text file")
                        .pick_file(reply);
                }
            },
        )
        .await
}

/// Choose one UTF-8 file or a shallow folder listing for review. This
/// command intentionally has no path argument for the chosen resource.
#[tauri::command]
pub(crate) async fn pick_local_context<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    workspace_path: String,
    session_id: Option<uuid::Uuid>,
    directory: bool,
) -> Result<Option<crate::app::local_context::PickedContext>, String> {
    use tauri_plugin_dialog::DialogExt;
    let main = app
        .get_webview_window("main")
        .ok_or("The main window is unavailable.")?;
    state
        .inner()
        .pick_local_context_with(&workspace_path, session_id, directory, move |reply| {
            let picker = app.dialog().file().set_parent(&main);
            if directory {
                picker.set_title("Attach folder listing").pick_folder(reply);
            } else {
                picker.set_title("Attach text file").pick_file(reply);
            }
        })
        .await
}

/// Only opaque links for successful calls in the main window's current turn.
#[tauri::command]
pub(crate) async fn list_mcp_app_views(
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
) -> Result<Vec<crate::app::mcp_apps::Link>, String> {
    Ok(state.inner().list_mcp_app_views(session_id).await)
}

/// No HTML, URI, MCP input or private result is returned to the workbench.
#[tauri::command]
pub(crate) async fn open_mcp_app_view<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
    view_id: uuid::Uuid,
) -> Result<(), String> {
    state
        .inner()
        .open_mcp_app_view(&app, session_id, view_id)
        .await
}

/// The capability to request review is opt-in per preview, never enabled
/// by the server or inherited from another open window.
#[tauri::command]
pub(crate) async fn open_mcp_app_chat<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: uuid::Uuid,
    view_id: uuid::Uuid,
    notices: tauri::ipc::Channel<crate::app::mcp_apps::review::Notice>,
) -> Result<(), String> {
    state
        .inner()
        .open_app_preview(&app, session_id, view_id, Some(notices))
        .await
}

#[tauri::command]
pub(crate) async fn inspect_mcp_app_request<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    id: uuid::Uuid,
) -> Result<crate::app::mcp_apps::review::Details, String> {
    crate::mcp_view::inspect(&app, id).await
}

#[tauri::command]
pub(crate) async fn resolve_mcp_app_request<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    id: uuid::Uuid,
    action: crate::app::mcp_apps::review::Decision,
    context_id: Option<uuid::Uuid>,
) -> Result<(), String> {
    crate::mcp_view::decide(app, id, action, context_id).await
}

/// Used only for printable-key handling in Auto mode. Many assistive
/// technologies (including Narrator) do not advertise their presence.
/// Ordinary accessibility semantics never depend on this hint.
#[tauri::command]
pub(crate) fn screen_reader_active() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2_app_kit::NSWorkspace::sharedWorkspace().isVoiceOverEnabled()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETSCREENREADER,
        };
        let mut reported: windows_sys::core::BOOL = 0;
        // SAFETY: This read-only action writes one BOOL to the supplied
        // aligned local. No pointers or handles are retained.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETSCREENREADER,
                0,
                std::ptr::addr_of_mut!(reported).cast(),
                0,
            )
        };
        ok != 0 && reported != 0
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        false
    }
}
