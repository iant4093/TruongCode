//! TruongCode desktop host.
//!
//! A Tauri 2 shell around one in-process [`opencode_tui::runtime::Runtime`]
//! (the same merged CLI/TUI runtime): config, provider adapters, built-in/MCP
//! tools, the interactive permission engine, SQLite sessions, hidden-dir
//! snapshots, LSP diagnostics and the `AgentRunner` all stay in Rust. The
//! frontend is presentation only: it calls the thin commands in [`commands`]
//! and listens for every [`opencode_core::AgentEvent`] on the `"agent-event"`
//! Tauri event.
//!
//! [`app::AppRuntime`] is managed as `Arc<AppRuntime>` in Tauri state. Missing
//! config or API keys never panic: the window still opens, `bootstrap` returns
//! a clean actionable error and retries once the configuration is fixed.
//!
//! # Lifecycle
//!
//! `run` builds the host, starts the runtime in `setup` (subscribing to the
//! event bus and spawning the bridge before any session exists), creates the
//! single `main` window with the shared TruongTemplate window chrome, registers
//! the invoke handler and, on [`tauri::RunEvent::Exit`], cancels any active
//! turn and awaits [`AppRuntime::shutdown`] so LSP/MCP children stop.
//!
//! The signed-release updater commands live in [`updater`]: they serialize
//! installs behind an atomic lock, emit throttled download progress and call
//! [`AppRuntime::shutdown`] before replacing the application bundle.

mod activity;
pub mod app;
mod artifacts;
pub mod attachments;
mod attention;
pub mod bridge;
pub mod browser;
pub mod browser_diag;
pub mod browser_downloads;
pub mod browser_har;
pub mod browser_screenshot;
pub mod browser_snapshot;
pub mod browser_tools;
mod chat_window;
pub mod clipboard;
pub mod commands;
mod diagnostics_capture;
mod dictation;
pub mod dto;
pub mod export_file;
mod file_identity;
mod history_namespace;
pub mod mcp_auth;
pub mod mcp_import;
mod mcp_view;
pub mod open_in;
pub mod question_tools;
pub mod questions;
mod quit;
pub mod remote;
pub mod review_patch;
pub mod secret_requests;
pub mod secret_tools;
pub mod session_import;
pub mod session_search;
pub mod settings;
mod settings_window;
pub mod setup;
mod system_tray;
pub mod terminal;
pub mod updater;
mod window_placement;
mod window_trace;
#[cfg(any(windows, test))]
mod windows_activation;
#[cfg(windows)]
pub use windows_activation::Unavailable as ActivationUnavailable;
pub mod workspace_files;
pub mod workspace_watch;
pub mod worktrees;

#[cfg(test)]
mod env_secrets_tests;
#[cfg(test)]
mod mcp_auth_tests;
#[cfg(test)]
mod mcp_live_tests;
#[cfg(test)]
mod secret_request_tests;
#[cfg(test)]
mod terminal_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod workspace_watch_tests;

pub use app::{AppRuntime, DesktopOptions, WORKSPACE_ENV_VAR};
pub use artifacts::{list_artifacts, read_artifact, save_artifact_text, set_local_artifacts};
pub use attachments::{AttachmentInput, ReadImageAttachment, ReadPdfAttachment};
pub use bridge::{EventSink, TauriEventSink, AGENT_EVENT_NAME};
pub use browser::{
    BrowserBounds, BrowserFindResult, BrowserManager, BrowserSelection, BrowserState,
    BrowserTabInfo, BROWSER_STATE_EVENT, BROWSER_WEBVIEW_LABEL_PREFIX,
};
pub use browser_diag::{ConsoleDiagnostics, ConsoleEntry, NetworkDiagnostics, NetworkEntry};
pub use browser_downloads::{
    BrowserDownload, BrowserDownloads, DownloadStatus, BROWSER_DOWNLOAD_EVENT,
};
pub use commands::{
    add_permission_rule, answer_question, answer_secret_request, apply_opencode_mcp_import,
    background_session_shells, begin_new_thread, bootstrap, cancel_session_shell, cancel_turn,
    change_session_directory, closed_chat_owners, compact_now, complete_setup, create_worktree,
    delete_custom_agent, delete_custom_command, delete_custom_skill, delete_mcp_server,
    delete_session, discard_session_delete, discard_session_move, discover_custom_models,
    draft_checkout, export_review_patch, export_sanitized_session_json, export_session_json,
    fork_session, fork_session_from_message, generate_title, get_composer_menu,
    get_formatter_status, get_home_overview, get_session_archives, get_settings_overview,
    get_setup_info, get_worktree_settings, import_session_file, invoke_mcp_prompt,
    list_empty_sessions, list_env_secrets, list_mcp_prompts, list_models, list_projects,
    list_sessions, list_workspace_tree, list_worktrees, load_fork_relative, load_session,
    mcp_auth_status, move_session, move_session_targets, new_session, open_in_editor,
    open_in_editors, open_in_terminal, open_session_anywhere, open_workspace, pending_questions,
    pending_secret_requests, prepare_session_delete, prepare_session_move,
    preview_opencode_mcp_import, prune_empty_sessions, read_clipboard_text, read_image_attachment,
    read_pdf_attachment, read_workspace_file, read_workspace_media, redo_snapshot,
    reload_workspace, remove_env_secret, remove_permission_rule, remove_worktree, rename_session,
    replay_session_archives, reply_permission, restore_draft_checkout,
    restore_new_thread_selection, retry_mcp_auth, reveal_in_file_manager, review_changes,
    review_session, rewind_session_to_message, run_session_shell, save_custom_agent,
    save_custom_command, save_custom_skill, search_sessions, search_workspace_files, send_prompt,
    send_prompt_to_session, set_agent, set_auto_resume, set_env_secret, set_format_on_edit,
    set_general_model, set_mcp_server_enabled, set_model, set_openai_decisions, set_permission,
    set_reasoning_effort, set_session_archived, set_session_control, set_subagent_model,
    set_title_model, set_websearch_provider, set_worktree_startup, sign_out_mcp, skip_question,
    skip_secret_request, start_mcp_oauth, steer_prompt, steer_session_prompt, stop_session_turn,
    switch_mode, test_websearch, undo_snapshot, upsert_mcp_server, workspace_file_stat,
    workspace_relative_path, workspace_watch_status, write_session_export,
};
pub use dto::{
    ClosedChatOwner, ComposerCommand, ComposerMcpPrompt, ComposerMcpPromptArgument, ComposerMenu,
    CustomAgentInputDto, CustomAgentRowDto, CustomCommandInputDto, CustomCommandSettingDto,
    CustomSkillInputDto, CustomSkillRowDto, HomeOverview, HomeSessionDto, McpAuthStatusDto,
    McpImportApplyResult, McpImportPreview, McpImportServerPreview, McpOAuthSettingDto,
    McpPromptMessageDto, McpPromptResultDto, McpServerSettingDto, MessageDto, ModelDto,
    MoveTargetGroup, MoveTargetKind, MoveTargetLocation, MoveTargets, PermissionPatternDto,
    PermissionSettingDto, ProjectDto, ReasoningVariantDto, ReviewPatchExport, SendPromptResult,
    SessionDetail, SessionDto, SessionExport, SettingsOverview, SteerPromptResult, UndoResult,
    WebsearchTestHitDto, WebsearchTestResultDto, WorkspaceSnapshot,
};
pub use mcp_auth::{
    McpAuthChangedEvent, McpAuthEventSink, McpCatalogChangedEvent, McpCatalogEventKind,
    NullMcpAuthSink, TauriMcpAuthSink, MCP_AUTH_CHANGED_EVENT, MCP_CATALOG_CHANGED_EVENT,
};
pub use open_in::OpenInEditor;
pub use question_tools::{QuestionTool, QUESTION_TOOL_NAME};
pub use questions::{
    AnswerValue, NullQuestionSink, PendingQuestion, QuestionAnswerInput, QuestionBroker,
    QuestionError, QuestionEventSink, QuestionOption, QuestionOutcome, QuestionPrompt,
    QuestionResolution, QuestionResolved, QuestionWait, TauriQuestionSink, QUESTION_ASKED_EVENT,
    QUESTION_RESOLVED_EVENT,
};
pub use remote::{
    build_router, remote_regenerate_pin, remote_set_screen_active, remote_start, remote_status,
    remote_stop, remote_tailscale_disable, remote_tailscale_enable, remote_tailscale_refresh,
    RemoteAuth, RemoteBackend, RemoteContext, RemoteControl, RemoteStatus,
};
pub use secret_requests::{
    NullSecretRequestSink, PendingSecretRequest, SecretRequestBroker, SecretRequestError,
    SecretRequestEventSink, SecretRequestOutcome, SecretRequestResolution, SecretRequestResolved,
    SecretRequestTarget, SecretRequestWait, TauriSecretRequestSink, ValidatedSecretRequest,
    SECRET_REQUESTED_EVENT, SECRET_RESOLVED_EVENT,
};
pub use secret_tools::{RequestSecretTool, REQUEST_SECRET_TOOL_NAME};
pub use session_search::{SearchHighlight, SearchSource, SessionSearchHit, SessionSearchSnippet};
pub use settings::{McpKeyValueInput, McpOAuthInput, McpServerInput};
pub use setup::CustomProviderInput;
pub use setup::{KeySource, SetupInfo, SetupModel, SetupProvider};
pub use terminal::{
    list_terminal_shells, terminal_attach, terminal_close, terminal_close_all, terminal_list,
    terminal_open, terminal_resize, terminal_resume, terminal_write, TauriTerminalSink,
    TerminalEventSink, TerminalExitEvent, TerminalInfo, TerminalManager, TerminalOptions,
    TerminalOutputEvent, TerminalShellInfo, TERMINAL_EXIT_EVENT, TERMINAL_OUTPUT_EVENT,
};
pub use updater::{
    check_update_feed, install_native_update, UpdateFeedStatus, UPDATE_PROGRESS_EVENT,
};
pub use workspace_files::{
    WorkspaceFileContent, WorkspaceFileMatch, WorkspaceFileStat, WorkspaceMedia,
    WorkspaceTreeListing,
};
pub use workspace_watch::{
    NullWorkspaceFilesSink, TauriWorkspaceFilesSink, WorkspaceChangeKind, WorkspaceFileChange,
    WorkspaceFilesChangedEvent, WorkspaceFilesEventSink, WorkspaceWatchStatus, WorkspaceWatcher,
    WORKSPACE_FILES_CHANGED_EVENT,
};
pub use worktrees::{
    WorktreeCreateResult, WorktreeError, WorktreeInfo, WorktreeList, WorktreeSettings,
    WorktreeStartupResult, WorktreeStartupStatus,
};

use std::sync::Arc;

use tauri::Manager;

use window_trace::stage as trace_window;

/// Build and run the Tauri desktop application.
///
/// Returns an error only when the Tauri application itself cannot be built
/// (for example a malformed config at compile time); runtime/config/auth
/// problems are surfaced to the frontend through `bootstrap` instead.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let activation = match windows_activation::acquire()? {
        windows_activation::Launch::Forwarded => {
            trace_window("reopened-existing");
            return Ok(());
        }
        windows_activation::Launch::Start(service) => service,
    };
    opencode_integrations::config::provider_roots::capture();
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = system_tray::attach(builder);
    let application = with_commands(builder)
        .setup(move |app| {
            let handle = app.handle().clone();
            app.manage(quit::Gate::default());
            #[cfg(target_os = "macos")]
            quit::install_menu(&handle)?;
            let activity = activity::Activity::desktop(handle.clone());
            let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(handle.clone()));
            // T38: the in-app browser manager is created before the runtime so
            // the runtime can register the browser agent tools against it. No
            // native webview exists until the first navigation.
            let browser = Arc::new(browser::BrowserManager::new(handle.clone()));
            // T43: pending-question broker shared by the AppRuntime and every
            // runtime rebuild. The Tauri sink emits `question-asked` /
            // `question-resolved` only to the `main` webview.
            let question_sink: Arc<dyn questions::QuestionEventSink> =
                Arc::new(questions::TauriQuestionSink::new(handle.clone()));
            let questions = Arc::new(
                questions::QuestionBroker::new(question_sink).with_activity(activity.clone()),
            );
            // T111: pending-secret-request broker shared by the AppRuntime and
            // every runtime rebuild. The Tauri sink emits `secret-requested` /
            // `secret-resolved` only to the `main` webview.
            let secret_sink: Arc<dyn secret_requests::SecretRequestEventSink> =
                Arc::new(secret_requests::TauriSecretRequestSink::new(handle.clone()));
            let secret_requests = Arc::new(
                secret_requests::SecretRequestBroker::new(secret_sink)
                    .with_activity(activity.clone()),
            );
            // T67: MCP OAuth sign-in state changes go only to the `main` webview.
            let mcp_auth_sink: Arc<dyn mcp_auth::McpAuthEventSink> =
                Arc::new(mcp_auth::TauriMcpAuthSink::new(handle.clone()));
            // T105: debounced workspace filesystem changes go only to the `main`
            // webview as `workspace-files-changed`.
            let workspace_watch_sink: Arc<dyn workspace_watch::WorkspaceFilesEventSink> = Arc::new(
                workspace_watch::TauriWorkspaceFilesSink::new(handle.clone()),
            );
            // Build the in-process runtime before the window is shown so the
            // event bridge is subscribed before any session can be created.
            // Missing config/auth is stored as a clean startup error.
            let runtime = tauri::async_runtime::block_on(AppRuntime::start_with_activity(
                DesktopOptions::default()
                    .with_browser(Arc::clone(&browser))
                    .with_questions(Arc::clone(&questions))
                    .with_secret_requests(Arc::clone(&secret_requests))
                    .with_mcp_auth_sink(mcp_auth_sink)
                    .with_workspace_watch_sink(workspace_watch_sink),
                sink,
                activity,
            ));
            // T90: `AppRuntime::start` already returns an `Arc<AppRuntime>`
            // (the background-shell completion listener holds a weak handle).
            let remote = Arc::new(RemoteControl::new(Arc::clone(&runtime)));
            let terminal_sink: Arc<dyn TerminalEventSink> =
                Arc::new(TauriTerminalSink::new(handle.clone()));
            let terminals = Arc::new(TerminalManager::new(terminal_sink));
            app.manage(runtime);
            app.manage(questions);
            app.manage(secret_requests);
            app.manage(remote);
            app.manage(terminals);
            app.manage(browser);
            trace_window("creating-main");
            create_main_window(app)?;
            #[cfg(windows)]
            if let Some(activation) = activation {
                app.manage(activation.listen(handle)?);
            }
            trace_window("setup-complete");
            Ok(())
        })
        .build(tauri::generate_context!())?;

    application.run(|handle, event| {
        #[cfg(target_os = "macos")]
        if matches!(
            event,
            tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            }
        ) {
            let _ = window_placement::reveal(handle);
        }
        if matches!(event, tauri::RunEvent::ExitRequested { .. }) {
            trace_window("exit-requested");
        }
        if let tauri::RunEvent::Exit = event {
            trace_window("shutdown-started");
            #[cfg(windows)]
            if let Some(listener) = handle.try_state::<windows_activation::Listener>() {
                listener.stop();
            }
            if let Some(runtime) = handle.try_state::<Arc<AppRuntime>>() {
                tauri::async_runtime::block_on(shutdown_desktop(handle, runtime.inner()));
                trace_window("shutdown-finished");
            }
        }
    });
    Ok(())
}

/// The Windows updater can exit directly after launching the installer,
/// bypassing RunEvent::Exit. Both paths need to revoke remote access and
/// reap shells and child webviews before the process disappears.
async fn shutdown_desktop<R: tauri::Runtime>(handle: &tauri::AppHandle<R>, runtime: &AppRuntime) {
    attention::clear(handle, true);
    if let Some(remote) = handle.try_state::<Arc<RemoteControl>>() {
        remote.shutdown().await;
    }
    let terminals = handle.try_state::<Arc<TerminalManager>>().map(|manager| {
        manager
            .inner()
            .begin_shutdown(std::time::Duration::from_millis(1200))
    });
    if let Some(browser) = handle.try_state::<Arc<BrowserManager>>() {
        browser.shutdown();
    }
    // Remote sessions are revoked and new webviews and PTYs are blocked.
    // These drains are independent. Keep their individual bounds.
    let wait_for_terminals = async move {
        if let Some(task) = terminals {
            if !matches!(task.await, Ok(true)) {
                tracing::warn!("terminal cleanup did not finish before exit");
            }
        }
    };
    tokio::join!(
        runtime.shutdown(),
        window_placement::flush(handle),
        wait_for_terminals
    );
}

/// Create the single `main` window with the TruongTemplate Codex Dark chrome.
///
/// `tauri.conf.json` intentionally declares an empty `windows` list: building
/// the window here lets macOS use the native overlay titlebar (traffic lights
/// over the sidebar drag spacer) and Windows use a frameless, transparent
/// window with the custom 46×32 caption buttons rendered by
/// `src/components/WindowControls.tsx`. Close exits by default. Windows users
/// may opt into the system tray. Cleanup runs on actual app exit.
fn create_main_window<R: tauri::Runtime>(
    app: &tauri::App<R>,
) -> Result<tauri::WebviewWindow<R>, tauri::Error> {
    let builder =
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
            .title("TruongCode")
            .inner_size(1280.0, 820.0)
            .min_inner_size(940.0, 620.0)
            // Let WebView2 create a visible top-level workbench. On macOS
            // restore the saved frame before revealing the window.
            .visible(cfg!(windows))
            .decorations(!cfg!(target_os = "windows"))
            .transparent(cfg!(target_os = "windows"))
            .shadow(true)
            .center()
            .theme(Some(tauri::Theme::Dark));

    #[cfg(target_os = "macos")]
    let builder = builder
        .background_color(tauri::window::Color(0x20, 0x20, 0x20, 0xFF))
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(20.0, 18.0));

    let window = builder
        .on_page_load(|window, load| {
            if matches!(load.event(), tauri::webview::PageLoadEvent::Started) {
                attention::clear(window.app_handle(), false);
                dictation::cancel(window.app_handle());
                chat_window::disconnect(window.app_handle());
                settings_window::disconnect(window.app_handle());
                mcp_view::disconnect(window.app_handle());
                if let Some(runtime) = window.app_handle().try_state::<Arc<AppRuntime>>() {
                    runtime.disconnect_aside();
                }
            }
        })
        .build()?;
    trace_window("native-ready");
    window_placement::open(&window)?;
    window_trace::observe_setup(&window);
    let handle = app.handle().clone();
    window.on_window_event(move |event| {
        window_placement::on_event(&handle, event);
        // Windows first decides whether to retain the workbench in the tray.
        // This listener is installed on the main window only.
        #[cfg(not(windows))]
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            quit::request(&handle);
            return;
        }
        dictation::window_event(&handle, event);
        if matches!(event, tauri::WindowEvent::Destroyed) {
            trace_window("destroyed");
            attention::clear(&handle, false);
            chat_window::disconnect(&handle);
            settings_window::disconnect(&handle);
            mcp_view::disconnect(&handle);
            if let Some(runtime) = handle.try_state::<Arc<AppRuntime>>() {
                runtime.disconnect_reviews(true);
            }
        }
    });
    Ok(window)
}

/// Register the desktop invoke commands on a Tauri builder.
///
/// Parameterized over the Tauri runtime so the same command table can be
/// exercised by the mock-runtime IPC tests as well as the real application.
fn with_commands<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    mcp_view::attach(builder)
        // The plugins are registered in Rust only: their raw commands are never
        // exposed through `capabilities/default.json`. All update checks,
        // downloads, installs and relaunches go through the two commands below.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        // Native folder/file pickers for onboarding, the workspace dialog and
        // composer attach, plus the export save picker. Only
        // `dialog:allow-open` and `dialog:allow-save` are granted in
        // `capabilities/default.json`; message/ask/confirm dialog commands stay
        // out of the WebView, and the Rust `write_session_export` command (not
        // a generic fs plugin) performs the actual file write.
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(diagnostics_capture::support::Log::default())
        .manage(chat_window::Bridge::default())
        .manage(settings_window::Bridge::default())
        .manage(dictation::Sessions::default())
        .manage(attention::Attention::default())
        .invoke_handler(settings_window::scoped(tauri::generate_handler![
            dictation::begin_dictation,
            dictation::end_dictation,
            history_namespace::history_namespace,
            chat_window::new_chat_window,
            chat_window::open_chat_window,
            chat_window::reopen_chat_window,
            chat_window::subscribe_chat_window,
            chat_window::read_chat_window,
            chat_window::chat_window_control,
            chat_window::chat_window_prompt,
            settings_window::open_settings_window,
            settings_window::sync_settings_window,
            settings_window::subscribe_settings_window,
            settings_window::settings_window_action,
            settings_window::settings_window_control,
            system_tray::set_close_to_tray,
            attention::set_taskbar_attention,
            commands::reveal_notified_workbench,
            bootstrap,
            reload_workspace,
            send_prompt,
            commands::send_queued_files,
            send_prompt_to_session,
            read_image_attachment,
            read_pdf_attachment,
            commands::read_recording_attachment,
            commands::inspect_recording_attachment,
            cancel_turn,
            stop_session_turn,
            background_session_shells,
            commands::open_workspace_stats,
            commands::read_workspace_stats,
            commands::close_workspace_stats,
            commands::read_goal,
            commands::prepare_goal,
            commands::approve_goal,
            commands::cancel_goal_review,
            commands::pause_goal,
            commands::prepare_aside,
            commands::prepare_aside_selection,
            commands::ask_aside,
            commands::prepare_aside_lookup,
            commands::ask_aside_lookup,
            commands::approve_aside_lookup,
            commands::list_aside_threads,
            commands::open_aside_thread,
            commands::save_aside_thread,
            commands::delete_aside_thread,
            commands::aside_handoff,
            commands::cancel_aside,
            commands::session_worker_launches,
            commands::list_session_workers,
            commands::stop_session_worker,
            commands::dismiss_session_workers,
            commands::list_session_jobs,
            commands::read_session_job,
            commands::stop_session_job,
            steer_prompt,
            commands::current_steer_turn,
            commands::steer_active_turn,
            commands::withdraw_active_steer,
            commands::queued_steer_delivered,
            steer_session_prompt,
            reply_permission,
            commands::check_permission_pending,
            commands::preview_permission_rule,
            commands::can_deny_permission_with_feedback,
            commands::deny_permission_with_feedback,
            pending_questions,
            answer_question,
            skip_question,
            pending_secret_requests,
            answer_secret_request,
            skip_secret_request,
            switch_mode,
            list_sessions,
            get_session_archives,
            set_session_archived,
            replay_session_archives,
            list_empty_sessions,
            list_projects,
            get_home_overview,
            closed_chat_owners,
            open_session_anywhere,
            move_session_targets,
            prepare_session_move,
            discard_session_move,
            move_session,
            change_session_directory,
            run_session_shell,
            cancel_session_shell,
            generate_title,
            rename_session,
            export_session_json,
            export_sanitized_session_json,
            write_session_export,
            diagnostics_capture::support::preview_support_log,
            diagnostics_capture::support::save_support_log,
            diagnostics_capture::support::discard_support_log,
            diagnostics_capture::save_diagnostics_capture,
            diagnostics_capture::open_diagnostics_capture,
            diagnostics_capture::replay::open_diagnostics_replay,
            diagnostics_capture::replay::save_diagnostics_replay,
            import_session_file,
            commands::review_opencode_import,
            commands::confirm_opencode_import,
            commands::cancel_opencode_import,
            set_reasoning_effort,
            fork_session,
            fork_session_from_message,
            prepare_session_delete,
            discard_session_delete,
            delete_session,
            prune_empty_sessions,
            commands::prepare_session_turn_undo,
            commands::undo_session_turn,
            commands::redo_session_turn,
            commands::discard_turn_redo,
            commands::prepare_session_rewind,
            commands::discard_session_rewind,
            rewind_session_to_message,
            workspace_relative_path,
            list_worktrees,
            draft_checkout,
            restore_draft_checkout,
            create_worktree,
            remove_worktree,
            get_worktree_settings,
            set_worktree_startup,
            get_settings_overview,
            get_formatter_status,
            list_env_secrets,
            set_env_secret,
            remove_env_secret,
            set_permission,
            commands::set_permission_here,
            commands::add_permission_rule_here,
            commands::remove_permission_rule_here,
            set_title_model,
            set_auto_resume,
            set_format_on_edit,
            set_openai_decisions,
            commands::set_openai_decisions_here,
            commands::set_google_decisions,
            commands::set_local_feature,
            commands::set_compatible_skills,
            commands::preview_project_approvals,
            commands::forget_project_approvals,
            commands::preview_opencode_settings,
            commands::apply_opencode_settings,
            commands::set_compaction,
            commands::set_default_agent,
            commands::switch_provider_profile,
            commands::set_lsp_navigation,
            set_session_control,
            set_local_artifacts,
            list_artifacts,
            read_artifact,
            save_artifact_text,
            app::markdown_export::save_session_markdown,
            app::opencode_export::save_opencode_session,
            app::recording_export::save_recorded_session_json,
            set_websearch_provider,
            test_websearch,
            set_subagent_model,
            set_general_model,
            add_permission_rule,
            remove_permission_rule,
            upsert_mcp_server,
            delete_mcp_server,
            set_mcp_server_enabled,
            commands::list_mcp_skill_mentions,
            commands::set_mcp_server_skills,
            mcp_auth_status,
            start_mcp_oauth,
            sign_out_mcp,
            retry_mcp_auth,
            preview_opencode_mcp_import,
            commands::cancel_opencode_mcp_import,
            apply_opencode_mcp_import,
            undo_snapshot,
            redo_snapshot,
            review_session,
            review_changes,
            commands::review_page,
            commands::review_untracked_folder,
            export_review_patch,
            commands::read_review_context,
            commands::read_committed_review_context,
            commands::read_review_image,
            commands::prepare_review_export,
            commands::export_reviewed_patch,
            new_session,
            begin_new_thread,
            restore_new_thread_selection,
            load_session,
            load_fork_relative,
            list_models,
            set_model,
            commands::prepare_model_setup,
            commands::complete_model_setup,
            commands::cancel_model_setup,
            commands::preview_provider_models,
            commands::add_provider_model,
            commands::cancel_provider_models,
            set_agent,
            open_workspace,
            commands::open_worktree,
            get_setup_info,
            discover_custom_models,
            complete_setup,
            get_composer_menu,
            commands::preview_workspace_context,
            commands::attach_workspace_context,
            commands::discard_workspace_context,
            commands::pick_local_context,
            commands::list_local_references,
            commands::pick_local_reference,
            commands::get_reference_management,
            commands::add_global_reference,
            commands::remove_global_reference,
            commands::read_user_draft,
            commands::read_chat_recording,
            commands::prepare_session_fork,
            commands::confirm_session_fork,
            commands::discard_session_fork,
            commands::screen_reader_active,
            commands::list_mcp_app_views,
            commands::open_mcp_app_view,
            commands::open_mcp_app_chat,
            commands::inspect_mcp_app_request,
            commands::resolve_mcp_app_request,
            list_mcp_prompts,
            save_custom_command,
            delete_custom_command,
            save_custom_agent,
            delete_custom_agent,
            save_custom_skill,
            delete_custom_skill,
            invoke_mcp_prompt,
            compact_now,
            check_update_feed,
            install_native_update,
            search_sessions,
            commands::cancel_session_search,
            search_workspace_files,
            commands::cancel_workspace_file_search,
            commands::workspace_file_symbols,
            commands::workspace_file_definitions,
            commands::workspace_file_locations,
            commands::open_workspace_definition,
            commands::cancel_workspace_file_symbols,
            read_workspace_file,
            commands::save_workspace_copy,
            commands::save_chat_image,
            read_workspace_media,
            workspace_file_stat,
            workspace_watch_status,
            list_workspace_tree,
            commands::list_workspace_directory,
            open_in_editors,
            open_in_editor,
            commands::open_file_in_project,
            open_in_terminal,
            reveal_in_file_manager,
            read_clipboard_text,
            remote_status,
            remote_start,
            remote_set_screen_active,
            remote_stop,
            remote_regenerate_pin,
            remote_tailscale_enable,
            remote_tailscale_disable,
            remote_tailscale_refresh,
            terminal_open,
            terminal_attach,
            terminal_resume,
            terminal_write,
            terminal_resize,
            terminal_list,
            terminal_close,
            terminal_close_all,
            list_terminal_shells,
            browser::browser_state,
            browser::browser_set_bounds,
            browser::browser_navigate,
            browser::browser_back,
            browser::browser_forward,
            browser::browser_reload,
            browser::browser_stop,
            browser::browser_focus,
            browser::browser_open_external,
            browser::browser_tabs_open,
            browser::terminal_link::browser_open_terminal_link,
            browser::terminal_link::browser_open_preview_link,
            browser::browser_tabs_focus,
            browser::browser_tabs_close,
            browser::browser_close_all,
            browser::browser_find,
            browser::browser_find_clear,
            browser::browser_zoom,
            browser::browser_page_reference,
            browser::browser_selection,
            browser::browser_clear_selection,
            browser::browser_console,
            browser::browser_network,
            browser::browser_har,
            browser::export_browser_har,
            browser::browser_downloads,
            browser::clear_browser_downloads,
            browser::open_browser_download,
            browser::reveal_browser_download,
        ]))
}
